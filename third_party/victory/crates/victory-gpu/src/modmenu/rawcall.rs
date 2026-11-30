//! (El1xr) Trainer script `call=<hash>:<arg>,...` calls one native as given and logs what it
//! returned (`mod menu: call ...`), and `dump` logs the loaded model records of the title's model
//! stores, for reading natives and model types in game without a finder. Both run only with
//! `VICTORY_TRAINER_RAW=1` (a wrong native can fault, and a fault can end the run).
//!
//! Arguments: `player` (the player's handle, two slots), `last` (the handle the last call
//! returned, two slots), `ahead` (a spot 6 m along the camera, two slots), `0x..` or a decimal
//! integer (one slot), `1.5f` (a float, one slot). A `!` before the hash runs it with a lent
//! script thread ([`super::scriptctx`]), as the create natives need.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use super::teleport::{Native, coords, pack, player, show};
use super::vehicle::{self, Read, live_read};

pub const VAR: &str = "VICTORY_TRAINER_RAW";

/// One argument as written.
#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    Player,
    Last,
    /// The first slot the last call returned (a hash), one slot.
    Last1,
    Ahead,
    /// Twice as far as `ahead`, so two spawns do not overlap.
    Far,
    /// The Nth vehicle / ped model key the `models` step found (64-bit, one slot).
    Veh(usize),
    PedKey(usize),
    /// The Nth key of _CREATE_PED's own 32-bit table (`types` reads it).
    Ped32(usize),
    Int(u64),
    Float(f32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub hash: u64,
    pub lend: bool,
    /// `%`: `hash` is a function offset in the game's script module `native`, run through the
    /// title's script call ([`super::vmcall`], `VICTORY_TRAINER_VMCALL=1`).
    pub script: bool,
    /// `^`: `hash` is a native run on a script thread after its script call ([`super::vmcall`]).
    pub hook: bool,
    pub args: Vec<Arg>,
}

pub fn parse(v: &str) -> Result<Spec, String> {
    let (h, a) = v.split_once(':').unwrap_or((v, ""));
    let h = h.trim();
    let (lend, h) = match h.strip_prefix('!') {
        Some(h) => (true, h),
        None => (false, h),
    };
    let (script, h) = match h.strip_prefix('%') {
        Some(h) => (true, h),
        None => (false, h),
    };
    let (hook, h) = match h.strip_prefix('^') {
        Some(h) => (true, h),
        None => (false, h),
    };
    let hash = u64::from_str_radix(h.trim_start_matches("0x"), 16)
        .map_err(|_| format!("{h}: not a hex hash"))?;
    let mut args = Vec::new();
    for t in a.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        args.push(match t {
            "player" => Arg::Player,
            "last" => Arg::Last,
            "last1" => Arg::Last1,
            "ahead" => Arg::Ahead,
            "far" => Arg::Far,
            _ if t.starts_with("ped32_") && t[6..].parse::<usize>().is_ok() => Arg::Ped32(t[6..].parse().expect("checked")),
            _ if t.starts_with("veh") && t[3..].parse::<usize>().is_ok() => Arg::Veh(t[3..].parse().expect("checked")),
            _ if t.starts_with("pedkey") && t[6..].parse::<usize>().is_ok() => {
                Arg::PedKey(t[6..].parse().expect("checked"))
            }
            _ if t.starts_with("0x") || t.starts_with("0X") => {
                Arg::Int(u64::from_str_radix(&t[2..], 16).map_err(|_| format!("{t}: not hex"))?)
            }
            _ if t.ends_with('f') => Arg::Float(
                t[..t.len() - 1]
                    .parse()
                    .map_err(|_| format!("{t}: not a float"))?,
            ),
            _ => Arg::Int(
                t.parse::<i64>()
                    .map(|n| n as u64)
                    .map_err(|_| format!("{t}: not an argument"))?,
            ),
        });
    }
    Ok(Spec {
        hash,
        lend,
        script,
        hook,
        args,
    })
}

