//! (watchcut, #448; speed audit r5 #4) `VICTORY_RELAY_BACK_PAGES=1` (live; off by default): the relay's
//! copy-back ([`super::Shadow::card_merge_relay`]) writes into title memory only the 4 KiB pages
//! whose bytes the merge changed, not the whole stretch from the first to the last byte the card
//! wrote.
//!
//! The stretch's other pages hold the title's bytes as just read: writing them back changes
//! nothing but marks them written (the next asking finds them and the refreshes read and compare
//! them again) and may put back a byte the title wrote since the read. The merge is the same
//! (`merge_piece` over the same bytes, cut at the pages), so title memory ends the same.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use victory_core::settings::Live;

/// Whether the copy-back writes only the pages it changed.
pub(crate) fn on() -> bool {
    static ON: Live = Live::flag("VICTORY_RELAY_BACK_PAGES");
    ON.get_bool()
}

const PAGE: usize = 4096;

/// Since the last line: stretches, their bytes, bytes written, runs written.
static TOLD: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// The 4 KiB pages of title memory a stretch at `at` of `n` bytes lies on, and which of them the
/// merge changed.
pub(super) struct Pages {
    at: usize,
    n: usize,
    changed: Vec<bool>,
}

impl Pages {
    pub(super) fn new(at: usize, n: usize) -> Self {
        let pages = (at + n).div_ceil(PAGE) - at / PAGE;
        Self {
            at,
            n,
            changed: vec![false; pages],
        }
    }

    /// `merge` over `[a, b)` of the stretch (offsets), cut at the pages; returns whether any byte
    /// of `title` changed, as one call over `[a, b)` would.
    pub(super) fn merge(
        &mut self,
        a: usize,
        b: usize,
        gpu: &[u8],
        held: &mut [u8],
        title: &mut [u8],
        merge: impl Fn(&[u8], &mut [u8], &mut [u8]) -> bool,
    ) -> bool {
        let first = self.at / PAGE;
        let mut changed = false;
        let mut from = a;
        while from < b {
            let page = (self.at + from) / PAGE;
            let to = ((page + 1) * PAGE - self.at).min(b);
            if merge(&gpu[from..to], &mut held[from..to], &mut title[from..to]) {
                self.changed[page - first] = true;
                changed = true;
            }
            from = to;
        }
        changed
    }

    /// The runs of changed pages, as offsets into the stretch, clipped to it.
    pub(super) fn runs(&self) -> Vec<(usize, usize)> {
        let base = self.at / PAGE * PAGE;
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for (i, _) in self.changed.iter().enumerate().filter(|c| *c.1) {
            let lo = (base + i * PAGE).max(self.at) - self.at;
            let hi = (base + (i + 1) * PAGE).min(self.at + self.n) - self.at;
            match runs.last_mut() {
                Some(last) if last.1 == lo => last.1 = hi,
                _ => runs.push((lo, hi)),
            }
        }
        runs
    }
}

/// A stretch of `n` bytes went back as `runs`.
pub(super) fn count(n: usize, runs: &[(usize, usize)]) {
    TOLD[0].fetch_add(1, Relaxed);
    TOLD[1].fetch_add(n as u64, Relaxed);
    TOLD[2].fetch_add(runs.iter().map(|r| (r.1 - r.0) as u64).sum(), Relaxed);
    TOLD[3].fetch_add(runs.len() as u64, Relaxed);
}

/// With the write watch's lines.
pub(crate) fn line(frames: f64) {
    if frames <= 0.0 {
        return;
    }
    let [stretches, bytes, written, runs] =
        TOLD.each_ref().map(|n| n.swap(0, Relaxed) as f64 / frames);
    if stretches == 0.0 {
        return;
    }
    tracing::info!(
        "card relay copy-back per frame (VICTORY_RELAY_BACK_PAGES=1): {stretches:.0} stretches of {:.2} MB, {:.2} MB of them \
         written back in {runs:.0} runs of changed 4 KiB pages",
        bytes / 1e6,
        written / 1e6
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn merge(now: &[u8], held: &mut [u8], title: &mut [u8]) -> bool {
        super::super::merge_piece(now, held, title)
    }

    /// Cut at the pages, the merge leaves `held` and `title` as one call does, says the same, and
    /// the runs hold every byte that changed and only pages with one.
    #[test]
    fn the_merge_cut_at_pages_is_the_merge() {
        let mut seed = 0x9e37_79b9_u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for case in 0..200 {
            let at = 0x1000_0000 + (next() as usize % (3 * PAGE));
            let n = 1 + next() as usize % (5 * PAGE);
            let title0: Vec<u8> = (0..n).map(|_| next() as u8).collect();
            let held0: Vec<u8> = (0..n).map(|_| next() as u8).collect();
            // The card wrote a few short runs; elsewhere it holds what we sent.
            let mut gpu = held0.clone();
            for _ in 0..(case % 4) {
                let from = next() as usize % n;
                for i in from..(from + 1 + next() as usize % 300).min(n) {
                    gpu[i] = next() as u8;
                }
            }
            let (mut held_a, mut title_a) = (held0.clone(), title0.clone());
            let whole = merge(&gpu, &mut held_a, &mut title_a);
            let (mut held_b, mut title_b) = (held0.clone(), title0.clone());
            let mut pages = Pages::new(at, n);
            let cut = n / 3;
            let mut paged = pages.merge(0, cut, &gpu, &mut held_b, &mut title_b, merge);
            paged |= pages.merge(cut, n, &gpu, &mut held_b, &mut title_b, merge);
            assert_eq!(held_a, held_b, "case {case}");
            assert_eq!(title_a, title_b, "case {case}");
            assert_eq!(whole, paged, "case {case}");
            let runs = pages.runs();
            assert_eq!(runs.is_empty(), !whole);
            for i in 0..n {
                let inside = runs.iter().any(|r| r.0 <= i && i < r.1);
                assert!(
                    inside || title_b[i] == title0[i],
                    "case {case}: byte {i} changed outside the runs"
                );
            }
            for &(lo, hi) in &runs {
                assert!(lo < hi && hi <= n);
                let first = (at + lo) / PAGE;
                let last = (at + hi - 1) / PAGE;
                for page in first..=last {
                    let (a, b) = (
                        (page * PAGE).max(at) - at,
                        ((page + 1) * PAGE).min(at + n) - at,
                    );
                    assert!(
                        (a..b).any(|i| title_b[i] != title0[i]),
                        "case {case}: page written unchanged"
                    );
                }
            }
        }
    }
}
