//! (submitpipe, #480) `VICTORY_STAGED_STALE=1` (Live, off by default; acts only with
//! `VICTORY_STAGED_PREP` acting): the next submission's check behind flights
//! ([`super::stale_under_flights`], 4-5 ms a frame on the submitting thread at the dock) is done
//! in two parts. The merges under writes for the copies this submission does not touch are made
//! while its last refreshes run ([`ahead`]), beside the asking made ahead; the next submission's
//! preparation then merges only the rest ([`check`]).
//!
//! Why a copy merged ahead needs no merge again, and which ones are left for later:
//! - A merge (`Shadow::merge_under_writes`) puts the title's bytes beside the card writes of
//!   flights in the air. Ahead, the flights in the air are those before K, the submission
//!   being prepared: K is not sent yet. So no copy K touches is merged ahead (its refreshes,
//!   its declared card writes, its ReBAR refreshes: [`touched`]): K's own flight adds writes
//!   to them, and K's refreshes may still be running on them. The broken-on-purpose test shows
//!   that a merge ahead of a copy K writes would be skipped later and miss K's writes.
//! - At K+1's preparation, a copy whose span lies inside the span merged ahead is left out.
//!   Every other copy (more lists merged in, a copy that had no pending writes ahead, a copy
//!   K touched) is merged as before, and the ReBAR and lazy checks are all made again.
//! - A landing since the merges ahead (`Host::settle`, counted by `crate::staged_prep`) drops
//!   them: K+1 checks everything as before.
//!
//! A settle the merges ahead found due is still made, at K+1's preparation (their answer is
//! kept). Not in any key.

use super::*;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_STAGED_STALE");

type Key = usize;

/// What the next submission's lists hold for the check, taken under the queue's lock.
#[derive(Default)]
pub(crate) struct Snapshot {
    refresh: Vec<(Arc<crate::shadow::Shadow>, usize, usize)>,
}

/// The merges made ahead, for the submission that follows `during`.
struct Early {
    during: u64,
    settles: u64,
    merged: std::collections::HashMap<Key, (usize, usize)>,
    stale: bool,
}

static EARLY: Mutex<Option<Early>> = Mutex::new(None);

thread_local! {
    /// The copies the submission being prepared touches.
    static TOUCHED: std::cell::RefCell<std::collections::HashSet<Key>> = std::cell::RefCell::new(Default::default());
}

/// Copies merged ahead, merged at preparing, checks that used merges ahead; us ahead.
static STATS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

fn on() -> bool {
    ON.get_bool() && crate::staged_prep::on() && step_index() && late_exact()
}

fn key(shadow: &Arc<crate::shadow::Shadow>) -> Key {
    Arc::as_ptr(shadow) as usize
}

/// The copies `runs` touch: refreshed, declared written by the card, or refreshed as ReBAR.
fn touched(runs: &[&HostList]) -> std::collections::HashSet<Key> {
    let mut out = std::collections::HashSet::new();
    for list in runs {
        let d = list.deferred();
        out.extend(d.refresh_spans.iter().map(|s| key(&s.0)));
        out.extend(d.gpu_writes.iter().map(|w| key(&w.0)));
        out.extend(d.rebar_refreshes.iter().map(|r| key(&r.0)));
    }
    out
}

/// A submission's asking, with the copies it touches noted (in place of `staged_prep::ask`).
pub(crate) fn ask(runs: &[&HostList], ranges: &[(usize, usize)]) {
    let set = if on() {
        touched(runs)
    } else {
        Default::default()
    };
    TOUCHED.with(|t| *t.borrow_mut() = set);
    let t = std::time::Instant::now();
    if !super::ask_share::ask(runs, ranges) {
        crate::staged_prep::ask(ranges);
    }
    super::ask_share::at_ask(runs, ranges, t.elapsed().as_micros() as u64);
}

