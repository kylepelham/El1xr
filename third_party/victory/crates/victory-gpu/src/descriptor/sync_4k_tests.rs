//! `VICTORY_HEAP_SYNC_4K` against the whole-page pass, on a model heap: the same journal
//! stamps (4 KiB, whole page, page), the same pure parts as the pass (`pick`, `push_mask`,
//! `widen`, `note_looked`) and the prints `HostHeap::mirror_copied_page` keeps.

use super::*;
use crate::descriptor::host::sync_4k_prints::{is_new, note_looked, print_of};
use crate::watch::heap_4k::{Part4k, pick, push_mask};
use std::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{AcqRel, Acquire, Relaxed},
};

const REC: usize = 32;
const PAGES: usize = 3;
const SUBS: usize = PAGE / KERNEL_PAGE;
const SLOTS: usize = PAGES * PAGE / REC;
const START: usize = 0x4000_0000;
const END: usize = START + PAGES * PAGE;

/// Title memory and the journal's stamps, as the pass reads them (stamps first).
struct World {
    words: Vec<AtomicU64>,
    subs: Vec<AtomicU64>,
    whole: Vec<AtomicU64>,
    page: Vec<AtomicU64>,
    asking: AtomicU64,
}

impl World {
    fn new() -> Self {
        let n = |len: usize| (0..len).map(|_| AtomicU64::new(0)).collect();
        Self {
            words: n(SLOTS * REC / 8),
            subs: n(PAGES * SUBS),
            whole: n(PAGES),
            page: n(PAGES),
            asking: AtomicU64::new(0),
        }
    }

    fn next(&self) -> u64 {
        self.asking.fetch_add(1, Relaxed) + 1
    }

    fn write(&self, slot: usize, word: usize, value: u64) {
        self.words[slot * REC / 8 + word].store(value, Relaxed);
    }

    /// As `found_set`: the 4 KiB stamp, then the page's.
    fn note(&self, slot: usize, at: u64) {
        let sub = slot * REC / KERNEL_PAGE;
        self.subs[sub].fetch_max(at, AcqRel);
        self.page[sub / SUBS].fetch_max(at, AcqRel);
    }

    /// As `written_set` with `VICTORY_WATCH_4K`: the whole-page stamp, then the page's.
    fn note_whole(&self, page: usize, at: u64) {
        self.whole[page].fetch_max(at, AcqRel);
        self.page[page].fetch_max(at, AcqRel);
    }

    fn bytes(&self, slots: std::ops::Range<usize>) -> Vec<u8> {
        self.words[slots.start * REC / 8..slots.end * REC / 8]
            .iter()
            .flat_map(|w| w.load(Relaxed).to_le_bytes())
            .collect()
    }
}

/// What a pass mirrored: slot and record.
type Mirrored = Vec<(usize, Vec<u8>)>;

/// The prints' compare of `mirror_copied_page` over the asked slots of `slots`.
fn compare(
    prints: &mut [u64],
    bytes: &[u8],
    slots: std::ops::Range<usize>,
    asked: &[u32],
    out: &mut Mirrored,
) {
    for &slot in asked {
        let slot = slot as usize;
        let at = (slot - slots.start) * REC;
        let record = &bytes[at..at + REC];
        if is_new(prints[slot], record) {
            prints[slot] = print_of(record);
            out.push((slot, record.to_vec()));
        }
    }
}

/// The whole-page pass (`Tracked::take` and `sync_heaps` before the switch).
struct Full {
    seen: Vec<u64>,
    prints: Vec<u64>,
}

impl Full {
    fn new() -> Self {
        Self {
            seen: vec![0; PAGES],
            prints: vec![0; SLOTS],
        }
    }

