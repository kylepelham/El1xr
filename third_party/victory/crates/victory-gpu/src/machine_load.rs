//! (El1xr, #273) `VICTORY_MACHINE_LOAD=1` (live; off unless set): a `machine load:` line every
//! five seconds beside the ram line, for the run-to-run noise census. Base-like runs of one build
//! and save swung 18 to 24.5 fps (`train_b5z`/`train_b5aa`): the card was 44 to 57% busy whatever
//! the fps, and every part of the submitting thread's preparing grew together in the slow runs
//! (`run_other`, `batch_flush`, `ask_once`, `sync_heaps` about 10% each), which is the CPU running
//! slower or shared, and nothing in the log said which. The line gives the machine's CPU load,
//! ours and the other programs', the CPU's clock against its nominal one, and the other programs
//! taking the most CPU, by name.

use std::sync::Mutex;
use std::time::Instant;

use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::Performance::*;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes, GetSystemTimes};

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_MACHINE_LOAD");

/// Whether `VICTORY_MACHINE_LOAD=1` is set (live).
pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// `PDH_FMT_NOCAP100`: values over 100 (a program on several cores, a clock over nominal) kept.
const NOCAP100: u32 = 0x8000;

/// Other programs named on the line.
const TOP: usize = 4;

fn ft(t: FILETIME) -> u64 {
    u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)
}

/// The machine's busy share between two `(idle, kernel + user)` readings of `GetSystemTimes`
/// (kernel time includes idle), in percent.
fn busy_percent(before: (u64, u64), now: (u64, u64)) -> f64 {
    let (di, dt) = (now.0.saturating_sub(before.0), now.1.saturating_sub(before.1));
    if dt == 0 {
        0.0
    } else {
        (dt - di.min(dt)) as f64 * 100.0 / dt as f64
    }
}

/// The other programs by CPU, in cores: `\Process(*)\% Processor Time` instances (percent of one
/// core) summed by program (`rustc#3` is `rustc`), without `_Total`, `Idle` and `own`, the most
/// first, at most `n`.
fn top_others(items: &[(String, f64)], own: &str, n: usize) -> Vec<(String, f64)> {
    let mut by: Vec<(String, f64)> = Vec::new();
    for (name, pct) in items {
        let base = name.split('#').next().unwrap_or(name);
        if base == "_Total" || base == "Idle" || base.eq_ignore_ascii_case(own) || !pct.is_finite() {
            continue;
        }
        match by.iter_mut().find(|(b, _)| b == base) {
            Some(e) => e.1 += pct / 100.0,
            None => by.push((base.to_owned(), pct / 100.0)),
        }
    }
    by.sort_by(|a, b| b.1.total_cmp(&a.1));
    by.truncate(n);
    by
}

/// A PDH query with the counters the line reads.
struct Pdh {
    query: *mut std::ffi::c_void,
    clock: *mut std::ffi::c_void,
    procs: *mut std::ffi::c_void,
}

// SAFETY: the handles are only used under `STATE`'s lock.
unsafe impl Send for Pdh {}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

impl Pdh {
    fn new() -> Option<Self> {
        let (mut query, mut clock, mut procs) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        let clock_path = wide(r"\Processor Information(_Total)\% Processor Performance");
        let procs_path = wide(r"\Process(*)\% Processor Time");
        // SAFETY: out handles and NUL-terminated paths.
        unsafe {
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                return None;
            }
            PdhAddEnglishCounterW(query, clock_path.as_ptr(), 0, &mut clock);
            PdhAddEnglishCounterW(query, procs_path.as_ptr(), 0, &mut procs);
            PdhCollectQueryData(query);
        }
        Some(Pdh { query, clock, procs })
    }

    /// The CPU's clock in percent of nominal, and the processes' CPU by name.
    fn read(&self) -> (Option<f64>, Vec<(String, f64)>) {
        // SAFETY: live handles; the sizing call, then a buffer of the size it named (8-aligned).
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return (None, Vec::new());
            }
            let clock = (!self.clock.is_null())
                .then(|| {
                    let mut v: PDH_FMT_COUNTERVALUE = std::mem::zeroed();
                    (PdhGetFormattedCounterValue(self.clock, PDH_FMT_DOUBLE | NOCAP100, std::ptr::null_mut(), &mut v) == 0
                        && (v.CStatus == 0 || v.CStatus == 1))
                        .then(|| v.Anonymous.doubleValue)
                })
                .flatten();
            let mut procs = Vec::new();
            if !self.procs.is_null() {
                let (mut size, mut count) = (0u32, 0u32);
                PdhGetFormattedCounterArrayW(self.procs, PDH_FMT_DOUBLE | NOCAP100, &mut size, &mut count, std::ptr::null_mut());
                if size > 0 {
                    let mut buf = vec![0u64; (size as usize).div_ceil(8)];
                    let items = buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
                    if PdhGetFormattedCounterArrayW(self.procs, PDH_FMT_DOUBLE | NOCAP100, &mut size, &mut count, items) == 0 {
                        for i in 0..count as usize {
                            let item = &*items.add(i);
                            if item.FmtValue.CStatus != 0 && item.FmtValue.CStatus != 1 {
                                continue;
                            }
                            let len = (0..).take_while(|&k| *item.szName.add(k) != 0).count();
                            let name = String::from_utf16_lossy(std::slice::from_raw_parts(item.szName, len));
                            procs.push((name, item.FmtValue.Anonymous.doubleValue));
                        }
                    }
                }
            }
            (clock, procs)
        }
    }
}

