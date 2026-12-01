//! (heappass, #481; perfaudit round 7 item 1b) `VICTORY_HEAP_PASS_ASIDE=1` (Live, off by
//! default): the heap-buffers pass's plan and view making (`draw::heap_pass_core`) run on a
//! thread of ours at the title's present, for the next frame; the first heap bind of that frame
//! records only the copies the pass found due.
//!
//! The bind never waits unboundedly on the aside thread: it waits at most
//! `VICTORY_HEAP_PASS_ASIDE_WAIT_US` (default 4000) for a running aside pass, then does the
//! work inline. The inline pass needs the ranges lock the aside pass holds while it runs, so it
//! only tries it: when an aside pass stalls holding it, the bind skips the pass for that frame
//! (its copies are refreshed a frame late, as writes between lists of a frame already are), and
//! every such fallback is counted and logged ([`line`]).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_HEAP_PASS_ASIDE");
static WAIT_US: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_HEAP_PASS_ASIDE_WAIT_US", |v| {
        v.and_then(|v| v.trim().parse().ok()).unwrap_or(4000)
    });

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// How long a bind waits for a running aside pass.
pub(crate) fn wait_bound() -> Duration {
    Duration::from_micros(WAIT_US.get())
}

/// A pass done aside: for host heap `host` (`HostHeap::id`), begun after `seq` passes.
pub(crate) struct Done<T> {
    pub(crate) host: u64,
    pub(crate) seq: u64,
    pub(crate) out: T,
}

struct State<T> {
    running: bool,
    done: Option<Done<T>>,
}

/// One aside pass at a time, and what it left.
pub(crate) struct Aside<T> {
    state: Mutex<State<T>>,
    ended: Condvar,
    /// Passes taken so far (aside or inline; counted under the state lock): an aside pass
    /// begun before the last of them is stale.
    seq: AtomicU64,
}

/// What a bind found.
pub(crate) enum Taken<T> {
    /// The aside pass for this heap, done after the last pass: record its copies.
    Ready(T),
    /// None asked (the first frame, the switch just on, another heap): the pass inline.
    NotAsked,
    /// One was running past the bound: the pass inline, if the ranges can be had.
    TimedOut,
    /// One done, but begun before another pass or for another heap: dropped, the pass inline.
    Stale,
}

/// Since the last line: aside passes begun; taken ready; binds that waited (and us waited);
/// fallbacks by cause: not asked, timed out, stale; passes skipped (ranges held by a stalled
/// aside pass).
static COUNTS: [AtomicU64; 15] = [const { AtomicU64::new(0) }; 15];
const BEGUN: usize = 0;
const READY: usize = 1;
const WAITED: usize = 2;
const WAITED_US: usize = 3;
const NOT_ASKED: usize = 4;
const TIMED_OUT: usize = 5;
const STALE: usize = 6;
const SKIPPED: usize = 7;
const STALE_HEAP: usize = 8;
const LATE_BINDS: usize = 9;
const LATE_SLOTS: usize = 10;
const PASSES: usize = 11;
const PASS_US: usize = 12;
const PASS_MOST_US: usize = 13;
const PASS_OVER: usize = 14;
/// An aside pass over this is counted as long (round 13's goal).
const LONG_US: u64 = 8000;

/// An aside pass took `us` microseconds: every one (the pass's own line names only those
/// over 20 ms).
pub(crate) fn pass_took(us: u64) {
    COUNTS[PASSES].fetch_add(1, Relaxed);
    COUNTS[PASS_US].fetch_add(us, Relaxed);
    COUNTS[PASS_MOST_US].fetch_max(us, Relaxed);
    if us > LONG_US {
        COUNTS[PASS_OVER].fetch_add(1, Relaxed);
    }
}

/// Taken ready with `slots` title slots whose buffer view was written between the aside pass
/// and this bind: the views the bind's copies follow are one present old for them (the next
/// pass takes them up).
pub(crate) fn late(slots: usize) {
    if slots > 0 {
        COUNTS[LATE_BINDS].fetch_add(1, Relaxed);
        COUNTS[LATE_SLOTS].fetch_add(slots as u64, Relaxed);
    }
}

