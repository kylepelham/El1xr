//! (submitpipe, #480) `VICTORY_FANOUT_LEARN` (Live; 0 or unset: off): what a wide flush's
//! fan-out of refreshes to the kept threads costs against what it saves, and, at `2`, a flush
//! of a size whose fan-out lost runs on the submitting thread alone.
//!
//! After trustno1 issue #3905 (dyshay, a per-function profile of the submitting thread on a
//! 4090): in the refresh fan-out the submitting thread did 3.0 ms of the jobs itself and then
//! waited 2.1 ms for the helpers, which did 2.6 ms between the eight of them; waking them cost
//! 0.6 ms. About 4.7 ms of work took 6.6 ms of the critical path. Their plan: run small batches
//! inline. Ours: `VICTORY_FLUSH_SMALL_ALONE` runs passes of up to 4 copies and 256 KiB alone, a
//! fixed guess; this measures every flush instead.
//!
//! `1`: each fanned flush (`refresh_wide`) is timed: its wall time on the submitting thread,
//! the work the submitting thread did itself, the work the kept threads did. The line gives the
//! wait (wall less the own work) beside the helpers' work, per size class of the flush (its
//! refreshed bytes, by powers of four from 64 KiB).
//!
//! `2`: as `1`, and per size class an average of the fan-out's gain (all work over wall). A
//! class whose gain is under 1 (the fan-out took longer than its work done in one line would
//! have) runs its flushes on the submitting thread, in order (as `copy.run()` does for one
//! copy), except every [`PROBE`]th, which fans out again to keep the measure current. A class
//! never measured fans out. Inline runs the same steps in the same order on one thread, as the
//! one-copy path does: no change in what is copied, only where.

use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use super::{ShadowBatch, ShadowStep};

static LEARN: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_FANOUT_LEARN", |v| {
        v.and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0)
            .min(2)
    });

/// Size classes: under 64 KiB, then by powers of four up to 1 GiB and more.
const CLASSES: usize = 9;
/// Every this many flushes of a class run inline, one fans out again.
pub(super) const PROBE: u64 = 16;

/// Per class: the fan-out's gain x1000 (an average, 0 until measured), flushes since a probe.
static GAIN: [AtomicU64; CLASSES] = [const { AtomicU64::new(0) }; CLASSES];
static SINCE: [AtomicU64; CLASSES] = [const { AtomicU64::new(0) }; CLASSES];

/// Since the last line, per class: fanned flushes, wall us, own work us, helpers' work us,
/// inline flushes, inline us.
static STATS: [[AtomicU64; 6]; CLASSES] = [const { [const { AtomicU64::new(0) }; 6] }; CLASSES];

fn class(bytes: usize) -> usize {
    let mut c = 0;
    let mut edge = 64usize << 10;
    while c + 1 < CLASSES && bytes >= edge {
        c += 1;
        edge = edge.saturating_mul(4);
    }
    c
}

/// Bytes the refreshes of `copies` span.
fn bytes<C>(copies: &[ShadowBatch<C>]) -> usize {
    copies
        .iter()
        .flat_map(|c| &c.steps)
        .map(|s| match *s {
            ShadowStep::Refresh(f, t) => t - f,
            _ => 0,
        })
        .sum()
}

/// Whether a class with `gain` (x1000, 0: unknown) runs this flush inline (`seen` flushes of
/// it since its last probe).
fn inline_by(gain: u64, seen: u64) -> bool {
    gain != 0 && gain < 1000 && seen % PROBE != PROBE - 1
}

/// One flush's measure, from [`Flush::start`] to [`Flush::fanned`].
pub(super) struct Flush {
    class: usize,
    began: Instant,
    caller: ThreadId,
    /// Own work us, helpers' work us.
    work: std::sync::Arc<[AtomicU64; 2]>,
}

impl Flush {
    /// `None` with the switch off. With `Some`, [`Flush::inline`] says how to run it.
    pub(super) fn start<C>(copies: &[ShadowBatch<C>]) -> Option<Self> {
        if LEARN.get() == 0 {
            return None;
        }
        Some(Self {
            class: class(bytes(copies)),
            began: Instant::now(),
            caller: std::thread::current().id(),
            work: std::sync::Arc::new([AtomicU64::new(0), AtomicU64::new(0)]),
        })
    }

    /// Whether this flush runs on the submitting thread alone (`2` only).
    pub(super) fn inline(&self) -> bool {
        LEARN.get() == 2
            && inline_by(
                GAIN[self.class].load(Ordering::Relaxed),
                SINCE[self.class].fetch_add(1, Ordering::Relaxed),
            )
    }

    /// What a piece of work of the flush calls when done, `took` after it began.
    pub(super) fn timer(&self) -> Timer {
        Timer {
            caller: self.caller,
            work: self.work.clone(),
        }
    }

