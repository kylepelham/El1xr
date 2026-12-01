//! (racefix, #57) `VICTORY_TITLE_PATH=1` (Live, diagnostics, off by default): the title's
//! critical path per frame, thread by thread.
//!
//! Part AB/AC: our submitting thread waits for work 28-49 ms a frame, so the frame is set by
//! the title's threads that record and submit. No line said which of them hands over the
//! frame's last submission, or what fills its time: the title's own code, or ours run on it
//! (binding as a list is recorded, write faults on guarded pages, memory remap calls, waits for
//! a present's turn, ...). One line per frame-rate line names, for the title threads that made
//! the last submission before a title present most often, and for the one that presents:
//!
//! - how often it made the frame's last submission, and its CPU time a frame
//!   (`QueryThreadCycleTime`, so time it ran, not time it waited);
//! - our time on it a frame by phase (the `crate::hitch` spans credited on that thread, which
//!   nest without double counting) and our write-fault handler's time and count on it;
//! - "outside ours, running": its CPU time less ours, at least (our spans are wall time and may
//!   include waits), the title's own code; "not running": the frame less its CPU time (waits
//!   for its other threads, events, sleeps, and for our locks inside our spans).
//!
//! A title thread is one not named `victory*` that ran one of our title-side hooks (a span, a
//! submission, a present). A fault only counts on a thread already known: the handler takes no
//! lock and makes nothing. Not in the cache key.

use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use crate::hitch::{NAMES, PHASES, Phase};

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_TITLE_PATH");

pub(crate) fn on() -> bool {
    #[cfg(test)]
    if FORCED.load(Relaxed) {
        return true;
    }
    ON.get_bool()
}

#[cfg(test)]
pub(crate) static FORCED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// One title thread's counts since the last line.
pub(crate) struct Slot {
    pub(crate) tid: u32,
    handle: usize,
    phase_us: [AtomicU64; PHASES],
    fault_us: AtomicU64,
    faults: AtomicU64,
    submits: AtomicU64,
    /// Title presents whose last submission before them was this thread's.
    closes: AtomicU64,
    presents: AtomicU64,
    /// Its cycles at the last line.
    cycles: AtomicU64,
    /// Running sums of its binding and write-fault microseconds (`ours_by_thread`).
    bind_total: AtomicU64,
    fault_total: AtomicU64,
}

impl Slot {
    fn new(tid: u32, handle: usize) -> Slot {
        Slot {
            tid,
            handle,
            phase_us: [const { AtomicU64::new(0) }; PHASES],
            fault_us: AtomicU64::new(0),
            faults: AtomicU64::new(0),
            submits: AtomicU64::new(0),
            closes: AtomicU64::new(0),
            presents: AtomicU64::new(0),
            cycles: AtomicU64::new(0),
            bind_total: AtomicU64::new(0),
            fault_total: AtomicU64::new(0),
        }
    }
}

static SLOTS: Mutex<Vec<&'static Slot>> = Mutex::new(Vec::new());
/// The title thread that made the latest submission.
static LAST_SUBMIT: AtomicU32 = AtomicU32::new(0);
/// Faults on threads not known as the title's, and their microseconds, since the last line.
static OTHER_FAULTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

const UNKNOWN: u8 = 0;
const TITLE: u8 = 1;
const OURS: u8 = 2;

thread_local! {
    static KIND: Cell<u8> = const { Cell::new(UNKNOWN) };
    static MINE: Cell<Option<&'static Slot>> = const { Cell::new(None) };
}

/// Whether a thread of this name is ours.
pub(crate) fn ours(name: Option<&str>) -> bool {
    name.is_some_and(|n| n.starts_with("victory"))
}

