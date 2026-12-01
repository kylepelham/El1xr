//! (heappass, #481) `VICTORY_HEAP_PASS_SPREAD` (Live, 0 by default: off): the heap-buffers
//! pass's every-16th-pass work spread over the passes between (speed audit round 5 #2).
//!
//! With `VICTORY_HEAP_PASS_DIRTY=1` and `VICTORY_HEAP_SCAN_EVERY=16` the heap pages written
//! since the last scan were only taken on the scan pass, and that pass also looked at every
//! orphan (`ORPHANS_EVERY`), and every 256th one began the safety net: one title thread got a
//! 30-58 ms pass every 16th frame while the others were light (`HEAP_PASS_CAP_INDEX` exempts
//! the index-picked slots these are from the cap).
//!
//! - 1: the written pages are taken every pass and their slot ranges kept as pending; each
//!   pass scans its share of what is pending, in slot index order, so that all of it is
//!   scanned by the scan pass that would have taken it ([`share`]). No written slot is looked
//!   at later than before, most sooner (test `no_written_slot_is_taken_later_with_the_spread`).
//! - 2: as 1, and the orphans are looked at in 16 slices by slot index, one slice a pass,
//!   instead of all on the scan pass. Each orphan is still looked at every 16 passes, but at
//!   its own phase: a host copy made for it is found up to 15 passes sooner or later.
//!
//! The safety net keeps its phase: moving its start would look at a slot whose view went
//! stale without a write later than before.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::{ORPHANS_EVERY, Picked, Record};

static MODE: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_HEAP_PASS_SPREAD", |v| {
        v.and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0)
            .min(2)
    });

