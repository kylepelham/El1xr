//! (pacing #427) `VICTORY_PRESENT_PROBE=<ms>` (Live, diag; unset or 0 is off): a present that takes
//! at least `<ms>` from the title's turn to its return (`queue::present_now`) is told part by part
//! in one line. hitchfree r17 found every long frame at the prison (1.1-5.8 s) inside the present
//! (the hitch line's `present` phase), with nothing else of ours behind it; this says which call:
//! - the presenting thread: the settle of what was sent ahead, what the queues still held, the hold
//!   (`VICTORY_PRESENT_CAP`/`_SMOOTH`/`_PACE`), the wait for `victory-send`, DLSS-G's markers, the
//!   swap chain's `Present`, the Reflex sleep, and the rest (the copy to the back buffer and its
//!   execute, snaps);
//! - `victory-send`: whether it was in one job (ExecuteCommandLists/Signal) and for how long, and the
//!   jobs it still held;
//! - the card: the host queue's fence reached and signalled, at `Present`'s entry and exit;
//! - the swap chain: `Present`'s HRESULT (occluded, device removed), the present count before and
//!   after, `GetFrameStatistics`, the window (foreground, minimised, visible, size), buffers and
//!   flags (whether it has a frame-latency waitable object). Not `GetFullscreenState`: fullscreen
//!   calls of DXGI may send the window a message, and a blocked window thread would hold the
//!   present forever.
//!
//! A present that never returns is told too: a watchdog thread logs `present in flight` once a
//! second while one has taken over the threshold, with the last part it finished, whether it is
//! inside the swap chain's `Present`, `victory-send` and the card fence. (r27: at the prison the
//! picture stopped for 207 s until the title was ended, 01:01:31 in gpud_13.log, and no line said
//! where.)
//!
//! Every present with the probe on also adds to the counts of [`line`], said with each `frame
//! pacing:` window: presents over the threshold and the longest one's parts.

use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

static MS: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_PRESENT_PROBE", |v| {
        v.and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(0)
    });

pub(crate) fn on() -> bool {
    MS.get() > 0
}

/// A present's parts on the presenting thread, by index.
#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum Part {
    Settle,
    Release,
    Hold,
    SendWait,
    DlssgBefore,
    Present,
    DlssgAfter,
}

const PARTS: usize = Part::DlssgAfter as usize + 1;
const NAMES: [&str; PARTS] = [
    "settle sent-ahead",
    "queues run out",
    "hold",
    "send-thread wait",
    "DLSS-G before",
    "Present",
    "Reflex/DLSS-G after",
];

/// What the swap chain and the card said around `Present`.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(crate) struct Chain {
    pub hr: i32,
    pub count_before: u32,
    pub count_after: u32,
    /// `GetFrameStatistics`: its HRESULT, PresentCount, PresentRefreshCount, SyncRefreshCount.
    pub stats_hr: i32,
    pub stats: [u32; 3],
    /// The host fence: reached and signalled at entry, reached at exit.
    pub card: [u64; 3],
    /// Jobs `victory-send` held at entry; how long it had been in its current job (ms, 0 idle).
    pub send_jobs: u64,
    pub send_in_job_ms: f64,
    pub foreground: bool,
    pub iconic: bool,
    pub visible: bool,
    pub size: (u32, u32),
    pub buffers: u32,
    pub flags: u32,
    pub sync: u32,
}

thread_local! {
    static BEGAN: Cell<Option<Instant>> = const { Cell::new(None) };
    static TAKEN: Cell<[u64; PARTS]> = const { Cell::new([0; PARTS]) };
    static CHAIN: Cell<Option<Chain>> = const { Cell::new(None) };
}

/// `queue::present_now` began.
pub(crate) fn begin() {
    if on() {
        BEGAN.set(Some(Instant::now()));
        TAKEN.set([0; PARTS]);
        CHAIN.set(None);
        watchdog();
        STAGE.store(0, Ordering::Relaxed);
        IN_FLIGHT.store(epoch().elapsed().as_micros() as u64 + 1, Ordering::Relaxed);
    }
}

