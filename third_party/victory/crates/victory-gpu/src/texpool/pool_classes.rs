//! (El1xr, memcut) `VICTORY_HEAP_POOL_CLASSES=1` (restart, off by default; #190): the texture
//! pool cuts a piece only from blocks of its size class ([`class_of`]: up to 256 KiB, up to
//! 4 MiB, larger), the fullest block with room first; an empty block takes any class. Without
//! it pieces of every size are cut first-fit from the lowest block with room, so a few small
//! long-lived pieces end up in most blocks and keep them committed after the large streamed ones
//! around them go (train_b5x: 101 texture blocks 44% held, 3.4 GB of holes).
//!
//! Also, always on and cheap, the measurement: every placed texture piece's size class and age
//! (`heap pool pieces:` every 30 s with `commit rest:`: cut so far, live, lifetimes of the pieces
//! given back, blocks at most a quarter held that an old piece pins) and, with
//! `VICTORY_HEAP_POOL_TRACE=<file>`, every cut and give-back written to a file that
//! [`replay`] plays back through the pool with classes off and on (`heap_pool_replay`, an
//! ignored test: `VICTORY_HEAP_POOL_REPLAY=<file>`).

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use super::{BLOCK, Block, Piece, Pool, Ripe, TEXTURES, lock};

/// Size classes: 1 up to [`SMALL`], 2 up to [`MID`], 3 larger.
const SMALL: u64 = 256 << 10;
const MID: u64 = 4 << 20;
const CLASSES: usize = 3;
const NAMES: [&str; CLASSES] = ["<=256K", "<=4M", ">4M"];
/// Lifetime buckets (ms, upper bounds) for pieces given back and live ones.
const AGES: [u64; 3] = [1_000, 10_000, 60_000];
/// A piece this old counts as long-lived.
const OLD_MS: u64 = 60_000;

/// The size class of a piece of `len` bytes.
pub(super) fn class_of(len: u64) -> u8 {
    if len <= SMALL {
        1
    } else if len <= MID {
        2
    } else {
        3
    }
}

/// Whether a piece of `class` may be cut from `block` (any block with classes off).
pub(super) fn fits<B>(block: &Block<B>, class: u8) -> bool {
    class == 0 || block.class == class || block.free.whole(BLOCK)
}

fn on() -> bool {
    victory_core::settings::get("VICTORY_HEAP_POOL_CLASSES").is_some_and(|v| v.trim() == "1")
}

/// Turns the texture pool's classes on once, as the switch says.
pub(super) fn configure() {
    static DONE: OnceLock<()> = OnceLock::new();
    DONE.get_or_init(|| {
        if on() {
            lock(&TEXTURES).classed = true;
            tracing::info!(
                "texture pool size classes (VICTORY_HEAP_POOL_CLASSES=1): pieces up to 256 KiB, up to 4 MiB and larger cut from blocks of their own, the fullest first"
            );
        }
    });
}

impl<B: Clone> Pool<B> {
    /// A piece of `len` bytes of `class` from a ripe block of that class with room, the
    /// fullest first, else from an empty ripe block (lowest first). Block index and start.
    pub(super) fn cut_classed(
        &mut self,
        len: u64,
        align: u64,
        ripe: Ripe,
        class: u8,
    ) -> Option<(usize, u64)> {
        let mut order: Vec<(bool, u64, usize)> = self
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                let b = b.as_ref()?;
                if b.drain != 0 || !ripe.is(b) || !fits(b, class) || b.free.1 < len {
                    return None;
                }
                let empty = b.free.whole(BLOCK);
                Some((empty, if empty { i as u64 } else { b.free.1 }, i))
            })
            .collect();
        // Partly used ones first, the least free first; then empty ones by place.
        order.sort_unstable();
        for (_, _, i) in order {
            let least = self.least(self.blocks[i].as_ref()?);
            if let Some(start) = self.blocks[i].as_mut()?.free.take(len, align, least) {
                return Some((i, start));
            }
        }
        None
    }

    /// Blocks holding pieces, by the class they were cut for (0: classes off).
    pub(super) fn class_blocks(&self) -> [u64; CLASSES + 1] {
        let mut n = [0; CLASSES + 1];
        for b in self.blocks.iter().flatten() {
            if !b.free.whole(BLOCK) {
                n[usize::from(b.class).min(CLASSES)] += 1;
            }
        }
        n
    }
}

