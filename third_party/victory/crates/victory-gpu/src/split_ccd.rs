//! (cpuhot, #469) `VICTORY_SPLIT_CCD` (live; off by default): on a processor
//! of two last-level caches (two CCDs of a Ryzen), each of the process's
//! threads is placed by its name, looked at again every second:
//! - `1`: the layer's (`victory-*`, DirectStorage's `dstorage*`) on the CCD
//!   without processor 0, the title's (no name, or `title-main`) on processor
//!   0's CCD; the runtime's background compiles (`D3D ... Background ...`)
//!   are left as they are.
//! - `layer`: only the layer's are placed; every other thread is left as it is.
//! - `0`/unset: threads this placed are free again (no sets of their own).
//!
//! The title pins its threads by processor number (`SetThreadGroupAffinity`,
//! logged by [`crate::title_threads`]: on this 9950X3D the first sixteen,
//! processor 0's CCD), and a hard affinity wins over selected CPU sets, so
//! only the layer's threads can be moved off the title's cores; the layer's
//! ~70 threads otherwise share the title's cores (SMT) and its L3.
//! `VICTORY_OWN_CPUS=auto` moves threads with no sets of their own through
//! the process default; this names them, so threads that set sets of their
//! own (`VICTORY_CACHE_CORES`, `VICTORY_LANE_CORE`) and the title's unpinned
//! ones are placed too. Nothing is done while `VICTORY_CCD_PLACE` places
//! the process.
//!
//! Ported from trustno1-coder/VIctory-NVIDIA PR #3513 (autogenes-sudo,
//! `VICTORY_SPLIT_CCD`; there only on two like CCDs of six cores or more,
//! measured -3.7 ms ± 0.6 a frame on a 5900X); here any two caches (also a
//! V-Cache part), a `layer` mode, and live.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use victory_core::settings::Live;

/// 0 off, 1 both, 2 the layer's only.
fn parse(v: Option<&str>) -> u64 {
    match v.map(str::trim) {
        Some("1") => 1,
        Some("layer") | Some("2") => 2,
        _ => 0,
    }
}

static MODE: Live = Live::new("VICTORY_SPLIT_CCD", parse);

/// Whose a thread is, by its name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Owner {
    Layer,
    Compiles,
    Title,
}

fn owner_of(name: &str) -> Owner {
    if name.starts_with("D3D") && name.to_lowercase().contains("background") {
        Owner::Compiles
    } else if name.starts_with("victory") || name.starts_with("dstorage") {
        Owner::Layer
    } else {
        Owner::Title
    }
}

/// The set ids of processor 0's cache (the title's) and of the others (the
/// layer's), where there are two caches or more; `None` elsewhere.
fn halves(all: &[crate::cores::CpuRecord]) -> Option<(Vec<u32>, Vec<u32>)> {
    let first = all.iter().find(|c| c.logical == 0)?.cache;
    let (title, layer): (Vec<_>, Vec<_>) = all.iter().partition(|c| c.cache == first);
    let ids = |v: Vec<&crate::cores::CpuRecord>| v.into_iter().map(|c| c.id).collect::<Vec<u32>>();
    (!title.is_empty() && !layer.is_empty()).then(|| (ids(title), ids(layer)))
}

/// What the sets of a thread of `owner` are to be in `mode`: `None` leave
/// it, `Some(None)` free, `Some(Some(sets))` those.
fn place(mode: u64, owner: Owner) -> Option<Option<bool>> {
    match (mode, owner) {
        (_, Owner::Compiles) => None,
        (0, _) => Some(None),
        (1, Owner::Title) => Some(Some(true)),
        (2, Owner::Title) => Some(None),
        (_, Owner::Layer) => Some(Some(false)),
        _ => None,
    }
}

/// Threads placed in the last pass: the title's, the layer's (for the line).
static PLACED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// At every submission (one live load): starts the watcher the first time
/// the switch is on.
pub(crate) fn settle() {
    static STARTED: Mutex<bool> = Mutex::new(false);
    if MODE.get() == 0 {
        return;
    }
    let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
    if *started {
        return;
    }
    *started = true;
    if crate::ccd_place::is_placed() {
        tracing::warn!("VICTORY_SPLIT_CCD ignored while VICTORY_CCD_PLACE places the process");
        return;
    }
    let Some((title, layer)) = halves(&crate::cores::cpu_records()) else {
        tracing::info!(
            "VICTORY_SPLIT_CCD: one last-level cache here; threads are left as they are"
        );
        return;
    };
    let watch = std::thread::Builder::new()
        .name("victory-ccd".to_owned())
        .spawn(move || watch(&title, &layer));
    if let Err(error) = watch {
        tracing::warn!(%error, "VICTORY_SPLIT_CCD: no watcher, threads are left as they are");
    }
}

