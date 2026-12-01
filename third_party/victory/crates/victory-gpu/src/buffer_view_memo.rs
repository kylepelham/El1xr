//! (cpuhot, #469; CPU audit round 6 #2) `VICTORY_BUFFER_VIEW_MEMO=1` (live; off by
//! default): a buffer view a table slot reads is found again without its look-up, and a
//! refresh the list made already is not asked again.
//!
//! `draw::readable` asked `descriptor::host::buffer_copy` for every buffer slot of every
//! table made or made ready again (the view decoded, one or two `shadow::find`s with their
//! `Arc` clones), then `Shadow::refresh`, which takes the list's `deferred` lock for a set
//! insert. What this skips gives nothing new:
//! - the look-up, while the copies' tables were not taken to write (`shadow::shape`) and no
//!   copy of a view's own bytes changed (`shadow::view_epoch`): `buffer_copy` gives the copy
//!   it gave (`find` keeps its own per-thread map on the same count). The copies the look-up
//!   found are still marked used, as `find` marks them, and are held weakly (nothing is kept
//!   alive here). Only views placed in memory are remembered: their range is in the view (a
//!   resource's view reads the resource table, which neither count covers; as
//!   `descriptor::host::slot_same`). A view on a copy of its own bytes (`shadow::exact`, whose
//!   use stamps drive its sweep) is never remembered;
//! - a refresh of the same copy, address and length in the same list (address and reset
//!   generation) while its count of changes stands: the list's `refreshed` set holds that key
//!   (it is cleared only at a title write and at a reset, and both move `HostList::changes`),
//!   as `root_memo` uses.

use std::cell::RefCell;
use std::sync::{Arc, Weak};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use victory_core::settings::Live;

use crate::descriptor::View;
use crate::descriptor::host::BufferCopy;
use crate::shadow::Shadow;

pub(crate) fn on() -> bool {
    static ON: Live = Live::flag("VICTORY_BUFFER_VIEW_MEMO");
    ON.get_bool()
}

/// Views remembered per thread (by their range, one per place).
const VIEWS: usize = 512;
/// Refreshes remembered per thread.
const REFRESHED: usize = 64;

/// The copies' table count and own-bytes epoch a view was found at, the view, the copy it
/// reads (and range), and the whole buffer's copy that look-up found.
type Found = ((u64, u64), View, (Weak<Shadow>, u64, u64), Option<Weak<Shadow>>);

/// The list (address, reset generation, count of changes) refreshes were made at.
pub(crate) type ListAt = (usize, u64, u64);

#[derive(Default)]
struct Memo {
    views: Vec<Option<Found>>,
    refreshed_at: ListAt,
    refreshed: Vec<(usize, u64, u64)>,
    next_refreshed: usize,
}

thread_local! {
    static MEMO: RefCell<Memo> = RefCell::new(Memo::default());
}

