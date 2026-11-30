//! (threadplace, #528, fps audit round 7 #20) `VICTORY_SUBMIT_CLASS=0|highest|games` (Live, off by
//! default): the submitting thread (`victory-submit`) above the title's threads.
//!
//! It runs at the helpers' priority (above normal with `VICTORY_HELPER_PRIORITY=1`) beside title
//! threads the title set to "highest" and "time critical"; only `VICTORY_CCD_PLACE` (off) raised it
//! to highest, together with a core of its own. Its preparing is about 30 ms of the frame, which
//! waits for it when the cache die is full.
//!
//! - `highest`: `THREAD_PRIORITY_HIGHEST`, and back to what it had when cleared.
//! - `games`: the system's multimedia class scheduler, task "Games"
//!   (`AvSetMmThreadCharacteristicsW`), which raises the thread into its own range while it runs
//!   (`AvRevertMmThreadCharacteristics` when cleared).
//!
//! Applied by the submitting thread itself as it starts a run of the lines. Not in the cache key.

use std::cell::Cell;

use victory_core::settings::Live;

static CLASS: Live = Live::new("VICTORY_SUBMIT_CLASS", parse);

/// 0 off, 1 `highest`, 2 `games`.
fn parse(v: Option<&str>) -> u64 {
    match v.map(str::trim) {
        Some(v) if v.eq_ignore_ascii_case("highest") => 1,
        Some(v) if v.eq_ignore_ascii_case("games") => 2,
        _ => 0,
    }
}

thread_local! {
    /// What this thread has: the class, its priority before `highest`, the scheduler's handle.
    static HAS: Cell<(u64, i32, usize)> = const { Cell::new((0, 0, 0)) };
}

/// Applies a changed `VICTORY_SUBMIT_CLASS` to the calling thread (the submitting one).
pub(crate) fn tick() {
    use windows_sys::Win32::System::Threading::{
        AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, GetCurrentThread,
        GetThreadPriority, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
    };
    let want = CLASS.get();
    let (had, before, task) = HAS.with(Cell::get);
    if want == had {
        return;
    }
    // SAFETY: the calling thread's pseudo handle; the scheduler's handle this thread was given.
    let undone = unsafe {
        match had {
            1 => SetThreadPriority(GetCurrentThread(), before) != 0,
            2 => AvRevertMmThreadCharacteristics(task as _) != 0,
            _ => true,
        }
    };
    let (mut before, mut task) = (before, 0usize);
    // SAFETY: as above; a NUL-terminated task name and a place for its index.
    let ok = unsafe {
        match want {
            1 => {
                before = GetThreadPriority(GetCurrentThread());
                SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) != 0
            }
            2 => {
                let name: Vec<u16> = "Games".encode_utf16().chain(Some(0)).collect();
                let mut index = 0u32;
                task = AvSetMmThreadCharacteristicsW(name.as_ptr(), &mut index) as usize;
                task != 0
            }
            _ => true,
        }
    };
    HAS.with(|h| h.set((want, before, task)));
    tracing::info!(
        class = want,
        was = had,
        undone,
        ok,
        // SAFETY: the calling thread's pseudo handle.
        priority = unsafe { GetThreadPriority(GetCurrentThread()) },
        "the submitting thread's class (VICTORY_SUBMIT_CLASS: 0 as before, 1 highest, 2 games)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_class_is_set_and_undone_live() {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadPriority};
        assert_eq!(parse(Some("Highest")), 1);
        assert_eq!(parse(Some(" games ")), 2);
        assert_eq!(parse(Some("1")), 0);
        if std::env::var_os("VICTORY_SUBMIT_CLASS").is_some() {
            return;
        }
        let read = || CLASS.get();
        assert!(victory_core::settings::check_live(
            "VICTORY_SUBMIT_CLASS",
            "highest",
            read,
            0,
            1
        ));
        std::thread::spawn(|| {
            // SAFETY: the calling thread's pseudo handle.
            let now = || unsafe { GetThreadPriority(GetCurrentThread()) };
            let was = now();
            victory_core::settings::set("VICTORY_SUBMIT_CLASS", "highest").unwrap();
            tick();
            assert_eq!(now(), 2);
            victory_core::settings::set("VICTORY_SUBMIT_CLASS", "games").unwrap();
            tick();
            assert_eq!(HAS.with(Cell::get).0, 2);
            victory_core::settings::set("VICTORY_SUBMIT_CLASS", "").unwrap();
            tick();
            assert_eq!(now(), was);
            assert_eq!(HAS.with(Cell::get), (0, was, 0));
        })
        .join()
        .unwrap();
    }
}
