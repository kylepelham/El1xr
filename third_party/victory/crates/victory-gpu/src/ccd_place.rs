//! Topology-aware dual-CCD V-Cache placement (`VICTORY_CCD_PLACE`, off by
//! default; ported from trustno1-coder/VIctory-NVIDIA PR #1093 by Bazovsky,
//! GPL-3.0-or-later).
//!
//! On a dual-CCD 3D V-Cache processor (such as Ryzen 9 9950X3D: 16 logical
//! processors on 96 MiB CCD0, 16 on 32 MiB CCD1):
//! - sets the process default CPU sets (`SetProcessDefaultCpuSets`) to CCD0
//!   (3D V-Cache), keeping the title and frame-critical threads on V-Cache;
//! - carves one dedicated physical V-Cache core (both SMT siblings excluded
//!   from the process default) for `victory-submit` at `THREAD_PRIORITY_HIGHEST`
//!   (`VICTORY_CCD_PLACE=1`; `share` shares all V-Cache cores; `ccd1` carves
//!   a core on the frequency CCD instead);
//! - offloads `victory-pipelines`, `dstorage` (capped to CCD1's logical
//!   processors unless `VICTORY_DSTORAGE_WORKERS` overrides it), and the
//!   runtime's `"D3D Background Thread"`s to CCD1.
//!
//! `VICTORY_CCD_PLACE=split` places threads one by one instead and leaves the process default
//! alone (batch 6: the default on CCD0 minus a carved core squeezed heap-sync, texture-prepare and
//! every unnamed thread onto 7 cores beside the title's 34 threads pinned to `0x3fff`, and the
//! carved core 0 lay inside the title's own mask):
//! - `victory-submit` gets the V-Cache core the title pinned the fewest threads to (on the
//!   9950X3D core 7, LPs 14-15, outside the title's `0x3fff`), both its logical processors, at
//!   its own priority; chosen again when the title pins threads after the submit thread started;
//! - `victory-heap-sync` gets the whole V-Cache CCD;
//! - pipeline makers, DirectStorage, the D3D background threads, the texture store, library
//!   save/trim, shader prefetch, translate-ahead, sweep and stale audit go to the other CCD;
//! - the title's threads, the relay, the texture prepare and copy-back helpers stay where the
//!   title and the scheduler put them.
//!
//! Falls back gracefully (no-op) on single-CCD, symmetric dual-CCD, fewer than
//! 16 V-Cache logical processors, or hybrid P/E-core processors, or when the
//! process was started with a restricted affinity mask. When active, takes
//! precedence over `VICTORY_CACHE_CORES`, `VICTORY_LANE_CORE`,
//! `VICTORY_VCACHE_PIN`, and `VICTORY_OWN_CPUS` so none of them fight over
//! process default or thread CPU sets.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

/// Placement mode selected by `VICTORY_CCD_PLACE`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Mode {
    /// Default: disabled.
    Off,
    /// Process default on V-Cache CCD minus one physical core carved for
    /// `victory-submit`; background workers on the frequency CCD.
    VcacheCore,
    /// Process default on all V-Cache CCD cores (no carved submit core);
    /// background workers on the frequency CCD.
    Share,
    /// Process default on V-Cache CCD; one physical core carved on the
    /// frequency CCD for `victory-submit`; background workers on the
    /// remaining frequency CCD cores.
    OtherCore,
    /// Process default untouched; named threads placed one by one (module doc).
    Split,
}

/// Parses `VICTORY_CCD_PLACE` (`0`/unset = off, `1`/`vcache` = dedicated
/// V-Cache core for submit, `share` = shared V-Cache cores, `ccd1`/`other` =
/// dedicated frequency-CCD core for submit).
pub(crate) fn parse_mode(value: Option<&str>) -> Mode {
    match value.map(str::trim) {
        Some("1") | Some("vcache") => Mode::VcacheCore,
        Some("share") => Mode::Share,
        Some("ccd1") | Some("other") => Mode::OtherCore,
        Some("split") => Mode::Split,
        _ => Mode::Off,
    }
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| parse_mode(std::env::var("VICTORY_CCD_PLACE").ok().as_deref()))
}

