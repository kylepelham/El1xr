//! (submitpipe, #480) `VICTORY_PARTIAL_CLEAN=1` (Live, off by default): the clean check at the
//! head of a refresh counts what a copy holds of a 64 KiB page in part (`CopiedPages::partial`,
//! byte spans with the asking each was taken after) as taken, where those spans hold all of the
//! part the refresh asks for.
//!
//! After trustno1 PR #3818 (stasadance, "copies remember the ranges they took whole"; ported by
//! idea): a page only part of which any refresh asks for (a few KB of the 174 MB heap, of the
//! vertex and constant pools, per draw) is never noted whole, so it stays at 0 in the copy's
//! page stamps. The lock-free clean check (`watch::nothing_new_atomic`) then fails on it at
//! every refresh, and the refresh asks the write watch (the kernel or the guards) before the
//! stale copy finds, from the same spans (`CopiedPages::stale_gaps`), that there is nothing to
//! copy. Our copies already keep the spans #3818 adds a memo for; what was missing is their use
//! before the asking.
//!
//! The proof is the stale copy's own: a page's part is as it was when spans hold all of it and
//! the journal notes no write of the page newer than the oldest of those spans
//! (`stale_gaps_in_page` drops a span older than the page's write). As for every clean answer,
//! the journal must be complete for the range: the submission's standing asking covers it
//! (`watch::asked`), or this submission asked it (`crate::refresh_skip`). A write of the page in
//! between (a fault, our own copy, an asking that found it) is newer than the spans, and the
//! refresh copies as before. Not in any key.

use std::sync::atomic::{AtomicU64, Ordering};

use super::{CopiedPages, PAGE};

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_PARTIAL_CLEAN");

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Refreshes found clean by partial spans, their bytes; looks made; since the last line.
static STATS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// The oldest stamp of the spans that hold all of `[lo, hi)` (sorted, disjoint), or 0.
fn held_since(spans: &[(u32, u32, u64)], lo: u32, hi: u32) -> u64 {
    let mut cursor = lo;
    let mut oldest = u64::MAX;
    for &(a, b, stamp) in spans {
        if b <= cursor {
            continue;
        }
        if a > cursor || cursor >= hi {
            break;
        }
        oldest = oldest.min(stamp);
        cursor = b;
    }
    if cursor >= hi && oldest != u64::MAX {
        oldest
    } else {
        0
    }
}

/// Per page of `[from, to)`: the stamp the copy holds for the part in the range (its whole-page
/// stamp, else its partial spans'), or `None` if a part is not held.
fn held(copied: &CopiedPages, from: usize, to: usize) -> Option<Vec<(usize, u64)>> {
    let mut out = Vec::new();
    let mut page = from / PAGE;
    while page * PAGE < to {
        let index = page.checked_sub(copied.base)?;
        let whole = copied.get(index)?;
        let stamp = if whole != 0 {
            whole
        } else {
            let (lo, hi) = (
                from.max(page * PAGE) - page * PAGE,
                to.min((page + 1) * PAGE) - page * PAGE,
            );
            held_since(copied.partial.get(&index)?, lo as u32, hi as u32)
        };
        if stamp == 0 {
            return None;
        }
        out.push((page, stamp));
        page += 1;
    }
    Some(out)
}

/// Whether `[from, to)` is clean by what the copy holds, partial pages included, against the
/// journal (`written_since`, as `watch::was_written_since_batch`).
fn clean_with(
    copied: &CopiedPages,
    from: usize,
    to: usize,
    written_since: impl FnOnce(&[(usize, u64)]) -> Vec<bool>,
) -> bool {
    let Some(stamps) = held(copied, from, to) else {
        return false;
    };
    !written_since(&stamps).into_iter().any(|w| w)
}

/// For `Shadow::update_free`, after the lock-free check failed: whether a refresh of
/// `[from, to)` may stop here (counted). `mirror` is the copy's lock-free page stamps; the
/// lock is taken only where one of the range's pages is held in part alone.
pub(super) fn clean(
    lock: &super::copied_shared::CopiedLock,
    mirror: &[AtomicU64],
    base: usize,
    from: usize,
    to: usize,
) -> bool {
    if from >= to || !on() || !crate::watch::light() {
        return false;
    }
    let (first, last) = (from / PAGE, to.div_ceil(PAGE));
    let partly = first
        .checked_sub(base)
        .and_then(|off| mirror.get(off..off + (last - first)))
        .is_some_and(|m| m.iter().any(|a| a.load(Ordering::Acquire) == 0));
    if !partly {
        return false;
    }
    if crate::watch::asked(from, to).is_none() && !crate::refresh_skip::asked_now(from, to) {
        return false;
    }
    STATS[2].fetch_add(1, Ordering::Relaxed);
    let copied = lock.look();
    if !clean_with(&copied, from, to, crate::watch::was_written_since_batch) {
        return false;
    }
    STATS[0].fetch_add(1, Ordering::Relaxed);
    STATS[1].fetch_add((to - from) as u64, Ordering::Relaxed);
    true
}