    /// The flush ran inline.
    pub(super) fn ran_inline(self) {
        let s = &STATS[self.class];
        s[4].fetch_add(1, Ordering::Relaxed);
        s[5].fetch_add(self.began.elapsed().as_micros() as u64, Ordering::Relaxed);
    }

    /// The flush fanned out and is done: learn its gain.
    pub(super) fn fanned(self) {
        let wall = self.began.elapsed().as_micros() as u64;
        let own = self.work[0].load(Ordering::Relaxed);
        let helpers = self.work[1].load(Ordering::Relaxed);
        if own + helpers == 0 {
            // Not timed (`VICTORY_FLUSH_ONE_PASS`): nothing to learn.
            return;
        }
        let s = &STATS[self.class];
        for (i, v) in [1, wall, own, helpers].into_iter().enumerate() {
            s[i].fetch_add(v, Ordering::Relaxed);
        }
        if wall == 0 {
            return;
        }
        let gain = (own + helpers) * 1000 / wall;
        let old = GAIN[self.class].load(Ordering::Relaxed);
        GAIN[self.class].store(
            if old == 0 {
                gain.max(1)
            } else {
                ((old * 3 + gain) / 4).max(1)
            },
            Ordering::Relaxed,
        );
    }
}

/// Counts a piece of work of a fanned flush as the submitting thread's or a helper's.
#[derive(Clone)]
pub(super) struct Timer {
    caller: ThreadId,
    work: std::sync::Arc<[AtomicU64; 2]>,
}

impl Timer {
    pub(super) fn done(&self, took: Duration) {
        let i = usize::from(std::thread::current().id() != self.caller);
        self.work[i].fetch_add(took.as_micros() as u64, Ordering::Relaxed);
    }
}

/// Once per frame line.
pub(super) fn line(frames: f64) {
    let level = LEARN.get();
    let mut parts = Vec::new();
    for (c, s) in STATS.iter().enumerate() {
        let [n, wall, own, helpers, inl, inl_us] =
            [0, 1, 2, 3, 4, 5].map(|i| s[i].swap(0, Ordering::Relaxed) as f64);
        if n == 0.0 && inl == 0.0 {
            continue;
        }
        let edge = if c == 0 {
            "<64K".to_string()
        } else {
            format!(">={}K", 64u64 << (2 * (c - 1)))
        };
        parts.push(format!(
            "{edge}: {:.1} fanned {:.2} ms wall (own {:.2}, waited {:.2}, helpers {:.2}; gain {:.2}), {:.1} inline {:.2} ms",
            n / frames,
            wall / frames / 1e3,
            own / frames / 1e3,
            (wall - own).max(0.0) / frames / 1e3,
            helpers / frames / 1e3,
            GAIN[c].load(Ordering::Relaxed) as f64 / 1e3,
            inl / frames,
            inl_us / frames / 1e3,
        ));
    }
    if level != 0 {
        tracing::info!(
            "refresh fan-out per frame (VICTORY_FANOUT_LEARN={level}): {}",
            parts.join("; ")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_by_powers_of_four() {
        assert_eq!(class(0), 0);
        assert_eq!(class((64 << 10) - 1), 0);
        assert_eq!(class(64 << 10), 1);
        assert_eq!(class((256 << 10) - 1), 1);
        assert_eq!(class(256 << 10), 2);
        assert_eq!(class(usize::MAX), CLASSES - 1);
    }

    #[test]
    fn only_a_measured_loss_runs_inline_and_probes_come_back() {
        assert!(!inline_by(0, 3), "never measured: fan out");
        assert!(!inline_by(1500, 3), "the fan-out gained");
        assert!(inline_by(800, 3));
        assert!(!inline_by(800, PROBE - 1), "a probe fans out again");
        assert!(inline_by(800, PROBE));
    }

    #[test]
    fn a_fanned_flush_learns_its_gain() {
        let f = Flush {
            class: CLASSES - 1,
            began: Instant::now() - Duration::from_millis(10),
            caller: std::thread::current().id(),
            work: std::sync::Arc::new([AtomicU64::new(0), AtomicU64::new(0)]),
        };
        f.timer().done(Duration::from_millis(3));
        std::thread::scope(|s| {
            let t = f.timer();
            s.spawn(move || t.done(Duration::from_millis(2)));
        });
        assert_eq!(f.work[0].load(Ordering::Relaxed), 3000);
        assert_eq!(f.work[1].load(Ordering::Relaxed), 2000);
        f.fanned();
        let gain = GAIN[CLASSES - 1].load(Ordering::Relaxed);
        assert!(
            (1..1000).contains(&gain),
            "5 ms of work in 10 ms of wall lost: {gain}"
        );
    }
}
