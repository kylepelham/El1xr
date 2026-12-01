//! (mirrorfix, #532) `VICTORY_MIRROR_WATCH=1|N` (diagnostic, live): what the title's planar
//! mirror passes did this frame.
//!
//! Wall mirrors render black, RT on and off. Pixel watches at the mirror (reflectfix rounds 5-6)
//! saw `PS_ModifyGBufferMirror` mark it (depth to far, stencil 7), `PS_ResolveMirrorReprojection`
//! and `CS_ResolveToMirrorGBuffer` cover it, but no draw of the mirrored scene
//! (`PS_MirrorReflection*`, `PS_MirrorPed*`, `ps_mirror_volumetric_*`, drawn with mesh programs
//! `MS*_VS_MirrorReflection*`) ever wrote it, although every one of those pipelines is bound.
//! This names, per mirror pass and frame, how many draws ran and how many were dropped (and
//! why), and what the first draw that ran was bound with: its targets (title address, size,
//! format), depth target, depth and stencil state, stencil reference, viewport and scissor.
//!
//! `N`: one frame line every `N`th frame that has a mirror pass (`1` or no number: every such
//! frame, up to [`MOST_LINES`] lines a run).

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

pub(crate) static ON: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_MIRROR_WATCH", parse);

fn parse(v: Option<&str>) -> u64 {
    v.and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(0)
}

pub(crate) fn on() -> bool {
    ON.get() > 0 || !addresses().is_empty()
}

/// (`VICTORY_MIRROR_WATCH_ADDRS`, restart) Title addresses of resources whose users are logged:
/// every draw and dispatch that writes one (render target, depth, UAV) or reads one (table SRV).
pub(crate) fn addresses() -> &'static [u64] {
    static ADDRS: std::sync::LazyLock<Vec<u64>> = std::sync::LazyLock::new(|| {
        parse_addresses(std::env::var("VICTORY_MIRROR_WATCH_ADDRS").ok().as_deref())
    });
    &ADDRS
}

/// `0xfd2b30000,0xdbb4c0000` (hex, `0x` optional; separated by commas or semicolons).
pub(crate) fn parse_addresses(v: Option<&str>) -> Vec<u64> {
    v.unwrap_or("")
        .split([',', ';'])
        .filter_map(|a| {
            let a = a.trim();
            u64::from_str_radix(a.strip_prefix("0x").unwrap_or(a), 16).ok()
        })
        .filter(|&a| a != 0)
        .collect()
}

/// Users of the watched addresses this frame: (address, role, program) -> draws.
struct Users {
    frame: u64,
    frames: u64,
    seen: BTreeMap<(u64, char, String), (u32, u32)>,
    /// Uses noted this frame, numbering each use's first sighting.
    next: u32,
}

static USERS: Mutex<Users> = Mutex::new(Users {
    frame: u64::MAX,
    frames: 0,
    seen: BTreeMap::new(),
    next: 0,
});

/// A draw or dispatch of `program` in `frame` used watched resources: (address, role) with role
/// `w` (written: target, depth, UAV) or `r` (read: SRV).
pub(crate) fn note_users(frame: u64, program: impl FnOnce() -> String, hits: &[(u64, char)]) {
    let mut u = USERS.lock().unwrap_or_else(|e| e.into_inner());
    if u.frame != frame {
        if u.frame != u64::MAX
            && !u.seen.is_empty()
            && logged(u.frames, ON.get().max(30))
            && LINES.fetch_add(1, Relaxed) < MOST_LINES
        {
            tracing::info!(frame = u.frame, users = %users_line(&u.seen), "mirror watch users");
        }
        u.frame = frame;
        u.frames += 1;
        u.seen.clear();
        u.next = 0;
    }
    if hits.is_empty() {
        return;
    }
    let program = program();
    for &(a, role) in hits {
        let next = u.next;
        let e = u.seen.entry((a, role, program.clone())).or_insert((next, 0));
        let first = e.1 == 0;
        e.1 += 1;
        if first {
            u.next += 1;
        }
    }
}

/// A native pipeline packet that writes stencil names a test value in `DB_STENCILREFMASK` (bits
/// 0-7), which the host does not use (the draw's `OMSetStencilRef` is): logged once per
/// (masks, operations) while the mirror watch is on.
pub(crate) fn packet_stencil_value(masks: u32, ops: u32) {
    if !on() {
        return;
    }
    static SEEN: Mutex<Option<std::collections::HashSet<(u32, u32)>>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.get_or_insert_with(Default::default).insert((masks, ops)) {
        tracing::info!(
            test_value = format_args!("{:#x}", masks & 0xff),
            read_mask = format_args!("{:#x}", masks >> 8 & 0xff),
            write_mask = format_args!("{:#x}", masks >> 16 & 0xff),
            ops = format_args!("{ops:#x}"),
            "mirror watch: a pipeline packet writes stencil with its own test value"
        );
    }
}

