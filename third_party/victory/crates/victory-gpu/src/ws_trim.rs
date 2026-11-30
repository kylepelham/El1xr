//! (lowmem #463) `VICTORY_WS_TRIM=1` (Live, off by default): when the PC's free memory falls
//! under a line (`VICTORY_WS_TRIM_MB`, else a tenth of the PC's memory within 3 and 8 GiB), the
//! process's working set is emptied on a thread of its own (`EmptyWorkingSet`): the pages it
//! does not touch go to Windows' standby list, where a page touched again comes back without
//! the disk while it is still there. Nothing is freed or changed; pages locked for the card are
//! not taken. Again no sooner than 30 s later, 2 minutes when the last gave back under 512 MB.
//!
//! Windows takes such pages itself when memory runs out, but late and from every program at
//! once (a long stand-still on a 31 GB PC). Port of KyleS98/VIctory-Neo 87f89c50 (GPL-3.0:
//! the line, the rests, the thread; there a 40.0 GB working set went to 2.3 GB, 13.1 GB of it
//! the display driver's mapped shader cache, no frame over 62 ms after).
//! Line: `working set trim:`.
//!
//! Not while the display driver makes pipelines (Neo 18231b9b/c14deeac, `driver_quiet`): a trim
//! waits until no host pipeline was made or loaded for `VICTORY_WS_TRIM_QUIET_S` seconds (Live,
//! 10 by default as there; 0: no wait, as before) and none waits to be made. Neo's trims in the
//! first 90 s stood the game still about 101 s in 3 runs of 35.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use victory_core::settings::Live;

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

static ON: Live = Live::flag("VICTORY_WS_TRIM");
static MB: Live = Live::new("VICTORY_WS_TRIM_MB", |v| {
    v.and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0)
});

static QUIET_S: Live = Live::new("VICTORY_WS_TRIM_QUIET_S", |v| {
    v.and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(10).min(3600)
});
/// Trims held back while the driver was making pipelines.
static HELD: AtomicU64 = AtomicU64::new(0);

/// Whether the driver has been left alone long enough: `quiet` ms against `wait_s`.
fn quiet_enough(quiet: u64, wait_s: u64) -> bool {
    quiet >= wait_s * 1000
}

static BUSY: AtomicBool = AtomicBool::new(false);
/// When the last trim ended (ms; 0: none yet), and what it gave back, bytes.
static LAST: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static DONE: AtomicU64 = AtomicU64::new(0);

/// The free-memory line in bytes on a PC of `total` bytes (`mb`: asked, 0 for the default).
fn line(total: u64, mb: u64) -> u64 {
    if mb > 0 {
        mb * MIB
    } else {
        (total / 10).clamp(3 * GIB, 8 * GIB)
    }
}

/// How long after a trim that gave back `gave` bytes the next may come, ms.
fn rest(gave: u64) -> u64 {
    if gave < 512 * MIB { 120_000 } else { 30_000 }
}

/// Whether a trim is due: on, under the line, rested.
fn due(free: u64, total: u64, now: u64) -> bool {
    if free >= line(total, MB.get()) {
        return false;
    }
    let last = LAST[0].load(Relaxed);
    last == 0 || now.saturating_sub(last) >= rest(LAST[1].load(Relaxed))
}

fn working_set() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: our own process and a sized structure.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    c.WorkingSetSize as u64
}

/// Asked with the PC's free and whole memory (the commit line, every 5 s).
pub(crate) fn look(free: u64, total: u64, quiet: u64) {
    if !ON.get_bool() || !due(free, total, crate::host::now_ms().max(1)) {
        return;
    }
    if !quiet_enough(quiet, QUIET_S.get()) {
        let n = HELD.fetch_add(1, Relaxed) + 1;
        if n.is_power_of_two() {
            tracing::info!(
                held = n,
                quiet_ms = quiet,
                "working set trim held back: the display driver is making pipelines (VICTORY_WS_TRIM_QUIET_S)"
            );
        }
        return;
    }
    if BUSY.swap(true, Relaxed)
    {
        return;
    }
    let spawned = std::thread::Builder::new().name("victory-ws-trim".into()).spawn(move || {
        use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let (set, began) = (working_set(), std::time::Instant::now());
        // SAFETY: our own process; pages leave its working set, what they hold is unchanged.
        let ok = unsafe { K32EmptyWorkingSet(GetCurrentProcess()) } != 0;
        let took = began.elapsed().as_millis();
        let after = crate::host::available_physical_ram().unwrap_or(free);
        let gave = after.saturating_sub(free);
        let n = DONE.fetch_add(1, Relaxed) + 1;
        tracing::warn!(
            "working set trim (VICTORY_WS_TRIM): {} MB free under the line of {} MB; {} -> {} MB in the working set in {took} ms, {} MB free now{} ({n} so far)",
            free / MIB,
            line(total, MB.get()) / MIB,
            set / MIB,
            working_set() / MIB,
            after / MIB,
            if ok { "" } else { "; Windows refused" },
        );
        LAST[1].store(gave, Relaxed);
        LAST[0].store(crate::host::now_ms().max(1), Relaxed);
        BUSY.store(false, Relaxed);
    });
    if spawned.is_err() {
        BUSY.store(false, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_is_a_tenth_within_three_and_eight_gib_or_as_asked() {
        assert_eq!(line(64 * GIB, 0), 64 * GIB / 10);
        assert_eq!(line(16 * GIB, 0), 3 * GIB);
        assert_eq!(line(128 * GIB, 0), 8 * GIB);
        assert_eq!(line(64 * GIB, 12_000), 12_000 * MIB);
        assert_eq!(rest(100 * MIB), 120_000);
        assert_eq!(rest(GIB), 30_000);
    }

    #[test]
    fn no_trim_until_the_driver_is_left_alone() {
        assert!(!quiet_enough(0, 10));
        assert!(!quiet_enough(9_999, 10));
        assert!(quiet_enough(10_000, 10));
        assert!(quiet_enough(0, 0), "0: no wait");
        victory_core::settings::check_live("VICTORY_WS_TRIM_QUIET_S", "0", || QUIET_S.get(), 10, 0);
    }

    #[test]
    fn the_switch_is_live_and_defaults_off() {
        victory_core::settings::check_live("VICTORY_WS_TRIM", "1", || ON.get_bool(), false, true);
    }
}