/// Under the queue's lock: what the check needs of the next submission's lists.
pub(crate) fn snapshot(lists: &[&HostList]) -> Snapshot {
    if !on() {
        return Snapshot::default();
    }
    let mut refresh = Vec::new();
    for list in lists {
        refresh.extend(list.deferred().refresh_spans.iter().cloned());
    }
    Snapshot { refresh }
}

/// Per copy, the span of `refresh` (as the check takes them), of the copies `keep` keeps.
fn spans_of(
    refresh: impl IntoIterator<Item = (Arc<crate::shadow::Shadow>, usize, usize)>,
    keep: impl Fn(&Arc<crate::shadow::Shadow>) -> bool,
) -> Vec<(Arc<crate::shadow::Shadow>, usize, usize)> {
    let mut spans: Vec<(Arc<crate::shadow::Shadow>, usize, usize)> = Vec::new();
    let mut index: std::collections::HashMap<Key, usize> = std::collections::HashMap::new();
    for (shadow, from, to) in refresh {
        if !keep(&shadow) {
            continue;
        }
        match index.get(&key(&shadow)) {
            Some(&i) => (spans[i].1, spans[i].2) = (spans[i].1.min(from), spans[i].2.max(to)),
            None => {
                index.insert(key(&shadow), spans.len());
                spans.push((shadow, from, to));
            }
        }
    }
    spans
}

/// Of the copies with pending card writes, those a merge ahead may take: not touched by the
/// submission being prepared.
fn ahead_keys(
    pending: &[(Key, usize, usize)],
    touched: &std::collections::HashSet<Key>,
) -> Vec<(Key, usize, usize)> {
    pending
        .iter()
        .copied()
        .filter(|p| !touched.contains(&p.0))
        .collect()
}

/// Of the spans to check now, those the merges ahead did not cover.
fn left(
    now: &[(Key, usize, usize)],
    merged: &std::collections::HashMap<Key, (usize, usize)>,
) -> Vec<bool> {
    now.iter()
        .map(|&(k, a, b)| !merged.get(&k).is_some_and(|&(x, y)| x <= a && b <= y))
        .collect()
}

/// While the submission's last refreshes run: the next one's merges under writes, for the
/// copies this one does not touch.
pub(crate) fn ahead(next: Snapshot) {
    if !on() || next.refresh.is_empty() {
        return;
    }
    let during = crate::staged_prep::preparing_id();
    if during == 0 {
        return;
    }
    let t = std::time::Instant::now();
    let settles = crate::staged_prep::settles();
    let spans = TOUCHED.with(|touched| {
        let touched = touched.borrow();
        spans_of(next.refresh, |s| {
            s.writes_pending() && !touched.contains(&key(s))
        })
    });
    let keyed: Vec<(Key, usize, usize)> = spans.iter().map(|s| (key(&s.0), s.1, s.2)).collect();
    let merged: std::collections::HashMap<Key, (usize, usize)> = TOUCHED
        .with(|t| ahead_keys(&keyed, &t.borrow()))
        .into_iter()
        .map(|(k, a, b)| (k, (a, b)))
        .collect();
    STATS[0].fetch_add(spans.len() as u64, Ordering::Relaxed);
    let mut lap = crate::card_prof::Lap::new();
    let stale = !spans.is_empty() && late::stale_spans(spans, &mut lap);
    STATS[4].fetch_add(t.elapsed().as_micros() as u64, Ordering::Relaxed);
    *EARLY.lock().unwrap_or_else(|e| e.into_inner()) = Some(Early {
        during,
        settles,
        merged,
        stale,
    });
}

