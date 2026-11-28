//! (popin, #55) `VICTORY_DSTORAGE_WORLD_BOOST=<s>` (live; `1`: 90 s; 0 off):
//! for the first `s` seconds after the world's first frame, the
//! DirectStorage workers run at normal priority, then go back to
//! `VICTORY_DSTORAGE_PRIORITY` (the launcher sets -1, below normal).
//!
//! Part AB (`train_b5ab` 06_b0, 08_st, 09_b0b): the title holds 620-770 MB
//! of levels on demand at world entry, about 980 MB (89%) 20-25 s after it,
//! and 1,100-1,120 MB (99%) after 56-59 s. Our side keeps up: the texture
//! queue's due slots come in bursts (up to 12k at a cut) but the oldest due
//! one is 1-12 frames old, the prepare threads are 10-25% busy, and the 192 MB
//! per-frame cap is never reached. DirectStorage reads 87-450 MB/s with
//! 1.4-7.3 of 32 workers busy and the slowest read 97-187 ms: the title waits
//! on read latency, on below-normal workers beside its own time-critical
//! threads.
//!
//! Counted: line `dstorage world boost:`.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// `VICTORY_DSTORAGE_WORLD_BOOST`: the seconds after the world's first frame
/// the workers run at normal priority; 0 off.
fn boost_s() -> u64 {
    static S: victory_core::settings::Live =
        victory_core::settings::Live::new("VICTORY_DSTORAGE_WORLD_BOOST", parse);
    S.get()
}

fn parse(value: Option<&str>) -> u64 {
    match value.and_then(|v| v.trim().parse::<u64>().ok()) {
        None | Some(0) => 0,
        Some(1) => 90,
        Some(n) => n.min(3600),
    }
}

/// The priority a worker should run at: `Some(0)` (normal) inside the window,
/// else the configured one (`None`: as made). `world_ms`: when the world's
/// first frame was seen (`None`: not yet).
fn wanted(
    boost_s: u64,
    world_ms: Option<u64>,
    now_ms: u64,
    configured: Option<i32>,
) -> Option<i32> {
    match world_ms {
        Some(at) if boost_s > 0 && now_ms < at.saturating_add(boost_s * 1000) => Some(0),
        _ => configured,
    }
}

/// Since the start: reads started boosted; priority changes made.
static COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Called by a DirectStorage worker before each read: sets its priority to
/// [`wanted`]'s when that changed for this thread.
pub fn dstorage_read() {
    thread_local! {
        /// The priority this thread was last set to by this module
        /// (`i64::MAX`: never; the configured one was set as it started).
        static SET: std::cell::Cell<i64> = const { std::cell::Cell::new(i64::MAX) };
    }
    let boost = boost_s();
    if boost == 0 && SET.get() == i64::MAX {
        return;
    }
    let configured = super::dstorage_priority();
    let want = wanted(
        boost,
        crate::load_rate::world_ms(),
        crate::host::now_ms(),
        configured,
    );
    if want == Some(0) {
        COUNTS[0].fetch_add(1, Relaxed);
    }
    report();
    let code = want.map_or(0, i64::from);
    let last = SET.get();
    if last == code || (last == i64::MAX && want == configured) {
        return;
    }
    if super::set(want.unwrap_or(0)) {
        SET.set(code);
        COUNTS[1].fetch_add(1, Relaxed);
    }
}

static REPORTED: AtomicU64 = AtomicU64::new(0);

fn report() {
    let now = crate::host::now_ms();
    let last = REPORTED.load(Relaxed);
    if now < last + 5000
        || REPORTED
            .compare_exchange(last, now, Relaxed, Relaxed)
            .is_err()
    {
        return;
    }
    let [boosted, changes] = COUNTS.each_ref().map(|c| c.load(Relaxed));
    tracing::info!(
        boost_s = boost_s(),
        world_ms = crate::load_rate::world_ms(),
        boosted,
        changes,
        "dstorage world boost: since the start, reads started at normal priority in the window after the world's first frame, and worker priority changes (VICTORY_DSTORAGE_WORLD_BOOST)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_live_and_off_by_default() {
        assert_eq!(boost_s(), 0);
        victory_core::settings::check_live("VICTORY_DSTORAGE_WORLD_BOOST", "1", boost_s, 0, 90);
    }

    #[test]
    fn the_seconds_parse_and_are_bounded() {
        assert_eq!(parse(None), 0);
        assert_eq!(parse(Some("x")), 0);
        assert_eq!(parse(Some("0")), 0);
        assert_eq!(parse(Some("1")), 90);
        assert_eq!(parse(Some(" 45 ")), 45);
        assert_eq!(parse(Some("99999")), 3600);
    }

    /// Part AB: world entry at 28 s; the held levels level off by 50-60 s
    /// after it.
    #[test]
    fn workers_run_at_normal_priority_only_in_the_window_after_world_entry() {
        let below = Some(-1);
        // Off: as configured, in the world or not.
        assert_eq!(wanted(0, Some(28_000), 30_000, below), below);
        // Loading: as configured.
        assert_eq!(wanted(90, None, 20_000, below), below);
        // In the window.
        assert_eq!(wanted(90, Some(28_000), 28_000, below), Some(0));
        assert_eq!(wanted(90, Some(28_000), 117_999, below), Some(0));
        // Past it: back to the configured priority, or left as made.
        assert_eq!(wanted(90, Some(28_000), 118_000, below), below);
        assert_eq!(wanted(90, Some(28_000), 118_000, None), None);
    }
}