/// The census of the texture pool's pieces.
struct Census {
    /// Live pieces: (block, start) -> (cut at ms, bytes).
    live: BTreeMap<(usize, u64), (u64, u64)>,
    /// Per class: pieces cut, bytes cut, given back by age bucket ([`AGES`] and older).
    cut: [(u64, u64); CLASSES],
    gone: [[u64; AGES.len() + 1]; CLASSES],
    trace: Option<std::io::BufWriter<std::fs::File>>,
}

static CENSUS: Mutex<Census> = Mutex::new(Census {
    live: BTreeMap::new(),
    cut: [(0, 0); CLASSES],
    gone: [[0; AGES.len() + 1]; CLASSES],
    trace: None,
});
static TRACE_OPENED: OnceLock<()> = OnceLock::new();
static TRACE_FAILED: AtomicU64 = AtomicU64::new(0);

fn census() -> std::sync::MutexGuard<'static, Census> {
    CENSUS.lock().unwrap_or_else(|e| e.into_inner())
}

fn age_bucket(age: u64) -> usize {
    AGES.iter().position(|&a| age < a).unwrap_or(AGES.len())
}

fn trace_id(piece: Piece) -> u64 {
    ((piece.block as u64) << 32) | (piece.start >> 12)
}

/// A texture piece cut at `at` (ms).
pub(super) fn note_cut(piece: Piece, align: u64, at: u64) {
    TRACE_OPENED.get_or_init(|| {
        if let Some(path) = victory_core::settings::get("VICTORY_HEAP_POOL_TRACE").filter(|p| !p.trim().is_empty()) {
            match std::fs::File::create(path.trim()) {
                Ok(f) => {
                    tracing::info!(path = %path.trim(), "texture pool trace (VICTORY_HEAP_POOL_TRACE)");
                    census().trace = Some(std::io::BufWriter::with_capacity(1 << 20, f));
                }
                Err(e) => tracing::warn!(error = %e, path = %path.trim(), "no texture pool trace"),
            }
        }
    });
    let c = usize::from(class_of(piece.len)) - 1;
    let mut s = census();
    s.cut[c].0 += 1;
    s.cut[c].1 += piece.len;
    s.live.insert((piece.block, piece.start), (at, piece.len));
    if let Some(w) = s.trace.as_mut()
        && writeln!(w, "c {at} {} {align} {}", piece.len, trace_id(piece)).is_err()
    {
        TRACE_FAILED.fetch_add(1, Relaxed);
    }
}

/// A texture piece given back at `at` (ms).
pub(super) fn note_give(piece: Piece, at: u64) {
    let mut s = census();
    if let Some((born, len)) = s.live.remove(&(piece.block, piece.start)) {
        let c = usize::from(class_of(len)) - 1;
        s.gone[c][age_bucket(at.saturating_sub(born))] += 1;
    }
    if let Some(w) = s.trace.as_mut()
        && writeln!(w, "g {at} {}", trace_id(piece)).is_err()
    {
        TRACE_FAILED.fetch_add(1, Relaxed);
    }
}

