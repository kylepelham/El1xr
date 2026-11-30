//! The ranges of a submission's one write-watch asking (`VICTORY_ASK_ONCE`):
//! per host copy, the span of what the submission's lists refresh.
//!
//! `VICTORY_ASK_SPANS_KEPT=1` (live; off by default) merges the lists' spans
//! in a map the submitting thread keeps, with FxHash's step on the copies'
//! addresses, instead of a SipHash map made anew at every submission: the
//! same ranges (in another order, which the asking sorts anyway), without
//! SipHash per span or the map's allocations. A CPU microbenchmark
//! (`gathering_cost`) gave 3.3-3.6 us against 10.0 for 7 lists of 140 spans,
//! 20 us against 87 for 30 lists of 300.

use super::{HostList, Step, step_index};
use std::cell::RefCell;
use victory_core::settings::Live;

/// (submitpipe, #480) `VICTORY_ASK_RUNS=1` (Live, off by default; acts only with
/// `VICTORY_REFRESH_RUNS` on, with its gap): the asking takes, per host copy, the runs its
/// refreshes name, joined within that gap, instead of the span from the lowest to the highest.
/// Two lists reading a few bytes at both ends of the 174 MB world heap had the write watch and
/// the journal asked about all of it (trustno1 PR #3650, happyrain01: 31.7 GB named and 9.55 GB
/// checked a frame for some 66 MB written). Every refresh `VICTORY_REFRESH_RUNS` makes lies
/// inside one run asked (both join the same ranges within the same gap), so it finds the asking
/// standing; a range outside any run asks the kernel itself (`crate::watch::writes`), so a
/// narrower asking is never wrong, only slower where it misses.
static RUNS: Live = Live::flag("VICTORY_ASK_RUNS");

/// The gap the asking's runs are joined within, when [`RUNS`] acts.
fn runs_gap() -> Option<usize> {
    if RUNS.get_bool() { super::refresh_runs::gap() } else { None }
}

/// Ranges asked, the bytes they cover, and the bytes the spans would have covered, since the
/// last line ([`runs_line`]).
static ASKED: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// `items` (copy, from, to) as runs per copy, joined where they overlap or lie within `gap`; the
/// bytes the per-copy spans would have covered beside them.
fn runs_of(items: &mut Vec<(usize, usize, usize)>, gap: usize) -> (Vec<(usize, usize)>, usize) {
    items.retain(|i| i.1 < i.2);
    items.sort_unstable();
    let mut out: Vec<(usize, usize)> = Vec::new();
    let (mut hull, mut key, mut first, mut last) = (0, usize::MAX, 0, 0);
    let mut open = false;
    for &(k, from, to) in items.iter() {
        if k != key {
            hull += last - first;
            (key, first, last, open) = (k, from, to, false);
        }
        last = last.max(to);
        match out.last_mut() {
            Some(run) if open && from <= run.1.saturating_add(gap) => run.1 = run.1.max(to),
            _ => out.push((from, to)),
        }
        open = true;
    }
    hull += last - first;
    (out, hull)
}

/// With the refresh runs' line.
pub(super) fn runs_line(frames: f64) {
    at_close_line(frames);
    use std::sync::atomic::Ordering::Relaxed;
    let [n, bytes, hull] = [0, 1, 2].map(|i| ASKED[i].swap(0, Relaxed) as f64 / frames);
    if RUNS.get_bool() {
        tracing::info!(
            "asking runs per frame (VICTORY_ASK_RUNS=1): {n:.0} runs over {:.1} MB asked, where the spans would have been {:.1} MB",
            bytes / 1e6,
            hull / 1e6
        );
    }
}

/// (submitpipe, #480) `VICTORY_GATHER_AT_CLOSE=1` (Live, off by default): the ranges a
/// submission's one write-watch asking takes ([`ranges`]) are gathered when the title submits
/// its lists (on the title's thread, [`gather_at_close`]), not when the submitting thread
/// prepares them (1.3-1.5 ms a frame there at the dock). Each run of lists keeps its ranges on
/// its first list. A submission made of several runs (`VICTORY_MERGE_SUBMISSIONS`) asks the
/// runs' ranges one after the other. Overlapping ranges of one copy from two runs are asked once
/// by the kernel either way, since the asking joins them. A run missing its ranges (the
/// switch flipped between the two) has the whole submission gathered as before. The asking is
/// never what makes a refresh correct: a range outside it asks the kernel itself.
static AT_CLOSE: Live = Live::flag("VICTORY_GATHER_AT_CLOSE");

