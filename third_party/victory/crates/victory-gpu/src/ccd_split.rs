//! `VICTORY_CCD_SPLIT=1` (Live, default off): our threads placed by die, without touching the
//! process default. Batch 6's `VICTORY_CCD_PLACE=1` set the process default to the V-Cache die
//! minus a carved core: heap-sync, texture-prepare and every unnamed thread shared 7 cores with
//! the title's 34 threads pinned to `0x3fff`, and the carved core 0 lay inside the title's own
//! mask (heap-sync round waits 2.8x). Here:
//! - `victory-submit` gets the V-Cache core the title pinned the fewest threads to (on the
//!   9950X3D core 7, logical processors 14-15, outside the title's `0x3fff`), chosen again when
//!   the title pins threads later;
//! - `victory-heap-sync` gets the whole V-Cache die;
//! - pipeline makers, DirectStorage, the D3D background compile threads, the texture store,
//!   library save/trim, shader prefetch, translate-ahead, sweep and stale audit go to the other die;
//! - the title's threads and our other helpers stay where the title and the scheduler put them.
//!
//! Threads register when they start ([`register`], from `topology::pin_*` and heap-sync's start)
//! with their own selection, which they get back when the switch goes off. A thread of ours
//! (`victory-ccd-split`) applies changes four times a second; nothing on the frame's path.
//! No-op without two dies of different L3 (`ccd_place::plan`) or while `VICTORY_CCD_PLACE` placed
//! the process. Not in the cache key.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

use victory_core::settings::Live;

static SPLIT: Live = Live::flag("VICTORY_CCD_SPLIT");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Submit,
    Frame,
    Other,
}

/// Which side a thread of ours named `what` goes to, if any.
fn side_of(what: &str) -> Option<Side> {
    const OTHER: [&str; 9] = [
        "victory-pipelines",
        "dstorage",
        "victory-texstore",
        "victory-library-save",
        "victory-library-trim",
        "victory-shader-prefetch",
        "victory-translate-ahead",
        "victory-sweep",
        "victory-stale-audit",
    ];
    match what {
        "victory-submit" => Some(Side::Submit),
        "victory-heap-sync" => Some(Side::Frame),
        _ if OTHER.iter().any(|o| what.starts_with(o)) => Some(Side::Other),
        _ => None,
    }
}

/// The two dies' CPU set ids: (V-Cache, other); `None` on machines without that split.
struct Layout {
    sets: Vec<(u32, u8, u8, u8)>,
    frame: Vec<u32>,
    other: Vec<u32>,
}

fn layout() -> Option<&'static Layout> {
    static LAYOUT: std::sync::OnceLock<Option<Layout>> = std::sync::OnceLock::new();
    LAYOUT
        .get_or_init(|| {
            let sets = crate::ccd_place::cpu_sets();
            let caches = crate::ccd_place::last_level_caches();
            let p = crate::ccd_place::plan(&sets, &caches, crate::ccd_place::Mode::Share)?;
            Some(Layout {
                frame: p.process_sets,
                other: p.background_sets,
                sets,
            })
        })
        .as_ref()
}

/// The CPU set ids of the physical core in `frame` whose logical processors the title's pinned
/// threads cover least (`title`: per logical processor, how many of them may run there); ties go
/// to the highest core (core 0 takes the system's interrupts).
fn submit_core(sets: &[(u32, u8, u8, u8)], frame: &[u32], title: &[u32; 64]) -> Vec<u32> {
    let mut best: Option<(u32, u8)> = None;
    for s in sets.iter().filter(|s| frame.contains(&s.0)) {
        let load: u32 = sets
            .iter()
            .filter(|o| o.3 == s.3 && frame.contains(&o.0))
            .map(|o| title.get(usize::from(o.2)).copied().unwrap_or(0))
            .sum();
        if best.is_none_or(|(l, c)| load < l || (load == l && s.3 > c)) {
            best = Some((load, s.3));
        }
    }
    let Some((_, core)) = best else {
        return Vec::new();
    };
    sets.iter()
        .filter(|s| s.3 == core && frame.contains(&s.0))
        .map(|s| s.0)
        .collect()
}

