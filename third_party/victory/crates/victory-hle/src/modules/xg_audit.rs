//! (gpuaudit, #399) Read-only audit counters for `xg_xs.dll`
//! (`VICTORY_GPU_AUDIT=1`): `XGSuggestSwizzleMode` flags/samples/layout
//! breakdown and per-slot counts for stubbed `XGTextureAddressComputer` methods.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::xg::ResourceDesc;

#[inline]
pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_GPU_AUDIT").is_some_and(|v| v == "1"))
}

const ALLOW_RENDER_TARGET: u32 = 1;
const ALLOW_DEPTH_STENCIL: u32 = 2;
const ALLOW_UNORDERED_ACCESS: u32 = 4;

static SUGGEST_TOTAL: AtomicU64 = AtomicU64::new(0);
static SUGGEST_UAV: AtomicU64 = AtomicU64::new(0);
static SUGGEST_RT: AtomicU64 = AtomicU64::new(0);
static SUGGEST_DS: AtomicU64 = AtomicU64::new(0);
static SUGGEST_MSAA: AtomicU64 = AtomicU64::new(0);
static SUGGEST_LAYOUT_0: AtomicU64 = AtomicU64::new(0);
static SUGGEST_LAYOUT_1: AtomicU64 = AtomicU64::new(0);
static SUGGEST_LAYOUT_2: AtomicU64 = AtomicU64::new(0);
static SUGGEST_LAYOUT_3: AtomicU64 = AtomicU64::new(0);
static SUGGEST_LAYOUT_SWIZ: AtomicU64 = AtomicU64::new(0);
static SUGGEST_LAYOUT_OTHER: AtomicU64 = AtomicU64::new(0);
static SUGGEST_DIM_1D: AtomicU64 = AtomicU64::new(0);
static SUGGEST_DIM_2D: AtomicU64 = AtomicU64::new(0);
static SUGGEST_DIM_3D: AtomicU64 = AtomicU64::new(0);

/// Stubbed vtable slots: [0x18, 0x20, 0x28, 0x38, 0x58, 0x60].
static STUB_SLOTS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

struct LogState {
    seen_special: BTreeSet<(u32, u32, u32, u32, u32)>,
    last_log: Instant,
}

static LOG_STATE: OnceLock<Mutex<LogState>> = OnceLock::new();

fn log_state() -> &'static Mutex<LogState> {
    LOG_STATE.get_or_init(|| {
        Mutex::new(LogState {
            seen_special: BTreeSet::new(),
            last_log: Instant::now(),
        })
    })
}

pub(super) fn note_suggest(desc: &ResourceDesc, flags_arg: u32) {
    if !on() {
        return;
    }
    SUGGEST_TOTAL.fetch_add(1, Relaxed);
    if desc.flags & ALLOW_UNORDERED_ACCESS != 0 {
        SUGGEST_UAV.fetch_add(1, Relaxed);
    }
    if desc.flags & ALLOW_RENDER_TARGET != 0 {
        SUGGEST_RT.fetch_add(1, Relaxed);
    }
    if desc.flags & ALLOW_DEPTH_STENCIL != 0 {
        SUGGEST_DS.fetch_add(1, Relaxed);
    }
    if desc.samples > 1 {
        SUGGEST_MSAA.fetch_add(1, Relaxed);
    }
    match desc.layout {
        0 => SUGGEST_LAYOUT_0.fetch_add(1, Relaxed),
        1 => SUGGEST_LAYOUT_1.fetch_add(1, Relaxed),
        2 => SUGGEST_LAYOUT_2.fetch_add(1, Relaxed),
        3 => SUGGEST_LAYOUT_3.fetch_add(1, Relaxed),
        l if l & !0xff == 0x100 => SUGGEST_LAYOUT_SWIZ.fetch_add(1, Relaxed),
        _ => SUGGEST_LAYOUT_OTHER.fetch_add(1, Relaxed),
    };
    match desc.dimension {
        2 => SUGGEST_DIM_1D.fetch_add(1, Relaxed),
        3 => SUGGEST_DIM_2D.fetch_add(1, Relaxed),
        4 => SUGGEST_DIM_3D.fetch_add(1, Relaxed),
        _ => 0,
    };

    let interesting = (desc.flags & ALLOW_UNORDERED_ACCESS != 0)
        || desc.samples > 1
        || desc.layout == 2
        || desc.layout == 3
        || flags_arg != 0;
    if interesting {
        let key = (
            desc.dimension,
            desc.flags,
            desc.samples,
            desc.layout,
            desc.format,
        );
        let mut s = log_state().lock().unwrap_or_else(|e| e.into_inner());
        if s.seen_special.len() < 32 && s.seen_special.insert(key) {
            tracing::info!(
                dim = desc.dimension,
                width = desc.width,
                height = desc.height,
                depth_or_array = desc.depth_or_array,
                mips = desc.mips,
                format = desc.format,
                samples = desc.samples,
                layout = desc.layout,
                flags = format_args!("{:#x}", desc.flags),
                flags_arg = format_args!("{flags_arg:#x}"),
                "gpu_audit xg: interesting XGSuggestSwizzleMode"
            );
        }
    }
    maybe_log();
}

pub(super) fn note_stub(slot_offset: usize, desc: &ResourceDesc) {
    let idx = match slot_offset {
        0x18 => 0,
        0x20 => 1,
        0x28 => 2,
        0x38 => 3,
        0x58 => 4,
        0x60 => 5,
        _ => return,
    };
    let n = STUB_SLOTS[idx].fetch_add(1, Relaxed) + 1;
    if n == 1 {
        tracing::warn!(
            slot = format_args!("{slot_offset:#x}"),
            ?desc,
            "gpu_audit xg: stubbed XGTextureAddressComputer vtable slot called"
        );
    }
    if on() {
        maybe_log();
    }
}

pub(super) fn maybe_log() {
    let mut s = log_state().lock().unwrap_or_else(|e| e.into_inner());
    if s.last_log.elapsed() < Duration::from_secs(5) {
        return;
    }
    s.last_log = Instant::now();
    drop(s);
    tracing::info!(
        "gpu_audit xg: suggest(total={} uav={} rt={} ds={} msaa={} layout[0={} 1={} 2={} 3={} swiz={} oth={}] dim[1d={} 2d={} 3d={}]) stubs(0x18={} 0x20={} 0x28={} 0x38={} 0x58={} 0x60={})",
        SUGGEST_TOTAL.load(Relaxed),
        SUGGEST_UAV.load(Relaxed),
        SUGGEST_RT.load(Relaxed),
        SUGGEST_DS.load(Relaxed),
        SUGGEST_MSAA.load(Relaxed),
        SUGGEST_LAYOUT_0.load(Relaxed),
        SUGGEST_LAYOUT_1.load(Relaxed),
        SUGGEST_LAYOUT_2.load(Relaxed),
        SUGGEST_LAYOUT_3.load(Relaxed),
        SUGGEST_LAYOUT_SWIZ.load(Relaxed),
        SUGGEST_LAYOUT_OTHER.load(Relaxed),
        SUGGEST_DIM_1D.load(Relaxed),
        SUGGEST_DIM_2D.load(Relaxed),
        SUGGEST_DIM_3D.load(Relaxed),
        STUB_SLOTS[0].load(Relaxed),
        STUB_SLOTS[1].load(Relaxed),
        STUB_SLOTS[2].load(Relaxed),
        STUB_SLOTS[3].load(Relaxed),
        STUB_SLOTS[4].load(Relaxed),
        STUB_SLOTS[5].load(Relaxed),
    );
}