/// Resolved dual-CCD placement plan (pure data, tested without OS calls).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Plan {
    /// Default CPU set ids given to the process (`SetProcessDefaultCpuSets`).
    pub(crate) process_sets: Vec<u32>,
    /// CPU set ids for offloaded background workers (`victory-pipelines`,
    /// `dstorage`, `D3D Background Thread`, `victory-cores`).
    pub(crate) background_sets: Vec<u32>,
    /// Dedicated primary CPU set id carved for `victory-submit`, if any.
    pub(crate) submit_set: Option<u32>,
    /// The V-Cache CCD's CPU set ids (`split`: heap-sync's, and where the submit core is chosen).
    pub(crate) frame_sets: Vec<u32>,
}

/// Group 0's processor sets as `(id, efficiency_class, logical_index, core_index)`.
fn cpu_sets() -> Vec<(u32, u8, u8, u8)> {
    crate::cores::cpu_records()
        .into_iter()
        .map(|r| (r.id, r.class, r.logical, r.core))
        .collect()
}

/// Group 0's last-level caches: `(logical_processor_mask, size_in_bytes)`.
fn last_level_caches() -> Vec<(usize, u32)> {
    use windows_sys::Win32::System::SystemInformation::{
        CACHE_RELATIONSHIP, GetLogicalProcessorInformationEx, RelationCache,
        SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };
    let mut bytes = 0u32;
    // SAFETY: a size query, then the call into a buffer of that size.
    unsafe {
        GetLogicalProcessorInformationEx(RelationCache, std::ptr::null_mut(), &mut bytes);
    }
    let mut buffer = vec![0u64; (bytes as usize).div_ceil(8).max(1)];
    // SAFETY: as above; the buffer holds `bytes` bytes, aligned for the records.
    let ok = unsafe {
        GetLogicalProcessorInformationEx(RelationCache, buffer.as_mut_ptr().cast(), &mut bytes)
    };
    let (start, bytes) = (buffer.as_ptr().cast::<u8>(), bytes as usize);
    let body = std::mem::offset_of!(SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX, Anonymous);
    let mut caches: Vec<(u8, usize, u32)> = Vec::new();
    let mut at = 0usize;
    while ok != 0 && at + body <= bytes {
        // SAFETY: a record's relationship and size, inside the buffer.
        let (relationship, size) = unsafe {
            (
                start.add(at).cast::<i32>().read_unaligned(),
                start.add(at + 4).cast::<u32>().read_unaligned() as usize,
            )
        };
        if size == 0 || at + size > bytes {
            break;
        }
        if relationship == RelationCache && size >= body + size_of::<CACHE_RELATIONSHIP>() {
            // SAFETY: a cache record whole inside the buffer; its first group mask.
            let (cache, mask) = unsafe {
                let cache = start
                    .add(at + body)
                    .cast::<CACHE_RELATIONSHIP>()
                    .read_unaligned();
                (cache, cache.Anonymous.GroupMask)
            };
            if mask.Group == 0 {
                caches.push((cache.Level, mask.Mask, cache.CacheSize));
            }
        }
        at += size;
    }
    let last = caches.iter().map(|c| c.0).max().unwrap_or(0);
    caches
        .into_iter()
        .filter(|c| c.0 == last)
        .map(|c| (c.1, c.2))
        .collect()
}

/// The sets `(id, logical_index)` under the largest last-level cache, if
/// others have a smaller one (empty when all caches are equal or unknown).
pub(crate) fn big_cache_of(sets: &[(u32, u8)], caches: &[(usize, u32)]) -> Vec<u32> {
    let most = caches.iter().map(|c| c.1).max().unwrap_or(0);
    if most == 0 {
        return Vec::new();
    }
    let under = caches
        .iter()
        .filter(|c| c.1 == most)
        .fold(0usize, |all, c| all | c.0);
    let big: Vec<u32> = sets
        .iter()
        .filter(|s| u32::from(s.1) < usize::BITS && (under >> s.1) & 1 != 0)
        .map(|s| s.0)
        .collect();
    if big.len() == sets.len() {
        Vec::new()
    } else {
        big
    }
}