/// What the census says now (`at` ms): per class live pieces and MB by age, and the blocks.
fn census_line(at: u64) -> String {
    let classed = lock(&TEXTURES).class_blocks();
    let mut s = census();
    if let Some(w) = s.trace.as_mut() {
        let _ = w.flush();
    }
    let mb = |v: u64| v >> 20;
    let mut live = [[(0u64, 0u64); AGES.len() + 1]; CLASSES];
    // Per block: bytes held, the oldest piece's age, and whether a young piece is there too.
    let mut blocks: HashMap<usize, (u64, u64, bool)> = HashMap::new();
    for (&(block, _), &(born, len)) in &s.live {
        let age = at.saturating_sub(born);
        let c = usize::from(class_of(len)) - 1;
        let b = &mut live[c][age_bucket(age)];
        b.0 += 1;
        b.1 += len;
        let e = blocks.entry(block).or_insert((0, 0, false));
        e.0 += len;
        e.1 = e.1.max(age);
        e.2 |= age < OLD_MS;
    }
    let sparse = blocks.values().filter(|b| b.0 <= BLOCK / 4).count();
    let pinned_old = blocks
        .values()
        .filter(|b| b.0 <= BLOCK / 4 && b.1 >= OLD_MS)
        .count();
    let mixed = blocks.values().filter(|b| b.1 >= OLD_MS && b.2).count();
    let each = (0..CLASSES)
        .map(|c| {
            let ages = live[c].iter().map(|&(n, b)| format!("{n}/{}", mb(b))).collect::<Vec<_>>().join(" ");
            let gone = s.gone[c].iter().map(u64::to_string).collect::<Vec<_>>().join(" ");
            format!(
                "{} cut {} ({} MB), live by age <1s/1-10s/10-60s/>60s n/MB {ages}, given back by age {gone}",
                NAMES[c],
                s.cut[c].0,
                mb(s.cut[c].1),
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    format!(
        "{each}; blocks with pieces {} (at most a quarter held {sparse}, of them pinned by a piece over 60 s {pinned_old}; \
         holding old and young pieces {mixed}); by class none/<=256K/<=4M/>4M {:?}; trace write errors {}",
        blocks.len(),
        classed,
        TRACE_FAILED.load(Relaxed),
    )
}

/// The census line, with `commit rest:`.
pub(crate) fn log() {
    tracing::info!("heap pool pieces: {}", census_line(super::now()));
}

#[cfg(test)]
/// One trace record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Op {
    Cut {
        at: u64,
        len: u64,
        align: u64,
        id: u64,
    },
    Give {
        at: u64,
        id: u64,
    },
}

#[cfg(test)]
/// The records of a trace file's text; lines that do not parse are left out.
pub(crate) fn parse(text: &str) -> Vec<Op> {
    text.lines()
        .filter_map(|l| {
            let mut w = l.split_ascii_whitespace();
            match w.next()? {
                "c" => Some(Op::Cut {
                    at: w.next()?.parse().ok()?,
                    len: w.next()?.parse().ok()?,
                    align: w.next()?.parse().ok()?,
                    id: w.next()?.parse().ok()?,
                }),
                "g" => Some(Op::Give {
                    at: w.next()?.parse().ok()?,
                    id: w.next()?.parse().ok()?,
                }),
                _ => None,
            }
        })
        .collect()
}

#[cfg(test)]
/// What a replay needed: blocks holding pieces at most, on average over time, at the end, and
/// blocks made.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Replay {
    pub(crate) peak: u64,
    pub(crate) mean: f64,
    pub(crate) end: u64,
    pub(crate) made: u64,
}

#[cfg(test)]
/// Plays `ops` back through a texture pool, classes off or on.
pub(crate) fn replay(ops: &[Op], classed: bool) -> Replay {
    static ALIVE: AtomicU64 = AtomicU64::new(0);
    let mut pool: Pool<u32> = Pool::new(super::SPARE_KEPT, &ALIVE);
    pool.classed = classed;
    let mut pieces: HashMap<u64, Piece> = HashMap::new();
    let mut made = 0u64;
    let mut r = Replay::default();
    let (mut last, mut area, mut first) = (0u64, 0f64, None);
    let mut holding = 0u64;
    let mut sampled = 0u64;
    for op in ops {
        let at = match *op {
            Op::Cut { at, .. } | Op::Give { at, .. } => at,
        };
        let first_at = *first.get_or_insert(at);
        area += holding as f64 * at.saturating_sub(last.max(first_at)) as f64;
        last = at;
        match *op {
            Op::Cut { len, align, id, .. } => {
                let taken = pool.take(len, align.max(1), at, || {
                    made += 1;
                    Some(made as u32)
                });
                if let Some((p, _, _)) = taken {
                    pieces.insert(id, p);
                }
            }
            Op::Give { id, .. } => {
                if let Some(p) = pieces.remove(&id) {
                    pool.give(p, at);
                }
            }
        }
        // Sampled every 100 ms of the trace's time, and at the end.
        if at >= sampled + 100 || std::ptr::eq(op, ops.last().unwrap_or(op)) {
            sampled = at;
            pool.reclaim(at, 0, super::SPARE_KEPT);
            holding = pool.class_blocks().iter().sum();
            r.peak = r.peak.max(holding);
        }
    }
    r.end = holding;
    r.made = made;
    let span = last.saturating_sub(first.unwrap_or(0)).max(1);
    r.mean = area / span as f64;
    r
}

#[cfg(test)]
/// A made-up mix: per class (share of cuts %, size range bytes, share living for good %, short
/// lifetime range ms).
pub(crate) type Mix = [(u64, (u64, u64), u64, (u64, u64)); 3];

/// A made-up mix with long-lived pieces in every class.
#[cfg(test)]
pub(crate) const EVERY_CLASS: Mix = [
    (80, (8 << 10, 256 << 10), 22, (2_000, 40_000)),
    (18, (256 << 10, 4 << 20), 12, (2_000, 40_000)),
    (2, (4 << 20, 16 << 20), 4, (2_000, 40_000)),
];

/// A made-up streaming mix (no log holds the real one): `secs` seconds of `rate` cuts a second.
/// Deterministic.
#[cfg(test)]
pub(crate) fn synthetic_mix(secs: u64, rate: u64, seed: u64, mix: &Mix) -> Vec<Op> {
    #[allow(non_snake_case)]
    let MIX = *mix;
    let mut x = seed | 1;
    let mut rnd = move |n: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x % n.max(1)
    };
    let mut events: Vec<(u64, u8, Op)> = Vec::new();
    let total = secs * rate;
    for id in 0..total {
        let at = id * 1000 / rate;
        let roll = rnd(100);
        let (_, (lo, hi), keep, (slo, shi)) = if roll < MIX[0].0 {
            MIX[0]
        } else if roll < MIX[0].0 + MIX[1].0 {
            MIX[1]
        } else {
            MIX[2]
        };
        let len =
            (lo + rnd(hi - lo)).next_multiple_of(if lo < (64 << 10) { 4 << 10 } else { 64 << 10 });
        let align = if len <= (64 << 10) { 4 << 10 } else { 64 << 10 };
        events.push((at, 0, Op::Cut { at, len, align, id }));
        if rnd(100) >= keep {
            let gone = at + slo + rnd(shi - slo);
            events.push((gone, 1, Op::Give { at: gone, id }));
        }
    }
    events.sort_by_key(|&(at, kind, _)| (at, kind));
    events.into_iter().map(|(_, _, op)| op).collect()
}