/// Runs gathered at the title's submit and at preparing, since the last line.
static AT_CLOSE_COUNTS: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// The spans of `lists` per watched copy, from the lowest to the highest (as [`ranges`] does).
fn spans_of(lists: &[&HostList]) -> Vec<(usize, usize)> {
    merged_hashed(|visit| {
        for list in lists {
            for (shadow, from, to) in &list.deferred().refresh_spans {
                if !shadow.unwatched() {
                    visit(std::sync::Arc::as_ptr(shadow) as usize, *from, *to);
                }
            }
        }
    })
}

/// The asking's ranges for `lists`, per watched copy (for `crate::staged_prep`).
pub(crate) fn spans_for(lists: &[&HostList]) -> Vec<(usize, usize)> {
    spans_of(lists)
}

/// At the title's submit: gathers the run's ranges onto its first list.
pub(crate) fn gather_at_close(lists: &[&HostList]) {
    let Some((first, rest)) = lists.split_first() else {
        return;
    };
    if !AT_CLOSE.get_bool() || !step_index() || runs_gap().is_some() {
        return;
    }
    let t = std::time::Instant::now();
    let out = spans_of(lists);
    first.deferred().gathered = Some(out);
    for list in rest {
        list.deferred().gathered = Some(Vec::new());
    }
    use std::sync::atomic::Ordering::Relaxed;
    AT_CLOSE_COUNTS[0].fetch_add(1, Relaxed);
    AT_CLOSE_COUNTS[2].fetch_add(t.elapsed().as_micros() as u64, Relaxed);
}

/// At preparing: the ranges gathered at the title's submit, if every list has its part.
fn gathered(runs: &[&HostList]) -> Option<Vec<(usize, usize)>> {
    if !AT_CLOSE.get_bool() || runs_gap().is_some() {
        return None;
    }
    let mut out = Vec::new();
    for list in runs {
        out.extend_from_slice(list.deferred().gathered.as_deref()?);
    }
    AT_CLOSE_COUNTS[1].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Some(out)
}

/// With the asking runs' line.
fn at_close_line(frames: f64) {
    use std::sync::atomic::Ordering::Relaxed;
    let [runs, used, us] = [0, 1, 2].map(|i| AT_CLOSE_COUNTS[i].swap(0, Relaxed) as f64 / frames);
    if AT_CLOSE.get_bool() {
        tracing::info!(
            "gather at close per frame (VICTORY_GATHER_AT_CLOSE=1): {runs:.1} runs gathered at the title's submit in {:.2} ms, {used:.1} submissions asked from them",
            us / 1000.0
        );
    }
}

/// Whether the spans are merged in the kept map ([`ranges`]).
fn kept() -> bool {
    static ON: Live = Live::flag("VICTORY_ASK_SPANS_KEPT");
    ON.get_bool()
}