/// Splits `sets` `(id, class, logical, core)` into `(big_cache, rest)` when
/// all cores share one efficiency class and the largest-L3 half has at least
/// 16 logical processors and at least as many as the rest (3D V-Cache CCD).
pub(crate) fn split(
    sets: &[(u32, u8, u8, u8)],
    caches: &[(usize, u32)],
) -> Option<(Vec<u32>, Vec<u32>)> {
    let classes: Vec<(u32, u8, u8)> = sets.iter().map(|s| (s.0, s.1, s.3)).collect();
    if !crate::cores::fast_by_class(&classes).is_empty() {
        return None;
    }
    let places: Vec<(u32, u8)> = sets.iter().map(|s| (s.0, s.2)).collect();
    let big = big_cache_of(&places, caches);
    let rest: Vec<u32> = places
        .iter()
        .map(|p| p.0)
        .filter(|id| !big.contains(id))
        .collect();
    (!rest.is_empty() && big.len() >= 16 && big.len() >= rest.len()).then_some((big, rest))
}

/// Carves one dedicated physical core (its primary logical processor's CPU set
/// id) out of `group`, removing all SMT siblings of that physical core from
/// the returned remainder.
pub(crate) fn carve_core(sets: &[(u32, u8, u8, u8)], group: &[u32]) -> Option<(u32, Vec<u32>)> {
    let &(primary_id, _, _, core_idx) = sets.iter().find(|s| group.contains(&s.0))?;
    let others: Vec<u32> = sets
        .iter()
        .filter(|s| group.contains(&s.0) && s.3 != core_idx)
        .map(|s| s.0)
        .collect();
    (!others.is_empty()).then_some((primary_id, others))
}

/// Computes the dual-CCD placement plan for `sets`, `caches`, and `mode`.
pub(crate) fn plan(
    sets: &[(u32, u8, u8, u8)],
    caches: &[(usize, u32)],
    mode: Mode,
) -> Option<Plan> {
    if mode == Mode::Off {
        return None;
    }
    let (big, rest) = split(sets, caches)?;
    match mode {
        Mode::Off => None,
        Mode::VcacheCore => match carve_core(sets, &big) {
            Some((id, others)) => Some(Plan {
                process_sets: others,
                background_sets: rest,
                submit_set: Some(id),
                frame_sets: big,
            }),
            None => Some(Plan {
                process_sets: big.clone(),
                background_sets: rest,
                submit_set: None,
                frame_sets: big,
            }),
        },
        Mode::Share => Some(Plan {
            process_sets: big.clone(),
            background_sets: rest,
            submit_set: None,
            frame_sets: big,
        }),
        Mode::OtherCore => match carve_core(sets, &rest) {
            Some((id, others)) => Some(Plan {
                process_sets: big.clone(),
                background_sets: others,
                submit_set: Some(id),
                frame_sets: big,
            }),
            None => Some(Plan {
                process_sets: big.clone(),
                background_sets: rest,
                submit_set: None,
                frame_sets: big,
            }),
        },
        Mode::Split => Some(Plan {
            process_sets: Vec::new(),
            background_sets: rest,
            submit_set: None,
            frame_sets: big,
        }),
    }
}

