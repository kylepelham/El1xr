//! (heappass, #481; round 13) `VICTORY_HEAP_SAME_BESIDE=1` (Live, off by default): with
//! `VICTORY_HEAP_SLOT_SAME=1` the heap-buffers pass keeps making its views on threads
//! (`VICTORY_HEAP_PASS_THREADS`); off, a pass with the slot-same check went serial.
//!
//! On a thread, a slot first asks `slot_same::reuse` (read only: the kept looks are not
//! changed while threads read them): a slot whose record and view are those of its last
//! look, with the copy tables unchanged since, takes its last answer without a view made or a
//! host copy looked up. Any other slot is made as before. What the serial pass would then
//! write into the kept looks ([`After`]) is written on the pass's thread, in slot order, as the
//! looks are taken in. No descriptor is written by the check, so the views made are those of
//! the threaded pass without it, less the ones not made again.

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_HEAP_SAME_BESIDE");

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// What a slot's look does to the kept looks (`slot_same::Slots`), as the serial pass does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum After {
    /// Nothing: its last answer was reused, or no check is on.
    Nothing,
    /// The slot's kept look goes: no handle, or no view made.
    Clear,
    /// The look is kept; `own`: not to be reused (a copy of the view's own bytes, or not a
    /// placed view).
    Note { own: bool },
}

/// The serial pass's rule (`draw::heap_pass_core`): `checked`: the slot-same check is on;
/// `reused`: it answered; `made`: a view was made (else the slot is let go); `own`, `placed`:
/// of the look made.
pub(crate) fn after(checked: bool, reused: bool, made: bool, own: bool, placed: bool) -> After {
    match (checked, reused, made) {
        (false, ..) | (true, true, _) => After::Nothing,
        (true, false, false) => After::Clear,
        (true, false, true) => After::Note {
            own: own || !placed,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_live_and_off_by_default() {
        victory_core::settings::check_live("VICTORY_HEAP_SAME_BESIDE", "1", on, false, true);
    }

    /// The kept looks change as the serial pass changes them, for every case it has.
    #[test]
    fn the_kept_looks_change_as_in_the_serial_pass() {
        assert_eq!(after(false, false, true, false, true), After::Nothing);
        assert_eq!(
            after(true, true, false, false, false),
            After::Nothing,
            "reused"
        );
        assert_eq!(
            after(true, false, false, false, true),
            After::Clear,
            "no view made"
        );
        assert_eq!(
            after(true, false, true, false, true),
            After::Note { own: false }
        );
        assert_eq!(
            after(true, false, true, true, true),
            After::Note { own: true },
            "own bytes"
        );
        assert_eq!(
            after(true, false, true, false, false),
            After::Note { own: true },
            "not placed"
        );
    }
}
