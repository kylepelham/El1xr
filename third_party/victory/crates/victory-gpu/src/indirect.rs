//! Indirect execution's arguments, bounded before the GPU reads them. The
//! title's own compute passes write most of them; a pass we drop or
//! translate wrongly leaves whatever the memory held, and a draw of four
//! billion vertices or a dispatch past the host's limits runs until the
//! host resets the display driver. So active records are copied and clamped
//! on the GPU into a device-local scratch buffer, just before execution, by a
//! compute shader of ours (HLSL compiled by the system's compiler; a 5.1
//! shader with its root signature inside), leaving the title's argument and
//! count buffers untouched.
//!
//! When a count buffer is given, threads at or past `min(max, count)` return
//! immediately without charging the list's budget or reading uninitialized
//! tail slots. Each list has a budget (2^27 vertex instances or threads,
//! groups counted as 64 threads, mesh groups as 128): active records past it
//! run empty, saturating without 32-bit wraparound so a list of thousands of
//! garbage records cannot run for seconds either.
//!
//! shortcut: the bounds (2^24 vertices, 2^26 vertex instances, 65,535
//! groups per dimension and 2^20 per dispatch, one-dimensional mesh
//! dispatches, the budget) cut legitimate work beyond them; raise them if
//! the title needs more.

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::s;

use crate::host::{HostList, host, transition};

const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=6, b0), SRV(t0, flags=DATA_VOLATILE), SRV(t1, flags=DATA_VOLATILE), UAV(u0, flags=DATA_VOLATILE), UAV(u1, flags=DATA_VOLATILE)"
cbuffer Record : register(b0) {
    uint kind;
    uint stride;
    uint records;
    uint args_offset;
    // Bit 0: a count buffer bounds the records. Bit 1: the records are a
    // window clamped ahead of their draws: one that asks for more than can
    // run is left empty and costs nothing. Bit 2: one dispatch, written as
    // SPLIT records of at most 65,535 groups in x each.
    uint has_count;
    uint count_offset;
};
ByteAddressBuffer src_args : register(t0);
ByteAddressBuffer count_buf : register(t1);
RWByteAddressBuffer dst_args : register(u0);
// The list's work so far (vertex instances, threads): past the budget,
// records run empty.
RWByteAddressBuffer budget : register(u1);
static const uint BUDGET = 1u << 27;
// Groups of one dispatch; more run empty.
static const uint GROUPS = 1u << 20;
static const uint SPLIT = 2;
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint eff_count = records;
    bool ahead = (has_count & 2u) != 0;
    bool split = (has_count & 4u) != 0;
    if ((has_count & 1u) != 0) {
        eff_count = min(eff_count, count_buf.Load(count_offset));
    }
    if (id.x >= eff_count) return;
    uint src_at = args_offset + id.x * stride;
    uint dst_at = id.x * stride;
    uint cost;
    uint2 draw_counts = uint2(0, 0);
    uint3 groups = uint3(0, 0, 0);
    if (kind <= 1) {
        // Draws: vertex or index count, then instances.
        uint2 asked = src_args.Load2(src_at);
        if (ahead && (asked.x > (1u << 24) || asked.y > (1u << 24))) {
            asked = uint2(0, 0);
        }
        uint count = min(asked.x, 1u << 24);
        uint instances = min(asked.y, (1u << 26) / max(count, 1u));
        cost = count * instances;
        draw_counts = uint2(count, instances);
    } else if (kind == 2) {
        uint3 asked = src_args.Load3(src_at);
        // Diagnostics, in the budget buffer's words after the mesh ones:
        // the largest x a compute record asked for, and the records that
        // run fewer groups in x than they asked for (cut to 65,535 below,
        // or emptied: the groups past it never run; a dispatch in parts
        // runs them). Not the garbage of a slot nothing wrote.
        bool plausible = asked.x <= (1u << 24) && asked.y <= 64u && asked.z <= 64u;
        uint noted;
        if (plausible) {
            budget.InterlockedMax(12, asked.x, noted);
        }
        uint3 g = min(asked, uint3(65535u, 65535u, 65535u));
        // In parts: one dimension, and not the garbage of an argument
        // nothing wrote.
        if (split && g.y <= 1u && g.z <= 1u && asked.x <= SPLIT * 65535u) {
            g.x = asked.x;
        }
        // x * y fits 32 bits; the whole count may not.
        if (g.z != 0 && g.x * g.y > GROUPS / g.z) {
            g = uint3(0, 0, 0);
        }
        if (plausible && asked.x > g.x) {
            budget.InterlockedAdd(16, 1u, noted);
        }
        cost = g.x * g.y * g.z * 64u;
        groups = g;
    } else {
        // Mesh dispatches: the console's are one-dimensional.
        uint3 g = src_args.Load3(src_at);
        if (g.x > 65535u && g.x <= (1u << 24) && g.y <= 1u && g.z <= 1u) {
            uint over_was;
            budget.InterlockedAdd(44, 1u, over_was);
            budget.InterlockedMax(48, g.x, over_was);
        }
        // Ahead of its draw, a record over the most a dispatch runs is a
        // slot the title has not filled (the title leaves all
        // ones there): empty, and not counted below either.
        if (ahead && g.x > 65535u) {
            g = uint3(0, 0, 0);
        }
        // Diagnostics, in the budget buffer's next words: the largest
        // group count a mesh record asked for, and the groups asked in all.
        uint was;
        budget.InterlockedMax(4, g.x, was);
        budget.InterlockedAdd(8, min(g.x, 1u << 24), was);
        g = uint3(min(g.x, 65535u), min(g.y, 1u), min(g.z, 1u));
        cost = g.x * g.y * g.z * 128u;
        groups = g;
    }
    bool over = false;
    if (cost > 0) {
        uint before;
        budget.InterlockedOr(0, 0, before);
        [allow_uav_condition]
        while (before < BUDGET) {
            uint next = (BUDGET - before <= cost) ? BUDGET : (before + cost);
            uint prev;
            budget.InterlockedCompareExchange(0, before, next, prev);
            if (prev == before) break;
            before = prev;
        }
        over = before >= BUDGET || BUDGET - before < cost;
    }
    if (kind <= 1) {
        if (over) {
            draw_counts = uint2(0, 0);
        }
        dst_args.Store2(dst_at, draw_counts);
        for (uint off = 8; off < stride; off += 4) {
            dst_args.Store(dst_at + off, src_args.Load(src_at + off));
        }
    } else {
        if (over) {
            groups = uint3(0, 0, 0);
        }
        if (split) {
            for (uint part = 0; part < SPLIT; part++) {
                uint before = part * 65535u;
                uint x = groups.x > before ? min(groups.x - before, 65535u) : 0u;
                dst_args.Store3(dst_at + part * 12u, uint3(x, groups.yz));
            }
            return;
        }
        dst_args.Store3(dst_at, groups);
        for (uint off = 12; off < stride; off += 4) {
            dst_args.Store(dst_at + off, src_args.Load(src_at + off));
        }
    }
}
"#;

struct Clamp {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    /// Its source reads runs clamped ahead ([`ahead_batch`]).
    runs: bool,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Clamp {}
// SAFETY: as above.
unsafe impl Sync for Clamp {}

fn clamp() -> Option<&'static Clamp> {
    static CLAMP: [std::sync::OnceLock<Option<Clamp>>; 3] =
        [const { std::sync::OnceLock::new() }; 3];
    let taking = rest::mode();
    CLAMP[taking as usize]
        .get_or_init(|| match make(taking) {
            Ok(c) => Some(c),
            Err(e) => {
                tracing::warn!(error = %e, "no argument clamp: indirect execution dropped");
                None
            }
        })
        .as_ref()
}

fn make(taking: rest::Rest) -> windows::core::Result<Clamp> {
    let device = &host().ok_or_else(windows::core::Error::empty)?.device;
    make_for(device, taking)
}

fn make_for(device: &ID3D12Device, taking: rest::Rest) -> windows::core::Result<Clamp> {
    make_for_runs(device, taking, ahead_batch::on())
}

/// [`make_for`] with a source that reads runs clamped ahead when `runs`.
fn make_for_runs(
    device: &ID3D12Device,
    taking: rest::Rest,
    runs: bool,
) -> windows::core::Result<Clamp> {
    let source = ahead_batch::clamp_source(SOURCE, runs);
    let source = budget::clamp_source(&source, budget::log2());
    let source = wide::clamp_source(&source, wide::on());
    let source = mesh_one::clamp_source(&source, mesh_one::on());
    let clamp = make_from(device, &rest::clamp_source(&source, taking), s!("clamp"))?;
    Ok(Clamp { runs, ..clamp })
}

fn make_from(
    device: &ID3D12Device,
    source: &str,
    name: windows::core::PCSTR,
) -> windows::core::Result<Clamp> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; out pointers ours.
    let compiled = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            name,
            None,
            None,
            s!("main"),
            s!("cs_5_1"),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = compiled {
        if let Some(errors) = errors {
            // SAFETY: the blob's own bytes.
            let text = unsafe {
                std::slice::from_raw_parts(
                    errors.GetBufferPointer().cast::<u8>(),
                    errors.GetBufferSize(),
                )
            };
            tracing::warn!("argument clamp: {}", String::from_utf8_lossy(text));
        }
        return Err(e);
    }
    let code = code.ok_or_else(windows::core::Error::empty)?;
    // SAFETY: the blob's own bytes; the root signature is inside the shader.
    unsafe {
        let bytes =
            std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
        let pso = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: bytes.as_ptr().cast(),
                BytecodeLength: bytes.len(),
            },
            ..Default::default()
        })?;
        Ok(Clamp { root, pso, runs: false })
    }
}

/// Minimum record byte stride for a supported PC indirect argument `kind`.
fn min_stride(kind: u32) -> Option<u32> {
    match kind {
        0 => Some(16),
        1 => Some(20),
        2 | 10 => Some(12),
        _ => None,
    }
}

/// Validates record alignment and returns the scratch byte size `stride * records`.
fn validate_layout(
    (kind, stride, records): (u32, u32, u32),
    src_offset: u64,
    count_offset: Option<u64>,
) -> Option<u64> {
    let min = min_stride(kind)?;
    if stride < min || !stride.is_multiple_of(4) || !src_offset.is_multiple_of(4) {
        return None;
    }
    if count_offset.is_some_and(|off| !off.is_multiple_of(4)) {
        return None;
    }
    let bytes = u64::from(stride).checked_mul(u64::from(records))?;
    (bytes <= u64::from(u32::MAX)).then_some(bytes)
}

/// Records, in `list`, the non-destructive clamp of up to `records` records of
/// `kind` (PC argument numbering) `stride` bytes apart from `src` (and bounded
/// by the 32-bit count in `count` when given) into a device-local scratch
/// buffer, leaving that scratch buffer in `INDIRECT_ARGUMENT` at offset `0`.
/// Replaces the list's compute root signature and pipeline (callers bind
/// theirs after). `None` if the clamp or alignment is not available.
pub(crate) fn bound(
    list: &HostList,
    src: (&ID3D12Resource, u64),
    count: Option<(&ID3D12Resource, u64)>,
    spec: (u32, u32, u32),
) -> Option<ID3D12Resource> {
    let bytes = validate_layout(spec, src.1, count.map(|(_, off)| off))?;
    let (c, budget, (dst, from)) = (clamp()?, list.budget()?, list.indirect_scratch(bytes)?);
    recorded(
        list,
        record_clamp_with(
            c,
            &list.list,
            (&dst, from),
            (scoped_uav::wanted(list, budget), budget),
            src,
            count,
            spec,
            0,
        ),
        dst,
    )
}

/// `dst` if the clamp into it was recorded: it is left readable as
/// arguments (until the next clamp or the list's close).
fn recorded(list: &HostList, recorded: bool, dst: ID3D12Resource) -> Option<ID3D12Resource> {
    recorded.then(|| {
        list.indirect_readable();
        dst
    })
}

/// [`bound`] for a window of records clamped ahead of the draws that will
/// read them (`crate::draw`'s windows; no count buffer). The records past
/// the ones the title filled are whatever the buffer holds, and each
/// record clamped charges the list's budget when it is clamped: a slot of
/// all ones, clamped to the most a mesh dispatch runs (65,535 groups),
/// charged a sixteenth of the budget, so sixteen of them emptied every
/// draw of the list after them (run 93: "the largest group count asked for
/// 4294967295", 43 to 153 such records a frame). Here a record that asks
/// for more than can run is left empty and charges nothing; a record
/// clamped alone is clamped and charged as before.
pub(crate) fn bound_ahead(
    list: &HostList,
    src: (&ID3D12Resource, u64),
    spec: (u32, u32, u32),
) -> Option<ID3D12Resource> {
    let bytes = validate_layout(spec, src.1, None)?;
    let (c, budget, (dst, from)) = (clamp()?, list.budget()?, list.indirect_scratch(bytes)?);
    recorded(
        list,
        record_clamp_with(
            c,
            &list.list,
            (&dst, from),
            (scoped_uav::wanted(list, budget), budget),
            src,
            None,
            spec,
            AHEAD,
        ),
        dst,
    )
}

/// (Neptune) `VICTORY_CLAMP_AFTER_WRITER=1` (off by default): a single indirect record that an
/// earlier shader of its list may write is not clamped by a pass of its own. A pass of ours
/// ([`sanitized`]) rewrites, in place in the title's buffer, every record of the records the
/// title has read as arguments (learned in this and the last two frames) that overlaps a range
/// shaders of the list declared written since the buffer's last pass, and the draw executes
/// the record raw. The pass runs at the first reader after the writers, not at each writer:
/// any number of writers before it share one pass.
pub(crate) fn after_writer() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_CLAMP_AFTER_WRITER").is_some_and(|v| v == "1"))
}

/// (El1xr) `VICTORY_RAW_INDIRECT_BARRIER=1` (off by default): before a raw or post-writer
/// `ExecuteIndirect` reads a buffer that shaders (or the sanitizer pass) wrote on the same list,
/// transition that buffer `UNORDERED_ACCESS -> INDIRECT_ARGUMENT` (and back to `COMMON` after)
/// so the GPU command processor sees the UAV writes on NVIDIA hardware.
pub(crate) fn raw_barrier() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_RAW_INDIRECT_BARRIER").is_some_and(|v| v == "1"))
}

/// Since the last frame line: sanitize passes, records they covered, records they made empty
/// (counted on the card, taken at a later submission), readers run raw, readers that fell back.
pub(crate) static SAN: [std::sync::atomic::AtomicU64; 5] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 5];

/// Why readers did not run raw: [0] a record seen for the first time (not learned before),
/// [1] not written by shaders of its list, [2..7] no pass possible (no sanitizer, no budget
/// buffer, record outside the copy or misaligned or offset over u32, copy's address
/// misaligned, no scratch), [7] pass done but record not clean.
pub(crate) static WHY: [std::sync::atomic::AtomicU64; 8] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 8];

/// Records the title read as arguments (single, no count): title address to kind and the frame
/// of the last read, kept two frames.
static LEARNED: std::sync::Mutex<(u64, std::collections::BTreeMap<usize, (u32, u64)>)> =
    std::sync::Mutex::new((0, std::collections::BTreeMap::new()));

