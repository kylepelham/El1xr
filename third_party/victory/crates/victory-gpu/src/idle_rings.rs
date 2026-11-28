//! (El1xr) `VICTORY_TRIM_IDLE_RINGS=1` (live, default off): trims idle pooled CPU/upload rings
//! every 5 seconds from `commitline::log` so burst-allocated upload slabs, staging buffers, list
//! scratch chunks, and exact-view spares do not sit committed forever after loading settles.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use victory_core::settings::Live;

/// Keep 4 x 16 MiB = 64 MiB of warm `windowup` slabs for settled traffic (~160 MB/s).
const KEEP_WINDOWUP_SLABS: usize = 4;
/// Keep 32 MiB of warm list scratch chunks.
const KEEP_SCRATCH_BYTES: u64 = 32 << 20;

static ON: Live = Live::flag("VICTORY_TRIM_IDLE_RINGS");

/// Cumulative bytes trimmed from: `[windowup, stage_pool, list_scratch, shadow_spares]`.
static TRIMMED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Called every 5 s from `commitline::log`.
pub(crate) fn tick() {
    if !on() {
        return;
    }
    let (_, wup_bytes) = crate::windowup::trim_idle(KEEP_WINDOWUP_SLABS);
    if wup_bytes > 0 {
        TRIMMED[0].fetch_add(wup_bytes, Relaxed);
    }
    let stage_before = crate::texture::stage_pool_bytes();
    if stage_before > 0 {
        let _ = crate::texture::trim_stage_pool();
        let stage_after = crate::texture::stage_pool_bytes();
        TRIMMED[1].fetch_add(stage_before.saturating_sub(stage_after), Relaxed);
    }
    let (_, scratch_bytes) = crate::host::trim_scratch_spares(KEEP_SCRATCH_BYTES);
    if scratch_bytes > 0 {
        TRIMMED[2].fetch_add(scratch_bytes, Relaxed);
    }
    let (_, spare_bytes) = crate::shadow::trim_spares();
    if spare_bytes > 0 {
        TRIMMED[3].fetch_add(spare_bytes, Relaxed);
    }
}

/// Compact summary for `commitline::log`.
pub(crate) fn summary() -> String {
    let mb = |v: u64| v >> 20;
    let w = TRIMMED[0].load(Relaxed);
    let st = TRIMMED[1].load(Relaxed);
    let sc = TRIMMED[2].load(Relaxed);
    let sp = TRIMMED[3].load(Relaxed);
    format!(
        "VICTORY_TRIM_IDLE_RINGS {} (trimmed windowup {} MB, stage_pool {} MB, scratch {} MB, spares {} MB)",
        if on() { 1 } else { 0 },
        mb(w),
        mb(st),
        mb(sc),
        mb(sp),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_idle_rings_is_live_and_off_by_default() {
        victory_core::settings::check_live("VICTORY_TRIM_IDLE_RINGS", "1", on, false, true);
    }
}
