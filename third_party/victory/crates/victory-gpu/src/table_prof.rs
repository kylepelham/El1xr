//! `VICTORY_TABLE_PROF=1` (live; diag, off unless `1`): where the binds' descriptor tables
//! time goes (`State::tables`, 72-75 ms of ~100 ms bind CPU a frame summed over the title's
//! threads in batch 5). One line a second beside the binding line:
//! `descriptor tables split per frame (VICTORY_TABLE_PROF=1): ...` with
//! - tables found ready (nothing done), found made and made ready again, and made: count and ms;
//! - inside the last two: view lookups, view making (`make_at`/`make_listed`), readiness checks
//!   (`readable`), the title's own slot (`texture_slot_tabled` + `mirror`): ms;
//! - the shared descriptor lookup lock (`descriptor::VIEWS`, read side): acquisitions and the ms
//!   spent acquiring it, on every thread (what tables share with everything else that looks up a
//!   view).
//!
//! Timing costs two clock reads a part (~40 ns): the ms are inflated a little with the switch,
//! and the sum is compared with the binding line's `descriptor tables` of the same run.
//!
//! (entryhitch, #16) The lock's ms are mostly the timer: at 165,000 acquisitions a frame (Part
//! AC) its 5.9 ms is 36 ns an acquisition, a clock read and an uncontended take, against
//! 125-290 ns for a take contended by 8 threads in `contention_bench`. The line now gives the ns
//! an acquisition, the floor measured at start (a clock read and an uncontended take of a lock of
//! its own), the ms above that floor, and the acquisitions over 1 us (a wait for a writer or
//! for the lock's line; the clock ticks every 100 ns, so shorter waits are only seen as means). The lock figures are kept per thread and
//! added to the shared ones every 256, so the timer's own counters do not bounce between cores.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

/// The switch (live: a change takes effect at the next table).
static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_TABLE_PROF");

pub(crate) fn on() -> bool {
    ON.get_bool()
}

#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum P {
    /// Tables found ready.
    Ready,
    /// Tables found made and made ready again.
    Again,
    /// Tables made.
    Made,
    /// View lookups of made / made-again tables.
    Lookup,
    /// Views made in dynamic slots.
    Make,
    /// `readable` of made / made-again tables.
    Readable,
    /// The title's own slot: tabled stamp and mirror.
    Title,
    /// Waiting to acquire the descriptor lookup lock's read side.
    LockWait,
}
const PARTS: usize = 8;
/// Nanoseconds per part, then counts of the three table kinds and of lock acquisitions.
static NS: [AtomicU64; PARTS] = [const { AtomicU64::new(0) }; PARTS];
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// Lock acquisitions over [`SLOW_NS`] and their ns.
static SLOW: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// An acquisition longer than this waited for something (a writer, the lock's cache line).
const SLOW_NS: u64 = 1_000;

thread_local! {
    /// This thread's lock ns, acquisitions, slow acquisitions and their ns, not yet added.
    static LOCAL: std::cell::Cell<[u64; 4]> = const { std::cell::Cell::new([0; 4]) };
}

/// What a timed acquisition costs with nothing in its way: a clock read and an uncontended take
/// of a lock of our own, in ns: the mean of 4,000 (the clock ticks every 100 ns on Windows, so a
/// single reading is 0 or 100; the mean is the cost).
fn floor_ns() -> f64 {
    static FLOOR: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *FLOOR.get_or_init(measure_floor)
}

fn measure_floor() -> f64 {
    let own = std::sync::RwLock::new(());
    let total: u64 = (0..4_000)
        .map(|_| {
            let began = Instant::now();
            let guard = own.read();
            let took = began.elapsed().as_nanos() as u64;
            drop(guard);
            took
        })
        .sum();
    total as f64 / 4_000.0
}

fn flush_local(local: &mut [u64; 4]) {
    NS[P::LockWait as usize].fetch_add(local[0], Relaxed);
    COUNTS[3].fetch_add(local[1], Relaxed);
    SLOW[0].fetch_add(local[2], Relaxed);
    SLOW[1].fetch_add(local[3], Relaxed);
    *local = [0; 4];
}

/// When a timed part began (`None` without the switch).
#[inline]
pub(crate) fn now() -> Option<Instant> {
    on().then(Instant::now)
}

/// A table of kind `p` (`Ready`, `Again`, `Made`) begun at `began` is done.
#[inline]
pub(crate) fn done(p: P, began: Option<Instant>) {
    if let Some(began) = began {
        NS[p as usize].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
        COUNTS[(p as usize).min(2)].fetch_add(1, Relaxed);
    }
}

/// Adds the time from `began` to part `p`.
#[inline]
pub(crate) fn part(p: P, began: Option<Instant>) {
    if let Some(began) = began {
        NS[p as usize].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
    }
}

