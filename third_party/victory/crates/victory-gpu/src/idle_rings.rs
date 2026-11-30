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

/// (lowmem #463) `VICTORY_TRIM_IDLE_ONLY=1` (Live, off by default): the texture staging pool is
/// let go only when no staging buffer was taken or made since the last trim (5 s). Off, it was
/// let go whole every 5 s, used or not, and made again: of 6,405 staging buffers in a 13.2 GB
/// run (gpud_4, 2026-11-30) 5,407 were made new and 998 came from the pool. The same free and
/// make again as trustno1-coder/VIctory-NVIDIA PR #3994 (Lyrnc) and #3951 (Colej1921) measured
/// (71 ms a second of trims, card copies 3.4 -> 6.6 ms); there the spares frames use are kept,
/// here a pool in use is kept. Line: the commit line's `stage_pool kept in use N`.
static ONLY_IDLE: Live = Live::flag("VICTORY_TRIM_IDLE_ONLY");
/// Staging buffers taken and made at the last tick, and trims of the pool skipped as in use.
static STAGED_AT: AtomicU64 = AtomicU64::new(u64::MAX);
static KEPT_IN_USE: AtomicU64 = AtomicU64::new(0);

/// Whether the pool is idle: `staged` (taken + made so far) unchanged since the last look,
/// which `last` holds and is set to `staged`.
fn idle_since(staged: u64, last: &AtomicU64) -> bool {
    last.swap(staged, Relaxed) == staged
}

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
    let staged = crate::texture::STAGE_POOLED[0].load(Relaxed) + crate::texture::STAGE_POOLED[1].load(Relaxed);
    let in_use = !idle_since(staged, &STAGED_AT) && ONLY_IDLE.get_bool();
    if in_use && stage_before > 0 {
        KEPT_IN_USE.fetch_add(1, Relaxed);
    }
    if stage_before > 0 && !in_use {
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
        "VICTORY_TRIM_IDLE_RINGS {} (trimmed windowup {} MB, stage_pool {} MB (kept in use {}), scratch {} MB, spares {} MB)",
        if on() { 1 } else { 0 },
        mb(w),
        mb(st),
        KEPT_IN_USE.load(Relaxed),
        mb(sc),
        mb(sp),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stage_pool_is_idle_only_when_nothing_was_staged_since_the_last_look() {
        let last = AtomicU64::new(u64::MAX);
        assert!(!idle_since(10, &last), "first look");
        assert!(idle_since(10, &last));
        assert!(!idle_since(11, &last), "one staged");
        assert!(idle_since(11, &last));
        victory_core::settings::check_live("VICTORY_TRIM_IDLE_ONLY", "1", || ONLY_IDLE.get_bool(), false, true);
    }

    #[test]
    fn trim_idle_rings_is_live_and_off_by_default() {
        victory_core::settings::check_live("VICTORY_TRIM_IDLE_RINGS", "1", on, false, true);
    }
}
