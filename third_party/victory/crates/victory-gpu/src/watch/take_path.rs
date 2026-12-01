//! (watchcut, #448) Which way the last [`super::writes`] on this thread was answered, for the
//! heap-sync pass's take split (`descriptor::sync_parts`): from the journal (asked ahead with
//! the submission's ranges), the guards' published blocks, the guards, or the kernel.

use std::cell::Cell;

pub(crate) const NONE: u8 = 0;
pub(crate) const JOURNAL: u8 = 1;
pub(crate) const PUBLISHED: u8 = 2;
pub(crate) const GUARDS: u8 = 3;
pub(crate) const KERNEL: u8 = 4;

thread_local! {
    static LAST: Cell<u8> = const { Cell::new(NONE) };
}

pub(super) fn set(path: u8) {
    LAST.with(|l| l.set(path));
}

/// The path of the last `writes` on this thread since the last call, and forgets it.
pub(crate) fn take() -> u8 {
    LAST.with(|l| l.replace(NONE))
}
