//! (bootfast r16) With `VICTORY_BOOT_WAITS=1`, before the world: when
//! [`STALLED`] or more pipeline library loads have each run for
//! [`STALL_MS`] or more (r15 saw 8-28 loads return in the same millisecond
//! after 1.6-2.4 s, and the title's first bind stuck as long), every thread
//! of the process is sampled [`ROUNDS`] times, [`EVERY_MS`] apart, and once
//! the stall is over the line names each thread that stood in a D3D12 or
//! driver module, with its innermost frames: which call holds the others.
//! Lines `boot waits: stall`. At most [`MOST_STALLS`] stalls per launch.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThreadId, GetThreadDescription, OpenThread, THREAD_GET_CONTEXT,
    THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME,
};

use super::stacks::{DEPTH, Symbols, module_offset, sample};

/// Loads at least this old count as stuck.
const STALL_MS: u64 = 500;
/// This many stuck loads at once make a stall.
const STALLED: usize = 8;
/// Samples of every thread per stall, this far apart.
const ROUNDS: usize = 3;
const EVERY_MS: u64 = 150;
const MOST_STALLS: usize = 3;
/// Innermost frames shown per thread.
const SHOWN: usize = 14;
/// Loads tracked at once.
const SLOTS: usize = 64;

/// When each running load began (milliseconds of [`epoch`] + 1; 0: free).
static LOADS: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static STARTED: AtomicBool = AtomicBool::new(false);