/// When the present under way began (µs since [`epoch`] plus one; 0: none), for the watchdog.
static IN_FLIGHT: AtomicU64 = AtomicU64::new(0);
/// The last part the present under way finished, plus one (0: none yet); [`IN_PRESENT`] while in
/// the swap chain's `Present`.
static STAGE: AtomicU64 = AtomicU64::new(0);
const IN_PRESENT: u64 = u64::MAX;

/// The thread that owns the swap chain's window (the title's window thread; 0 until known).
/// DXGI may send that window a message from inside `Present` and wait for the answer; if the
/// window's thread is itself waiting for our present (its present turn), neither moves.
static WINDOW_THREAD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// When the window's thread began waiting for its present turn (µs since [`epoch`] plus one; 0:
/// not waiting); its waits and µs since the last [`line`].
static OWNER_WAITING: AtomicU64 = AtomicU64::new(0);
static OWNER_WAITS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

#[cfg(windows)]
fn on_window_thread() -> bool {
    let window = WINDOW_THREAD.load(Ordering::Relaxed);
    // SAFETY: a plain query.
    window != 0 && window == unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

/// The title's present begins waiting for its turn (`queue.rs`); `true` when the thread is the
/// window's and the wait is being watched ([`turn_wait_end`] then).
#[cfg(windows)]
pub(crate) fn turn_wait_begin() -> bool {
    if !on() || !on_window_thread() {
        return false;
    }
    OWNER_WAITING.store(epoch().elapsed().as_micros() as u64 + 1, Ordering::Relaxed);
    true
}

#[cfg(windows)]
pub(crate) fn turn_wait_end() {
    let since = OWNER_WAITING.swap(0, Ordering::Relaxed);
    if since != 0 {
        OWNER_WAITS[0].fetch_add(1, Ordering::Relaxed);
        OWNER_WAITS[1].fetch_add((epoch().elapsed().as_micros() as u64).saturating_sub(since - 1), Ordering::Relaxed);
    }
}

/// The swap chain's window (0 until known).
static WINDOW_HWND: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Whether the window's thread answers a message now: `WM_NULL` sent with a 100 ms timeout (from
/// the watchdog, never from the presenting thread). DXGI's waits on that thread show here.
#[cfg(windows)]
fn window_answers() -> String {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsHungAppWindow, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_NULL};
    let hwnd = WINDOW_HWND.load(Ordering::Relaxed);
    if hwnd == 0 {
        return "window unknown".to_string();
    }
    let h = hwnd as windows_sys::Win32::Foundation::HWND;
    let began = Instant::now();
    let mut result = 0usize;
    // SAFETY: a bounded message to our swap chain's window.
    let ok = unsafe { SendMessageTimeoutW(h, WM_NULL, 0, 0, SMTO_ABORTIFHUNG, 100, &mut result) } != 0;
    // SAFETY: a plain query.
    let hung = unsafe { IsHungAppWindow(h) } != 0;
    if ok {
        format!("window answers in {:.1} ms (hung {hung})", began.elapsed().as_secs_f64() * 1000.0)
    } else {
        format!("window does not answer within 100 ms (hung {hung})")
    }
}

#[cfg(not(windows))]
fn window_answers() -> String {
    String::new()
}

fn owner_text() -> String {
    let text = owner_turn_text();
    format!("{text}; {}", window_answers())
}

fn owner_turn_text() -> String {
    match OWNER_WAITING.load(Ordering::Relaxed) {
        0 => format!("window thread {} not waiting for its present turn", WINDOW_THREAD.load(Ordering::Relaxed)),
        since => format!(
            "window thread {} waiting for its present turn for {:.1} ms",
            WINDOW_THREAD.load(Ordering::Relaxed),
            (epoch().elapsed().as_micros() as u64).saturating_sub(since - 1) as f64 / 1000.0
        ),
    }
}

/// The swap chain's `Present` is called now.
pub(crate) fn entering_present() {
    if on() {
        STAGE.store(IN_PRESENT, Ordering::Relaxed);
    }
}

fn stage_text(stage: u64) -> String {
    match stage {
        0 => "none".to_string(),
        IN_PRESENT => "inside the swap chain's Present".to_string(),
        n => format!("{} done", NAMES.get(n as usize - 1).copied().unwrap_or("?")),
    }
}

