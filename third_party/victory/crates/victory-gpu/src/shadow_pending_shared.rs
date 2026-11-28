//! (feedcard, #88) `VICTORY_PENDING_SHARED=1` (Live; off by default): read-only
//! looks at a host copy's pending shader-write ranges (`Shadow::pending`) take
//! its lock shared instead of exclusive.
//!
//! Why: a wide flush cuts a large host copy (such as the 174 MB world heap,
//! ~6,154 chunks of 1 MiB per frame) across up to 17 threads at once. Whenever
//! shaders have pending writes on that copy (`has_pending == true`), every
//! chunk's `Shadow::update_inner` reads `self.pending.overlapping(from, to)`
//! before calling `update_free` — plus `stale_under_writes`,
//! `merge_under_writes`, and `has_lazy_resync_under_writes` are also read-only.
//! Under a plain `Mutex`, all 17 threads serialized on that one lock even though
//! no writer mutates `pending` during a chunk pass.
//!
//! Exact sibling of `VICTORY_COPIED_SHARED=1` (batch 5J KEEP): the lock is now
//! a reader-writer lock (`PendingLock`). Mutations (`Shadow::writing` insert,
//! `Shadow::copy_back_done` retain) still take it exclusive (`lock()`);
//! read-only looks (`look()`) take it shared with the switch on and exclusive
//! with it off, so off matches the old lock. Not in the cache key.

use std::ops::Deref;
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

use super::pending::Pending;

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_PENDING_SHARED");

#[cfg(test)]
thread_local! {
    static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Live: read at each look.
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED.with(std::cell::Cell::get) {
        return forced;
    }
    ON.get_bool()
}

/// A copy's pending shader-write ranges behind a reader-writer lock.
#[derive(Default)]
pub(super) struct PendingLock(RwLock<Pending>);

/// A look's hold on `Pending`: shared with the switch, exclusive without it.
pub(super) enum Looked<'a> {
    Shared(RwLockReadGuard<'a, Pending>),
    Alone(RwLockWriteGuard<'a, Pending>),
}

impl Deref for Looked<'_> {
    type Target = Pending;
    fn deref(&self) -> &Pending {
        match self {
            Looked::Shared(g) => g,
            Looked::Alone(g) => g,
        }
    }
}