static WANT: Mutex<Option<Spec>> = Mutex::new(None);
static LINE: Mutex<Option<String>> = Mutex::new(None);
static LAST: Mutex<[u64; 2]> = Mutex::new([0; 2]);
static DUMP: AtomicBool = AtomicBool::new(false);
static MODELS: AtomicBool = AtomicBool::new(false);
static VEH_KEYS: Mutex<Vec<u64>> = Mutex::new(Vec::new());
static PED_KEYS: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// The model table (1.0.2.1): 64-bit model keys in buckets (`+0xbf810` looks a key up: bucket
/// `key % count`, the bucket count a u32 at [`MODEL_BUCKETS_RVA`] + 4, 0x58-byte buckets from
/// [`MODEL_BUCKETS_RVA`] with a u32 key count at +0xc and a key array at +0x10). Script model
/// names are these 64-bit keys, not 32-bit joaat: every 32-bit key gave no vehicle (parts 20-25).
pub const MODEL_BUCKETS_RVA: usize = 0x76d_5cd0;
pub const BUCKET: usize = 0x58;
pub const IS_MODEL_A_VEHICLE: u64 = 0xd218_24f5_cab0_9d98;
pub const IS_MODEL_A_PED: u64 = 0x292e_8225_3c0f_6216;
pub const MAX_KEYS: usize = 200_000;

/// The built-in type table (`+0x4bec4ef`): 0x88-byte entries a negative type handle
/// (`0x8000_0000 | index`) names; filled at run time.
pub const TYPES_RVA: usize = 0xabc_3cb0;
pub const TYPE: usize = 0x88;
pub const TYPES_MAX: usize = 314;
static TYPES: AtomicBool = AtomicBool::new(false);

pub fn queue_types() {
    *lock(&LINE) = None;
    TYPES.store(true, Relaxed);
}

/// A NUL-ended ASCII string at `at`, when it looks like a name.
fn name_at(read: Read, at: usize) -> Option<String> {
    let b = read(at, 64)?;
    let end = b.iter().position(|&c| c == 0)?;
    let s = &b[..end];
    (end >= 3 && s.iter().all(|c| c.is_ascii_graphic() || *c == b' ')).then(|| String::from_utf8_lossy(s).into_owned())
}

/// Logs each filled built-in type entry: its first qwords and any name a pointer in it (or one
/// level down) leads to.
fn types(read: Read, base: usize) -> String {
    let mut filled = 0;
    for i in 0..TYPES_MAX {
        let e = base + TYPES_RVA + i * TYPE;
        let Some(raw) = read(e, TYPE) else { continue };
        if raw.iter().all(|&b| b == 0) {
            continue;
        }
        filled += 1;
        let q: Vec<u64> = raw.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().expect("8"))).collect();
        let mut names = Vec::new();
        for &p in &q {
            if let Some(n) = name_at(read, p as usize) {
                names.push(n);
            } else if let Some(n) = le(read, p as usize, 8).and_then(|pp| name_at(read, pp as usize)) {
                names.push(format!("*{n}"));
            }
        }
        let head: Vec<String> = q.iter().take(6).map(|v| format!("{v:x}")).collect();
        tracing::info!(
            "mod menu: type {:#010x}: {} names [{}]",
            0x8000_0000u32 | i as u32,
            head.join(" "),
            names.join(", ")
        );
    }
    format!("types: {filled} of {TYPES_MAX} built-in type entries filled; {}", ped_table(read, base))
}

/// The table _CREATE_PED looks its 32-bit model up in (`+0x1a3430`): a pointer at
/// [`PED_TABLE_RVA`] to {u32 group count, groups}; 0x1310-byte groups of 16 control bytes (full
/// when below 0x80) and 16 0x130-byte entries keyed by a u32 at +0.
pub const PED_TABLE_RVA: usize = 0x9e2_ff18;

pub fn ped_keys(read: Read, base: usize) -> Option<Vec<u32>> {
    let t = le(read, base + PED_TABLE_RVA, 8)? as usize;
    let groups = (le(read, t, 4)? as usize).min(4096);
    let data = le(read, t + 8, 8)? as usize;
    let mut keys = Vec::new();
    for g in 0..groups {
        let at = data + g * 0x1310;
        let Some(ctrl) = read(at, 16) else { continue };
        for (i, c) in ctrl.iter().enumerate() {
            if *c < 0x80
                && let Some(k) = le(read, at + 0x10 + i * 0x130, 4)
            {
                keys.push(k as u32);
            }
        }
    }
    Some(keys)
}