/// The ranges `runs` refresh, one per watched host copy: from the lowest
/// address refreshed to the highest end.
pub(super) fn ranges(runs: &[&HostList]) -> Vec<(usize, usize)> {
    use crate::watch::ask_split::{self as split, add, add_us};
    crate::watch::look_skip::submission(runs.iter().map(|&list| std::ptr::from_ref(list) as usize));
    let started = std::time::Instant::now();
    crate::refresh_skip::next_submission();
    if let Some(out) = gathered(runs) {
        add(split::SUBMISSIONS, 1);
        add(split::RANGES, out.len() as u64);
        add_us(split::GATHER_US, started);
        return out;
    }
    if let Some(gap) = runs_gap() {
        let mut items: Vec<(usize, usize, usize)> = Vec::new();
        for list in runs {
            for step in &list.deferred().copies {
                if let Step::Refresh(shadow, address, len) = step
                    && !shadow.unwatched()
                {
                    items.push((std::sync::Arc::as_ptr(shadow) as usize, *address, *address + *len));
                }
            }
        }
        let spans = items.len() as u64;
        let (out, hull) = runs_of(&mut items, gap);
        use std::sync::atomic::Ordering::Relaxed;
        ASKED[0].fetch_add(out.len() as u64, Relaxed);
        ASKED[1].fetch_add(out.iter().map(|r| (r.1 - r.0) as u64).sum(), Relaxed);
        ASKED[2].fetch_add(hull as u64, Relaxed);
        add(split::SUBMISSIONS, 1);
        add(split::SPANS, spans);
        add(split::RANGES, out.len() as u64);
        add_us(split::GATHER_US, started);
        return out;
    }
    let mut spans = 0u64;
    let each = |visit: &mut dyn FnMut(usize, usize, usize)| {
        if step_index() {
            for list in runs {
                for (shadow, from, to) in &list.deferred().refresh_spans {
                    if !shadow.unwatched() {
                        visit(std::sync::Arc::as_ptr(shadow) as usize, *from, *to);
                    }
                }
            }
        } else {
            for list in runs {
                for step in &list.deferred().copies {
                    if let Step::Refresh(shadow, address, len) = step
                        && !shadow.unwatched()
                    {
                        visit(
                            std::sync::Arc::as_ptr(shadow) as usize,
                            *address,
                            *address + *len,
                        );
                    }
                }
            }
        }
    };
    let out = if kept() {
        merged_kept(|visit| {
            each(&mut |key, from, to| {
                spans += 1;
                visit(key, from, to)
            })
        })
    } else {
        merged_hashed(|visit| {
            each(&mut |key, from, to| {
                spans += 1;
                visit(key, from, to)
            })
        })
    };
    add(split::SUBMISSIONS, 1);
    add(split::SPANS, spans);
    add(split::RANGES, out.len() as u64);
    add_us(split::GATHER_US, started);
    out
}

/// The spans `each` gives, merged per key in a map (as before the switch).
fn merged_hashed(each: impl FnOnce(&mut dyn FnMut(usize, usize, usize))) -> Vec<(usize, usize)> {
    let mut spans: std::collections::HashMap<usize, (usize, usize)> =
        std::collections::HashMap::new();
    each(&mut |key, from, to| {
        let span = spans.entry(key).or_insert((from, to));
        *span = (span.0.min(from), span.1.max(to));
    });
    spans.into_values().collect()
}

/// FxHash's multiply-rotate step for the copies' addresses.
#[derive(Default)]
struct Fx(u64);

impl std::hash::Hasher for Fx {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(u64::from(b));
        }
    }

    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

