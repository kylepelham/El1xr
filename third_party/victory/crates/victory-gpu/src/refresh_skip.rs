//! (submitpipe, #480) `VICTORY_REFRESH_SKIP=1` (Live, off by default): a refresh of a range of
//! title memory that this submission's preparation already asked the write watch about, and
//! whose pages no write noted in the journal since has touched, copies nothing and asks again
//! nothing.
//!
//! The clean check at the head of every refresh (`watch::nothing_new`) lets a refresh go with
//! no asking only when the range lies in the submission's standing asking (`ask_once`) or in
//! blocks published clean. A range outside them is asked again in every flush that refreshes
//! it (the kernel's write watch or the guards: about 40-50 ms of the helpers' CPU a frame,
//! FLUSH_PROF), though it was asked in an earlier flush of the same submission and nothing was
//! noted written since. With the switch, such an asking made during this submission counts as
//! standing for its range, like `ask_once`'s, which was made earlier still.
//!
//! What forces the refresh as before, through the page stamps the check reads
//! (`watch::was_written_since_batch` against the copy's own stamps, with no page never copied):
//! a guard fault (the title's CPU write to guarded memory), our own writes to title memory
//! during the submission (`watch::wrote`: the title's buffer copies, fills), any asking since
//! that found the page written, and a page the copy never took. A landing (copy-back) runs
//! under `Host::submitted`, which preparation holds, so none falls inside one submission's
//! preparation. Not seen, as for every range inside the standing asking today: a CPU write of
//! the title's to kernel-watched memory after this submission's asking that no asking has
//! found yet. The record is dropped at each submission ([`next_submission`]), and acts only
//! while a submission's one asking stands (`watch::ask_once_active`). Not in any key.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::watch::PAGE;

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_REFRESH_SKIP");

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// The submission being prepared (low 32 bits used); 0 is never current.
static SUBMISSION: AtomicU64 = AtomicU64::new(1);

/// Slots of the record: a 64 KiB page's number (high 32 bits) and the submission whose
/// preparation asked about it (low 32 bits). Direct-mapped: a page that loses its slot to
/// another is simply asked again.
const SLOTS: usize = 1 << 18;
static RECORD: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];

/// Ranges and bytes skipped, since the last line.
static STATS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

fn slot(page: usize) -> &'static AtomicU64 {
    // Fibonacci hashing spreads neighbouring pages.
    &RECORD[(page as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) as usize >> (64 - 18)]
}

fn entry(page: usize, submission: u64) -> u64 {
    ((page as u64) << 32) | (submission & 0xffff_ffff)
}

/// A new submission's preparation begins: what earlier ones asked no longer stands.
pub(crate) fn next_submission() {
    let mut next = SUBMISSION.fetch_add(1, Ordering::AcqRel) + 1;
    // Keep 0 out of the low half (an empty slot reads 0).
    if next & 0xffff_ffff == 0 {
        next = SUBMISSION.fetch_add(1, Ordering::AcqRel) + 1;
    }
    let _ = next;
}

/// The write watch was asked about `[from, to)` (an answer came) during this submission.
/// Only pages wholly inside are recorded.
pub(crate) fn asked(from: usize, to: usize) {
    if on() {
        record(from, to, SUBMISSION.load(Ordering::Acquire));
    }
}

/// Records the pages wholly inside `[from, to)` as asked during submission `now`.
fn record(from: usize, to: usize, now: u64) {
    for page in from.div_ceil(PAGE)..to / PAGE {
        slot(page).store(entry(page, now), Ordering::Release);
    }
}

/// Whether every page of `[from, to)` was asked about during this submission's preparation,
/// with the switch on (for `crate::shadow::partial_clean`).
pub(crate) fn asked_now(from: usize, to: usize) -> bool {
    on() && crate::watch::ask_once_active() && all_asked(from, to, SUBMISSION.load(Ordering::Acquire))
}

/// Whether every page of `[from, to)` was asked about during this submission.
fn all_asked(from: usize, to: usize, now: u64) -> bool {
    (from / PAGE..to.div_ceil(PAGE))
        .all(|page| slot(page).load(Ordering::Acquire) == entry(page, now))
}

/// Whether the copy's own stamps (`copied`, its first page `base`) say every page of
/// `[from, to)` was taken, and the journal (`written_since`) notes no write newer than that.
fn stamps_clean(
    from: usize,
    to: usize,
    base: usize,
    copied: &[AtomicU64],
    written_since: impl FnOnce(&[(usize, u64)]) -> Vec<bool>,
) -> bool {
    let (first, last) = (from / PAGE, to.div_ceil(PAGE));
    let Some(off) = first.checked_sub(base) else {
        return false;
    };
    let Some(taken) = copied.get(off..off + (last - first)) else {
        return false;
    };
    let mut queries = Vec::with_capacity(last - first);
    for (i, at) in taken.iter().enumerate() {
        let v = at.load(Ordering::Acquire);
        if v == 0 {
            return false;
        }
        queries.push((first + i, v));
    }
    !written_since(&queries).into_iter().any(|w| w)
}