fn ped_table(read: Read, base: usize) -> String {
    match ped_keys(read, base) {
        None => "ped table not readable".into(),
        Some(k) => {
            let lows = lock(&PED_KEYS).iter().filter(|p| k.contains(&(**p as u32))).count();
            let first: Vec<String> = k.iter().take(12).map(|h| format!("{h:#010x}")).collect();
            *lock(&PED32) = k.clone();
            format!("ped table {} keys ({} ...); {lows} 64-bit ped keys match by their low half", k.len(), first.join(" "))
        }
    }
}

static PED32: Mutex<Vec<u32>> = Mutex::new(Vec::new());

pub fn queue_models() {
    *lock(&LINE) = None;
    MODELS.store(true, Relaxed);
}

/// Every key of the model table.
pub fn model_keys(read: Read, base: usize) -> Result<Vec<u64>, String> {
    let at = base + MODEL_BUCKETS_RVA;
    let n = le(read, at + 4, 4).ok_or("bucket count not readable")? as usize;
    if n == 0 || n > MAX_KEYS {
        return Err(format!("bucket count {n} out of range"));
    }
    let mut keys = Vec::new();
    for i in 0..n {
        let b = at + i * BUCKET;
        let (Some(c), Some(p)) = (le(read, b + 0xc, 4), le(read, b + 0x10, 8)) else { continue };
        if c == 0 || p == 0 || keys.len() + c as usize > MAX_KEYS {
            continue;
        }
        if let Some(raw) = read(p as usize, c as usize * 8) {
            keys.extend(raw.chunks_exact(8).map(|k| u64::from_le_bytes(k.try_into().expect("8 bytes"))));
        }
    }
    Ok(keys)
}

/// Keys sorted per game tick: the whole table at once stalled the game thread 6 s (part 25c).
pub const SORT_PER_TICK: usize = 2000;

/// The sort in progress: the table's keys and how far it got.
static SORT: Mutex<Option<(Vec<u64>, usize)>> = Mutex::new(None);

/// The cache of sorted keys (`trainer_models.txt` beside the finds file): a header naming the
/// build, then `veh <key>` and `ped <key>` lines.
pub fn cache_file() -> Option<std::path::PathBuf> {
    super::found::file().map(|f| f.with_file_name("trainer_models.txt"))
}

pub fn cache_text(build: &str, veh: &[u64], peds: &[u64]) -> String {
    let mut t = format!("# trainer models {build}\n");
    for k in veh {
        t.push_str(&format!("veh {k:016x}\n"));
    }
    for k in peds {
        t.push_str(&format!("ped {k:016x}\n"));
    }
    t
}

/// The cache's keys when it names `build`.
pub fn parse_cache(text: &str, build: &str) -> Option<(Vec<u64>, Vec<u64>)> {
    let mut lines = text.lines();
    if lines.next()? != format!("# trainer models {build}") {
        return None;
    }
    let (mut veh, mut peds) = (Vec::new(), Vec::new());
    for l in lines {
        let (kind, k) = l.split_once(' ')?;
        let k = u64::from_str_radix(k.trim(), 16).ok()?;
        match kind {
            "veh" => veh.push(k),
            "ped" => peds.push(k),
            _ => return None,
        }
    }
    Some((veh, peds))
}

fn build_name() -> String {
    super::image_base()
        .and_then(|b| {
            // SAFETY: the mapped title image's PE header, readable for the life of the process.
            let head = unsafe { std::slice::from_raw_parts(b as *const u8, 0x400) };
            super::pins::identity(head)
        })
        .map_or_else(|| "unknown".into(), |(t, s)| format!("{t:08x}-{s:x}"))
}

/// Loads the cached keys for this build; whether it had them.
pub fn load_cache() -> bool {
    let Some(text) = cache_file().and_then(|f| std::fs::read_to_string(f).ok()) else { return false };
    match parse_cache(&text, &build_name()) {
        Some((veh, peds)) if !veh.is_empty() => {
            *lock(&VEH_KEYS) = veh;
            *lock(&PED_KEYS) = peds;
            true
        }
        _ => false,
    }
}

/// The vehicle and ped keys (cached or sorted this run).
pub fn vehicle_keys() -> Vec<u64> {
    lock(&VEH_KEYS).clone()
}

