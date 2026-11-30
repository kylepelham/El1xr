//! (watchcut, #448; CPU audit r6 #10) `VICTORY_GUARD_4K_KEEP_HEAPS=N` (Live; 0, off, by default):
//! `VICTORY_GUARD_4K_KEEP=N`'s rule (a 4 KiB page written in two check intervals in a row is left
//! open and noted written at each check, for up to `N` checks, then probed) for blocks of
//! shader-visible descriptor heaps only.
//!
//! The heap-sync worker's guard takes (37.7 a frame in the measured profile) made every written
//! 4 KiB heap page read-only again, about 436 a frame at about 7.5 us of `VirtualProtect` each, and
//! the title's next write to each faulted again. `VICTORY_GUARD_4K_KEEP` keeps such pages open
//! process-wide and was dropped at prep +1.45 ms (kept pages elsewhere are copied at every
//! refresh). No write is missed, as with that switch (see `guard4k::keep_for`).
//!
//! Only where `VICTORY_GUARD_4K_KEEP` could run: not with `VICTORY_GUARD_4K_RUNS`,
//! `VICTORY_FAULT_UNLOCKED` or `VICTORY_FAULT_PREDICT` (they leave kept pages out of their
//! reckoning), nor with `VICTORY_GUARD_4K_KEEP` itself on. The heaps' ranges are copied here
//! lock-free when heaps come and go; a torn read only keeps or closes one page more or less, both
//! of which note every write. Not in the cache key: no shader or pipeline output.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use victory_core::settings::Live;

static KEEP: Live = Live::new("VICTORY_GUARD_4K_KEEP_HEAPS", |v| {
    v.and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(0).min(255)
});

#[cfg(test)]
thread_local! {
    pub(super) static FORCED: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

pub(super) fn keep() -> u64 {
    #[cfg(test)]
    if let Some(forced) = FORCED.get() {
        return forced;
    }
    KEEP.get()
}

const MOST: usize = 32;
/// Shader-visible heaps' title memory: start, end (0, 0: none).
static RANGES: [[AtomicU64; 2]; MOST] = [const { [const { AtomicU64::new(0) }; 2] }; MOST];

/// The shader-visible heaps are now `heaps` (start, end); past [`MOST`] they are left out (closed
/// as before).
pub(crate) fn set(heaps: impl Iterator<Item = (u64, u64)>) {
    let mut heaps = heaps.take(MOST);
    for slot in &RANGES {
        let (start, end) = heaps.next().unwrap_or((0, 0));
        slot[0].store(start, Relaxed);
        slot[1].store(end, Relaxed);
    }
}

fn in_heap(at: u64) -> bool {
    RANGES.iter().any(|s| {
        let end = s[1].load(Relaxed);
        end != 0 && s[0].load(Relaxed) <= at && at < end
    })
}

/// How many checks `block`'s open pages may be kept for (0: closed as before).
pub(super) fn most(block: usize) -> u64 {
    let n = keep();
    if n == 0
        || super::guard4k::keep_for() != 0
        || super::guard4k::runs_on()
        || super::fault_unlocked::on()
        || super::fault_predict::on()
    {
        return 0;
    }
    if in_heap((block * super::BLOCK) as u64) { n } else { 0 }
}