/// A registered thread: id, an open handle (as `usize`), its side, and the selection it had.
struct Entry {
    id: u32,
    handle: usize,
    side: Side,
    before: Vec<u32>,
}

static THREADS: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
/// D3D background threads moved, by id (they had no selection of their own).
static MOVED: Mutex<Vec<u32>> = Mutex::new(Vec::new());
/// Whether the split is applied now.
static APPLIED: AtomicBool = AtomicBool::new(false);

fn set(handle: usize, ids: &[u32]) -> bool {
    use windows_sys::Win32::System::Threading::SetThreadSelectedCpuSets;
    let ptr = if ids.is_empty() {
        std::ptr::null()
    } else {
        ids.as_ptr()
    };
    // SAFETY: a thread handle with THREAD_SET_LIMITED_INFORMATION; `ids` valid CPU set ids.
    unsafe { SetThreadSelectedCpuSets(handle as _, ptr, ids.len() as u32) != 0 }
}

fn selected(handle: usize) -> Vec<u32> {
    use windows_sys::Win32::System::Threading::GetThreadSelectedCpuSets;
    let mut ids = [0u32; 128];
    let mut count = 0u32;
    // SAFETY: a thread handle with THREAD_QUERY_LIMITED_INFORMATION; `ids` holds 128.
    if unsafe {
        GetThreadSelectedCpuSets(handle as _, ids.as_mut_ptr(), ids.len() as u32, &mut count)
    } == 0
    {
        return Vec::new();
    }
    ids[..(count as usize).min(ids.len())].to_vec()
}

/// Called by a thread of ours as it starts, after its own placement: lists it if `what` has a
/// side, and places it at once if the split is on. Once per thread.
pub(crate) fn register(what: &str) {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThreadId, OpenThread, THREAD_QUERY_LIMITED_INFORMATION,
        THREAD_SET_LIMITED_INFORMATION,
    };
    let Some(side) = side_of(what) else {
        return;
    };
    if layout().is_none() {
        return;
    }
    // SAFETY: the calling thread's id.
    let id = unsafe { GetCurrentThreadId() };
    let mut threads = THREADS.lock().unwrap_or_else(|e| e.into_inner());
    if threads.iter().any(|t| t.id == id) {
        return;
    }
    // SAFETY: our own thread; the handle stays open while it is listed.
    let handle = unsafe {
        OpenThread(
            THREAD_SET_LIMITED_INFORMATION | THREAD_QUERY_LIMITED_INFORMATION,
            0,
            id,
        )
    };
    if handle.is_null() {
        return;
    }
    let handle = handle as usize;
    threads.push(Entry {
        id,
        handle,
        side,
        before: selected(handle),
    });
    if APPLIED.load(Relaxed) {
        if let Some(l) = layout() {
            place(threads.last().expect("just pushed"), l, &submit_now(l));
        }
    }
    drop(threads);
    start_watch();
}

fn submit_now(l: &Layout) -> Vec<u32> {
    submit_core(
        &l.sets,
        &l.frame,
        &crate::title_threads::pinned_per_processor(),
    )
}

fn place(t: &Entry, l: &Layout, submit: &[u32]) -> bool {
    set(
        t.handle,
        match t.side {
            Side::Submit => submit,
            Side::Frame => &l.frame,
            Side::Other => &l.other,
        },
    )
}