    fn pass(&mut self, w: &World, asked: &dyn Fn(usize) -> bool) -> Mirrored {
        let mut out = Vec::new();
        for p in 0..PAGES {
            let stamp = w.page[p].load(Acquire);
            if stamp == 0 || stamp <= self.seen[p] {
                continue;
            }
            self.seen[p] = stamp;
            let slots = p * PAGE / REC..(p + 1) * PAGE / REC;
            let bytes = w.bytes(slots.clone());
            let list: Vec<u32> = slots
                .clone()
                .filter(|&s| asked(s))
                .map(|s| s as u32)
                .collect();
            compare(&mut self.prints, &bytes, slots, &list, &mut out);
        }
        out.sort();
        out
    }
}

/// The pass with the switch. `rechecks`/`pending` false: broken on purpose.
struct Narrow {
    seen: Vec<Option<u64>>,
    partly: Vec<Option<Part4k>>,
    prints: Vec<u64>,
    pending: Vec<u64>,
    rechecks: bool,
    pending_on: bool,
}

impl Narrow {
    fn new() -> Self {
        Self {
            seen: vec![None; PAGES],
            partly: vec![None; PAGES],
            prints: vec![0; SLOTS],
            pending: vec![0; SLOTS.div_ceil(64)],
            rechecks: true,
            pending_on: true,
        }
    }

    fn pass(&mut self, w: &World, asked: &dyn Fn(usize) -> bool) -> Mirrored {
        let mut ranges = Vec::new();
        for p in 0..PAGES {
            let stamp = w.page[p].load(Acquire);
            if stamp == 0 {
                continue;
            }
            let last = self.seen[p];
            let newer = last.is_none_or(|l| l < stamp);
            let before = self.partly[p].take().filter(|_| self.rechecks);
            if !newer && before.is_none() {
                continue;
            }
            let subs: [u64; SUBS] = std::array::from_fn(|k| w.subs[p * SUBS + k].load(Acquire));
            let whole = w.whole[p].load(Acquire);
            let (mask, keep) = pick(last, stamp, before, &subs, whole);
            self.partly[p] = keep;
            if newer {
                self.seen[p] = Some(stamp);
            }
            push_mask(&mut ranges, START / PAGE + p, mask, START, END);
        }
        if self.pending_on {
            widen(&mut ranges, &self.pending, START, END, REC, &mut |run, out| {
                out.clear();
                out.extend(run.filter(|&s| asked(s)).map(|s| s as u32));
            });
        } else {
            merge(&mut ranges);
        }
        let mut out = Vec::new();
        for (a, b) in ranges {
            let slots = (a - START) / REC..(b - START) / REC;
            let bytes = w.bytes(slots.clone());
            let list: Vec<u32> = slots
                .clone()
                .filter(|&s| asked(s))
                .map(|s| s as u32)
                .collect();
            compare(&mut self.prints, &bytes, slots.clone(), &list, &mut out);
            if self.pending_on {
                let from = START + slots.start * REC;
                note_looked(
                    &self.prints,
                    &mut self.pending,
                    START,
                    REC,
                    from,
                    &bytes,
                    slots,
                    &list,
                );
            }
        }
        out.sort();
        out
    }
}

fn rng(mut seed: u64) -> impl FnMut() -> u64 {
    move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    }
}

/// Random writes (few values, so records change back), whole-page notes now and then,
/// random slots left to their draws: every pass mirrors the same records as the whole-page
/// pass. Without the pending slots it does not (the test can tell).
#[test]
fn the_same_records_as_the_whole_page_pass() {
    for (seed, pending_on) in [(7u64, true), (11, true), (13, true), (7, false)] {
        let mut next = rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let w = World::new();
        let (mut full, mut narrow) = (Full::new(), Narrow::new());
        narrow.pending_on = pending_on;
        let mut differed = 0;
        let mut narrowed = 0usize;
        for round in 0..600 {
            let at = w.next();
            for _ in 0..next() % 6 {
                let slot = (next() as usize) % SLOTS;
                w.write(slot, (next() % 4) as usize, next() % 3);
                if next() % 12 == 0 {
                    w.note_whole(slot * REC / PAGE, at);
                } else {
                    w.note(slot, at);
                }
            }
            let left: Vec<bool> = (0..SLOTS).map(|_| next() % 3 == 0).collect();
            let asked = |s: usize| !left[s];
            let a = full.pass(&w, &asked);
            let b = narrow.pass(&w, &asked);
            narrowed += narrow.partly.iter().flatten().count();
            if a != b {
                assert!(!pending_on, "seed {seed} round {round}: {a:?} vs {b:?}");
                differed += 1;
            }
        }
        assert!(narrowed > 0, "seed {seed}: never narrowed");
        if !pending_on {
            assert!(differed > 0, "broken on purpose and still the same");
        }
    }
}