/// `split`: the CPU set ids of the physical core in `frame` whose logical processors the title's
/// pinned threads cover least (`title`: per logical processor, how many of its pinned threads may
/// run there); ties go to the highest core (core 0 takes the system's interrupts).
pub(crate) fn submit_core(sets: &[(u32, u8, u8, u8)], frame: &[u32], title: &[u32; 64]) -> Vec<u32> {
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

/// `split`: whether a thread placed through [`crate::topology`] by `what` goes to the V-Cache CCD
/// (`Some(true)`), the other one (`Some(false)`), or stays where it is (`None`).
pub(crate) fn split_side(what: &str) -> Option<bool> {
    const OTHER: [&str; 10] = [
        "victory-pipelines",
        "dstorage",
        "victory-texstore",
        "victory-library-save",
        "victory-library-trim",
        "victory-shader-prefetch",
        "victory-translate-ahead",
        "victory-sweep",
        "victory-stale-audit",
        "victory-cores",
    ];
    if what == "victory-heap-sync" {
        Some(true)
    } else if OTHER.iter().any(|o| what.starts_with(o)) {
        Some(false)
    } else {
        None
    }
}

/// Whether [`place_process`] placed this process on its V-Cache CCD.
static PLACED: AtomicBool = AtomicBool::new(false);
/// Reserved CPU set id for `victory-submit` when a dedicated core was carved.
static SUBMIT_SET: AtomicU32 = AtomicU32::new(0);
/// Applied placement plan, once [`place_process`] succeeds.
static APPLIED: OnceLock<Plan> = OnceLock::new();

/// Whether dual-CCD V-Cache placement is active for this process.
pub(crate) fn is_placed() -> bool {
    PLACED.load(Ordering::Acquire)
}

/// Places the process on its V-Cache CCD when `VICTORY_CCD_PLACE` is enabled
/// (`1`, `share`, or `ccd1`) and the CPU is a qualifying dual-CCD V-Cache part.
/// Called once at title startup (`victory_hle::runtime::use_console_timers`).
pub(crate) fn place_process() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessAffinityMask, SetProcessDefaultCpuSets,
    };
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let m = mode();
        if m == Mode::Off {
            return;
        }
        let sets = cpu_sets();
        let caches = last_level_caches();
        let Some(p) = plan(&sets, &caches, m) else {
            tracing::info!(
                mode = ?m,
                processors = sets.len(),
                "VICTORY_CCD_PLACE: no qualifying dual-CCD V-Cache topology (>=16 logical processors on larger L3, uniform class): process not placed"
            );
            return;
        };
        let lps = sets
            .iter()
            .filter(|s| p.process_sets.contains(&s.0))
            .fold(0usize, |mask, s| mask | (1usize << s.2));
        let every = sets
            .iter()
            .fold(0usize, |mask, s| mask | (1usize << s.2));
        let on = format!("{lps:#x}");
        let (mut ours, mut all) = (0usize, 0usize);
        // SAFETY: queries this process's own affinity masks.
        if unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut ours, &mut all) } != 0
            && (ours & every) != every
        {
            tracing::warn!(
                on,
                mask = %format!("{ours:#x}"),
                "VICTORY_CCD_PLACE: process started with a restricted affinity mask: not placed"
            );
            return;
        }
        // SAFETY: our own process and a slice of valid system CPU set ids.
        let refused = m != Mode::Split
            && unsafe {
                SetProcessDefaultCpuSets(
                    GetCurrentProcess(),
                    p.process_sets.as_ptr(),
                    p.process_sets.len() as u32,
                )
            } == 0;
        if refused {
            tracing::warn!(
                error = %std::io::Error::last_os_error(),
                "VICTORY_CCD_PLACE: SetProcessDefaultCpuSets refused"
            );
            return;
        }
        let others = p.background_sets.len();
        let carved = p.submit_set;
        let frame = p.frame_sets.len();
        let _ = APPLIED.set(p);
        if let Some(id) = carved {
            SUBMIT_SET.store(id, Ordering::Release);
        }
        PLACED.store(true, Ordering::Release);
        if m == Mode::Split {
            tracing::info!(
                frame,
                others,
                "VICTORY_CCD_PLACE=split: process default untouched; heap-sync on the V-Cache CCD, victory-submit on the core the title pinned least, pipeline makers, DirectStorage, D3D background compiles and bulk workers on the other CCD"
            );
        } else {
            tracing::info!(
            on,
            others,
            mode = ?m,
            submit_set = carved.unwrap_or(0),
            "VICTORY_CCD_PLACE: process placed on V-Cache CCD; pipeline makers, DirectStorage and D3D background compiles offloaded to the other CCD"
        );
        }
        let watch = std::thread::Builder::new()
            .name("victory-cores".to_owned())
            .spawn(|| {
                keep_off_the_frames_cores("victory-cores");
                loop {
                    keep_runtime_compiles_off_the_frames_cores();
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
            });
        if let Err(error) = watch {
            tracing::warn!(%error, "VICTORY_CCD_PLACE: D3D background watcher thread failed to start");
        }
    });
}

/// Moves the runtime's `"D3D Background Thread"`s (driver shader recompiles)
/// onto the frequency CCD so they do not inherit the process's V-Cache default.
fn keep_runtime_compiles_off_the_frames_cores() {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, GetThreadDescription, OpenThread, SetThreadSelectedCpuSets,
        THREAD_QUERY_LIMITED_INFORMATION, THREAD_SET_LIMITED_INFORMATION,
    };
    static MOVED: AtomicUsize = AtomicUsize::new(0);
    let Some(p) = APPLIED.get().filter(|_| is_placed()) else {
        return;
    };
    let rest = &p.background_sets;
    let mut moved = 0usize;
    // SAFETY: walks a snapshot of our own process's threads; handles are closed
    // and descriptions freed via LocalFree.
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
                if GetThreadDescription(thread, &mut name) >= 0 && !name.is_null() {
                    let len = (0..).take_while(|&i| *name.add(i) != 0).count();
                    let text = String::from_utf16_lossy(std::slice::from_raw_parts(name, len));
                    LocalFree(name.cast());
                    if is_d3d_background_thread(&text) {
                        moved += usize::from(
                            SetThreadSelectedCpuSets(thread, rest.as_ptr(), rest.len() as u32) != 0,
                        );
                    }
                }
                CloseHandle(thread);
            }
            more = Thread32Next(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    if moved > MOVED.swap(moved, Ordering::Relaxed) {
        tracing::info!(
            threads = moved,
            "VICTORY_CCD_PLACE: runtime D3D background compile threads moved off V-Cache CCD"
        );
    }
}

