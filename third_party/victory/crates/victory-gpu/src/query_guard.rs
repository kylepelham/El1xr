//! (El1xr #425) Guards on the real occlusion queries' answers (`crate::query_real`,
//! `VICTORY_REAL_OCCLUSION_QUERIES=1`): what the title culls on them.
//!
//! In batch 10 one session showed the canal and the bay at the dock with no water at all (a dry
//! seabed, with the sea grass under it) and blocks missing in the sky, while five sessions on
//! the same build showed water there. That session's frame lines matched the others (draws
//! dropped without a pipeline 202 against 185, none being made, `VICTORY_PIPELINE_COMPILE_NO_WAIT`
//! off, streaming settled at the dock), but its occlusion queries at the dock answered 40 to 51%
//! occluded for the whole 45 s, against 3 to 14% in the two sessions that stood at the same
//! spot facing the same way: the title culled what those queries stand for.
//!
//! - `VICTORY_OCCLUSION_ALL_VISIBLE=1` (live): every resolved query answers 2^20 samples, as
//!   without real queries (nothing culled on them); the real counts still feed the line. Flip it
//!   on when a picture shows the fault: if the water comes back, the queries were the cause.
//! - `VICTORY_OCCLUSION_CUT_VISIBLE=1` (live): a query our list split cut in two (its `EndQuery`
//!   comes on the next part, so the host ended it at the cut: `unclosed` and `unmatched` in the
//!   line) answers 2^20 samples instead of the part before the cut. Seen once a frame in every
//!   session: a draw the title tests after the cut was counted as hidden.

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// What a query answers when it is not trusted: the count written without real queries.
pub(crate) const VISIBLE: u64 = 1 << 20;

static ALL_VISIBLE: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_OCCLUSION_ALL_VISIBLE");
static CUT_VISIBLE: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_OCCLUSION_CUT_VISIBLE");

/// Queries (host heap, index) ended at a list split and not begun again since.
static CUT: Mutex<Option<HashSet<(usize, u32)>>> = Mutex::new(None);

static FORCED_ALL: AtomicU64 = AtomicU64::new(0);
static FORCED_CUT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn all_visible() -> bool {
    ALL_VISIBLE.get_bool()
}

fn cut_visible() -> bool {
    CUT_VISIBLE.get_bool()
}

/// A query was begun: whatever cut it before is over.
pub(crate) fn begun(heap: usize, index: u32) {
    let mut cut = CUT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(set) = cut.as_mut() {
        set.remove(&(heap, index));
    }
}

/// A query was ended by the host at a list split (its own end comes later, unmatched).
pub(crate) fn cut(heap: usize, index: u32) {
    let mut cut = CUT.lock().unwrap_or_else(|e| e.into_inner());
    let set = cut.get_or_insert_with(HashSet::new);
    if set.len() < 65536 {
        set.insert((heap, index));
    }
}

/// The queries of `heap` in `first..first + count` that were cut, as offsets from `first`
/// (taken: a resolve answers them once).
pub(crate) fn take_cut(heap: usize, first: u32, count: u32) -> Vec<u32> {
    let mut cut = CUT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(set) = cut.as_mut() else {
        return Vec::new();
    };
    if set.is_empty() {
        return Vec::new();
    }
    let mut taken = Vec::new();
    set.retain(|&(h, i)| {
        let inside = h == heap && i >= first && i - first < count;
        if inside {
            taken.push(i - first);
        }
        !inside
    });
    taken
}

/// What lands in title memory for the real counts `counts` of one resolve, `cut` the offsets
/// of queries cut at a split: the counts as they are, all [`VISIBLE`] with `all`, the cut ones
/// [`VISIBLE`] with `cut_on`.
fn guard(counts: &mut [u64], cut: &[u32], all: bool, cut_on: bool) -> (u64, u64) {
    if all {
        counts.fill(VISIBLE);
        return (counts.len() as u64, 0);
    }
    let mut forced = 0;
    if cut_on {
        for &i in cut {
            if let Some(c) = counts.get_mut(i as usize)
                && *c < VISIBLE
            {
                *c = VISIBLE;
                forced += 1;
            }
        }
    }
    (0, forced)
}

/// Applies the switches to one resolve's counts before they land.
pub(crate) fn apply(counts: &mut [u64], cut: &[u32]) {
    let (all, cut) = guard(counts, cut, all_visible(), cut_visible());
    FORCED_ALL.fetch_add(all, Relaxed);
    FORCED_CUT.fetch_add(cut, Relaxed);
}

/// The part of the status line (`crate::query_real::log`).
pub(crate) fn line() -> String {
    format!(
        "guards: all visible {} (VICTORY_OCCLUSION_ALL_VISIBLE={}), cut made visible {} (VICTORY_OCCLUSION_CUT_VISIBLE={})",
        FORCED_ALL.load(Relaxed),
        u8::from(all_visible()),
        FORCED_CUT.load(Relaxed),
        u8::from(cut_visible()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_land_as_measured_unless_a_guard_is_on() {
        let mut c = [0, 5, 0, VISIBLE * 2];
        assert_eq!(guard(&mut c, &[0, 1], false, false), (0, 0));
        assert_eq!(c, [0, 5, 0, VISIBLE * 2]);
        assert_eq!(guard(&mut c, &[0, 1, 9], false, true), (0, 2));
        assert_eq!(
            c,
            [VISIBLE, VISIBLE, 0, VISIBLE * 2],
            "the cut ones, an offset outside left"
        );
        let mut c = [0, 5, 0];
        assert_eq!(guard(&mut c, &[], true, false), (3, 0));
        assert_eq!(c, [VISIBLE; 3]);
    }

    #[test]
    fn a_cut_query_is_answered_once_and_a_new_begin_clears_it() {
        let heap = 0x5EED_0001;
        cut(heap, 3);
        cut(heap, 7);
        cut(heap + 1, 3);
        begun(heap, 7);
        assert_eq!(take_cut(heap, 0, 4), vec![3]);
        assert!(take_cut(heap, 0, 8).is_empty(), "taken");
        cut(heap, 10);
        assert!(take_cut(heap, 0, 10).is_empty(), "outside the range");
        assert_eq!(take_cut(heap, 8, 4), vec![2]);
        assert_eq!(take_cut(heap + 1, 3, 1), vec![0]);
    }
}