/// Once per frame line.
pub(crate) fn line(frames: f64) {
    let [n, bytes, looks] = [0, 1, 2].map(|i| STATS[i].swap(0, Ordering::Relaxed) as f64 / frames);
    if on() {
        tracing::info!(
            "partial clean per frame (VICTORY_PARTIAL_CLEAN=1): {looks:.0} refreshes of pages held in part looked at, \
             {n:.0} found clean with no asking ({:.2} MB)",
            bytes / 1e6
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_must_hold_all_of_the_part_and_the_oldest_counts() {
        let spans = [(0x100, 0x200, 7), (0x200, 0x300, 5), (0x400, 0x500, 9)];
        assert_eq!(held_since(&spans, 0x100, 0x300), 5);
        assert_eq!(held_since(&spans, 0x180, 0x1c0), 7);
        assert_eq!(held_since(&spans, 0x100, 0x301), 0, "past the end");
        assert_eq!(held_since(&spans, 0x2f0, 0x410), 0, "a gap");
        assert_eq!(held_since(&spans, 0x80, 0x180), 0, "before the first");
        assert_eq!(held_since(&[], 0, 1), 0);
    }

    fn pages(base: usize) -> CopiedPages {
        let mut c = CopiedPages::with_base(4, base);
        c.set(0, 40);
        c.partial.insert(1, vec![(0x1000, 0x3000, 30)]);
        c
    }

    /// A part held by spans is clean until the journal notes a write of its page newer than
    /// them; a part the spans do not hold, or a page never taken, is refreshed.
    #[test]
    fn a_write_of_the_page_after_the_spans_forces_the_refresh() {
        let base = 0x5100_0000 / PAGE;
        let c = pages(base);
        let at = base * PAGE;
        let none = |q: &[(usize, u64)]| vec![false; q.len()];
        // Page 0 whole, and the held part of page 1.
        assert!(clean_with(&c, at + 0x10, at + 0x20, none));
        assert!(clean_with(&c, at + PAGE + 0x1000, at + PAGE + 0x2000, none));
        assert_eq!(held(&c, at, at + PAGE), Some(vec![(base, 40)]));
        assert_eq!(held(&c, at + PAGE + 0x1000, at + PAGE + 0x3000), Some(vec![(base + 1, 30)]));
        // A range over page 0 and into page 1 before its span is not held.
        assert!(!clean_with(&c, at + 0x10, at + PAGE + 0x2000, none));
        // A write of page 1 newer than its span.
        let wrote = |q: &[(usize, u64)]| {
            q.iter()
                .map(|&(p, since)| p == base + 1 && since < 31)
                .collect()
        };
        assert!(!clean_with(
            &c,
            at + PAGE + 0x1000,
            at + PAGE + 0x2000,
            wrote
        ));
        // Past what the span holds, and a page with nothing taken.
        assert!(!clean_with(
            &c,
            at + PAGE + 0x1000,
            at + PAGE + 0x3001,
            none
        ));
        assert!(!clean_with(&c, at + 2 * PAGE, at + 2 * PAGE + 8, none));
        // Outside the copy.
        assert!(!clean_with(&c, at - 8, at + 8, none));
    }

    /// Against the journal itself (`watch::written_for_test` notes a write at a fresh asking).
    #[test]
    fn a_journal_write_after_the_spans_is_seen() {
        let base = 0x5200_0000 / PAGE;
        let taken = crate::watch::asking_for_test();
        let mut c = CopiedPages::with_base(2, base);
        c.partial.insert(1, vec![(0, 0x800, taken)]);
        let (from, to) = ((base + 1) * PAGE + 0x100, (base + 1) * PAGE + 0x700);
        assert!(clean_with(
            &c,
            from,
            to,
            crate::watch::was_written_since_batch
        ));
        crate::watch::written_for_test(base + 1);
        assert!(!clean_with(
            &c,
            from,
            to,
            crate::watch::was_written_since_batch
        ));
    }
}