pub fn ped_model_keys() -> Vec<u64> {
    lock(&PED_KEYS).clone()
}

/// One tick of the sort: starts it, sorts [`SORT_PER_TICK`] keys, and at the end keeps and caches
/// the result; the summary line once done.
fn classify(call: &mut Native) -> Option<String> {
    let mut sort = lock(&SORT);
    if sort.is_none() {
        if load_cache() {
            return Some(format!(
                "models: {} vehicles and {} peds from the cache",
                lock(&VEH_KEYS).len(),
                lock(&PED_KEYS).len()
            ));
        }
        let Some(base) = super::image_base() else { return Some("models: no title image".into()) };
        match model_keys(&live_read, base) {
            Ok(k) => {
                lock(&VEH_KEYS).clear();
                lock(&PED_KEYS).clear();
                *sort = Some((k, 0));
            }
            Err(e) => return Some(format!("models: {e}")),
        }
    }
    let (keys, at) = sort.as_mut().expect("set above");
    let end = (*at + SORT_PER_TICK).min(keys.len());
    for &k in &keys[*at..end] {
        if call(IS_MODEL_A_VEHICLE, &[k]).is_some_and(|r| r[0] & 0xff == 1) {
            lock(&VEH_KEYS).push(k);
        } else if call(IS_MODEL_A_PED, &[k]).is_some_and(|r| r[0] & 0xff == 1) {
            lock(&PED_KEYS).push(k);
        }
    }
    *at = end;
    if end < keys.len() {
        return None;
    }
    let total = keys.len();
    *sort = None;
    let (veh, peds) = (lock(&VEH_KEYS).clone(), lock(&PED_KEYS).clone());
    let saved = cache_file()
        .map(|f| std::fs::write(&f, cache_text(&build_name(), &veh, &peds)).map(|()| f))
        .map_or_else(|| "no cache file".into(), |r| r.map_or_else(|e| format!("not cached: {e}"), |f| format!("cached in {}", f.display())));
    let show = |v: &[u64]| v.iter().take(12).map(|k| format!("{k:#018x}")).collect::<Vec<_>>().join(" ");
    Some(format!(
        "models: {total} keys, {} vehicles ({} ...), {} peds ({} ...); {saved}",
        veh.len(),
        show(&veh),
        peds.len(),
        show(&peds)
    ))
}

/// The native a call in progress lends a script thread to (0: none).
static LENDING: AtomicU64 = AtomicU64::new(0);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn allowed() -> bool {
    std::env::var(VAR).is_ok_and(|v| v.trim() == "1")
}

/// Whether `hash` is the call in progress and asked for a lent script thread.
pub fn lends(hash: u64) -> bool {
    hash != 0 && LENDING.load(Relaxed) == hash
}

pub fn queue(spec: Spec) {
    *lock(&LINE) = None;
    *lock(&WANT) = Some(spec);
}

pub fn queue_dump() {
    *lock(&LINE) = None;
    DUMP.store(true, Relaxed);
}

/// The line of the last call or dump once it ran (the trainer script's check).
pub fn take_line() -> Option<String> {
    lock(&LINE).take()
}

/// The slots `spec` passes, `None` when an argument has no value now.
pub fn slots(
    spec: &Spec,
    player: Option<[u64; 2]>,
    last: [u64; 2],
    ahead: Option<[f32; 3]>,
    far: Option<[f32; 3]>,
) -> Option<Vec<u64>> {
    let mut out = Vec::new();
    for a in &spec.args {
        match a {
            Arg::Player => out.extend(player?),
            Arg::Last => out.extend(last),
            Arg::Last1 => out.push(last[0]),
            Arg::Ahead => out.extend(pack(ahead?)),
            Arg::Far => out.extend(pack(far?)),
            Arg::Veh(n) => out.push(*lock(&VEH_KEYS).get(*n)?),
            Arg::PedKey(n) => out.push(*lock(&PED_KEYS).get(*n)?),
            Arg::Ped32(n) => out.push(u64::from(*lock(&PED32).get(*n)?)),
            Arg::Int(n) => out.push(*n),
            Arg::Float(f) => out.push(u64::from(f.to_bits())),
        }
    }
    Some(out)
}