/// Notes a single record of `kind` the title reads at `at`.
pub(crate) fn learn(at: usize, kind: u32) {
    let known = LEARNED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .1
        .contains_key(&at);
    if !known {
        WHY[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    let frame = crate::frame::current();
    let mut learned = LEARNED.lock().unwrap_or_else(|e| e.into_inner());
    if learned.0 != frame {
        learned.0 = frame;
        learned.1.retain(|_, v| v.1 + 2 >= frame);
    }
    learned.1.insert(at, (kind, frame));
}

#[cfg(test)]
mod san_tests;

pub(crate) mod budget;

pub(crate) mod rest;

pub(crate) mod raw_check;

/// What a list knows of its records: the writes it declared (range, with the order number of
/// its latest declaration), the order number of each copy's last pass (by [`Shadow::id`]), and
/// the records that pass covered (kind and order number). A record is clean when no write
/// that overlaps it was declared after the pass that covered it.
#[derive(Default)]
pub(crate) struct San {
    seq: u64,
    // (cpuhot; CPU audit round 6 #12) `bind_hash` maps, not SipHash: root UAV binds add to
    // `writes` on every bind. Their order was already the hasher's (a random seed).
    writes: crate::bind_hash::Map<(usize, usize), u64>,
    passed: crate::bind_hash::Map<u64, u64>,
    clean: crate::bind_hash::Map<usize, (u32, u64)>,
    raw_flushed: crate::bind_hash::Map<u64, u64>,
}

impl San {
    /// As `San::default()`, keeping the maps' room (a list reset).
    pub(crate) fn clear(&mut self) {
        let San { seq, writes, passed, clean, raw_flushed } = self;
        *seq = 0;
        writes.clear();
        passed.clear();
        clean.clear();
        raw_flushed.clear();
    }

    /// Nothing known (as a default one).
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.seq == 0 && self.writes.is_empty() && self.passed.is_empty() && self.clean.is_empty() && self.raw_flushed.is_empty()
    }

    /// Shaders of the list write `[from, to)` from here on.
    pub(crate) fn wrote(&mut self, from: usize, to: usize) {
        self.seq += 1;
        self.writes.insert((from, to), self.seq);
    }

    /// Up to 8 declared write ranges, for the log.
    pub(crate) fn ranges(&self) -> Vec<(usize, usize)> {
        self.writes.keys().copied().take(8).collect()
    }

    fn is_clean(&self, at: usize, kind: u32, size: usize) -> bool {
        self.clean.get(&at).is_some_and(|&(k, s)| {
            k == kind
                && !self
                    .writes
                    .iter()
                    .any(|(&(from, to), &w)| w > s && from < at + size && at < to)
        })
    }

    /// The write sequence that must be flushed `UNORDERED_ACCESS -> INDIRECT_ARGUMENT`
    /// before a raw `ExecuteIndirect` reads `[from, to)` of `copy_id`, or `None` if no
    /// shader write (overlapping `[from, to)`) or sanitizer pass touched `copy_id` since
    /// its last flush on this list.
    pub(crate) fn flush_seq(&self, copy_id: u64, from: usize, to: usize) -> Option<u64> {
        let flushed = self.raw_flushed.get(&copy_id).copied().unwrap_or(0);
        let write = self
            .writes
            .iter()
            .filter(|&(&(a, b), _)| a < to && from < b)
            .map(|(_, &w)| w)
            .max()
            .unwrap_or(0);
        let san = self.passed.get(&copy_id).copied().unwrap_or(0);
        let latest = write.max(san);
        (latest > flushed).then_some(latest)
    }

    /// Records that `copy_id` was flushed `UNORDERED_ACCESS -> INDIRECT_ARGUMENT -> COMMON`
    /// through sequence `seq`.
    pub(crate) fn mark_flushed(&mut self, copy_id: u64, seq: u64) {
        let e = self.raw_flushed.entry(copy_id).or_insert(0);
        if seq > *e {
            *e = seq;
        }
    }
}

const SANITIZE: &str = r#"
#define RS "RootConstants(num32BitConstants=1, b0), SRV(t0), UAV(u0), UAV(u1)"
cbuffer Sweep : register(b0) { uint records; };
// Per record: byte offset in `args`, kind (0 draw, 1 indexed, else mesh).
ByteAddressBuffer table : register(t0);
RWByteAddressBuffer args : register(u0);
// The list's note words: word 5 counts the records made empty.
RWByteAddressBuffer note : register(u1);
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= records) return;
    uint2 e = table.Load2(id.x * 8);
    bool bad;
    if (e.y <= 1) {
        uint2 v = args.Load2(e.x);
        bad = v.x > (1u << 24) || v.y > (1u << 24) || (v.y != 0 && v.x > (1u << 26) / v.y);
        if (bad) args.Store2(e.x, uint2(0, 0));
    } else {
        uint3 g = args.Load3(e.x);
        if (g.x > 65535u && g.x <= (1u << 24) && g.y <= 1u && g.z <= 1u) {
            uint over_was;
            note.InterlockedAdd(44, 1u, over_was);
            note.InterlockedMax(48, g.x, over_was);
        }
        bad = g.x > 65535u || g.y > 65535u || g.z > 65535u;
        if (!bad && g.z != 0) bad = g.x * g.y > (1u << 22) / g.z;
        if (bad) args.Store3(e.x, uint3(0, 0, 0));
    }
    if (bad) {
        uint was;
        note.InterlockedAdd(20, 1u, was);
    }
}
"#;

fn sanitizer() -> Option<&'static Clamp> {
    static S: std::sync::OnceLock<Option<Clamp>> = std::sync::OnceLock::new();
    S.get_or_init(|| {
        let device = &host()?.device;
        let source = mesh_one::sanitize_source(SANITIZE, mesh_one::on());
        make_from(device, &source, s!("sanitize"))
            .map_err(|e| tracing::warn!(error = %e, "no argument sanitizer"))
            .ok()
    })
    .as_ref()
}

/// Makes the record of `kind` (0, 1 or 10) at title address `at` of `args` safe to execute raw
/// in `list`: clean already, or after a pass that rewrites out-of-range records (more than 2^24
/// vertices or instances, more than 2^26 vertex instances, more than 65,535 mesh groups in a
/// dimension or 2^22 in all) as empty, in place. Returns (safe, a pass was recorded: the
/// list's compute pipeline and root signature are ours now). Not safe: the caller clamps.
pub(crate) fn sanitized(
    list: &HostList,
    args: &crate::shadow::Shadow,
    at: u64,
    kind: u32,
) -> (bool, bool) {
    let Some(size) = min_stride(kind) else {
        return (false, false);
    };
    if list.with_san(|s| s.is_clean(at as usize, kind, size as usize)) {
        return (true, false);
    }
    let ran = pass(list, args, at, kind);
    let why = std::sync::atomic::Ordering::Relaxed;
    match ran {
        Err(i) => {
            WHY[2 + i].fetch_add(1, why);
            (false, false)
        }
        Ok(()) if !list.with_san(|s| s.is_clean(at as usize, kind, size as usize)) => {
            WHY[7].fetch_add(1, why);
            (false, true)
        }
        Ok(()) => (true, true),
    }
}