/// Applies the split (`on`) or gives every listed thread back what it had.
fn apply(on: bool) {
    let Some(l) = layout() else {
        return;
    };
    let threads = THREADS.lock().unwrap_or_else(|e| e.into_inner());
    let submit = submit_now(l);
    let mut ok = [0usize; 3];
    for t in threads.iter() {
        let done = if on {
            place(t, l, &submit)
        } else {
            set(t.handle, &t.before)
        };
        ok[t.side as usize] += usize::from(done);
    }
    APPLIED.store(on, Relaxed);
    let d3d = if on {
        move_d3d_background(l)
    } else {
        restore_d3d_background()
    };
    let lps = l
        .sets
        .iter()
        .filter(|s| submit.contains(&s.0))
        .fold(0u64, |m, s| m | 1 << s.2);
    tracing::info!(
        on,
        submit = ok[0],
        submit_processors = %format!("{lps:#x}"),
        heap_sync = ok[1],
        other_die = ok[2],
        d3d_background = d3d,
        listed = threads.len(),
        title_pinned_union = %format!("{:#x}", crate::title_threads::pinned_summary(u64::MAX).2),
        "VICTORY_CCD_SPLIT: our threads by die"
    );
}

/// The submit thread's core again (the title pinned threads since).
fn replace_submit(l: &Layout) {
    let submit = submit_now(l);
    let threads = THREADS.lock().unwrap_or_else(|e| e.into_inner());
    for t in threads.iter().filter(|t| t.side == Side::Submit) {
        place(t, l, &submit);
    }
}

/// Every thread of the process: (id, description).
fn named_threads() -> Vec<(u32, String)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, GetThreadDescription, OpenThread, THREAD_QUERY_LIMITED_INFORMATION,
    };
    let mut out = Vec::new();
    // SAFETY: walks a snapshot of our own process's threads; handles closed, descriptions freed.
    unsafe {
        let own = GetCurrentProcessId();
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut more = Thread32First(snapshot, &mut entry) != 0;
        while more {
            if entry.th32OwnerProcessID == own {
                let thread = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, entry.th32ThreadID);
                if !thread.is_null() {
                    let mut name = std::ptr::null_mut();
                    if GetThreadDescription(thread, &mut name) >= 0 && !name.is_null() {
                        let len = (0..).take_while(|&i| *name.add(i) != 0).count();
                        out.push((
                            entry.th32ThreadID,
                            String::from_utf16_lossy(std::slice::from_raw_parts(name, len)),
                        ));
                        LocalFree(name.cast());
                    }
                    CloseHandle(thread);
                }
            }
            more = Thread32Next(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    out
}

fn with_thread(id: u32, f: impl FnOnce(usize) -> bool) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenThread, THREAD_SET_LIMITED_INFORMATION};
    // SAFETY: a thread id of our process; closed below.
    let thread = unsafe { OpenThread(THREAD_SET_LIMITED_INFORMATION, 0, id) };
    if thread.is_null() {
        return false;
    }
    let done = f(thread as usize);
    // SAFETY: opened above.
    unsafe { CloseHandle(thread) };
    done
}

/// Moves the D3D background compile threads not moved yet to the other die; how many are moved.
fn move_d3d_background(l: &Layout) -> usize {
    let mut moved = MOVED.lock().unwrap_or_else(|e| e.into_inner());
    for (id, name) in named_threads() {
        if crate::ccd_place::is_d3d_background_thread(&name)
            && !moved.contains(&id)
            && with_thread(id, |h| set(h, &l.other))
        {
            moved.push(id);
        }
    }
    moved.len()
}

fn restore_d3d_background() -> usize {
    let mut moved = MOVED.lock().unwrap_or_else(|e| e.into_inner());
    let n = moved
        .iter()
        .filter(|&&id| with_thread(id, |h| set(h, &[])))
        .count();
    moved.clear();
    n
}