/// `read` (taking the lookup lock's read side), timed with the switch.
#[inline]
pub(crate) fn timed_read<T>(read: impl FnOnce() -> T) -> T {
    if !on() {
        return read();
    }
    let began = Instant::now();
    let guard = read();
    let took = began.elapsed().as_nanos() as u64;
    LOCAL.with(|cell| {
        let mut local = cell.get();
        local[0] += took;
        local[1] += 1;
        if took > SLOW_NS {
            local[2] += 1;
            local[3] += took;
        }
        if local[1] >= 256 {
            flush_local(&mut local);
        }
        cell.set(local);
    });
    guard
}

/// The figures since the last line, per frame over `frames`, taken.
fn take(frames: f64) -> ([f64; PARTS], [f64; 4], [f64; 2]) {
    let ms: [f64; PARTS] = std::array::from_fn(|i| NS[i].swap(0, Relaxed) as f64 / 1e6 / frames);
    let n: [f64; 4] = std::array::from_fn(|i| COUNTS[i].swap(0, Relaxed) as f64 / frames);
    let slow = [
        SLOW[0].swap(0, Relaxed) as f64 / frames,
        SLOW[1].swap(0, Relaxed) as f64 / 1e6 / frames,
    ];
    (ms, n, slow)
}

fn text(ms: &[f64; PARTS], n: &[f64; 4], slow: &[f64; 2], floor: f64) -> String {
    let each = if n[3] > 0.0 { ms[7] * 1e6 / n[3] } else { 0.0 };
    let above = (ms[7] - n[3] * floor / 1e6).max(0.0);
    format!(
        "{:.0} found ready {:.1} ms, {:.0} found made and made ready again {:.1} ms, {:.0} made {:.1} ms; \
         of the last two: view lookups {:.1} ms, view making {:.1} ms, readiness checks {:.1} ms, \
         the title's own slots {:.1} ms; descriptor lookup lock (all threads): {:.0} read acquisitions, \
         {:.2} ms timed ({:.0} ns each against a floor of {:.0} ns, the clock and an uncontended take), \
         {:.2} ms above the floor, {:.0} over 1 us ({:.2} ms)",
        n[0], ms[0], n[1], ms[1], n[2], ms[2], ms[3], ms[4], ms[5], ms[6], n[3], ms[7], each, floor,
        above, slow[0], slow[1]
    )
}

/// With the frame line (`draw::bind_split_line`).
pub(crate) fn line(frames: f64) {
    if !on() {
        // What was summed before the switch went off is let go, so a later line starts clean.
        take(1.0);
        return;
    }
    if frames <= 0.0 {
        return;
    }
    LOCAL.with(|cell| {
        let mut local = cell.get();
        flush_local(&mut local);
        cell.set(local);
    });
    let (ms, n, slow) = take(frames);
    if n[0] + n[1] + n[2] == 0.0 {
        return;
    }
    tracing::info!(
        "descriptor tables split per frame (VICTORY_TABLE_PROF=1): {}",
        text(&ms, &n, &slow, floor_ns())
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_names_each_part() {
        let ms = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 5.9];
        let n = [10.0, 20.0, 30.0, 165_000.0];
        assert_eq!(
            text(&ms, &n, &[100.0, 0.4], 30.0),
            "10 found ready 1.0 ms, 20 found made and made ready again 2.0 ms, 30 made 3.0 ms; \
             of the last two: view lookups 4.0 ms, view making 5.0 ms, readiness checks 6.0 ms, \
             the title's own slots 7.0 ms; descriptor lookup lock (all threads): 165000 read acquisitions, \
             5.90 ms timed (36 ns each against a floor of 30 ns, the clock and an uncontended take), \
             0.95 ms above the floor, 100 over 1 us (0.40 ms)"
        );
    }

    /// One measurement the thread was taken off its core during (a loaded machine: 15 ms over
    /// 4,000 reads is 3,750 ns of mean) says nothing of the floor: the best of up to 20 does.
    #[test]
    fn the_floor_is_a_clock_read_and_an_uncontended_take() {
        let floor = floor_ns();
        assert!(floor.is_finite() && floor >= 0.0, "{floor}");
        let mut seen = Vec::new();
        while seen.len() < 20 {
            let floor = measure_floor();
            seen.push(floor);
            if (0.0..2_000.0).contains(&floor) {
                return;
            }
        }
        panic!("no measurement under 2,000 ns: {seen:?}");
    }

    #[test]
    fn off_nothing_is_timed_and_the_switch_takes_effect_when_set_while_running() {
        // The switch is unset in tests: no clock read, nothing counted. (One test: the live
        // change below would race the off checks in another.)
        assert!(now().is_none());
        done(P::Made, None);
        assert_eq!(timed_read(|| 7), 7);
        victory_core::settings::check_live("VICTORY_TABLE_PROF", "1", on, false, true);
        victory_core::settings::check_live("VICTORY_TABLE_PROF", "1", || now().is_some(), false, true);
    }
}
