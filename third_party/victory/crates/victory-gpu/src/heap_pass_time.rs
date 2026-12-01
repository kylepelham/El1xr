//! (heappass, #481; perfaudit round 7 item 1a) `VICTORY_HEAP_PASS_CAP_US=N` (Live, 0 by
//! default: off): the heap-buffers pass takes in about as many slots as fit in N us, and
//! leaves the rest for later passes as the slot cap does (`heap_pass_cap::cut`).
//!
//! The pass took 12-16 ms on one title worker a frame at the dock (5.9 us a slot, ~2.4k slots
//! a frame), most of it the slots shaders pick by index, which `VICTORY_HEAP_PASS_CAP_INDEX`
//! takes whatever the slot cap. A pass cannot know its time before it takes its slots in, so
//! the time is turned into a number of slots from what slots cost lately ([`note`], a moving
//! mean per slot), and that number caps the pass, oldest first, index-picked slots too (they
//! are the time). The rest waits a pass or more, showing its view of before for that long:
//! the trade `_CAP_INDEX` was made to avoid, now bounded by time instead of left unbounded.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static CAP_US: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_HEAP_PASS_CAP_US", |v| {
        v.and_then(|v| v.trim().parse().ok()).unwrap_or(0)
    });

#[cfg(test)]
thread_local! {
    static TEST_US: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

fn cap_us() -> u64 {
    #[cfg(test)]
    if let Some(us) = TEST_US.get() {
        return us;
    }
    CAP_US.get()
}

/// Nanoseconds a slot took lately (a moving mean; 0: none measured yet).
static PER_SLOT_NS: AtomicU64 = AtomicU64::new(0);

/// Passes over fewer slots say little of what a slot costs.
const LEAST_SLOTS: usize = 64;
/// However short the time, a pass takes at least this many, so the carry drains.
const FLOOR: u64 = 256;

/// A pass took `slots` slots in in `us` microseconds.
pub(crate) fn note(slots: usize, us: u64) {
    if slots < LEAST_SLOTS {
        return;
    }
    let per = us.saturating_mul(1000) / slots as u64;
    let old = PER_SLOT_NS.load(Relaxed);
    let new = if old == 0 {
        per
    } else {
        (old * 7 + per).div_ceil(8)
    };
    PER_SLOT_NS.store(new, Relaxed);
}

/// Slots the time cap lets a pass take (0: no time cap, or nothing measured yet).
pub(crate) fn budget() -> u64 {
    budget_of(cap_us(), PER_SLOT_NS.load(Relaxed))
}

fn budget_of(cap_us: u64, per_slot_ns: u64) -> u64 {
    if cap_us == 0 || per_slot_ns == 0 {
        return 0;
    }
    (cap_us.saturating_mul(1000) / per_slot_ns).max(FLOOR)
}

/// The cut's limits this pass: the slot cap `cap` (0: none) and whether index-picked slots
/// go past it (`index_all`), with the time budget `budget` (0: none) bounding every slot.
pub(crate) fn limits(cap: u64, index_all: bool, budget: u64) -> (u64, bool) {
    match (cap, budget) {
        (_, 0) => (cap, index_all),
        (0, b) => (b, false),
        (c, b) if !index_all => (c.min(b), false),
        // `_CAP_INDEX` passes over the slot cap; the time binds all.
        (_, b) => (b, false),
    }
}

#[cfg(test)]
pub(crate) fn with_test_us<T>(us: Option<u64>, per_slot_ns: u64, f: impl FnOnce() -> T) -> T {
    TEST_US.set(us);
    let before = PER_SLOT_NS.swap(per_slot_ns, Relaxed);
    let out = f();
    PER_SLOT_NS.store(before, Relaxed);
    TEST_US.set(None);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_live_and_off_by_default() {
        victory_core::settings::check_live("VICTORY_HEAP_PASS_CAP_US", "2500", cap_us, 0, 2500);
    }

    #[test]
    fn the_time_is_turned_into_slots_with_a_floor() {
        assert_eq!(budget_of(0, 5900), 0);
        assert_eq!(budget_of(2500, 0), 0, "nothing measured: no cap yet");
        assert_eq!(budget_of(2500, 5900), 423);
        assert_eq!(budget_of(500, 5900), FLOOR);
    }

    #[test]
    fn the_time_bounds_every_slot_and_the_slot_cap_stays_when_tighter() {
        assert_eq!(limits(2048, true, 0), (2048, true), "off: as before");
        assert_eq!(limits(0, false, 0), (0, false));
        assert_eq!(limits(0, true, 400), (400, false));
        assert_eq!(limits(2048, false, 400), (400, false));
        assert_eq!(limits(300, false, 400), (300, false));
        assert_eq!(
            limits(2048, true, 400),
            (400, false),
            "index-picked slots are the time"
        );
    }

    #[test]
    fn the_mean_follows_what_passes_cost() {
        with_test_us(Some(2500), 0, || {
            note(10, 1000);
            assert_eq!(budget(), 0, "a small pass says nothing");
            note(1000, 5900);
            assert_eq!(PER_SLOT_NS.load(Relaxed), 5900);
            note(1000, 13_900);
            assert_eq!(PER_SLOT_NS.load(Relaxed), 6900);
            assert_eq!(budget(), 362);
        });
    }
}