fn is_d3d_background_thread(name: &str) -> bool {
    name.starts_with("D3D") && name.to_lowercase().contains("background")
}

/// Offloads the calling thread (`victory-pipelines`, `dstorage`, `victory-cores`)
/// to the frequency CCD when `VICTORY_CCD_PLACE` placed the process.
pub(crate) fn keep_off_the_frames_cores(what: &str) {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadSelectedCpuSets};
    let Some(p) = APPLIED.get().filter(|_| is_placed()) else {
        return;
    };
    let rest = &p.background_sets;
    // SAFETY: our own thread and valid system CPU set ids.
    if unsafe { SetThreadSelectedCpuSets(GetCurrentThread(), rest.as_ptr(), rest.len() as u32) }
        == 0
    {
        tracing::warn!(
            what,
            error = %std::io::Error::last_os_error(),
            "VICTORY_CCD_PLACE: could not keep thread off V-Cache cores"
        );
    }
}

/// Logical processors available on the offloaded CCD when placed, else all
/// system logical processors (used as the default DirectStorage worker count).
pub(crate) fn off_the_frames_cores() -> usize {
    APPLIED.get().filter(|_| is_placed()).map_or_else(
        || std::thread::available_parallelism().map_or(4, |n| n.get()),
        |p| p.background_sets.len(),
    )
}

/// Places the single submitting thread (`victory-submit`) on its carved
/// dedicated physical core (when `VICTORY_CCD_PLACE=1` or `ccd1`) and raises
/// its priority to `THREAD_PRIORITY_HIGHEST`.
pub(crate) fn keep_submit_core(what: &str) {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, SetThreadSelectedCpuSets, THREAD_PRIORITY_HIGHEST,
    };
    if !is_placed() {
        return;
    }
    if mode() == Mode::Split {
        SPLIT_SUBMIT.with(|s| s.set(Some(u64::MAX)));
        settle_submit_core();
        return;
    }
    // SAFETY: sets our own thread's priority.
    let prio_ok = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) } != 0;
    let id = SUBMIT_SET.load(Ordering::Acquire);
    if id != 0 {
        let ids = [id];
        // SAFETY: our own thread and a valid system CPU set id.
        if unsafe { SetThreadSelectedCpuSets(GetCurrentThread(), ids.as_ptr(), 1) } != 0 {
            tracing::info!(
                what,
                set = id,
                priority = THREAD_PRIORITY_HIGHEST,
                prio_ok,
                "VICTORY_CCD_PLACE: submitting thread placed on dedicated physical core"
            );
        } else {
            tracing::warn!(
                what,
                error = %std::io::Error::last_os_error(),
                "VICTORY_CCD_PLACE: could not pin submitting thread to dedicated core"
            );
        }
    } else {
        tracing::info!(
            what,
            priority = THREAD_PRIORITY_HIGHEST,
            prio_ok,
            "VICTORY_CCD_PLACE: submitting thread raised to HIGHEST on shared V-Cache CCD"
        );
    }
}