/// The check behind flights at preparing (in place of [`super::stale_under_flights`]).
pub(crate) fn check(runs: &[&HostList]) -> bool {
    let early = EARLY.lock().unwrap_or_else(|e| e.into_inner()).take();
    let Some(early) = early.filter(|e| {
        on() && e.during == crate::staged_prep::previous_id()
            && e.settles == crate::staged_prep::settles()
    }) else {
        return stale_under_flights(runs);
    };
    STATS[2].fetch_add(1, Ordering::Relaxed);
    // The ReBAR and lazy checks, made again in full.
    let mut refresh = Vec::new();
    for list in runs {
        let d = list.deferred();
        for (shadow, address, len) in &d.rebar_refreshes {
            if shadow.rebar_stale(*address, *len) {
                return true;
            }
        }
        for (shadow, ranges) in &d.gpu_writes {
            if shadow.writes_pending()
                && ranges
                    .iter()
                    .any(|&(a, e)| shadow.has_lazy_resync_under_writes(a, e - a))
            {
                return true;
            }
        }
        refresh.extend(d.refresh_spans.iter().cloned());
    }
    let spans = spans_of(refresh, |s| s.writes_pending());
    let keyed: Vec<(Key, usize, usize)> = spans.iter().map(|s| (key(&s.0), s.1, s.2)).collect();
    let keep = left(&keyed, &early.merged);
    let rest: Vec<_> = spans
        .into_iter()
        .zip(keep)
        .filter_map(|(s, k)| k.then_some(s))
        .collect();
    STATS[1].fetch_add(rest.len() as u64, Ordering::Relaxed);
    let mut lap = crate::card_prof::Lap::new();
    let stale = !rest.is_empty() && late::stale_spans(rest, &mut lap);
    early.stale || stale
}

/// With the staged preparation's line.
pub(crate) fn line(frames: f64) {
    let [ahead, now, used, _, us] =
        [0, 1, 2, 3, 4].map(|i| STATS[i].swap(0, Ordering::Relaxed) as f64 / frames);
    if ON.get_bool() {
        tracing::info!(
            "staged check behind flights per frame (VICTORY_STAGED_STALE=1): {ahead:.1} copies merged ahead in {:.2} ms, \
             {used:.1} checks used them, {now:.1} copies left to merge at preparing",
            us / 1000.0
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{ahead_keys, left};
    use std::collections::{HashMap, HashSet};

    /// A copy merged ahead is left out later only inside the span it was merged for. A copy the
    /// submission being prepared writes is never merged ahead, so it is merged later, after its
    /// flight joined the writes in the air. Broken on purpose: merging it ahead would leave it
    /// out later, and the writes of that flight would not be merged.
    #[test]
    fn a_copy_this_submission_writes_is_merged_after_it_not_ahead() {
        const X: usize = 1; // written by K's lists
        const Y: usize = 2; // not touched by K
        let pending_ahead = [(X, 0, 100), (Y, 0, 100)];
        let touched_by_k: HashSet<usize> = [X].into_iter().collect();
        let merged: HashMap<usize, (usize, usize)> = ahead_keys(&pending_ahead, &touched_by_k)
            .into_iter()
            .map(|(k, a, b)| (k, (a, b)))
            .collect();
        assert_eq!(merged.keys().copied().collect::<Vec<_>>(), vec![Y]);
        // At K+1's preparation: X has K's writes pending now, Y as before, Y wider elsewhere.
        let now = [(X, 0, 100), (Y, 10, 90), (Y, 0, 120)];
        assert_eq!(left(&now, &merged), vec![true, false, true]);
        // Broken: X merged ahead as well, and left out at preparing.
        let broken: HashMap<usize, (usize, usize)> =
            pending_ahead.iter().map(|&(k, a, b)| (k, (a, b))).collect();
        assert_eq!(
            left(&now[..1], &broken),
            vec![false],
            "the broken order misses K's writes on X"
        );
        assert_ne!(left(&now[..1], &broken), left(&now[..1], &merged));
    }

    #[test]
    fn a_copy_with_no_merge_ahead_is_merged_at_preparing() {
        let merged = HashMap::new();
        assert_eq!(left(&[(7, 0, 1)], &merged), vec![true]);
    }
}
