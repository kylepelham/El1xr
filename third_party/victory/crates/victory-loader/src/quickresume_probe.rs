//! (quickresume #533) `VICTORY_QUICKRESUME_PROBE=1` (Live, diagnostics, off by default): where
//! every thread is at an instant, as a suspend-and-resume of the running title would find it.
//!
//! Every two seconds while on, one line `quickresume probe:`:
//!
//! - each thread of the process unwound on its own (suspended only while its context is read and
//!   walked, as `sample_profile` does, with the same watchdog) and sorted by its frames: title
//!   threads in title code, in a host call made straight from title code (the system's waits),
//!   or inside our code (a title frame further out, ours nearer: an HLE or graphics call the
//!   title made; these are the calls a resume design must make restartable), title code run on
//!   a thread of ours (callbacks), our own threads, and the rest (driver, system);
//! - the most frequent of our entries title threads were in, as `victory.exe+rva` (our frame
//!   outermost before the title's) and the title frame that called it;
//! - a stop of the world: every other thread suspended at once and its registers read, then all
//!   resumed, timed (what pausing the whole title at a frame boundary costs), with where each
//!   instruction pointer was.
//!
//! Nothing allocates or takes a lock while a thread is held. Not in the cache key.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Wdk::System::Threading::{NtQueryInformationThread, ThreadBasicInformation};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, CONTEXT_CONTROL_AMD64, CONTEXT_FULL_AMD64, GetThreadContext,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleHandleExW,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread,
    THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME,
};

use crate::crash::{MAX_FRAMES, locate, unwind_checks_enabled, unwind_into};

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_QUICKRESUME_PROBE");

/// Time between probes while on.
const EVERY: Duration = Duration::from_secs(2);
/// A thread held this long by the walk is resumed by the watchdog.
const STUCK_MS: u64 = 200;
/// Entries listed on the line.
const LISTED: usize = 10;

/// Where a thread was, from its frames (innermost first).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Where {
    /// A title thread running title code.
    TitleCode,
    /// A title thread in a host call made straight from title code.
    HostCall,
    /// A title thread inside our code: `entry` our frame outermost before the title's,
    /// `caller` the title frame that called it.
    InOurs { entry: u64, caller: u64 },
    /// Title code on a thread of ours (a callback).
    TitleOnOurs,
    /// One of our threads, no title frame.
    Ours,
    /// Neither title nor our frames (driver, system).
    Other,
}

pub(crate) fn classify(
    frames: &[u64],
    is_title: impl Fn(u64) -> bool,
    is_ours: impl Fn(u64) -> bool,
) -> Where {
    let Some(t) = frames.iter().position(|&f| is_title(f)) else {
        return if frames.iter().any(|&f| is_ours(f)) {
            Where::Ours
        } else {
            Where::Other
        };
    };
    if let Some(i) = frames[..t].iter().rposition(|&f| is_ours(f)) {
        return Where::InOurs {
            entry: frames[i],
            caller: frames[t],
        };
    }
    if frames[t + 1..].iter().any(|&f| is_ours(f)) {
        Where::TitleOnOurs
    } else if t == 0 {
        Where::TitleCode
    } else {
        Where::HostCall
    }
}

/// Starts the probe thread; it does nothing while the switch is off.
pub fn start() {
    let _ = std::thread::Builder::new()
        .name("victory-quickresume-probe".into())
        .spawn(|| {
            std::thread::Builder::new()
                .name("victory-quickresume-watchdog".into())
                .spawn(watchdog)
                .ok();
            loop {
                std::thread::sleep(EVERY);
                if ON.get_bool() {
                    probe();
                }
            }
        });
}

static HELD: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static HELD_SINCE_US: AtomicU64 = AtomicU64::new(0);
static RESCUED: AtomicU64 = AtomicU64::new(0);

fn epoch_us() -> u64 {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_micros() as u64
}

