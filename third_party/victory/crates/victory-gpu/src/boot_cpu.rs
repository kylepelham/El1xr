//! `VICTORY_BOOT_CPU=1` (#26, diag, with `VICTORY_BOOT_PROF=1`): each `boot prof: second` line
//! ends with the CPU time every thread of the process used in that second, in three sets: ours
//! (threads named `victory*`), the title's (threads it placed, `crate::title_threads`), and the
//! rest (the title's unplaced threads, the driver's, the system's), plus the five busiest threads.
//!
//! Why: in the diner base boot (`train_b5aa/01_g0`, `08_g0h`) seconds 6-11 of the loading screen
//! have none of our phases busy, DirectStorage 0.8-1.4 of 32 workers busy, and nothing in the log
//! says whether the title is computing there or waiting. One snapshot of the thread list and one
//! `GetThreadTimes` per thread a second, only while boot prof lines are written.

use std::collections::HashMap;
use std::sync::Mutex;

/// Off: nothing is read.
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_BOOT_CPU").is_some_and(|v| v == "1"))
}

/// Which set a thread is in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Set {
    Ours,
    Title,
    Other,
}

pub(crate) fn set_of(name: &str, placed: bool) -> Set {
    if name.starts_with("victory") {
        Set::Ours
    } else if placed {
        Set::Title
    } else {
        Set::Other
    }
}

/// One thread's CPU in the second: id, name, set, microseconds.
pub(crate) type Used = (u32, String, Set, u64);

/// The line's end from the threads' use in the second.
pub(crate) fn suffix(used: &[Used]) -> String {
    let mut sums = [0u64; 3];
    let mut busy = [0u32; 3];
    for (_, _, set, us) in used {
        let i = *set as usize;
        sums[i] += us;
        if *us >= 100_000 {
            busy[i] += 1;
        }
    }
    let mut top: Vec<&Used> = used.iter().filter(|u| u.3 >= 1_000).collect();
    top.sort_by(|a, b| b.3.cmp(&a.3).then(a.0.cmp(&b.0)));
    let top: Vec<String> = top
        .iter()
        .take(5)
        .map(|(id, name, set, us)| {
            let who = match set {
                Set::Ours => "ours",
                Set::Title => "title",
                Set::Other => "other",
            };
            let name = if name.is_empty() { "-" } else { name.as_str() };
            format!("{id} {name} ({who}) {:.0}", *us as f64 / 1e3)
        })
        .collect();
    format!(
        "; CPU in the second (VICTORY_BOOT_CPU=1, ms): ours {:.0} ({} threads over 100), title {:.0} ({}), other {:.0} ({}); busiest {}",
        sums[0] as f64 / 1e3,
        busy[0],
        sums[1] as f64 / 1e3,
        busy[1],
        sums[2] as f64 / 1e3,
        busy[2],
        if top.is_empty() {
            "none".to_string()
        } else {
            top.join(", ")
        }
    )
}

/// Each thread's total CPU (100 ns units) at the last read.
static LAST: Mutex<Option<HashMap<u32, u64>>> = Mutex::new(None);

/// The threads' CPU since the last call (the first call only sets the start).
#[cfg(windows)]
pub(crate) fn take() -> Vec<Used> {
    take_from(&LAST)
}

/// [`take`] since the last call with `last` (`crate::thread_top` keeps its own).
#[cfg(windows)]
pub(crate) fn take_from(last: &Mutex<Option<HashMap<u32, u64>>>) -> Vec<Used> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, GetThreadDescription, GetThreadTimes, OpenThread,
        THREAD_QUERY_LIMITED_INFORMATION,
    };

    let placed: std::collections::HashSet<u32> =
        crate::title_threads::placed_ids().into_iter().collect();
    let pid = unsafe { GetCurrentProcessId() };
    let mut now: HashMap<u32, u64> = HashMap::new();
    let mut names: HashMap<u32, String> = HashMap::new();
    // SAFETY: a snapshot handle of ours, walked with a sized entry and closed after.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap == INVALID_HANDLE_VALUE {
            return Vec::new();
        }
        let mut e: THREADENTRY32 = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut ok = Thread32First(snap, &mut e) != 0;
        while ok {
            if e.th32OwnerProcessID == pid {
                let h = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, e.th32ThreadID);
                if !h.is_null() {
                    let zero = FILETIME {
                        dwLowDateTime: 0,
                        dwHighDateTime: 0,
                    };
                    let (mut c, mut x, mut k, mut u) = (zero, zero, zero, zero);
                    if GetThreadTimes(h, &mut c, &mut x, &mut k, &mut u) != 0 {
                        let t = |f: FILETIME| {
                            (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime)
                        };
                        now.insert(e.th32ThreadID, t(k) + t(u));
                        let mut p: windows_sys::core::PWSTR = std::ptr::null_mut();
                        if GetThreadDescription(h, &mut p) >= 0 && !p.is_null() {
                            let mut n = 0;
                            while *p.add(n) != 0 {
                                n += 1;
                            }
                            names.insert(
                                e.th32ThreadID,
                                String::from_utf16_lossy(std::slice::from_raw_parts(p, n)),
                            );
                            windows_sys::Win32::Foundation::LocalFree(p.cast());
                        }
                    }
                    CloseHandle(h);
                }
            }
            ok = Thread32Next(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
    let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
    let used = last.as_ref().map_or_else(Vec::new, |before| {
        now.iter()
            .map(|(&id, &t)| {
                let name = names.remove(&id).unwrap_or_default();
                let set = set_of(&name, placed.contains(&id));
                (
                    id,
                    name,
                    set,
                    t.saturating_sub(before.get(&id).copied().unwrap_or(0)) / 10,
                )
            })
            .collect()
    });
    *last = Some(now);
    used
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threads_are_set_by_name_then_placement() {
        assert_eq!(set_of("victory-send", true), Set::Ours);
        assert_eq!(set_of("", true), Set::Title);
        assert_eq!(set_of("", false), Set::Other);
        assert_eq!(set_of("RenderThread", false), Set::Other);
    }

    #[test]
    fn the_line_sums_sets_and_names_the_busiest() {
        let used = vec![
            (1, "victory-send".to_string(), Set::Ours, 250_000),
            (2, String::new(), Set::Title, 900_000),
            (3, String::new(), Set::Title, 50_000),
            (4, "nv".to_string(), Set::Other, 120_000),
            (5, String::new(), Set::Other, 500),
        ];
        assert_eq!(
            suffix(&used),
            "; CPU in the second (VICTORY_BOOT_CPU=1, ms): ours 250 (1 threads over 100), title 950 (1), other 120 (1); \
             busiest 2 - (title) 900, 1 victory-send (ours) 250, 4 nv (other) 120, 3 - (title) 50"
        );
        assert!(suffix(&[]).ends_with("busiest none"));
    }

    #[cfg(windows)]
    #[test]
    fn this_process_threads_are_read() {
        let _ = take();
        let spin = std::time::Instant::now();
        while spin.elapsed() < std::time::Duration::from_millis(30) {
            std::hint::black_box(0u64);
        }
        let used = take();
        let me = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
        assert!(used.iter().any(|u| u.0 == me), "this thread is listed");
    }
}
