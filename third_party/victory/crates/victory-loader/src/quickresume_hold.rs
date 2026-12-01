//! (quickresume #533, P0b) `VICTORY_QUICKRESUME_HOLD_MS=<ms>` (Live, off at 0 or unset): every
//! ten seconds, at the next present, the whole process but this thread and its watchdog is
//! suspended; if no title thread is inside our code (or only parked at a restartable point,
//! `victory_core::quickresume::park`), everything stays held that many milliseconds and is
//! resumed. Otherwise all is resumed at once and the next present is tried, up to [`TRIES`].
//! This is the boundary an engine reload needs, held without changing anything: the game must
//! go on as after one long frame.
//!
//! One line per hold, `quickresume hold:`: the present it held at, the tries, the time to hold
//! every thread and to walk their stacks, the threads (title, parked and where), and for the
//! last try that was not clean, the entries of ours title threads were in (`victory.exe+rva`,
//! with the title frame that called them).
//!
//! While threads are held nothing here allocates or takes a lock; a watchdog resumes everything
//! if the walk is held up over [`STUCK_MS`] (the unwinder waiting on a lock a held thread has).
//! Not in the cache key.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT_CONTROL_AMD64, CONTEXT_FULL_AMD64, GetThreadContext,
};
use windows_sys::Win32::System::Threading::{GetCurrentThreadId, ResumeThread, SuspendThread};

use crate::crash::{MAX_FRAMES, locate, unwind_checks_enabled, unwind_into};
use crate::quickresume_probe::{
    Aligned, Where, classify, module_range, open, stack_of, thread_ids, within,
};

static HOLD_MS: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_QUICKRESUME_HOLD_MS", parse_ms);

fn parse_ms(value: Option<&str>) -> u64 {
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0)
        .min(MAX_MS)
}

/// Longest hold: well under the 10 s driver timeout and the desktop's not-responding mark.
const MAX_MS: u64 = 4000;
/// Time between holds.
const EVERY: Duration = Duration::from_secs(10);
/// Presents tried for a clean boundary before a hold gives up.
const TRIES: u32 = 30;
/// A walk held up this long is ended by the watchdog resuming every thread.
const STUCK_MS: u64 = 300;
/// Entries named for an unclean try.
const NAMED: usize = 6;
/// Threads one hold can hold.
const MOST: usize = 1024;

/// Starts the hold thread; it does nothing while the switch is off.
pub fn start() {
    let _ = std::thread::Builder::new()
        .name("victory-quickresume-hold".into())
        .spawn(|| {
            let watchdog = std::thread::Builder::new()
                .name("victory-quickresume-hold-watchdog".into())
                .spawn(watchdog)
                .ok();
            SPARED.store(watchdog.map_or(0, |w| thread_id_of(&w)), Ordering::Release);
            loop {
                std::thread::sleep(if HOLD_MS.get() == 0 {
                    Duration::from_secs(1)
                } else {
                    EVERY
                });
                let ms = HOLD_MS.get();
                victory_core::quickresume::set_parking(ms != 0);
                if ms != 0 {
                    hold(ms);
                }
            }
        });
}

fn thread_id_of(handle: &std::thread::JoinHandle<()>) -> u32 {
    use std::os::windows::io::AsRawHandle;
    unsafe extern "system" {
        fn GetThreadId(thread: HANDLE) -> u32;
    }
    // SAFETY: a live thread's handle.
    unsafe { GetThreadId(handle.as_raw_handle()) }
}

/// Held threads (handles), for the watchdog; [`HOLDING`] says whether they still are.
static HELD: [AtomicU64; MOST] = [const { AtomicU64::new(0) }; MOST];
static HELD_N: AtomicU32 = AtomicU32::new(0);
static HOLDING: AtomicBool = AtomicBool::new(false);
static WALK_SINCE_US: AtomicU64 = AtomicU64::new(0);
static RESCUED: AtomicU64 = AtomicU64::new(0);

fn epoch_us() -> u64 {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_micros() as u64
}

/// Resumes every held thread, once: whoever of the hold and the watchdog comes first.
fn release_all() -> bool {
    if !HOLDING.swap(false, Ordering::AcqRel) {
        return false;
    }
    for slot in &HELD[..HELD_N.load(Ordering::Acquire) as usize] {
        // SAFETY: a thread handle the hold suspended once and still owns.
        unsafe { ResumeThread(slot.load(Ordering::Relaxed) as HANDLE) };
    }
    true
}

