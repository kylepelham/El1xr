//! (gpuaudit, #399) Read-only runtime audit counters (`VICTORY_GPU_AUDIT=1`,
//! off by default, zero behaviour change) measuring which D3D12.X GPU
//! command-list, barrier, predication, query, CBV alignment, sampler, and
//! texback paths actually fire in GTA VI.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

/// Whether the read-only GPU audit counters are active (`VICTORY_GPU_AUDIT=1`).
#[inline]
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_GPU_AUDIT").is_some_and(|v| v == "1"))
}

// 1. SetPredication (slot 31)
static PRED_TOTAL: AtomicU64 = AtomicU64::new(0);
static PRED_SET: AtomicU64 = AtomicU64::new(0);
static PRED_CLEAR: AtomicU64 = AtomicU64::new(0);
static PRED_OP: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3]; // 0=EQ0, 1=NE0, 2=other
static PRED_FRAME: AtomicU64 = AtomicU64::new(0);

#[inline]
pub(crate) fn note_predication(buffer_non_null: bool, op: u32) {
    if !on() {
        return;
    }
    PRED_TOTAL.fetch_add(1, Relaxed);
    PRED_FRAME.fetch_add(1, Relaxed);
    if buffer_non_null {
        PRED_SET.fetch_add(1, Relaxed);
    } else {
        PRED_CLEAR.fetch_add(1, Relaxed);
    }
    let idx = if op <= 1 { op as usize } else { 2 };
    PRED_OP[idx].fetch_add(1, Relaxed);
}

// 2. Queries: CreateQueryHeap, BeginQuery, EndQuery, ResolveQueryData
const QKINDS: usize = 16;
static QUERY_HEAP_BY_KIND: [AtomicU64; QKINDS] = [const { AtomicU64::new(0) }; QKINDS];
static QUERY_BEGIN_BY_KIND: [AtomicU64; QKINDS] = [const { AtomicU64::new(0) }; QKINDS];
static QUERY_END_BY_KIND: [AtomicU64; QKINDS] = [const { AtomicU64::new(0) }; QKINDS];
static QUERY_RESOLVE_CALLS: [AtomicU64; QKINDS] = [const { AtomicU64::new(0) }; QKINDS];
static QUERY_RESOLVE_COUNT: [AtomicU64; QKINDS] = [const { AtomicU64::new(0) }; QKINDS];
static QUERY_RESOLVE_OOB: AtomicU64 = AtomicU64::new(0);

#[inline]
fn qidx(kind: u32) -> usize {
    (kind as usize).min(QKINDS - 1)
}

#[inline]
pub(crate) fn note_query_heap(kind: u32) {
    if on() {
        QUERY_HEAP_BY_KIND[qidx(kind)].fetch_add(1, Relaxed);
    }
}

#[inline]
pub(crate) fn note_query_begin(kind: u32) {
    if on() {
        QUERY_BEGIN_BY_KIND[qidx(kind)].fetch_add(1, Relaxed);
    }
}

#[inline]
pub(crate) fn note_query_end(kind: u32) {
    if on() {
        QUERY_END_BY_KIND[qidx(kind)].fetch_add(1, Relaxed);
    }
}

#[inline]
pub(crate) fn note_query_resolve(kind: u32, count: u32, oob: bool) {
    if on() {
        let i = qidx(kind);
        QUERY_RESOLVE_CALLS[i].fetch_add(1, Relaxed);
        QUERY_RESOLVE_COUNT[i].fetch_add(u64::from(count), Relaxed);
        if oob {
            QUERY_RESOLVE_OOB.fetch_add(1, Relaxed);
        }
    }
}

