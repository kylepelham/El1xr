//! (`VICTORY_BAKE_SOURCES_WHOLE=1`, #465, Live, off by default) With levels on demand
//! (`VICTORY_LEVELS_ON_DEMAND=1`, `crate::tiles`), a face/skin bake draw's own textures (the
//! slots the bake pass serves first, `pinned`) are made committed, all their levels on the card,
//! instead of reserved with memory only for the levels the title held when the slot was read.
//! A reserved texture whose levels get their tiles later (at the submission, or only when the
//! card has room again) is sampled by the bake with no level mapped: the card reads zeros, and
//! the bake writes them into the character's skin, which stays wrong until the next bake. That
//! fits skin breaking after long play (a full card holds levels back) and after an outfit change
//! (new bakes of textures streamed just before). Other textures are made as before.
//!
//! After NVIctory `3ff25da0` (n-romanovich), as ported in real69xaros/victory-lowend-guide
//! `b56cf00e`; written here against our bake pass.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Live: read once per texture pass.
pub(crate) static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_BAKE_SOURCES_WHOLE");

thread_local! {
    /// The slot the texture pass on this thread is making is a bake draw's own, with the switch on.
    static MAKING: Cell<bool> = const { Cell::new(false) };
}

/// A bake source made whole instead of reserved; lines so far.
static MADE: AtomicU64 = AtomicU64::new(0);
/// A line at the first and then every this many.
const EVERY: u64 = 200;

/// One texture pass on this thread: [`Pass::slot`] says whether each slot is a bake draw's own;
/// dropped, nothing is.
pub(crate) struct Pass(bool);

impl Pass {
    pub(crate) fn new() -> Pass {
        Pass(ON.get_bool())
    }

    pub(crate) fn slot(&self, pinned: bool) {
        MAKING.set(self.0 && pinned);
    }
}

impl Drop for Pass {
    fn drop(&mut self) {
        MAKING.set(false);
    }
}

/// Whether the texture being made on this thread is made whole (not reserved level by level):
/// a bake draw's own, with the switch on. Counted when it is.
pub(crate) fn making() -> bool {
    if !MAKING.get() {
        return false;
    }
    let n = MADE.fetch_add(1, Relaxed) + 1;
    if n == 1 || n.is_multiple_of(EVERY) {
        tracing::info!("{}", line(n));
    }
    true
}

fn line(n: u64) -> String {
    format!(
        "bake sources whole: {n} so far (a face/skin bake's own texture made with all its levels \
         instead of levels on demand)"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_bake_slot_with_the_switch_on_is_made_whole() {
        let on = Pass(true);
        on.slot(false);
        assert!(!making());
        on.slot(true);
        assert!(making());
        drop(on);
        assert!(!making(), "the pass ended: nothing is");
        let off = Pass(false);
        off.slot(true);
        assert!(!making(), "switch off");
    }

    #[test]
    fn the_line_says_what_it_counts() {
        assert!(line(3).starts_with("bake sources whole: 3 so far"));
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live(
            "VICTORY_BAKE_SOURCES_WHOLE",
            "1",
            || ON.get_bool(),
            false,
            true,
        );
    }
}