/// The spans `each` gives, merged per key in a map this thread keeps (its room
/// stays from one submission to the next) with a cheap hash.
fn merged_kept(each: impl FnOnce(&mut dyn FnMut(usize, usize, usize))) -> Vec<(usize, usize)> {
    type Map = std::collections::HashMap<usize, usize, std::hash::BuildHasherDefault<Fx>>;
    thread_local! {
        static AT: RefCell<Map> = RefCell::new(Map::default());
    }
    AT.with(|at| {
        let mut at = at.borrow_mut();
        at.clear();
        let mut out: Vec<(usize, usize)> = Vec::new();
        each(&mut |key, from, to| match at.entry(key) {
            std::collections::hash_map::Entry::Occupied(i) => {
                let span = &mut out[*i.get()];
                *span = (span.0.min(from), span.1.max(to));
            }
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert(out.len());
                out.push((from, to));
            }
        });
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(
        items: &[(usize, usize, usize)],
    ) -> impl FnOnce(&mut dyn FnMut(usize, usize, usize)) + '_ {
        move |visit| {
            for &(k, a, b) in items {
                visit(k, a, b);
            }
        }
    }

    #[test]
    fn the_kept_map_gives_the_ranges_the_fresh_map_gives() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for round in 0..200 {
            let n = (next() % 600) as usize + round % 3;
            let keys = (next() % 50) as usize + 1;
            let items: Vec<(usize, usize, usize)> = (0..n)
                .map(|_| {
                    let key = 0x1000 + (next() as usize % keys) * 0x40;
                    let from = (next() as usize % (1 << 30)) & !0xf;
                    let len = (next() as usize % (1 << 20)) + 1;
                    (key, from, from + len)
                })
                .collect();
            let mut hashed = merged_hashed(feed(&items));
            // Twice: the second finds the map holding the first's room.
            for _ in 0..2 {
                let mut kept = merged_kept(feed(&items));
                kept.sort_unstable();
                hashed.sort_unstable();
                assert_eq!(hashed, kept, "round {round}");
            }
        }
    }

    /// `cargo test -p victory-gpu --lib host::ask -- --ignored --nocapture`: a submission of
    /// `lists` lists refreshing `per_list` copies each out of `copies`.
    #[test]
    #[ignore = "CPU microbenchmark"]
    fn gathering_cost() {
        for (lists, per_list, copies) in [(7usize, 140usize, 200usize), (7, 400, 600), (30, 300, 1500)] {
            let items: Vec<(usize, usize, usize)> = (0..lists * per_list)
                .map(|i| {
                    let key = 0x10_0000 + ((i * 7919) % copies) * 0x140;
                    (key, i * 64, i * 64 + 4096)
                })
                .collect();
            let best = |f: &dyn Fn() -> Vec<(usize, usize)>| {
                (0..2000)
                    .map(|_| {
                        let t = std::time::Instant::now();
                        std::hint::black_box(f());
                        t.elapsed().as_secs_f64() * 1e6
                    })
                    .fold(f64::MAX, f64::min)
            };
            let hashed = best(&|| merged_hashed(feed(&items)));
            let kept = best(&|| merged_kept(feed(&items)));
            eprintln!(
                "{lists} lists x {per_list} spans over {copies} copies, best of 2000: map {hashed:.1} us, kept map {kept:.1} us"
            );
        }
    }

    #[test]
    fn runs_join_within_the_gap_per_copy_and_hold_every_range() {
        let mut items = vec![(8, 100, 200), (16, 5, 6), (8, 1000, 1100), (8, 205, 300), (16, 1, 2), (8, 50, 60)];
        let (out, hull) = runs_of(&mut items, 10);
        assert_eq!(out, vec![(50, 60), (100, 300), (1000, 1100), (1, 6)]);
        assert_eq!(hull, (1100 - 50) + (6 - 1));
        // Over random items: every range lies inside one run of its copy's.
        let mut seed = 0x480u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize
        };
        for _ in 0..300 {
            let gap = next() % 100;
            let items: Vec<(usize, usize, usize)> = (0..next() % 60)
                .map(|_| {
                    let a = next() % 5000;
                    (next() % 3, a, a + 1 + next() % 200)
                })
                .collect();
            let (out, _) = runs_of(&mut items.clone(), gap);
            for &(_, a, b) in &items {
                assert!(out.iter().any(|r| r.0 <= a && b <= r.1), "({a}, {b}) inside a run");
            }
        }
    }

    /// (`VICTORY_GATHER_AT_CLOSE`) The runs' ranges, gathered run by run and asked one after the
    /// other, cover every byte the whole submission's ranges cover, and nothing outside them.
    #[test]
    fn ranges_gathered_per_run_cover_what_the_submission_would_ask() {
        let mut seed = 0x0480_c105_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize
        };
        for _ in 0..300 {
            let items: Vec<(usize, usize, usize)> = (0..next() % 40)
                .map(|_| {
                    let a = next() % 4000;
                    (next() % 4, a, a + 1 + next() % 300)
                })
                .collect();
            let whole = merged_hashed(feed(&items));
            let mut cut = vec![0, items.len()];
            for _ in 0..next() % 4 {
                cut.push(next() % (items.len() + 1));
            }
            cut.sort_unstable();
            let mut runs: Vec<(usize, usize)> = Vec::new();
            for w in cut.windows(2) {
                runs.extend(merged_hashed(feed(&items[w[0]..w[1]])));
            }
            let covered = |set: &[(usize, usize)], b: usize| set.iter().any(|&(x, y)| x <= b && b < y);
            for &(a, b) in &whole {
                for byte in a..b {
                    let asked_by_a_list = items.iter().any(|&(_, x, y)| x <= byte && byte < y);
                    if asked_by_a_list {
                        assert!(covered(&runs, byte), "byte {byte} a list refreshes is asked");
                    }
                }
            }
            for &(a, b) in &runs {
                assert!(whole.iter().any(|&(x, y)| x <= a && b <= y), "({a}, {b}) inside the submission's own");
            }
        }
    }

    #[test]
    fn one_range_per_copy_from_lowest_start_to_highest_end() {
        let items = [
            (8, 100, 200),
            (16, 5, 6),
            (8, 50, 120),
            (8, 300, 301),
            (16, 1, 2),
        ];
        assert_eq!(merged_kept(feed(&items)), vec![(50, 301), (1, 6)]);
        assert!(merged_kept(feed(&[])).is_empty());
    }
}
