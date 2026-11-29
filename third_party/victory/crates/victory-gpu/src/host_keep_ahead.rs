//! `VICTORY_KEEP_AHEAD=1` (Live; off by default): a range write into title
//! memory recorded on a command list (`HostList::defer_copy`,
//! `HostList::card_copied`) drops from `Deferred::refreshed` only the buffer
//! ranges that overlap `[dst, dst + len)` instead of clearing the entire set.
//!
//! Ported from TaynanGT/Vice-Tay PR #388 (GPL-3.0-or-later), adapted to
//! El1xr's `Deferred::refreshed` table.
//!
//! Without the switch, any small copy into title memory mid-list clears every
//! entry in `Deferred::refreshed`, causing every later draw on the list to
//! re-queue `Step::Refresh` for unchanged buffers (upstream measured 85–89% of
//! 9,000–11,000 refreshes per frame copying nothing).
//!
//! Safety:
//! - Checked byte for byte on half-open `[from, from + entry_len)` vs
//!   `[dst, dst + len)`: a buffer sitting beside the write on the same 64 KiB
//!   page still holds the same title bytes.
//! - If `[dst, dst + len)` overlaps any physical-page view
//!   (`crate::inplace::has_view_in`), the same physical bytes may appear at
//!   other virtual addresses, so we fall back to a full `title_write()` clear.
//! - `cbv_snapshots` and `filled_root_cbvs` are still cleared unconditionally,
//!   and arbitrary `HostList::defer` callbacks still clear everything.

use super::Deferred;
use std::sync::atomic::{AtomicU64, Ordering};

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_KEEP_AHEAD");

/// Since the last frame line, with `VICTORY_KEEP_AHEAD=1`:
/// `[0]` scoped range writes, `[1]` refreshed ranges kept, `[2]` refreshed
/// ranges dropped, `[3]` writes over physical-page views that fell back to a
/// full clear.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

pub(super) fn on() -> bool {
    ON.get_bool()
}

/// Whether `[from, from + entry_len)` does NOT overlap `[dst, dst + len)`.
#[inline]
fn disjoint(from: usize, entry_len: usize, dst: usize, len: usize) -> bool {
    if len == 0 || entry_len == 0 {
        return true;
    }
    let entry_end = from.saturating_add(entry_len);
    let write_end = dst.saturating_add(len);
    entry_end <= dst || write_end <= from
}

impl Deferred {
    /// Records a write of `[dst, dst + len)` into title memory on this list:
    /// clears everything when off or over physical-page views, else retains
    /// non-overlapping entries in `self.refreshed`.
    pub(super) fn title_write_range(&mut self, dst: usize, len: usize) {
        self.title_write_range_keeping(dst, len, on());
    }

    pub(super) fn title_write_range_keeping(&mut self, dst: usize, len: usize, keep: bool) {
        if !keep {
            self.title_write();
            return;
        }
        if crate::inplace::has_view_in(dst, len) {
            COUNTS[3].fetch_add(1, Ordering::Relaxed);
            self.title_write();
            return;
        }
        let all = self.refreshed.len();
        self.refreshed
            .retain(|&(_, from, entry_len)| disjoint(from, entry_len, dst, len));
        let kept = self.refreshed.len();
        COUNTS[0].fetch_add(1, Ordering::Relaxed);
        COUNTS[1].fetch_add(kept as u64, Ordering::Relaxed);
        COUNTS[2].fetch_add((all - kept) as u64, Ordering::Relaxed);
        self.cbv_snapshots.clear();
        self.filled_root_cbvs.clear();
    }
}

/// Logged with the periodic frame summary when `VICTORY_KEEP_AHEAD=1`.
pub(super) fn line(frames: f64) {
    let [writes, kept, dropped, views] = COUNTS
        .each_ref()
        .map(|c| c.swap(0, Ordering::Relaxed) as f64 / frames);
    if !on() || frames <= 0.0 {
        return;
    }
    tracing::info!(
        "title writes at recording per frame (VICTORY_KEEP_AHEAD=1): {writes:.1} scoped writes, \
         {kept:.0} refreshed ranges kept and {dropped:.0} dropped; {views:.1} into views cleared all"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_and_non_overlapping_writes_retain_exact_refreshed_ranges() {
        // Non-view virtual addresses (nothing registered in `inplace::views`).
        const BASE: usize = 0x7f10_0000_0000;
        let entries = [
            (1usize, BASE, 100usize), // [BASE, BASE+100): ends at write start -> KEPT
            (2usize, BASE + 100, 100usize), // [BASE+100, BASE+200): overlaps start -> DROPPED
            (3usize, BASE + 150, 150usize), // [BASE+150, BASE+300): overlaps end -> DROPPED
            (4usize, BASE + 110, 20usize), // [BASE+110, BASE+130): strictly inside write -> DROPPED
            (5usize, BASE + 200, 100usize), // [BASE+200, BASE+300): starts at write end -> KEPT
            (6usize, BASE + 0x1000, 64usize), // same 64 KiB page, disjoint bytes -> KEPT
            (7usize, BASE + 0x4_0000, 4096), // far away -> KEPT
        ];
        for keep in [false, true] {
            let mut deferred = Deferred::default();
            deferred.refreshed.extend(entries);
            deferred.cbv_snapshots.insert((BASE as u64, 64), 0x1234);
            deferred.filled_root_cbvs.insert((BASE, 64), (0x5678, 0));

            // Write [BASE + 100, BASE + 200): touches entries 2, 3, 4; misses 1, 5, 6, 7.
            deferred.title_write_range_keeping(BASE + 100, 100, keep);

            let mut left: Vec<usize> = deferred.refreshed.iter().map(|&(k, _, _)| k).collect();
            left.sort_unstable();
            assert_eq!(
                left,
                if keep { vec![1, 5, 6, 7] } else { vec![] },
                "keep={keep}"
            );
            // CBV snapshot caches always clear on any title write.
            assert!(deferred.cbv_snapshots.is_empty());
            assert!(deferred.filled_root_cbvs.is_empty());

            // Zero-length write drops nothing.
            deferred.title_write_range_keeping(BASE + 50, 0, keep);
            assert_eq!(deferred.refreshed.len(), left.len());
        }
    }

    #[test]
    fn write_into_aliased_physical_view_falls_back_to_full_clear() {
        const VIEW_AT: usize = 0x7f20_0000_0000;
        const VIEW_LEN: usize = 0x1_0000;
        const FAR_AT: usize = 0x7f30_0000_0000;
        crate::inplace::title_memory_view(VIEW_AT, VIEW_LEN, 0xdead_beef, 0);

        let mut deferred = Deferred::default();
        deferred.refreshed.insert((1, FAR_AT, 4096));
        deferred.refreshed.insert((2, VIEW_AT + 0x2000, 64));

        // Write inside the registered physical-page view must clear even the
        // far non-overlapping range, because another virtual view may alias it.
        deferred.title_write_range_keeping(VIEW_AT + 64, 32, true);
        assert!(
            deferred.refreshed.is_empty(),
            "write into physical-page view must clear all refreshed ranges"
        );

        // Clean up the test view so other tests never see it.
        crate::inplace::views_gone(VIEW_AT, VIEW_LEN);
        assert!(!crate::inplace::has_view_in(VIEW_AT, VIEW_LEN));
    }

    #[test]
    fn live_switch_is_off_by_default_and_toggles_cleanly() {
        victory_core::settings::check_live("VICTORY_KEEP_AHEAD", "1", on, false, true);
    }
}