thread_local! {
    /// `split`, on `victory-submit` only: the title's pinning generation its core was chosen at.
    static SPLIT_SUBMIT: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// `split`, at every submission: chooses `victory-submit`'s core again when the title pinned
/// threads since (it may pin after our submitting thread started). Nothing on other threads.
pub(crate) fn settle_submit_core() {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadSelectedCpuSets};
    let Some(seen) = SPLIT_SUBMIT.with(std::cell::Cell::get) else {
        return;
    };
    let now = crate::title_threads::pinned_generation();
    if seen == now {
        return;
    }
    SPLIT_SUBMIT.with(|s| s.set(Some(now)));
    let Some(p) = APPLIED.get() else {
        return;
    };
    let sets = cpu_sets();
    let title = crate::title_threads::pinned_per_processor();
    let core = submit_core(&sets, &p.frame_sets, &title);
    if core.is_empty() {
        return;
    }
    let lps = sets
        .iter()
        .filter(|s| core.contains(&s.0))
        .fold(0u64, |m, s| m | 1 << s.2);
    // SAFETY: our own thread and valid system CPU set ids.
    let ok = unsafe { SetThreadSelectedCpuSets(GetCurrentThread(), core.as_ptr(), core.len() as u32) } != 0;
    let covering: u32 = sets
        .iter()
        .filter(|s| core.contains(&s.0))
        .map(|s| title[usize::from(s.2)])
        .sum();
    tracing::info!(
        processors = %format!("{lps:#x}"),
        title_pinned_there = covering,
        title_pinned_union = %format!("{:#x}", crate::title_threads::pinned_summary(u64::MAX).2),
        ok,
        "VICTORY_CCD_PLACE=split: victory-submit on the V-Cache core the title pinned least"
    );
}

/// Whether `VICTORY_CCD_PLACE=split` placed this process.
pub(crate) fn split_active() -> bool {
    is_placed() && mode() == Mode::Split
}

