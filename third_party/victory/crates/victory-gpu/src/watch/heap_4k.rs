//! (watchcut, #448) `VICTORY_HEAP_SYNC_4K=1` (read at start; off by default): the pass over
//! records the title copies into its descriptor heaps as bytes (`descriptor::sync_heaps`)
//! takes, of a changed 64 KiB heap page, only the 4 KiB pages written since it last took the
//! page ([`Tracked::take_4k`]), where the journal knows them (`VICTORY_WATCH_4K=1`: the
//! kernel's and the 4 KiB guards' answers). A page it does not know them of is taken whole,
//! as before.
//!
//! perfaudit (#422) prison / dock, per frame: 259 / 536 changed heap pages, 272k / 552k slots
//! looked at for 285 / 209 records actually new, 5.8 ms on `victory-heap-sync`.
//!
//! A 4 KiB page is noted before its 64 KiB page's stamp (`found_set`, `written_whole`), so
//! what this reads after the stamps holds every note that stamp rests on. A note made with
//! the same asking number as the stamp already taken, but landing after the take (one asking
//! notes its pages one by one), is found by the takes that follow while the page's stamp has
//! not moved (each looks at the 4 KiB stamps of the pages it took in part): the record
//! reaches the host one pass late, where the whole-page take read it at once.

use super::*;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Whether the heap-sync pass takes written 4 KiB pages only.
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HEAP_SYNC_4K").is_some_and(|v| v == "1"))
}

/// 4 KiB pages to a 64 KiB page.
const SUBS_PER_PAGE: usize = PAGE / KERNEL_PAGE;
/// All of a page's 4 KiB pages.
pub(crate) const ALL: u16 = u16::MAX;
/// A page taken in part: the stamp it was taken at and the 4 KiB pages taken. Kept until the
/// page is taken at a newer stamp, or all of it is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Part4k {
    pub(crate) at: u64,
    pub(crate) taken: u16,
}

/// Per tracked range (its start): the pages taken in part.
static PARTLY: Mutex<Option<std::collections::HashMap<usize, BTreeMap<usize, Part4k>>>> =
    Mutex::new(None);

/// Since the last line: pages taken newer, of them in part, the 4 KiB pages taken of those,
/// 4 KiB pages found by a recheck.
static TOLD: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// The 4 KiB pages of `subs` stamped after `at`.
fn above(subs: &[u64; SUBS_PER_PAGE], at: u64) -> u16 {
    subs.iter()
        .enumerate()
        .fold(0u16, |m, (k, &s)| m | (u16::from(s > at) << k))
}

/// What a take looks at of a page written at `write` and last taken at `seen` (`None`:
/// never), given what was taken of it in part before (`partly`) and its stamps now (per
/// 4 KiB page, and the whole page's): the 4 KiB pages (bit k: the k-th; [`ALL`]: the whole
/// page; 0: nothing) and what is kept of it in part afterwards.
pub(crate) fn pick(
    seen: Option<u64>,
    write: u64,
    partly: Option<Part4k>,
    subs: &[u64; SUBS_PER_PAGE],
    whole: u64,
) -> (u16, Option<Part4k>) {
    match seen {
        Some(last) if last >= write => {
            // Not newer: only notes at the stamp taken that landed after the take.
            let Some(p) = partly.filter(|p| p.at == write) else {
                return (0, None);
            };
            let late = if whole >= p.at {
                ALL
            } else {
                above(subs, p.at - 1)
            } & !p.taken;
            let taken = p.taken | late;
            let keep = (taken != ALL).then_some(Part4k { at: p.at, taken });
            (late, keep)
        }
        _ => {
            let last = seen.unwrap_or(0);
            if last == 0 || whole > last {
                return (ALL, None);
            }
            let mut mask = above(subs, last);
            if let Some(p) = partly.filter(|p| p.at == last) {
                // Notes at the stamp last taken that landed after that take.
                mask |= if whole >= last {
                    ALL
                } else {
                    above(subs, last - 1)
                } & !p.taken;
            }
            // Nothing says which: the page's stamp rests on a note of the whole page.
            if mask == 0 || mask == ALL {
                return (ALL, None);
            }
            (
                mask,
                Some(Part4k {
                    at: write,
                    taken: mask,
                }),
            )
        }
    }
}

