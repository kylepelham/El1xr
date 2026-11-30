//! (submitpipe, #480) `VICTORY_ASK_SHARE_PROBE=1` (Live, off by default; diag, nothing it
//! does changes what is asked or copied): how much of the submissions' write-watch askings one
//! shared asking could stand for, before the watch side of `VICTORY_ASK_SHARE` exists.
//!
//! watchcut's proposal (their ADDENDUM to submitpipe, 2026-11-30): when submission K asks, it
//! also asks for the ranges of the submissions the title has already handed over (queued behind
//! K under `VICTORY_ASYNC_SUBMIT`). Their title writes came before K's asking, so a later
//! asking of theirs finds nothing an asking at K did not; they keep K's asking unless a landing
//! ran since (a copy-back writes title memory). watchcut builds the watch side
//! (`watch::ask_once_shared`); the host's part is here: which submissions were queued at which
//! asking, their ranges, and the landings since.
//!
//! At each asking ([`at_ask`]): the queue being run is looked at (`queue::queued_runs`); each
//! submission queued there that no earlier asking saw gets this asking's number on its first
//! list (`Deferred::share_seen`; the mark goes with the list when a run is merged into another,
//! and the list's reset clears it), and the asking keeps the union of its own ranges and theirs.
//! When such a submission asks in turn, it is counted as one the shared asking would have
//! served if that asking's union covers every range it asks for and no landing ran since; its
//! own asking's time is what sharing would save. The askings kept are the last [`KEPT`].

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::HostList;

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_ASK_SHARE_PROBE");

/// Askings kept for the submissions queued at them.
const KEPT: usize = 16;

/// Asking numbers (0 is none).
static SEQ: AtomicU64 = AtomicU64::new(0);

/// One asking: its number, the union of its ranges and those queued behind it (sorted,
/// joined), the landings run when it was made.
struct Asking {
    n: u64,
    union: Vec<(usize, usize)>,
    settles: u64,
}

static ASKINGS: Mutex<VecDeque<Asking>> = Mutex::new(VecDeque::new());

/// Since the last line: askings, submissions queued behind them, asked while queued at an
/// earlier asking, of them covered with no landing since, not covered, a landing since, us of
/// the covered ones' askings, bytes the queued ranges add to an asking, bytes asked.
static STATS: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];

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

fn bytes(ranges: &[(usize, usize)]) -> u64 {
    ranges.iter().map(|r| (r.1 - r.0) as u64).sum()
}

/// Whether every range of `wanted` lies inside one of `have` (sorted, joined).
fn covers(have: &[(usize, usize)], wanted: &[(usize, usize)]) -> bool {
    wanted.iter().filter(|w| w.0 < w.1).all(|&(a, b)| {
        let i = have.partition_point(|h| h.1 <= a);
        have.get(i).is_some_and(|h| h.0 <= a && b <= h.1)
    })
}

/// What a submission first seen queued at asking `seen` asking for `own` with `settles`
/// landings run would have had from that asking: `Some(true)` served, `Some(false)` a landing
/// since, `None` not covered (or the asking is no longer kept).
fn served(
    askings: &VecDeque<Asking>,
    seen: u64,
    own: &[(usize, usize)],
    settles: u64,
) -> Option<bool> {
    let asking = askings.iter().find(|a| a.n == seen)?;
    if !covers(&asking.union, own) {
        return None;
    }
    Some(asking.settles == settles)
}

/// A submission's one asking (`runs`, asking for `own`), `asked_us` long, has been made.
pub(crate) fn at_ask(runs: &[&HostList], own: &[(usize, usize)], asked_us: u64) {
    if !ON.get_bool() {
        return;
    }
    let settles = crate::staged_prep::settles();
    let seen = runs.first().map_or(0, |l| l.deferred().share_seen);
    let mut askings = ASKINGS.lock().unwrap_or_else(|e| e.into_inner());
    STATS[0].fetch_add(1, Relaxed);
    if seen != 0 {
        STATS[2].fetch_add(1, Relaxed);
        match served(&askings, seen, own, settles) {
            Some(true) => {
                STATS[3].fetch_add(1, Relaxed);
                STATS[6].fetch_add(asked_us, Relaxed);
            }
            Some(false) => drop(STATS[5].fetch_add(1, Relaxed)),
            None => drop(STATS[4].fetch_add(1, Relaxed)),
        }
    }
    let n = SEQ.fetch_add(1, Relaxed) + 1;
    let mut union = own.to_vec();
    let mut queued = 0u64;
    #[cfg(windows)]
    crate::queue::queued_runs(|hosts| {
        let Some(first) = hosts.first() else {
            return;
        };
        queued += 1;
        let mut d = first.deferred();
        if d.share_seen == 0 {
            d.share_seen = n;
        }
        drop(d);
        union.extend(super::ask::spans_for(hosts));
    });
    STATS[1].fetch_add(queued, Relaxed);
    let own_bytes = bytes(&joined(own.to_vec()));
    let union = joined(union);
    STATS[7].fetch_add(bytes(&union).saturating_sub(own_bytes), Relaxed);
    STATS[8].fetch_add(own_bytes, Relaxed);
    if askings.len() == KEPT {
        askings.pop_front();
    }
    askings.push_back(Asking { n, union, settles });
}

