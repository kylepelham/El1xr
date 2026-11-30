//! (lowmem #463) `VICTORY_UPLOAD_REFUSAL_SURVIVE=1` (Live, off by default): a refused upload or
//! fetch allocation on a per-frame path no longer ends the run.
//!
//! The friend's second run (4070 Ti SUPER, 31 GB RAM, el1xr a5d09632, 2026-11-30 18:04:19) ended
//! on dozens of `no upload memory for a window of title memory (<= 1,551,856 bytes)` in the same
//! millisecond: the PC's commit was spent. One refusal arms `crate::alloc_backoff` (no upload
//! buffer is asked for 500 ms), so every window copy of that frame found no new slab and each
//! called `crate::host::fail`.
//!
//! Switch on, an allocation that is refused:
//! 1. lets every pool's empty blocks go (`crate::refusal_relief::trim_now`, once per 500 ms);
//! 2. steps down: a window is cut in pieces of [`PIECE`] bytes (they fit what is left of the
//!    slabs there are); a fetch buffer asks for its bytes only instead of a 16 MiB multiple;
//! 3. waits and retries, every [`STEP_MS`], only out of one budget shared by every thread:
//!    [`BUDGET_MS`] per presented frame (`crate::queue::frame_count`), and none at all for
//!    [`COOL_MS`] after an allocation gave up (then: relieve, try once, give up). A caller
//!    holding the submission lock (`Host::card_back`) does not wait at all;
//! 4. then gives up without ending the run: a window's pages are left uncopied, so the next
//!    walk sends them again; a fetch (`Host::card_back`) is skipped for that settle (the title
//!    reads its older bytes there). The relay's fetches (`VICTORY_RELAY=1`, `host_card.rs`)
//!    get steps 1-3 but still end the run if nothing came: skipping one would break their
//!    order with the sends.
//!
//! So a burst of refusals costs at most [`BUDGET_MS`] in its frame, and a shortage that lasts
//! at most [`BUDGET_MS`] per [`COOL_MS`] (r28: before, every refusal waited up to 1.5 s, one
//! after another, every frame: a freeze of seconds per frame; review 19:50 UTC).
//!
//! Line: `upload refusal survive:` (what, bytes, how it ended, counts).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use victory_core::settings::Live;

static ON: Live = Live::flag("VICTORY_UPLOAD_REFUSAL_SURVIVE");

/// The waits of every thread together, per presented frame, in milliseconds.
pub(crate) const BUDGET_MS: u64 = 150;
/// No waiting this long after an allocation gave up.
pub(crate) const COOL_MS: u64 = 2000;
/// Between two tries.
pub(crate) const STEP_MS: u64 = 10;
/// A window's piece when it steps down.
pub(crate) const PIECE: usize = 64 << 10;

/// Refusals seen while on; got at once after relief or in pieces; got after waiting; given up.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// How a refused allocation ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    /// Got after relief or a step down, with no wait.
    AtOnce,
    /// Got after waiting this many milliseconds.
    Waited(u64),
    /// None came in what the budget allowed.
    GaveUp,
}

/// The milliseconds of waiting allowed, shared by every thread: [`BUDGET_MS`] per frame, none
/// for [`COOL_MS`] after a give-up. One word holds the frame (high bits) and the milliseconds
/// spent in it (low [`SPENT_BITS`]), so a new frame and a take never race.
pub(crate) struct Waits {
    frame_spent: AtomicU64,
    cool_until: AtomicU64,
}

const SPENT_BITS: u32 = 20;
const SPENT_MASK: u64 = (1 << SPENT_BITS) - 1;

impl Waits {
    pub(crate) const fn new() -> Waits {
        Waits { frame_spent: AtomicU64::new(0), cool_until: AtomicU64::new(0) }
    }

    /// Whether no waiting is allowed at `now` (a give-up in the last [`COOL_MS`]).
    pub(crate) fn cooling(&self, now: u64) -> bool {
        now < self.cool_until.load(Relaxed)
    }