/// One asking notes two 4 KiB pages one after the other and a pass runs between: the
/// whole-page pass reads both at once; with the switch the second reaches the host at the
/// next pass. Without the rechecks it never does (the test can tell).
#[test]
fn a_note_landing_during_the_pass_is_mirrored_one_pass_late() {
    for rechecks in [true, false] {
        let w = World::new();
        let (mut full, mut narrow) = (Full::new(), Narrow::new());
        narrow.rechecks = rechecks;
        let all = |_: usize| true;
        let (a, b) = (2 * KERNEL_PAGE / REC + 3, 5 * KERNEL_PAGE / REC + 9);
        let first = w.next();
        w.write(a, 0, 1);
        w.note(a, first);
        assert_eq!(full.pass(&w, &all), narrow.pass(&w, &all));
        let at = w.next();
        w.write(a, 1, 2);
        w.write(b, 2, 3);
        w.note(a, at);
        let f = full.pass(&w, &all);
        let n = narrow.pass(&w, &all);
        assert_eq!(f.iter().map(|m| m.0).collect::<Vec<_>>(), vec![a, b]);
        assert_eq!(n.iter().map(|m| m.0).collect::<Vec<_>>(), vec![a]);
        w.note(b, at);
        assert!(full.pass(&w, &all).is_empty());
        let late = narrow.pass(&w, &all);
        if rechecks {
            assert_eq!(late, vec![f[1].clone()]);
            assert_eq!(narrow.prints, full.prints);
        } else {
            assert!(late.is_empty());
            assert_ne!(
                narrow.prints, full.prints,
                "broken on purpose and still the same"
            );
        }
    }
}

/// A writer thread writes records and notes their 4 KiB pages one by one (yielding between
/// notes, so passes land between them) while passes run. Once it stops, two more passes:
/// every slot always asked holds the print of its record in both passes, and every slot
/// left to its draws whose print is not its record's is pending.
#[test]
fn concurrent_writes_are_all_mirrored() {
    for seed in [3u64, 5] {
        let w = World::new();
        let done = AtomicBool::new(false);
        let (mut full, mut narrow) = (Full::new(), Narrow::new());
        let asked = |s: usize| s % 7 != 0;
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut next = rng(seed * 0x2545_f491_4f6c_dd1d);
                for _ in 0..3000 {
                    let at = w.next();
                    let page = (next() as usize) % PAGES;
                    let slots: Vec<usize> = (0..1 + next() % 3)
                        .map(|_| page * PAGE / REC + (next() as usize) % (PAGE / REC))
                        .collect();
                    for &slot in &slots {
                        w.write(slot, (next() % 4) as usize, next());
                    }
                    for &slot in &slots {
                        w.note(slot, at);
                        std::thread::yield_now();
                    }
                }
                done.store(true, Relaxed);
            });
            while !done.load(Relaxed) {
                full.pass(&w, &asked);
                narrow.pass(&w, &asked);
            }
        });
        for _ in 0..2 {
            full.pass(&w, &asked);
            narrow.pass(&w, &asked);
        }
        let bytes = w.bytes(0..SLOTS);
        for slot in 0..SLOTS {
            let record = &bytes[slot * REC..(slot + 1) * REC];
            let current = |print: u64| !is_new(print, record);
            if asked(slot) {
                assert!(
                    current(full.prints[slot]),
                    "seed {seed}: slot {slot} lost by the whole-page pass"
                );
                assert!(
                    current(narrow.prints[slot]),
                    "seed {seed}: slot {slot} lost with the switch"
                );
            } else if !current(narrow.prints[slot]) {
                assert!(
                    narrow.pending[slot / 64] & (1 << (slot % 64)) != 0,
                    "seed {seed}: slot {slot} not pending"
                );
            }
        }
    }
}