/// Starts the watchdog thread once.
fn watchdog() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new().name("victory-present-watch".into()).spawn(|| {
            let mut told_at = 0u64;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(100));
                let threshold_us = MS.get() * 1000;
                let since = IN_FLIGHT.load(Ordering::Relaxed);
                if threshold_us == 0 || since == 0 {
                    told_at = 0;
                    continue;
                }
                let now = epoch().elapsed().as_micros() as u64;
                let us = now.saturating_sub(since - 1);
                if us < threshold_us || now.saturating_sub(told_at) < 1_000_000 {
                    continue;
                }
                told_at = now;
                #[cfg(windows)]
                let (jobs, reached, signalled) = crate::host::send_thread::probe();
                #[cfg(not(windows))]
                let (jobs, reached, signalled) = (0, 0, 0);
                tracing::info!(
                    "{}; {}",
                    in_flight_line(MS.get(), us, STAGE.load(Ordering::Relaxed), send_in_job_ms(), jobs, reached, signalled),
                    owner_text()
                );
            }
        });
    });
}

fn in_flight_line(ms: u64, us: u64, stage: u64, send_ms: f64, jobs: u64, reached: u64, signalled: u64) -> String {
    let jobs = if jobs == u64::MAX { "its queue's lock held".to_string() } else { format!("{jobs} jobs held") };
    format!(
        "present in flight (VICTORY_PRESENT_PROBE={ms}): {:.1} ms so far, last part: {}; victory-send {jobs}, {send_ms:.1} ms in its job; card fence reached {reached} of {signalled} signalled",
        us as f64 / 1000.0,
        stage_text(stage)
    )
}

/// `us` of a part of the present on this thread.
pub(crate) fn part(p: Part, us: u64) {
    if on() {
        let mut t = TAKEN.get();
        t[p as usize] += us;
        TAKEN.set(t);
        STAGE.store(p as u64 + 1, Ordering::Relaxed);
    }
}

pub(crate) fn chain(c: Chain) {
    CHAIN.set(Some(c));
}

/// When `victory-send` began its current job (µs since [`epoch`] plus one; 0 while idle).
static SEND_SINCE: AtomicU64 = AtomicU64::new(0);