    /// Takes `ms` of waiting at `now` in `frame` if the budget has them.
    pub(crate) fn take(&self, now: u64, frame: u64, ms: u64, budget: u64) -> bool {
        if self.cooling(now) {
            return false;
        }
        let key = frame << SPENT_BITS;
        self.frame_spent
            .fetch_update(Relaxed, Relaxed, |word| {
                let spent = if word & !SPENT_MASK == key { word & SPENT_MASK } else { 0 };
                (spent + ms <= budget).then_some(key | (spent + ms))
            })
            .is_ok()
    }

    /// An allocation gave up at `now`: no waiting for [`COOL_MS`] (a give-up while cooling
    /// does not make it longer: the budget comes back [`COOL_MS`] after the first).
    pub(crate) fn gave_up(&self, now: u64) {
        self.cool_until.fetch_max(now.saturating_add(COOL_MS), Relaxed);
    }
}

static WAITS: Waits = Waits::new();

/// After a refusal: `relieve` once, `attempt` at once, then every [`STEP_MS`] (`sleep`) while
/// `waits` gives the time (at most `cap` ms for this call); a give-up starts the cool-down.
/// `clock` gives (now in ms, frame).
pub(crate) fn retry_in<R>(
    waits: &Waits,
    clock: impl Fn() -> (u64, u64),
    cap: u64,
    mut attempt: impl FnMut() -> Option<R>,
    relieve: impl FnOnce(),
    mut sleep: impl FnMut(u64),
) -> (Option<R>, End) {
    relieve();
    if let Some(r) = attempt() {
        return (Some(r), End::AtOnce);
    }
    let mut waited = 0;
    loop {
        let step = STEP_MS.min(cap - waited);
        let (now, frame) = clock();
        if step == 0 || !waits.take(now, frame, step, BUDGET_MS) {
            if !waits.cooling(now) {
                waits.gave_up(clock().0);
            }
            return (None, End::GaveUp);
        }
        sleep(step);
        waited += step;
        if let Some(r) = attempt() {
            return (Some(r), End::Waited(waited));
        }
    }
}

/// `[from, to)` in pieces of at most `piece` bytes, each from `alloc`; all or none.
pub(crate) fn pieces_with<T>(
    from: usize,
    to: usize,
    piece: usize,
    mut alloc: impl FnMut(u64) -> Option<T>,
) -> Option<Vec<(usize, usize, T)>> {
    (from..to)
        .step_by(piece.max(1))
        .map(|a| {
            let b = (a + piece).min(to);
            alloc((b - a) as u64).map(|t| (a, b, t))
        })
        .collect()
}

/// A fetch buffer's step down: its own bytes, in 64 KiB, instead of a 16 MiB multiple.
pub(crate) fn fetch_size(bytes: u64) -> u64 {
    bytes.max(1).next_multiple_of(64 << 10)
}

fn note(what: &str, bytes: u64, end: End) {
    let seen = COUNTS[0].fetch_add(1, Relaxed) + 1;
    COUNTS[match end {
        End::AtOnce => 1,
        End::Waited(_) => 2,
        End::GaveUp => 3,
    }]
    .fetch_add(1, Relaxed);
    if seen <= 16 || seen.is_power_of_two() {
        tracing::warn!(
            "upload refusal survive: {what} ({bytes} bytes) refused: {end:?} (since the start: {seen} refused, {} at once, {} after a wait, {} given up)",
            COUNTS[1].load(Relaxed),
            COUNTS[2].load(Relaxed),
            COUNTS[3].load(Relaxed),
        );
    }
}

/// [`retry_in`] with the shared budget, relief, a real sleep and the line; `cap`: the most
/// this call may wait (0 under the submission lock).
pub(crate) fn retry<R>(what: &str, bytes: u64, cap: u64, attempt: impl FnMut() -> Option<R>) -> Option<R> {
    let (got, end) = retry_in(
        &WAITS,
        || (crate::host::now_ms(), crate::queue::frame_count()),
        cap,
        attempt,
        || crate::refusal_relief::trim_now("E_OUTOFMEMORY, VICTORY_UPLOAD_REFUSAL_SURVIVE"),
        |ms| std::thread::sleep(std::time::Duration::from_millis(ms)),
    );
    note(what, bytes, end);
    got
}