/// Whether a refresh of `[from, to)` of the copy may stop here (counted).
pub(crate) fn skip(from: usize, to: usize, base: usize, copied: &[AtomicU64]) -> bool {
    if from >= to || !on() || !crate::watch::light() || !crate::watch::ask_once_active() {
        return false;
    }
    let now = SUBMISSION.load(Ordering::Acquire);
    if !all_asked(from, to, now)
        || !stamps_clean(
            from,
            to,
            base,
            copied,
            crate::watch::was_written_since_batch,
        )
    {
        return false;
    }
    STATS[0].fetch_add(1, Ordering::Relaxed);
    STATS[1].fetch_add((to - from) as u64, Ordering::Relaxed);
    true
}

/// Once per frame line.
pub(crate) fn line(frames: f64) {
    let [n, bytes] = [0, 1].map(|i| STATS[i].swap(0, Ordering::Relaxed) as f64 / frames);
    if on() {
        tracing::info!(
            "refresh skip per frame (VICTORY_REFRESH_SKIP=1): {n:.0} refreshes left with no asking (asked earlier in this submission, nothing written since), {:.1} MB",
            bytes / 1e6
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamps(n: usize, v: u64) -> Vec<AtomicU64> {
        (0..n).map(|_| AtomicU64::new(v)).collect()
    }

    const BASE: usize = 0x7000_0000 / PAGE;

    /// Pages asked this submission, all taken, nothing newer in the journal: skipped. Any write
    /// noted since (a fault, our own copy, an asking that found it), a page never taken, a page
    /// not asked, or a new submission: refreshed.
    #[test]
    fn a_write_noted_since_or_a_new_submission_forces_the_refresh() {
        let at = BASE * PAGE;
        let (from, to) = (at + PAGE, at + 5 * PAGE);
        let copied = stamps(8, 40);
        next_submission();
        let now = SUBMISSION.load(Ordering::Acquire);
        record(from, to, now);
        let none = |q: &[(usize, u64)]| vec![false; q.len()];
        assert!(all_asked(from, to, now));
        assert!(stamps_clean(from, to, BASE, &copied, none));
        // A write noted after the copy took page 3 (a stamp newer than 40).
        let one = |q: &[(usize, u64)]| {
            q.iter()
                .map(|&(p, since)| p == BASE + 3 && since < 41)
                .collect()
        };
        assert!(!stamps_clean(from, to, BASE, &copied, one));
        // A page the copy never took.
        copied[2].store(0, Ordering::Release);
        assert!(!stamps_clean(from, to, BASE, &copied, none));
        copied[2].store(40, Ordering::Release);
        // A page outside what was asked.
        assert!(!all_asked(from, to + PAGE, now));
        assert!(!all_asked(from - PAGE, to, now));
        // The next submission: nothing stands.
        next_submission();
        assert!(!all_asked(from, to, SUBMISSION.load(Ordering::Acquire)));
        // Outside the copy.
        assert!(!stamps_clean(at - PAGE, to, BASE, &copied, none));
        assert!(!stamps_clean(from, at + 9 * PAGE, BASE, &copied, none));
    }

    /// Against the journal itself: a write it notes on one page (a fault, our own copy, an
    /// asking that found it) after the copy took the page forces the refresh.
    #[test]
    fn a_page_written_in_the_journal_after_it_was_taken_is_refreshed() {
        let base = 0x6d00_0000 / PAGE;
        let (from, to) = (base * PAGE, (base + 4) * PAGE);
        let taken = crate::watch::asking_for_test();
        let copied = stamps(4, taken);
        assert!(stamps_clean(from, to, base, &copied, crate::watch::was_written_since_batch));
        crate::watch::written_for_test(base + 2);
        assert!(!stamps_clean(from, to, base, &copied, crate::watch::was_written_since_batch));
        assert!(stamps_clean(from, (base + 2) * PAGE, base, &copied, crate::watch::was_written_since_batch));
    }

    #[test]
    fn only_pages_wholly_inside_an_asking_are_recorded() {
        next_submission();
        let now = SUBMISSION.load(Ordering::Acquire);
        let at = (BASE + 100) * PAGE;
        record(at + 10, at + 3 * PAGE - 10, now);
        assert!(all_asked(at + PAGE, at + 2 * PAGE, now));
        assert!(
            !all_asked(at, at + 2 * PAGE, now),
            "the first page was asked in part"
        );
        assert!(
            !all_asked(at + PAGE, at + 3 * PAGE, now),
            "the last page was asked in part"
        );
        assert_ne!(entry(5, now) & 0xffff_ffff, 0);
    }
}