#[cfg(test)]
mod tests {
    use super::super::REST;
    use super::*;

    const K64: u64 = 64 << 10;

    fn maker() -> impl FnMut() -> Option<u32> {
        let mut n = 0;
        move || {
            n += 1;
            Some(n)
        }
    }

    #[test]
    fn classes_by_size() {
        assert_eq!(class_of(4 << 10), 1);
        assert_eq!(class_of(SMALL), 1);
        assert_eq!(class_of(SMALL + 1), 2);
        assert_eq!(class_of(MID), 2);
        assert_eq!(class_of(MID + 1), 3);
        // A 2560x1440 RGBA8 target (14 MiB) is large.
        assert_eq!(class_of(2560 * 1440 * 4), 3);
    }

    /// Pieces of different classes never share a block; pieces never overlap; every piece
    /// starts at its alignment.
    #[test]
    fn classes_keep_their_own_blocks_aligned_and_apart() {
        static ALIVE: AtomicU64 = AtomicU64::new(0);
        let mut pool: Pool<u32> = Pool::new(super::super::SPARE_KEPT, &ALIVE);
        pool.classed = true;
        let mut make = maker();
        let sizes = [
            4 << 10,
            64 << 10,
            200 << 10,
            1 << 20,
            3 << 20,
            6 << 20,
            12 << 20,
            36 << 10,
        ];
        let mut taken = Vec::new();
        for i in 0..200 {
            let len: u64 = sizes[i % sizes.len()];
            let align = if len < K64 { 4 << 10 } else { K64 };
            let (p, _, _) = pool.take(len, align, 0, &mut make).unwrap();
            assert_eq!(p.start % align, 0, "aligned");
            assert!(p.start + p.len <= BLOCK);
            taken.push(p);
        }
        for (i, a) in taken.iter().enumerate() {
            for b in &taken[i + 1..] {
                if a.block == b.block {
                    assert!(
                        a.start + a.len <= b.start || b.start + b.len <= a.start,
                        "overlap {a:?} {b:?}"
                    );
                    assert_eq!(class_of(a.len), class_of(b.len), "one class a block");
                }
            }
        }
        for p in &taken {
            assert_eq!(
                pool.blocks[p.block].as_ref().unwrap().class,
                class_of(p.len)
            );
        }
    }