/// Found again, looked up, refreshes skipped, refreshes made.
static STATS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn place(view: &View) -> usize {
    let (address, len) = crate::descriptor::host::buffer_range(view).unwrap_or((0, 0));
    let h = (address ^ len.rotate_left(40)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    (h >> 40) as usize % VIEWS
}

/// `buffer_copy(view)`, found again where nothing it depends on moved.
pub(crate) fn buffer_copy(view: &View) -> Option<BufferCopy> {
    if !matches!(view, View::Placed(..)) {
        return crate::descriptor::host::buffer_copy(view);
    }
    let at = (crate::shadow::shape(), crate::shadow::view_epoch());
    let slot = place(view);
    let hit = MEMO.with_borrow(|m| {
        let (found_at, seen, (copy, from, len), whole) = m.views.get(slot)?.as_ref()?;
        if *found_at != at || seen != view {
            return None;
        }
        let whole = match whole {
            Some(w) => Some(w.upgrade()?),
            None => None,
        };
        Some(((copy.upgrade()?, *from, *len), whole))
    });
    if let Some((copy, whole)) = hit {
        STATS[0].fetch_add(1, Relaxed);
        // Still in use, as the look-up would have marked them.
        if let Some(whole) = whole {
            whole.touch();
        }
        copy.0.touch();
        return Some(copy);
    }
    STATS[1].fetch_add(1, Relaxed);
    let (copy, own, whole) = crate::descriptor::host::buffer_copy_whole(view)?;
    if !own {
        MEMO.with_borrow_mut(|m| {
            if m.views.is_empty() {
                m.views.resize_with(VIEWS, || None);
            }
            let kept = (Arc::downgrade(&copy.0), copy.1, copy.2);
            m.views[slot] = Some((at, view.clone(), kept, whole.as_ref().map(Arc::downgrade)));
        });
    }
    Some(copy)
}

/// Whether the refresh of `copy`'s `[address, address + len)` was made already at `at`; if
/// not, notes it as made (the caller makes it).
pub(crate) fn refreshed(at: ListAt, copy: usize, address: u64, len: u64) -> bool {
    let made = MEMO.with_borrow_mut(|m| {
        if m.refreshed_at != at {
            m.refreshed_at = at;
            m.refreshed.clear();
            m.next_refreshed = 0;
        }
        let key = (copy, address, len);
        if m.refreshed.contains(&key) {
            return true;
        }
        if m.refreshed.len() < REFRESHED {
            m.refreshed.push(key);
        } else {
            m.refreshed[m.next_refreshed] = key;
            m.next_refreshed = (m.next_refreshed + 1) % REFRESHED;
        }
        false
    });
    STATS[if made { 2 } else { 3 }].fetch_add(1, Relaxed);
    made
}

pub(crate) fn line(frames: f64) {
    if frames <= 0.0 || !on() {
        return;
    }
    let n = STATS.each_ref().map(|c| c.swap(0, Relaxed) as f64 / frames);
    tracing::info!(
        "table buffer views per frame (VICTORY_BUFFER_VIEW_MEMO=1): {:.0} found again, {:.0} looked up; refreshes {:.0} made already, {:.0} asked",
        n[0],
        n[1],
        n[2],
        n[3]
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refresh_is_made_once_per_list_count() {
        let at = (0x1000, 3, 7);
        assert!(!refreshed(at, 0xA0, 0x10, 64));
        assert!(refreshed(at, 0xA0, 0x10, 64));
        assert!(!refreshed(at, 0xA0, 0x10, 65), "another length");
        assert!(
            !refreshed((0x1000, 3, 8), 0xA0, 0x10, 64),
            "the list changed since"
        );
        assert!(!refreshed((0x1000, 4, 8), 0xA0, 0x10, 64), "reset since");
    }

    #[test]
    fn a_view_found_again_is_the_copy_the_look_up_gives() {
        use crate::descriptor::host::view_cache::tests::TitleBuffer;
        if crate::host::host().is_none() {
            return;
        }
        let mut title = TitleBuffer::new(0x7cb0_6300);
        let (view, _) = title.view();
        let same = |a: &BufferCopy, b: &BufferCopy| Arc::ptr_eq(&a.0, &b.0) && (a.1, a.2) == (b.1, b.2);
        let looked = crate::descriptor::host::buffer_copy(&view).expect("a copy");
        let first = buffer_copy(&view).expect("a copy");
        let again = buffer_copy(&view).expect("a copy");
        assert!(same(&first, &looked) && same(&again, &looked));
        drop((looked, first, again));
        // The title makes another buffer there: the look-up's answer, not the one kept.
        title.made_again(0x7cb0_6301);
        let looked = crate::descriptor::host::buffer_copy(&view).expect("a copy");
        let now = buffer_copy(&view).expect("a copy");
        assert!(same(&now, &looked));
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_BUFFER_VIEW_MEMO", "1", on, false, true);
    }
}