fn start_watch() {
    // Tests apply by hand; a watcher would undo it.
    if cfg!(test) {
        return;
    }
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let made = std::thread::Builder::new()
            .name("victory-ccd-split".into())
            .spawn(|| {
                let mut generation = crate::title_threads::pinned_generation();
                let mut d3d_at = Instant::now();
                loop {
                    let want = SPLIT.get_bool() && !crate::ccd_place::is_placed();
                    if want != APPLIED.load(Relaxed) {
                        apply(want);
                        d3d_at = Instant::now();
                    } else if want {
                        if let Some(l) = layout() {
                            let now = crate::title_threads::pinned_generation();
                            if now != generation {
                                generation = now;
                                replace_submit(l);
                            }
                            if d3d_at.elapsed() >= Duration::from_secs(2) {
                                d3d_at = Instant::now();
                                move_d3d_background(l);
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
            });
        if let Err(error) = made {
            tracing::warn!(%error, "VICTORY_CCD_SPLIT: the watching thread did not start");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn smt(n: u32) -> Vec<(u32, u8, u8, u8)> {
        (0..n)
            .map(|i| (256 + i, 0, i as u8, (i / 2) as u8))
            .collect()
    }

    #[test]
    fn the_submit_core_is_the_v_cache_core_the_title_left() {
        let sets = smt(32);
        let frame: Vec<u32> = (256..272).collect();
        // The title as logged: 8 threads on 0xff, 11 on 0x1f00, 1 on 0x2000, 8 on 0x3fff.
        let mut title = [0u32; 64];
        for (mask, n) in [(0xffu64, 8), (0x1f00, 11), (0x2000, 1), (0x3fff, 8)] {
            for (lp, t) in title.iter_mut().enumerate() {
                if mask >> lp & 1 != 0 {
                    *t += n;
                }
            }
        }
        assert_eq!(submit_core(&sets, &frame, &title), vec![270, 271]);
        assert_eq!(submit_core(&sets, &frame, &[0; 64]), vec![270, 271]);
        let mut busy = [5u32; 64];
        busy[4] = 1;
        busy[5] = 0;
        assert_eq!(submit_core(&sets, &frame, &busy), vec![260, 261]);
        let second: Vec<u32> = (272..288).collect();
        assert_eq!(submit_core(&sets, &second, &title), vec![286, 287]);
        assert!(submit_core(&sets, &[], &title).is_empty());
    }

    #[test]
    fn sides_by_thread_name() {
        assert_eq!(side_of("victory-submit"), Some(Side::Submit));
        assert_eq!(side_of("victory-heap-sync"), Some(Side::Frame));
        for other in [
            "victory-pipelines-3",
            "dstorage",
            "victory-texstore",
            "victory-library-save",
            "victory-library-trim",
            "victory-shader-prefetch",
            "victory-translate-ahead",
            "victory-sweep",
            "victory-stale-audit",
        ] {
            assert_eq!(side_of(other), Some(Side::Other), "{other}");
        }
        for stays in [
            "title-record",
            "victory-texture-prepare",
            "victory-texback",
            "victory-relay",
            "thread",
        ] {
            assert_eq!(side_of(stays), None, "{stays}");
        }
    }

    /// On a machine with two dies of different L3 (the 9950X3D here): a registered thread goes to
    /// its die when the split goes on and gets its own selection back when it goes off.
    #[test]
    fn threads_are_placed_live_and_given_back() {
        let Some(l) = layout() else {
            return;
        };
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (back, seen) = std::sync::mpsc::channel::<Vec<u32>>();
        let worker = std::thread::spawn(move || {
            use windows_sys::Win32::System::Threading::GetCurrentThread;
            let own = [l.other[0]];
            // SAFETY: the calling thread's pseudo handle.
            let me = unsafe { GetCurrentThread() } as usize;
            assert!(set(me, &own));
            register("victory-heap-sync");
            for _ in 0..3 {
                wait.recv().unwrap();
                back.send(selected(me)).unwrap();
            }
            set(me, &[]);
        });
        go.send(()).unwrap();
        assert_eq!(seen.recv().unwrap(), vec![l.other[0]]);
        apply(true);
        go.send(()).unwrap();
        assert_eq!(seen.recv().unwrap(), l.frame);
        apply(false);
        go.send(()).unwrap();
        assert_eq!(seen.recv().unwrap(), vec![l.other[0]]);
        worker.join().unwrap();
    }
}
