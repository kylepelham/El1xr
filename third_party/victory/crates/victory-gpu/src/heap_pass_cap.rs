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

/// The slots this pass takes in, from `due` (sorted) and what earlier passes left
/// (`picked.carry`), at most [`cap`] of them, those `left_to_draws` says are a table's last.
/// What is not taken stays in `picked.carry`. With no cap, everything left is taken at once.
pub(crate) fn cut<C>(
    picked: &mut crate::heap_pass::Picked<C>,
    due: Vec<u32>,
    left_to_draws: impl Fn(u32) -> bool,
) -> Vec<u32> {
    let cap = cap();
    if cap == 0 && picked.carry.is_empty() {
        return due;
    }
    let mut all = due;
    if !picked.carry.is_empty() {
        all.append(&mut picked.carry);
        all.sort_unstable();
        all.dedup();
    }
    if cap == 0 || all.len() as u64 <= cap {
        return all;
    }
    let (mut taken, mut tabled): (Vec<u32>, Vec<u32>) =
        all.into_iter().partition(|&s| !left_to_draws(s));
    let cap = cap as usize;
    if taken.len() > cap {
        let rest = taken.split_off(cap);
        tabled.splice(0..0, rest);
    } else {
        let room = cap - taken.len();
        let rest = tabled.split_off(room.min(tabled.len()));
        taken.append(&mut tabled);
        tabled = rest;
    }
    // The pass takes its slots in index order, as uncapped.
    taken.sort_unstable();
    tabled.sort_unstable();
    note(taken.len(), tabled.len());
    picked.carry = tabled;
    taken
}

static PASSES: AtomicU64 = AtomicU64::new(0);
static TAKEN: AtomicU64 = AtomicU64::new(0);
static LEFT_MOST: AtomicU64 = AtomicU64::new(0);
static LAST_MS: AtomicU64 = AtomicU64::new(0);
static LINES: AtomicU64 = AtomicU64::new(0);

fn note(taken: usize, left: usize) {
    PASSES.fetch_add(1, Relaxed);
    TAKEN.fetch_add(taken as u64, Relaxed);
    LEFT_MOST.fetch_max(left as u64, Relaxed);
    if cfg!(test) {
        return;
    }
    let now = crate::host::now_ms();
    let last = LAST_MS.load(Relaxed);
    if now < last + 1000
        || LAST_MS
            .compare_exchange(last, now, Relaxed, Relaxed)
            .is_err()
    {
        return;
    }
    if LINES.fetch_add(1, Relaxed) >= LINES_MOST {
        return;
    }
    tracing::info!(
        capped_passes = PASSES.swap(0, Relaxed),
        taken = TAKEN.swap(0, Relaxed),
        left_most = LEFT_MOST.swap(0, Relaxed),
        left_now = left,
        cap = cap(),
        "heap pass cap: capped passes in the last second, slots they took, most left for later (VICTORY_HEAP_PASS_CAP)"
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
}