/// Resumes the thread in [`HELD`] if it is still there: exactly one of the walk and the
/// watchdog does.
fn release_held() -> bool {
    let held = HELD.swap(std::ptr::null_mut(), Ordering::AcqRel);
    if held.is_null() {
        return false;
    }
    // SAFETY: a thread handle we suspended once and still own.
    unsafe { ResumeThread(held) };
    true
}

fn watchdog() {
    loop {
        std::thread::sleep(Duration::from_millis(STUCK_MS / 4));
        let since = HELD_SINCE_US.load(Ordering::Acquire);
        if !HELD.load(Ordering::Acquire).is_null()
            && epoch_us().saturating_sub(since) > STUCK_MS * 1000
            && HELD_SINCE_US.load(Ordering::Acquire) == since
            && release_held()
        {
            RESCUED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// `THREAD_BASIC_INFORMATION` (ntddk).
#[repr(C)]
struct BasicInfo {
    exit_status: i32,
    teb: *const usize,
    client_id: [usize; 2],
    affinity: usize,
    priority: i32,
    base_priority: i32,
}

/// `GetThreadContext` wants a 16-byte aligned context.
#[repr(C, align(16))]
pub(crate) struct Aligned(pub(crate) CONTEXT);

pub(crate) fn thread_ids() -> Vec<u32> {
    // SAFETY: plain queries and a snapshot of this process's threads.
    let (me, process, snapshot) = unsafe {
        (
            GetCurrentThreadId(),
            GetCurrentProcessId(),
            CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0),
        )
    };
    let mut ids = Vec::new();
    if snapshot == INVALID_HANDLE_VALUE {
        return ids;
    }
    // SAFETY: zeroed is a valid THREADENTRY32; its size is set before use.
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<THREADENTRY32>() as u32;
    // SAFETY: `snapshot` is open; `entry` is sized.
    let mut more = unsafe { Thread32First(snapshot, &mut entry) } != 0;
    while more {
        if entry.th32OwnerProcessID == process && entry.th32ThreadID != me {
            ids.push(entry.th32ThreadID);
        }
        // SAFETY: as above.
        more = unsafe { Thread32Next(snapshot, &mut entry) } != 0;
    }
    // SAFETY: we opened it.
    unsafe { CloseHandle(snapshot) };
    ids
}

pub(crate) fn open(id: u32) -> HANDLE {
    // SAFETY: opens a thread of our own process.
    unsafe {
        OpenThread(
            THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION,
            0,
            id,
        )
    }
}

/// The thread's stack as `(low, high)` from its TEB.
pub(crate) fn stack_of(thread: HANDLE) -> Option<(usize, usize)> {
    // SAFETY: zeroed is a valid BasicInfo.
    let mut info: BasicInfo = unsafe { std::mem::zeroed() };
    // SAFETY: writes `info`, whose layout and size are the system's.
    let status = unsafe {
        NtQueryInformationThread(
            thread,
            ThreadBasicInformation,
            (&raw mut info).cast(),
            size_of::<BasicInfo>() as u32,
            std::ptr::null_mut(),
        )
    };
    if status != 0 || info.teb.is_null() {
        return None;
    }
    // SAFETY: the TEB of a live thread of this process: its NT_TIB holds the stack base at +8
    // and the stack limit at +0x10.
    let (high, low) = unsafe { (info.teb.add(1).read(), info.teb.add(2).read()) };
    Some((low, high))
}

/// Unwinds one thread into `frames` (cleared first, capacity [`MAX_FRAMES`]).
fn walk(thread: HANDLE, frames: &mut Vec<u64>, checks: bool) {
    frames.clear();
    let Some((low, high)) = stack_of(thread) else {
        return;
    };
    // SAFETY: zeroed is a valid CONTEXT.
    let mut context = Aligned(unsafe { std::mem::zeroed() });
    context.0.ContextFlags = CONTEXT_FULL_AMD64;
    // SAFETY: suspends, reads and resumes a thread that is not this one; nothing between suspend
    // and resume allocates (`frames` has its capacity) or takes a lock but the unwinder's own,
    // which the watchdog covers.
    unsafe {
        if SuspendThread(thread) == u32::MAX {
            return;
        }
        HELD_SINCE_US.store(epoch_us(), Ordering::Release);
        HELD.store(thread, Ordering::Release);
        if GetThreadContext(thread, &mut context.0) != 0 {
            unwind_into(context.0, low, high, frames, checks);
        }
    }
    release_held();
}

/// The module holding `address`, as `(base, end)`.
pub(crate) fn module_range(address: usize) -> Option<(usize, usize)> {
    let mut module = std::ptr::null_mut();
    // SAFETY: looks up the module containing `address`; no reference taken.
    let found = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            address as *const u16,
            &mut module,
        )
    };
    if found == 0 {
        return None;
    }
    let base = module as usize;
    // SAFETY: a mapped image's headers: `e_lfanew` at 0x3c, `SizeOfImage` 0x50 into the NT headers.
    let size = unsafe {
        let nt = base + (*((base + 0x3c) as *const u32)) as usize;
        *((nt + 0x50) as *const u32)
    };
    Some((base, base + size as usize))
}