#[cfg(test)]
thread_local! {
    static FORCED: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// 0: off; 1: written pages spread; 2: and orphans.
pub(crate) fn mode() -> u64 {
    #[cfg(test)]
    if let Some(forced) = FORCED.with(std::cell::Cell::get) {
        return forced;
    }
    MODE.get()
}

/// What the spread keeps between passes.
#[derive(Default)]
pub(super) struct Spread {
    /// Written slot ranges taken and not scanned yet: sorted, apart, half-open.
    pending: Vec<(u32, u32)>,
    /// Slots newly pending a pass, on average (an eighth of each pass's count added).
    rate: u64,
}

fn width(ranges: &[(u32, u32)]) -> u64 {
    ranges.iter().map(|&(lo, hi)| u64::from(hi - lo)).sum()
}

/// Merges the half-open ranges `new` into sorted, apart `into`.
fn merge(into: &mut Vec<(u32, u32)>, new: &[(u32, u32)]) {
    into.extend(new.iter().copied().filter(|&(lo, hi)| lo < hi));
    into.sort_unstable();
    let mut out: Vec<(u32, u32)> = Vec::with_capacity(into.len());
    for &(lo, hi) in into.iter() {
        match out.last_mut() {
            Some(last) if lo <= last.1 => last.1 = last.1.max(hi),
            _ => out.push((lo, hi)),
        }
    }
    *into = out;
}

/// The front of `pending` this pass scans, `passes_left` passes (this one among them) before
/// the scan pass by which all of it is to be scanned, `rate` slots more pending a pass: an
/// even share of what is pending and what is still to come, rounded up. (An even share of
/// what is pending alone leaves the last passes the most: the scan pass took 3.4 times the
/// mean.)
fn share(pending: &mut Vec<(u32, u32)>, passes_left: u64, rate: u64) -> Vec<(u32, u32)> {
    if passes_left <= 1 {
        return std::mem::take(pending);
    }
    let coming = rate.saturating_mul(passes_left - 1);
    let mut budget = width(pending).saturating_add(coming).div_ceil(passes_left);
    let mut taken = Vec::new();
    let mut n = 0;
    while budget > 0 && n < pending.len() {
        let (lo, hi) = pending[n];
        let w = u64::from(hi - lo);
        if w <= budget {
            taken.push((lo, hi));
            budget -= w;
            n += 1;
        } else {
            let cut = lo + budget as u32;
            taken.push((lo, cut));
            pending[n].0 = cut;
            budget = 0;
        }
    }
    pending.drain(..n);
    taken
}

/// Since the last line: passes; slots of pending ranges scanned; orphans looked at.
static COUNTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

impl<C: Clone> Picked<C> {
    /// The scan of kept slots and orphans for records changed past the API, in `ranges`.
    pub(super) fn scan_ranges(
        &self,
        ranges: &[(u32, u32)],
        record: &mut impl FnMut(u32) -> Option<Record>,
        orphans: bool,
        due: &mut Vec<u32>,
    ) {
        for &(lo, hi) in ranges {
            if lo >= hi {
                continue;
            }
            for (&slot, kept) in self.slots.range(lo..hi) {
                if record(slot) != Some(kept.record) {
                    due.push(slot);
                }
            }
            if orphans {
                for (&slot, &seen) in self.orphans.range(lo..hi) {
                    if record(slot) != Some(seen) {
                        due.push(slot);
                    }
                }
            }
        }
    }

    /// With the spread (`mode` 1 or 2) and the written ranges known: the written ranges of this
    /// pass, `dirty`, join those pending, and this pass's share of them is scanned into `due`.
    /// `None`: the pass scans as before. With the spread off, ranges left pending (it was on)
    /// are scanned on the scan pass with the others (`Some(true)` then, else `None`).
    pub(super) fn spread_scan(
        &mut self,
        pass: u64,
        mode: u64,
        dirty: Option<&[(u32, u32)]>,
        record: &mut impl FnMut(u32) -> Option<Record>,
        due: &mut Vec<u32>,
    ) -> Option<bool> {
        let scan = self.scan_every == 1 || pass.is_multiple_of(self.scan_every);
        let (true, Some(dirty)) = (mode > 0, dirty) else {
            if scan && !self.spread.pending.is_empty() {
                let pending = std::mem::take(&mut self.spread.pending);
                self.scan_ranges(&pending, record, true, due);
            }
            return None;
        };
        let before = width(&self.spread.pending);
        merge(&mut self.spread.pending, dirty);
        let added = width(&self.spread.pending) - before;
        self.spread.rate = (self.spread.rate * 7 + added).div_ceil(8);
        let passes_left = if scan {
            1
        } else {
            self.scan_every - pass % self.scan_every + 1
        };
        let now = share(&mut self.spread.pending, passes_left, self.spread.rate);
        COUNTS[1].fetch_add(
            now.iter().map(|&(lo, hi)| u64::from(hi - lo)).sum(),
            Relaxed,
        );
        self.scan_ranges(&now, record, true, due);
        Some(true)
    }

    /// The orphans this pass looks at: with `mode` 2 the slice of them by slot index whose
    /// turn it is, else all of them on every `ORPHANS_EVERY`th pass, as before. Whether it
    /// did (else the pass's own scan looks at orphans in written ranges).
    pub(super) fn spread_orphans(&self, pass: u64, mode: u64, due: &mut Vec<u32>) -> bool {
        COUNTS[0].fetch_add(1, Relaxed);
        if mode < 2 {
            if pass.is_multiple_of(ORPHANS_EVERY) {
                due.extend(self.orphans.keys().copied());
                return true;
            }
            return false;
        }
        let part = (pass % ORPHANS_EVERY) as u32;
        let before = due.len();
        due.extend(
            self.orphans
                .keys()
                .copied()
                .filter(|&s| s % ORPHANS_EVERY as u32 == part),
        );
        COUNTS[2].fetch_add((due.len() - before) as u64, Relaxed);
        false
    }

    /// Slots of written ranges waiting for their scan.
    pub(crate) fn spread_pending(&self) -> u64 {
        self.spread
            .pending
            .iter()
            .map(|&(lo, hi)| u64::from(hi - lo))
            .sum()
    }
}

/// Every 5 s from the pass, when the spread is on.
pub(crate) fn line(pending: u64) {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    match *last {
        Some(at) if now.duration_since(at) < std::time::Duration::from_secs(5) => return,
        _ => *last = Some(now),
    }
    drop(last);
    let [passes, scanned, orphans] = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    let per = |n: u64| n as f64 / passes.max(1) as f64;
    tracing::info!(
        "heap buffers pass spread (VICTORY_HEAP_PASS_SPREAD={}): per pass {:.0} written slots scanned, {:.0} orphans looked at; {pending} slots pending; {passes} passes",
        mode(),
        per(scanned),
        per(orphans),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn the_switch_is_live_and_off_by_default() {
        victory_core::settings::check_live("VICTORY_HEAP_PASS_SPREAD", "2", mode, 0, 2);
    }

    #[test]
    fn ranges_merge_and_shares_cover_them_by_the_last_pass() {
        let mut p = vec![(10, 20)];
        merge(&mut p, &[(0, 5), (18, 30), (5, 6), (40, 40)]);
        assert_eq!(p, vec![(0, 6), (10, 30)]);
        let mut seen = 0;
        for left in (1..=4).rev() {
            let s = share(&mut p, left, 0);
            seen += s.iter().map(|&(lo, hi)| hi - lo).sum::<u32>();
            assert!(s.iter().map(|&(lo, hi)| hi - lo).sum::<u32>() <= 7);
        }
        assert_eq!(seen, 26);
        assert!(p.is_empty());
    }

    const SLOTS: u32 = 3000;
    const PAGE: u32 = 16;

    struct Run {
        picked: Picked<u32>,
        /// Written slot ranges the watch holds, not taken yet.
        watch: Vec<(u32, u32)>,
        /// Per slot, the passes it was due at.
        due_at: BTreeMap<u32, Vec<u64>>,
    }

    impl Run {
        fn new() -> Self {
            Run {
                picked: Picked::with_options(false, 16, 1),
                watch: Vec::new(),
                due_at: BTreeMap::new(),
            }
        }

        /// One pass as `heap_buffers` runs it, the watch's pages taken when it would take them.
        fn pass(&mut self, n: u64, mode: u64, records: &BTreeMap<u32, Record>) {
            with(mode, || {
                self.picked.note_forgotten(Some(&[]));
                let take = mode > 0 || self.picked.will_scan();
                let dirty = take.then(|| std::mem::take(&mut self.watch));
                let due = self.picked.plan_in_ranges(
                    Vec::new(),
                    || records.keys().copied().collect(),
                    |s| records.get(&s).copied(),
                    |r| Some(r[1]),
                    dirty.as_deref(),
                );
                for slot in due {
                    self.due_at.entry(slot).or_default().push(n);
                    let record = records[&slot];
                    if slot % 7 == 0 {
                        self.picked.orphan(slot, record, None);
                    } else {
                        let from = u64::from(slot) * 16;
                        self.picked.keep(
                            slot,
                            (slot / 64) as usize,
                            &(slot / 64),
                            [from, from + 16],
                            record,
                            None,
                        );
                    }
                }
            });
        }
    }

    fn with<T>(mode: u64, f: impl FnOnce() -> T) -> T {
        FORCED.with(|c| c.set(Some(mode)));
        let out = f();
        FORCED.with(|c| c.set(None));
        out
    }

    /// The title writes records past the API between passes; the watch marks their pages.
    /// Each write is looked at with the spread no later than without it, and every orphan
    /// is looked at at least every `ORPHANS_EVERY` passes; a pass's scanned share is small.
    #[test]
    fn no_written_slot_is_taken_later_with_the_spread() {
        for mode in [1, 2] {
            let mut records: BTreeMap<u32, Record> = (0..SLOTS).map(|s| (s, [1, s, 0])).collect();
            let (mut today, mut spread) = (Run::new(), Run::new());
            let mut writes: Vec<(u32, u64)> = Vec::new();
            let mut seed = 0x2545_f491_u64;
            let mut next = |m: u64| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed % m
            };
            for n in 0..600u64 {
                if n > 0 {
                    for _ in 0..next(40) {
                        let slot = next(u64::from(SLOTS)) as u32;
                        records.get_mut(&slot).unwrap()[2] += 1;
                        writes.push((slot, n));
                        let page = (slot / PAGE * PAGE, (slot / PAGE * PAGE + PAGE).min(SLOTS));
                        for run in [&mut today, &mut spread] {
                            merge(&mut run.watch, &[page]);
                        }
                    }
                }
                today.pass(n, 0, &records);
                spread.pass(n, mode, &records);
            }
            let first = |run: &Run, slot: u32, at: u64| {
                run.due_at
                    .get(&slot)
                    .and_then(|d| d.iter().copied().find(|&d| d >= at))
            };
            let mut sooner = 0;
            for &(slot, at) in &writes {
                let Some(t) = first(&today, slot, at) else {
                    continue;
                };
                let s = first(&spread, slot, at).unwrap_or(u64::MAX);
                assert!(
                    s <= t,
                    "mode {mode}: slot {slot} written before pass {at}: {s} > {t}"
                );
                sooner += usize::from(s < t);
            }
            assert!(
                sooner > writes.len() / 2,
                "mode {mode}: {sooner} of {}",
                writes.len()
            );
            for slot in (0..SLOTS).filter(|s| s % 7 == 0) {
                let d = &spread.due_at[&slot];
                assert!(
                    d.windows(2).all(|w| w[1] - w[0] <= ORPHANS_EVERY),
                    "mode {mode}: orphan {slot}: {d:?}"
                );
            }
            // The scan pass is no longer the heavy one: no pass after the first looks at
            // more than twice the mean (the net's passes aside); without the spread, every
            // 16th pass does.
            let heavy = |run: &Run| -> BTreeSet<u64> {
                let mut per: BTreeMap<u64, usize> = BTreeMap::new();
                for d in run.due_at.values() {
                    for &n in d {
                        *per.entry(n).or_default() += 1;
                    }
                }
                let quiet = |n: u64| n > 0 && n % 256 != 0;
                let total: usize = per.iter().filter(|(n, _)| quiet(**n)).map(|(_, c)| *c).sum();
                let mean = total / (0..600u64).filter(|&n| quiet(n)).count();
                per.iter().filter(|(n, c)| quiet(**n) && **c > 2 * mean + 8).map(|(n, _)| *n).collect()
            };
            let before = heavy(&today);
            assert!(before.iter().all(|n| n % 16 == 0) && before.len() > 20, "{before:?}");
            let heavy = heavy(&spread);
            if mode == 2 {
                assert!(
                    heavy.is_empty(),
                    "mode {mode}: heavy passes {heavy:?}"
                );
            }
        }
    }

    /// Switched off with ranges pending: they are scanned on the next scan pass.
    #[test]
    fn ranges_pending_when_switched_off_are_scanned_on_the_scan_pass() {
        let mut records: BTreeMap<u32, Record> = (0..64).map(|s| (s, [1, s, 0])).collect();
        let mut run = Run::new();
        run.pass(0, 1, &records);
        records.get_mut(&40).unwrap()[2] += 1;
        run.watch = vec![(32, 48)];
        run.pass(1, 1, &records);
        assert!(run.picked.spread_pending() > 0 || run.due_at[&40].contains(&1));
        for n in 2..=16 {
            run.pass(n, 0, &records);
        }
        assert!(run.due_at[&40].iter().any(|&d| (1..=16).contains(&d)));
    }
}