// 3. ResourceBarrier
static RB_CALLS: AtomicU64 = AtomicU64::new(0);
static RB_KIND: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4]; // trans, alias, uav, other
static RB_TRANS_SUBRES_NON_ALL_TEX: AtomicU64 = AtomicU64::new(0);
static RB_TRANS_SUBRES_NON_ALL_BUF: AtomicU64 = AtomicU64::new(0);
static RB_TRANS_SUBRES_NON_ALL_UNK: AtomicU64 = AtomicU64::new(0);
static RB_TRANS_BEGIN_ONLY: AtomicU64 = AtomicU64::new(0);
static RB_TRANS_END_ONLY: AtomicU64 = AtomicU64::new(0);
static RB_TRANS_BUF: AtomicU64 = AtomicU64::new(0);
static RB_TRANS_TEX: AtomicU64 = AtomicU64::new(0);
static RB_TRANS_UNK: AtomicU64 = AtomicU64::new(0);
static RB_UAV_NULL: AtomicU64 = AtomicU64::new(0);
static RB_UAV_BUF: AtomicU64 = AtomicU64::new(0);
static RB_UAV_TEX: AtomicU64 = AtomicU64::new(0);

#[inline]
pub(crate) fn note_rb_call() {
    if on() {
        RB_CALLS.fetch_add(1, Relaxed);
    }
}

#[inline]
pub(crate) fn note_rb_entry(
    kind: u32,
    flags: u32,
    subresource: u32,
    is_null: bool,
    is_buf: bool,
    is_tex: bool,
) {
    if !on() {
        return;
    }
    RB_KIND[(kind as usize).min(3)].fetch_add(1, Relaxed);
    match kind {
        0 => {
            if flags & 1 != 0 {
                RB_TRANS_BEGIN_ONLY.fetch_add(1, Relaxed);
            }
            if flags & 2 != 0 {
                RB_TRANS_END_ONLY.fetch_add(1, Relaxed);
            }
            if is_buf {
                RB_TRANS_BUF.fetch_add(1, Relaxed);
            } else if is_tex {
                RB_TRANS_TEX.fetch_add(1, Relaxed);
            } else {
                RB_TRANS_UNK.fetch_add(1, Relaxed);
            }
            if subresource != 0xffff_ffff {
                if is_tex {
                    RB_TRANS_SUBRES_NON_ALL_TEX.fetch_add(1, Relaxed);
                } else if is_buf {
                    RB_TRANS_SUBRES_NON_ALL_BUF.fetch_add(1, Relaxed);
                } else {
                    RB_TRANS_SUBRES_NON_ALL_UNK.fetch_add(1, Relaxed);
                }
            }
        }
        2 => {
            if is_null {
                RB_UAV_NULL.fetch_add(1, Relaxed);
            } else if is_buf {
                RB_UAV_BUF.fetch_add(1, Relaxed);
            } else if is_tex {
                RB_UAV_TEX.fetch_add(1, Relaxed);
            }
        }
        _ => {}
    }
}

// 4. barrier_groups (enhanced barriers)
static BG_CALLS: AtomicU64 = AtomicU64::new(0);
static BG_UNREAD: AtomicU64 = AtomicU64::new(0);
static BG_GROUP_TYPE: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4]; // global, tex, buf, other
static BG_BARRIER_TYPE: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static BG_SYNC_BEFORE_ZERO: AtomicU64 = AtomicU64::new(0);
static BG_SYNC_AFTER_ZERO: AtomicU64 = AtomicU64::new(0);
static BG_SYNC_BEFORE_BIT: [AtomicU64; 32] = [const { AtomicU64::new(0) }; 32];
static BG_SYNC_AFTER_BIT: [AtomicU64; 32] = [const { AtomicU64::new(0) }; 32];
static BG_ACCESS_BEFORE_ZERO: AtomicU64 = AtomicU64::new(0);
static BG_ACCESS_AFTER_ZERO: AtomicU64 = AtomicU64::new(0);
static BG_ACCESS_BEFORE_BIT: [AtomicU64; 32] = [const { AtomicU64::new(0) }; 32];
static BG_ACCESS_AFTER_BIT: [AtomicU64; 32] = [const { AtomicU64::new(0) }; 32];
static BG_TEX_DISCARD: AtomicU64 = AtomicU64::new(0);
static BG_TEX_FLAGS_OTHER: AtomicU64 = AtomicU64::new(0);
static BG_TEX_SUBRES_PARTIAL: AtomicU64 = AtomicU64::new(0);
static BG_TEX_LAYOUTS: Mutex<Option<BTreeMap<(u32, u32), u64>>> = Mutex::new(None);