pub(crate) fn within(ranges: &[(usize, usize)], address: u64) -> bool {
    let a = address as usize;
    ranges.iter().any(|&(lo, hi)| (lo..hi).contains(&a))
}

#[derive(Default)]
struct Counts {
    title_code: usize,
    host_call: usize,
    in_ours: usize,
    title_on_ours: usize,
    ours: usize,
    other: usize,
}

fn probe() {
    let title = crate::threads::image_ranges();
    let Some(ours) = module_range(probe as *const () as usize) else {
        return;
    };
    let ours = [ours];
    let is_title = |f: u64| within(&title, f);
    let is_ours = |f: u64| within(&ours, f);
    let checks = unwind_checks_enabled();
    let handles: Vec<HANDLE> = thread_ids()
        .into_iter()
        .map(open)
        .filter(|h| !h.is_null())
        .collect();

    let walk_started = Instant::now();
    let mut frames = Vec::with_capacity(MAX_FRAMES);
    let mut counts = Counts::default();
    let mut entries: HashMap<(u64, u64), u32> = HashMap::new();
    for &thread in &handles {
        walk(thread, &mut frames, checks);
        if frames.is_empty() {
            continue;
        }
        match classify(&frames, is_title, is_ours) {
            Where::TitleCode => counts.title_code += 1,
            Where::HostCall => counts.host_call += 1,
            Where::InOurs { entry, caller } => {
                counts.in_ours += 1;
                *entries.entry((entry, caller)).or_default() += 1;
            }
            Where::TitleOnOurs => counts.title_on_ours += 1,
            Where::Ours => counts.ours += 1,
            Where::Other => counts.other += 1,
        }
    }
    let walk_ms = walk_started.elapsed().as_secs_f64() * 1e3;

    let (stop_us, held_us, rips) = stop_world(&handles);
    let rip_title = rips.iter().filter(|&&r| is_title(r)).count();
    let rip_ours = rips.iter().filter(|&&r| is_ours(r)).count();
    for &thread in &handles {
        // SAFETY: opened above.
        unsafe { CloseHandle(thread) };
    }

    let mut listed: Vec<_> = entries.into_iter().collect();
    listed.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let listed: Vec<String> = listed
        .iter()
        .take(LISTED)
        .map(|((entry, caller), n)| {
            format!(
                "{} x{n} from {}",
                locate(*entry as usize),
                locate(*caller as usize)
            )
        })
        .collect();
    println!(
        "quickresume probe: threads {} title {} (title code {}, host calls {}, in our code {}) \
         title code on ours {} ours {} other {}; walk {walk_ms:.1} ms, rescued {}; stop-world \
         {stop_us} us to hold {} threads, {held_us} us held (rip title {rip_title} ours \
         {rip_ours} other {}); in our code: {}",
        handles.len(),
        counts.title_code + counts.host_call + counts.in_ours,
        counts.title_code,
        counts.host_call,
        counts.in_ours,
        counts.title_on_ours,
        counts.ours,
        counts.other,
        RESCUED.load(Ordering::Relaxed),
        rips.len(),
        rips.len() - rip_title - rip_ours,
        if listed.is_empty() {
            "none".to_string()
        } else {
            listed.join("; ")
        },
    );
}

