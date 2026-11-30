//! (cpuhot, #469; CPU audit round 6 #1) `VICTORY_TABLE_NAMED_READY=1` (live; off by
//! default): a table made afresh with slots the draw's shader does not name is remembered as
//! ready for the slots that were made ready (the ones it names), not left unready.
//!
//! Tables are remembered by their contents, so another shader may bind the same table and
//! read other slots of it. Such a table was never remembered (`table_unready`'s "a slot the
//! shader does not name", 82 % of the tables left unready at the dock: about 10.9k a frame,
//! each next bind a full make). With the switch on, the note keeps the slots made ready, and
//! a later bind finds it ready only when every slot its shader reads is among them; otherwise
//! it makes the table ready again (for its own slots), and the note grows by them while the
//! list's count of changes stands.
//!
//! With the switch on, a table made ready again keeps such a note too, so a bind whose
//! shader reads a slot nobody made ready is never taken for ready.

/// Slots made ready, one bit each.
pub(crate) type Mask = Vec<u64>;

use victory_core::settings::Live;

pub(crate) fn on() -> bool {
    static ON: Live = Live::flag("VICTORY_TABLE_NAMED_READY");
    ON.get_bool()
}

/// Tables made afresh remembered for some of their slots, since the last line.
static NOTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn noted() {
    NOTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Binds of a table noted ready in the same list, its count standing, whose note did not
/// cover the slots their shader reads, since the last line.
static UNCOVERED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn uncovered() {
    UNCOVERED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn line(frames: f64) {
    let n = NOTED.swap(0, std::sync::atomic::Ordering::Relaxed);
    let u = UNCOVERED.swap(0, std::sync::atomic::Ordering::Relaxed);
    if frames <= 0.0 || !on() {
        return;
    }
    tracing::info!(
        "tables made ready for the slots their shader names per frame (VICTORY_TABLE_NAMED_READY=1): {:.0}; made again as their note did not cover the shader's slots: {:.0}",
        n as f64 / frames,
        u as f64 / frames
    );
}

pub(crate) fn set(mask: &mut Mask, slot: u32) {
    let w = slot as usize / 64;
    if mask.len() <= w {
        mask.resize(w + 1, 0);
    }
    mask[w] |= 1 << (slot % 64);
}

pub(crate) fn has(mask: &Mask, slot: u32) -> bool {
    mask.get(slot as usize / 64)
        .is_some_and(|w| w >> (slot % 64) & 1 == 1)
}

/// A table made ready again for `slots`: with what was noted before (`same`: the list and
/// its count of changes stand since), or alone.
pub(crate) fn again(mask: &mut Mask, same: bool, slots: impl Iterator<Item = u32>) {
    if !same {
        mask.clear();
    }
    for s in slots {
        set(mask, s);
    }
}

/// Whether every slot of `slots` is in `mask`.
pub(crate) fn covers(mask: &Mask, mut slots: impl Iterator<Item = u32>) -> bool {
    slots.all(|s| has(mask, s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_covers_only_the_slots_made_ready() {
        let mut m = Mask::new();
        for s in [0, 3, 70] {
            set(&mut m, s);
        }
        assert!(covers(&m, [0, 3, 70].into_iter()));
        assert!(covers(&m, std::iter::empty()));
        assert!(!covers(&m, [0, 4].into_iter()), "slot 4 was not made ready");
        assert!(!covers(&m, [200].into_iter()), "past the note");
    }

    #[test]
    fn made_ready_again_grows_only_while_the_list_stands() {
        let mut m = Mask::new();
        set(&mut m, 1);
        again(&mut m, true, [5].into_iter());
        assert!(covers(&m, [1, 5].into_iter()), "the same list and count: both");
        again(&mut m, false, [7].into_iter());
        assert!(covers(&m, [7].into_iter()));
        assert!(!covers(&m, [1].into_iter()), "made ready before a change: not any more");
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_TABLE_NAMED_READY", "1", on, false, true);
    }
}

#[cfg(test)]
#[path = "table_named_tests.rs"]
mod hit_tests;