fn watch(title: &[u32], layer: &[u32]) {
    use windows_sys::Win32::System::Threading::SetThreadSelectedCpuSets;
    // Threads this set sets on (by id), to free them when the switch goes off.
    let mut ours: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let mut was = u64::MAX;
    loop {
        let mode = MODE.get();
        let (mut t, mut l) = (0u64, 0u64);
        for_threads(|thread, id, name| {
            let owner = owner_of(name);
            let Some(to) = place(mode, owner) else {
                return;
            };
            let to: &[u32] = match to {
                Some(true) => title,
                Some(false) => layer,
                // Only threads this placed are freed.
                None if ours.remove(&id) => &[],
                None => return,
            };
            // SAFETY: a thread handle of this process opened with set rights; no sets: any processor.
            let done =
                unsafe { SetThreadSelectedCpuSets(thread, to.as_ptr(), to.len() as u32) } != 0;
            if done && !to.is_empty() {
                ours.insert(id);
                if owner == Owner::Title {
                    t += 1;
                } else {
                    l += 1;
                }
            }
        });
        PLACED[0].store(t, Relaxed);
        PLACED[1].store(l, Relaxed);
        if was != mode {
            tracing::info!(
                mode,
                title_threads = t,
                layer_threads = l,
                title_sets = title.len(),
                layer_sets = layer.len(),
                "VICTORY_SPLIT_CCD: threads placed by name (1: the title's on processor 0's CCD and the layer's on the other; 2: the layer's only; 0: freed)"
            );
            was = mode;
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

/// Calls `f` with a handle (query and set rights), the id and the name of
/// each of this process's threads.
fn for_threads(mut f: impl FnMut(windows_sys::Win32::Foundation::HANDLE, u32, &str)) {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, GetThreadDescription, OpenThread, THREAD_QUERY_LIMITED_INFORMATION,
        THREAD_SET_LIMITED_INFORMATION,
    };
    // SAFETY: a snapshot of our own process, walked with a sized entry;
    // handles opened here are closed, names freed as asked.
    unsafe {
        let own = GetCurrentProcessId();
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return;
        }
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut more = Thread32First(snapshot, &mut entry) != 0;
        while more {
            let thread = if entry.th32OwnerProcessID == own {
                OpenThread(
                    THREAD_QUERY_LIMITED_INFORMATION | THREAD_SET_LIMITED_INFORMATION,
                    0,
                    entry.th32ThreadID,
                )
            } else {
                std::ptr::null_mut()
            };
            if !thread.is_null() {
                let mut name = std::ptr::null_mut();
                let text = if GetThreadDescription(thread, &mut name) >= 0 && !name.is_null() {
                    let len = (0..).take_while(|&i| *name.add(i) != 0).count();
                    let text = String::from_utf16_lossy(std::slice::from_raw_parts(name, len));
                    LocalFree(name.cast());
                    text
                } else {
                    String::new()
                };
                f(thread, entry.th32ThreadID, &text);
                CloseHandle(thread);
            }
            more = Thread32Next(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
}

/// The 10 s line's part: threads placed in the last pass.
pub(crate) fn log() {
    let mode = MODE.get();
    if mode == 0 && PLACED[1].load(Relaxed) == 0 {
        return;
    }
    tracing::info!(
        "VICTORY_SPLIT_CCD={mode}: {} title threads on processor 0's CCD, {} layer threads on the other",
        PLACED[0].load(Relaxed),
        PLACED[1].load(Relaxed)
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cores::CpuRecord;

    fn rec(id: u32, logical: u8, cache: u8) -> CpuRecord {
        CpuRecord {
            id,
            class: 0,
            core: logical / 2,
            logical,
            cache,
        }
    }

    #[test]
    fn processor_0_s_cache_is_the_title_s_and_the_rest_the_layer_s() {
        // 9950X3D: logical 0-15 on the V-Cache CCD, 16-31 on the other.
        let all: Vec<_> = (0..32u8)
            .map(|lp| rec(256 + u32::from(lp), lp, lp / 16))
            .collect();
        let (title, layer) = halves(&all).expect("two caches");
        assert_eq!(title, (256..272).collect::<Vec<u32>>());
        assert_eq!(layer, (272..288).collect::<Vec<u32>>());
        let one: Vec<_> = (0..16u8).map(|lp| rec(u32::from(lp), lp, 0)).collect();
        assert!(halves(&one).is_none());
    }

    #[test]
    fn threads_are_placed_by_name_and_mode() {
        assert_eq!(owner_of("victory-submit"), Owner::Layer);
        assert_eq!(owner_of("dstorage 22"), Owner::Layer);
        assert_eq!(owner_of("D3D Background Thread 2"), Owner::Compiles);
        assert_eq!(owner_of(""), Owner::Title);
        assert_eq!(owner_of("title-main"), Owner::Title);
        assert_eq!(place(1, Owner::Title), Some(Some(true)));
        assert_eq!(place(1, Owner::Layer), Some(Some(false)));
        assert_eq!(place(2, Owner::Layer), Some(Some(false)));
        assert_eq!(place(2, Owner::Title), Some(None));
        assert_eq!(place(0, Owner::Layer), Some(None));
        assert_eq!(place(1, Owner::Compiles), None);
        assert_eq!(parse(Some("layer")), 2);
        assert_eq!(parse(Some("1")), 1);
        assert_eq!(parse(None), 0);
    }
}