/// This thread's slot, made on its first title-side hook; None on ours.
fn slot() -> Option<&'static Slot> {
    match KIND.with(Cell::get) {
        TITLE => return MINE.with(Cell::get),
        OURS => return None,
        _ => {}
    }
    if ours(std::thread::current().name()) {
        KIND.with(|k| k.set(OURS));
        return None;
    }
    let tid = crate::hitch::thread_id();
    let handle = open_thread(tid);
    let slot: &'static Slot = Box::leak(Box::new(Slot::new(tid, handle)));
    SLOTS.lock().unwrap_or_else(|e| e.into_inner()).push(slot);
    MINE.with(|m| m.set(Some(slot)));
    KIND.with(|k| k.set(TITLE));
    Some(slot)
}

fn open_thread(tid: u32) -> usize {
    use windows_sys::Win32::System::Threading::{OpenThread, THREAD_QUERY_LIMITED_INFORMATION};
    // SAFETY: a plain query for a handle to a thread of this process.
    unsafe { OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, tid) as usize }
}

fn cycles_of(handle: usize) -> u64 {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryThreadCycleTime(thread: *mut core::ffi::c_void, cycles: *mut u64) -> i32;
    }
    let mut cycles = 0u64;
    if handle != 0 {
        // SAFETY: a handle we opened (it stays valid after the thread ends) and a writable u64.
        unsafe { QueryThreadCycleTime(handle as *mut _, &mut cycles) };
    }
    cycles
}

/// A span of ours on this thread (from `crate::hitch`'s credit).
#[inline]
pub(crate) fn credit(phase: Phase, micros: u64) {
    if !on() {
        return;
    }
    if let Some(slot) = slot() {
        slot.phase_us[phase as usize].fetch_add(micros, Relaxed);
        if phase as usize == Phase::Bind as usize {
            slot.bind_total.fetch_add(micros, Relaxed);
        }
    }
}

/// The title's `ExecuteCommandLists` on this thread.
#[inline]
pub(crate) fn submit() {
    if !on() {
        return;
    }
    if let Some(slot) = slot() {
        slot.submits.fetch_add(1, Relaxed);
        LAST_SUBMIT.store(slot.tid, Relaxed);
    }
}

/// The title's present on this thread: the frame's last submission is the latest one.
#[inline]
pub(crate) fn present() {
    if !on() {
        return;
    }
    let Some(slot) = slot() else {
        return;
    };
    slot.presents.fetch_add(1, Relaxed);
    let last = LAST_SUBMIT.load(Relaxed);
    let slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(closer) = slots.iter().find(|s| s.tid == last) {
        closer.closes.fetch_add(1, Relaxed);
    }
}

/// At the top of the write-fault handler: when it started, if counting.
#[inline]
pub(crate) fn fault_start() -> Option<Instant> {
    on().then(Instant::now)
}

/// At the end of a write fault our handler took. Takes no lock and makes nothing.
#[inline]
pub(crate) fn fault_end(began: Option<Instant>) {
    let Some(began) = began else {
        return;
    };
    let us = began.elapsed().as_micros() as u64;
    match (KIND.with(Cell::get), MINE.with(Cell::get)) {
        (TITLE, Some(slot)) => {
            slot.faults.fetch_add(1, Relaxed);
            slot.fault_us.fetch_add(us, Relaxed);
            slot.fault_total.fetch_add(us, Relaxed);
        }
        _ => {
            OTHER_FAULTS[0].fetch_add(1, Relaxed);
            OTHER_FAULTS[1].fetch_add(us, Relaxed);
        }
    }
}

/// (`crate::thread_top`) Each title thread's binding and write-fault microseconds since the last
/// call (title path on), by thread id.
pub(crate) fn ours_by_thread() -> Vec<(u32, u64, u64)> {
    static LAST: Mutex<Vec<(u32, u64, u64)>> = Mutex::new(Vec::new());
    let slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now: Vec<(u32, u64, u64)> = slots
        .iter()
        .map(|s| (s.tid, s.bind_total.load(Relaxed), s.fault_total.load(Relaxed)))
        .collect();
    let out = now
        .iter()
        .map(|&(t, b, f)| {
            let (pb, pf) = last.iter().find(|l| l.0 == t).map_or((0, 0), |l| (l.1, l.2));
            (t, b.saturating_sub(pb), f.saturating_sub(pf))
        })
        .collect();
    *last = now;
    out
}