/// `Err`: the index of the reason (see [`WHY`], from 2).
fn pass(list: &HostList, args: &crate::shadow::Shadow, at: u64, kind: u32) -> Result<(), usize> {
    /// The most records of one pass (others stay unclean and are clamped).
    const MOST: usize = 1 << 15;
    let c = sanitizer().ok_or(0usize)?;
    let budget = list.budget().ok_or(1usize)?;
    let (start, len) = args.span();
    let (lo, hi) = (start as usize, (start + len) as usize);
    let (seq, ranges) = list.with_san(|s| {
        let marker = s.passed.get(&args.id()).copied().unwrap_or(0);
        let ranges: Vec<(usize, usize)> = s
            .writes
            .iter()
            .filter(|&(&(from, to), &w)| w > marker && from < hi && lo < to)
            .map(|(&(from, to), _)| (from.max(lo), to.min(hi)))
            .collect();
        (s.seq, ranges)
    });
    // The reader's own record always, and the learned ones in what was written since.
    let mut records = std::collections::HashMap::new();
    {
        let learned = LEARNED.lock().unwrap_or_else(|e| e.into_inner());
        for (from, to) in ranges {
            for (&a, &(k, _)) in learned.1.range(from..to) {
                if records.len() < MOST {
                    records.insert(a, k);
                }
            }
        }
    }
    records.insert(at as usize, kind);
    let mut table: Vec<[u32; 2]> = Vec::with_capacity(records.len());
    let mut taken: Vec<(usize, u32)> = Vec::with_capacity(records.len());
    for (&a, &k) in &records {
        let size = min_stride(k).ok_or(2usize)?;
        let off = args.offset(a as u64);
        if a < lo
            || a + size as usize > hi
            || !off.is_multiple_of(4)
            || off + u64::from(size) > u64::from(u32::MAX)
        {
            // The reader's own record must pass; a learned one may just stay unclean.
            if a == at as usize {
                return Err(2);
            }
            continue;
        }
        table.push([off as u32, if k <= 1 { k } else { 10 }]);
        taken.push((a, k));
    }
    // SAFETY: a live buffer.
    let buffer = unsafe { args.buffer.GetGPUVirtualAddress() };
    if !buffer.is_multiple_of(4) || !budget.is_multiple_of(4) {
        return Err(3);
    }
    let (gpu, ptr) = list.scratch(table.len() as u64 * 8).ok_or(4usize)?;
    let n = table.len() as u32;
    // SAFETY: the list's own upload memory, `n` entries of 8 bytes; an open list; our root
    // signature and pipeline; a live buffer of the title's copy, which shaders of the list
    // write the same way. Earlier writes are waited for before, ours before the draw reads.
    unsafe {
        std::ptr::copy_nonoverlapping(table.as_ptr().cast::<u8>(), ptr, table.len() * 8);
        let l = &list.list;
        // Stamped only here: a reader whose record is clean records nothing.
        #[cfg(windows)]
        crate::gpucost::mark(l, || "ours: indirect sanitize after writer");
        l.ResourceBarrier(&[uav_barrier()]);
        l.SetComputeRootSignature(&c.root);
        l.SetPipelineState(&c.pso);
        l.SetComputeRoot32BitConstants(0, 1, (&raw const n).cast(), 0);
        l.SetComputeRootShaderResourceView(1, gpu);
        l.SetComputeRootUnorderedAccessView(2, buffer);
        l.SetComputeRootUnorderedAccessView(3, budget);
        l.Dispatch(n.div_ceil(64), 1, 1);
        l.ResourceBarrier(&[uav_barrier()]);
    }
    list.with_san(|s| {
        s.seq += 1;
        s.passed.insert(args.id(), s.seq);
        for (a, k) in taken {
            s.clean.insert(a, (k, seq));
        }
    });
    SAN[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    SAN[1].fetch_add(u64::from(n), std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

/// The parts [`bound_split`] makes of a dispatch, the most groups of each,
/// and the bytes between them.
pub(crate) const SPLIT: u32 = 2;
pub(crate) const PART: u32 = 65_535;
pub(crate) const PART_BYTES: u64 = 12;

/// [`bound`] for one dispatch that a program with a group base runs
/// (`victory_shader::emit::USER_GROUP_BASE`): [`SPLIT`] records follow each
/// other in the scratch buffer, of which the first has the first [`PART`]
/// groups in x and the next the ones after (empty if there are none). The
/// console runs 115,200 groups in one dispatch (the title's final
/// gather of indirect light: 8 for each 16x16 tile of 2560x1440); clamped
/// to what the host runs, the tiles at the bottom of the screen kept what
/// they showed before.
pub(crate) fn bound_split(list: &HostList, src: (&ID3D12Resource, u64)) -> Option<ID3D12Resource> {
    let spec = (2, 12, 1);
    validate_layout(spec, src.1, None)?;
    let (c, budget) = (clamp()?, list.budget()?);
    let (dst, from) = list.indirect_scratch(u64::from(SPLIT) * PART_BYTES)?;
    recorded(
        list,
        record_clamp_with(
            c,
            &list.list,
            (&dst, from),
            (scoped_uav::wanted(list, budget), budget),
            src,
            None,
            spec,
            IN_PARTS,
        ),
        dst,
    )
}

/// (El1xr) `VICTORY_SPLIT_AHEAD=1`: a dispatch split into parts
/// ([`bound_split`]) whose record nothing the list has recorded so far lets
/// its shaders write is clamped in the list's prelude with the other records
/// clamped ahead ([`record_ahead`]) instead of by a pass of its own before it
/// (default: in place, as before). In place, each of some 287 a frame was a dispatch of
/// ours between two waits for every earlier shader write (1.49 ms of the
/// card a frame in `VICTORY_GPU_COST`). Its values and guards: [`split_ahead`](mod@split_ahead).
pub(crate) fn split_ahead() -> bool {
    split_ahead::guards().is_some()
}

pub(crate) mod split_ahead;

pub(crate) mod wide;

pub(crate) mod mesh_one;

mod ahead_batch;

/// (El1xr) `VICTORY_SPLIT_RAW=1` (off by default): a dispatch that would be split into parts
/// ([`bound_split`]) runs in one piece from the title's own record, as the other indirect
/// records do with `VICTORY_INDIRECT_RAW=2`: no pass of ours and no waits for every earlier
/// shader write before and after it (in place, some 260-290 such dispatches a frame were 1.49 ms
/// of the card in `VICTORY_GPU_COST`, as "ours: indirect clamp in place"). The program's group
/// base stays 0. Over 65,535 groups in x (about one record a frame, up to 115,200) this counts
/// on the card running every group of the record, which the RTX 5090 does
/// (`split_raw_tests`); D3D12 leaves it undefined. No bound on the record's groups either.
pub(crate) fn split_raw() -> bool {
    static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_SPLIT_RAW");
    ON.get_bool()
}

/// Since the last frame line: dispatches run in one piece by [`split_raw`].
pub(crate) static SPLIT_RAW: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Executes the [`SPLIT`] parts of a dispatch clamped into `records` at the
/// byte `at`, the program's group base (root parameter `param`, word
/// `dword`) set to each part's first group, and back to 0 after.
pub(crate) fn execute_parts(
    l: &ID3D12GraphicsCommandList,
    (param, dword): (u32, u32),
    signature: &ID3D12CommandSignature,
    (records, at): (&ID3D12Resource, u64),
) {
    // SAFETY: an open list with the dispatch's pipeline and roots set; the
    // list keeps `records`, left as arguments by its clamp.
    unsafe {
        for part in 0..SPLIT {
            l.SetComputeRoot32BitConstant(param, part * PART, dword);
            let from = at + u64::from(part) * PART_BYTES;
            l.ExecuteIndirect(signature, 1, records, from, None, 0);
        }
        l.SetComputeRoot32BitConstant(param, 0, dword);
    }
}

/// Bits of the clamp's `has_count`.
const AHEAD: u32 = 2;
const IN_PARTS: u32 = 4;

/// [`record_clamp_with`] of a scratch buffer in the common state.
#[cfg(test)]
fn record_clamp(
    c: &Clamp,
    l: &ID3D12GraphicsCommandList,
    dst: &ID3D12Resource,
    budget: u64,
    src: (&ID3D12Resource, u64),
    count: Option<(&ID3D12Resource, u64)>,
    spec: (u32, u32, u32),
) -> bool {
    record_clamp_as(
        c,
        l,
        (dst, D3D12_RESOURCE_STATE_COMMON),
        budget,
        src,
        count,
        spec,
        0,
    )
}

/// [`record_clamp_with`] with the budget buffer unknown (the null wait).
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn record_clamp_as(
    c: &Clamp,
    l: &ID3D12GraphicsCommandList,
    dst: (&ID3D12Resource, D3D12_RESOURCE_STATES),
    budget: u64,
    src: (&ID3D12Resource, u64),
    count: Option<(&ID3D12Resource, u64)>,
    spec: (u32, u32, u32),
    how: u32,
) -> bool {
    record_clamp_with(c, l, dst, (None, budget), src, count, spec, how)
}

/// Records the clamp into `dst`, in state `from` (common, or indirect
/// argument as the clamp before left it: the executions since have read
/// it), and leaves it in the indirect-argument state. `how`: 0, records as
/// given ([`bound`]); [`AHEAD`], the records are a window clamped ahead of
/// their draws ([`bound_ahead`]); [`IN_PARTS`], one dispatch in parts
/// ([`bound_split`]).
/// `budget_buf`: the buffer the budget words lie in when the wait before
/// the clamp is to be scoped ([`scoped_uav::wanted`]).
#[allow(clippy::too_many_arguments)]
fn record_clamp_with(
    c: &Clamp,
    l: &ID3D12GraphicsCommandList,
    (dst, from): (&ID3D12Resource, D3D12_RESOURCE_STATES),
    (budget_buf, budget): (Option<&ID3D12Resource>, u64),
    (src, src_offset): (&ID3D12Resource, u64),
    count: Option<(&ID3D12Resource, u64)>,
    (kind, stride, records): (u32, u32, u32),
    how: u32,
) -> bool {
    let Some(bytes) = validate_layout(
        (kind, stride, records),
        src_offset,
        count.map(|(_, off)| off),
    ) else {
        return false;
    };
    // SAFETY: live D3D12 buffer resources.
    let (src_base, dst_gpu) = unsafe { (src.GetGPUVirtualAddress(), dst.GetGPUVirtualAddress()) };
    if !src_base.is_multiple_of(4) || !dst_gpu.is_multiple_of(4) || !budget.is_multiple_of(4) {
        return false;
    }
    let (src_gpu, args_offset) = match src_offset
        .checked_add(bytes)
        .filter(|&end| end <= u64::from(u32::MAX))
    {
        Some(_) => (src_base, src_offset as u32),
        None => {
            let Some(rebased) = src_base.checked_add(src_offset) else {
                return false;
            };
            (rebased, 0)
        }
    };
    let (count_gpu, has_count, count_offset) = match count {
        Some((buf, off)) => {
            // SAFETY: a live D3D12 buffer resource.
            let base = unsafe { buf.GetGPUVirtualAddress() };
            if !base.is_multiple_of(4) {
                return false;
            }
            match off.checked_add(4).filter(|&end| end <= u64::from(u32::MAX)) {
                Some(_) => (base, 1u32, off as u32),
                None => {
                    let Some(rebased) = base.checked_add(off) else {
                        return false;
                    };
                    (rebased, 1u32, 0u32)
                }
            }
        }
        None => (src_gpu, 0u32, 0u32),
    };
    let constants = [
        kind,
        stride,
        records,
        args_offset,
        has_count | how,
        count_offset,
    ];
    // SAFETY: an open list; our root signature and pipeline; live source,
    // count, scratch destination, and budget buffers. `src` and `count` stay
    // in `COMMON` / `GENERIC_READ` via implicit buffer promotion while `dst`
    // transitions `from -> UNORDERED_ACCESS -> INDIRECT_ARGUMENT` (`from`:
    // `COMMON`, or `INDIRECT_ARGUMENT` after earlier executions, whose reads
    // the move to `UNORDERED_ACCESS` waits for).
    // Diagnostics: counted; `VICTORY_BARRIER_TEST=indirect` leaves the two
    // waits for every earlier shader write out (the state changes stay).
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(crate::copystat::C::IndirectBounded, 1);
    #[cfg(feature = "diagnostics")]
    let waits = crate::copystat::barrier_test() & 2 == 0;
    #[cfg(not(feature = "diagnostics"))]
    let waits = true;
    // (trustno1 #2360) `VICTORY_CLAMP_SCOPED_UAV=1`: the wait before is on
    // the buffers the clamp reads and charges only ([`scoped_uav`]).
    let scoped = budget_buf
        .filter(|_| waits)
        .and_then(|budget_buf| scoped_uav::buffers(src, count.map(|(b, _)| b), budget_buf));
    let (first, first_len) = scoped_uav::entry(
        waits,
        scoped.as_ref().map(|(b, n)| &b[..*n]),
        dst,
        from,
    );
    let second = [
        uav_barrier(),
        transition(
            dst,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT,
        ),
    ];
    // (Androtim/MiniVI #64, 92959cd6) After the clamp, transitioning `dst`
    // `UNORDERED_ACCESS -> INDIRECT_ARGUMENT` already orders the clamp's writes
    // to `dst` before `ExecuteIndirect`, and `budget` is ordered by the next
    // clamp's entry barrier (and by `card_budget::end_run` at list close).
    // With `VICTORY_CLAMP_NO_GLOBAL_UAV=1` we skip the redundant global NULL
    // `uav_barrier()` after the clamp so unrelated in-flight GPU work is not
    // stalled ~2,000 times per frame.
    let skip_after = clamp_after_skip(waits, clamp_no_global_uav());
    unsafe {
        // Earlier shader writes (the title's argument and count passes) first.
        l.ResourceBarrier(&first[..first_len]);
        if records > 0 {
            l.SetComputeRootSignature(&c.root);
            l.SetPipelineState(&c.pso);
            l.SetComputeRoot32BitConstants(0, 6, constants.as_ptr().cast(), 0);
            l.SetComputeRootShaderResourceView(1, src_gpu);
            l.SetComputeRootShaderResourceView(2, count_gpu);
            l.SetComputeRootUnorderedAccessView(3, dst_gpu);
            l.SetComputeRootUnorderedAccessView(4, budget);
            l.Dispatch(records.div_ceil(64), 1, 1);
        }
        l.ResourceBarrier(&second[skip_after..]);
    }
    true
}

/// (Androtim/MiniVI #64) `VICTORY_CLAMP_NO_GLOBAL_UAV=1` (live, off by default):
/// skips the redundant global NULL UAV barrier after `record_clamp_as`, keeping
/// only the `UNORDERED_ACCESS -> INDIRECT_ARGUMENT` transition on `dst`.
pub(super) fn clamp_no_global_uav() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_CLAMP_NO_GLOBAL_UAV");
    ON.get_bool()
}

/// Index into `second = [uav_barrier(), transition(dst)]` in [`record_clamp_with`].
#[inline]
const fn clamp_after_skip(waits: bool, no_global_uav: bool) -> usize {
    if !waits || no_global_uav { 1 } else { 0 }
}

/// (Neptune) A record clamped ahead of its list ([`record_ahead`]): the
/// host copy it is read from, its byte offset there, its kind and stride.
/// Its place among the list's ahead slots is its place in the list of them.
pub(crate) type Ahead = (ID3D12Resource, u64, u32, u32);

/// Bytes of one ahead slot (a record's stride is at most this), and the
/// slots of one buffer of them.
pub(crate) const AHEAD_SLOT: u64 = 64;
pub(crate) const AHEAD_SLOTS: u64 = 1024;

/// Whether a single record of `kind`, `stride` bytes long at `offset`, can
/// be clamped ahead.
pub(crate) fn ahead_layout(kind: u32, stride: u32, offset: u64) -> bool {
    u64::from(stride) <= AHEAD_SLOT
        && clamp().is_some()
        && validate_layout((kind, stride, 1), offset, None).is_some()
}

/// (Neptune) Records, in a list's prelude `l`, the clamps of the single
/// records its draws read (`jobs`, in the order of their slots) into the
/// list's ahead buffers (`chunks`; the flag: the buffer was left in the
/// indirect-argument state by an earlier prelude), and leaves the buffers
/// in that state for the draws.
///
/// Before, each such record was clamped where it was drawn: a compute
/// dispatch between two waits for every earlier shader write, with our
/// compute pipeline set and the title's set again, between every two of
/// some 5,000 mesh draws a frame; on the card that was most of what a draw
/// cost (16-21 microseconds each, 83-97 ms a frame in the timing runs of
/// 2026-11-24). Here the same dispatches stand one after the other ahead
/// of the list, between one wait before them and one after, and the list
/// draws without leaving its pipeline.
///
/// What makes that the same: a record goes here only while nothing the
/// list has recorded so far lets its shaders write the record's memory
/// (`HostList::gpu_written`), so what the card holds there when the
/// prelude runs is what it would hold at the draw; what the title's CPU
/// side wrote is in the host copy before any list of the submission runs.
/// The budget is charged in the prelude, in the order of the draws.
pub(crate) fn record_ahead(
    l: &ID3D12GraphicsCommandList,
    budget: u64,
    chunks: &mut [(ID3D12Resource, bool)],
    jobs: &[Ahead],
) {
    if let Some(c) = clamp() {
        record_ahead_with(c, l, budget, chunks, jobs);
    }
}

pub(crate) mod card_budget;

pub(crate) mod scoped_uav;

/// [`record_ahead`] with the clamp `c`.
fn record_ahead_with(
    c: &Clamp,
    l: &ID3D12GraphicsCommandList,
    budget: u64,
    chunks: &mut [(ID3D12Resource, bool)],
    jobs: &[Ahead],
) {
    let used = jobs.len().div_ceil(AHEAD_SLOTS as usize).min(chunks.len());
    if used == 0 || !budget.is_multiple_of(4) {
        return;
    }
    let mut first = vec![uav_barrier()];
    let mut second = vec![uav_barrier()];
    for (buffer, argument) in &chunks[..used] {
        // (racefix) After its submission ended the buffer decayed to
        // `COMMON`; naming the indirect-argument state here is still well
        // formed: a buffer in `COMMON` is promoted to it (the debug layer,
        // GPU-based validation too, takes it: `debug_layer_tests`).
        let from = if *argument {
            D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT
        } else {
            D3D12_RESOURCE_STATE_COMMON
        };
        first.push(transition(
            buffer,
            from,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        ));
        second.push(transition(
            buffer,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT,
        ));
    }
    // SAFETY: an open list; our root signature and pipeline; live source
    // buffers (the list holds them), our ahead buffers and the list's budget.
    unsafe {
        l.ResourceBarrier(&first);
        l.SetComputeRootSignature(&c.root);
        l.SetPipelineState(&c.pso);
        l.SetComputeRootUnorderedAccessView(4, budget);
        if c.runs {
            record_runs(l, chunks, jobs);
            l.ResourceBarrier(&second);
            for chunk in &mut chunks[..used] {
                chunk.1 = true;
            }
            return;
        }
        for (index, (src, offset, kind, stride)) in jobs.iter().enumerate() {
            let Some((buffer, _)) = chunks.get(index / AHEAD_SLOTS as usize) else {
                break;
            };
            let at = index as u64 % AHEAD_SLOTS * AHEAD_SLOT;
            let (src_base, dst_gpu) = (
                src.GetGPUVirtualAddress(),
                buffer.GetGPUVirtualAddress() + at,
            );
            if !src_base.is_multiple_of(4) {
                continue;
            }
            let (src_gpu, args_offset) = match offset
                .checked_add(u64::from(*stride))
                .filter(|&end| end <= u64::from(u32::MAX))
            {
                Some(_) => (src_base, *offset as u32),
                None => (src_base.wrapping_add(*offset), 0),
            };
            // A dispatch here is one split into parts ([`split_ahead`]).
            let how = if *kind == 2 { IN_PARTS } else { 0 };
            let constants = [*kind, *stride, 1u32, args_offset, how, 0];
            l.SetComputeRoot32BitConstants(0, 6, constants.as_ptr().cast(), 0);
            l.SetComputeRootShaderResourceView(1, src_gpu);
            l.SetComputeRootShaderResourceView(2, src_gpu);
            l.SetComputeRootUnorderedAccessView(3, dst_gpu);
            l.Dispatch(1, 1, 1);
        }
        l.ResourceBarrier(&second);
    }
    for chunk in &mut chunks[..used] {
        chunk.1 = true;
    }
}

/// (`VICTORY_AHEAD_BATCH`) [`record_ahead_with`]'s dispatches, one per run of `jobs`
/// ([`ahead_batch::runs`]); a record alone as before.
///
/// # Safety
/// As [`record_ahead_with`]'s, with the clamp, its root signature and the budget set.
unsafe fn record_runs(l: &ID3D12GraphicsCommandList, chunks: &[(ID3D12Resource, bool)], jobs: &[Ahead]) {
    use windows::core::Interface;
    let plan: Vec<ahead_batch::Job> = jobs
        .iter()
        .map(|(src, offset, kind, stride)| {
            // SAFETY: a live buffer.
            let base = unsafe { src.GetGPUVirtualAddress() };
            let fits = base.is_multiple_of(4)
                && offset.checked_add(u64::from(*stride)).is_some_and(|end| end <= u64::from(u32::MAX));
            ahead_batch::Job {
                src: src.as_raw() as usize,
                offset: fits.then_some(*offset as u32),
                kind: *kind,
                stride: *stride,
            }
        })
        .collect();
    for run in ahead_batch::runs(&plan, AHEAD_SLOTS as usize) {
        let Some((buffer, _)) = chunks.get(run.first / AHEAD_SLOTS as usize) else {
            break;
        };
        let (src, offset, kind, stride) = &jobs[run.first];
        let at = run.first as u64 % AHEAD_SLOTS * AHEAD_SLOT;
        // SAFETY: live buffers.
        let (src_base, dst_gpu) = unsafe { (src.GetGPUVirtualAddress(), buffer.GetGPUVirtualAddress() + at) };
        if !src_base.is_multiple_of(4) {
            continue;
        }
        let (src_gpu, args_offset) = match plan[run.first].offset {
            Some(o) => (src_base, o),
            None => (src_base.wrapping_add(*offset), 0),
        };
        let how = if *kind == 2 { IN_PARTS } else { 0 };
        let constants = if run.len == 1 {
            [*kind, *stride, 1u32, args_offset, how, 0]
        } else {
            [*kind, *stride, run.len as u32, args_offset, how | ahead_batch::RUN, run.step]
        };
        // SAFETY: as the caller says.
        unsafe {
            l.SetComputeRoot32BitConstants(0, 6, constants.as_ptr().cast(), 0);
            l.SetComputeRootShaderResourceView(1, src_gpu);
            l.SetComputeRootShaderResourceView(2, src_gpu);
            l.SetComputeRootUnorderedAccessView(3, dst_gpu);
            l.Dispatch((run.len as u32).div_ceil(64), 1, 1);
        }
    }
}

/// A scratch buffer of the tests' own after its execution: back to common.
#[cfg(test)]
fn done_on(list: &ID3D12GraphicsCommandList, scratch: &ID3D12Resource) {
    // SAFETY: an open list and a live scratch buffer in INDIRECT_ARGUMENT.
    unsafe {
        list.ResourceBarrier(&[transition(
            scratch,
            D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT,
            D3D12_RESOURCE_STATE_COMMON,
        )])
    };
}

/// Transitions a buffer between `UNORDERED_ACCESS` and `INDIRECT_ARGUMENT` (or back to `COMMON`)
/// for raw `ExecuteIndirect` (`VICTORY_RAW_INDIRECT_BARRIER=1`).
pub(crate) fn transition_indirect(
    resource: &ID3D12Resource,
    to_indirect: bool,
) -> D3D12_RESOURCE_BARRIER {
    if to_indirect {
        transition(
            resource,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT,
        )
    } else {
        transition(
            resource,
            D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT,
            D3D12_RESOURCE_STATE_COMMON,
        )
    }
}

pub(crate) fn uav_barrier() -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                pResource: std::mem::ManuallyDrop::new(None),
            }),
        },
    }
}

#[cfg(all(test, windows))]
mod barrier_cost;
#[cfg(all(test, windows))]
mod args_state_tests;

#[cfg(all(test, windows))]
mod split_raw_tests;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    use windows::Win32::Graphics::Dxgi::*;
    use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
    use windows::core::Interface;

    const WORKER_CS: &str = r#"