impl<T: Send + 'static> Aside<T> {
    pub(crate) const fn new() -> Self {
        Aside {
            state: Mutex::new(State {
                running: false,
                done: None,
            }),
            ended: Condvar::new(),
            seq: AtomicU64::new(0),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Begins `job` on a thread of its own for host heap `host`, unless one is running.
    pub(crate) fn begin(
        &'static self,
        host: u64,
        job: impl FnOnce() -> Option<T> + Send + 'static,
    ) -> bool {
        let seq;
        {
            let mut s = self.state();
            if s.running {
                return false;
            }
            s.running = true;
            s.done = None;
            seq = self.seq.load(Relaxed);
        }
        COUNTS[BEGUN].fetch_add(1, Relaxed);
        let spawned = std::thread::Builder::new()
            .name("victory-heap-aside".into())
            .spawn(move || {
                let out = job();
                let mut s = self.state();
                s.running = false;
                s.done = out.map(|out| Done { host, seq, out });
                drop(s);
                self.ended.notify_all();
            });
        if spawned.is_err() {
            self.state().running = false;
            return false;
        }
        true
    }

    /// For the first heap bind of a frame on host heap `host`: the aside pass's result, waited
    /// for at most `bound` while one runs.
    /// Every take is a pass (aside or inline): it counts one under the state lock, so a pass
    /// begun at a present while the bind still records the last one's copies is not stale
    /// (round 8 at the dock: 9-39 of about 60 in 5 s were, with the count taken after the bind).
    pub(crate) fn take(&self, host: u64, bound: Duration) -> Taken<T> {
        let mut s = self.state();
        let now = self.seq.fetch_add(1, Relaxed);
        if s.running {
            COUNTS[WAITED].fetch_add(1, Relaxed);
            let began = std::time::Instant::now();
            let (g, _) = self
                .ended
                .wait_timeout_while(s, bound, |s| s.running)
                .unwrap_or_else(|e| e.into_inner());
            s = g;
            COUNTS[WAITED_US].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
            if s.running {
                COUNTS[TIMED_OUT].fetch_add(1, Relaxed);
                return Taken::TimedOut;
            }
        }
        let Some(done) = s.done.take() else {
            COUNTS[NOT_ASKED].fetch_add(1, Relaxed);
            return Taken::NotAsked;
        };
        if done.host != host || done.seq != now {
            COUNTS[if done.host != host { STALE_HEAP } else { STALE }].fetch_add(1, Relaxed);
            return Taken::Stale;
        }
        COUNTS[READY].fetch_add(1, Relaxed);
        Taken::Ready(done.out)
    }
}

/// The inline pass found the ranges held (a stalled aside pass): skipped this frame.
pub(crate) fn skipped() {
    COUNTS[SKIPPED].fetch_add(1, Relaxed);
}

/// Every 5 s while the switch is on; a warning when any bind fell back for a stalled pass.
pub(crate) fn line() {
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    match *last {
        Some(at) if now.duration_since(at) < Duration::from_secs(5) => return,
        _ => *last = Some(now),
    }
    drop(last);
    let c = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    let text = format!(
        "heap buffers pass aside (VICTORY_HEAP_PASS_ASIDE=1, wait {} us) in 5 s: {} begun at present, {} taken ready; \
         {} binds waited {:.1} ms in all; inline: {} none asked, {} timed out, {} for another heap, {} stale; {} passes skipped (ranges held); \
         views written between the aside pass and the bind: {} slots in {} of the ready binds; \
         aside passes: {} took {:.1} ms on average, {:.1} ms at most, {} over {} ms",
        WAIT_US.get(),
        c[BEGUN],
        c[READY],
        c[WAITED],
        c[WAITED_US] as f64 / 1000.0,
        c[NOT_ASKED],
        c[TIMED_OUT],
        c[STALE_HEAP],
        c[STALE],
        c[SKIPPED],
        c[LATE_SLOTS],
        c[LATE_BINDS],
        c[PASSES],
        c[PASS_US] as f64 / 1000.0 / c[PASSES].max(1) as f64,
        c[PASS_MOST_US] as f64 / 1000.0,
        c[PASS_OVER],
        LONG_US / 1000,
    );
    if c[TIMED_OUT] + c[SKIPPED] > 0 {
        tracing::warn!("{text}");
    } else {
        tracing::info!("{text}");
    }
}

/// The title heap (address, host heap id) to pass aside for the next frame, from the last
/// bind's (`last`) and this bind's (`now`): the title may take turns between view heaps frame
/// by frame (round 8 at the dock: 60-96 of about 100 aside passes in 5 s were for another
/// heap), so when the two differ the next is taken to be the last one again.
pub(crate) fn predict(last: (u64, u64), now: (u64, u64)) -> (u64, u64) {
    if last.0 != 0 && last.1 != now.1 { last } else { now }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    fn leak<T: Send + 'static>() -> &'static Aside<T> {
        Box::leak(Box::new(Aside::new()))
    }

    #[test]
    fn the_switches_are_live_and_off_by_default() {
        victory_core::settings::check_live("VICTORY_HEAP_PASS_ASIDE", "1", on, false, true);
        victory_core::settings::check_live(
            "VICTORY_HEAP_PASS_ASIDE_WAIT_US",
            "500",
            wait_bound,
            Duration::from_micros(4000),
            Duration::from_micros(500),
        );
    }

    #[test]
    fn a_pass_done_aside_is_taken_once_for_its_heap() {
        let a = leak::<u32>();
        assert!(matches!(a.take(7, Duration::ZERO), Taken::NotAsked));
        assert!(a.begin(7, || Some(42)));
        match a.take(7, Duration::from_secs(10)) {
            Taken::Ready(v) => assert_eq!(v, 42),
            _ => panic!("ready"),
        }
        assert!(
            matches!(a.take(7, Duration::ZERO), Taken::NotAsked),
            "taken once"
        );
    }

    #[test]
    fn a_pass_for_another_heap_is_stale() {
        let a = leak::<u32>();
        assert!(a.begin(7, || Some(1)));
        while a.state().running {
            std::thread::yield_now();
        }
        assert!(matches!(a.take(8, Duration::ZERO), Taken::Stale));
    }

    /// The present begins the next pass while the bind still records the copies of the one it
    /// took: that pass is the next bind's.
    #[test]
    fn a_pass_begun_right_after_a_take_is_the_next_binds() {
        let a = leak::<u32>();
        assert!(a.begin(7, || Some(1)));
        assert!(matches!(a.take(7, Duration::from_secs(10)), Taken::Ready(1)));
        assert!(a.begin(7, || Some(2)));
        assert!(matches!(a.take(7, Duration::from_secs(10)), Taken::Ready(2)));
        assert!(matches!(a.take(7, Duration::ZERO), Taken::NotAsked));
        assert!(a.begin(7, || Some(3)));
        assert!(matches!(a.take(7, Duration::from_secs(10)), Taken::Ready(3)));
    }

    /// The aside thread stalls: the bind waits no longer than its bound, falls back, and a
    /// second aside pass is not begun over the running one. When the stall ends, the late
    /// result is not taken by a frame that went on without it.
    #[test]
    fn a_stalled_aside_pass_does_not_hold_the_bind() {
        let a = leak::<u32>();
        let release = Arc::new(AtomicBool::new(false));
        let r = release.clone();
        assert!(a.begin(7, move || {
            while !r.load(Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Some(9)
        }));
        let began = std::time::Instant::now();
        assert!(matches!(
            a.take(7, Duration::from_millis(30)),
            Taken::TimedOut
        ));
        let waited = began.elapsed();
        assert!(
            waited >= Duration::from_millis(30) && waited < Duration::from_secs(2),
            "{waited:?}"
        );
        assert!(!a.begin(7, || Some(1)), "one at a time");
        // The frame went on inline: the timed-out take counted its pass.
        release.store(true, Relaxed);
        assert!(matches!(a.take(7, Duration::from_secs(10)), Taken::Stale));
    }

    #[test]
    fn the_next_heap_is_the_one_before_when_the_title_takes_turns() {
        let (a, b) = ((0x1000, 1), (0x2000, 2));
        assert_eq!(predict((0, 0), a), a, "first bind");
        assert_eq!(predict(a, a), a, "one heap");
        assert_eq!(predict(a, b), a, "turns: b now, a next");
        assert_eq!(predict(b, a), b);
    }

    #[test]
    fn views_written_before_the_bind_are_counted_per_bind() {
        let (slots, binds) = (COUNTS[LATE_SLOTS].load(Relaxed), COUNTS[LATE_BINDS].load(Relaxed));
        late(0);
        late(5);
        assert_eq!(COUNTS[LATE_SLOTS].load(Relaxed) - slots, 5);
        assert_eq!(COUNTS[LATE_BINDS].load(Relaxed) - binds, 1);
    }

    #[test]
    fn aside_pass_times_are_counted_with_the_long_ones() {
        let [n, over] = [PASSES, PASS_OVER].map(|i| COUNTS[i].load(Relaxed));
        pass_took(LONG_US);
        pass_took(LONG_US + 1);
        assert_eq!(COUNTS[PASSES].load(Relaxed) - n, 2);
        assert_eq!(COUNTS[PASS_OVER].load(Relaxed) - over, 1);
        assert!(COUNTS[PASS_MOST_US].load(Relaxed) >= LONG_US + 1);
    }

    #[test]
    fn a_pass_that_gives_nothing_leaves_the_bind_to_do_it() {
        let a = leak::<u32>();
        assert!(a.begin(7, || None));
        assert!(matches!(
            a.take(7, Duration::from_secs(10)),
            Taken::NotAsked
        ));
    }
}
