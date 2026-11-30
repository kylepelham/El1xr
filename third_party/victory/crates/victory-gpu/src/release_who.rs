//! (threadplace, #528, fps audit round 7 #16) `VICTORY_RELEASE_HANDOFF=0|count|1` (Live, off by
//! default): who runs the queues' held submissions ([`crate::queue`]'s `release_held`).
//!
//! With the submissions on a thread of their own (`VICTORY_ASYNC_SUBMIT=1`), whichever caller wins
//! the lines' lock runs them, preparing and sending each submission itself: the submitting thread,
//! but also a title thread whose fence signal or fence wait looked (`crate::fence`), and the
//! late-wait thread. A title thread then does submit work on its own critical path.
//!
//! - `count`: a line once a second, `submission releases per second (VICTORY_RELEASE_HANDOFF)`:
//!   how many runs and how long, by the submitting thread, by title threads, by our other threads,
//!   and how many were handed to the submitting thread.
//! - `1`: counts too, and a caller that is not the submitting thread wakes it and goes, as one that
//!   finds the lines' lock taken already does. A present that runs the lines out (`all`) still runs
//!   them itself. The order is the lock's, as before.
//!
//! Not in the cache key: no shader or pipeline output.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use victory_core::settings::Live;

static HANDOFF: Live = Live::new("VICTORY_RELEASE_HANDOFF", parse);

/// 0 off, 1 `count`, 2 hand off (and count).
fn parse(v: Option<&str>) -> u64 {
    match v.map(str::trim) {
        Some(v) if v.eq_ignore_ascii_case("count") => 1,
        Some("1") => 2,
        _ => 0,
    }
}

/// Runs and nanoseconds, by the submitting thread, title threads and our other threads.
static RUNS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static NANOS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static HANDED: AtomicU64 = AtomicU64::new(0);
/// Milliseconds since [`origin`] at the last line.
static LAST_MS: AtomicU64 = AtomicU64::new(0);

fn origin() -> Instant {
    static AT: OnceLock<Instant> = OnceLock::new();
    *AT.get_or_init(Instant::now)
}

/// Whether a caller that is not the submitting thread (`releaser` false) leaves the lines to it.
pub(crate) fn hand_off(releaser: bool) -> bool {
    if releaser || HANDOFF.get() != 2 {
        return false;
    }
    HANDED.fetch_add(1, Relaxed);
    line();
    true
}

/// One run of the lines, timed while it lives (with the switch on).
pub(crate) struct Run {
    start: Option<Instant>,
    by: usize,
}

/// A run of the lines starts on this thread (`releaser`: the submitting thread's own).
pub(crate) fn running(releaser: bool) -> Run {
    if releaser {
        crate::submit_class::tick();
    }
    if HANDOFF.get() == 0 {
        return Run { start: None, by: 0 };
    }
    let by = if releaser {
        0
    } else if std::thread::current()
        .name()
        .is_some_and(|n| n.starts_with("victory-"))
    {
        2
    } else {
        1
    };
    Run {
        start: Some(Instant::now()),
        by,
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let Some(start) = self.start else {
            return;
        };
        RUNS[self.by].fetch_add(1, Relaxed);
        NANOS[self.by].fetch_add(start.elapsed().as_nanos() as u64, Relaxed);
        line();
    }
}

/// The line, at most once a second.
fn line() {
    let now = origin().elapsed().as_millis() as u64;
    let last = LAST_MS.load(Relaxed);
    if now < last + 1000
        || LAST_MS
            .compare_exchange(last, now, Relaxed, Relaxed)
            .is_err()
    {
        return;
    }
    let secs = (now - last) as f64 / 1000.0;
    let take = |i: usize| {
        let runs = RUNS[i].swap(0, Relaxed) as f64 / secs;
        let ms = NANOS[i].swap(0, Relaxed) as f64 / 1e6 / secs;
        (runs, ms)
    };
    let (submit, title, ours) = (take(0), take(1), take(2));
    let handed = HANDED.swap(0, Relaxed) as f64 / secs;
    tracing::info!(
        "submission releases per second (VICTORY_RELEASE_HANDOFF): by the submit thread {:.1} in {:.2} ms, by title threads {:.1} in {:.2} ms, by our other threads {:.1} in {:.2} ms, handed to the submit thread {handed:.1}",
        submit.0,
        submit.1,
        title.0,
        title.1,
        ours.0,
        ours.1
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_other_threads_hand_off_and_only_with_the_switch() {
        assert_eq!(parse(Some("count")), 1);
        assert_eq!(parse(Some(" 1 ")), 2);
        assert_eq!(parse(Some("0")), 0);
        assert_eq!(parse(None), 0);
        if std::env::var_os("VICTORY_RELEASE_HANDOFF").is_some() {
            return;
        }
        assert!(!hand_off(false), "off: every caller runs the lines");
        let read = || hand_off(false);
        assert!(victory_core::settings::check_live(
            "VICTORY_RELEASE_HANDOFF",
            "1",
            read,
            false,
            true
        ));
        victory_core::settings::set("VICTORY_RELEASE_HANDOFF", "1").unwrap();
        assert!(!hand_off(true), "the submitting thread runs them");
        assert!(hand_off(false));
        // Counted by who ran.
        drop(running(false));
        assert!(RUNS[1].load(Relaxed) >= 1 || LAST_MS.load(Relaxed) > 0);
        victory_core::settings::set("VICTORY_RELEASE_HANDOFF", "count").unwrap();
        assert!(!hand_off(false), "count: no hand-off");
        victory_core::settings::set("VICTORY_RELEASE_HANDOFF", "").unwrap();
        assert!(running(false).start.is_none());
    }
}
