//! Lock-free `UnderSlots` for `merge_under_writes`, batched `card.dirty`
//! coalescing, and allocation-free `outside_sorted_into` for `land_card`
//! (`VICTORY_UNDER_SLOTS=1`, default off).
//!
//! Port of `trustno1-coder/VIctory-NVIDIA` PR #1400, adapted to El1xr's
//! `LAZY_RESYNC`, 4 KiB `stale_mask` sub-ranges, `VICTORY_SHADOW_FAST=1`,
//! and `Card::lock_side` stripe locks.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicUsize, Ordering};

use victory_core::settings::Live;

/// `VICTORY_UNDER_SLOTS=1`: use lock-free `UnderSlots`, single-lock batched
/// `card.dirty`/`copied` updates in `merge_under_writes`, and binary-search
/// `outside_sorted_into` in `land_card` (default off).
static ON: Live = Live::flag("VICTORY_UNDER_SLOTS");

#[cfg(test)]
thread_local! {
    pub(crate) static FORCE_IN_TEST: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether `VICTORY_UNDER_SLOTS=1` is currently active.
#[inline]
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if let Some(v) = FORCE_IN_TEST.get() {
        return v;
    }
    ON.get_bool()
}

/// Result of merging one stale page in `merge_under_writes`.
///
/// Ranges in `Merged` are half-open byte offsets `(from, to)` relative to
/// `Shadow::start`.
pub(crate) enum PageMerge {
    /// Page was not merged (lazy-held, or stopped early by budget/resync).
    None,
    /// Page was scanned (zero or more changed runs).
    Done {
        /// Whether at least one sub-range of the page was readable.
        any_read: bool,
        /// Whether the whole page in the copy was readable and covered by `[a, e)`.
        mark_copied: bool,
        /// Half-open `(from, to)` byte offsets relative to `Shadow::start`
        /// (populated for carded copies to batch into `card.dirty`).
        runs: Vec<(usize, usize)>,
        /// Number of changed runs across the page.
        run_count: usize,
        /// Total changed bytes across the page.
        bytes: usize,
    },
}

/// Lock-free per-page output array for `merge_under_writes`.
///
/// Each worker writes exclusively to its own disjoint slot index `i`, avoiding
/// a shared `Mutex<Vec<_>>` across pages.
pub(crate) struct UnderSlots(Vec<UnsafeCell<PageMerge>>);

// SAFETY: callers write each index `i` at most once from a single worker and
// only read slots back after all workers have joined (`into_vec`).
unsafe impl Sync for UnderSlots {}

impl UnderSlots {
    /// Allocates `len` empty (`PageMerge::None`) slots.
    pub(crate) fn new(len: usize) -> Self {
        let mut slots = Vec::with_capacity(len);
        for _ in 0..len {
            slots.push(UnsafeCell::new(PageMerge::None));
        }
        Self(slots)
    }

    /// Writes `value` into slot `i`.
    ///
    /// # Safety
    /// No other thread may concurrently read or write slot `i`.
    #[inline]
    pub(crate) unsafe fn put(&self, i: usize, value: PageMerge) {
        // SAFETY: caller guarantees exclusive access to disjoint slot `i`.
        unsafe {
            *self.0[i].get() = value;
        }
    }

    /// Consumes the slots after all workers have joined, returning the values
    /// in original page order.
    pub(crate) fn into_vec(self) -> Vec<PageMerge> {
        self.0.into_iter().map(UnsafeCell::into_inner).collect()
    }
}

/// Runs `f(i)` for every `i in 0..count`, fanning out onto scoped threads when
/// `count >= 8` (never using `shadow::wide`, so safe even when called from a
/// `wide` worker thread).
pub(crate) fn for_each_page<F: Fn(usize) + Sync>(count: usize, f: F) {
    if count < 8 {
        for i in 0..count {
            f(i);
        }
        return;
    }
    let workers = (count / 4).clamp(2, 4);
    let next = AtomicUsize::new(0);
    let f_ref = &f;
    let next_ref = &next;
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(move || {
                loop {
                    let i = next_ref.fetch_add(1, Ordering::Relaxed);
                    if i >= count {
                        break;
                    }
                    f_ref(i);
                }
            });
        }
    });
}