#[cfg(windows)]
const _: () = {
    use windows::Win32::Graphics::Direct3D12::*;
    assert!(size_of::<D3D12_BARRIER_GROUP>() == 16);
    assert!(size_of::<D3D12_GLOBAL_BARRIER>() == 16);
    assert!(size_of::<D3D12_TEXTURE_BARRIER>() == 64);
    assert!(size_of::<D3D12_BUFFER_BARRIER>() == 40);
    assert!(core::mem::offset_of!(D3D12_TEXTURE_BARRIER, LayoutBefore) == 16);
    assert!(core::mem::offset_of!(D3D12_TEXTURE_BARRIER, LayoutAfter) == 20);
    assert!(core::mem::offset_of!(D3D12_TEXTURE_BARRIER, Subresources) == 32);
    assert!(core::mem::offset_of!(D3D12_TEXTURE_BARRIER, Flags) == 56);
};

fn count_bits(mut mask: u32, table: &[AtomicU64; 32], zero: &AtomicU64) {
    if mask == 0 {
        zero.fetch_add(1, Relaxed);
        return;
    }
    while mask != 0 {
        let b = mask.trailing_zeros() as usize;
        table[b].fetch_add(1, Relaxed);
        mask &= mask - 1;
    }
}

/// Inspects enhanced barrier groups as passed to `list::barrier_groups`.
///
/// # Safety
/// `groups` points to `count` 16-byte `D3D12_BARRIER_GROUP` entries.
pub(crate) unsafe fn note_barrier_groups(count: u32, groups: *const u8) {
    if !on() {
        return;
    }
    BG_CALLS.fetch_add(1, Relaxed);
    const MOST: u32 = 4096;
    if groups.is_null() || count == 0 || count > MOST {
        BG_UNREAD.fetch_add(1, Relaxed);
        return;
    }
    let mut local_layouts: Vec<(u32, u32)> = Vec::new();
    for g in 0..count as usize {
        // SAFETY: caller passed `count` 16-byte groups.
        let (kind, n, ptr) = unsafe {
            let at = groups.add(g * 16);
            (
                at.cast::<u32>().read_unaligned(),
                at.add(4).cast::<u32>().read_unaligned(),
                at.add(8).cast::<*const u8>().read_unaligned(),
            )
        };
        BG_GROUP_TYPE[(kind as usize).min(3)].fetch_add(1, Relaxed);
        let step = match kind {
            0 => 16usize,
            1 => 64usize,
            2 => 40usize,
            _ => {
                BG_UNREAD.fetch_add(1, Relaxed);
                continue;
            }
        };
        if n > MOST || (n > 0 && ptr.is_null()) {
            BG_UNREAD.fetch_add(1, Relaxed);
            continue;
        }
        BG_BARRIER_TYPE[kind as usize].fetch_add(u64::from(n), Relaxed);
        for b in 0..n as usize {
            // SAFETY: within `n` entries of `step` bytes.
            let base = unsafe { ptr.add(b * step) };
            let (sb, sa, ab, aa) = unsafe {
                let w = base.cast::<u32>();
                (
                    w.read_unaligned(),
                    w.add(1).read_unaligned(),
                    w.add(2).read_unaligned(),
                    w.add(3).read_unaligned(),
                )
            };
            count_bits(sb, &BG_SYNC_BEFORE_BIT, &BG_SYNC_BEFORE_ZERO);
            count_bits(sa, &BG_SYNC_AFTER_BIT, &BG_SYNC_AFTER_ZERO);
            count_bits(ab, &BG_ACCESS_BEFORE_BIT, &BG_ACCESS_BEFORE_ZERO);
            count_bits(aa, &BG_ACCESS_AFTER_BIT, &BG_ACCESS_AFTER_ZERO);
            if kind == 1 {
                // SAFETY: 64-byte D3D12_TEXTURE_BARRIER layout checked at compile time.
                let (lb, la, first_mip, num_mips, flags) = unsafe {
                    (
                        base.add(16).cast::<u32>().read_unaligned(),
                        base.add(20).cast::<u32>().read_unaligned(),
                        base.add(32).cast::<u32>().read_unaligned(),
                        base.add(36).cast::<u32>().read_unaligned(),
                        base.add(56).cast::<u32>().read_unaligned(),
                    )
                };
                if flags & 1 != 0 {
                    BG_TEX_DISCARD.fetch_add(1, Relaxed);
                }
                if flags & !1 != 0 {
                    BG_TEX_FLAGS_OTHER.fetch_add(1, Relaxed);
                }
                // NumMipLevels == 0 means IndexOrFirstMipLevel is a single subresource index
                // (or 0xffffffff for all subresources); NumMipLevels > 0 is a mip/array range.
                if (num_mips == 0 && first_mip != 0xffff_ffff) || num_mips > 0 {
                    BG_TEX_SUBRES_PARTIAL.fetch_add(1, Relaxed);
                }
                local_layouts.push((lb, la));
            }
        }
    }
    if !local_layouts.is_empty() {
        let mut map = BG_TEX_LAYOUTS.lock().unwrap_or_else(|e| e.into_inner());
        let map = map.get_or_insert_with(BTreeMap::new);
        for pair in local_layouts {
            *map.entry(pair).or_insert(0) += 1;
        }
    }
}