#define RS "UAV(u0)"
RWByteAddressBuffer hits : register(u0);
[RootSignature(RS)]
[numthreads(1, 1, 1)]
void main() {
    uint prev;
    hits.InterlockedAdd(0, 1, prev);
}
"#;

    #[path = "../budget_tests.rs"]
    mod budget_tests;

    #[path = "../rest_tests.rs"]
    mod rest_tests;

    #[path = "../wide_tests.rs"]
    mod wide_tests;

    #[path = "../mesh_one_tests.rs"]
    mod mesh_one_tests;

    #[path = "../ahead_batch_tests.rs"]
    mod ahead_batch_tests;

    #[path = "../card_budget_tests.rs"]
    mod card_budget_tests;

    #[path = "../scoped_uav_tests.rs"]
    mod scoped_uav_tests;

    #[path = "../send_own_warp_tests.rs"]
    mod send_own_warp_tests;

    #[path = "../debug_layer_tests.rs"]
    mod debug_layer_tests;

    struct WarpHarness {
        device: ID3D12Device,
        queue: ID3D12CommandQueue,
        allocator: ID3D12CommandAllocator,
        list: ID3D12GraphicsCommandList,
        fence: ID3D12Fence,
        submitted: u64,
        event: HANDLE,
        clamp: Clamp,
        worker: Clamp,
        /// The debug layer's messages, with `VICTORY_TEST_D3D12_DEBUG=1`
        /// ([`debug_layer_tests`]), and those read after each submission.
        debug: Option<ID3D12InfoQueue>,
        messages: Vec<String>,
        /// Held for the harness's life, dropped after its D3D12 objects:
        /// the software adapter's device is one per process, and its
        /// shader compiler crashed the test binary (access violation in
        /// `d3d10warp!ShaderJIT`) when these tests dispatched on it at the
        /// same time (#66).
        _serial: std::sync::MutexGuard<'static, ()>,
    }

    /// One [`WarpHarness`] at a time.
    pub(crate) static WARP_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    impl WarpHarness {
        fn new() -> Option<Self> {
            let serial = WARP_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
            // SAFETY: plain DXGI WARP query and D3D12 test harness setup.
            unsafe {
                let factory: IDXGIFactory4 =
                    CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
                let adapter: IDXGIAdapter = factory.EnumWarpAdapter().ok()?;
                let desc = adapter.cast::<IDXGIAdapter1>().ok()?.GetDesc1().ok()?;
                if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0 {
                    return None;
                }
                debug_layer_tests::enable();
                let mut device: Option<ID3D12Device> = None;
                crate::no_card::D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).ok()?;
                let device = device?;
                let debug = debug_layer_tests::messages(&device);
                let queue: ID3D12CommandQueue = device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                        Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                        ..Default::default()
                    })
                    .ok()?;
                let allocator: ID3D12CommandAllocator = device
                    .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                    .ok()?;
                crate::alloc_count::track(&allocator);
                let list: ID3D12GraphicsCommandList = device
                    .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
                    .ok()?;
                let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
                let event = CreateEventW(None, false, false, None).ok()?;
                let clamp = make_for(&device, rest::Rest::Unset)
                    .expect("clamp shader must compile on WARP");
                let worker = compile_cs(&device, WORKER_CS).expect("worker shader must compile");
                Some(Self {
                    device,
                    queue,
                    allocator,
                    list,
                    fence,
                    submitted: 0,
                    event,
                    clamp,
                    worker,
                    debug,
                    messages: Vec::new(),
                    _serial: serial,
                })
            }
        }

        /// CPU-mapped L0 write-back buffer matching `Shadow`'s heap type.
        fn shared_buffer(&self, size: u64) -> (ID3D12Resource, *mut u8, u64) {
            let heap = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_CUSTOM,
                CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
                MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
                ..Default::default()
            };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: size.max(4),
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            };
            let mut buffer: Option<ID3D12Resource> = None;
            let mut data = std::ptr::null_mut();
            // SAFETY: plain buffer creation and persistent CPU mapping.
            unsafe {
                self.device
                    .CreateCommittedResource(
                        &heap,
                        D3D12_HEAP_FLAG_NONE,
                        &desc,
                        D3D12_RESOURCE_STATE_COMMON,
                        None,
                        &mut buffer,
                    )
                    .unwrap();
                let buffer = buffer.unwrap();
                buffer.Map(0, None, Some(&mut data)).unwrap();
                let gpu = buffer.GetGPUVirtualAddress();
                (buffer, data.cast(), gpu)
            }
        }

        /// Device-local `DEFAULT`-heap UAV scratch buffer.
        fn default_uav(&self, size: u64) -> ID3D12Resource {
            let heap = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                ..Default::default()
            };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: size.max(64 << 10),
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            };
            let mut buffer: Option<ID3D12Resource> = None;
            // SAFETY: plain device-local buffer creation.
            unsafe {
                self.device
                    .CreateCommittedResource(
                        &heap,
                        D3D12_HEAP_FLAG_NONE,
                        &desc,
                        D3D12_RESOURCE_STATE_COMMON,
                        None,
                        &mut buffer,
                    )
                    .unwrap();
            }
            buffer.unwrap()
        }

        fn signature(&self, kind: u32, stride: u32) -> ID3D12CommandSignature {
            let arg = D3D12_INDIRECT_ARGUMENT_DESC {
                Type: D3D12_INDIRECT_ARGUMENT_TYPE(kind as i32),
                ..Default::default()
            };
            let desc = D3D12_COMMAND_SIGNATURE_DESC {
                ByteStride: stride,
                NumArgumentDescs: 1,
                pArgumentDescs: &arg,
                NodeMask: 0,
            };
            let mut sig: Option<ID3D12CommandSignature> = None;
            // SAFETY: valid single-argument command signature description.
            unsafe {
                self.device
                    .CreateCommandSignature(&desc, None::<&ID3D12RootSignature>, &mut sig)
                    .unwrap();
            }
            sig.unwrap()
        }

        fn submit_and_wait(&mut self) {
            self.submitted += 1;
            // SAFETY: closing, executing, waiting on fence, and resetting our list.
            unsafe {
                self.list.Close().unwrap();
                let cmd: ID3D12CommandList = self.list.cast().unwrap();
                self.queue.ExecuteCommandLists(&[Some(cmd)]);
                self.queue.Signal(&self.fence, self.submitted).unwrap();
                self.fence
                    .SetEventOnCompletion(self.submitted, self.event)
                    .unwrap();
                WaitForSingleObject(self.event, INFINITE);
                self.allocator.Reset().unwrap();
                self.list.Reset(&self.allocator, None).unwrap();
            }
            debug_layer_tests::drain(self.debug.as_ref(), &mut self.messages);
        }
    }

    fn compile_cs(device: &ID3D12Device, source: &str) -> windows::core::Result<Clamp> {
        let mut code: Option<ID3DBlob> = None;
        // SAFETY: source and entry names outlive `D3DCompile`.
        unsafe {
            D3DCompile(
                source.as_ptr().cast(),
                source.len(),
                s!("worker"),
                None,
                None,
                s!("main"),
                s!("cs_5_1"),
                0,
                0,
                &mut code,
                None,
            )?;
            let code = code.unwrap();
            let bytes = std::slice::from_raw_parts(
                code.GetBufferPointer().cast::<u8>(),
                code.GetBufferSize(),
            );
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let pso = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: bytes.as_ptr().cast(),
                    BytecodeLength: bytes.len(),
                },
                ..Default::default()
            })?;
            Ok(Clamp { root, pso, runs: false })
        }
    }

    /// The compare of copies in the card's memory (`crate::host`), on the
    /// software adapter. Told 1 it flags the pieces whose bytes are not
    /// what was hashed last and leaves the hashes: a piece a shader changed
    /// and a later one changed back then looks untouched, which is right
    /// only if the piece was fetched after both. Told 2 (submissions sent
    /// ahead with the relay, whose pieces are fetched flight by flight) it
    /// stores the hash it made: each compare flags what changed since the
    /// compare before it, also a change back.
    #[test]
    fn warp_card_compare_stores_the_hash_it_made_when_told() {
        let Some(mut warp) = WarpHarness::new() else {
            return;
        };
        let compare = compile_cs(&warp.device, crate::host::CARD_COMPARE)
            .expect("the card compare must compile on WARP");
        const PIECE: usize = 64 << 10;
        const PIECES: u32 = 3;
        let size = PIECE * PIECES as usize;
        let (_now, now_ptr, now_gpu) = warp.shared_buffer(size as u64);
        let (_hashes, _, hashes_gpu) = warp.shared_buffer(16 * u64::from(PIECES));
        let (_differs, differs_ptr, differs_gpu) = warp.shared_buffer(64);
        let content: Vec<u8> = (0..size).map(|i| (i * 31 + i / 251) as u8).collect();
        // SAFETY: the mapping holds `size` bytes.
        unsafe { std::ptr::copy_nonoverlapping(content.as_ptr(), now_ptr, size) };
        // One pass over the three pieces; what it left in `differs` (7s
        // where it stored nothing).
        let run = |warp: &mut WarpHarness, mode: u32| -> [u32; 3] {
            // SAFETY: our open list, live buffers, the compare's own root
            // signature; the mappings hold what is read and written.
            unsafe {
                for piece in 0..PIECES as usize {
                    differs_ptr.cast::<u32>().add(piece).write_volatile(7);
                }
                warp.list.SetComputeRootSignature(&compare.root);
                warp.list.SetPipelineState(&compare.pso);
                let constants = [0u32, 0, size as u32, PIECES, 0, mode];
                warp.list
                    .SetComputeRoot32BitConstants(0, 6, constants.as_ptr().cast(), 0);
                warp.list.SetComputeRootShaderResourceView(1, now_gpu);
                warp.list.SetComputeRootUnorderedAccessView(2, hashes_gpu);
                warp.list.SetComputeRootUnorderedAccessView(3, differs_gpu);
                warp.list.Dispatch(PIECES, 1, 1);
            }
            warp.submit_and_wait();
            // SAFETY: as above.
            [0, 1, 2].map(|piece| unsafe { differs_ptr.cast::<u32>().add(piece).read_volatile() })
        };
        let at = PIECE + 1234;
        // SAFETY (each): inside the mapping.
        let set = |value: u8| unsafe { now_ptr.add(at).write_volatile(value) };
        // 0: the hashes are stored, nothing is flagged.
        assert_eq!(run(&mut warp, 0), [7, 7, 7]);
        assert_eq!(run(&mut warp, 1), [0, 0, 0]);
        // A change in the second piece: flagged, and with 1 flagged again
        // (the hash stays the old one).
        set(content[at] ^ 0x40);
        assert_eq!(run(&mut warp, 1), [0, 1, 0]);
        assert_eq!(run(&mut warp, 1), [0, 1, 0]);
        // Changed back: with 1 the piece looks untouched.
        set(content[at]);
        assert_eq!(run(&mut warp, 1), [0, 0, 0]);
        // With 2 the change is flagged once, and the hash is the new one.
        set(content[at] ^ 0x40);
        assert_eq!(run(&mut warp, 2), [0, 1, 0]);
        assert_eq!(run(&mut warp, 2), [0, 0, 0]);
        // Changed back: flagged, where 1 saw nothing.
        set(content[at]);
        assert_eq!(run(&mut warp, 2), [0, 1, 0]);
        assert_eq!(run(&mut warp, 2), [0, 0, 0]);
    }

    /// (Neptune) The compare with `SNAP` (`crate::host::relay_own_queue`),
    /// on the software adapter: a piece it flags is kept, as hashed, in
    /// the slot its dword names; the slots are numbered by a count that
    /// only grows; a piece that finds no slot free above `snap_base` is
    /// flagged with 1 and writes no slot; and `snap_piece_from` is where
    /// the kept bytes begin (a copy that does not start on a 16-byte line
    /// of its piece 0).
    #[test]
    fn warp_card_compare_keeps_the_pieces_it_flags() {
        let Some(mut warp) = WarpHarness::new() else {
            return;
        };
        let source = format!("#define SNAP 1\n{}", crate::host::CARD_COMPARE);
        let compare = compile_cs(&warp.device, &source)
            .expect("the keeping card compare must compile on WARP");
        const PIECE: usize = 64 << 10;
        const PIECES: u32 = 3;
        const SLOTS: u32 = 4;
        const SLOT: usize = 65568;
        const AT: usize = 65536;
        let skew = 0x1f08u32;
        let size = PIECE * PIECES as usize;
        let (_now, now_ptr, now_gpu) = warp.shared_buffer(size as u64);
        let (_hashes, _, hashes_gpu) = warp.shared_buffer(16 * u64::from(PIECES));
        let (_differs, differs_ptr, differs_gpu) = warp.shared_buffer(64);
        let (_snaps, snaps_ptr, snaps_gpu) =
            warp.shared_buffer((AT + SLOT * SLOTS as usize) as u64);
        let content: Vec<u8> = (0..size).map(|i| (i * 31 + i / 251) as u8).collect();
        // SAFETY: the mappings hold what is written and read.
        unsafe {
            std::ptr::copy_nonoverlapping(content.as_ptr(), now_ptr, size);
            std::ptr::write_bytes(snaps_ptr, 0, AT + SLOT * SLOTS as usize);
        }
        let run = |warp: &mut WarpHarness, mode: u32, base: u32| -> [u32; 3] {
            // SAFETY: our open list, live buffers, the compare's own root
            // signature; the mappings hold what is read and written.
            unsafe {
                for piece in 0..PIECES as usize {
                    differs_ptr.cast::<u32>().add(piece).write_volatile(7);
                }
                warp.list.SetComputeRootSignature(&compare.root);
                warp.list.SetPipelineState(&compare.pso);
                let constants = [0u32, skew, size as u32, PIECES, 0, mode, base, SLOTS];
                warp.list
                    .SetComputeRoot32BitConstants(0, 8, constants.as_ptr().cast(), 0);
                warp.list.SetComputeRootShaderResourceView(1, now_gpu);
                warp.list.SetComputeRootUnorderedAccessView(2, hashes_gpu);
                warp.list.SetComputeRootUnorderedAccessView(3, differs_gpu);
                warp.list.SetComputeRootUnorderedAccessView(4, snaps_gpu);
                warp.list.Dispatch(PIECES, 1, 1);
            }
            warp.submit_and_wait();
            // SAFETY: as above.
            [0, 1, 2].map(|piece| unsafe { differs_ptr.cast::<u32>().add(piece).read_volatile() })
        };
        // SAFETY (each): inside the mappings.
        let count = || unsafe { snaps_ptr.cast::<u32>().read_volatile() };
        let flip = |piece: usize| unsafe {
            let at = (piece * PIECE + 1234).saturating_sub(skew as usize) + 4000;
            now_ptr
                .add(at)
                .write_volatile(now_ptr.add(at).read_volatile() ^ 0x40);
        };
        // The bytes of `piece` as hashed, and what slot `slot` holds of them.
        let piece_now = |piece: u32| -> Vec<u8> {
            let lo = crate::host::snap_piece_from(piece, skew);
            let hi = ((((piece as usize + 1) * PIECE - skew as usize).min(size)) + 15) & !15;
            (lo..hi)
                .map(|at| unsafe { now_ptr.add(at).read_volatile() })
                .collect()
        };
        let slot_now = |slot: u32, len: usize| -> Vec<u8> {
            (0..len)
                .map(|i| unsafe { snaps_ptr.add(AT + slot as usize * SLOT + i).read_volatile() })
                .collect()
        };
        // 0: the hashes are stored; nothing is flagged, nothing kept.
        assert_eq!(run(&mut warp, 0, 0), [7, 7, 7]);
        assert_eq!(count(), 0);
        assert_eq!(run(&mut warp, 2, 0), [0, 0, 0]);
        assert_eq!(count(), 0);
        // The second piece changes: kept in slot 0, as it is now.
        flip(1);
        assert_eq!(run(&mut warp, 2, 0), [0, 2, 0]);
        assert_eq!(count(), 1);
        let second = piece_now(1);
        assert!(second.len() > PIECE - 16 && second.len() <= PIECE + 16);
        assert_eq!(slot_now(0, second.len()), second);
        // The first and the last: slots 1 and 2, whichever group came first.
        flip(0);
        flip(2);
        let flags = run(&mut warp, 2, 0);
        assert_eq!(flags[1], 0);
        assert!(matches!((flags[0], flags[2]), (3, 4) | (4, 3)), "{flags:?}");
        assert_eq!(count(), 3);
        for piece in [0u32, 2] {
            let bytes = piece_now(piece);
            assert_eq!(
                slot_now(flags[piece as usize] - 2, bytes.len()),
                bytes,
                "piece {piece}"
            );
        }
        // The second again: the last slot.
        flip(1);
        assert_eq!(run(&mut warp, 2, 0), [0, 5, 0]);
        assert_eq!(count(), 4);
        assert_eq!(slot_now(3, piece_now(1).len()), piece_now(1));
        // No slot is free above base 0: flagged, counted, and slot 0 (the
        // number's low bits) keeps what it held.
        flip(0);
        assert_eq!(run(&mut warp, 2, 0), [1, 0, 0]);
        assert_eq!(count(), 5);
        assert_eq!(slot_now(0, second.len()), second);
        // The first four are done with: number 5 is slot 1.
        flip(2);
        assert_eq!(run(&mut warp, 2, 4), [0, 0, 3]);
        assert_eq!(count(), 6);
        assert_eq!(slot_now(1, piece_now(2).len()), piece_now(2));
    }

    /// (El1xr) `VICTORY_FETCH_CHECK` (`crate::fetch_check`), on the software
    /// adapter: the compare, with and without `SNAP`, stores behind its
    /// results each compared piece's hash, which is the hash
    /// `fetch_check::hash` makes of the piece's bytes as `fetch_check::hashed`
    /// cuts them, and of what a kept slot holds.
    #[test]
    fn warp_card_compare_stores_the_hash_the_fetch_check_makes() {
        let Some(mut warp) = WarpHarness::new() else {
            return;
        };
        const PIECE: usize = 64 << 10;
        const PIECES: u32 = 3;
        const SLOT: usize = 65568;
        const AT: usize = 65536;
        let hash_at = crate::fetch_check::HASH_AT as usize;
        for (snap, skew) in [(false, 0u32), (true, 0x1f08u32)] {
            let base = if snap {
                format!("#define SNAP 1\n{}", crate::host::CARD_COMPARE)
            } else {
                crate::host::CARD_COMPARE.to_string()
            };
            let source = crate::fetch_check::compare_source_for(&base, true);
            let compare = compile_cs(&warp.device, &source).expect("the checking card compare must compile on WARP");
            let size = PIECE * PIECES as usize;
            let (_now, now_ptr, now_gpu) = warp.shared_buffer(size as u64);
            let (_hashes, _, hashes_gpu) = warp.shared_buffer(16 * u64::from(PIECES));
            let (_differs, differs_ptr, differs_gpu) = warp.shared_buffer((hash_at + 64) as u64);
            let (_snaps, snaps_ptr, snaps_gpu) = warp.shared_buffer((AT + SLOT * 4) as u64);
            let content: Vec<u8> = (0..size).map(|i| (i * 31 + i / 251) as u8).collect();
            // SAFETY: the mappings hold what is written.
            unsafe {
                std::ptr::copy_nonoverlapping(content.as_ptr(), now_ptr, size);
                std::ptr::write_bytes(snaps_ptr, 0, AT + SLOT * 4);
            }
            let run = |warp: &mut WarpHarness, mode: u32| {
                // SAFETY: our open list, live buffers, the compare's own root
                // signature; the mappings hold what is read and written.
                unsafe {
                    warp.list.SetComputeRootSignature(&compare.root);
                    warp.list.SetPipelineState(&compare.pso);
                    let constants = [0u32, skew, size as u32, PIECES, 0, mode, 0, 4];
                    let words = if snap { 8 } else { 6 };
                    warp.list.SetComputeRoot32BitConstants(0, words, constants.as_ptr().cast(), 0);
                    warp.list.SetComputeRootShaderResourceView(1, now_gpu);
                    warp.list.SetComputeRootUnorderedAccessView(2, hashes_gpu);
                    warp.list.SetComputeRootUnorderedAccessView(3, differs_gpu);
                    if snap {
                        warp.list.SetComputeRootUnorderedAccessView(4, snaps_gpu);
                    }
                    warp.list.Dispatch(PIECES, 1, 1);
                }
                warp.submit_and_wait();
            };
            run(&mut warp, 0);
            // SAFETY: inside the mapping.
            unsafe {
                let at = (PIECE + 1234).saturating_sub(skew as usize) + 4000;
                now_ptr.add(at).write_volatile(now_ptr.add(at).read_volatile() ^ 0x40);
            }
            run(&mut warp, 2);
            for piece in 0..PIECES {
                let (lo, hi) = crate::fetch_check::hashed(piece, skew, size);
                // SAFETY: inside the mappings, which the card has written.
                let bytes = unsafe { std::slice::from_raw_parts(now_ptr.add(lo).cast_const(), hi - lo) };
                let (flag, stored) = unsafe {
                    (
                        differs_ptr.cast::<u32>().add(piece as usize).read_volatile(),
                        differs_ptr.add(hash_at).cast::<u32>().add(piece as usize).read_volatile(),
                    )
                };
                assert_eq!(flag != 0, piece == 1, "snap {snap} piece {piece}");
                assert_eq!(stored, crate::fetch_check::hash(bytes), "snap {snap} piece {piece}");
                if snap && flag >= 2 {
                    // SAFETY: inside the mapping.
                    let kept = unsafe {
                        std::slice::from_raw_parts(snaps_ptr.add(AT + (flag as usize - 2) * SLOT).cast_const(), hi - lo)
                    };
                    assert_eq!(crate::fetch_check::hash(kept), stored, "the kept slot of piece {piece}");
                }
            }
        }
    }

    /// (Neptune) The masked pass (`crate::host::CARD_PATCH`), on the
    /// software adapter: of two blocks that follow one another, the bytes
    /// whose mask bit is set go from the one buffer to the other, and no
    /// other byte of those blocks or of the blocks beside them is written.
    #[test]
    fn warp_card_patch_writes_the_masked_bytes_and_no_others() {
        let Some(mut warp) = WarpHarness::new() else {
            return;
        };
        let patch = compile_cs(&warp.device, crate::host::CARD_PATCH)
            .expect("the card patch must compile on WARP");
        const BLOCK: usize = 4096;
        let size = 4 * BLOCK;
        let (_from, from_ptr, from_gpu) = warp.shared_buffer(size as u64);
        let (_to, to_ptr, to_gpu) = warp.shared_buffer(size as u64);
        let (_masks, masks_ptr, masks_gpu) = warp.shared_buffer(4096);
        let from: Vec<u8> = (0..size).map(|i| (i * 7 + i / 255 + 1) as u8).collect();
        let to: Vec<u8> = (0..size).map(|i| (i * 13 + i / 97 + 128) as u8).collect();
        // Ranges of blocks 1 and 2: single bytes, a number's low bytes, the
        // ends of a block, bytes on both sides of a word line.
        let first = [
            (BLOCK + 1, BLOCK + 3),
            (BLOCK + 8, BLOCK + 12),
            (BLOCK + 2046, BLOCK + 2051),
            (2 * BLOCK - 3, 2 * BLOCK),
        ];
        let second = [
            (2 * BLOCK, 2 * BLOCK + 1),
            (2 * BLOCK + 517, 2 * BLOCK + 518),
            (3 * BLOCK - 1, 3 * BLOCK),
        ];
        // SAFETY: the mappings hold what is written and read.
        unsafe {
            std::ptr::copy_nonoverlapping(from.as_ptr(), from_ptr, size);
            std::ptr::copy_nonoverlapping(to.as_ptr(), to_ptr, size);
            std::ptr::write_bytes(masks_ptr, 0xff, 4096);
            std::ptr::copy_nonoverlapping(
                crate::host::block_mask(1, &first).as_ptr(),
                masks_ptr.add(1024),
                512,
            );
            std::ptr::copy_nonoverlapping(
                crate::host::block_mask(2, &second).as_ptr(),
                masks_ptr.add(1536),
                512,
            );
            let table: [[u32; 2]; 2] = [[BLOCK as u32, 1024], [(2 * BLOCK) as u32, 1536]];
            let table_at = 2048usize;
            std::ptr::copy_nonoverlapping(
                table.as_ptr().cast::<u8>(),
                masks_ptr.add(table_at),
                std::mem::size_of_val(&table),
            );
            warp.list.SetComputeRootSignature(&patch.root);
            warp.list.SetPipelineState(&patch.pso);
            let constants = [table_at as u32, table.len() as u32];
            warp.list
                .SetComputeRoot32BitConstants(0, 2, constants.as_ptr().cast(), 0);
            warp.list.SetComputeRootShaderResourceView(1, from_gpu);
            warp.list.SetComputeRootShaderResourceView(2, masks_gpu);
            warp.list.SetComputeRootUnorderedAccessView(3, to_gpu);
            warp.list.Dispatch(16 * 2, 1, 1);
        }
        warp.submit_and_wait();
        let mut wanted = to.clone();
        for &(a, b) in first.iter().chain(&second) {
            wanted[a..b].copy_from_slice(&from[a..b]);
        }
        // SAFETY: inside the mapping.
        let got: Vec<u8> = (0..size)
            .map(|i| unsafe { to_ptr.add(i).read_volatile() })
            .collect();
        let wrong: Vec<usize> = (0..size).filter(|&i| got[i] != wanted[i]).take(8).collect();
        assert!(
            wrong.is_empty(),
            "bytes that are not what they should be, the first at {wrong:?}"
        );
        assert_ne!(got, to);
    }

    /// The fetch inside flights (`crate::host::CARD_FETCH`), on the software
    /// adapter, in one list behind the compare as `Host::card_before`
    /// records it: each flagged piece takes a ticket and, while it is
    /// within the slots of the lowest ticket in the air, its bytes go to
    /// its slot; an unflagged piece's entry says so; a ticket past the
    /// slots is written but copies nothing.
    #[test]
    fn warp_card_fetch_copies_flagged_pieces_to_their_slots() {
        use crate::host::{CARD_COMPARE, CARD_FETCH, INFLIGHT_NONE, INFLIGHT_SLOT};
        let Some(mut warp) = WarpHarness::new() else {
            return;
        };
        let compare =
            compile_cs(&warp.device, CARD_COMPARE).expect("the card compare must compile on WARP");
        let fetch =
            compile_cs(&warp.device, CARD_FETCH).expect("the card fetch must compile on WARP");
        const PIECE: usize = 64 << 10;
        const PIECES: u32 = 3;
        // The copy starts 40 bytes into its piece 0: piece 0 is short, the
        // others straddle title pieces and start off a multiple of 16.
        const SKEW: u32 = 40;
        let size = PIECE * PIECES as usize;
        let (_now, now_ptr, now_gpu) = warp.shared_buffer(size as u64);
        let (_hashes, _, hashes_gpu) = warp.shared_buffer(16 * u64::from(PIECES + 1));
        let (_differs, _, differs_gpu) = warp.shared_buffer(64);
        let (_table, table_ptr, table_gpu) = warp.shared_buffer(4 + 64);
        let slots = 1u32;
        let (_fetched, fetched_ptr, fetched_gpu) =
            warp.shared_buffer(INFLIGHT_SLOT * u64::from(slots));
        let content: Vec<u8> = (0..size).map(|i| (i * 31 + i / 251) as u8).collect();
        // SAFETY: the mappings hold what is written.
        unsafe {
            std::ptr::copy_nonoverlapping(content.as_ptr(), now_ptr, size);
            table_ptr.cast::<u32>().write_volatile(0);
        }
        let pieces = PIECES + 1;
        let run = |warp: &mut WarpHarness, mode: u32, landed: u32| -> Vec<u32> {
            // SAFETY: our open list, live buffers, the shaders' own root
            // signatures; the mappings hold what is read and written.
            unsafe {
                warp.list.SetComputeRootSignature(&compare.root);
                warp.list.SetPipelineState(&compare.pso);
                let constants = [0u32, SKEW, size as u32, pieces, 0, mode];
                warp.list
                    .SetComputeRoot32BitConstants(0, 6, constants.as_ptr().cast(), 0);
                warp.list.SetComputeRootShaderResourceView(1, now_gpu);
                warp.list.SetComputeRootUnorderedAccessView(2, hashes_gpu);
                warp.list.SetComputeRootUnorderedAccessView(3, differs_gpu);
                warp.list.Dispatch(pieces, 1, 1);
                if mode == 2 {
                    warp.list.ResourceBarrier(&[uav_barrier()]);
                    warp.list.SetComputeRootSignature(&fetch.root);
                    warp.list.SetPipelineState(&fetch.pso);
                    // Two groups for four pieces: the loop over pieces.
                    let constants = [0u32, SKEW, size as u32, pieces, 0, landed, slots, 2];
                    warp.list
                        .SetComputeRoot32BitConstants(0, 8, constants.as_ptr().cast(), 0);
                    warp.list.SetComputeRootShaderResourceView(1, now_gpu);
                    warp.list.SetComputeRootUnorderedAccessView(2, differs_gpu);
                    warp.list.SetComputeRootUnorderedAccessView(3, table_gpu);
                    warp.list.SetComputeRootUnorderedAccessView(4, fetched_gpu);
                    warp.list.Dispatch(2, 1, 1);
                }
            }
            warp.submit_and_wait();
            // SAFETY: as above.
            (0..=pieces as usize)
                .map(|i| unsafe { table_ptr.cast::<u32>().add(i).read_volatile() })
                .collect()
        };
        // SAFETY (each): inside the mapping of the copy.
        let set = |at: usize, value: u8| unsafe { now_ptr.add(at).write_volatile(value) };
        // SAFETY (each): the slot's mapping holds `INFLIGHT_SLOT` bytes.
        let slot = |len: usize| unsafe { std::slice::from_raw_parts(fetched_ptr, len).to_vec() };
        run(&mut warp, 0, 0);
        // Piece 2 of the copy (title piece 2: bytes 2 * 64 KiB - 40 on), its
        // slot from the multiple of 16 below to the one above its end.
        let from = 2 * PIECE - SKEW as usize;
        let widened = from & !15;
        assert_ne!(widened, from);
        set(from + 100, content[from + 100] ^ 0x40);
        let table = run(&mut warp, 2, 0);
        assert_eq!(table, [1, INFLIGHT_NONE, INFLIGHT_NONE, 0, INFLIGHT_NONE]);
        let mut wanted = content[widened..widened + INFLIGHT_SLOT as usize].to_vec();
        wanted[from + 100 - widened] ^= 0x40;
        assert_eq!(slot(INFLIGHT_SLOT as usize), wanted, "piece 2 in slot 0");
        // Two pieces flagged with one slot, ticket 0 not landed: tickets 1
        // and 2 get none and the slot keeps what it held.
        set(5, content[5] ^ 1);
        set(PIECE + 7, content[PIECE + 7] ^ 1);
        let table = run(&mut warp, 2, 0);
        assert_eq!(table[0], 3);
        let mut tickets = [table[1], table[2]];
        tickets.sort_unstable();
        assert_eq!(tickets, [1, 2]);
        assert_eq!(&table[3..], [INFLIGHT_NONE, INFLIGHT_NONE]);
        assert_eq!(slot(INFLIGHT_SLOT as usize), wanted);
        // Every ticket up to 2 landed: the next one, 3, gets slot 0. Piece
        // 0 starts at the copy's start.
        set(9, content[9] ^ 2);
        let table = run(&mut warp, 2, 3);
        assert_eq!(table, [4, 3, INFLIGHT_NONE, INFLIGHT_NONE, INFLIGHT_NONE]);
        let mut piece0 = content[..PIECE - SKEW as usize].to_vec();
        piece0[5] ^= 1;
        piece0[9] ^= 2;
        assert_eq!(slot(PIECE - SKEW as usize), piece0);
    }

    /// The clamp compiles with the system's compiler and the host takes it.
    #[test]
    fn argument_clamp_builds() {
        if super::host().is_none() {
            return; // no host GPU here
        }
        assert!(super::clamp().is_some());
    }

    #[test]
    fn rejects_unaligned_or_undersized_layouts() {
        assert_eq!(validate_layout((0, 16, 4), 0, None), Some(64));
        assert_eq!(validate_layout((1, 20, 4), 64, Some(128)), Some(80));
        assert_eq!(validate_layout((2, 12, 0), 0, Some(0)), Some(0));
        assert_eq!(validate_layout((10, 16, 2), 8, None), Some(32));
        // Undersized strides for each kind.
        assert_eq!(validate_layout((0, 12, 1), 0, None), None);
        assert_eq!(validate_layout((1, 16, 1), 0, None), None);
        assert_eq!(validate_layout((2, 8, 1), 0, None), None);
        assert_eq!(validate_layout((10, 8, 1), 0, None), None);
        // Unknown kind.
        assert_eq!(validate_layout((3, 16, 1), 0, None), None);
        // Unaligned stride, source offset, or count offset.
        assert_eq!(validate_layout((0, 18, 1), 0, None), None);
        assert_eq!(validate_layout((0, 16, 1), 2, None), None);
        assert_eq!(validate_layout((0, 16, 1), 0, Some(6)), None);
        // Total byte size exceeding 32-bit ByteAddressBuffer indexing.
        assert_eq!(validate_layout((1, 20, u32::MAX), 0, None), None);
    }

    /// WARP D3D12 execution test proving:
    /// (a) `countBuffer` with a small count (`3`) and `4,093` garbage tail slots
    ///     (`max = 4096`) does NOT blow `BUDGET` or zero valid dispatches in
    ///     this or subsequent `ExecuteIndirect` calls in the same list,
    /// (b) `src_args` (and `count_buf`) are NOT mutated in-place, and
    /// (c) full `stride` bytes (`stride = 24` > `12`) are copied for active
    ///     records into `dst_args` at offset `0`.
    #[test]
    fn warp_count_buffer_ignores_garbage_tail_and_preserves_source() {
        let Some(mut warp) = WarpHarness::new() else {
            return;
        };
        const KIND_DISPATCH: u32 = 2;
        const STRIDE: u32 = 24; // 6 dwords: 3 dispatch group counts + 3 extra payload dwords
        const MAX: u32 = 4096;
        const ARGS_OFFSET: usize = 64; // non-zero offset with sentinel prefix
        const COUNT_OFFSET_1: usize = 128;
        const COUNT_OFFSET_2: usize = 192;

        let src_bytes = ARGS_OFFSET + (STRIDE as usize) * (MAX as usize) + 64;
        let (src_buf, src_ptr, _) = warp.shared_buffer(src_bytes as u64);
        let (count_buf, count_ptr, _) = warp.shared_buffer(512);
        let (_budget_buf, budget_ptr, budget_gpu) = warp.shared_buffer(256);
        let (_hits_buf, hits_ptr, hits_gpu) = warp.shared_buffer(256);
        let (readback_buf, readback_ptr, _) = warp.shared_buffer((STRIDE * 8) as u64);
        let dst_buf = warp.default_uav(u64::from(STRIDE) * u64::from(MAX));
        let sig = warp.signature(KIND_DISPATCH, STRIDE);

        // Fill the entire source buffer with non-zero sentinel bytes, then
        // populate 3 valid records at `ARGS_OFFSET` and 4,093 huge garbage
        // records in `3..MAX` that would exhaust `BUDGET` ~2,000x over if read.
        let mut initial_src = vec![0xA5u8; src_bytes];
        let write_record = |buf: &mut [u8], idx: usize, words: [u32; 6]| {
            let base = ARGS_OFFSET + idx * (STRIDE as usize);
            for (w, val) in words.into_iter().enumerate() {
                buf[base + w * 4..base + (w + 1) * 4].copy_from_slice(&val.to_le_bytes());
            }
        };
        write_record(
            &mut initial_src,
            0,
            [3, 2, 1, 0x1111_2222, 0x3333_4444, 0x5555_6666],
        );
        write_record(
            &mut initial_src,
            1,
            [5, 1, 1, 0x7777_8888, 0x9999_AAAA, 0xBBBB_CCCC],
        );
        // Record 2 exceeds 65,535 in X -> clamped to (65535, 1, 1).
        write_record(
            &mut initial_src,
            2,
            [100_000, 1, 1, 0xDDDD_EEEE, 0xFFFF_0001, 0x0123_4567],
        );
        for slot in 3..MAX as usize {
            // Each garbage slot would clamp to 65535 * 16 * 1 = 1,048,560 groups
            // (`cost = 67,107,840 ~= BUDGET / 2`), exhausting `BUDGET` immediately!
            write_record(
                &mut initial_src,
                slot,
                [0xFFFF_FFFF, 16, 1, 0xDEAD_BEEF, 0xBAD0_C0DE, slot as u32],
            );
        }

        // Second indirect call's source records (at offset 0 of a second buffer,
        // or later in `count_buf`): put 2 active records + garbage tail in a
        // second range to run back-to-back in the SAME command list.
        let mut initial_count = vec![0x5Au8; 512];
        initial_count[COUNT_OFFSET_1..COUNT_OFFSET_1 + 4].copy_from_slice(&3u32.to_le_bytes());
        initial_count[COUNT_OFFSET_2..COUNT_OFFSET_2 + 4].copy_from_slice(&2u32.to_le_bytes());

        // SAFETY: buffers are mapped with exact capacities above.
        unsafe {
            std::ptr::copy_nonoverlapping(initial_src.as_ptr(), src_ptr, src_bytes);
            std::ptr::copy_nonoverlapping(initial_count.as_ptr(), count_ptr, 512);
            (budget_ptr as *mut u32).write_volatile(0);
            (hits_ptr as *mut u32).write_volatile(0);
            std::ptr::write_bytes(readback_ptr, 0, (STRIDE * 8) as usize);
        }

        // Record Call #1 (`eff_count = 3` out of `MAX = 4096`), copy the first
        // 5 records of `dst_buf` out for inspection, then record Call #2
        // (`eff_count = 2` out of `MAX = 4096`) reusing `dst_buf` in the same list!
        assert!(record_clamp(
            &warp.clamp,
            &warp.list,
            &dst_buf,
            budget_gpu,
            (&src_buf, ARGS_OFFSET as u64),
            Some((&count_buf, COUNT_OFFSET_1 as u64)),
            (KIND_DISPATCH, STRIDE, MAX),
        ));
        // SAFETY: open command list, valid worker PSO/root and buffers.
        unsafe {
            warp.list.SetComputeRootSignature(&warp.worker.root);
            warp.list.SetPipelineState(&warp.worker.pso);
            warp.list.SetComputeRootUnorderedAccessView(0, hits_gpu);
            warp.list.ExecuteIndirect(
                &sig,
                MAX,
                &dst_buf,
                0,
                Some(&count_buf),
                COUNT_OFFSET_1 as u64,
            );
        }
        done_on(&warp.list, &dst_buf);

        // Snapshot `dst_buf` after Call #1 (from `COMMON`, copy 5 * STRIDE bytes,
        // then return `dst_buf` to `COMMON` before Call #2).
        // SAFETY: open command list; `dst_buf` returned to `COMMON` by `done_on`.
        unsafe {
            warp.list.ResourceBarrier(&[transition(
                &dst_buf,
                D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            warp.list
                .CopyBufferRegion(&readback_buf, 0, &dst_buf, 0, u64::from(STRIDE * 5));
            warp.list.ResourceBarrier(&[transition(
                &dst_buf,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
                D3D12_RESOURCE_STATE_COMMON,
            )]);
        }

        // Call #2 in the SAME command list (`eff_count = 2` -> records 0 and 1:
        // 6 + 5 = 11 groups). Would run empty if Call #1's tail blew `BUDGET`!
        assert!(record_clamp(
            &warp.clamp,
            &warp.list,
            &dst_buf,
            budget_gpu,
            (&src_buf, ARGS_OFFSET as u64),
            Some((&count_buf, COUNT_OFFSET_2 as u64)),
            (KIND_DISPATCH, STRIDE, MAX),
        ));
        // SAFETY: open command list, valid worker PSO/root and buffers.
        unsafe {
            warp.list.SetComputeRootSignature(&warp.worker.root);
            warp.list.SetPipelineState(&warp.worker.pso);
            warp.list.SetComputeRootUnorderedAccessView(0, hits_gpu);
            warp.list.ExecuteIndirect(
                &sig,
                MAX,
                &dst_buf,
                0,
                Some(&count_buf),
                COUNT_OFFSET_2 as u64,
            );
        }
        done_on(&warp.list, &dst_buf);

        warp.submit_and_wait();

        // SAFETY: GPU execution finished; read mapped host results.
        let (hits, spent, after_src, after_count, clamped_words) = unsafe {
            let hits = (hits_ptr as *const u32).read_volatile();
            let spent = (budget_ptr as *const u32).read_volatile();
            let after_src = std::slice::from_raw_parts(src_ptr.cast_const(), src_bytes).to_vec();
            let after_count = std::slice::from_raw_parts(count_ptr.cast_const(), 512).to_vec();
            let words = std::slice::from_raw_parts(
                readback_ptr.cast::<u32>().cast_const(),
                (STRIDE as usize / 4) * 5,
            )
            .to_vec();
            (hits, spent, after_src, after_count, words)
        };

        // Call #1: (3*2*1) + (5*1*1) + (65535*1*1) = 65,546 groups.
        // Call #2: (3*2*1) + (5*1*1) = 11 groups.
        let expected_groups = (6 + 5 + 65_535) + (6 + 5);
        assert_eq!(
            hits, expected_groups,
            "valid indirect dispatches must all execute"
        );
        assert_eq!(
            spent,
            expected_groups * 64,
            "budget must reflect only active records below countBuffer"
        );
        assert_eq!(
            after_src, initial_src,
            "src_args must never be mutated in-place"
        );
        assert_eq!(
            after_count, initial_count,
            "count_buf must never be mutated"
        );

        // Check `dst_args` records 0..3: clamped group counts + preserved extra stride words.
        assert_eq!(
            &clamped_words[0..6],
            &[3, 2, 1, 0x1111_2222, 0x3333_4444, 0x5555_6666]
        );
        assert_eq!(
            &clamped_words[6..12],
            &[5, 1, 1, 0x7777_8888, 0x9999_AAAA, 0xBBBB_CCCC]
        );
        assert_eq!(
            &clamped_words[12..18],
            &[65_535, 1, 1, 0xDDDD_EEEE, 0xFFFF_0001, 0x0123_4567]
        );
        // Inactive slot 3 was never copied from `src_args`.
        assert_ne!(clamped_words[21], 0xDEAD_BEEF);
    }

    /// WARP D3D12 test proving `BUDGET` saturates without 32-bit unsigned
    /// wraparound across >64 huge indexed-draw records (`count = None`), while
    /// preserving `StartIndexLocation`, `BaseVertexLocation`,
    /// `StartInstanceLocation`, and custom stride padding, and leaving
    /// `src_args` untouched.
    /// One dispatch in parts: groups past what the host runs in one
    /// dimension go into the second record; what nothing wrote stays
    /// clamped, or empty.
    #[test]
    fn warp_large_dispatch_is_made_in_parts() {
        let Some(mut warp) = WarpHarness::new() else {
            return;
        };
        let cases: [([u32; 3], [u32; 6]); 6] = [
            ([115_200, 1, 1], [65_535, 1, 1, 49_665, 1, 1]),
            ([65_535, 1, 1], [65_535, 1, 1, 0, 1, 1]),
            ([65_536, 1, 1], [65_535, 1, 1, 1, 1, 1]),
            ([5, 3, 2], [5, 3, 2, 0, 3, 2]),
            ([0, 1, 1], [0, 1, 1, 0, 1, 1]),
            // Past both parts: as before, what one dispatch runs.
            ([200_000, 1, 1], [65_535, 1, 1, 0, 1, 1]),
        ];
        for (asked, parts) in cases {
            let (src_buf, src_ptr, _) = warp.shared_buffer(16);
            let (_budget_buf, budget_ptr, budget_gpu) = warp.shared_buffer(256);
            let (readback_buf, readback_ptr, _) = warp.shared_buffer(64);
            let dst_buf = warp.default_uav(64);
            // SAFETY: mapped buffers of these sizes.
            unsafe {
                std::ptr::copy_nonoverlapping(asked.as_ptr().cast(), src_ptr, 12);
                std::ptr::write_bytes(budget_ptr, 0, 256);
                std::ptr::write_bytes(readback_ptr, 0, 64);
            }
            assert!(record_clamp_as(
                &warp.clamp,
                &warp.list,
                (&dst_buf, D3D12_RESOURCE_STATE_COMMON),
                budget_gpu,
                (&src_buf, 0),
                None,
                (2, 12, 1),
                IN_PARTS,
            ));
            done_on(&warp.list, &dst_buf);
            // SAFETY: an open list and live buffers.
            unsafe {
                warp.list
                    .CopyBufferRegion(&readback_buf, 0, &dst_buf, 0, 24)
            };
            warp.submit_and_wait();
            // SAFETY: the mapping holds 24 bytes the copy wrote.
            let made: [u32; 6] = unsafe { readback_ptr.cast::<[u32; 6]>().read_volatile() };
            assert_eq!(made, parts, "{asked:?}");
        }
    }

    /// (El1xr) Dispatches clamped ahead (`split_ahead`) come out of their
    /// slots in the same parts as clamped in place, and are charged.
    #[test]
    fn warp_dispatch_clamped_ahead_is_made_in_parts() {
        let Some(mut warp) = WarpHarness::new() else {
            return;
        };
        let cases: [([u32; 3], [u32; 6]); 3] = [
            ([115_200, 1, 1], [65_535, 1, 1, 49_665, 1, 1]),
            ([5, 3, 2], [5, 3, 2, 0, 3, 2]),
            ([200_000, 1, 1], [65_535, 1, 1, 0, 1, 1]),
        ];
        let (src_buf, src_ptr, _) = warp.shared_buffer(256);
        let (_budget_buf, budget_ptr, budget_gpu) = warp.shared_buffer(256);
        let (readback_buf, readback_ptr, _) = warp.shared_buffer(AHEAD_SLOT * 3);
        let chunk = warp.default_uav(AHEAD_SLOTS * AHEAD_SLOT);
        // SAFETY: mapped buffers of these sizes.
        unsafe {
            std::ptr::write_bytes(src_ptr, 0xA5, 256);
            for (index, (asked, _)) in cases.iter().enumerate() {
                std::ptr::copy_nonoverlapping(asked.as_ptr().cast(), src_ptr.add(index * 16), 12);
            }
            std::ptr::write_bytes(budget_ptr, 0, 256);
            std::ptr::write_bytes(readback_ptr, 0, (AHEAD_SLOT * 3) as usize);
        }
        let jobs: Vec<Ahead> = (0..cases.len())
            .map(|index| (src_buf.clone(), index as u64 * 16, 2, 12))
            .collect();
        let mut chunks = [(chunk.clone(), false)];
        record_ahead_with(&warp.clamp, &warp.list, budget_gpu, &mut chunks, &jobs);
        assert!(chunks[0].1);
        done_on(&warp.list, &chunk);
        // SAFETY: an open list and live buffers.
        unsafe {
            warp.list
                .CopyBufferRegion(&readback_buf, 0, &chunk, 0, AHEAD_SLOT * 3)
        };
        warp.submit_and_wait();
        for (index, (asked, parts)) in cases.iter().enumerate() {
            // SAFETY: the mapping holds the slots the copy wrote.
            let made: [u32; 6] = unsafe {
                readback_ptr
                    .add(index * AHEAD_SLOT as usize)
                    .cast::<[u32; 6]>()
                    .read_volatile()
            };
            assert_eq!(&made, parts, "{asked:?}");
        }
        // SAFETY: the budget the clamps charged.
        let spent = unsafe { (budget_ptr as *const u32).read_volatile() };
        assert_ne!(spent, 0, "dispatches clamped ahead are charged");
    }

    /// (El1xr) The late change batch 4 found under `VICTORY_SPLIT_AHEAD`: a
    /// record a shader rewrites after the list's prelude and before its
    /// dispatch comes out of its ahead slot with the groups it had at the
    /// prelude, and clamped in place with the new ones. Such records stay in
    /// place (`split_ahead::may_go_ahead`).
    #[test]
    fn warp_record_changed_after_the_prelude_is_stale_ahead() {
        let Some(mut warp) = WarpHarness::new() else {
            return;
        };
        let (init_buf, init_ptr, _) = warp.shared_buffer(64);
        let (_budget_buf, budget_ptr, budget_gpu) = warp.shared_buffer(256);
        let (readback_buf, readback_ptr, _) = warp.shared_buffer(64);
        let record = warp.default_uav(64);
        let in_place = warp.default_uav(64);
        let chunk = warp.default_uav(AHEAD_SLOTS * AHEAD_SLOT);
        let (before, after) = ([5u32, 1, 1], [9u32, 2, 1]);
        // SAFETY: mapped buffers of these sizes.
        unsafe {
            std::ptr::write_bytes(init_ptr, 0, 64);
            std::ptr::copy_nonoverlapping(before.as_ptr().cast(), init_ptr, 12);
            std::ptr::copy_nonoverlapping(after.as_ptr().cast(), init_ptr.add(16), 12);
            std::ptr::write_bytes(budget_ptr, 0, 256);
            std::ptr::write_bytes(readback_ptr, 0, 64);
        }
        // The title's record, made by a pass of the list.
        assert!(record_clamp_as(
            &warp.clamp,
            &warp.list,
            (&record, D3D12_RESOURCE_STATE_COMMON),
            budget_gpu,
            (&init_buf, 0),
            None,
            (2, 12, 1),
            0,
        ));
        done_on(&warp.list, &record);
        // The prelude clamps it ahead.
        let mut chunks = [(chunk.clone(), false)];
        record_ahead_with(
            &warp.clamp,
            &warp.list,
            budget_gpu,
            &mut chunks,
            &[(record.clone(), 0, 2, 12)],
        );
        // A later pass rewrites it, before the dispatch.
        assert!(record_clamp_as(
            &warp.clamp,
            &warp.list,
            (&record, D3D12_RESOURCE_STATE_COMMON),
            budget_gpu,
            (&init_buf, 16),
            None,
            (2, 12, 1),
            0,
        ));
        done_on(&warp.list, &record);
        // At the dispatch's place.
        assert!(record_clamp_as(
            &warp.clamp,
            &warp.list,
            (&in_place, D3D12_RESOURCE_STATE_COMMON),
            budget_gpu,
            (&record, 0),
            None,
            (2, 12, 1),
            IN_PARTS,
        ));
        done_on(&warp.list, &in_place);
        done_on(&warp.list, &chunk);
        // SAFETY: an open list and live buffers.
        unsafe {
            warp.list.CopyBufferRegion(&readback_buf, 0, &chunk, 0, 24);
            warp.list.CopyBufferRegion(&readback_buf, 32, &in_place, 0, 24);
        }
        warp.submit_and_wait();
        // SAFETY: the mapping holds what the copies wrote.
        let (ahead, placed): ([u32; 6], [u32; 6]) = unsafe {
            (
                readback_ptr.cast::<[u32; 6]>().read_volatile(),
                readback_ptr.add(32).cast::<[u32; 6]>().read_volatile(),
            )
        };
        assert_eq!(ahead, [5, 1, 1, 0, 1, 1], "ahead: the groups at the prelude");
        assert_eq!(placed, [9, 2, 1, 0, 2, 1], "in place: the new groups");
        let guards = split_ahead::guards_of(Some("1")).unwrap();
        assert!(!split_ahead::may_go_ahead(guards, true));
    }

    /// A window of mesh records clamped ahead: the filled ones come out as
    /// they are and are charged, the slots of all ones come out empty and
    /// charge nothing; clamped as single records the same slots are clamped
    /// to the most and spend the budget.
    #[test]
    fn warp_window_leaves_unfilled_slots_empty_and_uncharged() {
        let Some(mut warp) = WarpHarness::new() else {
            return;
        };
        const KIND_MESH: u32 = 10;
        const STRIDE: u32 = 32;
        const RECORDS: u32 = 16;
        let filled = [5u32, 0, 519];
        let total = (STRIDE * RECORDS) as usize;
        let mut src = vec![0xffu8; total];
        for (i, groups) in filled.into_iter().enumerate() {
            let words = [groups, 1, 1, 0xAB00 + i as u32];
            for (w, word) in words.into_iter().enumerate() {
                let at = i * STRIDE as usize + w * 4;
                src[at..at + 4].copy_from_slice(&word.to_le_bytes());
            }
        }
        for ahead in [true, false] {
            let (src_buf, src_ptr, _) = warp.shared_buffer(total as u64);
            let (_budget_buf, budget_ptr, budget_gpu) = warp.shared_buffer(256);
            let (readback_buf, readback_ptr, _) = warp.shared_buffer(total as u64);
            let dst_buf = warp.default_uav(total as u64);
            // SAFETY: mapped buffers of these sizes.
            unsafe {
                std::ptr::copy_nonoverlapping(src.as_ptr(), src_ptr, total);
                std::ptr::write_bytes(budget_ptr, 0, 256);
                std::ptr::write_bytes(readback_ptr, 0, total);
            }
            assert!(record_clamp_as(
                &warp.clamp,
                &warp.list,
                (&dst_buf, D3D12_RESOURCE_STATE_COMMON),
                budget_gpu,
                (&src_buf, 0),
                None,
                (KIND_MESH, STRIDE, RECORDS),
                if ahead { AHEAD } else { 0 },
            ));
            done_on(&warp.list, &dst_buf);
            // SAFETY: an open list; the scratch buffer is copied for the check.
            unsafe {
                warp.list.ResourceBarrier(&[transition(
                    &dst_buf,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                )]);
                warp.list
                    .CopyBufferRegion(&readback_buf, 0, &dst_buf, 0, total as u64);
                warp.list.ResourceBarrier(&[transition(
                    &dst_buf,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                    D3D12_RESOURCE_STATE_COMMON,
                )]);
            }
            warp.submit_and_wait();
            // SAFETY: the work is done; mapped buffers.
            let (spent, largest, out) = unsafe {
                (
                    (budget_ptr as *const u32).read_volatile(),
                    (budget_ptr as *const u32).add(1).read_volatile(),
                    std::slice::from_raw_parts(readback_ptr.cast::<u32>().cast_const(), total / 4)
                        .to_vec(),
                )
            };
            for (i, groups) in filled.into_iter().enumerate() {
                let rec = &out[i * 8..i * 8 + 4];
                assert_eq!(
                    rec,
                    [
                        groups,
                        u32::from(groups > 0).max(1).min(1),
                        1,
                        0xAB00 + i as u32
                    ],
                    "filled record {i}, ahead {ahead}"
                );
            }
            let charged_filled = (5 + 519) * 128;
            if ahead {
                for i in filled.len()..RECORDS as usize {
                    assert_eq!(
                        out[i * 8..i * 8 + 3],
                        [0, 0, 0],
                        "unfilled slot {i} must come out empty"
                    );
                    assert_eq!(
                        out[i * 8 + 3],
                        u32::MAX,
                        "the words after the record are copied as they are"
                    );
                }
                assert_eq!(spent, charged_filled, "unfilled slots charge nothing");
                assert_eq!(largest, 519, "and are not counted as asked for");
            } else {
                // Thirteen slots at 65,535 groups: sixteen would be all of it.
                assert_eq!(
                    spent,
                    charged_filled + 13 * 65535 * 128,
                    "clamped one by one, each slot is charged the most"
                );
                assert_eq!(largest, u32::MAX);
            }
        }
    }

    #[test]
    fn warp_budget_saturates_without_wraparound_and_preserves_draw_fields() {
        let Some(mut warp) = WarpHarness::new() else {
            return;
        };
        const KIND_INDEXED: u32 = 1;
        const STRIDE: u32 = 24; // 5 indexed-draw words + 1 trailing custom word
        const RECORDS: u32 = 128; // 2 waves of 64: old InterlockedAdd wrapped 2^32 at 64!
        const BUDGET_CAP: u32 = 1 << 27;

        let total_bytes = (STRIDE * RECORDS) as usize;
        let (src_buf, src_ptr, _) = warp.shared_buffer(total_bytes as u64);
        let (_budget_buf, budget_ptr, budget_gpu) = warp.shared_buffer(256);
        let (readback_buf, readback_ptr, _) = warp.shared_buffer(total_bytes as u64);
        let dst_buf = warp.default_uav(total_bytes as u64);

        let mut initial_src = vec![0u8; total_bytes];
        for i in 0..RECORDS as usize {
            let words: [u32; 6] = [
                u32::MAX,                    // IndexCount -> clamps to 1 << 24
                u32::MAX,                    // InstanceCount -> clamps to 4 (cost = 1 << 26)
                1000 + i as u32,             // StartIndexLocation
                (-200i32 + i as i32) as u32, // BaseVertexLocation
                5000 + i as u32,             // StartInstanceLocation
                0xCAFE_0000 | (i as u32),    // Extra stride word
            ];
            let base = i * (STRIDE as usize);
            for (w, val) in words.into_iter().enumerate() {
                initial_src[base + w * 4..base + (w + 1) * 4].copy_from_slice(&val.to_le_bytes());
            }
        }

        // SAFETY: mapped buffers have sufficient capacity.
        unsafe {
            std::ptr::copy_nonoverlapping(initial_src.as_ptr(), src_ptr, total_bytes);
            (budget_ptr as *mut u32).write_volatile(0);
            std::ptr::write_bytes(readback_ptr, 0, total_bytes);
        }

        assert!(record_clamp(
            &warp.clamp,
            &warp.list,
            &dst_buf,
            budget_gpu,
            (&src_buf, 0),
            None,
            (KIND_INDEXED, STRIDE, RECORDS),
        ));
        done_on(&warp.list, &dst_buf);

        // SAFETY: open command list; copy clamped scratch buffer for verification.
        unsafe {
            warp.list.ResourceBarrier(&[transition(
                &dst_buf,
                D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            warp.list
                .CopyBufferRegion(&readback_buf, 0, &dst_buf, 0, total_bytes as u64);
            warp.list.ResourceBarrier(&[transition(
                &dst_buf,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
                D3D12_RESOURCE_STATE_COMMON,
            )]);
        }
        warp.submit_and_wait();

        // SAFETY: GPU work completed.
        let (spent, after_src, out_words) = unsafe {
            let spent = (budget_ptr as *const u32).read_volatile();
            let after_src = std::slice::from_raw_parts(src_ptr.cast_const(), total_bytes).to_vec();
            let out_words = std::slice::from_raw_parts(
                readback_ptr.cast::<u32>().cast_const(),
                total_bytes / 4,
            )
            .to_vec();
            (spent, after_src, out_words)
        };

        assert_eq!(
            spent, BUDGET_CAP,
            "budget must saturate at BUDGET without wrapping"
        );
        assert_eq!(after_src, initial_src, "src_args must remain untouched");

        let mut kept = 0usize;
        let mut zeroed = 0usize;
        for i in 0..RECORDS as usize {
            let rec = &out_words[i * 6..(i + 1) * 6];
            if rec[0] == (1 << 24) && rec[1] == 4 {
                kept += 1;
            } else {
                assert_eq!((rec[0], rec[1]), (0, 0), "excess draw must be zeroed");
                zeroed += 1;
            }
            assert_eq!(rec[2], 1000 + i as u32);
            assert_eq!(rec[3], (-200i32 + i as i32) as u32);
            assert_eq!(rec[4], 5000 + i as u32);
            assert_eq!(rec[5], 0xCAFE_0000 | (i as u32));
        }
        assert_eq!((kept, zeroed), (2, (RECORDS as usize) - 2));
    }

    /// Exercises `HostList::indirect_scratch`, `bound`, `Host::execute`,
    /// and `HostList::reset` end-to-end on the host device.
    #[test]
    fn host_list_reuses_and_grows_scratch_across_submissions() {
        let Some(host) = super::host() else {
            return;
        };
        let Ok(list) = host.new_list() else {
            return;
        };
        let Some((src_buf, src_ptr)) = host.shared_buffer(256 << 10) else {
            return;
        };
        let Some((count_buf, count_ptr)) = host.shared_buffer(256) else {
            return;
        };
        // SAFETY: mapped host buffers.
        unsafe {
            std::ptr::write_bytes(src_ptr, 0x7F, 256 << 10);
            (count_ptr as *mut u32).write_volatile(2);
        }

        // First two calls fit inside the initial 64 KiB scratch buffer and
        // must reuse the exact same `ID3D12Resource`.
        let b1 = bound(&list, (&src_buf, 0), Some((&count_buf, 0)), (0, 16, 64)).unwrap();
        let b2 = bound(&list, (&src_buf, 64), Some((&count_buf, 0)), (1, 20, 128)).unwrap();
        assert_eq!(
            b1.as_raw(),
            b2.as_raw(),
            "scratch buffer within capacity must be reused"
        );

        // A call needing >64 KiB grows the scratch buffer mid-list while keeping
        // `b1` alive until reset.
        let b3 = bound(&list, (&src_buf, 0), Some((&count_buf, 0)), (1, 20, 5000)).unwrap();
        assert_ne!(
            b3.as_raw(),
            b1.as_raw(),
            "larger request must grow scratch buffer"
        );

        list.close();
        host.execute(&[&list]);
        list.reset();

        // After reset, requests up to the grown high-water mark reuse `b3` with
        // zero new allocations.
        let b4 = bound(&list, (&src_buf, 0), Some((&count_buf, 0)), (1, 20, 4096)).unwrap();
        assert_eq!(
            b4.as_raw(),
            b3.as_raw(),
            "grown scratch buffer must persist across reset"
        );
        list.close();
        host.execute(&[&list]);
        list.reset();
    }
}

/// What one small draw costs this card, bare and with one thing changed
/// between every two draws: a measurement, not a check (it asserts only
/// that the card answered). The timing run of the lit scene (run 187) has
/// some 11,000 small commands a frame at 5 to 16 microseconds each, and no
/// log says whether that is what we put around a command or what the card
/// takes for one. Each variant here is 10,000 one-triangle draws into a
/// 2560x1440 target, timed on the card by one pair of timestamps around
/// the whole batch (not one per command, which would time the stamps).
///
/// Run by name, no game needed:
/// `cargo test -p victory-gpu --release -- --ignored bare_command_cost --nocapture`
#[cfg(test)]
mod bare_cost {
    use windows::Win32::Foundation::{HANDLE, RECT};
    use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL_12_0, D3D_PRIMITIVE_TOPOLOGY};
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::Win32::Graphics::Dxgi::*;
    use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
    use windows::core::{Interface, s};

    use crate::host::{compile, transition};

    /// Draws in a batch.
    const DRAWS: u32 = 10_000;
    const WIDTH: u32 = 2560;
    const HEIGHT: u32 = 1440;

    /// One small triangle in the middle of the target (about 180 pixels),
    /// and two pixel programs that read one texel of a texture through a
    /// table, so that the view heap set is in use.
    const DRAW: &str = r#"
#define RS "DescriptorTable(SRV(t0))"
Texture2D<float4> image : register(t0);
[RootSignature(RS)]
float4 corner(uint i : SV_VertexID) : SV_Position {
    float2 p = float2((i << 1) & 2, i & 2);
    return float4(p * 0.02 - 0.01, 0.5, 1.0);
}
[RootSignature(RS)]
float4 first(float4 at : SV_Position) : SV_Target {
    return image.Load(int3(0, 0, 0));
}
[RootSignature(RS)]
float4 second(float4 at : SV_Position) : SV_Target {
    return 1.0 - image.Load(int3(0, 0, 0));
}
"#;

    /// A compute pass of next to nothing, as our clamp of an indirect
    /// record is: one group of one thread that writes one word.
    const WORK: &str = r#"
#define RS "UAV(u0)"
RWByteAddressBuffer words : register(u0);
[RootSignature(RS)]
[numthreads(1, 1, 1)]
void work() {
    words.Store(0, words.Load(0) + 1);
}
"#;

    /// What changes between every two draws of a batch.
    #[derive(Clone, Copy, PartialEq)]
    enum Between {
        /// Nothing.
        Nothing,
        /// The pipeline: two alternate.
        Pipeline,
        /// A second texture goes from target to shader read and back.
        BarrierPair,
        /// The depth texture bound for testing goes from write to read or
        /// back.
        DepthMove,
        /// The pair of descriptor heaps: two pairs alternate.
        Heaps,
        /// The colour target: two alternate.
        Targets,
        /// A compute pass of ours of one group, and the pipeline back.
        Compute,
        /// The same between two waits for every earlier shader write, as
        /// the clamp records them.
        ComputeWithWaits,
    }

    struct Rig {
        queue: ID3D12CommandQueue,
        allocator: ID3D12CommandAllocator,
        list: ID3D12GraphicsCommandList,
        fence: ID3D12Fence,
        submitted: u64,
        event: HANDLE,
        root: ID3D12RootSignature,
        pipelines: [ID3D12PipelineState; 2],
        work_root: ID3D12RootSignature,
        work: ID3D12PipelineState,
        words: ID3D12Resource,
        other: ID3D12Resource,
        depth: ID3D12Resource,
        /// Kept alive: the views below name them.
        _kept: Vec<ID3D12Resource>,
        _target_heaps: [ID3D12DescriptorHeap; 2],
        heap_pairs: [[Option<ID3D12DescriptorHeap>; 2]; 2],
        tables: [D3D12_GPU_DESCRIPTOR_HANDLE; 2],
        targets: [D3D12_CPU_DESCRIPTOR_HANDLE; 2],
        _depth_written: D3D12_CPU_DESCRIPTOR_HANDLE,
        depth_tested: D3D12_CPU_DESCRIPTOR_HANDLE,
        stamps: ID3D12QueryHeap,
        back: ID3D12Resource,
        card: String,
    }

    fn texture(
        device: &ID3D12Device,
        (width, height): (u32, u32),
        format: DXGI_FORMAT,
        flags: D3D12_RESOURCE_FLAGS,
        state: D3D12_RESOURCE_STATES,
    ) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(width),
            Height: height,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Flags: flags,
            ..Default::default()
        };
        let mut out: Option<ID3D12Resource> = None;
        // SAFETY: plain texture creation.
        unsafe {
            device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut out)
                .unwrap();
        }
        out.unwrap()
    }

    fn buffer(
        device: &ID3D12Device,
        size: u64,
        kind: D3D12_HEAP_TYPE,
        flags: D3D12_RESOURCE_FLAGS,
        state: D3D12_RESOURCE_STATES,
    ) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES {
            Type: kind,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: flags,
            ..Default::default()
        };
        let mut out: Option<ID3D12Resource> = None;
        // SAFETY: plain buffer creation.
        unsafe {
            device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut out)
                .unwrap();
        }
        out.unwrap()
    }

    fn heap(
        device: &ID3D12Device,
        kind: D3D12_DESCRIPTOR_HEAP_TYPE,
        count: u32,
        visible: bool,
    ) -> ID3D12DescriptorHeap {
        let flags = if visible {
            D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE
        } else {
            D3D12_DESCRIPTOR_HEAP_FLAG_NONE
        };
        // SAFETY: plain heap creation.
        unsafe {
            device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: count,
                    Flags: flags,
                    NodeMask: 0,
                })
                .unwrap()
        }
    }

    fn pipeline(
        device: &ID3D12Device,
        root: &ID3D12RootSignature,
        vs: &[u8],
        ps: &[u8],
    ) -> ID3D12PipelineState {
        let code = |bytes: &[u8]| D3D12_SHADER_BYTECODE {
            pShaderBytecode: bytes.as_ptr().cast(),
            BytecodeLength: bytes.len(),
        };
        let mut blend = D3D12_BLEND_DESC::default();
        blend.RenderTarget[0].RenderTargetWriteMask = 0xf;
        let mut formats = [DXGI_FORMAT(0); 8];
        formats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
        // SAFETY: the description points at live data and never releases
        // its pointer to the root signature.
        unsafe {
            let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(root),
                VS: code(vs),
                PS: code(ps),
                BlendState: blend,
                SampleMask: u32::MAX,
                RasterizerState: D3D12_RASTERIZER_DESC {
                    FillMode: D3D12_FILL_MODE_SOLID,
                    CullMode: D3D12_CULL_MODE_NONE,
                    DepthClipEnable: true.into(),
                    ..Default::default()
                },
                // Depth is tested and never written, so the texture may be
                // in the write state or in the read state under one view.
                DepthStencilState: D3D12_DEPTH_STENCIL_DESC {
                    DepthEnable: true.into(),
                    DepthWriteMask: D3D12_DEPTH_WRITE_MASK_ZERO,
                    DepthFunc: D3D12_COMPARISON_FUNC_LESS_EQUAL,
                    ..Default::default()
                },
                PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                NumRenderTargets: 1,
                RTVFormats: formats,
                DSVFormat: DXGI_FORMAT_D32_FLOAT,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                ..Default::default()
            };
            device.CreateGraphicsPipelineState(&desc).unwrap()
        }
    }

    impl Rig {
        /// The default adapter, as the layer takes it; `None` without one
        /// or on a software adapter.
        fn new() -> Option<Self> {
            let vs = compile(DRAW, s!("corner"), s!("vs_5_1")).ok()?;
            let ps = [
                compile(DRAW, s!("first"), s!("ps_5_1")).ok()?,
                compile(DRAW, s!("second"), s!("ps_5_1")).ok()?,
            ];
            let cs = compile(WORK, s!("work"), s!("cs_5_1")).ok()?;
            // SAFETY: plain object creation on a device of our own; the
            // views are made in heaps that live as long as the rig.
            unsafe {
                let mut device: Option<ID3D12Device> = None;
                crate::no_card::D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).ok()?;
                let device = device?;
                let desc = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))
                    .and_then(|factory| {
                        factory.EnumAdapterByLuid::<IDXGIAdapter3>(device.GetAdapterLuid())
                    })
                    .ok()?
                    .cast::<IDXGIAdapter1>()
                    .ok()?
                    .GetDesc1()
                    .ok()?;
                if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                    return None;
                }
                let card = String::from_utf16_lossy(&desc.Description)
                    .trim_end_matches('\0')
                    .to_owned();
                let queue: ID3D12CommandQueue = device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                        Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                        ..Default::default()
                    })
                    .ok()?;
                let allocator: ID3D12CommandAllocator = device
                    .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                    .ok()?;
                crate::alloc_count::track(&allocator);
                let list: ID3D12GraphicsCommandList = device
                    .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
                    .ok()?;
                let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
                let event = CreateEventW(None, false, false, None).ok()?;

                let root: ID3D12RootSignature = device.CreateRootSignature(0, &vs[..]).ok()?;
                let pipelines = [
                    pipeline(&device, &root, &vs, &ps[0]),
                    pipeline(&device, &root, &vs, &ps[1]),
                ];
                let work_root: ID3D12RootSignature = device.CreateRootSignature(0, &cs[..]).ok()?;
                let work: ID3D12PipelineState = device
                    .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                        pRootSignature: std::mem::transmute_copy(&work_root),
                        CS: D3D12_SHADER_BYTECODE {
                            pShaderBytecode: cs.as_ptr().cast(),
                            BytecodeLength: cs.len(),
                        },
                        ..Default::default()
                    })
                    .ok()?;

                let size = (WIDTH, HEIGHT);
                let colour = |state| {
                    texture(
                        &device,
                        size,
                        DXGI_FORMAT_R8G8B8A8_UNORM,
                        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                        state,
                    )
                };
                let target = [
                    colour(D3D12_RESOURCE_STATE_RENDER_TARGET),
                    colour(D3D12_RESOURCE_STATE_RENDER_TARGET),
                ];
                let other = colour(D3D12_RESOURCE_STATE_RENDER_TARGET);
                let depth = texture(
                    &device,
                    size,
                    DXGI_FORMAT_D32_FLOAT,
                    D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
                    D3D12_RESOURCE_STATE_DEPTH_WRITE,
                );
                let image = texture(
                    &device,
                    (4, 4),
                    DXGI_FORMAT_R8G8B8A8_UNORM,
                    D3D12_RESOURCE_FLAG_NONE,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                );
                let words = buffer(
                    &device,
                    64 << 10,
                    D3D12_HEAP_TYPE_DEFAULT,
                    D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                );
                let back = buffer(
                    &device,
                    16,
                    D3D12_HEAP_TYPE_READBACK,
                    D3D12_RESOURCE_FLAG_NONE,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                );
                let mut stamps: Option<ID3D12QueryHeap> = None;
                device
                    .CreateQueryHeap(
                        &D3D12_QUERY_HEAP_DESC {
                            Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                            Count: 2,
                            NodeMask: 0,
                        },
                        &mut stamps,
                    )
                    .ok()?;
                let stamps = stamps?;

                // Target and depth views.
                let rtvs = heap(&device, D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 2, false);
                let rtv_step = device
                    .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV)
                    as usize;
                let mut targets = [rtvs.GetCPUDescriptorHandleForHeapStart(); 2];
                targets[1].ptr += rtv_step;
                device.CreateRenderTargetView(&target[0], None, targets[0]);
                device.CreateRenderTargetView(&target[1], None, targets[1]);
                let dsvs = heap(&device, D3D12_DESCRIPTOR_HEAP_TYPE_DSV, 2, false);
                let dsv_step = device
                    .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_DSV)
                    as usize;
                let depth_written = dsvs.GetCPUDescriptorHandleForHeapStart();
                let mut depth_tested = depth_written;
                depth_tested.ptr += dsv_step;
                device.CreateDepthStencilView(&depth, None, depth_written);
                let tested = D3D12_DEPTH_STENCIL_VIEW_DESC {
                    Format: DXGI_FORMAT_D32_FLOAT,
                    ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2D,
                    Flags: D3D12_DSV_FLAG_READ_ONLY_DEPTH,
                    ..Default::default()
                };
                device.CreateDepthStencilView(&depth, Some(&tested), depth_tested);

                // Two pairs of shader-visible heaps: views (one view of the
                // small texture each) and samplers (none used).
                let view_heaps = [
                    heap(&device, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 1, true),
                    heap(&device, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 1, true),
                ];
                let sampler_heaps = [
                    heap(&device, D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER, 1, true),
                    heap(&device, D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER, 1, true),
                ];
                for views in &view_heaps {
                    device.CreateShaderResourceView(
                        &image,
                        None,
                        views.GetCPUDescriptorHandleForHeapStart(),
                    );
                }
                let tables = [
                    view_heaps[0].GetGPUDescriptorHandleForHeapStart(),
                    view_heaps[1].GetGPUDescriptorHandleForHeapStart(),
                ];
                let heap_pairs = [
                    [Some(view_heaps[0].clone()), Some(sampler_heaps[0].clone())],
                    [Some(view_heaps[1].clone()), Some(sampler_heaps[1].clone())],
                ];

                // The first list: both targets and the depth texture cleared.
                list.ClearRenderTargetView(targets[0], &[0.0; 4], None);
                list.ClearRenderTargetView(targets[1], &[0.0; 4], None);
                list.ClearDepthStencilView(depth_written, D3D12_CLEAR_FLAG_DEPTH, 1.0, 0, None);
                let [first_target, second_target] = target;
                let mut rig = Rig {
                    queue,
                    allocator,
                    list,
                    fence,
                    submitted: 0,
                    event,
                    root,
                    pipelines,
                    work_root,
                    work,
                    words,
                    other,
                    depth,
                    _kept: vec![first_target, second_target, image],
                    _target_heaps: [rtvs, dsvs],
                    heap_pairs,
                    tables,
                    targets,
                    _depth_written: depth_written,
                    depth_tested,
                    stamps,
                    back,
                    card,
                };
                rig.finish();
                Some(rig)
            }
        }

        /// Closes the open list, runs it, waits for the card and opens the
        /// list again.
        fn finish(&mut self) {
            self.submitted += 1;
            // SAFETY: our list, queue and fence; the allocator is reset
            // only after the card finished everything recorded from it.
            unsafe {
                self.list.Close().unwrap();
                let run: ID3D12CommandList = self.list.cast().unwrap();
                self.queue.ExecuteCommandLists(&[Some(run)]);
                self.queue.Signal(&self.fence, self.submitted).unwrap();
                self.fence
                    .SetEventOnCompletion(self.submitted, self.event)
                    .unwrap();
                WaitForSingleObject(self.event, INFINITE);
                self.allocator.Reset().unwrap();
                self.list.Reset(&self.allocator, None).unwrap();
            }
        }

        /// What every list starts with: a new list has nothing set.
        fn begin(&self) {
            let l = &self.list;
            // SAFETY: an open list and live objects and views.
            unsafe {
                l.SetDescriptorHeaps(&self.heap_pairs[0]);
                l.SetGraphicsRootSignature(&self.root);
                l.SetPipelineState(&self.pipelines[0]);
                l.SetGraphicsRootDescriptorTable(0, self.tables[0]);
                l.OMSetRenderTargets(1, Some(&self.targets[0]), false, Some(&self.depth_tested));
                l.RSSetViewports(&[D3D12_VIEWPORT {
                    TopLeftX: 0.0,
                    TopLeftY: 0.0,
                    Width: WIDTH as f32,
                    Height: HEIGHT as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                }]);
                l.RSSetScissorRects(&[RECT {
                    left: 0,
                    top: 0,
                    right: WIDTH as i32,
                    bottom: HEIGHT as i32,
                }]);
                // A triangle list.
                l.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY(4));
            }
        }

        /// One batch of [`DRAWS`] draws in `lists` lists run one by one,
        /// with `between` recorded before every draw: the microseconds a
        /// draw took on the card, and the milliseconds recording took.
        fn batch(&mut self, between: Between, lists: u32) -> (f64, f64) {
            let (target, read, written, tested) = (
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                D3D12_RESOURCE_STATE_DEPTH_WRITE,
                D3D12_RESOURCE_STATE_DEPTH_READ,
            );
            let started = std::time::Instant::now();
            let mut drawn = 0u32;
            for part in 0..lists {
                let l = &self.list;
                // SAFETY: an open list; our query heap; live objects.
                unsafe {
                    if part == 0 {
                        l.EndQuery(&self.stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0);
                    }
                }
                self.begin();
                // SAFETY: an open list with everything set; live objects.
                // Every state moved is moved back within the batch (the
                // draws of a list are an even number).
                unsafe {
                    for _ in 0..DRAWS / lists {
                        let odd = (drawn % 2) as usize;
                        match between {
                            Between::Nothing => {}
                            Between::Pipeline => l.SetPipelineState(&self.pipelines[odd]),
                            Between::BarrierPair => {
                                l.ResourceBarrier(&[transition(&self.other, target, read)]);
                                l.ResourceBarrier(&[transition(&self.other, read, target)]);
                            }
                            Between::DepthMove => {
                                let (from, to) = if odd == 0 {
                                    (written, tested)
                                } else {
                                    (tested, written)
                                };
                                l.ResourceBarrier(&[transition(&self.depth, from, to)]);
                            }
                            Between::Heaps => {
                                l.SetDescriptorHeaps(&self.heap_pairs[odd]);
                                l.SetGraphicsRootDescriptorTable(0, self.tables[odd]);
                            }
                            Between::Targets => {
                                l.OMSetRenderTargets(
                                    1,
                                    Some(&self.targets[odd]),
                                    false,
                                    Some(&self.depth_tested),
                                );
                            }
                            Between::Compute | Between::ComputeWithWaits => {
                                let waits = between == Between::ComputeWithWaits;
                                if waits {
                                    l.ResourceBarrier(&[super::uav_barrier()]);
                                }
                                l.SetComputeRootSignature(&self.work_root);
                                l.SetPipelineState(&self.work);
                                l.SetComputeRootUnorderedAccessView(
                                    0,
                                    self.words.GetGPUVirtualAddress(),
                                );
                                l.Dispatch(1, 1, 1);
                                if waits {
                                    l.ResourceBarrier(&[super::uav_barrier()]);
                                }
                                l.SetPipelineState(&self.pipelines[0]);
                            }
                        }
                        l.DrawInstanced(3, 1, 0, 0);
                        drawn += 1;
                    }
                    if part + 1 < lists {
                        // The next list of the batch: this one is sent on
                        // its own and the list is opened again at once
                        // (the allocator is not reset before the card is
                        // done with all of them).
                        l.Close().unwrap();
                        let run: ID3D12CommandList = l.cast().unwrap();
                        self.queue.ExecuteCommandLists(&[Some(run)]);
                        l.Reset(&self.allocator, None).unwrap();
                    } else {
                        l.EndQuery(&self.stamps, D3D12_QUERY_TYPE_TIMESTAMP, 1);
                        l.ResolveQueryData(
                            &self.stamps,
                            D3D12_QUERY_TYPE_TIMESTAMP,
                            0,
                            2,
                            &self.back,
                            0,
                        );
                    }
                }
            }
            let recording = started.elapsed().as_secs_f64() * 1e3;
            self.finish();
            let mut data = std::ptr::null_mut();
            let range = D3D12_RANGE { Begin: 0, End: 16 };
            // SAFETY: a read-back buffer the finished list resolved two
            // timestamps into.
            let ticks = unsafe {
                self.back.Map(0, Some(&range), Some(&mut data)).unwrap();
                let stamps = std::slice::from_raw_parts(data.cast::<u64>(), 2).to_vec();
                self.back.Unmap(0, None);
                stamps[1].saturating_sub(stamps[0])
            };
            // SAFETY: a plain query of our queue.
            let frequency = unsafe { self.queue.GetTimestampFrequency() }
                .unwrap_or(1)
                .max(1);
            (
                ticks as f64 * 1e6 / frequency as f64 / f64::from(drawn.max(1)),
                recording,
            )
        }
    }

    #[test]
    #[ignore = "a measurement on the card: run it by name with --ignored --nocapture"]
    fn bare_command_cost() {
        let Some(mut rig) = Rig::new() else {
            eprintln!("no hardware adapter, or our shaders did not compile; skipped");
            return;
        };
        eprintln!(
            "bare command cost on {}: {DRAWS} one-triangle draws into {WIDTH}x{HEIGHT}, three batches each",
            rig.card
        );
        // The first batch pays for whatever the driver does at first use.
        rig.batch(Between::Nothing, 1);
        let variants = [
            ("(a) nothing changes between draws", Between::Nothing, 1),
            ("(b) another pipeline every draw", Between::Pipeline, 1),
            (
                "(c) a barrier pair on a second texture every draw",
                Between::BarrierPair,
                1,
            ),
            (
                "(d) the tested depth texture moved between write and read every draw",
                Between::DepthMove,
                1,
            ),
            (
                "(e) another pair of descriptor heaps every draw",
                Between::Heaps,
                1,
            ),
            ("(f) another colour target every draw", Between::Targets, 1),
            (
                "(g) nothing changes, in 100 lists run one by one",
                Between::Nothing,
                100,
            ),
            (
                "(h) a compute pass of ours of one group before every draw",
                Between::Compute,
                1,
            ),
            (
                "(i) the same pass between two waits for earlier shader writes",
                Between::ComputeWithWaits,
                1,
            ),
        ];
        let mut least = Vec::new();
        for (name, between, lists) in variants {
            let mut runs: Vec<(f64, f64)> = (0..3).map(|_| rig.batch(between, lists)).collect();
            runs.sort_by(|a, b| a.0.total_cmp(&b.0));
            eprintln!(
                "{name}: {:.2} microseconds a draw on the card (the three: {:.2}, {:.2}, {:.2}); recording took {:.1} ms",
                runs[0].0, runs[0].0, runs[1].0, runs[2].0, runs[0].1
            );
            least.push(runs[0].0);
        }
        assert!(
            least.iter().all(|us| us.is_finite() && *us > 0.0),
            "the card gave no time for a batch"
        );
    }
}


#[cfg(test)]
mod clamp_no_global_uav_tests {
    use super::*;

    #[test]
    fn clamp_after_skip_drops_only_post_clamp_uav_when_enabled() {
        // Default OFF: matches previous `usize::from(!waits)`.
        assert_eq!(clamp_after_skip(true, false), 0);
        assert_eq!(clamp_after_skip(false, false), 1);
        // Enabled ON: always skips `second[0]` (NULL UAV barrier), keeps `second[1]` (transition).
        assert_eq!(clamp_after_skip(true, true), 1);
        assert_eq!(clamp_after_skip(false, true), 1);
    }

    #[test]
    fn clamp_no_global_uav_is_live_and_defaults_off() {
        victory_core::settings::check_live(
            "VICTORY_CLAMP_NO_GLOBAL_UAV",
            "1",
            clamp_no_global_uav,
            false,
            true,
        );
    }
}