fn epoch() -> Instant {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

fn now_ms() -> u64 {
    epoch().elapsed().as_millis() as u64 + 1
}

thread_local! {
    static SLOT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

fn slot() -> Option<usize> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    SLOT.with(|s| {
        if s.get().is_none() {
            let at = NEXT.fetch_add(1, Ordering::Relaxed);
            s.set((at < SLOTS).then_some(at));
        }
        s.get()
    })
}

/// A library load starts on this thread (only called with the switch on, before the world).
pub(crate) fn load_began() {
    if let Some(at) = slot() {
        LOADS[at].store(now_ms(), Ordering::Relaxed);
    }
}

pub(crate) fn load_ended() {
    if let Some(at) = slot() {
        LOADS[at].store(0, Ordering::Relaxed);
    }
}

fn stuck(now: u64) -> usize {
    LOADS
        .iter()
        .map(|l| l.load(Ordering::Relaxed))
        .filter(|&b| b != 0 && now >= b + STALL_MS)
        .count()
}

/// Starts the watcher once (when the library opens, with the switch on).
pub(crate) fn start(in_world: fn() -> bool) {
    if STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("victory-boot-stalls".into())
        .spawn(move || watch(in_world));
}

struct Taken {
    id: u32,
    name: String,
    rounds: Vec<[u64; DEPTH]>,
}

fn watch(in_world: fn() -> bool) {
    // One dbghelp session for the run: a second SymInitialize fails and names nothing.
    let symbols = Symbols::new();
    let mut stalls = 0;
    while !in_world() && stalls < MOST_STALLS {
        std::thread::sleep(Duration::from_millis(50));
        let began = now_ms();
        let n = stuck(began);
        if n < STALLED {
            continue;
        }
        stalls += 1;
        let mut taken: Vec<Taken> = Vec::new();
        let mut most = n;
        for round in 0..ROUNDS {
            if round > 0 {
                std::thread::sleep(Duration::from_millis(EVERY_MS));
                if stuck(now_ms()) < STALLED {
                    break;
                }
            }
            most = most.max(stuck(now_ms()));
            sample_all(&mut taken);
        }
        while stuck(now_ms()) >= STALLED {
            std::thread::sleep(Duration::from_millis(10));
        }
        report(&symbols, stalls, most, now_ms() - began, &taken);
    }
}

/// Every thread of the process but this one, once.
fn sample_all(taken: &mut Vec<Taken>) {
    // SAFETY: a thread snapshot walked with a sized entry; each thread opened,
    // its stack bounds read from its TEB, sampled (suspend, context, resume),
    // and closed.
    unsafe {
        let pid = GetCurrentProcessId();
        let me = GetCurrentThreadId();
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap == INVALID_HANDLE_VALUE {
            return;
        }
        let mut e: THREADENTRY32 = std::mem::zeroed();
        e.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut ok = Thread32First(snap, &mut e) != 0;
        while ok {
            let id = e.th32ThreadID;
            if e.th32OwnerProcessID == pid && id != me {
                let h = OpenThread(
                    THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION,
                    0,
                    id,
                );
                if !h.is_null() {
                    if let Some((low, high)) = stack_bounds(h) {
                        let frames = sample(h, low, high);
                        match taken.iter_mut().find(|t| t.id == id) {
                            Some(t) => t.rounds.push(frames),
                            None => taken.push(Taken {
                                id,
                                name: name_of(h),
                                rounds: vec![frames],
                            }),
                        }
                    }
                    CloseHandle(h);
                }
            }
            ok = Thread32Next(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
}

#[repr(C)]
struct BasicInformation {
    exit_status: i32,
    teb: *const u64,
    client_id: [usize; 2],
    affinity: usize,
    priority: i32,
    base_priority: i32,
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationThread(
        thread: HANDLE,
        class: u32,
        info: *mut core::ffi::c_void,
        len: u32,
        ret: *mut u32,
    ) -> i32;
}

/// The thread's stack (`StackLimit`, `StackBase` of its TEB's `NT_TIB`).
unsafe fn stack_bounds(h: HANDLE) -> Option<(usize, usize)> {
    let mut info: BasicInformation = unsafe { std::mem::zeroed() };
    // SAFETY: class 0 (ThreadBasicInformation) into a buffer of its size.
    let status = unsafe {
        NtQueryInformationThread(
            h,
            0,
            (&raw mut info).cast(),
            size_of::<BasicInformation>() as u32,
            std::ptr::null_mut(),
        )
    };
    if status < 0 || info.teb.is_null() {
        return None;
    }
    // SAFETY: a TEB of this process starts with its NT_TIB: ExceptionList, StackBase, StackLimit.
    let (base, limit) = unsafe { (info.teb.add(1).read(), info.teb.add(2).read()) };
    (limit < base).then_some((limit as usize, base as usize))
}

unsafe fn name_of(h: HANDLE) -> String {
    let mut p: windows_sys::core::PWSTR = std::ptr::null_mut();
    // SAFETY: the description is ours to read and free.
    unsafe {
        if GetThreadDescription(h, &mut p) < 0 || p.is_null() {
            return String::new();
        }
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        let name = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
        windows_sys::Win32::Foundation::LocalFree(p.cast());
        name
    }
}

/// Whether `module` (a file name) is the D3D12 runtime, DXGI or a driver's.
pub(crate) fn graphics_module(module: &str) -> bool {
    let m = module.to_ascii_lowercase();
    [
        "d3d12",
        "dxgi",
        "nvwgf2um",
        "nvgpucomp",
        "nvldumd",
        "nvumdshim",
        "nvoglv",
        "amdxc",
        "igd",
    ]
    .iter()
    .any(|k| m.starts_with(k))
}

fn report(symbols: &Symbols, stall: usize, most: usize, ms: u64, taken: &[Taken]) {
    let named = |a: u64| {
        let m = module_offset(a);
        let module = m.split('+').next().unwrap_or("").to_owned();
        let n = symbols.name(a);
        let shown = if n.contains('+') { n } else { format!("{module}!{n}") };
        (module, shown)
    };
    let mut graphics = 0;
    let mut loads = 0;
    let mut one_load: Option<String> = None;
    let mut lines = Vec::new();
    for t in taken {
        let mut shown: Vec<String> = Vec::new();
        let mut is_load = false;
        for frames in &t.rounds {
            let names: Vec<(String, String)> = frames
                .iter()
                .take_while(|&&a| a != 0)
                .map(|&a| named(a))
                .collect();
            if !names.iter().any(|(m, _)| graphics_module(m)) {
                continue;
            }
            is_load |= names.iter().any(|(_, n)| n.contains("library::pipeline"));
            let line = names
                .iter()
                .take(SHOWN)
                .map(|(_, n)| n.as_str())
                .collect::<Vec<_>>()
                .join(" <- ");
            if shown.last() != Some(&line) {
                shown.push(line);
            }
        }
        if shown.is_empty() {
            continue;
        }
        graphics += 1;
        let line = format!("thread {} '{}': {}", t.id, t.name, shown.join(" || then: "));
        if is_load {
            loads += 1;
            one_load.get_or_insert(line);
        } else {
            lines.push(line);
        }
    }
    tracing::info!(
        "boot waits: stall {stall}: {most} library loads stuck {STALL_MS} ms or more, over in {ms} ms; {} threads sampled, {graphics} in D3D12 or the driver ({loads} in a library load)",
        taken.len()
    );
    if let Some(l) = one_load {
        tracing::info!("boot waits: stall {stall}: one stuck load: {l}");
    }
    for l in lines {
        tracing::info!("boot waits: stall {stall}: in D3D12 or the driver, not a load: {l}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphics_modules_are_the_runtime_dxgi_and_drivers() {
        assert!(graphics_module("D3D12Core.dll"));
        assert!(graphics_module("d3d12.dll"));
        assert!(graphics_module("nvwgf2umx.dll"));
        assert!(graphics_module("dxgi.dll"));
        assert!(!graphics_module("ntdll.dll"));
        assert!(!graphics_module("victory.exe"));
    }

    #[test]
    fn a_load_counts_as_stuck_after_the_threshold() {
        LOADS[SLOTS - 1].store(1000, Ordering::Relaxed);
        assert_eq!(stuck(1000 + STALL_MS - 1), 0);
        assert_eq!(stuck(1000 + STALL_MS), 1);
        LOADS[SLOTS - 1].store(0, Ordering::Relaxed);
    }
}