/// (`VICTORY_ASK_SHARE`) The title hands over a run (`lists`, on its thread, after its
/// writes): each list gets the hand-over's stamp, whichever opens the run when it is prepared.
pub(crate) fn handed(lists: &[&HostList]) {
    if !crate::watch::ask_share::on() {
        return;
    }
    let stamp = crate::watch::ask_share::handed_over();
    for list in lists {
        list.deferred().share_after = stamp;
    }
}

/// (`VICTORY_ASK_SHARE`) A submission's one asking, sharing: its own ranges and those of the
/// submissions queued behind it, or the shared asking it keeps (`staged_prep::ask_shared`, by
/// `watch::per_submit::ask_shared` with `VICTORY_STAGED_PREP`). False with nothing done: the
/// caller asks as before.
pub(crate) fn ask(runs: &[&HostList], own: &[(usize, usize)]) -> bool {
    if !crate::watch::ask_share::on() {
        return false;
    }
    let after = runs.first().map_or(0, |l| l.deferred().share_after);
    let mut queued = Vec::new();
    #[cfg(windows)]
    crate::queue::queued_runs(|hosts| queued.extend(super::ask::spans_for(hosts)));
    crate::staged_prep::ask_shared(own, &joined(queued), after);
    true
}

/// (`VICTORY_ASK_SHARE`) Held over a write of ours back into title memory (a copy-back or a
/// card merge, on the submitting or the land thread): when dropped, after the writes, no
/// asking made before is kept (`watch::ask_share::share_break`).
pub(crate) struct BreakAfter(Option<fn()>);

impl BreakAfter {
    pub(crate) fn new() -> Self {
        Self(crate::watch::ask_share::on().then_some(crate::watch::ask_share::share_break as fn()))
    }
}

impl Drop for BreakAfter {
    fn drop(&mut self) {
        if let Some(share_break) = self.0 {
            share_break();
        }
    }
}

/// Once per frame line.
pub(crate) fn line(frames: f64) {
    let s = STATS.each_ref().map(|a| a.swap(0, Relaxed) as f64);
    if !ON.get_bool() || s[0] == 0.0 {
        return;
    }
    tracing::info!(
        "ask share probe per frame (VICTORY_ASK_SHARE_PROBE=1): {:.1} askings over {:.0} MB, {:.2} submissions queued behind each, \
         {:.1} asked while queued at an earlier asking: {:.1} covered with no landing since ({:.2} ms of asking a shared one would save), \
         {:.1} not covered, {:.1} a landing since; the queued ranges add {:.0} MB to an asking",
        s[0] / frames,
        s[8] / frames / 1e6,
        s[1] / s[0],
        s[2] / frames,
        s[3] / frames,
        s[6] / frames / 1e3,
        s[4] / frames,
        s[5] / frames,
        s[7] / s[0] / 1e6,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asking(n: u64, union: &[(usize, usize)], settles: u64) -> Asking {
        Asking {
            n,
            union: union.to_vec(),
            settles,
        }
    }

    #[test]
    fn a_submission_is_served_only_if_covered_and_nothing_landed_since() {
        let askings: VecDeque<_> = [
            asking(3, &[(0, 100), (200, 300)], 7),
            asking(4, &[(0, 50)], 8),
        ]
        .into();
        assert_eq!(served(&askings, 3, &[(10, 20), (250, 300)], 7), Some(true));
        assert_eq!(
            served(&askings, 3, &[(10, 20)], 8),
            Some(false),
            "a landing since"
        );
        assert_eq!(served(&askings, 3, &[(90, 210)], 7), None, "a gap");
        assert_eq!(served(&askings, 4, &[(10, 60)], 8), None, "past the end");
        assert_eq!(served(&askings, 2, &[(0, 1)], 7), None, "no longer kept");
    }

    static BROKEN: AtomicU64 = AtomicU64::new(0);
    fn count_break() {
        BROKEN.fetch_add(1, Relaxed);
    }

    /// A write back breaks sharing once its writes are done (when the guard is dropped), not
    /// before; with the switch off nothing is broken.
    #[test]
    fn a_write_back_breaks_after_its_writes() {
        let before = BROKEN.load(Relaxed);
        {
            let _break = BreakAfter(Some(count_break));
            assert_eq!(BROKEN.load(Relaxed), before, "not before the writes");
        }
        assert_eq!(BROKEN.load(Relaxed), before + 1);
        if std::env::var_os("VICTORY_ASK_SHARE").is_none() {
            assert!(BreakAfter::new().0.is_none(), "off: nothing to break");
            assert!(!ask(&[], &[(0, 1)]), "off: the caller asks as before");
        }
    }

    #[test]
    fn ranges_join_and_count_once() {
        assert_eq!(joined(vec![(5, 9), (0, 4), (3, 6), (10, 10)]), vec![(0, 9)]);
        assert_eq!(bytes(&joined(vec![(0, 10), (5, 15), (20, 30)])), 25);
        assert!(covers(&[(0, 9)], &[(1, 2), (8, 9), (4, 4)]));
        assert!(!covers(&[(0, 9)], &[(8, 10)]));
    }
}
