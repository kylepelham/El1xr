//! (hitchfree, scout r25 P2, trustno1 #4255 by Lyrnc) `VICTORY_PIPELINE_WAITED_FIRST=1`, Live,
//! off unless set: the pipeline a frame waits on goes first, and the worker making it runs at
//! the title's priority meanwhile.
//! - A graphics pipeline went to the front of the workers' queue only at its first ask and only
//!   within the in-world grace of `VICTORY_PIPELINE_COMPILE_NO_WAIT` (`compile_wait::first_ask`):
//!   past the backlog, or asked first before the world, it stayed behind every pipeline queued
//!   before it while draws waited on it. With the switch, the first wait on it moves it to the
//!   front (once per pipeline: [`Mark::fronted`]).
//! - The workers run below normal (`VICTORY_PIPELINE_PRIORITY`); a title that keeps every core
//!   busy held a waited-on compile behind its own threads. With the switch, a wait on a
//!   pipeline a worker is making raises that worker to normal; the worker takes its own
//!   priority back after the pipeline ([`making`]).
//!
//! Line: `pipeline waited first` (at most once a second): moved to the front, workers raised.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};

use super::Pending;

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_PIPELINE_WAITED_FIRST");

pub(super) fn on() -> bool {
    ON.get_bool()
}

/// What the switch notes on a pending pipeline.
#[derive(Default)]
pub(crate) struct Mark {
    /// Moved to the front for a wait once already.
    fronted: AtomicBool,
    /// The real handle of the worker thread making it (0: none).
    maker: AtomicUsize,
}

static COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static LINE_AT: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// This worker thread's real handle (0: not a worker, or not duplicated).
    static HANDLE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// On a worker thread at its start: keeps a real handle a waiting thread can raise it by.
pub(super) fn worker_started() {
    use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread};
    let mut real: HANDLE = std::ptr::null_mut();
    // SAFETY: duplicates this thread's pseudo handle into a real one of this process; the
    // worker thread lives as long as the process, and the handle is never closed.
    let ok = unsafe {
        DuplicateHandle(GetCurrentProcess(), GetCurrentThread(), GetCurrentProcess(), &mut real, 0, 0, DUPLICATE_SAME_ACCESS)
    };
    if ok != 0 {
        HANDLE.set(real as usize);
    }
}

/// On a worker thread: makes `p` by `make`, raisable while a frame waits on it, and takes the
/// worker's own `priority` back after.
pub(super) fn making<R>(p: &Pending, priority: i32, make: impl FnOnce() -> R) -> R {
    making_with(on(), p, priority, make)
}

fn making_with<R>(on: bool, p: &Pending, priority: i32, make: impl FnOnce() -> R) -> R {
    if !on {
        return make();
    }
    let me = HANDLE.get();
    p.waited_first.maker.store(me, Relaxed);
    let made = make();
    p.waited_first.maker.store(0, Relaxed);
    if me != 0 {
        // SAFETY: our own thread.
        unsafe {
            windows_sys::Win32::System::Threading::SetThreadPriority(
                windows_sys::Win32::System::Threading::GetCurrentThread(),
                priority,
            )
        };
    }
    made
}

/// A draw or dispatch is about to wait for `p`.
pub(super) fn waited(p: &Arc<Pending>) {
    waited_with(on(), p);
}

fn waited_with(on: bool, p: &Arc<Pending>) {
    if !on {
        return;
    }
    if front_once(&p.waited_first) {
        super::compute_wait::to_front(p);
        COUNTS[0].fetch_add(1, Relaxed);
    }
    let maker = p.waited_first.maker.load(Relaxed);
    if maker != 0 {
        // SAFETY: a worker thread's real handle (`worker_started`), never closed.
        let ok = unsafe {
            windows_sys::Win32::System::Threading::SetThreadPriority(
                maker as windows_sys::Win32::Foundation::HANDLE,
                windows_sys::Win32::System::Threading::THREAD_PRIORITY_NORMAL,
            )
        };
        if ok != 0 {
            COUNTS[1].fetch_add(1, Relaxed);
        }
    }
    line();
}

/// Whether this is the first wait to move `mark`'s pipeline to the front.
fn front_once(mark: &Mark) -> bool {
    !mark.fronted.swap(true, Relaxed)
}

fn line() {
    let now = crate::host::now_ms();
    let last = LINE_AT.load(Relaxed);
    if now.saturating_sub(last) < 1_000 || LINE_AT.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    let [fronted, raised] = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    tracing::info!(fronted, raised, "pipeline waited first (VICTORY_PIPELINE_WAITED_FIRST): moved to the front, workers raised");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_PIPELINE_WAITED_FIRST", "1", on, false, true);
    }

    #[test]
    fn a_pipeline_is_moved_to_the_front_once() {
        let mark = Mark::default();
        assert!(front_once(&mark));
        assert!(!front_once(&mark));
    }

    /// A worker raised while it makes a pipeline takes its own priority back after it.
    #[test]
    fn a_raised_worker_takes_its_priority_back() {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, GetThreadPriority, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL, THREAD_PRIORITY_NORMAL,
        };
        std::thread::spawn(|| {
            // SAFETY: this test's own thread.
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
            worker_started();
            let p = Arc::new(Pending::new(Vec::new(), None));
            let during = making_with(true, &p, THREAD_PRIORITY_BELOW_NORMAL, || {
                assert_ne!(p.waited_first.maker.load(Relaxed), 0, "the maker is known while it makes");
                waited_with(true, &p);
                // SAFETY: this thread.
                unsafe { GetThreadPriority(GetCurrentThread()) }
            });
            assert_eq!(during, THREAD_PRIORITY_NORMAL, "raised while waited on");
            assert_eq!(p.waited_first.maker.load(Relaxed), 0);
            // SAFETY: this thread.
            assert_eq!(unsafe { GetThreadPriority(GetCurrentThread()) }, THREAD_PRIORITY_BELOW_NORMAL);
        })
        .join()
        .unwrap();
    }
}