struct State {
    pdh: Option<Pdh>,
    system: (u64, u64),
    ours: u64,
    at: Instant,
    own: String,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn system_times() -> (u64, u64) {
    let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut idle, mut kernel, mut user) = (z, z, z);
    // SAFETY: plain out-parameters.
    unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
    (ft(idle), ft(kernel) + ft(user))
}

fn own_times() -> u64 {
    let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut exited, mut kernel, mut user) = (z, z, z, z);
    // SAFETY: our own process and plain out-parameters.
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) };
    ft(kernel) + ft(user)
}

/// Called every five seconds from the ram line: one `machine load:` line when on (the first
/// call only takes the readings the next compares with).
pub(crate) fn log() {
    if !on() {
        return;
    }
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let (system, ours, at) = (system_times(), own_times(), Instant::now());
    let Some(s) = guard.as_mut() else {
        let own = std::env::current_exe()
            .ok()
            .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_default();
        *guard = Some(State { pdh: Pdh::new(), system, ours, at, own });
        return;
    };
    let cpus = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
    let busy = busy_percent(s.system, system);
    let secs = at.duration_since(s.at).as_secs_f64().max(1e-3);
    // FILETIME is in 100 ns.
    let ours_cores = ours.saturating_sub(s.ours) as f64 / 1e7 / secs;
    let ours_pct = (ours_cores * 100.0 / cpus).min(100.0);
    let others_pct = (busy - ours_pct).max(0.0);
    let (clock, procs) = s.pdh.as_ref().map_or((None, Vec::new()), Pdh::read);
    let top = top_others(&procs, &s.own, TOP);
    (s.system, s.ours, s.at) = (system, ours, at);
    drop(guard);
    let top_txt: Vec<String> = top.iter().map(|(n, c)| format!("{n} {c:.1}")).collect();
    tracing::info!(
        "machine load: cpu {busy:.0}% of {cpus:.0} (ours {ours_pct:.0}% = {ours_cores:.1} cores, others {others_pct:.0}% = {:.1} cores), clock {} of nominal; others by cores: [{}]",
        others_pct * cpus / 100.0,
        clock.map_or_else(|| "?".to_owned(), |c| format!("{c:.0}%")),
        top_txt.join(", ")
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_live_and_off_by_default() {
        assert!(!on());
        victory_core::settings::check_live("VICTORY_MACHINE_LOAD", "1", on, false, true);
    }

    #[test]
    fn busy_is_the_share_not_idle() {
        assert_eq!(busy_percent((100, 1000), (100, 1000)), 0.0);
        assert!((busy_percent((0, 0), (750, 1000)) - 25.0).abs() < 1e-9);
        assert!((busy_percent((0, 0), (0, 1000)) - 100.0).abs() < 1e-9);
    }

    #[test]
    fn others_are_summed_by_program_without_us_idle_and_total() {
        let items = [
            ("_Total", 3200.0),
            ("Idle", 1500.0),
            ("victory", 900.0),
            ("rustc", 250.0),
            ("rustc#1", 180.0),
            ("rustc#2", 70.0),
            ("MsMpEng", 120.0),
            ("victory_shader-0ab1", 95.0),
            ("chrome", 30.0),
            ("explorer", 2.0),
        ]
        .map(|(n, v)| (n.to_owned(), v));
        let top = top_others(&items, "victory", 4);
        let names: Vec<&str> = top.iter().map(|t| t.0.as_str()).collect();
        assert_eq!(names, ["rustc", "MsMpEng", "victory_shader-0ab1", "chrome"]);
        assert!((top[0].1 - 5.0).abs() < 1e-9);
        assert!((top[1].1 - 1.2).abs() < 1e-9);
    }
}