/// Upload chunks for title memory `[from, to)` after `windowup::alloc` refused it whole: the
/// whole, or in pieces of [`PIECE`]; `None` when none came in what the budget allowed.
pub(crate) fn window_chunks(
    from: usize,
    to: usize,
) -> Option<Vec<(usize, usize, crate::windowup::Chunk)>> {
    retry("a window of title memory", (to - from) as u64, BUDGET_MS, || {
        crate::windowup::alloc((to - from) as u64)
            .map(|c| vec![(from, to, c)])
            .or_else(|| pieces_with(from, to, PIECE, crate::windowup::alloc))
    })
}

/// A buffer for a fetch of `bytes` after its 16 MiB multiple was refused: its own size
/// ([`fetch_size`]) after relief and at most `cap` ms of waiting, with that size; `None` when
/// none came.
pub(crate) fn fetch_buffer<T>(
    what: &str,
    bytes: u64,
    cap: u64,
    mut make: impl FnMut(u64) -> Option<T>,
) -> Option<(T, u64)> {
    let n = fetch_size(bytes);
    retry(what, bytes, cap, || make(n).map(|t| (t, n)))
}

/// A fetch given up (`Host::card_back`): what shaders wrote there is not brought back this time.
pub(crate) fn fetch_skipped(bytes: u64) {
    tracing::error!(
        bytes,
        "upload refusal survive: no memory to fetch what shaders wrote to the card's memory: skipped for this settle (the title reads its older bytes there)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn the_switch_is_live_and_defaults_off() {
        victory_core::settings::check_live("VICTORY_UPLOAD_REFUSAL_SURVIVE", "1", on, false, true);
    }

    /// An allocator that refuses its first `refusals` calls, then gives the size asked.
    fn refusing(refusals: usize) -> (Cell<usize>, impl Fn(&Cell<usize>, u64) -> Option<u64>) {
        (Cell::new(0), move |calls: &Cell<usize>, n| {
            calls.set(calls.get() + 1);
            (calls.get() > refusals).then_some(n)
        })
    }

    /// A fake clock: `sleep` moves it; frames are given by the test.
    struct Clock {
        now: AtomicU64,
        frame: AtomicU64,
        slept: AtomicU64,
    }

    impl Clock {
        fn new() -> Clock {
            Clock { now: AtomicU64::new(1), frame: AtomicU64::new(1), slept: AtomicU64::new(0) }
        }
        fn read(&self) -> (u64, u64) {
            (self.now.load(Relaxed), self.frame.load(Relaxed))
        }
        fn sleep(&self, ms: u64) {
            self.now.fetch_add(ms, Relaxed);
            self.slept.fetch_add(ms, Relaxed);
        }
        /// The next frame, `ms` later.
        fn frame(&self, ms: u64) {
            self.now.fetch_add(ms, Relaxed);
            self.frame.fetch_add(1, Relaxed);
        }
    }

    fn refused(waits: &Waits, clock: &Clock, cap: u64) -> End {
        retry_in(waits, || clock.read(), cap, || None::<u64>, || {}, |ms| clock.sleep(ms)).1
    }

    #[test]
    fn relief_comes_first_and_a_late_allocation_is_waited_for() {
        let (waits, clock) = (Waits::new(), Clock::new());
        let (calls, alloc) = refusing(3);
        let relieved = Cell::new(false);
        let (got, end) = retry_in(
            &waits,
            || clock.read(),
            BUDGET_MS,
            || {
                assert!(relieved.get(), "relief before the first retry");
                alloc(&calls, 4096)
            },
            || relieved.set(true),
            |ms| clock.sleep(ms),
        );
        assert_eq!((got, end), (Some(4096), End::Waited(3 * STEP_MS)));
        assert_eq!(clock.slept.load(Relaxed), 3 * STEP_MS);
    }

    #[test]
    fn an_allocation_given_after_relief_needs_no_wait() {
        let (calls, alloc) = refusing(0);
        let (got, end) =
            retry_in(&Waits::new(), || (1, 1), BUDGET_MS, || alloc(&calls, 1), || {}, |_| panic!("no sleep"));
        assert_eq!((got, end), (Some(1), End::AtOnce));
    }

    /// Under the submission lock (`cap` 0): relief and one try, no sleep.
    #[test]
    fn a_caller_under_the_submission_lock_never_waits() {
        let (waits, clock) = (Waits::new(), Clock::new());
        let tries = Cell::new(0);
        let end = retry_in(&waits, || clock.read(), 0, || {
            tries.set(tries.get() + 1);
            None::<u64>
        }, || {}, |_| panic!("no sleep"))
        .1;
        assert_eq!((end, tries.get()), (End::GaveUp, 1));
    }

    /// The review's case: 50 refusals in one frame cost at most the frame's budget, and after
    /// the first give-up the rest neither wait nor take from it.
    #[test]
    fn a_burst_of_fifty_refusals_in_one_frame_costs_at_most_the_budget() {
        let (waits, clock) = (Waits::new(), Clock::new());
        let ends: Vec<End> = (0..50).map(|_| refused(&waits, &clock, BUDGET_MS)).collect();
        assert!(ends.iter().all(|&e| e == End::GaveUp));
        assert!(clock.slept.load(Relaxed) <= BUDGET_MS, "slept {}", clock.slept.load(Relaxed));
        assert_eq!(clock.slept.load(Relaxed), BUDGET_MS, "the first used it, the others none");
    }

    /// The same burst on 8 threads at once: the budget is shared, not per thread.
    #[test]
    fn threads_share_one_budget_per_frame() {
        let waits = Waits::new();
        let clock = Clock::new();
        // A clock that does not move: only the budget stops the waits (no cool-down yet).
        let taken = AtomicU64::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..50 {
                        if waits.take(clock.now.load(Relaxed), 7, STEP_MS, BUDGET_MS) {
                            taken.fetch_add(STEP_MS, Relaxed);
                        }
                    }
                });
            }
        });
        assert_eq!(taken.load(Relaxed), BUDGET_MS);
    }

    /// A shortage that lasts: every frame has 50 refusals for 10 s at 30 fps. No frame waits
    /// more than the budget, and with the cool-down only one frame in [`COOL_MS`] waits at all.
    #[test]
    fn a_lasting_shortage_costs_at_most_the_budget_per_frame() {
        let (waits, clock) = (Waits::new(), Clock::new());
        let mut frames_that_waited = 0;
        for _ in 0..300 {
            let before = clock.slept.load(Relaxed);
            for _ in 0..50 {
                refused(&waits, &clock, BUDGET_MS);
            }
            let spent = clock.slept.load(Relaxed) - before;
            assert!(spent <= BUDGET_MS, "a frame waited {spent} ms");
            frames_that_waited += usize::from(spent > 0);
            clock.frame(33);
        }
        let seconds = clock.now.load(Relaxed) / 1000;
        assert!(frames_that_waited as u64 <= seconds * 1000 / COOL_MS + 1, "{frames_that_waited} frames waited");
        assert!(frames_that_waited >= 2, "the budget comes back after the cool-down");
    }

    /// A window refused whole steps down to pieces that cover it exactly, none larger than
    /// [`PIECE`]; one refused piece gives none (the window stays to be sent whole).
    #[test]
    fn a_window_steps_down_to_pieces_that_cover_it_or_to_none() {
        let (from, to) = (0x1000, 0x1000 + 3 * PIECE + 100);
        let whole_refused = |n: u64| (n <= PIECE as u64).then_some(n);
        let pieces = pieces_with(from, to, PIECE, whole_refused).unwrap();
        assert_eq!(pieces.len(), 4);
        assert_eq!(pieces.first().unwrap().0, from);
        assert_eq!(pieces.last().unwrap().1, to);
        assert!(pieces.windows(2).all(|w| w[0].1 == w[1].0));
        assert!(
            pieces
                .iter()
                .all(|&(a, b, n)| b - a <= PIECE && n == (b - a) as u64)
        );
        let (calls, alloc) = refusing(0);
        let third_refused = |n: u64| {
            let got = alloc(&calls, n);
            (calls.get() != 3).then_some(got).flatten()
        };
        assert!(pieces_with(from, to, PIECE, third_refused).is_none());
    }

    #[test]
    fn a_fetch_buffer_steps_down_to_its_own_bytes() {
        assert_eq!(fetch_size(70_000), 128 << 10);
        assert_eq!(fetch_size(0), 64 << 10);
        let total = (16u64 << 20) + 1;
        assert!(fetch_size(total) >= total && fetch_size(total) < total.next_multiple_of(16 << 20));
    }
}