    /// The fullest block of the class with room is cut first; an emptied block takes another
    /// class; a draining block is skipped.
    #[test]
    fn the_fullest_block_of_the_class_goes_first_and_an_empty_one_takes_any() {
        static ALIVE: AtomicU64 = AtomicU64::new(0);
        let mut pool: Pool<u32> = Pool::new(super::super::SPARE_KEPT, &ALIVE);
        pool.classed = true;
        let mut make = maker();
        // Two blocks of mid pieces: block 0 nearly full, block 1 a quarter full.
        let mid = 4 << 20;
        let a: Vec<Piece> = (0..16)
            .map(|_| pool.take(mid, K64, 0, &mut make).unwrap().0)
            .collect();
        let b: Vec<Piece> = (0..16)
            .map(|_| pool.take(mid, K64, 0, &mut make).unwrap().0)
            .collect();
        assert!(a.iter().all(|p| p.block == 0) && b.iter().all(|p| p.block == 1));
        for p in &a[..2] {
            pool.give(*p, 0);
        }
        for p in &b[..12] {
            pool.give(*p, 0);
        }
        pool.reclaim(REST, 0, super::super::SPARE_KEPT);
        let next = pool.take(mid, K64, REST, &mut make).unwrap().0;
        assert_eq!(next.block, 0, "the fuller block first");
        // Block 1 emptied: a small piece may take it.
        for p in &b[12..] {
            pool.give(*p, REST);
        }
        pool.reclaim(2 * REST, 0, super::super::SPARE_KEPT);
        let small = pool.take(8 << 10, 4 << 10, 2 * REST, &mut make).unwrap().0;
        assert_eq!(small.block, 1, "an empty block takes any class");
        assert_eq!(pool.blocks[1].as_ref().unwrap().class, 1);
        // A draining small block is skipped.
        pool.blocks[1].as_mut().unwrap().drain = 1;
        let other = pool.take(8 << 10, 4 << 10, 2 * REST, &mut make).unwrap().0;
        assert_ne!(other.block, 1);
    }

    #[test]
    fn free_bytes_follow_takes_and_gives() {
        let mut r = super::super::Ranges::new(BLOCK);
        let a = r.take(K64, K64, 0).unwrap();
        let b = r.take(3 * K64, K64, 0).unwrap();
        assert_eq!(r.1, BLOCK - 4 * K64);
        r.give(a, K64);
        r.give(b, 3 * K64);
        assert_eq!(r.1, BLOCK);
        assert!(r.whole(BLOCK));
    }

    #[test]
    fn a_trace_parses_and_replays() {
        let ops = parse("c 0 65536 65536 1\nc 5 131072 65536 2\nnoise\ng 10 1\ng 20 2\n");
        assert_eq!(ops.len(), 4);
        assert_eq!(ops[2], Op::Give { at: 10, id: 1 });
        for classed in [false, true] {
            let r = replay(&ops, classed);
            assert_eq!(r.peak, 1);
            assert_eq!(r.made, 1);
        }
    }