/// Whether the composite's GPU-side buffer bytes are read in `frame`: once every 60 frames, at
/// most 40 times a run.
pub(crate) fn gpu_bytes_due(frame: u64) -> bool {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static TIMES: AtomicU32 = AtomicU32::new(0);
    let last = LAST.load(Relaxed);
    if last != 0 && frame < last + 60 {
        return false;
    }
    LAST.store(frame.max(1), Relaxed);
    TIMES.fetch_add(1, Relaxed) < 40
}

/// `bytes` as little-endian floats (words that are no plausible float in hex).
pub(crate) fn floats_of(bytes: &[u8]) -> String {
    bytes
        .chunks_exact(4)
        .map(|w| {
            let v = f32::from_le_bytes([w[0], w[1], w[2], w[3]]);
            if v.is_finite() && (v == 0.0 || v.abs() > 1e-6) {
                format!("{v}")
            } else {
                format!("{:#x}", u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The word indexes where `a` and `b` differ, `i:a/b` (at most 24).
pub(crate) fn differing_words(a: &[u8], b: &[u8]) -> String {
    let fa = |x: &[u8]| floats_of(x);
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .enumerate()
        .filter(|(_, (x, y))| x != y)
        .take(24)
        .map(|(i, (x, y))| format!("{i}:{}/{}", fa(x), fa(y)))
        .collect::<Vec<_>>()
        .join(",")
}

/// A clear or copy (`what`) wrote the watched resource at `memory`, in `frame`.
pub(crate) fn note_write(frame: u64, memory: u64, what: impl FnOnce() -> String) {
    if addresses().contains(&memory) {
        note_users(frame, what, &[(memory, 'w')]);
    }
}

/// A copy (`what`) from `src` into `dst`: noted for the watched ones (`w` into, `r` from).
#[cfg(windows)]
pub(crate) fn note_copy(what: &str, dst: crate::object::This, src: crate::object::This) {
    if addresses().is_empty() {
        return;
    }
    let memory = |r: crate::object::This| {
        (!r.is_null())
            .then(|| crate::resource::find_facts::object_brief(r).map(|(m, ..)| m))
            .flatten()
    };
    let (d, s) = (memory(dst), memory(src));
    let mut hits = Vec::new();
    for (m, role) in [(d, 'w'), (s, 'r')] {
        if let Some(m) = m
            && addresses().contains(&m)
        {
            hits.push((m, role));
        }
    }
    if !hits.is_empty() {
        note_users(
            crate::frame::current(),
            || format!("{what}({:#x}<-{:#x})", d.unwrap_or(0), s.unwrap_or(0)),
            &hits,
        );
    }
}

/// `| 0xfd2b30000: #0 w prog x3 #4 r prog x1 | 0x...: ...`: per watched address, its users in
/// the order the frame first used them (`#n` numbers first uses across all addresses).
pub(crate) fn users_line(seen: &BTreeMap<(u64, char, String), (u32, u32)>) -> String {
    let mut rows: Vec<(u64, u32, char, &str, u32)> = seen
        .iter()
        .map(|((a, role, program), &(first, n))| (*a, first, *role, program.as_str(), n))
        .collect();
    rows.sort_unstable();
    let mut out: Vec<String> = Vec::new();
    let mut last = None;
    for (a, first, role, program, n) in rows {
        if last != Some(a) {
            out.push(format!("| {a:#x}:"));
            last = Some(a);
        }
        out.push(format!("#{first} {role} {program} x{n}"));
    }
    out.join(" ")
}

/// (mirrorfix, #532) `VICTORY_MIRROR_FIX=1` (restart): the mirror composite
/// (`PS_ResolvePortalReflection`) gets its pipeline with the stencil test always passing
/// (`pipeline/host_mirror.rs`).
pub(crate) fn fix_on() -> bool {
    static ON: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| std::env::var("VICTORY_MIRROR_FIX").is_ok_and(|v| v.trim() == "1"));
    *ON
}

/// Whether the pixel program named `name` is one `VICTORY_MIRROR_FIX` makes unstenciled.
pub(crate) fn unstenciled(name: &str) -> bool {
    name.contains("PS_ResolvePortalReflection")
}

/// The passes whose frame-line entry names every table view they read or write (the passes
/// between the mirror G-buffer and the picture; the mirrored scene's draws read materials).
pub(crate) fn views_logged(kind: &str) -> bool {
    matches!(
        kind,
        "reproject" | "resolve" | "taa" | "volumetric" | "composite" | "other" | "material_mask" | "light" | "sss"
    )
}

/// Frame lines of a run at most.
pub(crate) const MOST_LINES: u32 = 3000;
/// Bindings besides the first a frame line names per pass.
pub(crate) const OTHER_BINDINGS: usize = 4;

/// Program names (as their containers spell them) of the passes watched, and their short name.
/// The first match wins, so the specific names come before `Mirror`.
const PASSES: [(&str, &str); 13] = [
    ("PS_ModifyGBufferMirror", "mark"),
    ("ps_generate_material_mask", "material_mask"),
    ("PS_MIRROR_PBR_MATERIAL", "light"),
    ("PS_SSSResolve", "sss"),
    ("PS_ResolvePortalReflection", "composite"),
    ("PS_ResolveMirrorReprojection", "reproject"),
    ("CS_ResolveToMirrorGBuffer", "resolve"),
    ("PS_MirrorReflection", "reflect"),
    ("PS_MirrorPed", "reflect_ped"),
    ("ps_mirror_volumetric", "volumetric"),
    ("ps_mirror_taa", "taa"),
    ("Mirror", "other"),
    ("mirror", "other"),
];

/// The short name of the watched pass program `name` is, if it is one.
pub(crate) fn pass_of(name: &str) -> Option<&'static str> {
    PASSES
        .iter()
        .find(|(p, _)| name.contains(p))
        .map(|&(_, short)| short)
}

/// Of the passes the stages of one pipeline are part of, the one it is logged under: a named
/// pass before `other` (the mesh stage `MS_VS_MirrorReflectionTransform` beside the pixel
/// stage `PS_MirrorReflectionDeferredTextured` is `reflect`).
pub(crate) fn pick(kinds: impl IntoIterator<Item = Option<&'static str>>) -> Option<&'static str> {
    let mut found = None;
    for k in kinds.into_iter().flatten() {
        if k != "other" {
            return Some(k);
        }
        found = Some(k);
    }
    found
}

/// Short names by shader hash, each program looked up once.
static KINDS: Mutex<Option<HashMap<String, Option<&'static str>>>> = Mutex::new(None);

/// The watched pass shader `hash` is part of, `name` giving its program name when first asked.
pub(crate) fn kind(hash: &str, name: impl FnOnce() -> String) -> Option<&'static str> {
    let mut kinds = KINDS.lock().unwrap_or_else(|e| e.into_inner());
    let kinds = kinds.get_or_insert_with(HashMap::new);
    if let Some(&k) = kinds.get(hash) {
        return k;
    }
    let k = pass_of(&name());
    kinds.insert(hash.to_owned(), k);
    k
}

/// One pass this frame.
#[derive(Default, Clone, Debug, PartialEq)]
pub(crate) struct Pass {
    pub(crate) ran: u32,
    pub(crate) dropped: u32,
    /// The first reason a drop gave.
    pub(crate) why: &'static str,
    /// What the first draw that ran was bound with.
    pub(crate) bound: Option<String>,
    /// Other bindings draws of the pass ran with this frame, and how many draws each.
    pub(crate) others: Vec<(String, u32)>,
}

struct Book {
    frame: u64,
    /// Frames with a mirror pass seen so far.
    frames: u64,
    passes: BTreeMap<&'static str, Pass>,
}

static BOOK: Mutex<Book> = Mutex::new(Book {
    frame: u64::MAX,
    frames: 0,
    passes: BTreeMap::new(),
});

static LINES: AtomicU32 = AtomicU32::new(0);

/// Whether the frame numbered `seen` (1 = the first with a mirror pass) is logged at `every`.
pub(crate) fn logged(seen: u64, every: u64) -> bool {
    every <= 1 || seen % every == 1
}

/// A draw or dispatch of pass `kind` ran (`ran`) or was dropped for `why`, in `frame`; `bound`
/// says what it was bound with (asked for draws that ran, in frames that are logged).
pub(crate) fn note(
    frame: u64,
    kind: &'static str,
    ran: bool,
    why: &'static str,
    bound: impl FnOnce() -> Option<String>,
) {
    let mut b = BOOK.lock().unwrap_or_else(|e| e.into_inner());
    if b.frame != frame {
        if b.frame != u64::MAX
            && !b.passes.is_empty()
            && logged(b.frames, ON.get())
            && LINES.fetch_add(1, Relaxed) < MOST_LINES
        {
            tracing::info!(frame = b.frame, passes = %line(&b.passes), "mirror watch frame");
        }
        b.frame = frame;
        b.frames += 1;
        b.passes.clear();
    }
    let logging = logged(b.frames, ON.get());
    let p = b.passes.entry(kind).or_default();
    if ran {
        p.ran += 1;
        if logging && let Some(seen) = bound() {
            note_binding(p, seen);
        }
    } else {
        p.dropped += 1;
        if p.why.is_empty() {
            p.why = if why.is_empty() { "unclassified" } else { why };
        }
    }
}

/// A draw of the pass ran bound with `seen`: the first binding, or counted among the others.
fn note_binding(p: &mut Pass, seen: String) {
    match &p.bound {
        None => p.bound = Some(seen),
        Some(first) if *first == seen => {}
        Some(_) => match p.others.iter().position(|(b, _)| *b == seen) {
            Some(i) => p.others[i].1 += 1,
            None if p.others.len() < OTHER_BINDINGS => p.others.push((seen, 1)),
            None => {}
        },
    }
}

/// The frame line's text: `name=ran/dropped[why]{bound}{other n=draws}...` per pass.
pub(crate) fn line(passes: &BTreeMap<&'static str, Pass>) -> String {
    passes
        .iter()
        .map(|(name, p)| {
            let mut s = format!("{name}={}/{}", p.ran, p.dropped);
            if p.dropped > 0 {
                s.push_str(&format!("[{}]", p.why));
            }
            if let Some(b) = &p.bound {
                s.push_str(&format!("{{{b}}}"));
            }
            for (b, n) in &p.others {
                s.push_str(&format!("{{{b} n={n}}}"));
            }
            s
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// What a draw's depth and stencil state writes, from its pipeline's state summary and stencil
/// reference: `dw` (depth written), `s ref=0x41 wm=0xff pass=3 func=8` (stencil written: write
/// mask nonzero), or none when it writes neither.
pub(crate) fn stencil_writes(state: &str, reference: Option<u32>) -> Option<String> {
    let mut parts = state.split("; ");
    let depth = parts.next().unwrap_or("");
    let stencil = parts.next().unwrap_or("");
    let word = |s: &str, key: &str| {
        s.split_once(key)
            .and_then(|(_, r)| r.split_whitespace().next())
            .map(|v| v.trim_end_matches(']').to_owned())
    };
    let mut out = Vec::new();
    if depth.starts_with("depth true") && word(depth, "write ").is_some_and(|w| w != "0") {
        out.push("dw".to_owned());
    }
    let wm = word(stencil, "write ").unwrap_or_default();
    if stencil.starts_with("stencil true") && wm != "0x0" {
        let r = reference.map_or_else(|| "-".to_owned(), |r| format!("{r:#x}"));
        out.push(format!(
            "s ref={r} wm={wm} pass={} func={}",
            word(stencil, " pass ").unwrap_or_default(),
            word(stencil, " func ").unwrap_or_default()
        ));
    }
    (!out.is_empty()).then(|| out.join(" "))
}

/// The depth and stencil parts of a pipeline's state summary (`depth true write 0 func 3;
/// stencil true read 0xff ...; cull ...`), with the clip switch: what decides which pixels a
/// mirror draw may write.
pub(crate) fn depth_stencil(state: &str) -> String {
    let mut parts = state.split("; ");
    let depth = parts.next().unwrap_or("");
    let stencil = parts.next().unwrap_or("");
    let clip = parts
        .next()
        .and_then(|r| r.split_once("clip ").map(|(_, c)| c))
        .and_then(|c| c.split_whitespace().next())
        .unwrap_or("?");
    format!("{depth}; {stencil}; clip {clip}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_programs_get_their_pass_and_the_pixel_stage_wins_over_other() {
        assert_eq!(
            pass_of("PS_ModifyGBufferMirror_f24c33a8_Wrapped"),
            Some("mark")
        );
        assert_eq!(
            pass_of("PS_MirrorReflectionDeferredTextured_AlphaClip_f0a15084_Wrapped"),
            Some("reflect")
        );
        assert_eq!(
            pass_of("CS_ResolveToMirrorGBuffer_6e781040_Wrapped"),
            Some("resolve")
        );
        assert_eq!(
            pass_of("ps_mirror_taa_default_4945d795_Wrapped"),
            Some("taa")
        );
        assert_eq!(
            pass_of("PS_ResolvePortalReflection_e7eb57fc_Wrapped"),
            Some("composite")
        );
        assert_eq!(
            pass_of("MS_VS_MirrorReflectionTransform_c9b03a37_Wrapped"),
            Some("other")
        );
        assert_eq!(pass_of("TL_PS_PBR_MATERIAL_SKIN_42ad1e50_Wrapped"), None);
        assert_eq!(pass_of("PS_MIRROR_PBR_MATERIAL_STANDARD_5f34c83e_Wrapped"), Some("light"));
        assert_eq!(pass_of("ps_generate_material_mask_e3b05401_Wrapped"), Some("material_mask"));
        assert_eq!(pass_of("PS_SSSResolve_bd146321_Wrapped"), Some("sss"));
        assert_eq!(pick([Some("other"), Some("reflect")]), Some("reflect"));
        assert_eq!(pick([None, Some("other")]), Some("other"));
        assert_eq!(pick([None, None]), None);
        assert!(unstenciled("PS_ResolvePortalReflection_e7eb57fc_Wrapped"));
        assert!(!unstenciled("PS_ResolveMirrorReprojection_e7eb57fc_Wrapped"));
        assert!(views_logged("reproject") && views_logged("taa") && !views_logged("reflect"));
    }

    #[test]
    fn watched_addresses_parse_and_users_group_by_address() {
        assert_eq!(parse_addresses(Some("0xfd2b30000, dbb4c0000;x;0")), vec![0xfd2b30000, 0xdbb4c0000]);
        assert!(parse_addresses(None).is_empty());
        let mut seen = BTreeMap::new();
        seen.insert((0x10, 'r', "b(PS_B)".to_owned()), (1, 2));
        seen.insert((0x10, 'w', "a(PS_A)".to_owned()), (0, 1));
        seen.insert((0x20, 'r', "c(CS_C)".to_owned()), (2, 1));
        assert_eq!(
            users_line(&seen),
            "| 0x10: #0 w a(PS_A) x1 #1 r b(PS_B) x2 | 0x20: #2 r c(CS_C) x1"
        );
    }

    #[test]
    fn every_nth_mirror_frame_is_logged_from_the_first() {
        assert!(logged(1, 1) && logged(2, 1) && logged(2, 0));
        assert!(logged(1, 30) && !logged(2, 30) && logged(31, 30));
    }

    #[test]
    fn the_depth_and_stencil_state_and_clip_are_kept() {
        let state = "depth true write 0 func 3; stencil true read 0xff write 0x0 front [3 1 1 1] back [3 1 1 1]; cull 0 front-ccw false bias 0 slope 0 clamp true clip true; blend false src 1 dst 0 op 1 mask 0xf";
        assert_eq!(
            depth_stencil(state),
            "depth true write 0 func 3; stencil true read 0xff write 0x0 front [3 1 1 1] back [3 1 1 1]; clip true"
        );
    }

    #[test]
    fn differing_words_name_index_and_both_values() {
        let a = [0u8, 0, 128, 63, 0, 0, 0, 64];
        let b = [0u8, 0, 128, 63, 0, 0, 64, 64];
        assert_eq!(differing_words(&a, &b), "1:2/3");
        assert_eq!(floats_of(&a), "1 2");
    }

    #[test]
    fn stencil_and_depth_writes_are_named() {
        let state = "depth true write 1 func 7; stencil true read 0xff write 0x7f front [fail 1 depth-fail 1 pass 3 func 8] back [fail 1 depth-fail 1 pass 3 func 8]; cull 0";
        assert_eq!(
            stencil_writes(state, Some(0x41)).as_deref(),
            Some("dw s ref=0x41 wm=0x7f pass=3 func=8")
        );
        let none = "depth true write 0 func 7; stencil true read 0x7 write 0x0 front [fail 1 depth-fail 1 pass 1 func 3] back [x]; cull 0";
        assert_eq!(stencil_writes(none, Some(6)), None);
    }

    #[test]
    fn a_frame_line_names_ran_dropped_and_bindings() {
        let mut passes = BTreeMap::new();
        let mut p = Pass {
            ran: 2,
            dropped: 1,
            why: "no pipeline",
            ..Pass::default()
        };
        note_binding(&mut p, "a".into());
        note_binding(&mut p, "b".into());
        note_binding(&mut p, "b".into());
        passes.insert("reflect", p);
        assert_eq!(line(&passes), "reflect=2/1[no pipeline]{a}{b n=2}");
    }
}