/// One stop of the world at a time (the probe's and the hold's): two threads suspending each
/// other's would both stay held.
pub(crate) fn world() -> std::sync::MutexGuard<'static, ()> {
    static WORLD: std::sync::Mutex<()> = std::sync::Mutex::new(());
    WORLD.lock().unwrap_or_else(|e| e.into_inner())
}

/// Suspends every thread in `handles` at once, reads each one's instruction pointer (which
/// waits for its suspension to land), then resumes them all. Returns the microseconds until all
/// were held, until all were resumed, and the instruction pointers read.
fn stop_world(handles: &[HANDLE]) -> (u64, u64, Vec<u64>) {
    let _world = world();
    let mut suspended: Vec<HANDLE> = Vec::with_capacity(handles.len());
    let mut rips: Vec<u64> = Vec::with_capacity(handles.len());
    // SAFETY: zeroed is a valid CONTEXT.
    let mut context = Aligned(unsafe { std::mem::zeroed() });
    let started = Instant::now();
    // SAFETY: suspends and resumes threads of this process other than this one; nothing in
    // between allocates (both vectors have their capacity) or takes a lock.
    unsafe {
        for &thread in handles {
            if SuspendThread(thread) != u32::MAX {
                suspended.push(thread);
            }
        }
        for &thread in &suspended {
            context.0.ContextFlags = CONTEXT_CONTROL_AMD64;
            if GetThreadContext(thread, &mut context.0) != 0 {
                rips.push(context.0.Rip);
            }
        }
    }
    let held = started.elapsed().as_micros() as u64;
    for &thread in &suspended {
        // SAFETY: suspended above.
        unsafe { ResumeThread(thread) };
    }
    (held, started.elapsed().as_micros() as u64, rips)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Title code at 0x1000..0x2000, ours at 0x5000..0x6000, anything else host.
    fn title(f: u64) -> bool {
        (0x1000..0x2000).contains(&f)
    }
    fn ours(f: u64) -> bool {
        (0x5000..0x6000).contains(&f)
    }

    #[test]
    fn a_title_thread_in_title_code() {
        assert_eq!(
            classify(&[0x1100, 0x1200, 0x9000], title, ours),
            Where::TitleCode
        );
    }

    #[test]
    fn a_title_thread_in_a_host_wait() {
        // ntdll, kernelbase, then the title's call.
        assert_eq!(
            classify(&[0x9000, 0x9100, 0x1100, 0x9200], title, ours),
            Where::HostCall
        );
    }

    #[test]
    fn a_title_thread_in_our_code_names_our_outermost_frame_and_its_caller() {
        // host wait inside our fence wait, called by our HLE export, called by the title.
        let frames = [0x9000, 0x5100, 0x5200, 0x1300, 0x1400, 0x9200];
        assert_eq!(
            classify(&frames, title, ours),
            Where::InOurs {
                entry: 0x5200,
                caller: 0x1300
            }
        );
    }

    #[test]
    fn title_code_on_our_thread_is_a_callback() {
        assert_eq!(
            classify(&[0x9000, 0x1100, 0x5100, 0x9200], title, ours),
            Where::TitleOnOurs
        );
    }

    #[test]
    fn our_threads_and_the_rest() {
        assert_eq!(classify(&[0x9000, 0x5100], title, ours), Where::Ours);
        assert_eq!(classify(&[0x9000, 0x9100], title, ours), Where::Other);
    }

    #[test]
    fn a_probe_of_this_process_runs_and_resumes_every_thread() {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let parked = std::thread::spawn(move || rx.recv().ok());
        probe();
        tx.send(()).unwrap();
        parked.join().unwrap();
    }
}
