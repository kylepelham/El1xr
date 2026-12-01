//! (watchcut, #448; CPU audit r5 #18) `VICTORY_RELAY_SENT_INDEX=1` (Live; off by default): a
//! copy's `sent` list (offsets that went up to the card, kept until a fetch sent after them has
//! been merged) is kept sorted by offset when a submission drains it, with the longest entry's
//! length beside it, so each landed piece finds the entries over it by binary search instead of
//! filtering the whole list under its lock.
//!
//! The same entries are found: an entry `(a, b)` lies over `[at, at + n)` when `a < at + n` and
//! `b > at`; as `b - a < reach`, such an entry has `a + reach > at`, so it lies between the two
//! search points, and those between are filtered as before. The skip list's order changes, and its
//! users sort it (`outside`, `joined`). A list not sorted (the switch turned on since its drain)
//! has `reach` 0 and is filtered whole, as before. Not in the cache key: no shader or pipeline
//! output.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use victory_core::settings::Live;

pub(crate) fn on() -> bool {
    static ON: Live = Live::flag("VICTORY_RELAY_SENT_INDEX");
    ON.get_bool()
}

/// Since the last line: landings that looked at `sent`, entries it held, entries looked at.
static TOLD: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// `sent` was changed under its lock: sorted and `reach` set with the switch, else `reach` 0.
pub(super) fn drained(sent: &mut [(usize, usize, u64)], reach: &AtomicUsize) {
    if !on() {
        reach.store(0, Relaxed);
        return;
    }
    sent.sort_unstable_by_key(|s| s.0);
    let longest = sent.iter().map(|s| s.1 - s.0).max().unwrap_or(0);
    reach.store(longest + 1, Relaxed);
}

/// The entries of `sent` (its lock held) over `[at, at + n)` sent after `fetched_after`, as
/// `(offset, end)`.
pub(super) fn over(
    sent: &[(usize, usize, u64)],
    reach: usize,
    at: usize,
    n: usize,
    fetched_after: u64,
) -> impl Iterator<Item = (usize, usize)> + '_ {
    let (lo, hi) = if reach == 0 {
        (0, sent.len())
    } else {
        let hi = sent.partition_point(|s| s.0 < at + n);
        (sent[..hi].partition_point(|s| s.0 + reach <= at), hi)
    };
    TOLD[0].fetch_add(1, Relaxed);
    TOLD[1].fetch_add(sent.len() as u64, Relaxed);
    TOLD[2].fetch_add((hi - lo) as u64, Relaxed);
    sent[lo..hi]
        .iter()
        .filter(move |s| s.2 > fetched_after && s.0 < at + n && s.1 > at)
        .map(|s| (s.0, s.1))
}

/// With the write watch's lines.
pub(crate) fn line(frames: f64) {
    if frames <= 0.0 {
        return;
    }
    let [landings, held, looked] = TOLD.each_ref().map(|n| n.swap(0, Relaxed) as f64 / frames);
    if landings == 0.0 {
        return;
    }
    tracing::info!(
        "card relay sent lists per frame (VICTORY_RELAY_SENT_INDEX={}): {landings:.0} landed stretches looked at them, \
         {held:.0} entries held, {looked:.0} looked at",
        u8::from(on())
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Over random lists and stretches, the index finds the same set of entries as the filter.
    #[test]
    fn the_index_finds_what_the_filter_finds() {
        let mut seed = 0x1234_5678_u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize
        };
        for case in 0..300 {
            let mut sent: Vec<(usize, usize, u64)> = (0..next() % 60)
                .map(|_| {
                    let a = next() % 100_000;
                    let len = if next() % 10 == 0 { next() % 50_000 } else { 1 + next() % 2000 };
                    (a, a + len.max(1), (next() % 10) as u64)
                })
                .collect();
            let plain = sent.clone();
            let reach = AtomicUsize::new(0);
            sent.sort_unstable_by_key(|s| s.0);
            reach.store(sent.iter().map(|s| s.1 - s.0).max().unwrap_or(0) + 1, Relaxed);
            for _ in 0..20 {
                let (at, n, after) = (next() % 110_000, 1 + next() % 5000, (next() % 10) as u64);
                let mut want: Vec<_> = plain
                    .iter()
                    .filter(|s| s.2 > after && s.0 < at + n && s.1 > at)
                    .map(|s| (s.0, s.1))
                    .collect();
                let mut got: Vec<_> = over(&sent, reach.load(Relaxed), at, n, after).collect();
                let mut whole: Vec<_> = over(&plain, 0, at, n, after).collect();
                want.sort_unstable();
                got.sort_unstable();
                whole.sort_unstable();
                assert_eq!(got, want, "case {case}");
                assert_eq!(whole, want, "case {case}");
            }
        }
    }
}