/// One thread's counts over a window.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Taken {
    pub(crate) tid: u32,
    pub(crate) cpu_us: u64,
    pub(crate) phase_us: [u64; PHASES],
    pub(crate) fault_us: u64,
    pub(crate) faults: u64,
    pub(crate) submits: u64,
    pub(crate) closes: u64,
    pub(crate) presents: u64,
}

impl Taken {
    fn ours_us(&self) -> u64 {
        self.phase_us.iter().sum::<u64>() + self.fault_us
    }
}

/// The threads worth a line: the four that closed frames most often, and every one that
/// presented, most closes first.
pub(crate) fn chosen(mut all: Vec<Taken>) -> Vec<Taken> {
    all.sort_by(|a, b| (b.closes, b.presents, b.cpu_us).cmp(&(a.closes, a.presents, a.cpu_us)));
    let mut out: Vec<Taken> = all
        .iter()
        .filter(|t| t.closes > 0)
        .take(4)
        .cloned()
        .collect();
    for t in all.iter().filter(|t| t.presents > 0) {
        if !out.iter().any(|o| o.tid == t.tid) {
            out.push(t.clone());
        }
    }
    out
}

/// The threads that ran most (the title's workers that record lists), busiest first: the
/// frame waits on the slowest of them before the closer can submit. `BUSIEST` of them.
pub(crate) fn busiest(all: &[Taken]) -> Vec<Taken> {
    let mut by_cpu: Vec<Taken> = all.iter().filter(|t| t.cpu_us > 0).cloned().collect();
    by_cpu.sort_by(|a, b| b.cpu_us.cmp(&a.cpu_us).then(a.tid.cmp(&b.tid)));
    by_cpu.truncate(BUSIEST);
    by_cpu
}

const BUSIEST: usize = 6;

/// One thread's part of the line, per frame over `frames` frames of `frame_us` each.
pub(crate) fn part(t: &Taken, frames: f64, frame_us: f64) -> String {
    let ms = |us: u64| us as f64 / 1000.0 / frames;
    let mut phases: Vec<(usize, u64)> = t
        .phase_us
        .iter()
        .copied()
        .enumerate()
        .filter(|&(_, us)| us > 0)
        .collect();
    phases.sort_by(|a, b| b.1.cmp(&a.1));
    let mut ours: Vec<String> = phases
        .iter()
        .take(5)
        .map(|&(i, us)| format!("{} {:.2}", NAMES[i], ms(us)))
        .collect();
    ours.push(format!(
        "write faults {:.2} ({:.0})",
        ms(t.fault_us),
        t.faults as f64 / frames
    ));
    let cpu = ms(t.cpu_us);
    let frame = frame_us / 1000.0;
    format!(
        "thread {}: last submission {:.0}% of frames, presents {:.2}, submissions {:.1}; ran {:.2} ms ({:.0}% of the frame); \
         ours {:.2} ms [{}]; outside ours, running {:.2} ms; not running {:.2} ms",
        t.tid,
        100.0 * t.closes as f64 / frames,
        t.presents as f64 / frames,
        t.submits as f64 / frames,
        cpu,
        if frame > 0.0 {
            100.0 * cpu / frame
        } else {
            0.0
        },
        ms(t.ours_us()),
        ours.join(", "),
        (cpu - ms(t.ours_us())).max(0.0),
        (frame - cpu).max(0.0),
    )
}

fn ticks_per_us() -> f64 {
    use std::sync::OnceLock;
    static RATE: OnceLock<(Instant, u64)> = OnceLock::new();
    // SAFETY: reads the time-stamp counter.
    let (at, ticks) =
        *RATE.get_or_init(|| (Instant::now(), unsafe { core::arch::x86_64::_rdtsc() }));
    let us = at.elapsed().as_micros() as f64;
    // SAFETY: reads the time-stamp counter.
    let now = unsafe { core::arch::x86_64::_rdtsc() };
    if us < 100_000.0 {
        0.0
    } else {
        now.wrapping_sub(ticks) as f64 / us
    }
}

