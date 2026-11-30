//! (faultcut, #435) `VICTORY_DS_MARK=1` (Live, off by default): a DirectStorage write into
//! physical pages that guarded title memory shows is noted written without opening the guards.
//!
//! DirectStorage writes the pages through a view of the runtime's own and then tells every title
//! address that shows them (`title_memory_written`). That took the guards' lock alone and opened
//! every guarded 64 KiB block under the write (`open`: a `VirtualProtect` to read-write per run),
//! only for the next check to make them read-only again (a second `VirtualProtect`): while the
//! world streams in, the lock alone stood in the way of every title write fault and every check.
//! The title's view need not be writable for that: the bytes are there already.
//!
//! With the switch each guarded block under the write is noted not clean under its claim, beside
//! the other readers of the guards ([`mark`]): the next check finds it protected and not clean,
//! tells the whole block written (with `VICTORY_GUARD_4K`, not clean for another reason than its
//! 4 KiB pages: written whole) and notes it clean again, with no change of protection. Blocks
//! with other views of their pages (aliased) are opened as before, by the caller.
//!
//! No write is missed: the bytes are in place before the notice, and the block is not clean from
//! the notice on, under the same claim the check takes to note it clean; a check that took the
//! block clean before the notice leaves it so, and the next one tells it. Idea from
//! trustno1-coder/VIctory-NVIDIA #2655 (0x4e454f, `stream_written`: `BESIDE` set and `PUBLISHED`
//! cleared instead of `open()` under the global mutex), rebuilt on our claims. Not in any cache key.

use super::{ClaimOne, clean_set, guards_shard, published_set};

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_DS_MARK");

#[cfg(test)]
thread_local! {
    pub(super) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED.with(std::cell::Cell::get) {
        return forced;
    }
    ON.get_bool()
}

/// Since the last line: notices, blocks noted not clean, notices left to the caller (aliased).
static COUNTS: [std::sync::atomic::AtomicU64; 3] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// Title memory `[at, end)` holds bytes written beside the guards: its guarded blocks noted not
/// clean, still read-only. `Some(guarded)`: done, `guarded` blocks; `None`: some block under it
/// has other views of its pages: nothing done, the caller opens the range as before.
pub(super) fn mark(at: usize, end: usize) -> Option<u64> {
    use std::sync::atomic::Ordering::Relaxed;
    let (first, last) = (at / super::BLOCK, end.div_ceil(super::BLOCK));
    let g = guards_shard::read_range(first, last);
    COUNTS[0].fetch_add(1, Relaxed);
    if g.aliased.intersects(first, last) {
        COUNTS[2].fetch_add(1, Relaxed);
        return None;
    }
    let mut marked = 0u64;
    let mut block = first;
    while let Some(b) = g.protected.first_in(block, last) {
        block = b + 1;
        let _claim = ClaimOne::wait(b);
        if g.aliased.contains(b) {
            // Aliased since the look above (its other views guarded with it): not clean as the
            // rest, and the caller opens the range, which takes its other views too.
            COUNTS[2].fetch_add(1, Relaxed);
            return None;
        }
        if !g.protected.contains(b) {
            // Opened meanwhile: not clean until a check guards it again, which tells it.
            continue;
        }
        g.clean.remove(b);
        clean_set(b, false);
        published_set(b, 0);
        marked += 1;
    }
    COUNTS[1].fetch_add(marked, Relaxed);
    Some(marked)
}

/// With the guards' lines.
pub(super) fn line(frames: f64) {
    use std::sync::atomic::Ordering::Relaxed;
    let [notices, marked, left] = COUNTS
        .each_ref()
        .map(|c| c.swap(0, Relaxed) as f64 / frames);
    if !on() && notices == 0.0 {
        return;
    }
    tracing::info!(
        "writes beside the guards per frame (VICTORY_DS_MARK={}): {notices:.1} notices, {marked:.1} guarded blocks \
         noted written still read-only, {left:.1} notices opened as before (other views)",
        u8::from(on())
    );
}

#[cfg(test)]
pub(super) fn counts_for_test() -> [u64; 3] {
    COUNTS
        .each_ref()
        .map(|c| c.load(std::sync::atomic::Ordering::Relaxed))
}