// 5. CBV alignment in descriptor/host.rs
static CBV_MAKE_TOTAL: AtomicU64 = AtomicU64::new(0);
static CBV_MAKE_UNALIGNED_256: AtomicU64 = AtomicU64::new(0);
static CBV_MAKE_PORT_CBV: AtomicU64 = AtomicU64::new(0);
static CBV_MAKE_REJECTED_UNALIGNED: AtomicU64 = AtomicU64::new(0);

#[inline]
pub(crate) fn note_cbv_make(gpu: u64, port_cbv_on: bool) {
    if !on() {
        return;
    }
    CBV_MAKE_TOTAL.fetch_add(1, Relaxed);
    let unaligned = gpu % 256 != 0;
    if unaligned {
        CBV_MAKE_UNALIGNED_256.fetch_add(1, Relaxed);
    }
    if port_cbv_on {
        CBV_MAKE_PORT_CBV.fetch_add(1, Relaxed);
    } else if unaligned {
        CBV_MAKE_REJECTED_UNALIGNED.fetch_add(1, Relaxed);
    }
}

// 6. Samplers
static SAMP_PC_TOTAL: AtomicU64 = AtomicU64::new(0);
static SAMP_CONSOLE_TOTAL: AtomicU64 = AtomicU64::new(0);
static SAMP_COMPARE: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];
static SAMP_FLAGS_NZ: AtomicU64 = AtomicU64::new(0);
static SAMP_FLAGS_OR: AtomicU64 = AtomicU64::new(0);
static SAMP_FILTER_Z_NZ: AtomicU64 = AtomicU64::new(0);
static SAMP_FILTER_Z_OR: AtomicU64 = AtomicU64::new(0);
static SAMP_FILTER_Z_DIFF: AtomicU64 = AtomicU64::new(0);
static SAMP_W12_NZ: AtomicU64 = AtomicU64::new(0);
static SAMP_W14_NZ: AtomicU64 = AtomicU64::new(0);
static SAMP_W15_NZ: AtomicU64 = AtomicU64::new(0);
static SAMP_W21_NZ: AtomicU64 = AtomicU64::new(0);
static SAMP_W22_NZ: AtomicU64 = AtomicU64::new(0);
static SAMP_W23_26_NZ: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

#[inline]
pub(crate) fn note_sampler_pc() {
    if on() {
        SAMP_PC_TOTAL.fetch_add(1, Relaxed);
    }
}