/// The line, per frame over `frames` frames of `frame_ms` each (with the frame-rate line).
pub(crate) fn line(frames: f64, frame_ms: f64) {
    if !on() || frames <= 0.0 {
        return;
    }
    let rate = ticks_per_us();
    let slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut all = Vec::with_capacity(slots.len());
    let mut totals = Taken::default();
    for s in slots {
        let now = cycles_of(s.handle);
        let before = s.cycles.swap(now, Relaxed);
        let cpu_us = if before == 0 || rate == 0.0 {
            0
        } else {
            (now.saturating_sub(before) as f64 / rate) as u64
        };
        let t = Taken {
            tid: s.tid,
            cpu_us,
            phase_us: std::array::from_fn(|i| s.phase_us[i].swap(0, Relaxed)),
            fault_us: s.fault_us.swap(0, Relaxed),
            faults: s.faults.swap(0, Relaxed),
            submits: s.submits.swap(0, Relaxed),
            closes: s.closes.swap(0, Relaxed),
            presents: s.presents.swap(0, Relaxed),
        };
        totals.cpu_us += t.cpu_us;
        totals.fault_us += t.fault_us;
        totals.faults += t.faults;
        for i in 0..PHASES {
            totals.phase_us[i] += t.phase_us[i];
        }
        all.push(t);
    }
    let [other_faults, other_us] = [0, 1].map(|i| OTHER_FAULTS[i].swap(0, Relaxed));
    let busy = all.iter().filter(|t| t.cpu_us > 0).count();
    let workers: Vec<String> = busiest(&all)
        .iter()
        .map(|t| part(t, frames, frame_ms * 1000.0))
        .collect();
    let threads: Vec<String> = chosen(all)
        .iter()
        .map(|t| part(t, frames, frame_ms * 1000.0))
        .collect();
    let ms = |us: u64| us as f64 / 1000.0 / frames;
    tracing::info!(
        "title path per frame (VICTORY_TITLE_PATH=1): frame {:.1} ms; all {busy} title threads that ran: {:.1} ms run, ours {:.1} ms \
         (binding {:.1}, memory remap {:.1}, submit {:.1}, present turn {:.1}, write faults {:.1} in {:.0}); write faults on other threads {:.1} in {:.2} ms; {}",
        frame_ms,
        ms(totals.cpu_us),
        ms(totals.ours_us()),
        ms(totals.phase_us[Phase::Bind as usize]),
        ms(totals.phase_us[Phase::Remap as usize]),
        ms(totals.phase_us[Phase::Submit as usize]),
        ms(totals.phase_us[Phase::PresentTurn as usize]),
        ms(totals.fault_us),
        totals.faults as f64 / frames,
        other_faults as f64 / frames,
        ms(other_us),
        threads.join("; "),
    );
    tracing::info!(
        "title path busiest threads per frame (VICTORY_TITLE_PATH=1): frame {:.1} ms; {}",
        frame_ms,
        workers.join("; "),
    );
    // Taken here: their own line (watch.rs) prints only off the launcher's VICTORY_WATCH_RESERVATION=1.
    let a = crate::fence::asked_taken();
    let w = crate::frame::waits_taken();
    tracing::info!(
        "title path waits per frame (VICTORY_TITLE_PATH=1): fence events {:.2} asked for a value already reached, {:.2} for one not yet reached, \
         set {:.1} ms after asked (summed); frame waits on a tick {:.2} origin ({:.1} ms slept) and {:.2} other ({:.1} ms), timed out {:.2} origin \
         ({:.1} ms) and {:.2} other ({:.1} ms)",
        a[0] as f64 / frames,
        a[1] as f64 / frames,
        ms(a[2]),
        w[0] as f64 / frames,
        ms(w[4]),
        w[1] as f64 / frames,
        ms(w[5]),
        w[2] as f64 / frames,
        ms(w[6]),
        w[3] as f64 / frames,
        ms(w[7]),
    );
}

#[cfg(test)]
#[path = "title_path_tests.rs"]
mod tests;
