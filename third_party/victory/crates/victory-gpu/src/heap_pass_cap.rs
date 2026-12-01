//! `VICTORY_HEAP_PASS_CAP=<n>` (Live, 0 off): the heap-buffers pass
//! (`draw::State::heap_buffers`) takes in at most `n` of its due slots, and leaves the rest for
//! the passes after it, before the slots that pass finds due. Slots shaders pick by index go
//! first; slots left to their draws (a table's lately: `HostHeap::left_to_draws`, mirrored by
//! the draws that bind their tables) go last, so those are what waits.
//!
//! Why: the pass runs inline on whichever title recording thread first binds the view heap in
//! a frame. Its cost grows with the slots that are due, about 12 µs a slot taken in one by one
//! (`heap buffers pass: 2903 slots in 39.8 ms`, gpud_37). When the title writes its per-draw
//! descriptor tables into fresh ring slots or a scene changes, 3,000-25,000 slots fall due in one
//! frame: a 40-140 ms pass about once a second on one recording thread (perfaudit r5 section 21,
//! lever #7: 46 ms x 0.8-1.5/s, p95/p99). Capped, a burst is spread over the frames after it.
//!
//! What a slot ends with does not change, only when: a left slot is taken in by a later pass,
//! with its record as it then stands (`heap_pass_cap::tests`: the kept slots, orphans and spans
//! end as the uncapped pass's once the carry is drained). Meanwhile a left slot shows the view
//! it showed before for those frames. That is harmless for a table's slot, since its draws
//! mirror it. For a slot shaders pick by index it would be a frame-late view, which is why those
//! slots go first.
//!
//! Lines: `heap pass cap: ...` once per second while slots are being left.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Lines logged at most.
const LINES_MOST: u64 = 600;

/// `VICTORY_HEAP_CAP_LINEAR`: the sorted cut in linear time.
mod linear;

#[cfg(test)]
thread_local! {
    static TEST_CAP: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// The switch's cap; 0: no cap.
pub(crate) fn cap() -> u64 {
    #[cfg(test)]
    if let Some(n) = TEST_CAP.get() {
        return n;
    }
    static CAP: victory_core::settings::Live =
        victory_core::settings::Live::new("VICTORY_HEAP_PASS_CAP", |v| {
            v.and_then(|v| v.trim().parse().ok()).unwrap_or(0)
        });
    CAP.get()
}

/// `VICTORY_HEAP_PASS_CAP_INDEX=1` (live): slots shaders pick by index are always taken in the
/// pass they fall due, whatever the cap; the cap bounds only slots left to their draws (a
/// table's). Without it an index-picked slot over the cap waits a pass or more, showing its
/// previous view meanwhile; the `heap pass cap:` line counts those (`index_left`).
pub(crate) fn index_all() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_INDEX.get() {
        return on;
    }
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::new("VICTORY_HEAP_PASS_CAP_INDEX", |v| u64::from(v.is_some_and(|v| v.trim() == "1")));
    ON.get_bool()
}