    /// When the long-lived pieces are of one size class, classes need far fewer blocks holding
    /// pieces once the short-lived ones have gone (`heap_pool_mixes`: with long-lived pieces
    /// in every class they do not help).
    #[test]
    fn on_the_made_up_mix_classes_need_fewer_blocks() {
        let mix: Mix = [
            (80, (8 << 10, 256 << 10), 25, (2_000, 40_000)),
            (18, (256 << 10, 4 << 20), 0, (2_000, 40_000)),
            (2, (4 << 20, 16 << 20), 0, (2_000, 40_000)),
        ];
        let mut ops = synthetic_mix(40, 500, 7, &mix);
        // Then a minute with no new pieces: what stays is what the long-lived ones pin.
        let end = ops.iter().map(|o| match *o {
            Op::Cut { at, .. } | Op::Give { at, .. } => at,
        });
        let last = end.max().unwrap_or(0);
        ops.push(Op::Give {
            at: last + 60_000,
            id: u64::MAX,
        });
        let plain = replay(&ops, false);
        let classed = replay(&ops, true);
        eprintln!("made-up mix: plain {plain:?}, classes {classed:?}");
        assert!(
            classed.end < plain.end,
            "plain {plain:?} classes {classed:?}"
        );
    }

    /// Several made-up mixes, for the hand-in's spread (prints only).
    #[test]
    #[ignore = "a measurement, not a check"]
    fn heap_pool_mixes() {
        let mixes: [(&str, Mix); 4] = [
            ("long-lived in every class", EVERY_CLASS),
            ("fewer long-lived", [
                (80, (8 << 10, 256 << 10), 8, (2_000, 40_000)),
                (18, (256 << 10, 4 << 20), 8, (2_000, 40_000)),
                (2, (4 << 20, 16 << 20), 4, (2_000, 40_000)),
            ]),
            ("more large", [
                (60, (8 << 10, 256 << 10), 22, (2_000, 40_000)),
                (30, (256 << 10, 4 << 20), 12, (2_000, 40_000)),
                (10, (4 << 20, 16 << 20), 4, (2_000, 40_000)),
            ]),
            ("long-lived only small", [
                (80, (8 << 10, 256 << 10), 25, (2_000, 40_000)),
                (18, (256 << 10, 4 << 20), 0, (2_000, 40_000)),
                (2, (4 << 20, 16 << 20), 0, (2_000, 40_000)),
            ]),
        ];
        for (name, mix) in mixes {
            for seed in [7] {
                let mut ops = synthetic_mix(100, 1000, seed, &mix);
                let last = ops.iter().map(|o| match *o {
                    Op::Cut { at, .. } | Op::Give { at, .. } => at,
                }).max().unwrap_or(0);
                ops.push(Op::Give { at: last + 60_000, id: u64::MAX });
                let held: u64 = {
                    let mut live = HashMap::new();
                    for o in &ops {
                        match *o {
                            Op::Cut { len, id, .. } => { live.insert(id, len); }
                            Op::Give { id, .. } => { live.remove(&id); }
                        }
                    }
                    live.values().sum()
                };
                let plain = replay(&ops, false);
                let classed = replay(&ops, true);
                eprintln!("{name} seed {seed}: held at the end {} MB; plain peak {} end {} mean {:.0}; classes peak {} end {} mean {:.0}",
                    held >> 20, plain.peak, plain.end, plain.mean, classed.peak, classed.end, classed.mean);
            }
        }
    }

    /// `VICTORY_HEAP_POOL_REPLAY=<trace>`: a real trace, classes off and on.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn heap_pool_replay() {
        let Some(path) = std::env::var_os("VICTORY_HEAP_POOL_REPLAY") else {
            return;
        };
        let ops = parse(&std::fs::read_to_string(path).unwrap());
        let plain = replay(&ops, false);
        let classed = replay(&ops, true);
        eprintln!(
            "{} records: plain {plain:?}, classes {classed:?}",
            ops.len()
        );
    }
}