#[inline]
pub(crate) fn note_sampler_console(words: &[u32; 27]) {
    if !on() {
        return;
    }
    SAMP_CONSOLE_TOTAL.fetch_add(1, Relaxed);
    let cmp = (words[16] as usize).min(9);
    SAMP_COMPARE[cmp].fetch_add(1, Relaxed);
    if words[0] != 0 {
        SAMP_FLAGS_NZ.fetch_add(1, Relaxed);
        SAMP_FLAGS_OR.fetch_or(u64::from(words[0]), Relaxed);
    }
    if words[4] != 0 {
        SAMP_FILTER_Z_NZ.fetch_add(1, Relaxed);
        SAMP_FILTER_Z_OR.fetch_or(u64::from(words[4]), Relaxed);
        // On Xbox D3D12XBOX_SAMPLER_DESC, filter Z (words[4]) is 0=none, 1=point, 2=linear;
        // compare against linear(mag/min) (words[1], words[2] in 0..=3).
        let mag_lin = u32::from(words[1] == 1 || words[1] == 3);
        let min_lin = u32::from(words[2] == 1 || words[2] == 3);
        let z_lin = u32::from(words[4] == 2);
        if words[4] > 2 || (mag_lin == min_lin && z_lin != mag_lin) {
            SAMP_FILTER_Z_DIFF.fetch_add(1, Relaxed);
        }
    }
    if words[12] != 0 {
        SAMP_W12_NZ.fetch_add(1, Relaxed);
    }
    if words[14] != 0 {
        SAMP_W14_NZ.fetch_add(1, Relaxed);
    }
    if words[15] != 0 {
        SAMP_W15_NZ.fetch_add(1, Relaxed);
    }
    if words[21] != 0 {
        SAMP_W21_NZ.fetch_add(1, Relaxed);
    }
    if words[22] != 0 {
        SAMP_W22_NZ.fetch_add(1, Relaxed);
    }
    for i in 0..4 {
        if words[23 + i] != 0 {
            SAMP_W23_26_NZ[i].fetch_add(1, Relaxed);
        }
    }
}

// 8. texback 3D textures
static TEXBACK_RECORD_TOTAL: AtomicU64 = AtomicU64::new(0);
static TEXBACK_RECORD_3D: AtomicU64 = AtomicU64::new(0);
static TEXBACK_RECORD_3D_ALLOWED: AtomicU64 = AtomicU64::new(0);

#[inline]
pub(crate) fn note_texback_record(is_3d: bool, allowed: bool) {
    if !on() {
        return;
    }
    TEXBACK_RECORD_TOTAL.fetch_add(1, Relaxed);
    if is_3d {
        TEXBACK_RECORD_3D.fetch_add(1, Relaxed);
        if allowed {
            TEXBACK_RECORD_3D_ALLOWED.fetch_add(1, Relaxed);
        }
    }
}


fn sync_bit_name(bit: usize) -> &'static str {
    match bit {
        0 => "ALL",
        1 => "DRAW",
        2 => "INDEX",
        3 => "VS",
        4 => "PS",
        5 => "DS",
        6 => "RT",
        7 => "CS",
        8 => "RT_RAY",
        9 => "COPY",
        10 => "RESOLVE",
        11 => "EXEC_INDIRECT",
        12 => "ALL_SHADING",
        13 => "NON_PS",
        14 => "EMIT_AS",
        15 => "CLEAR_UAV",
        16 => "VID_DEC",
        17 => "VID_PROC",
        18 => "VID_ENC",
        19 => "BUILD_AS",
        20 => "COPY_AS",
        31 => "SPLIT",
        _ => "UNK",
    }
}

fn access_bit_name(bit: usize) -> &'static str {
    match bit {
        0 => "VB",
        1 => "CB",
        2 => "IB",
        3 => "RT",
        4 => "UAV",
        5 => "DS_W",
        6 => "DS_R",
        7 => "SRV",
        8 => "SO",
        9 => "INDIRECT",
        10 => "COPY_DST",
        11 => "COPY_SRC",
        12 => "RES_DST",
        13 => "RES_SRC",
        14 => "AS_R",
        15 => "AS_W",
        16 => "SHADE_RATE",
        31 => "NO_ACCESS",
        _ => "UNK",
    }
}

fn fmt_bits(table: &[AtomicU64; 32], zero: &AtomicU64, name: fn(usize) -> &'static str) -> String {
    let mut parts = Vec::new();
    let z = zero.load(Relaxed);
    if z > 0 {
        parts.push(format!("NONE={z}"));
    }
    for (b, c) in table.iter().enumerate() {
        let v = c.load(Relaxed);
        if v > 0 {
            let n = name(b);
            if n == "UNK" {
                parts.push(format!("b{b}={v}"));
            } else {
                parts.push(format!("{n}={v}"));
            }
        }
    }
    parts.join(" ")
}