/// The game-thread step: one queued call or dump.
pub fn tick(call: &mut Native) {
    if DUMP.swap(false, Relaxed) {
        let line = match super::image_base() {
            Some(base) => dump(&live_read, base),
            None => "dump: no title image".into(),
        };
        *lock(&LINE) = Some(line);
    }
    if TYPES.swap(false, Relaxed) {
        let line = super::image_base().map_or_else(|| "types: no title image".into(), |b| types(&live_read, b));
        tracing::info!("mod menu: {line}");
        *lock(&LINE) = Some(line);
    }
    if MODELS.load(Relaxed)
        && let Some(line) = classify(call)
    {
        MODELS.store(false, Relaxed);
        tracing::info!("mod menu: {line}");
        *lock(&LINE) = Some(line);
    }
    let (lines, returned) = super::vmcall::take();
    if let Some(r) = returned {
        *lock(&LAST) = r;
    }
    for l in lines {
        tracing::info!("mod menu: {l}");
        *lock(&LINE) = Some(l);
    }
    let (line, made) = super::vmcall::poll();
    if let Some(e) = made {
        *lock(&LAST) = e;
    }
    if let Some(line) = line {
        let at = made.and_then(|e| coords(call, e));
        tracing::info!(
            "mod menu: {line}{}",
            at.map_or_else(String::new, |p| format!(", entity at {}", show(p)))
        );
    }
    let Some(spec) = lock(&WANT).take() else {
        return;
    };
    let me = player(call);
    let at = me.and_then(|p| coords(call, p));
    let ahead = at.map(|p| vehicle::in_view(p, vehicle::camera_forward()));
    let far = at.zip(ahead).map(|(p, a)| [2.0 * a[0] - p[0], 2.0 * a[1] - p[1], a[2]]);
    let line = match slots(&spec, me, *lock(&LAST), ahead, far) {
        None => format!(
            "call {:#018x}: an argument has no value now (no player?)",
            spec.hash
        ),
        Some(args) if spec.script || spec.hook => {
            let job = if spec.script {
                u32::try_from(spec.hash).ok().map(|offset| super::vmcall::Job::Script { offset, args: args.clone() })
            } else {
                super::native_entry(spec.hash).map(|entry| super::vmcall::Job::Native {
                    hash: spec.hash,
                    entry,
                    args: args.clone(),
                })
            };
            match job.ok_or("not in this build".to_string()).and_then(super::vmcall::queue) {
                Ok(()) => format!(
                    "call {:#x} args {args:x?} at {}: queued for the next script call",
                    spec.hash,
                    ahead.map_or_else(|| "?".into(), show)
                ),
                Err(e) => format!("call {:#x}: not queued ({e})", spec.hash),
            }
        }
        Some(args) => {
            if spec.lend {
                LENDING.store(spec.hash, Relaxed);
            }
            let r = call(spec.hash, &args);
            LENDING.store(0, Relaxed);
            match r {
                Some(r) => {
                    if r[0] | r[1] != 0 {
                        *lock(&LAST) = [r[0], r[1]];
                    }
                    format!(
                        "call {:#018x} args {args:x?} at {}: returned {:#x} {:#x} {:#x} {:#x}",
                        spec.hash,
                        ahead.map_or_else(|| "?".into(), show),
                        r[0],
                        r[1],
                        r[2],
                        r[3]
                    )
                }
                None => format!(
                    "call {:#018x} args {args:x?}: no call (faulted, refused or not in this build)",
                    spec.hash
                ),
            }
        }
    };
    tracing::info!("mod menu: {line}");
    *lock(&LINE) = Some(line);
}

fn le(read: Read, at: usize, n: usize) -> Option<u64> {
    let b = read(at, n)?;
    (b.len() == n).then(|| b.iter().rev().fold(0u64, |v, &x| v << 8 | u64::from(x)))
}

/// Bytes of each model record logged.
pub const RECORD: usize = 0x100;