/// `split`: places the calling thread (`what`, see [`split_side`]); whether it was split's to place.
pub(crate) fn place_split(what: &str) -> bool {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadSelectedCpuSets};
    if !split_active() {
        return false;
    }
    let Some(p) = APPLIED.get() else {
        return false;
    };
    if let Some(frame) = split_side(what) {
        let sets = if frame { &p.frame_sets } else { &p.background_sets };
        // SAFETY: our own thread and valid system CPU set ids.
        let ok = unsafe { SetThreadSelectedCpuSets(GetCurrentThread(), sets.as_ptr(), sets.len() as u32) } != 0;
        tracing::info!(what, frame, sets = sets.len(), ok, "VICTORY_CCD_PLACE=split: thread placed");
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u32 = 1 << 20;

    /// Builds `n` uniform-class logical processors, 2 SMT siblings per physical core.
    fn uniform_smt(n: u8) -> Vec<(u32, u8, u8, u8)> {
        (0..n).map(|i| (256 + u32::from(i), 0, i, i / 2)).collect()
    }

    /// Mask of bits `from..from+count`.
    fn bits(from: u8, count: u8) -> usize {
        ((1usize << count) - 1) << from
    }

    #[test]
    fn carve_core_handles_single_core_and_non_smt_groups() {
        // Single physical core with 2 SMT siblings: nothing left after carving -> None.
        let one_core = [(256, 0, 0, 0), (257, 0, 1, 0)];
        assert_eq!(carve_core(&one_core, &[256, 257]), None);

        // Non-SMT (1 thread per physical core): carving leaves N-1 sets.
        let no_smt: Vec<(u32, u8, u8, u8)> =
            (0..16).map(|i| (256 + u32::from(i), 0, i, i)).collect();
        let group: Vec<u32> = (256..272).collect();
        let (primary, others) = carve_core(&no_smt, &group).expect("non-SMT carve");
        assert_eq!(primary, 256);
        assert_eq!(others, (257..272).collect::<Vec<_>>());

        // Empty group -> None.
        assert_eq!(carve_core(&no_smt, &[]), None);
    }

    #[test]
    fn parses_modes_with_default_off() {
        assert_eq!(parse_mode(None), Mode::Off);
        assert_eq!(parse_mode(Some("")), Mode::Off);
        assert_eq!(parse_mode(Some("0")), Mode::Off);
        assert_eq!(parse_mode(Some("off")), Mode::Off);
        assert_eq!(parse_mode(Some("1")), Mode::VcacheCore);
        assert_eq!(parse_mode(Some(" 1 ")), Mode::VcacheCore);
        assert_eq!(parse_mode(Some("vcache")), Mode::VcacheCore);
        assert_eq!(parse_mode(Some("share")), Mode::Share);
        assert_eq!(parse_mode(Some("ccd1")), Mode::OtherCore);
        assert_eq!(parse_mode(Some("other")), Mode::OtherCore);
        assert_eq!(parse_mode(Some("split")), Mode::Split);
    }

    #[test]
    fn ryzen_9950x3d_16c_32t_splits_and_carves_dedicated_vcache_core() {
        // 9950X3D layout: CCD0 = LPs 0..16 (96 MiB L3), CCD1 = LPs 16..32 (32 MiB L3).
        let sets = uniform_smt(32);
        let caches = [(bits(0, 16), 96 * MB), (bits(16, 16), 32 * MB)];

        let p = plan(&sets, &caches, Mode::VcacheCore).expect("9950X3D must qualify");
        // Core 0 (LPs 0 and 1, set ids 256 and 257) carved: primary 256 for submit,
        // both SMT siblings excluded from process default (14 remaining on CCD0).
        assert_eq!(p.submit_set, Some(256));
        assert_eq!(p.process_sets.len(), 14);
        assert!(!p.process_sets.contains(&256));
        assert!(!p.process_sets.contains(&257));
        assert_eq!(p.process_sets, (258..272).collect::<Vec<_>>());
        assert_eq!(p.background_sets, (272..288).collect::<Vec<_>>());

        // Mode::Share keeps all 16 CCD0 sets in process default and carves none.
        let share = plan(&sets, &caches, Mode::Share).expect("share plan");
        assert_eq!(share.submit_set, None);
        assert_eq!(share.process_sets, (256..272).collect::<Vec<_>>());
        assert_eq!(share.background_sets, (272..288).collect::<Vec<_>>());

        // Mode::OtherCore puts process default on all 16 CCD0 sets, carves one
        // physical core on CCD1 (272 + sibling 273) for submit, and leaves 14 on CCD1 for bg.
        let other = plan(&sets, &caches, Mode::OtherCore).expect("other plan");
        assert_eq!(other.submit_set, Some(272));
        assert_eq!(other.process_sets, (256..272).collect::<Vec<_>>());
        assert_eq!(other.background_sets, (274..288).collect::<Vec<_>>());
        assert!(!other.background_sets.contains(&272));
        assert!(!other.background_sets.contains(&273));

        // Mode::Off produces no plan.
        assert_eq!(plan(&sets, &caches, Mode::Off), None);
    }

    #[test]
    fn vcache_on_second_ccd_is_detected_symmetrically() {
        let sets = uniform_smt(32);
        let caches = [(bits(0, 16), 32 * MB), (bits(16, 16), 96 * MB)];

        let p = plan(&sets, &caches, Mode::VcacheCore).expect("flipped 9950X3D");
        assert_eq!(p.submit_set, Some(272));
        assert_eq!(p.process_sets, (274..288).collect::<Vec<_>>());
        assert_eq!(p.background_sets, (256..272).collect::<Vec<_>>());
    }

    #[test]
    fn single_ccd_symmetric_and_small_topologies_fall_back_gracefully() {
        // Single-CCD 9800X3D / 7800X3D (16 LPs, one 96 MiB L3).
        let ccd1_only = uniform_smt(16);
        assert_eq!(
            split(&ccd1_only, &[(bits(0, 16), 96 * MB)]),
            None,
            "single CCD must not split"
        );

        // Dual-CCD symmetric 9950X (two 32 MiB L3 caches).
        let sym = uniform_smt(32);
        assert_eq!(
            split(&sym, &[(bits(0, 16), 32 * MB), (bits(16, 16), 32 * MB)]),
            None,
            "symmetric L3 must not split"
        );

        // 7900X3D (12 LPs on 96 MiB CCD0, 12 on 32 MiB CCD1): < 16 on V-Cache CCD.
        let r7900 = uniform_smt(24);
        assert_eq!(
            split(&r7900, &[(bits(0, 12), 96 * MB), (bits(12, 12), 32 * MB)]),
            None,
            "12-LP V-Cache CCD (<16) must not split"
        );

        // Asymmetric where larger L3 has fewer LPs than the rest (8 vs 24): rejected.
        assert_eq!(
            split(&sym, &[(bits(0, 8), 96 * MB), (bits(8, 24), 32 * MB)]),
            None
        );

        // Asymmetric where larger L3 has 16 LPs and smaller L3 has 8 LPs (e.g., 12c): qualifies.
        let asym_16_8 = uniform_smt(24);
        let (big, rest) = split(
            &asym_16_8,
            &[(bits(0, 16), 96 * MB), (bits(16, 8), 32 * MB)],
        )
        .expect("16 vs 8 asymmetric L3 qualifies");
        assert_eq!((big.len(), rest.len()), (16, 8));

        // Hybrid P/E-core Intel CPU (different efficiency classes): rejected even if L3 differs.
        let mut hybrid = uniform_smt(32);
        for s in &mut hybrid[16..] {
            s.1 = 1;
        }
        assert_eq!(
            split(&hybrid, &[(bits(0, 16), 96 * MB), (bits(16, 16), 32 * MB)]),
            None,
            "hybrid efficiency-class CPU must not split"
        );

        // Empty / unknown caches or sets: rejected cleanly.
        assert_eq!(split(&sym, &[]), None);
        assert_eq!(split(&[], &[(bits(0, 16), 96 * MB)]), None);
        assert_eq!(split(&sym, &[(bits(0, 16), 0), (bits(16, 16), 0)]), None);
    }

    #[test]
    fn split_leaves_the_process_default_and_takes_the_core_the_title_left() {
        let sets = uniform_smt(32);
        let caches = [(bits(0, 16), 96 * MB), (bits(16, 16), 32 * MB)];
        let p = plan(&sets, &caches, Mode::Split).expect("9950X3D split");
        assert!(p.process_sets.is_empty());
        assert_eq!(p.submit_set, None);
        assert_eq!(p.frame_sets, (256..272).collect::<Vec<_>>());
        assert_eq!(p.background_sets, (272..288).collect::<Vec<_>>());
        // The title as logged: 8 threads on 0xff, 11 on 0x1f00, 1 on 0x2000, 8 on 0x3fff.
        let mut title = [0u32; 64];
        for (mask, n) in [(0xffu64, 8), (0x1f00, 11), (0x2000, 1), (0x3fff, 8)] {
            for (lp, t) in title.iter_mut().enumerate() {
                if mask >> lp & 1 != 0 {
                    *t += n;
                }
            }
        }
        assert_eq!(submit_core(&sets, &p.frame_sets, &title), vec![270, 271]);
        // Nothing pinned yet: the highest V-Cache core.
        assert_eq!(submit_core(&sets, &p.frame_sets, &[0; 64]), vec![270, 271]);
        // The title on core 7 and 6 too: the least-covered core wins.
        let mut busy = [5u32; 64];
        busy[4] = 1;
        busy[5] = 0;
        assert_eq!(submit_core(&sets, &p.frame_sets, &busy), vec![260, 261]);
        // The V-Cache CCD second: the core comes from it.
        let flipped = plan(&sets, &[(bits(0, 16), 32 * MB), (bits(16, 16), 96 * MB)], Mode::Split).unwrap();
        assert_eq!(submit_core(&sets, &flipped.frame_sets, &title), vec![286, 287]);
        assert!(submit_core(&sets, &[], &title).is_empty());
    }

    #[test]
    fn split_sides_by_thread_name() {
        assert_eq!(split_side("victory-heap-sync"), Some(true));
        for other in [
            "victory-pipelines-3",
            "dstorage 12",
            "victory-texstore",
            "victory-library-save",
            "victory-library-trim",
            "victory-shader-prefetch",
            "victory-translate-ahead",
            "victory-sweep",
            "victory-stale-audit",
        ] {
            assert_eq!(split_side(other), Some(false), "{other}");
        }
        for stays in ["victory-submit", "title-record", "victory-texture-prepare", "victory-texback", "victory-relay"] {
            assert_eq!(split_side(stays), None, "{stays}");
        }
    }

    #[test]
    fn d3d_background_thread_matcher_is_exact() {
        assert!(is_d3d_background_thread("D3D Background Thread"));
        assert!(is_d3d_background_thread("D3D12 background compile"));
        assert!(!is_d3d_background_thread("victory-submit"));
        assert!(!is_d3d_background_thread("Background Worker"));
    }

    #[test]
    fn live_machine_probe_returns_consistent_sets() {
        let sets = cpu_sets();
        assert!(!sets.is_empty());
        let places: Vec<(u32, u8)> = sets.iter().map(|s| (s.0, s.2)).collect();
        let big = big_cache_of(&places, &last_level_caches());
        assert!(big.len() < sets.len());
        assert!(big.iter().all(|id| sets.iter().any(|s| s.0 == *id)));
        if let Some(p) = plan(&sets, &last_level_caches(), Mode::VcacheCore) {
            assert!(!p.process_sets.is_empty());
            assert!(!p.background_sets.is_empty());
            if let Some(sub) = p.submit_set {
                assert!(!p.process_sets.contains(&sub));
                assert!(!p.background_sets.contains(&sub));
            }
        }
    }
}
