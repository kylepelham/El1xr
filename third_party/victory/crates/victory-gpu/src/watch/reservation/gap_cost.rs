//! (watchcut, #448) `VICTORY_ASK_GAP_COST=1` (live; off by default): two pieces of one
//! reservation are asked about in one kernel call only when walking the pages between them
//! costs less than a call of its own. The reservation asking joined any gap up to the smaller
//! of the two sizes (with 8 MiB at least), so two 64 MiB pieces 60 MiB apart were one call
//! walking 15,000 untouched 4 KiB pages.
//!
//! `GetWriteWatch` with reset on this machine (`ww` microbenchmark, ready.md): about 7 us a
//! call whatever the range, plus about 4 ns per 4 KiB page walked; the call is worth
//! [`GAP_PAGES`] pages of gap. perfaudit (#422) prison: 249 calls over 357k pages a frame,
//! 2.7 ms, for 1,085 pieces.

use super::super::{AHEAD_MAX, KERNEL_PAGE, PAGE};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use victory_core::settings::Live;

/// Nanoseconds of one kernel asking, and per 4 KiB page it walks.
const CALL_NS: usize = 7_000;
const PAGE_NS: usize = 4;
/// 64 KiB pages of gap worth one call.
pub(crate) const GAP_PAGES: usize = CALL_NS / PAGE_NS / (PAGE / KERNEL_PAGE);

pub(crate) fn on() -> bool {
    static ON: Live = Live::flag("VICTORY_ASK_GAP_COST");
    ON.get_bool()
}

/// Whether `next` joins the group `[first, last)` (64 KiB pages) under the cost model.
pub(crate) fn join(first: usize, last: usize, next: (usize, usize)) -> bool {
    last.max(next.1).saturating_sub(first) <= AHEAD_MAX && next.0.saturating_sub(last) <= GAP_PAGES
}

/// Since the last line: 4 KiB pages of the pieces asked about (the rest walked is gap).
static PIECE_PAGES: AtomicU64 = AtomicU64::new(0);

/// Counts the pieces of an asking (64 KiB pages, sorted, may overlap).
pub(crate) fn count_pieces(pieces: &[(usize, usize)]) {
    PIECE_PAGES.fetch_add((piece_pages(pieces) * (PAGE / KERNEL_PAGE)) as u64, Relaxed);
}

/// The 64 KiB pages of `pieces` (sorted), counted once where they overlap.
fn piece_pages(pieces: &[(usize, usize)]) -> usize {
    let mut pages = 0usize;
    let mut reach = 0usize;
    for &(a, b) in pieces {
        let a = a.max(reach);
        if b > a {
            pages += b - a;
            reach = b;
        }
    }
    pages
}

/// With the asking's line: how many of the pages walked were the pieces'.
pub(crate) fn line(frames: f64) {
    let pieces = PIECE_PAGES.swap(0, Relaxed) as f64;
    if frames > 0.0 && pieces > 0.0 {
        tracing::info!(
            "write-watch pieces per frame (VICTORY_ASK_GAP_COST={}): {:.0} pages of 4 KiB in the pieces asked about \
             (kernel askings walk these plus the gaps they join; gap worth a call: {} KiB)",
            u8::from(on()),
            pieces / frames,
            GAP_PAGES * PAGE / 1024
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Calls and 4 KiB pages walked for `pieces` planned with `join`, every asking answered.
    fn cost(
        pieces: &[(usize, usize)],
        join: fn(usize, usize, (usize, usize)) -> bool,
    ) -> (usize, usize) {
        let (mut calls, mut walked) = (0, 0);
        let mut i = 0;
        while i < pieces.len() {
            let (first, mut last) = pieces[i];
            let mut n = i + 1;
            while n < pieces.len() && join(first, last, pieces[n]) {
                last = last.max(pieces[n].1);
                n += 1;
            }
            calls += 1;
            walked += (last - first) * (PAGE / KERNEL_PAGE);
            i = n;
        }
        (calls, walked)
    }

    fn us((calls, walked): (usize, usize)) -> f64 {
        (calls * CALL_NS + walked * PAGE_NS) as f64 / 1000.0
    }

    /// The reservation asking's rule before the switch (`reservation::can_join`).
    fn old(first: usize, last: usize, next: (usize, usize)) -> bool {
        super::super::can_join_wide(first, last, next)
    }

    #[test]
    fn far_pieces_are_asked_apart_and_near_ones_together() {
        let mb = (1 << 20) / PAGE;
        // Two 64 MiB pieces 60 MiB apart: one call under the old rule, two now.
        let far = [(0, 64 * mb), (124 * mb, 188 * mb)];
        assert_eq!(cost(&far, old).0, 1);
        assert_eq!(cost(&far, join).0, 2);
        assert!(us(cost(&far, join)) < us(cost(&far, old)));
        // Small pieces 1 MiB apart: one call under both.
        let near = [(0, 1), (mb, mb + 1), (2 * mb, 2 * mb + 1)];
        assert_eq!(cost(&near, join), cost(&near, old));
        assert_eq!(cost(&near, join).0, 1);
    }

    /// On random layouts the cost model never costs more than the old rule by more than one
    /// call's worth per group it splits, and saves on layouts of big pieces far apart.
    /// Broken on purpose (a model that joins every gap): it costs more.
    #[test]
    fn the_cost_model_costs_less_on_random_layouts() {
        let mut seed = 0x1234_5678_9abc_def1u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize
        };
        let (mut old_us, mut new_us, mut all_us) = (0.0, 0.0, 0.0);
        for _ in 0..200 {
            let mut at = 0;
            let pieces: Vec<(usize, usize)> = (0..40)
                .map(|_| {
                    at += next() % 2048;
                    let len = 1 + if next() % 4 == 0 {
                        next() % 1024
                    } else {
                        next() % 8
                    };
                    let piece = (at, at + len);
                    at += len;
                    piece
                })
                .collect();
            old_us += us(cost(&pieces, old));
            new_us += us(cost(&pieces, join));
            all_us += us(cost(&pieces, |f, l, n| l.max(n.1) - f <= AHEAD_MAX));
        }
        eprintln!(
            "model askings over 200 layouts: old rule {old_us:.0} us, cost model {new_us:.0} us, join all {all_us:.0} us"
        );
        assert!(new_us < old_us);
        assert!(new_us < all_us, "broken on purpose and still cheaper");
    }

    #[test]
    fn pieces_count_once_where_they_overlap() {
        assert_eq!(piece_pages(&[(0, 4), (2, 6), (10, 11)]), 7);
    }
}