fn epoch() -> Instant {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

pub(crate) fn send_began(name: &str) {
    if name == "victory-send" {
        SEND_SINCE.store(epoch().elapsed().as_micros() as u64 + 1, Ordering::Relaxed);
    }
}

pub(crate) fn send_ended(name: &str) {
    if name == "victory-send" {
        SEND_SINCE.store(0, Ordering::Relaxed);
    }
}

/// How long `victory-send` has been in its current job, in ms (0 while idle).
pub(crate) fn send_in_job_ms() -> f64 {
    match SEND_SINCE.load(Ordering::Relaxed) {
        0 => 0.0,
        since => (epoch().elapsed().as_micros() as u64).saturating_sub(since - 1) as f64 / 1000.0,
    }
}

/// Since the last [`line`]: presents probed, those over the threshold, and the longest one.
struct Window {
    presents: u64,
    slow: u64,
    longest: Option<(u64, [u64; PARTS])>,
}

static WINDOW: Mutex<Window> = Mutex::new(Window {
    presents: 0,
    slow: 0,
    longest: None,
});

/// `queue::present_now` ends: frame `frame`'s present is told when it took the threshold or more.
pub(crate) fn end(frame: u64) {
    IN_FLIGHT.store(0, Ordering::Relaxed);
    let Some(began) = BEGAN.take() else {
        return;
    };
    let threshold_ms = MS.get();
    if threshold_ms == 0 {
        return;
    }
    let total_us = began.elapsed().as_micros() as u64;
    let taken = TAKEN.get();
    let slow = total_us >= threshold_ms * 1000;
    {
        let mut w = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
        w.presents += 1;
        w.slow += u64::from(slow);
        if w.longest.is_none_or(|(us, _)| total_us > us) {
            w.longest = Some((total_us, taken));
        }
    }
    if slow {
        tracing::info!(
            "{}",
            slow_line(threshold_ms, frame, total_us, &taken, CHAIN.get())
        );
    }
}

fn parts_text(total_us: u64, taken: &[u64; PARTS]) -> String {
    let rest = total_us.saturating_sub(taken.iter().sum());
    let mut s = String::new();
    for (name, us) in NAMES.iter().zip(taken) {
        s.push_str(&format!("{name} {:.1}, ", *us as f64 / 1000.0));
    }
    s.push_str(&format!("the rest {:.1} ms", rest as f64 / 1000.0));
    s
}

fn slow_line(
    threshold_ms: u64,
    frame: u64,
    total_us: u64,
    taken: &[u64; PARTS],
    chain: Option<Chain>,
) -> String {
    let mut s = format!(
        "slow present (VICTORY_PRESENT_PROBE={threshold_ms}): frame {frame}, {:.1} ms in the present: {}",
        total_us as f64 / 1000.0,
        parts_text(total_us, taken)
    );
    match chain {
        None => s.push_str("; no swap chain Present on this thread"),
        Some(c) => s.push_str(&format!(
            "; Present hr {:#010x} sync {}, present count {} -> {}, frame statistics hr {:#010x} present {} refresh {} sync refresh {}; \
             card fence reached {} of {} signalled at entry, {} at exit; victory-send {} jobs held, {:.1} ms in its job; \
             window foreground {} minimised {} visible {} {}x{}, {} buffers, flags {:#x} (waitable {})",
            c.hr as u32,
            c.sync,
            c.count_before,
            c.count_after,
            c.stats_hr as u32,
            c.stats[0],
            c.stats[1],
            c.stats[2],
            c.card[0],
            c.card[1],
            c.card[2],
            c.send_jobs,
            c.send_in_job_ms,
            c.foreground,
            c.iconic,
            c.visible,
            c.size.0,
            c.size.1,
            c.buffers,
            c.flags,
            c.flags & WAITABLE != 0,
        )),
    }
    s
}

/// `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT`.
const WAITABLE: u32 = 0x40;

/// With each `frame pacing:` window.
pub(crate) fn line() {
    let w = {
        let mut w = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(
            &mut *w,
            Window {
                presents: 0,
                slow: 0,
                longest: None,
            },
        )
    };
    if !on() || w.presents == 0 {
        return;
    }
    let (us, taken) = w.longest.unwrap_or_default();
    tracing::info!(
        "present probe (VICTORY_PRESENT_PROBE={}): {} presents, {} slow; longest {:.1} ms: {}; the window's thread {} waited for its present turn {} times, {:.1} ms",
        MS.get(),
        w.presents,
        w.slow,
        us as f64 / 1000.0,
        parts_text(us, &taken),
        WINDOW_THREAD.load(Ordering::Relaxed),
        OWNER_WAITS[0].swap(0, Ordering::Relaxed),
        OWNER_WAITS[1].swap(0, Ordering::Relaxed) as f64 / 1000.0
    );
}

/// The swap chain's and the window's state around a `Present`, with the probe on.
#[cfg(windows)]
pub(crate) mod around {
    use super::Chain;
    use windows::Win32::Graphics::Dxgi::*;

    /// Before `Present`: the present count, the card, `victory-send`.
    pub(crate) fn before(swap_chain: &IDXGISwapChain3, sync: u32) -> Chain {
        if super::WINDOW_THREAD.load(std::sync::atomic::Ordering::Relaxed) == 0 {
            // SAFETY: our swap chain; a plain query of its window's thread (no message).
            if let Ok(hwnd) = unsafe { swap_chain.GetHwnd() } {
                let tid = unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                        hwnd.0 as windows_sys::Win32::Foundation::HWND,
                        std::ptr::null_mut(),
                    )
                };
                super::WINDOW_THREAD.store(tid, std::sync::atomic::Ordering::Relaxed);
                super::WINDOW_HWND.store(hwnd.0 as usize, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let (send_jobs, reached, signalled) = crate::host::send_thread::probe();
        Chain {
            // SAFETY: our swap chain.
            count_before: unsafe { swap_chain.GetLastPresentCount() }.unwrap_or(0),
            card: [reached, signalled, 0],
            send_jobs,
            send_in_job_ms: super::send_in_job_ms(),
            sync,
            ..Chain::default()
        }
    }

    /// After `Present` returned `hr`: the rest, only when the present was slow enough to be told
    /// (the window and statistics calls are not made on every frame).
    pub(crate) fn after(
        swap_chain: &IDXGISwapChain3,
        mut c: Chain,
        hr: windows::core::HRESULT,
        slow: bool,
    ) -> Chain {
        c.hr = hr.0;
        // SAFETY: our swap chain.
        c.count_after = unsafe { swap_chain.GetLastPresentCount() }.unwrap_or(0);
        c.card[2] = crate::host::send_thread::probe().1;
        if !slow {
            return c;
        }
        let mut stats = DXGI_FRAME_STATISTICS::default();
        // SAFETY: our swap chain; `stats` is written.
        c.stats_hr = match unsafe { swap_chain.GetFrameStatistics(&mut stats) } {
            Ok(()) => 0,
            Err(e) => e.code().0,
        };
        c.stats = [
            stats.PresentCount,
            stats.PresentRefreshCount,
            stats.SyncRefreshCount,
        ];
        // SAFETY: our swap chain.
        if let Ok(desc) = unsafe { swap_chain.GetDesc1() } {
            c.size = (desc.Width, desc.Height);
            c.buffers = desc.BufferCount;
            c.flags = desc.Flags as u32;
        }
        // SAFETY: our swap chain.
        if let Ok(hwnd) = unsafe { swap_chain.GetHwnd() } {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                GetForegroundWindow, IsIconic, IsWindowVisible,
            };
            let h = hwnd.0 as windows_sys::Win32::Foundation::HWND;
            // SAFETY: plain window queries on our window.
            unsafe {
                c.foreground = GetForegroundWindow() == h;
                c.iconic = IsIconic(h) != 0;
                c.visible = IsWindowVisible(h) != 0;
            }
        }
        c
    }
}

/// Whether the present so far (from [`begin`]) has taken the threshold: `after` then reads the rest.
pub(crate) fn slow_so_far() -> bool {
    let ms = MS.get();
    ms > 0
        && BEGAN
            .get()
            .is_some_and(|b| b.elapsed().as_micros() as u64 >= ms * 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_PRESENT_PROBE", "250", on, false, true);
    }

    #[test]
    fn a_slow_present_names_each_part_and_the_rest() {
        let mut taken = [0u64; PARTS];
        taken[Part::SendWait as usize] = 40_000;
        taken[Part::Present as usize] = 5_700_000;
        let c = Chain {
            hr: 0x087A_0001,
            count_before: 10,
            count_after: 11,
            card: [100, 104, 104],
            send_jobs: 2,
            send_in_job_ms: 12.5,
            buffers: 2,
            flags: 0x800,
            ..Chain::default()
        };
        let line = slow_line(250, 8111, 5_845_300, &taken, Some(c));
        assert!(
            line.starts_with(
                "slow present (VICTORY_PRESENT_PROBE=250): frame 8111, 5845.3 ms in the present: settle sent-ahead 0.0, queues run out 0.0, hold 0.0, send-thread wait 40.0, DLSS-G before 0.0, Present 5700.0, Reflex/DLSS-G after 0.0, the rest 105.3 ms; Present hr 0x087a0001 sync 0, present count 10 -> 11"
            ),
            "{line}"
        );
        assert!(line.contains("card fence reached 100 of 104 signalled at entry, 104 at exit; victory-send 2 jobs held, 12.5 ms in its job"), "{line}");
        assert!(
            line.ends_with("2 buffers, flags 0x800 (waitable false)"),
            "{line}"
        );
        assert!(
            slow_line(250, 1, 300_000, &[0; PARTS], None)
                .ends_with("the rest 300.0 ms; no swap chain Present on this thread")
        );
    }

    #[test]
    fn a_present_in_flight_says_where_it_stands() {
        let line = in_flight_line(250, 3_456_700, IN_PRESENT, 0.0, 0, 7, 9);
        assert_eq!(
            line,
            "present in flight (VICTORY_PRESENT_PROBE=250): 3456.7 ms so far, last part: inside the swap chain's Present; victory-send 0 jobs held, 0.0 ms in its job; card fence reached 7 of 9 signalled"
        );
        let line = in_flight_line(250, 300_000, Part::Hold as u64 + 1, 12.5, u64::MAX, 9, 9);
        assert!(line.contains("last part: hold done; victory-send its queue's lock held, 12.5 ms in its job"), "{line}");
        assert!(in_flight_line(250, 300_000, 0, 0.0, 1, 0, 0).contains("last part: none;"));
    }
}
