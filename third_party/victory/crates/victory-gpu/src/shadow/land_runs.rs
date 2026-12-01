//! (cpuhot, #469) `VICTORY_LAND_RUNS=1` (live; off by default): the
//! copy-back of a range the card wrote ([`super::Shadow::copy_back`]) gets
//! title memory ready for its writes ([`crate::watch::writing`]: guards
//! opened, kept bakes and lazy pages let go, placed textures due) once per
//! run of adjacent differing 64 KiB pieces, before the run's first write,
//! instead of once per piece.
//!
//! A run is opened whole even where a piece of it ends up writing less (its
//! equal head and tail) or nothing: opening more than is written only costs
//! a refresh of what was opened, never a missed write.
//!
//! Idea from trustno1-coder/VIctory-NVIDIA PR #3626 (shiman1901) and MiniVI
//! PR #195 (Androtim), `VICTORY_LAND_BATCH`: there `land_card` opens the
//! guards of a copy's pieces once per run. Our landing has no `land_card`;
//! this is the same cut on our copy-back.
//!
//! The 10 s line `copy-back openings per frame` counts calls and time with
//! the switch off too.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use victory_core::settings::Live;

pub(crate) fn on() -> bool {
    static ON: Live = Live::flag("VICTORY_LAND_RUNS");
    ON.get_bool()
}

/// Since the last line: calls, pieces they covered, nanoseconds.
static STATS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// [`crate::watch::writing`] over `[at, at + len)` for `pieces` pieces, counted.
pub(crate) fn open(at: usize, len: usize, pieces: usize) {
    let started = std::time::Instant::now();
    crate::watch::writing(at, len);
    STATS[0].fetch_add(1, Relaxed);
    STATS[1].fetch_add(pieces as u64, Relaxed);
    STATS[2].fetch_add(started.elapsed().as_nanos() as u64, Relaxed);
}

/// The runs (offsets from and to, pieces) of adjacent ranges of `differing`
/// (offsets and lengths, in address order) that `skip` does not leave out.
pub(crate) fn runs(differing: &[(usize, usize)], skip: &[bool]) -> Vec<(usize, usize, usize)> {
    let mut out: Vec<(usize, usize, usize)> = Vec::new();
    for (i, &(at, n)) in differing.iter().enumerate() {
        if n == 0 || skip.get(i).copied().unwrap_or(false) {
            continue;
        }
        match out.last_mut() {
            Some((_, to, pieces)) if *to == at => {
                *to = at + n;
                *pieces += 1;
            }
            _ => out.push((at, at + n, 1)),
        }
    }
    out
}

thread_local! {
    /// Whether this thread's relay merges have their runs opened already.
    static OPENED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the relay merge on this thread is to open its piece itself.
pub(crate) fn opened() -> bool {
    OPENED.with(std::cell::Cell::get)
}

/// The relay's pieces of `shadow` (offsets and lengths in it), opened a run
/// at a time while the value lives, if the switch is on; their merges then
/// open nothing themselves.
pub(crate) struct Relay(bool);

impl Relay {
    pub(crate) fn open(shadow: &super::Shadow, pieces: impl Iterator<Item = (usize, usize)>) -> Self {
        if !on() || shadow.card.is_some() || shadow.rebar {
            return Relay(OPENED.with(|o| o.replace(false)));
        }
        let mut ranges: Vec<(usize, usize)> = pieces.filter(|&(at, n)| n > 0 && at + n <= shadow.len as usize).collect();
        ranges.sort_unstable();
        let start = shadow.start as usize;
        for (lo, hi, pieces) in runs(&ranges, &[]) {
            open(start + lo, hi - lo, pieces);
        }
        Relay(OPENED.with(|o| o.replace(true)))
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        OPENED.with(|o| o.set(self.0));
    }
}

pub(crate) fn log(frames: f64) {
    let [calls, pieces, ns] = STATS.each_ref().map(|n| n.swap(0, Relaxed) as f64);
    if frames <= 0.0 || calls == 0.0 {
        return;
    }
    tracing::info!(
        "copy-back openings per frame (VICTORY_LAND_RUNS={}): {:.1} openings for {:.1} pieces in {:.3} ms",
        u8::from(on()),
        calls / frames,
        pieces / frames,
        ns / frames / 1e6,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_ranges_make_one_run_and_skipped_ones_cut_it() {
        let d = [(0, 100), (100, 50), (150, 10), (200, 5), (205, 5), (210, 1)];
        assert_eq!(runs(&d, &[]), vec![(0, 160, 3), (200, 211, 3)]);
        // A deferred range in the middle cuts its run in two.
        assert_eq!(
            runs(&d, &[false, true]),
            vec![(0, 100, 1), (150, 160, 1), (200, 211, 3)]
        );
        assert_eq!(runs(&[(5, 0), (5, 3)], &[]), vec![(5, 8, 1)]);
        assert!(runs(&[], &[]).is_empty());
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_LAND_RUNS", "1", on, false, true);
    }
}