/// The page's 4 KiB stamps and whole-page stamp, read after its page stamp.
fn stamps(page: usize) -> ([u64; SUBS_PER_PAGE], u64) {
    use std::sync::atomic::Ordering::Acquire;
    let whole = part_of(&WHOLE, page, false).map_or(0, |p| p.0[page % PART].load(Acquire));
    let sub = page * SUBS_PER_PAGE;
    let subs = part_of(&SUBS, sub, false).map_or([0; SUBS_PER_PAGE], |p| {
        std::array::from_fn(|k| p.0[(sub + k) % PART].load(Acquire))
    });
    (subs, whole)
}

/// Appends the 4 KiB pages `mask` of `page` cut to `[from, to)` to `out`, joining touching
/// ranges.
pub(crate) fn push_mask(
    out: &mut Vec<(usize, usize)>,
    page: usize,
    mask: u16,
    from: usize,
    to: usize,
) {
    let mut k = 0;
    while k < SUBS_PER_PAGE {
        if mask & (1 << k) == 0 {
            k += 1;
            continue;
        }
        let first = k;
        while k < SUBS_PER_PAGE && mask & (1 << k) != 0 {
            k += 1;
        }
        let a = (page * PAGE + first * KERNEL_PAGE).max(from);
        let b = (page * PAGE + k * KERNEL_PAGE).min(to);
        if a >= b {
            continue;
        }
        match out.last_mut() {
            Some((_, last)) if *last == a => *last = b,
            _ => out.push((a, b)),
        }
    }
}

impl Tracked {
    /// [`Tracked::take`], with the pages narrowed to their 4 KiB pages written since the last
    /// take ([`pick`]): the ranges are 4 KiB-aligned within the page. Pages not wholly inside
    /// `[from, to)` are taken whole and stay changed, as `take` leaves them.
    pub(crate) fn take_4k(&self, from: usize, to: usize) -> Vec<(usize, usize)> {
        let (from, to) = (from.max(self.start), to.min(self.end));
        if from >= to {
            return Vec::new();
        }
        let Some((_, pages)) = writes(from, to, true) else {
            return Vec::new();
        };
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        let mut held = PARTLY.lock().unwrap_or_else(|e| e.into_inner());
        let partly = held
            .get_or_insert_with(Default::default)
            .entry(self.start)
            .or_default();
        let mut out: Vec<(usize, usize)> = Vec::new();
        let mut told = [0u64; 4];
        for (page, write) in pages {
            let last = seen.get(&page).copied();
            let newer = last.is_none_or(|l| l < write);
            if !newer && partly.is_empty() {
                continue;
            }
            let before = partly.remove(&page);
            if !newer && before.is_none() {
                continue;
            }
            let inside =
                (page * PAGE).max(self.start) >= from && ((page + 1) * PAGE).min(self.end) <= to;
            let (mask, keep) = if inside {
                let (subs, whole) = stamps(page);
                pick(last, write, before, &subs, whole)
            } else {
                (if newer { ALL } else { 0 }, None)
            };
            if let Some(keep) = keep {
                partly.insert(page, keep);
            }
            if newer {
                told[0] += 1;
                if inside {
                    seen.insert(page, write);
                }
                if mask != ALL {
                    told[1] += 1;
                    told[2] += u64::from(mask.count_ones());
                }
            } else {
                told[3] += u64::from(mask.count_ones());
            }
            push_mask(&mut out, page, mask, from, to);
        }
        for (cell, n) in TOLD.iter().zip(told) {
            if n > 0 {
                cell.fetch_add(n, Relaxed);
            }
        }
        out
    }
}

