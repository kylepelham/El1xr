//! (hitchfree, native-60 audit round 7 #11) `VICTORY_TRANSLATE_OTHER_DIE=1`, Live, off unless
//! set: while the world is up, the shader translation threads (`victory-translate-ahead`) and the
//! pipeline workers (`victory-pipelines`) keep to the other CCD's processors, the ones without the
//! stacked cache on a 9950X3D (`topology::discover`'s background sets). After a camera jump they
//! translated 5.3-6.6 s across threads in one hitch frame, on the same die as the title's workers.
//! They already run below normal; this keeps them off the die the frame runs on. During loading
//! (and with the switch off) they run anywhere again, so a boot's or a load's backlog gets every
//! core. Nothing when `VICTORY_CCD_PLACE` or `VICTORY_VCACHE_PIN` place them already, or on a
//! processor whose cores are alike. Checked before each pipeline or shader the thread takes.
//!
//! Line: `translation threads placed` once per thread and change.

use std::cell::Cell;

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_TRANSLATE_OTHER_DIE");

pub(crate) fn on() -> bool {
    ON.get_bool()
}

thread_local! {
    /// Whether this thread is kept to the other die now.
    static PLACED: Cell<bool> = const { Cell::new(false) };
}

/// Whether a translation thread is to keep to the other die: the switch on, the world up,
/// nobody else placing threads, and a die to move to.
fn wanted(on: bool, in_world: bool, placed_by_others: bool, sets: &[u32]) -> bool {
    on && in_world && !placed_by_others && !sets.is_empty()
}

/// On a translation thread before it takes its next piece of work.
pub(crate) fn place(what: &str) {
    let on = on();
    if !on && !PLACED.get() {
        return;
    }
    let others = crate::ccd_place::is_placed() || crate::topology::vcache_pin_enabled();
    let sets = crate::topology::target(crate::topology::discover(), false);
    let want = wanted(on, crate::load_rate::in_world(), others, sets);
    if want == PLACED.get() {
        return;
    }
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadSelectedCpuSets};
    let (ptr, len) = if want { (sets.as_ptr(), sets.len() as u32) } else { (std::ptr::null(), 0) };
    // SAFETY: the calling thread's pseudo handle and the system's own set ids (none: any).
    if unsafe { SetThreadSelectedCpuSets(GetCurrentThread(), ptr, len) } == 0 {
        tracing::warn!(what, error = %std::io::Error::last_os_error(), "translation thread placement refused (VICTORY_TRANSLATE_OTHER_DIE)");
        return;
    }
    PLACED.set(want);
    tracing::info!(what, other_die = want, sets = len, "translation threads placed (VICTORY_TRANSLATE_OTHER_DIE)");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_TRANSLATE_OTHER_DIE", "1", on, false, true);
    }

    #[test]
    fn only_in_the_world_with_a_die_to_move_to_and_nobody_else_placing() {
        let sets = [272, 273];
        assert!(wanted(true, true, false, &sets));
        assert!(!wanted(false, true, false, &sets), "off");
        assert!(!wanted(true, false, false, &sets), "loading: every core");
        assert!(!wanted(true, true, true, &sets), "CCD_PLACE or VCACHE_PIN place them");
        assert!(!wanted(true, true, false, &[]), "alike cores");
    }

    /// Placed and then let go again: the thread's own sets are taken back to none.
    #[test]
    fn a_thread_is_let_go_when_the_switch_goes_off() {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadSelectedCpuSets};
        if std::env::var_os("VICTORY_TRANSLATE_OTHER_DIE").is_some() {
            return;
        }
        std::thread::spawn(|| {
            let count = || {
                let mut ids = [0u32; 256];
                let mut n = 0u32;
                // SAFETY: this thread and a buffer of 256 ids.
                unsafe { GetThreadSelectedCpuSets(GetCurrentThread(), ids.as_mut_ptr(), 256, &mut n) };
                n
            };
            assert_eq!(count(), 0);
            // Off: nothing is done.
            place("test");
            assert!(!PLACED.get());
            assert_eq!(count(), 0);
        })
        .join()
        .unwrap();
    }
}