#[test]
fn pending_slots_widen_only_the_pages_read() {
    let mut pending = vec![0u64; SLOTS.div_ceil(64)];
    // Slot 130 (4 KiB page 1 of page 0) and slot 2048 + 5 (page 1).
    for slot in [130usize, 2048 + 5] {
        pending[slot / 64] |= 1 << (slot % 64);
    }
    let mut ranges = vec![(START + 3 * KERNEL_PAGE, START + 4 * KERNEL_PAGE)];
    let mut all = |run: std::ops::Range<usize>, out: &mut Vec<u32>| {
        out.clear();
        out.extend(run.map(|s| s as u32));
    };
    assert_eq!(widen(&mut ranges, &pending, START, END, REC, &mut all), 1);
    assert_eq!(
        ranges,
        vec![
            (START + KERNEL_PAGE, START + 2 * KERNEL_PAGE),
            (START + 3 * KERNEL_PAGE, START + 4 * KERNEL_PAGE)
        ]
    );
    let mut ranges = vec![(START + 2 * KERNEL_PAGE, START + 3 * KERNEL_PAGE)];
    widen(&mut ranges, &pending, START, END, REC, &mut all);
    assert_eq!(ranges, vec![(START + KERNEL_PAGE, START + 3 * KERNEL_PAGE)]);
    // Left to its draws now: not read for it.
    let mut ranges = vec![(START + 2 * KERNEL_PAGE, START + 3 * KERNEL_PAGE)];
    widen(&mut ranges, &pending, START, END, REC, &mut |_, out| out.clear());
    assert_eq!(ranges, vec![(START + 2 * KERNEL_PAGE, START + 3 * KERNEL_PAGE)]);
}

#[test]
fn records_must_not_straddle_4k_pages() {
    if !on() {
        assert!(!fits(0x1000, 32));
        return;
    }
    assert!(fits(0x1000, 32));
    assert!(!fits(0x1010, 32));
    assert!(!fits(0x1000, 48));
}

/// `cargo test -p victory-gpu --lib descriptor::sync_4k -- --ignored --nocapture`: the CPU of
/// one pass over 259 changed pages (prison), whole against 4 KiB pages, two written each.
#[test]
#[ignore = "CPU microbenchmark"]
fn pass_cost() {
    let w = World::new();
    let all = |s: usize| s % 5 != 0;
    let (mut full, mut narrow) = (Full::new(), Narrow::new());
    let mut next = rng(99);
    let (mut t_full, mut t_narrow) = (0f64, 0f64);
    for round in 0..400 {
        let at = w.next();
        for p in 0..PAGES {
            for _ in 0..2 {
                let slot = p * PAGE / REC + (next() as usize) % (PAGE / REC);
                w.write(slot, 0, round);
                w.note(slot, at);
            }
        }
        let t = std::time::Instant::now();
        std::hint::black_box(full.pass(&w, &all));
        t_full += t.elapsed().as_secs_f64();
        let t = std::time::Instant::now();
        std::hint::black_box(narrow.pass(&w, &all));
        t_narrow += t.elapsed().as_secs_f64();
    }
    let per_page = |t: f64| t / 400.0 / PAGES as f64 * 1e6;
    eprintln!(
        "heap-sync model pass per changed page: whole {:.2} us, 4 KiB pages {:.2} us; x259 pages: {:.2} ms vs {:.2} ms",
        per_page(t_full),
        per_page(t_narrow),
        per_page(t_full) * 259.0 / 1000.0,
        per_page(t_narrow) * 259.0 / 1000.0
    );
}
