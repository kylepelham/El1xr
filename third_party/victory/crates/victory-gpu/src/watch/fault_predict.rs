//! (racefix, #57) `VICTORY_FAULT_PREDICT=1` (Live; off by default; with `VICTORY_GUARD_4K=1`):
//! a write fault on a 4 KiB-guarded block also opens the block's pages the title wrote in each of
//! the last two check intervals, so a block the title rewrites the same way every frame (constants,
//! per-frame data) costs one fault a frame instead of one per page.
//!
//! Why: in Part AB/AC the title's threads took about 2,200 write faults a frame, each an exception
//! dispatched to our handler, the shared guard lock (7-8 ms a frame waiting in all), the block's
//! claim (32-39 thousand spins a frame) and a `VirtualProtect` (`bench_fault_predict` sizes the
//! parts). The same pages fault again every frame: the check closes them, the title writes them.
//!
//! Unlike `VICTORY_GUARD_4K_KEEP` (pages left open across checks and copied at every one; dropped
//! in batch 5: prep +1.45 ms), nothing stays open past a check: the pages opened ahead are noted
//! open first, closed and noted written by the next check like any other, so what is copied grows
//! only by predicted pages the title did not write this time. Those come from a stable pattern
//! (written in both of the last two intervals), and every [`PROBE`]th interval of a block that
//! predicted is not predicted: its pages then fault one by one and the pattern is learned again.
//!
//! A write is not missed: a page is noted open (its bit set) before it is made writable, under the
//! block's claim, which the check takes too, as for the page that faulted. Only pages whose bits
//! are set are made writable, run by run (no gap joined). A run that cannot be made writable stays
//! noted open and read-only: its write faults and is handled as before. Not in the cache key: no
//! shader or pipeline output.

use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed};
use std::sync::atomic::{AtomicPtr, AtomicU64};

use super::{BLOCK, KERNEL_PAGE, Part, part_of};

/// Intervals predicted in a row before one is observed page by page.
pub(super) const PROBE: u64 = 8;

const PAGES: u32 = (BLOCK / KERNEL_PAGE) as u32;
const MASK: u64 = (1 << PAGES) - 1;
/// Bits 0-15: pages closed by the last observed interval; 16-31: the one before.
const PREV: u32 = 16;
/// Bit 32: a fault this interval opened pages ahead (the next close is a superset).
const AHEAD: u64 = 1 << 32;
/// Bits 40-47: predicted intervals in a row.
const RUN: u32 = 40;

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_FAULT_PREDICT");

/// Per block: the history above.
static HISTORY: [AtomicPtr<Part>; 1 << 16] =
    [const { AtomicPtr::new(std::ptr::null_mut()) }; 1 << 16];

/// Since the last line: faults that opened pages ahead, pages opened ahead.
static STATS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

#[cfg(test)]
thread_local! {
    /// (Tests) 4 KiB faults handled on this thread.
    pub(super) static FAULTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    pub(super) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = FORCED.with(std::cell::Cell::get) {
        return on;
    }
    ON.get_bool()
}

/// The pages to open ahead with a fault on `block` (not the faulting one): those of the stable
/// pattern, unless this interval is a probe. In the fault handler: no lock, nothing made.
pub(super) fn ahead(block: usize, faulted: u64) -> u64 {
    #[cfg(test)]
    FAULTS.with(|f| f.set(f.get() + 1));
    if !on() {
        return 0;
    }
    let Some(part) = part_of(&HISTORY, block, false) else {
        return 0;
    };
    let cell = &part.0[block % super::PART];
    let h = cell.load(Acquire);
    if (h >> RUN) & 0xFF >= PROBE {
        return 0;
    }
    let stable = h & MASK & (h >> PREV) & MASK & !faulted;
    if stable != 0 {
        cell.fetch_or(AHEAD, AcqRel);
        STATS[0].fetch_add(1, Relaxed);
        STATS[1].fetch_add(u64::from(stable.count_ones()), Relaxed);
    }
    stable
}

/// The check of `block` closed `pages` (its claim held; may make room).
pub(super) fn closed(block: usize, pages: u64) {
    if !on() {
        return;
    }
    let Some(part) = part_of(&HISTORY, block, true) else {
        return;
    };
    let cell = &part.0[block % super::PART];
    let h = cell.load(Acquire);
    cell.store(next(h, pages & MASK), Relaxed);
}

/// The history after a check that closed `pages`.
pub(super) fn next(h: u64, pages: u64) -> u64 {
    let run = (h >> RUN) & 0xFF;
    if h & AHEAD != 0 {
        // A superset: the pattern is kept, one more predicted interval.
        return (h & (MASK | MASK << PREV)) | (run + 1).min(0xFF) << RUN;
    }
    // Observed page by page (a probe, or nothing predicted): learned again.
    pages | (h & MASK) << PREV
}

/// The runs of set bits of `pages`, as (first page, end page), without allocating.
pub(super) fn runs(pages: u64) -> impl Iterator<Item = (usize, usize)> {
    let mut left = pages & MASK;
    std::iter::from_fn(move || {
        if left == 0 {
            return None;
        }
        let first = left.trailing_zeros() as usize;
        let end = first + (left >> first).trailing_ones() as usize;
        left &= !(((1u64 << (end - first)) - 1) << first);
        Some((first, end))
    })
}

/// The line, with the guard's lines, when the switch is on.
pub(super) fn line(frames: f64) {
    let [faults, pages] = [0, 1].map(|i| STATS[i].swap(0, Relaxed));
    if !on() || frames <= 0.0 {
        return;
    }
    tracing::info!(
        "fault predict per frame (VICTORY_FAULT_PREDICT=1): {:.1} faults opened pages ahead, {:.1} pages opened ahead (each a fault saved if written)",
        faults as f64 / frames,
        pages as f64 / frames,
    );
}

#[cfg(test)]
#[path = "fault_predict_tests.rs"]
mod tests;
