//! (hangsafe, #78) `VICTORY_LIBRARY_BESIDE=1` (live, off by default): the
//! host pipeline library is opened on a thread of its own as soon as the
//! host device is ready, and a pipeline a draw or dispatch waits for while
//! it is still opening is made directly (the same description, by the same
//! `create` the library takes on a load miss), not loaded from it.
//!
//! Boot frame f2 waited 1.0-4.0 s for one pipeline in every Part AB/AC run
//! (`06_b0`: 2,287 ms for the fullscreen `dfafaf385b2f94e8` /
//! `06295fb1d1aefb78` pass, first bound 18:58:11.402, made 18:58:13.692):
//! the wait is the library's opening. The host's `CreatePipelineLibrary` on
//! the 3.09 GB library took 1.75-2.06 s in a D3D12 microbench with the
//! file's pages in memory (`library_open_bench`: CPU in the driver, not
//! reading), and the first worker to make a pipeline opened it (a
//! `OnceLock`), so every worker, and the f2 pipeline queued behind the
//! early list, waited for it. Each run, f2 is made ~0.2 s after
//! `host pipeline library loaded`.
//!
//! A pipeline made beside the library is not stored in it (a run makes it
//! from the library as before once it is open; the ones waited for this
//! early are the boot passes, already in it).

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub(crate) fn on() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_LIBRARY_BESIDE");
    ON.get_bool()
}

thread_local! {
    /// Whether what this thread makes now is waited for by a draw.
    static NEEDED: Cell<bool> = const { Cell::new(false) };
}

/// Pipelines made beside the opening library.
static MADE: AtomicU64 = AtomicU64::new(0);

/// Runs `make` with this thread's pipelines `needed` (waited for) or not.
pub(crate) fn needed<R>(needed: bool, make: impl FnOnce() -> R) -> R {
    let was = NEEDED.replace(needed);
    let r = make();
    NEEDED.set(was);
    r
}

/// Whether the pipeline being made now goes around a library that is
/// `open` or not yet: with the switch on, a waited-for one while it opens.
pub(super) fn around(open: bool) -> bool {
    let around = decide(on(), open, NEEDED.get());
    if around {
        MADE.fetch_add(1, Relaxed);
    }
    around
}

fn decide(on: bool, open: bool, needed: bool) -> bool {
    on && !open && needed
}

#[cfg(test)]
fn needed_now() -> bool {
    NEEDED.get()
}

pub(super) fn made() -> u64 {
    MADE.load(Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a waited-for pipeline while the library opens, with the switch
    /// on, goes around it; the flag is the thread's and set back.
    #[test]
    fn only_a_needed_pipeline_goes_around_an_opening_library() {
        assert!(decide(true, false, true));
        assert!(!decide(false, false, true), "off");
        assert!(!decide(true, true, true), "open");
        assert!(!decide(true, false, false), "not waited for");
        assert!(!needed_now());
        assert!(needed(true, needed_now));
        assert!(needed(true, || !needed(false, needed_now) && needed_now()), "nested");
        assert!(!needed_now(), "set back");
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_LIBRARY_BESIDE", "1", on, false, true);
    }
}