/// One line on the frame-meter cadence while the switch is on.
pub(crate) fn line(frames: f64) {
    if !on() || frames <= 0.0 {
        return;
    }
    let [newer, part, subs, late] = TOLD.each_ref().map(|n| n.swap(0, Relaxed) as f64 / frames);
    tracing::info!(
        "heap-sync pages taken per frame (VICTORY_HEAP_SYNC_4K=1): {newer:.1} changed, {part:.1} of them \
         narrowed to {subs:.1} written 4 KiB pages (the rest whole), {late:.1} 4 KiB pages found by a recheck"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subs(stamps: &[(usize, u64)]) -> [u64; SUBS_PER_PAGE] {
        let mut s = [0; SUBS_PER_PAGE];
        for &(k, at) in stamps {
            s[k] = at;
        }
        s
    }

    #[test]
    fn a_page_never_taken_or_written_whole_is_taken_whole() {
        assert_eq!(pick(None, 5, None, &subs(&[(3, 5)]), 0), (ALL, None));
        assert_eq!(pick(Some(4), 9, None, &subs(&[(3, 9)]), 7), (ALL, None));
        // Its stamp rests on nothing the 4 KiB stamps say: whole.
        assert_eq!(pick(Some(4), 9, None, &subs(&[(3, 2)]), 0), (ALL, None));
    }

    #[test]
    fn only_the_4k_pages_written_since_the_last_take() {
        let s = subs(&[(1, 3), (2, 6), (9, 8)]);
        let (mask, keep) = pick(Some(4), 8, None, &s, 2);
        assert_eq!(mask, (1 << 2) | (1 << 9));
        assert_eq!(
            keep,
            Some(Part4k {
                at: 8,
                taken: mask,
            })
        );
    }

    /// One asking notes 4 KiB pages 2 then 5 with stamp 8; a take between the two sees
    /// stamp 8 with page 2 alone. The next take (stamp still 8) finds page 5 and only it;
    /// one after that finds nothing.
    #[test]
    fn a_note_landing_after_the_take_at_the_same_stamp_is_found_next() {
        let early = subs(&[(2, 8)]);
        let (mask, keep) = pick(Some(4), 8, None, &early, 0);
        assert_eq!(mask, 1 << 2);
        let late = subs(&[(2, 8), (5, 8)]);
        let (mask, keep) = pick(Some(8), 8, keep, &late, 0);
        assert_eq!(mask, 1 << 5);
        let (mask, _) = pick(Some(8), 8, keep, &late, 0);
        assert_eq!(mask, 0);
        // Late, then a newer write elsewhere: both taken at once.
        let (_, keep) = pick(Some(4), 8, None, &early, 0);
        let both = subs(&[(2, 8), (5, 8), (11, 12)]);
        let (mask, _) = pick(Some(8), 12, keep, &both, 0);
        assert_eq!(mask, (1 << 5) | (1 << 11));
        // A late whole-page note at the same stamp: the rest of the page.
        let (_, keep) = pick(Some(4), 8, None, &early, 0);
        assert_eq!(pick(Some(8), 8, keep, &early, 8).0, ALL & !(1 << 2));
    }

    /// A page taken in part is rechecked until it is taken at a newer stamp or whole.
    #[test]
    fn rechecks_last_until_the_page_moves_on() {
        let s = subs(&[(2, 8)]);
        let (_, mut keep) = pick(Some(4), 8, None, &s, 0);
        for _ in 0..100 {
            keep = pick(Some(8), 8, keep, &s, 0).1;
        }
        assert_eq!(pick(Some(8), 8, keep, &subs(&[(2, 8), (7, 8)]), 0).0, 1 << 7);
        let (_, keep) = pick(Some(8), 9, keep, &subs(&[(2, 8), (7, 9)]), 0);
        assert_eq!(keep, Some(Part4k { at: 9, taken: 1 << 7 }));
        assert_eq!(pick(Some(9), 9, keep, &subs(&[(7, 9)]), 9), (ALL & !(1 << 7), None));
        assert_eq!(pick(Some(8), 8, None, &subs(&[(2, 8), (7, 8)]), 0).0, 0);
    }

    #[test]
    fn masks_become_4k_ranges_cut_and_joined() {
        let mut out = Vec::new();
        push_mask(&mut out, 1, 0b1000_0000_0000_0111, PAGE + 100, 2 * PAGE);
        push_mask(&mut out, 2, 0b1, 0, usize::MAX);
        assert_eq!(
            out,
            vec![
                (PAGE + 100, PAGE + 3 * KERNEL_PAGE),
                (PAGE + 15 * KERNEL_PAGE, 2 * PAGE + KERNEL_PAGE),
            ]
        );
    }
}