/// Appends half-open `(from, to)` dirty spans into `dirty`, coalescing
/// overlapping or touching runs with `dirty.last_mut()` (matching
/// `Shadow::card_changed_runs` without re-acquiring the mutex per page).
#[inline]
pub(crate) fn push_dirty_runs(dirty: &mut Vec<(usize, usize)>, runs: &[(usize, usize)]) {
    for &(from, to) in runs {
        if from >= to {
            continue;
        }
        match dirty.last_mut() {
            Some(last) if from <= last.1 && to >= last.0 => {
                *last = (last.0.min(from), last.1.max(to));
            }
            _ => dirty.push((from, to)),
        }
    }
}

/// Writes the sub-intervals of `[from, to)` not covered by sorted, disjoint
/// `skip` ranges into `out`, reusing `out`'s allocation.
pub(crate) fn outside_sorted_into(
    from: usize,
    to: usize,
    skip: &[(usize, usize)],
    out: &mut Vec<(usize, usize)>,
) {
    out.clear();
    if from >= to {
        return;
    }
    let mut at = from;
    let start = skip.partition_point(|&(_, b)| b <= from);
    for &(a, b) in &skip[start..] {
        if a >= to {
            break;
        }
        if a > at {
            out.push((at, a));
        }
        if b > at {
            at = b;
            if at >= to {
                return;
            }
        }
    }
    if at < to {
        out.push((at, to));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn under_slots_parallel_workers_preserve_exact_order_and_data() {
        const N: usize = 128;
        let slots = UnderSlots::new(N);
        for_each_page(N, |i| {
            let val = match i % 3 {
                0 => PageMerge::Done {
                    any_read: true,
                    mark_copied: true,
                    runs: Vec::new(),
                    run_count: 0,
                    bytes: 0,
                },
                1 => PageMerge::Done {
                    any_read: true,
                    mark_copied: false,
                    runs: vec![(i * 64, i * 64 + 16)],
                    run_count: 1,
                    bytes: 16,
                },
                _ => PageMerge::None,
            };
            // SAFETY: each index `i` is visited once by `for_each_page`.
            unsafe { slots.put(i, val) };
        });
        let out = slots.into_vec();
        assert_eq!(out.len(), N);
        for (i, item) in out.into_iter().enumerate() {
            match (i % 3, item) {
                (
                    0,
                    PageMerge::Done {
                        any_read: true,
                        mark_copied: true,
                        runs,
                        run_count: 0,
                        bytes: 0,
                    },
                ) => assert!(runs.is_empty()),
                (
                    1,
                    PageMerge::Done {
                        any_read: true,
                        mark_copied: false,
                        runs,
                        run_count: 1,
                        bytes: 16,
                    },
                ) => assert_eq!(runs, vec![(i * 64, i * 64 + 16)]),
                (2, PageMerge::None) => {}
                _ => panic!("slot {i} had unexpected PageMerge variant"),
            }
        }
    }

    #[test]
    fn push_dirty_runs_coalesces_touching_and_overlapping_spans() {
        let mut dirty = Vec::new();
        push_dirty_runs(&mut dirty, &[(10, 20), (20, 30), (50, 60)]);
        assert_eq!(dirty, vec![(10, 30), (50, 60)]);
        push_dirty_runs(&mut dirty, &[(55, 70), (70, 70), (90, 100)]);
        assert_eq!(dirty, vec![(10, 30), (50, 70), (90, 100)]);
        // Non-monotonic non-overlapping append stays separate.
        push_dirty_runs(&mut dirty, &[(0, 5)]);
        assert_eq!(dirty, vec![(10, 30), (50, 70), (90, 100), (0, 5)]);
    }

    #[test]
    fn outside_sorted_into_matches_shadow_outside() {
        let cases: Vec<(usize, usize, Vec<(usize, usize)>)> = vec![
            (10, 50, vec![]),
            (10, 10, vec![(0, 100)]),
            (10, 50, vec![(0, 10), (50, 60)]),
            (10, 50, vec![(0, 12), (30, 40), (48, 99)]),
            (10, 50, vec![(0, 99)]),
            (0, 100, vec![(5, 10), (15, 20), (25, 30), (95, 105)]),
            (20, 80, vec![(0, 5), (10, 15), (20, 25), (30, 75), (80, 90)]),
        ];
        let mut buf = Vec::new();
        for (from, to, skip) in cases {
            outside_sorted_into(from, to, &skip, &mut buf);
            let expected = crate::shadow::outside(from, to, skip);
            assert_eq!(buf, expected, "mismatch for [{from}, {to})");
        }
    }
}