fn watchdog() {
    loop {
        std::thread::sleep(Duration::from_millis(STUCK_MS / 4));
        let since = WALK_SINCE_US.load(Ordering::Acquire);
        if since != 0
            && epoch_us().saturating_sub(since) > STUCK_MS * 1000
            && WALK_SINCE_US.load(Ordering::Acquire) == since
            && release_all()
        {
            RESCUED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// The name `LoadedImage::spawn_main` gives the title's main thread.
const TITLE_MAIN: &str = "title-main";

/// Whether a held thread's stack is walked: one that may be the title's always, one of ours
/// only when it is stopped in title code or ours (one of ours waiting in the system is not
/// inside a call the title made).
fn walks(
    always: bool,
    rip: u64,
    is_title: impl Fn(u64) -> bool,
    is_ours: impl Fn(u64) -> bool,
) -> bool {
    always || is_title(rip) || is_ours(rip)
}

/// What one try found.
pub(crate) struct Try {
    pub(crate) present: u64,
    held: usize,
    title: usize,
    parked: usize,
    /// Title threads inside our code, not parked: `(entry, caller)`, the first [`NAMED`].
    dirty: Vec<(u64, u64)>,
    dirty_n: usize,
    sites: Vec<&'static str>,
    pub(crate) suspend_us: u64,
    pub(crate) walk_us: u64,
    /// Threads whose stacks were walked.
    walked: usize,
    rescued: bool,
}

/// The hold's watchdog thread, never held.
static SPARED: AtomicU32 = AtomicU32::new(0);

fn hold(ms: u64) {
    let mut sleep = || std::thread::sleep(Duration::from_millis(ms));
    match at_clean_boundary(&mut sleep) {
        Boundary::Held { found, tries } => say(&found, tries, ms, None),
        Boundary::GaveUp(found) => say(&found, TRIES, 0, Some("gave up")),
        Boundary::NoPresent => println!("quickresume hold: no present in 2 s, not held"),
    }
}

/// How [`at_clean_boundary`] ended.
pub(crate) enum Boundary {
    /// The action ran with every other thread held, at the present in `found`.
    Held { found: Try, tries: u32 },
    /// No clean boundary in [`TRIES`] presents; the last try.
    GaveUp(Try),
    /// No present came in 2 s.
    NoPresent,
}

/// Runs `action` once, right after a present, while every thread but this one and the hold's
/// watchdog is suspended and no title thread is inside our code (or only parked at a
/// restartable point). `action` must not allocate or take a lock a held thread may hold.
pub(crate) fn at_clean_boundary(action: &mut dyn FnMut()) -> Boundary {
    let title = crate::threads::image_ranges();
    let Some(ours) = module_range(hold as *const () as usize) else {
        return Boundary::NoPresent;
    };
    let ours = [ours];
    let spared = SPARED.load(Ordering::Acquire);
    let mut last = None;
    for tries in 1..=TRIES {
        let Some(present) = victory_core::quickresume::next_present(Duration::from_secs(2)) else {
            return Boundary::NoPresent;
        };
        let found = attempt(present, &mut *action, spared, &title, &ours);
        if found.dirty_n == 0 && !found.rescued {
            return Boundary::Held { found, tries };
        }
        last = Some(found);
    }
    last.map_or(Boundary::NoPresent, Boundary::GaveUp)
}

fn say(found: &Try, tries: u32, ms: u64, note: Option<&str>) {
    let dirty: Vec<String> = found
        .dirty
        .iter()
        .map(|&(entry, caller)| {
            format!(
                "{} from {}",
                locate(entry as usize),
                locate(caller as usize)
            )
        })
        .collect();
    let mut sites = found.sites.clone();
    sites.sort_unstable();
    sites.dedup();
    println!(
        "quickresume hold: {} {ms} ms at present {} after {tries} tries; suspend {} us, walk {} \
         us ({} walked); threads {} title {} parked {} ({}); in our code {}{}; rescued {}",
        note.unwrap_or("held"),
        found.present,
        found.suspend_us,
        found.walk_us,
        found.walked,
        found.held,
        found.title,
        found.parked,
        if sites.is_empty() {
            "-".to_string()
        } else {
            sites.join(", ")
        },
        found.dirty_n,
        if dirty.is_empty() {
            String::new()
        } else {
            format!(": {}", dirty.join("; "))
        },
        RESCUED.load(Ordering::Relaxed),
    );
}

/// One try: hold everything, walk, and either run `action` while held (clean) or resume at once.
fn attempt(
    present: u64,
    action: &mut dyn FnMut(),
    spared: u32,
    title: &[(usize, usize)],
    ours: &[(usize, usize)],
) -> Try {
    // SAFETY: no arguments.
    let me = unsafe { GetCurrentThreadId() };
    let ids: Vec<u32> = thread_ids()
        .into_iter()
        .filter(|&id| id != me && id != spared)
        .take(MOST)
        .collect();
    let threads: Vec<(u32, HANDLE)> = ids
        .into_iter()
        .map(|id| (id, open(id)))
        .filter(|(_, h)| !h.is_null())
        .collect();
    let stacks: Vec<Option<(usize, usize)>> = threads.iter().map(|&(_, h)| stack_of(h)).collect();
    // Every thread not started by us (the title's, whatever CRT or system start it went
    // through, and the system's) and the title's main thread, which we start, are always
    // walked; one of ours only when it is stopped in title code or ours.
    let always: Vec<bool> = threads
        .iter()
        .map(|&(_, h)| {
            !within(ours, crate::sample_profile::start_of(h) as u64)
                || crate::sample_profile::name_of(h) == TITLE_MAIN
        })
        .collect();
    let checks = unwind_checks_enabled();
    let mut frames = Vec::with_capacity(MAX_FRAMES);
    let mut found = Try {
        present,
        held: 0,
        title: 0,
        parked: 0,
        dirty: Vec::with_capacity(NAMED),
        dirty_n: 0,
        sites: Vec::with_capacity(threads.len()),
        suspend_us: 0,
        walk_us: 0,
        walked: 0,
        rescued: false,
    };
    // SAFETY: zeroed is a valid CONTEXT.
    let mut context = Aligned(unsafe { std::mem::zeroed() });
    let is_title = |f: u64| within(title, f);
    let is_ours = |f: u64| within(ours, f);

    let _world = crate::quickresume_probe::world();
    let started = Instant::now();
    let mut n = 0;
    // From here until `release_all`: nothing allocates (every vector has its capacity) and no
    // lock is taken but the unwinder's, which the watchdog covers.
    for &(_, thread) in &threads {
        // SAFETY: a thread of this process, not this one.
        if unsafe { SuspendThread(thread) } != u32::MAX {
            HELD[n].store(thread as u64, Ordering::Relaxed);
            n += 1;
        }
    }
    found.suspend_us = started.elapsed().as_micros() as u64;
    HELD_N.store(n as u32, Ordering::Release);
    HOLDING.store(true, Ordering::Release);
    WALK_SINCE_US.store(epoch_us(), Ordering::Release);
    found.held = n;
    for (i, &(id, thread)) in threads.iter().enumerate() {
        if !HOLDING.load(Ordering::Acquire) {
            break;
        }
        let Some((low, high)) = stacks[i] else {
            continue;
        };
        context.0.ContextFlags = CONTEXT_CONTROL_AMD64;
        // SAFETY: a held thread; the call also waits for its suspension to land.
        if unsafe { GetThreadContext(thread, &mut context.0) } == 0 {
            continue;
        }
        if !walks(always[i], context.0.Rip, is_title, is_ours) {
            continue;
        }
        context.0.ContextFlags = CONTEXT_FULL_AMD64;
        // SAFETY: as above.
        if unsafe { GetThreadContext(thread, &mut context.0) } == 0 {
            continue;
        }
        found.walked += 1;
        frames.clear();
        unwind_into(context.0, low, high, &mut frames, checks);
        let parked = victory_core::quickresume::parked_at(u64::from(id));
        match classify(&frames, is_title, is_ours) {
            Where::TitleCode | Where::HostCall => found.title += 1,
            Where::InOurs { entry, caller } => {
                found.title += 1;
                if let Some(site) = parked {
                    found.parked += 1;
                    found.sites.push(site);
                } else {
                    found.dirty_n += 1;
                    if found.dirty.len() < NAMED {
                        found.dirty.push((entry, caller));
                    }
                    // Not clean: resume everything now rather than walk the rest.
                    break;
                }
            }
            _ => {}
        }
    }
    WALK_SINCE_US.store(0, Ordering::Release);
    found.walk_us = started.elapsed().as_micros() as u64 - found.suspend_us;
    found.rescued = !HOLDING.load(Ordering::Acquire);
    if found.dirty_n == 0 && !found.rescued {
        action();
    }
    release_all();
    for &(_, thread) in &threads {
        // SAFETY: opened above.
        unsafe { CloseHandle(thread) };
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_reads_milliseconds_and_caps_them() {
        assert_eq!(parse_ms(None), 0);
        assert_eq!(parse_ms(Some("")), 0);
        assert_eq!(parse_ms(Some("2000")), 2000);
        assert_eq!(parse_ms(Some("60000")), MAX_MS);
        assert_eq!(parse_ms(Some("x")), 0);
    }

    #[test]
    fn only_title_threads_and_threads_stopped_in_code_are_walked() {
        let title = |f: u64| (0x1000..0x2000).contains(&f);
        let ours = |f: u64| (0x5000..0x6000).contains(&f);
        assert!(
            walks(true, 0x9000, title, ours),
            "a thread not ours in a system wait"
        );
        assert!(
            walks(false, 0x1100, title, ours),
            "a thread of ours in a title callback"
        );
        assert!(
            walks(false, 0x5100, title, ours),
            "a thread of ours running"
        );
        assert!(
            !walks(false, 0x9000, title, ours),
            "a thread of ours in a system wait"
        );
    }

    #[test]
    fn a_try_holds_this_process_and_resumes_every_thread() {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let parked = std::thread::spawn(move || rx.recv().ok());
        let mut ran = false;
        let found = attempt(1, &mut || ran = true, 0, &[], &[]);
        assert!(ran);
        assert!(found.held >= 1);
        assert_eq!(found.dirty_n, 0);
        tx.send(()).unwrap();
        parked.join().unwrap();
    }
}
