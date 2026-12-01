//! `VICTORY_HEAP_SYNC_4K` against the whole-page pass, on a model heap: the same journal
//! stamps (4 KiB, whole page, page), the same pure parts as the pass (`pick`, `poll`,
//! `batch_reads`) and the prints `HostHeap::mirror_copied_page` keeps.

use super::*;
use crate::descriptor::host::sync_4k_prints::{is_new, print_of};
use crate::watch::heap_4k::{Part4k, pick};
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
    /// The whole-page pass on this model's state, as `sync_heaps` runs it with the switch
    /// turned off live: pages last taken in part first made changed again (`drop_partly`).
    fn pass_off(&mut self, w: &World, asked: &dyn Fn(usize) -> bool, drop: bool) -> Mirrored {
        if drop {
            for p in 0..PAGES {
                if self.partly[p].take().is_some() {
                    self.seen[p] = None;
                }
            }
        }
        let mut out = Vec::new();
        for p in 0..PAGES {
            let stamp = w.page[p].load(Acquire);
            if stamp == 0 || self.seen[p].is_some_and(|l| l >= stamp) {
                continue;
            }
            self.seen[p] = Some(stamp);
            let slots = p * PAGE / REC..(p + 1) * PAGE / REC;
            let bytes = w.bytes(slots.clone());
            let list: Vec<u32> = slots.clone().filter(|&s| asked(s)).map(|s| s as u32).collect();
            compare(&mut self.prints, &bytes, slots, &list, &mut out);
        }
        out.sort();
        out
    }

    /// The switch turned on live (`sync_4k::begin`): every slot pending.
    fn turn_on(&mut self, all_pending: bool) {
        self.pending.fill(if all_pending { u64::MAX } else { 0 });
    }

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
        let mut out = Vec::new();
        let (mut cand, mut run, mut list) = (Vec::new(), Vec::new(), Vec::new());
        let (mut batch, mut batch_asked) = (Vec::new(), Vec::new());
        let mut parts: Vec<(usize, usize, Vec<u32>)> = Vec::new();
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
            if mask == 0 {
                continue;
            }
            if !self.pending_on {
                self.pending.fill(0);
            }
            list.clear();
            let page = START / PAGE + p;
            poll(
                &mut self.pending,
                &mut cand,
                page,
                mask,
                START,
                END,
                REC,
                SLOTS,
                &mut |r, o| {
                    o.clear();
                    o.extend(r.filter(|&s| asked(s)).map(|s| s as u32));
                },
                &mut run,
                &mut list,
            );
            let (lo, hi) = ((page * PAGE).max(START), ((page + 1) * PAGE).min(END));
            let mut take = |b: &mut Vec<(usize, usize, usize, usize)>, ba: &mut Vec<u32>| {
                for &(from, to, a, z) in b.iter() {
                    parts.push((from, to, ba[a..z].to_vec()));
                }
                b.clear();
                ba.clear();
            };
            batch_reads(&list, START, REC, lo, hi, &mut batch, &mut batch_asked, &mut take);
        }
        let mut take = |b: &mut Vec<(usize, usize, usize, usize)>, ba: &mut Vec<u32>| {
            for &(from, to, a, z) in b.iter() {
                parts.push((from, to, ba[a..z].to_vec()));
            }
            b.clear();
            ba.clear();
        };
        take(&mut batch, &mut batch_asked);
        for (from, to, list) in parts {
            let slots = (from - START) / REC..(to - START) / REC;
            assert!(list.iter().all(|&s| slots.contains(&(s as usize))), "a part misses its slots");
            let bytes = w.bytes(slots.clone());
            compare(&mut self.prints, &bytes, slots, &list, &mut out);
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

/// The switch turned on and off live every few passes: every record the whole-page pass
/// mirrors, the host holds by the same pass. Broken on purpose (no slot pending when it
/// turns on): records are missed.
#[test]
fn turned_on_and_off_live_the_same_records() {
    for (seed, all_pending) in [(5u64, true), (9, true), (5, false)] {
        let mut next = rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let w = World::new();
        let (mut full, mut mixed) = (Full::new(), Narrow::new());
        let (mut on, mut differed, mut flips) = (false, 0, 0);
        for round in 0..900 {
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
            if next() % 7 == 0 {
                on = !on;
                flips += 1;
                if on {
                    mixed.turn_on(all_pending);
                }
            }
            let left: Vec<bool> = (0..SLOTS).map(|_| next() % 3 == 0).collect();
            let asked = |s: usize| !left[s];
            let a = full.pass(&w, &asked);
            if on {
                mixed.pass(&w, &asked);
            } else {
                mixed.pass_off(&w, &asked, true);
            }
            // Every record the whole-page pass mirrored, the host holds (mirrored now or
            // earlier: re-reading a page taken in part may mirror a record before it would).
            let missed: Vec<usize> = a
                .iter()
                .filter(|(slot, record)| mixed.prints[*slot] != print_of(record))
                .map(|m| m.0)
                .collect();
            if !missed.is_empty() {
                assert!(!all_pending, "seed {seed} round {round} on={on}: missed {missed:?}");
                differed += 1;
            }
        }
        assert!(flips > 50);
        if !all_pending {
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

/// Written 4 KiB page 3 of page 0 and pending slots 130 (4 KiB page 1) and 2048 + 5 (page 1):
/// the page-0 poll looks at 4 KiB page 3's slots and slot 130 only, asks each once, and the
/// reads cover the 4 KiB pages of the slots asked; a slot left stays pending.
#[test]
fn a_poll_looks_at_written_and_pending_slots_once() {
    let mut pending = vec![0u64; SLOTS.div_ceil(64)];
    for slot in [130usize, 2048 + 5] {
        pending[slot / 64] |= 1 << (slot % 64);
    }
    let (mut cand, mut run, mut out) = (Vec::new(), Vec::new(), Vec::new());
    let mut seen: Vec<usize> = Vec::new();
    let (looked, for_pending) = poll(
        &mut pending,
        &mut cand,
        START / PAGE,
        1 << 3,
        START,
        END,
        REC,
        SLOTS,
        &mut |r, o| {
            seen.extend(r.clone());
            o.clear();
            // Slot 400 (in 4 KiB page 3) is left to its draws.
            o.extend(r.filter(|&s| s != 400).map(|s| s as u32));
        },
        &mut run,
        &mut out,
    );
    let mut want: Vec<usize> = (384..512).collect();
    want.insert(0, 130);
    assert_eq!(seen, want);
    assert_eq!((looked, for_pending), (129, 1));
    assert_eq!(out.len(), 128);
    assert!(pending[400 / 64] & (1 << (400 % 64)) != 0, "left slot not pending");
    assert!(pending[130 / 64] & (1 << (130 % 64)) == 0, "asked slot still pending");
    assert!(pending[(2048 + 5) / 64] & (1 << 5) != 0, "another page's slot touched");
    let (mut batch, mut batch_asked) = (Vec::new(), Vec::new());
    let mut flushed = Vec::new();
    batch_reads(&out, START, REC, START, START + PAGE, &mut batch, &mut batch_asked, &mut |b, ba| {
        flushed.extend(b.drain(..).map(|(f, t, a, z)| (f, t, ba[a..z].len())));
        ba.clear();
    });
    flushed.extend(batch.drain(..).map(|(f, t, a, z)| (f, t, batch_asked[a..z].len())));
    assert_eq!(
        flushed,
        vec![
            (START + KERNEL_PAGE, START + 2 * KERNEL_PAGE, 1),
            (START + 3 * KERNEL_PAGE, START + 4 * KERNEL_PAGE, 127)
        ]
    );
    // Nothing asked: nothing read.
    let mut none = 0;
    batch_reads(&[], START, REC, START, START + PAGE, &mut batch, &mut batch_asked, &mut |_, _| none += 1);
    assert!(batch.is_empty() && none == 0);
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
