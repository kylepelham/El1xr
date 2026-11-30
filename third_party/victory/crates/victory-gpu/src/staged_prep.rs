//! (submitpipe, #480) `VICTORY_STAGED_PREP=1` (Live, off by default; acts only with
//! `VICTORY_WATCH_PER_SUBMIT=1`, read at start): the next submission's write-watch asking
//! (`ask_once`, about 4.5 ms of kernel calls a frame at the dock) is made while this
//! submission's submitting thread waits for its last refreshes (`host_flush_beside`, 7.5-13 ms
//! a frame idle there), not when the next submission's preparation begins.
//!
//! The stages, for submission K and the next one, K+1:
//! 1. K's preparation asks ([`ask`]): through `watch::per_submit::ask(K, ..)`, and the
//!    submitting thread works for K (`per_submit::enter`). Every thread that runs K's
//!    refreshes enters K too: the beside thread ([`carry`]) and the kept threads (`wide`, by
//!    `per_submit::current`). Their answers come from K's record, whatever the journal holds.
//! 2. While K's thread waits for those refreshes ([`ahead`]), it reads the next submission's
//!    lists from the queue (a look, nothing taken or reordered: `queue::next_run_spans`) and
//!    asks for them as K+1 (`per_submit::ask(K+1, ..)`). Nothing else of K+1's runs there.
//! 3. K's refreshes end, and K's preparation goes on and is sent as before.
//! 4. K+1's preparation asks ([`ask`]): K's record goes (`finish`), and the asking made ahead
//!    stands for K+1 if it covers every range K+1 asks for and no landing ran since it was made
//!    (a copy-back writes title memory that other copies must see: [`settled`]). Otherwise
//!    K+1 asks as before.
//!
//! The barrier: K+1's game-memory writes (`run_deferred`) and everything after them start only
//! when K's preparation has returned, which is after K's refreshes ended (step 3). The card
//! sees the same submissions in the same order with the same signals: the queue is only read.
//! Not overlapped: the check behind flights (`stale_flights`). It must see K in the air, and
//! K is not sent at step 2.
//!
//! What a reused asking does not see, against asking at K+1's preparation: a CPU write of the
//! title's to kernel-watched memory between step 2 and step 4. K+1's lists were submitted
//! before step 2, so such a write is the title's work on a later frame. Our own writes there
//! (`watch::wrote`) carry newer stamps and are copied. Not in any key.

use std::cell::RefCell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use crate::watch::per_submit;

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_STAGED_PREP");

/// Whether the stages act: the switch, the per-submission records, one asking per submission.
pub(crate) fn on() -> bool {
    if !ON.get_bool() {
        return false;
    }
    if !per_submit::on() {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!(
                "VICTORY_STAGED_PREP=1 needs VICTORY_WATCH_PER_SUBMIT=1 at start: it does nothing"
            );
        }
        return false;
    }
    crate::watch::once()
}

/// Submission numbers for the records (0 is none).
static NEXT: AtomicU64 = AtomicU64::new(1);

/// Landings since start ([`settled`]).
static SETTLES: AtomicU64 = AtomicU64::new(0);

/// An asking made ahead for the next submission.
#[derive(Clone, Debug, PartialEq)]
struct Early {
    id: u64,
    /// Made while this submission was prepared.
    during: u64,
    /// Its ranges, sorted and joined.
    ranges: Vec<(usize, usize)>,
    settles: u64,
}

static EARLY: Mutex<Option<Early>> = Mutex::new(None);

thread_local! {
    /// The submission the submitting thread prepares, and the guard that says so.
    static MINE: RefCell<Option<(u64, per_submit::Entered)>> = const { RefCell::new(None) };
}

/// Askings made ahead, of them used, ranges asked ahead, us asking ahead; since the last line.
static STATS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// A landing (`Host::settle`) runs.
pub(crate) fn settled() {
    SETTLES.fetch_add(1, Relaxed);
    // (`VICTORY_ASK_SHARE`) The landing writes title memory: no asking made before is kept.
    crate::watch::ask_share::share_break();
}

