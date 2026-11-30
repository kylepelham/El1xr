//! (auditfix #506) `SetEventOnCompletion` with a null event: the documented form that
//! blocks the caller until the fence reaches the value.
//!
//! Before, an unreached value returned `E_NOTIMPL` at once (or after settling and 250 ms
//! with submissions sent late), and a title that does not check the result read buffers
//! the card had not finished. `VICTORY_FENCE_NULL_BLOCK=<ms>` (live; 0: off, as before)
//! blocks it until the value is reached, at most that long (a WARN line when it gives up).
//! The thread that runs the queues' lines is never blocked: it is what moves the fences.
//!
//! Counted in both modes (line `fence null-event waits:`), so a run without the switch
//! says how often the title takes this path and how long it stood there.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

static CAP_MS: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_FENCE_NULL_BLOCK", |v| {
        v.and_then(|v| v.trim().parse().ok()).unwrap_or(0)
    });

/// How long a null-event wait on this thread may block: `None` with the switch off and
/// on the thread that runs the queues' lines.
pub(crate) fn cap() -> Option<Duration> {
    let ms = CAP_MS.get();
    #[cfg(windows)]
    if crate::queue::on_lines_thread() {
        return None;
    }
    (ms > 0).then(|| Duration::from_millis(ms))
}

/// Calls, of them timed out, microseconds waited in all, the longest.
static WAITS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// When the last summary line was written (milliseconds since start, plus one).
static TOLD: AtomicU64 = AtomicU64::new(0);
const TELL_EVERY_MS: u64 = 10_000;

/// A null-event wait for `value` that stood `waited` and reached it or not; `blocked`:
/// whether it was this module's wait ([`cap`]) or the old one.
pub(crate) fn waited(value: u64, waited: Duration, reached: bool, blocked: bool) {
    let us = waited.as_micros() as u64;
    let n = WAITS[0].fetch_add(1, Ordering::Relaxed) + 1;
    if !reached {
        WAITS[1].fetch_add(1, Ordering::Relaxed);
    }
    WAITS[2].fetch_add(us, Ordering::Relaxed);
    WAITS[3].fetch_max(us, Ordering::Relaxed);
    if blocked && !reached && WAITS[1].load(Ordering::Relaxed) <= 16 {
        tracing::warn!(
            value,
            waited_ms = us / 1000,
            "fence null-event wait gave up at its cap (VICTORY_FENCE_NULL_BLOCK): the title runs on"
        );
    }
    let now = victory_core::settings::started().elapsed().as_millis() as u64 + 1;
    let told = TOLD.load(Ordering::Relaxed);
    if (n <= 4 || now.saturating_sub(told) >= TELL_EVERY_MS)
        && TOLD
            .compare_exchange(told, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    {
        tracing::info!(
            "fence null-event waits: {n} in all, {} timed out, {:.1} ms waited in all, longest {:.1} ms (VICTORY_FENCE_NULL_BLOCK={} ms, this one {})",
            WAITS[1].load(Ordering::Relaxed),
            WAITS[2].load(Ordering::Relaxed) as f64 / 1000.0,
            WAITS[3].load(Ordering::Relaxed) as f64 / 1000.0,
            CAP_MS.get(),
            if blocked { "blocked" } else { "as before" }
        );
    }
}

#[cfg(test)]
pub(crate) fn taken() -> [u64; 4] {
    std::array::from_fn(|i| WAITS[i].load(Ordering::Relaxed))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The tests that change the switch, one at a time.
    pub(crate) static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn the_cap_is_live() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        victory_core::settings::check_live(
            "VICTORY_FENCE_NULL_BLOCK",
            "5000",
            cap,
            None,
            Some(Duration::from_millis(5000)),
        );
    }
}