impl PendingLock {
    /// Exclusive lock for mutations (`writing`, `copy_back_done`).
    pub(super) fn lock(&self) -> std::sync::LockResult<RwLockWriteGuard<'_, Pending>> {
        self.0.write()
    }

    /// Read-only look: shared with `VICTORY_PENDING_SHARED=1`, exclusive off.
    pub(super) fn look(&self) -> Looked<'_> {
        if on() {
            Looked::Shared(self.0.read().unwrap_or_else(|e| e.into_inner()))
        } else {
            Looked::Alone(self.0.write().unwrap_or_else(|e| e.into_inner()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live(
            "VICTORY_PENDING_SHARED",
            "1",
            || ON.get_bool(),
            false,
            true,
        );
    }

    #[test]
    fn looks_see_what_writes_inserted_and_share_with_the_switch() {
        let p = PendingLock::default();
        p.lock().unwrap().insert((0x1000, 0x3000));
        p.lock().unwrap().insert((0x8000, 0x9000));

        FORCED.with(|c| c.set(Some(false)));
        let off = p.look();
        assert!(matches!(off, Looked::Alone(_)));
        let got_off: Vec<_> = off.overlapping(0x2000, 0x8500).collect();
        drop(off);

        FORCED.with(|c| c.set(Some(true)));
        let a = p.look();
        let b = p.look();
        assert!(matches!(a, Looked::Shared(_)));
        assert!(matches!(b, Looked::Shared(_)));
        let got_a: Vec<_> = a.overlapping(0x2000, 0x8500).collect();
        let got_b: Vec<_> = b.overlapping(0x2000, 0x8500).collect();
        assert!(p.0.try_write().is_err(), "no writer beside shared looks");
        drop((a, b));
        FORCED.with(|c| c.set(None));

        assert_eq!(got_off, vec![(0x1000, 0x3000), (0x8000, 0x9000)]);
        assert_eq!(got_a, got_off);
        assert_eq!(got_b, got_off);
    }

    /// Randomized identity test: with shared looks on and off, every overlapping query over
    /// a sequence of inserts, queries, and retains produces identical sorted ranges.
    #[test]
    fn shared_and_exclusive_looks_match_over_random_ops() {
        let mut seed = 0x5eed_cafe_1234_u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let p = PendingLock::default();
        for _ in 0..400 {
            match next() % 5 {
                0 | 1 => {
                    let a = ((next() as usize) % (64 << 20)) & !0xff;
                    let len = 256 + ((next() as usize) % (256 << 10));
                    p.lock().unwrap().insert((a, a + len));
                }
                2 => {
                    let cutoff = (next() as usize) % (64 << 20);
                    p.lock().unwrap().retain(|&(a, _)| a >= cutoff);
                }
                _ => {
                    let a = ((next() as usize) % (64 << 20)) & !0xfff;
                    let b = a + (1 << 20);
                    FORCED.with(|c| c.set(Some(false)));
                    let off: Vec<_> = p.look().overlapping(a, b).collect();
                    FORCED.with(|c| c.set(Some(true)));
                    let on: Vec<_> = p.look().overlapping(a, b).collect();
                    FORCED.with(|c| c.set(None));
                    assert_eq!(off, on);
                }
            }
        }
    }

    /// (#88) Sizes `VICTORY_PENDING_SHARED`: 16 threads query `overlapping` across 174 chunks
    /// of a 174 MiB buffer holding 128 pending shader-write ranges (modeling the world heap's
    /// wide flush), alternated exclusive (`shared=false`) vs shared (`shared=true`).
    /// Run with `cargo test --release -p victory-gpu --lib bench_pending_shared -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_pending_shared() {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        const CHUNKS: usize = 174;
        const CHUNK: usize = 1 << 20;
        const THREADS: usize = 16;
        const ROUNDS: usize = 400;
        let p = PendingLock::default();
        let mut seed = 0x1234_5678_9abc_def0_u64;
        for _ in 0..128 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let a = ((seed as usize) % (CHUNKS * CHUNK)) & !0xff;
            let len = 4096 + ((seed as usize >> 16) % (64 << 10));
            p.lock().unwrap().insert((a, a + len));
        }
        for shared in [false, true, false, true] {
            let spent = AtomicU64::new(0);
            let sink = AtomicU64::new(0);
            let wall = std::time::Instant::now();
            std::thread::scope(|sc| {
                for t in 0..THREADS {
                    let (p, spent, sink) = (&p, &spent, &sink);
                    sc.spawn(move || {
                        FORCED.with(|c| c.set(Some(shared)));
                        let mut hits = 0u64;
                        let mut ns = 0u64;
                        for _ in 0..ROUNDS {
                            for i in (t..CHUNKS).step_by(THREADS) {
                                let from = i * CHUNK;
                                let to = from + CHUNK;
                                let at = std::time::Instant::now();
                                let count = p.look().overlapping(from, to).count() as u64;
                                ns += at.elapsed().as_nanos() as u64;
                                hits += count;
                            }
                        }
                        FORCED.with(|c| c.set(None));
                        spent.fetch_add(ns, Relaxed);
                        sink.fetch_add(hits, Relaxed);
                    });
                }
            });
            let queries = (CHUNKS * ROUNDS) as f64;
            println!(
                "pending overlapping on {THREADS} threads, shared={shared}: {:.3} us/query (all threads), \
                 wall {:.2} ms for {queries:.0} queries (hits={})",
                spent.into_inner() as f64 / 1e3 / queries,
                wall.elapsed().as_secs_f64() * 1e3,
                sink.into_inner(),
            );
        }
    }
}