#[cfg(test)]
thread_local! {
    static TEST_INDEX: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// What capped passes left for later (`Picked::carry`): in (pass first left at, slot)
/// order, the order the cap takes them in, with a bit per slot that is in it. (Round 6 #3:
/// it was a vector re-sorted three times a capped pass, some 53,000 slots, 3-6 ms.)
#[derive(Default)]
pub(crate) struct Carry {
    order: std::collections::VecDeque<(u64, u32)>,
    held: Vec<u64>,
    /// With `VICTORY_HEAP_CAP_ORDERED` off: the carry as it was kept before, (slot, pass)
    /// sorted by slot ([`cut_sorted`]). Only one of `order` and `sorted` holds slots.
    sorted: Vec<(u32, u64)>,
    /// Scratch of the ordered cut, kept so that a pass allocates nothing new.
    index: Vec<(u64, u32)>,
    tabled: Vec<(u64, u32)>,
}

impl Carry {
    pub(crate) fn is_empty(&self) -> bool {
        self.order.is_empty() && self.sorted.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        self.order.len() + self.sorted.len()
    }

    /// Into the form `ordered` asks for (the switch flipped): the same slots and passes.
    fn into_form(&mut self, ordered: bool) {
        if ordered && !self.sorted.is_empty() {
            let mut v: Vec<(u64, u32)> = self.sorted.drain(..).map(|(s, at)| (at, s)).collect();
            v.sort_unstable();
            for &(_, s) in &v {
                self.mark(s, true);
            }
            self.order = v.into();
        } else if !ordered && !self.order.is_empty() {
            let mut v: Vec<(u32, u64)> = self.order.drain(..).map(|(at, s)| (s, at)).collect();
            v.sort_unstable();
            self.sorted = v;
            self.held.clear();
        }
    }

    fn has(&self, slot: u32) -> bool {
        self.held.get(slot as usize / 64).is_some_and(|w| w >> (slot % 64) & 1 != 0)
    }

    fn mark(&mut self, slot: u32, on: bool) {
        let w = slot as usize / 64;
        if w >= self.held.len() {
            if !on {
                return;
            }
            self.held.resize(w + 1, 0);
        }
        let bit = 1u64 << (slot % 64);
        if on { self.held[w] |= bit } else { self.held[w] &= !bit }
    }

    /// (slot, pass first left at) of each, in slot order (tests).
    #[cfg(test)]
    pub(crate) fn by_slot(&self) -> Vec<(u32, u64)> {
        let mut v: Vec<(u32, u64)> = self.order.iter().map(|&(at, s)| (s, at)).chain(self.sorted.iter().copied()).collect();
        v.sort_unstable();
        v
    }
}

/// The slots this pass takes in, from `due` (sorted) and what earlier passes left
/// (`picked.carry`), at most [`cap`] of them, those `left_to_draws` says are a table's last
/// (with [`index_all`], every index-picked one whatever the cap). What is not taken stays in
/// `picked.carry`, with the capped pass it was first left at. With no cap, everything left is
/// taken at once. A slot due that waits already keeps its older pass, so `due` joins the end
/// of the carry's (pass, slot) order as it is: no sort but of what is taken.
pub(crate) fn cut<C>(
    picked: &mut crate::heap_pass::Picked<C>,
    due: Vec<u32>,
    left_to_draws: impl Fn(u32) -> bool,
) -> Vec<u32> {
    // `VICTORY_HEAP_PASS_CAP_US`: the time budget bounds every slot (`heap_pass_time`).
    let (cap, index_all_now) = crate::heap_pass_time::limits(cap(), index_all(), crate::heap_pass_time::budget());
    if cap == 0 && picked.carry.is_empty() {
        return due;
    }
    let ordered = ordered();
    picked.carry.into_form(ordered);
    if !ordered {
        // `VICTORY_HEAP_CAP_LINEAR`: the same cut without its sorts.
        if linear::on() {
            return linear::cut(&mut picked.carry.sorted, &mut picked.cap_passes, due, left_to_draws, cap, index_all_now);
        }
        return cut_sorted(&mut picked.carry.sorted, &mut picked.cap_passes, due, left_to_draws);
    }
    let began = std::time::Instant::now();
    let due_len = due.len();
    picked.cap_passes += 1;
    let now = picked.cap_passes;
    let carry = &mut picked.carry;
    let fresh: Vec<u32> = if carry.is_empty() { due } else { due.into_iter().filter(|&s| !carry.has(s)).collect() };
    let count = carry.len() + fresh.len();
    if cap == 0 || count as u64 <= cap {
        let mut all: Vec<u32> = carry.order.drain(..).map(|(_, s)| s).chain(fresh).collect();
        *carry = Carry::default();
        all.sort_unstable();
        return all;
    }
    // In (pass, slot) order: what waits longest first (then by slot), so no slot is left
    // for good.
    let carried = carry.order.len();
    let (mut index, mut tabled) = (std::mem::take(&mut carry.index), std::mem::take(&mut carry.tabled));
    index.clear();
    tabled.clear();
    let split_began = std::time::Instant::now();
    for (at, s) in carry.order.drain(..).chain(fresh.into_iter().map(|s| (now, s))) {
        if left_to_draws(s) { tabled.push((at, s)) } else { index.push((at, s)) }
    }
    let split_us = split_began.elapsed().as_micros() as u64;
    let cap = cap as usize;
    // Taken: `index[..take_index]` and `tabled[..take_tabled]`; the rest is left.
    let (take_index, take_tabled) = if index.len() > cap {
        (if index_all_now { index.len() } else { cap }, 0)
    } else {
        (index.len(), (cap - index.len()).min(tabled.len()))
    };
    let (index_left, tabled_left) = (&index[take_index..], &tabled[take_tabled..]);
    let oldest = |v: &[(u64, u32)]| v.iter().map(|e| now - e.0).max().unwrap_or(0);
    note(Note {
        taken: take_index + take_tabled,
        left: tabled_left.len() + index_left.len(),
        index_left: index_left.len(),
        index_oldest: oldest(index_left),
        oldest: oldest(tabled_left).max(oldest(index_left)),
    });
    // The carry again, in (pass, slot) order: the two left runs merged.
    let (mut a, mut b) = (index_left.iter().copied().peekable(), tabled_left.iter().copied().peekable());
    while let (Some(&x), Some(&y)) = (a.peek(), b.peek()) {
        carry.order.push_back(if x <= y { a.next() } else { b.next() }.expect("peeked"));
    }
    carry.order.extend(a.chain(b));
    for n in 0..carry.order.len() {
        let s = carry.order[n].1;
        carry.mark(s, true);
    }
    // Taken and left are apart: what is taken leaves the carry.
    let mut taken: Vec<u32> = Vec::with_capacity(take_index + take_tabled);
    taken.extend(index[..take_index].iter().chain(&tabled[..take_tabled]).map(|e| e.1));
    for &s in &taken {
        carry.mark(s, false);
    }
    (carry.index, carry.tabled) = (index, tabled);
    // The pass takes its slots in index order, as uncapped.
    taken.sort_unstable();
    slow_cut(began, split_us, [due_len, carried, carry.order.len(), carry.held.len()]);
    taken
}

/// A cut over [`SLOW_MS`]: its sizes and how much of it the split by `left_to_draws` took
/// (two cuts stalled 1-3 s in game with ~30k carried, unexplained; this names the next).
const SLOW_MS: u128 = 50;

fn slow_cut(began: std::time::Instant, split_us: u64, [due, carried, left, held_words]: [usize; 4]) {
    let ms = began.elapsed().as_millis();
    if ms < SLOW_MS || cfg!(test) {
        return;
    }
    tracing::warn!(
        "heap pass cap: a cut took {ms} ms (VICTORY_HEAP_CAP_ORDERED=1): split by left-to-draws {:.1} ms; \
         {due} due, {carried} carried in, {left} left; membership bits {held_words} words",
        split_us as f64 / 1000.0
    );
}

/// (heappass, #481; CPU audit r6 #3) `VICTORY_HEAP_CAP_ORDERED=1` (Live, off by default):
/// the cut keeps its carry in (pass, slot) order ([`Carry`]); off: sorted as before
/// ([`cut_sorted`]). The same slots are taken and left either way (test); the carry is put
/// into the other form when the switch flips.
static ORDERED: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_HEAP_CAP_ORDERED");

#[cfg(test)]
thread_local! {
    static TEST_ORDERED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

fn ordered() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_ORDERED.get() {
        return on;
    }
    ORDERED.get_bool()
}

/// The cut as it was (`Vec` carry, sorted three times): with `VICTORY_HEAP_CAP_ORDERED` off,
/// and the oracle of the ordered one's tests.
fn cut_sorted(
    carry_in: &mut Vec<(u32, u64)>,
    passes: &mut u64,
    due: Vec<u32>,
    left_to_draws: impl Fn(u32) -> bool,
) -> Vec<u32> {
    // `VICTORY_HEAP_PASS_CAP_US`: the time budget bounds every slot (`heap_pass_time`).
    let (cap, index_all_now) = crate::heap_pass_time::limits(cap(), index_all(), crate::heap_pass_time::budget());
    cut_sorted_with(carry_in, passes, due, left_to_draws, cap, index_all_now)
}

/// [`cut_sorted`] with its cap and index rule given.
fn cut_sorted_with(
    carry_in: &mut Vec<(u32, u64)>,
    passes: &mut u64,
    due: Vec<u32>,
    left_to_draws: impl Fn(u32) -> bool,
    cap: u64,
    index_all_now: bool,
) -> Vec<u32> {
    if cap == 0 && carry_in.is_empty() {
        return due;
    }
    *passes += 1;
    let now = *passes;
    let mut all: Vec<(u32, u64)> = due.into_iter().map(|s| (s, now)).collect();
    if !carry_in.is_empty() {
        all.append(carry_in);
        // By slot, the oldest first; one of each slot, which keeps its oldest pass.
        all.sort_unstable();
        all.dedup_by_key(|e| e.0);
    }
    if cap == 0 || all.len() as u64 <= cap {
        return all.into_iter().map(|e| e.0).collect();
    }
    let (mut taken, mut tabled): (Vec<(u32, u64)>, Vec<(u32, u64)>) =
        all.into_iter().partition(|&(s, _)| !left_to_draws(s));
    let cap = cap as usize;
    let mut index_left = Vec::new();
    // What waits longest is taken first (then by slot), so no slot is left for good.
    let by_age = |v: &mut Vec<(u32, u64)>| v.sort_unstable_by_key(|&(s, at)| (at, s));
    if taken.len() > cap {
        if !index_all_now {
            by_age(&mut taken);
            index_left = taken.split_off(cap);
        }
    } else {
        let room = cap - taken.len();
        by_age(&mut tabled);
        let rest = tabled.split_off(room.min(tabled.len()));
        taken.append(&mut tabled);
        tabled = rest;
    }
    let oldest = |v: &[(u32, u64)]| v.iter().map(|e| now - e.1).max().unwrap_or(0);
    note(Note {
        taken: taken.len(),
        left: tabled.len() + index_left.len(),
        index_left: index_left.len(),
        index_oldest: oldest(&index_left),
        oldest: oldest(&tabled).max(oldest(&index_left)),
    });
    let mut carry = index_left;
    carry.append(&mut tabled);
    carry.sort_unstable();
    *carry_in = carry;
    // The pass takes its slots in index order, as uncapped.
    let mut taken: Vec<u32> = taken.into_iter().map(|e| e.0).collect();
    taken.sort_unstable();
    taken
}

struct Note {
    taken: usize,
    left: usize,
    index_left: usize,
    index_oldest: u64,
    oldest: u64,
}

static PASSES: AtomicU64 = AtomicU64::new(0);
static TAKEN: AtomicU64 = AtomicU64::new(0);
static LEFT_MOST: AtomicU64 = AtomicU64::new(0);
static INDEX_LEFT_MOST: AtomicU64 = AtomicU64::new(0);
static INDEX_PASSES: AtomicU64 = AtomicU64::new(0);
static INDEX_OLDEST: AtomicU64 = AtomicU64::new(0);
static OLDEST: AtomicU64 = AtomicU64::new(0);
static LAST_MS: AtomicU64 = AtomicU64::new(0);
static LINES: AtomicU64 = AtomicU64::new(0);

fn note(n: Note) {
    PASSES.fetch_add(1, Relaxed);
    TAKEN.fetch_add(n.taken as u64, Relaxed);
    LEFT_MOST.fetch_max(n.left as u64, Relaxed);
    INDEX_LEFT_MOST.fetch_max(n.index_left as u64, Relaxed);
    if n.index_left > 0 {
        INDEX_PASSES.fetch_add(1, Relaxed);
    }
    INDEX_OLDEST.fetch_max(n.index_oldest, Relaxed);
    OLDEST.fetch_max(n.oldest, Relaxed);
    if cfg!(test) {
        return;
    }
    let now = crate::host::now_ms();
    let last = LAST_MS.load(Relaxed);
    if now < last + 1000 || LAST_MS.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    if LINES.fetch_add(1, Relaxed) >= LINES_MOST {
        return;
    }
    tracing::info!(
        capped_passes = PASSES.swap(0, Relaxed),
        taken = TAKEN.swap(0, Relaxed),
        left_most = LEFT_MOST.swap(0, Relaxed),
        left_now = n.left,
        oldest_passes = OLDEST.swap(0, Relaxed),
        index_left_most = INDEX_LEFT_MOST.swap(0, Relaxed),
        index_left_passes = INDEX_PASSES.swap(0, Relaxed),
        index_oldest_passes = INDEX_OLDEST.swap(0, Relaxed),
        index_all = index_all(),
        cap = cap(),
        "heap pass cap: capped passes in the last second, slots they took, most left for later, the longest a left slot waited (passes, about frames); of the left, index-picked ones (VICTORY_HEAP_PASS_CAP, _INDEX)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heap_pass::{Picked, Record};
    use std::collections::HashMap;

    fn entry(r: Record) -> Option<u32> {
        Some(r[1])
    }

    /// One pass as `draw::State::heap_buffers` runs it: plan, cut, then a look at each slot
    /// taken: a slot reads 16 bytes from `slot * 16` of copy `slot / 4`.
    fn pass(
        p: &mut Picked<u32>,
        heap: &HashMap<u32, Record>,
        changed: Vec<u32>,
        tabled: impl Fn(u32) -> bool,
    ) -> Vec<u32> {
        p.note_forgotten(Some(&[]));
        let due = p.plan(
            changed,
            || {
                let mut all: Vec<u32> = heap.keys().copied().collect();
                all.sort_unstable();
                all
            },
            |s| heap.get(&s).copied(),
            entry,
        );
        let due = cut(p, due, tabled);
        for &slot in &due {
            let Some(&record) = heap.get(&slot) else {
                p.forget(slot);
                continue;
            };
            let copy = slot / 4 + 1000 * (record[2] % 3);
            let from = u64::from(slot) * 16;
            p.keep(
                slot,
                copy as usize,
                &copy,
                [from, from + 16],
                record,
                entry(record),
            );
        }
        due
    }

    fn state(p: &mut Picked<u32>) -> (Vec<(u32, u64, u64)>, usize) {
        let mut spans = p.spans();
        spans.sort_unstable();
        (spans, p.views())
    }

    #[test]
    fn the_switch_parses_and_is_live() {
        victory_core::settings::check_live("VICTORY_HEAP_PASS_CAP", "4096", cap, 0, 4096);
    }

    /// A burst far over the cap is spread over passes, index-picked slots first, each slot taken
    /// once, and nothing is lost.
    #[test]
    fn a_burst_is_spread_with_index_picked_slots_first() {
        TEST_CAP.set(Some(100));
        let mut p: Picked<u32> = Picked::new(false);
        let tabled = |s: u32| s % 2 == 0;
        let first = cut(&mut p, (0..350).collect(), tabled);
        assert_eq!(first.len(), 100);
        assert!(first.iter().all(|&s| !tabled(s)), "index-picked first");
        assert!(first.windows(2).all(|w| w[0] < w[1]), "in index order");
        let mut seen: Vec<u32> = first;
        // New writes meet what is left; one slot is both.
        let second = cut(&mut p, vec![1, 401], tabled);
        assert!(second.contains(&401));
        seen.extend(second);
        while !p.carry.is_empty() {
            seen.extend(cut(&mut p, Vec::new(), tabled));
        }
        let mut sorted = seen.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            sorted,
            (0..350).chain([401]).collect::<Vec<_>>(),
            "all taken"
        );
        assert_eq!(
            seen.len(),
            sorted.len() + 1,
            "only slot 1, written again, twice"
        );
        TEST_CAP.set(Some(0));
        assert_eq!(
            cut(&mut p, vec![7, 9], tabled),
            vec![7, 9],
            "off: as uncapped"
        );
        TEST_CAP.set(None);
    }

    /// Index-picked slots over the cap wait, oldest first; with `_INDEX` they never wait.
    #[test]
    fn index_picked_slots_wait_only_without_the_index_switch() {
        TEST_CAP.set(Some(10));
        let mut p: Picked<u32> = Picked::new(false);
        let none_tabled = |_: u32| false;
        assert_eq!(cut(&mut p, (0..25).collect(), none_tabled), (0..10).collect::<Vec<_>>());
        assert_eq!(p.carry.len(), 15, "index-picked slots carried");
        assert!(p.carry.by_slot().iter().all(|&(_, at)| at == 1));
        let next = cut(&mut p, vec![5_000, 1], none_tabled);
        assert_eq!(next, (10..20).collect::<Vec<_>>(), "the oldest first, not the lowest slots");
        // A table slot of a high index is not left for good behind new low ones.
        let mut r: Picked<u32> = Picked::new(false);
        let all_tabled = |_: u32| true;
        TEST_CAP.set(Some(1));
        assert_eq!(cut(&mut r, vec![900, 901], all_tabled), vec![900]);
        assert!(r.carry.by_slot().iter().any(|e| e.0 == 901));
        let mut waited = 0;
        while r.carry.by_slot().iter().any(|e| e.0 == 901) {
            cut(&mut r, vec![waited as u32 % 50, 50 + waited as u32 % 50], all_tabled);
            waited += 1;
            assert!(waited < 5, "slot 901 starved");
        }
        TEST_CAP.set(Some(10));
        TEST_INDEX.set(Some(true));
        let mut q: Picked<u32> = Picked::new(false);
        let tabled = |s: u32| s >= 20;
        let all = cut(&mut q, (0..40).collect(), tabled);
        assert_eq!(all, (0..20).collect::<Vec<_>>(), "every index-picked slot, the cap all used");
        assert_eq!(q.carry.by_slot().iter().map(|e| e.0).collect::<Vec<_>>(), (20..40).collect::<Vec<_>>());
        TEST_INDEX.set(None);
        TEST_CAP.set(None);
    }

    /// Turned off with slots left: they are all taken at the next pass.
    #[test]
    fn switched_off_the_carry_is_taken_at_once() {
        TEST_CAP.set(Some(10));
        let mut p: Picked<u32> = Picked::new(false);
        assert_eq!(cut(&mut p, (0..50).collect(), |_| false).len(), 10);
        TEST_CAP.set(Some(0));
        assert_eq!(
            cut(&mut p, vec![60], |_| false),
            (10..50).chain([60]).collect::<Vec<_>>()
        );
        assert!(p.carry.is_empty());
        TEST_CAP.set(None);
    }

    /// The kept slots, orphans and spans end as the uncapped pass's: random writes for 300
    /// passes, then quiet passes until the carry drains; compared at each quiet point.
    #[test]
    fn capped_ends_as_uncapped() {
        let mut heap: HashMap<u32, Record> = (0..800).map(|s| (s, [1, 100 + s, 1])).collect();
        let (mut whole, mut capped): (Picked<u32>, Picked<u32>) =
            (Picked::new(false), Picked::new(false));
        let tabled = |s: u32| s % 3 != 0;
        let mut seed = 0x51ed_270b_9e37_79b9u64;
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let mut compared = 0;
        for round in 0..6 {
            for _ in 0..50 {
                let mut changed = Vec::new();
                for _ in 0..next(120) {
                    let slot = next(900) as u32;
                    match next(5) {
                        0 => {
                            heap.remove(&slot);
                            changed.push(slot);
                        }
                        _ => {
                            heap.insert(slot, [1, 100 + slot, next(40) as u32]);
                            changed.push(slot);
                        }
                    }
                }
                TEST_CAP.set(Some(0));
                pass(&mut whole, &heap, changed.clone(), tabled);
                TEST_CAP.set(Some(37));
                pass(&mut capped, &heap, changed, tabled);
            }
            while !capped.carry.is_empty() {
                TEST_CAP.set(Some(0));
                pass(&mut whole, &heap, Vec::new(), tabled);
                TEST_CAP.set(Some(37));
                pass(&mut capped, &heap, Vec::new(), tabled);
            }
            assert_eq!(
                state(&mut whole),
                state(&mut capped),
                "round {round}: spans and views"
            );
            let kept = |p: &Picked<u32>| p.kept_records();
            assert_eq!(kept(&whole), kept(&capped), "round {round}: slots kept");
            compared += 1;
        }
        assert_eq!(compared, 6);
        TEST_CAP.set(None);
    }

    /// (round 6 #3) The ordered carry takes and leaves what the sorted one did, pass by pass:
    /// random due slots (sorted, some waiting already), random table slots that change
    /// between passes, caps from 1 to above the load, with and without `_INDEX`.
    #[test]
    fn the_ordered_carry_cuts_as_the_sorted_one() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for (cap, index) in [(1, false), (7, false), (64, false), (64, true), (300, false), (5000, false), (40, true)] {
            TEST_CAP.set(Some(cap));
            TEST_INDEX.set(Some(index));
            TEST_ORDERED.set(Some(true));
            let mut p: Picked<u32> = Picked::new(false);
            let (mut carry, mut passes) = (Vec::new(), 0u64);
            for n in 0..400u64 {
                if n == 300 {
                    TEST_CAP.set(Some(0));
                }
                let mut due: Vec<u32> = (0..next(200)).map(|_| next(3000) as u32).collect();
                due.sort_unstable();
                due.dedup();
                let flip = next(1000);
                let tabled = move |s: u32| (u64::from(s) * 7 + flip) % 5 < 3;
                let before = cut_sorted(&mut carry, &mut passes, due.clone(), tabled);
                let after = cut(&mut p, due, tabled);
                assert_eq!(after, before, "cap {cap} index {index} pass {n}: taken");
                let mut sorted = carry.clone();
                sorted.sort_unstable();
                assert_eq!(p.carry.by_slot(), sorted, "cap {cap} index {index} pass {n}: left");
                assert_eq!(p.cap_passes, passes);
                let held: std::collections::HashSet<u32> = carry.iter().map(|e| e.0).collect();
                for s in 0..3100u32 {
                    assert_eq!(p.carry.has(s), held.contains(&s), "pass {n} slot {s}");
                }
            }
        }
        TEST_CAP.set(None);
        TEST_INDEX.set(None);
        TEST_ORDERED.set(None);
    }

    /// Game-sized passes (cap 2048 with `_INDEX`, 40-130k due a pass over a 1M-slot heap,
    /// two thirds tables): the slowest cut, for both versions. Run by hand (`--ignored`).
    #[test]
    #[ignore]
    fn cut_at_game_sizes() {
        TEST_CAP.set(Some(2048));
        TEST_INDEX.set(Some(true));
        TEST_ORDERED.set(Some(true));
        let mut seed = 0x5151_u64;
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let mut p: Picked<u32> = Picked::new(false);
        let (mut carry, mut passes) = (Vec::new(), 0u64);
        let (mut new_most, mut old_most) = (0u128, 0u128);
        for n in 0..300 {
            let k = if n % 16 == 0 { 130_000 } else { 2_000 + next(40_000) };
            let mut due: Vec<u32> = (0..k).map(|_| next(1_000_000) as u32).collect();
            due.sort_unstable();
            due.dedup();
            let tabled = |s: u32| s % 3 != 0;
            let t = std::time::Instant::now();
            let a = cut(&mut p, due.clone(), tabled);
            new_most = new_most.max(t.elapsed().as_micros());
            let t = std::time::Instant::now();
            let b = cut_sorted(&mut carry, &mut passes, due, tabled);
            old_most = old_most.max(t.elapsed().as_micros());
            assert_eq!(a, b);
        }
        eprintln!("slowest cut: ordered {new_most} us, sorted {old_most} us, carry {}", p.carry.len());
        TEST_CAP.set(None);
        TEST_INDEX.set(None);
        TEST_ORDERED.set(None);
    }

    #[test]
    fn the_ordered_switch_is_live_and_off_by_default() {
        victory_core::settings::check_live("VICTORY_HEAP_CAP_ORDERED", "1", ordered, false, true);
    }

    /// `VICTORY_HEAP_CAP_ORDERED` flipped every few passes: the carry changes form and the
    /// cut goes on taking and leaving what the sorted cut alone does.
    #[test]
    fn flipping_the_switch_keeps_the_cut_the_same() {
        let mut seed = 0x7777_1234_u64;
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        TEST_CAP.set(Some(50));
        TEST_INDEX.set(Some(false));
        let mut p: Picked<u32> = Picked::new(false);
        let (mut carry, mut passes) = (Vec::new(), 0u64);
        for n in 0..300u64 {
            TEST_ORDERED.set(Some((n / 7) % 2 == 1));
            let mut due: Vec<u32> = (0..next(120)).map(|_| next(2000) as u32).collect();
            due.sort_unstable();
            due.dedup();
            let flip = next(1000);
            let tabled = move |s: u32| (u64::from(s) * 7 + flip) % 5 < 3;
            let want = cut_sorted(&mut carry, &mut passes, due.clone(), tabled);
            assert_eq!(cut(&mut p, due, tabled), want, "pass {n}");
            let mut sorted = carry.clone();
            sorted.sort_unstable();
            assert_eq!(p.carry.by_slot(), sorted, "pass {n}");
        }
        TEST_CAP.set(None);
        TEST_INDEX.set(None);
        TEST_ORDERED.set(None);
    }

    /// (`VICTORY_HEAP_PASS_CAP_US`) With a time budget, a pass takes at most that many slots,
    /// index-picked ones too, oldest first; every slot due is taken within a few passes.
    #[test]
    fn the_time_budget_caps_index_slots_too_and_every_slot_is_taken() {
        for ordered in [false, true] {
            TEST_CAP.set(Some(2048));
            TEST_INDEX.set(Some(true));
            TEST_ORDERED.set(Some(ordered));
            // 2,500 us at 10 us a slot: 250, under the floor of 256.
            crate::heap_pass_time::with_test_us(Some(2500), 10_000, || {
                let mut p: Picked<u32> = Picked::new(false);
                let mut taken = std::collections::BTreeSet::new();
                let first = cut(&mut p, (0..1000).collect(), |s| s % 2 == 0);
                assert_eq!(first.len(), 256, "ordered: {ordered}");
                assert!(first.iter().any(|s| s % 2 == 1), "index-picked slots are cut too");
                taken.extend(first);
                for _ in 0..4 {
                    taken.extend(cut(&mut p, Vec::new(), |s| s % 2 == 0));
                }
                assert_eq!(taken.len(), 1000, "ordered: {ordered}");
                assert!(p.carry.is_empty());
            });
            TEST_CAP.set(None);
            TEST_INDEX.set(None);
            TEST_ORDERED.set(None);
        }
    }
}