fn fmt_qkinds(table: &[AtomicU64; QKINDS]) -> String {
    let mut parts = Vec::new();
    for (k, c) in table.iter().enumerate() {
        let v = c.load(Relaxed);
        if v > 0 {
            parts.push(format!("k{k}={v}"));
        }
    }
    if parts.is_empty() {
        "none".to_owned()
    } else {
        parts.join(" ")
    }
}

/// Logs a cumulative + per-frame summary of all GPU audit counters.
pub(crate) fn log(frames: f64) {
    if !on() {
        return;
    }
    let pred_frame = PRED_FRAME.swap(0, Relaxed) as f64 / frames;
    tracing::info!(
        "gpu_audit predication: total={} ({pred_frame:.2}/f) set={} clear={} op_eq0={} op_ne0={} op_other={}",
        PRED_TOTAL.load(Relaxed),
        PRED_SET.load(Relaxed),
        PRED_CLEAR.load(Relaxed),
        PRED_OP[0].load(Relaxed),
        PRED_OP[1].load(Relaxed),
        PRED_OP[2].load(Relaxed),
    );
    tracing::info!(
        "gpu_audit queries: heaps=[{}] begin=[{}] end=[{}] resolve_calls=[{}] resolve_count=[{}] oob={}",
        fmt_qkinds(&QUERY_HEAP_BY_KIND),
        fmt_qkinds(&QUERY_BEGIN_BY_KIND),
        fmt_qkinds(&QUERY_END_BY_KIND),
        fmt_qkinds(&QUERY_RESOLVE_CALLS),
        fmt_qkinds(&QUERY_RESOLVE_COUNT),
        QUERY_RESOLVE_OOB.load(Relaxed),
    );
    tracing::info!(
        "gpu_audit resource_barrier: calls={} trans={} alias={} uav={} other={} | trans(tex={} buf={} unk={} subres!=ALL[tex={} buf={} unk={}] begin_only={} end_only={}) | uav(null={} buf={} tex={})",
        RB_CALLS.load(Relaxed),
        RB_KIND[0].load(Relaxed),
        RB_KIND[1].load(Relaxed),
        RB_KIND[2].load(Relaxed),
        RB_KIND[3].load(Relaxed),
        RB_TRANS_TEX.load(Relaxed),
        RB_TRANS_BUF.load(Relaxed),
        RB_TRANS_UNK.load(Relaxed),
        RB_TRANS_SUBRES_NON_ALL_TEX.load(Relaxed),
        RB_TRANS_SUBRES_NON_ALL_BUF.load(Relaxed),
        RB_TRANS_SUBRES_NON_ALL_UNK.load(Relaxed),
        RB_TRANS_BEGIN_ONLY.load(Relaxed),
        RB_TRANS_END_ONLY.load(Relaxed),
        RB_UAV_NULL.load(Relaxed),
        RB_UAV_BUF.load(Relaxed),
        RB_UAV_TEX.load(Relaxed),
    );
    let top_layouts = {
        let map = BG_TEX_LAYOUTS.lock().unwrap_or_else(|e| e.into_inner());
        let mut entries: Vec<_> = map
            .as_ref()
            .map(|m| m.iter().map(|(&k, &v)| (k, v)).collect())
            .unwrap_or_default();
        entries.sort_by(|a, b| b.1.cmp(&a.1));
        entries.truncate(12);
        entries
            .into_iter()
            .map(|((b, a), n)| format!("{b:#x}->{a:#x}:{n}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    tracing::info!(
        "gpu_audit barrier_groups: calls={} unread={} groups(glob={} tex={} buf={} oth={}) barriers(glob={} tex={} buf={}) tex(discard={} flags_oth={} partial_subres={}) layouts=[{}]",
        BG_CALLS.load(Relaxed),
        BG_UNREAD.load(Relaxed),
        BG_GROUP_TYPE[0].load(Relaxed),
        BG_GROUP_TYPE[1].load(Relaxed),
        BG_GROUP_TYPE[2].load(Relaxed),
        BG_GROUP_TYPE[3].load(Relaxed),
        BG_BARRIER_TYPE[0].load(Relaxed),
        BG_BARRIER_TYPE[1].load(Relaxed),
        BG_BARRIER_TYPE[2].load(Relaxed),
        BG_TEX_DISCARD.load(Relaxed),
        BG_TEX_FLAGS_OTHER.load(Relaxed),
        BG_TEX_SUBRES_PARTIAL.load(Relaxed),
        top_layouts,
    );
    tracing::info!(
        "gpu_audit barrier_groups_sync: before=[{}] after=[{}]",
        fmt_bits(&BG_SYNC_BEFORE_BIT, &BG_SYNC_BEFORE_ZERO, sync_bit_name),
        fmt_bits(&BG_SYNC_AFTER_BIT, &BG_SYNC_AFTER_ZERO, sync_bit_name),
    );
    tracing::info!(
        "gpu_audit barrier_groups_access: before=[{}] after=[{}]",
        fmt_bits(
            &BG_ACCESS_BEFORE_BIT,
            &BG_ACCESS_BEFORE_ZERO,
            access_bit_name
        ),
        fmt_bits(&BG_ACCESS_AFTER_BIT, &BG_ACCESS_AFTER_ZERO, access_bit_name),
    );
    tracing::info!(
        "gpu_audit cbv_make: total={} unaligned_256={} port_cbv_path={} rejected_unaligned={}",
        CBV_MAKE_TOTAL.load(Relaxed),
        CBV_MAKE_UNALIGNED_256.load(Relaxed),
        CBV_MAKE_PORT_CBV.load(Relaxed),
        CBV_MAKE_REJECTED_UNALIGNED.load(Relaxed),
    );
    let cmp_str: String = SAMP_COMPARE
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let v = c.load(Relaxed);
            (v > 0).then(|| format!("c{i}={v}"))
        })
        .collect::<Vec<_>>()
        .join(" ");
    tracing::info!(
        "gpu_audit samplers: pc={} console={} compare=[{}] flags_nz={} (or={:#x}) filter_z_nz={} (or={:#x} diff={}) extra_nz(w12={} w14={} w15={} w21={} w22={} w23={} w24={} w25={} w26={})",
        SAMP_PC_TOTAL.load(Relaxed),
        SAMP_CONSOLE_TOTAL.load(Relaxed),
        cmp_str,
        SAMP_FLAGS_NZ.load(Relaxed),
        SAMP_FLAGS_OR.load(Relaxed),
        SAMP_FILTER_Z_NZ.load(Relaxed),
        SAMP_FILTER_Z_OR.load(Relaxed),
        SAMP_FILTER_Z_DIFF.load(Relaxed),
        SAMP_W12_NZ.load(Relaxed),
        SAMP_W14_NZ.load(Relaxed),
        SAMP_W15_NZ.load(Relaxed),
        SAMP_W21_NZ.load(Relaxed),
        SAMP_W22_NZ.load(Relaxed),
        SAMP_W23_26_NZ[0].load(Relaxed),
        SAMP_W23_26_NZ[1].load(Relaxed),
        SAMP_W23_26_NZ[2].load(Relaxed),
        SAMP_W23_26_NZ[3].load(Relaxed),
    );
    tracing::info!(
        "gpu_audit texback: record_total={} record_3d={} record_3d_allowed={}",
        TEXBACK_RECORD_TOTAL.load(Relaxed),
        TEXBACK_RECORD_3D.load(Relaxed),
        TEXBACK_RECORD_3D_ALLOWED.load(Relaxed),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_and_access_bit_names_match_d3d12_enhanced_barriers() {
        assert_eq!(sync_bit_name(9), "COPY");
        assert_eq!(sync_bit_name(10), "RESOLVE");
        assert_eq!(sync_bit_name(11), "EXEC_INDIRECT");
        assert_eq!(sync_bit_name(12), "ALL_SHADING");
        assert_eq!(sync_bit_name(13), "NON_PS");
        assert_eq!(sync_bit_name(14), "EMIT_AS");
        assert_eq!(sync_bit_name(15), "CLEAR_UAV");
        assert_eq!(access_bit_name(4), "UAV");
        assert_eq!(access_bit_name(9), "INDIRECT");
        assert_eq!(access_bit_name(31), "NO_ACCESS");
    }
}