/// Logs every loaded entry of the general store (`model key: record bytes`) and of the weapon
/// store (`key -> general key`); a summary line back.
pub fn dump(read: Read, base: usize) -> String {
    let mut general = 0;
    let mut weapons = 0;
    for (name, rva) in [
        ("general", vehicle::STORE_RVA),
        ("weapon", vehicle::VEHICLE_STORE_RVA),
    ] {
        let Some(hdr) = le(read, base + rva, 8).map(|h| h as usize) else {
            continue;
        };
        let (Some(count), Some(offs), Some(b)) = (
            le(read, hdr + 0x14, 4),
            le(read, hdr + 0x18, 8),
            le(read, base + vehicle::STORE_BASE_RVA, 8),
        ) else {
            continue;
        };
        let Some(raw) = read(offs as usize, count.min(8192) as usize * 4) else {
            continue;
        };
        for (i, o) in raw.chunks_exact(4).enumerate() {
            let o = u32::from_le_bytes(o.try_into().expect("4 bytes")) as usize;
            if o == 0 {
                continue;
            }
            let e = b as usize + o;
            let (Some(model), Some(key), Some(ld)) = (
                le(read, e + 0x10, 8),
                le(read, e + 0x20, 4),
                le(read, e + 0x19, 1),
            ) else {
                continue;
            };
            if ld != 1 || model == 0 {
                continue;
            }
            let model = model as usize;
            if name == "general" {
                general += 1;
                let rec = read(model, RECORD).map_or_else(|| "unreadable".into(), |r| hex(&r));
                let vt = le(read, model, 8).map_or(0, |v| (v as usize).wrapping_sub(base));
                tracing::info!("mod menu: dump general #{i} key {key:#010x} vt {vt:#x} rec {rec}");
            } else {
                weapons += 1;
                let gk = le(read, model + 0x10, 4).unwrap_or(0);
                tracing::info!("mod menu: dump weapon #{i} key {key:#010x} general {gk:#010x}");
            }
        }
    }
    format!("dump: {general} general and {weapons} weapon-store entries logged")
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_cache_round_trips_for_its_build_only() {
        let t = cache_text("6af783d4-b06d000", &[1, 0x3d45_e1e6_9ec0_9232], &[7]);
        assert_eq!(parse_cache(&t, "6af783d4-b06d000"), Some((vec![1, 0x3d45_e1e6_9ec0_9232], vec![7])));
        assert_eq!(parse_cache(&t, "other"), None);
        assert_eq!(parse_cache("# trainer models x\nboat 1\n", "x"), None);
    }

    #[test]
    fn specs_parse_into_slots() {
        let s = parse("!a301e31ade02065d:player,250,0x1fe1a8d2,0,1").unwrap();
        assert!(s.lend);
        assert_eq!(s.hash, 0xa301_e31a_de02_065d);
        let a = slots(&s, Some([7, 8]), [0; 2], None, None).unwrap();
        assert_eq!(a, vec![7, 8, 250, 0x1fe1_a8d2, 0, 1]);
        assert_eq!(slots(&s, None, [0; 2], None, None), None);
        let s = parse("c22a05a7045f73af:0x10,ahead,1.5f,-1").unwrap();
        assert!(!s.lend);
        let a = slots(&s, None, [9, 5], Some([1.0, 2.0, 3.0]), None).unwrap();
        assert_eq!(a[0], 0x10);
        assert_eq!(&a[1..3], &pack([1.0, 2.0, 3.0]));
        assert_eq!(a[3], u64::from(1.5f32.to_bits()));
        assert_eq!(a[4], u64::MAX);
        assert_eq!(parse("1:0xc703db5f").unwrap().args, vec![Arg::Int(0xc703_db5f)]);
        assert_eq!(
            parse("1:0xd058819f,0XFF,0xf,2f").unwrap().args,
            vec![Arg::Int(0xd058_819f), Arg::Int(0xff), Arg::Int(0xf), Arg::Float(2.0)]
        );
        assert_eq!(parse("1:veh3,pedkey0").unwrap().args, vec![Arg::Veh(3), Arg::PedKey(0)]);
        let s = parse("%18247:0x6b13b6b43f959856,ahead,0f").unwrap();
        assert!(s.script && !s.lend && !s.hook);
        assert!(parse("^338da2fb7665fb50:player").unwrap().hook);
        assert_eq!(s.hash, 0x1_8247);
        assert!(parse("zz:1").is_err());
        assert!(parse("12:what").is_err());
    }
}