fn joined(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    ranges.retain(|r| r.0 < r.1);
    ranges.sort_unstable();
    let mut out: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (a, b) in ranges {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// Whether every range of `wanted` lies inside one of `have` (sorted, joined).
fn covers(have: &[(usize, usize)], wanted: &[(usize, usize)]) -> bool {
    wanted.iter().filter(|w| w.0 < w.1).all(|&(a, b)| {
        let i = have.partition_point(|h| h.1 <= a);
        have.get(i).is_some_and(|h| h.0 <= a && b <= h.1)
    })
}

/// Whether the asking made ahead stands for the submission that follows `during`, asking for
/// `wanted`, with `settles` landings run so far.
fn usable(early: &Early, during: u64, wanted: &[(usize, usize)], settles: u64) -> bool {
    early.during == during && early.settles == settles && covers(&early.ranges, wanted)
}

/// The submission prepared before the one being prepared (0: none).
static PREVIOUS: AtomicU64 = AtomicU64::new(0);

/// The submission the submitting thread prepares (0: none).
pub(crate) fn preparing_id() -> u64 {
    preparing()
}

/// The submission prepared before this one ([`ask`] sets it).
pub(crate) fn previous_id() -> u64 {
    PREVIOUS.load(Relaxed)
}

/// Landings so far.
pub(crate) fn settles() -> u64 {
    SETTLES.load(Relaxed)
}

/// The submission the submitting thread prepares (0: none).
fn preparing() -> u64 {
    MINE.with(|m| m.borrow().as_ref().map_or(0, |m| m.0))
}

/// The submission being prepared is done with: its record goes.
fn finish_mine() -> u64 {
    let Some((id, entered)) = MINE.with(|m| m.borrow_mut().take()) else {
        return 0;
    };
    drop(entered);
    per_submit::finish(id);
    id
}

fn enter_mine(id: u64) {
    let entered = per_submit::enter(id);
    MINE.with(|m| *m.borrow_mut() = Some((id, entered)));
}

/// A submission's one asking (in place of `watch::ask_once`).
pub(crate) fn ask(ranges: &[(usize, usize)]) {
    ask_with(ranges, None);
}

/// (`VICTORY_ASK_SHARE`) [`ask`], sharing the asking with the submissions queued behind
/// (`queued`, their ranges; `after`, this submission's hand-over stamp).
pub(crate) fn ask_shared(ranges: &[(usize, usize)], queued: &[(usize, usize)], after: u64) {
    ask_with(ranges, Some((queued, after)));
}

fn ask_with(ranges: &[(usize, usize)], share: Option<(&[(usize, usize)], u64)>) {
    if !on() {
        finish_mine();
        match share {
            Some((queued, after)) => {
                let _ = crate::watch::ask_share::ask_once_shared(ranges, queued, after);
            }
            None => crate::watch::ask_once(ranges),
        }
        return;
    }
    let before = finish_mine();
    PREVIOUS.store(before, Relaxed);
    let early = EARLY.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(early) = early {
        if usable(&early, before, ranges, SETTLES.load(Relaxed)) {
            STATS[1].fetch_add(1, Relaxed);
            enter_mine(early.id);
            return;
        }
        per_submit::finish(early.id);
    }
    let id = NEXT.fetch_add(1, Relaxed);
    match share {
        Some((queued, after)) => {
            let _ = per_submit::ask_shared(id, ranges, queued, after);
        }
        None => per_submit::ask(id, ranges),
    }
    enter_mine(id);
}

/// The asking made again after a landing (the check behind flights found it stale).
pub(crate) fn ask_again(ranges: &[(usize, usize)]) {
    let id = preparing();
    if on() && id != 0 {
        per_submit::ask(id, ranges);
    } else {
        crate::watch::ask_once(ranges);
    }
}

/// `work` for the beside thread, working for the submission this thread prepares.
pub(crate) fn carry(work: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send> {
    let id = per_submit::current();
    if id == 0 || !per_submit::on() {
        return work;
    }
    Box::new(move || {
        let _entered = per_submit::enter(id);
        work();
    })
}

/// While this submission's refreshes run: the next submission's asking, if its lists are queued.
pub(crate) fn ahead() {
    let during = preparing();
    if during == 0 || !on() {
        return;
    }
    if EARLY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|e| e.during == during)
    {
        return;
    }
    let Some((spans, snapshot)) = crate::queue::next_run() else {
        return;
    };
    let t = std::time::Instant::now();
    let settles = SETTLES.load(Relaxed);
    let ranges = joined(spans);
    let id = NEXT.fetch_add(1, Relaxed);
    per_submit::ask(id, &ranges);
    STATS[0].fetch_add(1, Relaxed);
    STATS[2].fetch_add(ranges.len() as u64, Relaxed);
    STATS[3].fetch_add(t.elapsed().as_micros() as u64, Relaxed);
    let old = EARLY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(Early {
            id,
            during,
            ranges,
            settles,
        });
    if let Some(old) = old {
        per_submit::finish(old.id);
    }
    // (`VICTORY_STAGED_STALE`) The next submission's merges under writes, as far as they may go.
    crate::host::staged_stale::ahead(snapshot);
}

/// With the flush-beside line.
pub(crate) fn line(frames: f64) {
    crate::host::staged_stale::line(frames);
    let [made, used, ranges, us] = [0, 1, 2, 3].map(|i| STATS[i].swap(0, Relaxed) as f64 / frames);
    if ON.get_bool() {
        tracing::info!(
            "staged preparation per frame (VICTORY_STAGED_PREP=1, VICTORY_WATCH_PER_SUBMIT={}): {made:.1} askings made ahead \
             while refreshes ran ({ranges:.0} ranges, {:.2} ms), {used:.1} of them stood for their submission",
            u8::from(per_submit::on()),
            us / 1000.0
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn early(during: u64, ranges: &[(usize, usize)], settles: u64) -> Early {
        Early {
            id: 9,
            during,
            ranges: joined(ranges.to_vec()),
            settles,
        }
    }

    #[test]
    fn ranges_join_and_cover() {
        let have = joined(vec![(50, 60), (0, 10), (5, 20), (100, 200), (200, 210)]);
        assert_eq!(have, vec![(0, 20), (50, 60), (100, 210)]);
        assert!(covers(&have, &[(0, 20), (55, 56), (150, 210), (7, 7)]));
        assert!(!covers(&have, &[(15, 25)]), "past the end of a range");
        assert!(!covers(&have, &[(40, 52)]), "before a range");
        assert!(!covers(&have, &[(60, 100)]), "between ranges");
        assert!(!covers(&[], &[(1, 2)]));
    }

    /// The asking made ahead stands only for the submission right after the one it was made
    /// during, only if no landing ran since, and only if it covers all the submission asks for.
    #[test]
    fn an_asking_made_ahead_stands_only_where_asking_now_would_find_the_same() {
        let e = early(7, &[(0, 100), (200, 300)], 3);
        assert!(usable(&e, 7, &[(10, 90), (250, 300)], 3));
        assert!(
            !usable(&e, 7, &[(10, 90), (250, 301)], 3),
            "a range it did not ask"
        );
        assert!(
            !usable(&e, 7, &[(10, 90)], 4),
            "a landing wrote title memory since"
        );
        assert!(
            !usable(&e, 8, &[(10, 90)], 3),
            "made during another submission"
        );
    }

    /// Broken on purpose: an asking made ahead taken without checking for landings (as if
    /// `settled` were never called) would stand across a copy-back that wrote title memory, so
    /// a copy of the same addresses would keep its old bytes. The check refuses that case.
    #[test]
    fn the_landing_check_is_what_refuses_a_stale_asking() {
        let broken = |e: &Early, during: u64, wanted: &[(usize, usize)]| {
            e.during == during && covers(&e.ranges, wanted)
        };
        let e = early(1, &[(0, 4096)], 10);
        let after_a_landing = 11;
        assert!(broken(&e, 1, &[(0, 64)]), "the broken check takes it");
        assert!(
            !usable(&e, 1, &[(0, 64)], after_a_landing),
            "the real one does not"
        );
    }

    /// Off (or without the records): no asking ahead and no submission is entered, so every
    /// thread answers from the journal as before.
    #[test]
    fn off_nothing_is_kept_or_asked_ahead() {
        assert!(!on());
        ahead();
        assert_eq!(preparing(), 0);
        assert!(EARLY.lock().unwrap().is_none());
        assert_eq!(per_submit::current(), 0);
        let work = carry(Box::new(|| assert_eq!(per_submit::current(), 0)));
        work();
    }
}
