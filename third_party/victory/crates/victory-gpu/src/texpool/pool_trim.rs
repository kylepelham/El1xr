//! (El1xr, memcut) The pools' part of `VICTORY_HEAP_POOL_TRIM` and `VICTORY_HEAP_POOL_DRAIN`
//! (`crate::heap_trim`): empty blocks let go after standing idle, sparse blocks drained, and the
//! census of how full the blocks are.
//!
//! A block is let go only when every piece of it is back and rested ([`Pool::empty`]): a
//! placed resource holds its piece until it is released and its piece then rests until the
//! submissions begun before have finished, as for every block the pools let go already.

use std::sync::atomic::Ordering;

use super::{BLOCK, Pool};

/// A block drained this long without emptying stops draining ...
const DRAIN_MS: u64 = 30_000;
/// ... and is not drained again for this long.
const PINNED_MS: u64 = 120_000;
/// At most this many blocks of a pool drain at a time.
const MOST_DRAINING: usize = 8;
/// A block drains while its pieces hold at most this much of it.
const SPARSE: u64 = BLOCK / 4;
/// No block of a pool with fewer blocks than this drains.
const LEAST_BLOCKS: usize = 8;

/// What one pool's trim did: blocks let go (of them drained ones), blocks that began to drain,
/// drains that timed out.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Trimmed {
    pub(crate) released: u64,
    pub(crate) drained: u64,
    pub(crate) marked: u64,
    pub(crate) timed_out: u64,
}

/// How full a pool's blocks are: blocks, empty, held at most a quarter, held a quarter to
/// three quarters, held more, draining, and bytes free in blocks that are not empty.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Frag {
    pub(crate) blocks: u64,
    pub(crate) empty: u64,
    pub(crate) sparse: u64,
    pub(crate) half: u64,
    pub(crate) full: u64,
    pub(crate) draining: u64,
    pub(crate) holes: u64,
}

impl<B: Clone> Pool<B> {
    /// Bytes of `block` its pieces hold, resting ones included (not free).
    fn used_of(block: &super::Block<B>) -> u64 {
        BLOCK - block.free.0.values().sum::<u64>()
    }

    /// Frees the rested pieces (keeping `spares` empty blocks as usual), stamps when each block
    /// became empty, and lets go of the empty blocks past `reserve`: drained ones first, then
    /// those empty for `idle_ms`, longest empty first. With `drain`, sparse blocks stop being
    /// cut from until they empty ([`Pool::drain_tick`]). The blocks let go are returned, to be
    /// dropped outside the pool's lock.
    pub(super) fn idle_trim(
        &mut self,
        now: u64,
        finished: u64,
        spares: usize,
        idle_ms: u64,
        reserve: usize,
        drain: bool,
    ) -> (Vec<B>, Trimmed) {
        let mut done = Trimmed::default();
        let mut gone = self.reclaim(now, finished, spares);
        done.released += gone.len() as u64;
        let only_unused = self.only_unused();
        let mut empty: Vec<(bool, u64, usize)> = Vec::new();
        for (i, slot) in self.blocks.iter_mut().enumerate() {
            let Some(b) = slot.as_mut() else {
                continue;
            };
            if b.free.whole(BLOCK) && (!only_unused || b.used_to == 0) {
                if b.empty_since == 0 {
                    b.empty_since = now.max(1);
                }
                empty.push((b.drain != 0, b.empty_since, i));
            } else {
                b.empty_since = 0;
            }
        }
        // Drained first, then the longest empty.
        empty.sort_unstable_by_key(|&(drained, since, _)| (!drained, since));
        let mut excess = empty.len().saturating_sub(reserve);
        for (drained, since, i) in empty {
            if excess == 0 {
                break;
            }
            if !drained && now.saturating_sub(since) < idle_ms {
                continue;
            }
            if let Some(b) = self.blocks[i].take() {
                self.alive.fetch_sub(1, Ordering::Relaxed);
                gone.push(b.memory);
                done.released += 1;
                done.drained += u64::from(drained);
                excess -= 1;
            }
        }
        // A drained block kept as reserve is cut from again.
        for b in self.blocks.iter_mut().flatten() {
            if b.drain != 0 && b.free.whole(BLOCK) {
                b.drain = 0;
            }
        }
        if drain {
            let (marked, timed_out) = self.drain_tick(now);
            done.marked = marked;
            done.timed_out = timed_out;
        } else {
            for b in self.blocks.iter_mut().flatten() {
                b.drain = 0;
            }
        }
        (gone, done)
    }

    /// `VICTORY_HEAP_POOL_DRAIN`: up to [`MOST_DRAINING`] blocks holding at most [`SPARSE`]
    /// stop being cut from, sparsest first, so that the pieces in them go in time and the
    /// block empties; one that has not after [`DRAIN_MS`] is cut from again and left alone for
    /// [`PINNED_MS`]. Pools that cut only fresh memory let go of used blocks anyway: none
    /// drains there. Blocks begun to drain and drains timed out.
    pub(super) fn drain_tick(&mut self, now: u64) -> (u64, u64) {
        if self.only_unused() {
            return (0, 0);
        }
        let mut timed_out = 0;
        let mut draining = 0;
        for b in self.blocks.iter_mut().flatten() {
            if b.drain == 0 {
                continue;
            }
            if now.saturating_sub(b.drain) >= DRAIN_MS {
                b.drain = 0;
                b.pinned_until = now + PINNED_MS;
                timed_out += 1;
            } else {
                draining += 1;
            }
        }
        if self.blocks.iter().flatten().count() < LEAST_BLOCKS || draining >= MOST_DRAINING {
            return (0, timed_out);
        }
        let mut sparse: Vec<(u64, usize)> = self
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                let b = b.as_ref()?;
                let used = Self::used_of(b);
                (b.drain == 0 && b.pinned_until <= now && used > 0 && used <= SPARSE)
                    .then_some((used, i))
            })
            .collect();
        sparse.sort_unstable();
        let mut marked = 0;
        for (_, i) in sparse.into_iter().take(MOST_DRAINING - draining) {
            if let Some(b) = self.blocks[i].as_mut() {
                b.drain = now.max(1);
                marked += 1;
            }
        }
        (marked, timed_out)
    }

    /// How full the blocks are ([`Frag`]).
    pub(super) fn frag(&self) -> Frag {
        let mut f = Frag::default();
        for b in self.blocks.iter().flatten() {
            f.blocks += 1;
            f.draining += u64::from(b.drain != 0);
            let used = Self::used_of(b);
            if used == 0 {
                f.empty += 1;
                continue;
            }
            f.holes += BLOCK - used;
            if used <= BLOCK / 4 {
                f.sparse += 1;
            } else if used <= BLOCK / 4 * 3 {
                f.half += 1;
            } else {
                f.full += 1;
            }
        }
        f
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Piece, REST, SPARE_KEPT};
    use super::*;
    use std::sync::atomic::AtomicU64;

    const K64: u64 = 64 << 10;

    fn counter() -> impl FnMut() -> Option<u32> {
        let mut n = 0;
        move || {
            n += 1;
            Some(n)
        }
    }

    /// Six blocks, the first two each with a live piece and the rest emptied and rested.
    fn six(pool: &mut Pool<u32>) -> Vec<Piece> {
        let mut make = counter();
        let half = BLOCK / 2;
        let taken: Vec<Piece> = (0..12)
            .map(|_| pool.take(half, K64, 0, &mut make).unwrap().0)
            .collect();
        assert_eq!(pool.blocks(), 6);
        for p in &taken[4..] {
            pool.give(*p, 10);
        }
        assert!(pool.reclaim(10 + REST, 0, SPARE_KEPT).is_empty());
        assert_eq!(pool.empties(), 4);
        taken[..4].to_vec()
    }

    /// The trim waits for the idle time, keeps the reserve, and never lets go of a block a
    /// live piece holds (nor one whose piece rests).
    #[test]
    fn empty_blocks_go_after_the_idle_time_and_live_ones_never() {
        static ALIVE_HERE: AtomicU64 = AtomicU64::new(0);
        let mut pool: Pool<u32> = Pool::new(SPARE_KEPT, &ALIVE_HERE);
        let live = six(&mut pool);
        let t = 10 + REST;
        // First look: stamped, nothing idle long enough.
        let (gone, done) = pool.idle_trim(t, 0, SPARE_KEPT, 10_000, 1, false);
        assert!(gone.is_empty());
        assert_eq!(done.released, 0);
        // Idle long enough: all empty blocks past the reserve of one go.
        let (gone, done) = pool.idle_trim(t + 10_000, 0, SPARE_KEPT, 10_000, 1, false);
        assert_eq!((gone.len(), done.released), (3, 3));
        assert_eq!((pool.blocks(), pool.empties()), (3, 1));
        // The live pieces' blocks are still there, and still hold them.
        for p in &live {
            assert!(
                pool.blocks[p.block]
                    .as_ref()
                    .is_some_and(|b| !b.free.whole(BLOCK))
            );
        }
        // One live piece back but still resting: its block is not empty, it stays.
        pool.give(live[0], t + 10_000);
        let (gone, _) = pool.idle_trim(t + 10_000, 0, SPARE_KEPT, 0, 0, false);
        assert_eq!(
            gone.len(),
            1,
            "only the reserve block goes with a reserve of 0"
        );
        assert!(pool.blocks[live[0].block].is_some());
        assert_eq!(pool.blocks(), 2);
        assert_eq!(ALIVE_HERE.load(Ordering::Relaxed), 2);
    }

    /// After a trim, a burst makes blocks again and its pieces never overlap.
    #[test]
    fn blocks_come_back_under_a_burst() {
        static ALIVE_HERE: AtomicU64 = AtomicU64::new(0);
        let mut pool: Pool<u32> = Pool::new(SPARE_KEPT, &ALIVE_HERE);
        let _live = six(&mut pool);
        let t = 10 + REST;
        pool.idle_trim(t, 0, SPARE_KEPT, 0, 0, false);
        let (gone, _) = pool.idle_trim(t, 0, SPARE_KEPT, 0, 0, false);
        assert!(gone.is_empty());
        assert_eq!(pool.blocks(), 2);
        let mut make = {
            let mut n = 100;
            move || {
                n += 1;
                Some(n)
            }
        };
        let burst: Vec<(Piece, u32)> = (0..16)
            .map(|_| {
                pool.take(BLOCK / 4, K64, t, &mut make)
                    .map(|(p, m, _)| (p, m))
                    .unwrap()
            })
            .collect();
        assert_eq!(pool.blocks(), 6, "four blocks made again for the burst");
        for (i, (a, _)) in burst.iter().enumerate() {
            for (b, _) in &burst[i + 1..] {
                assert!(
                    a.block != b.block || a.start + a.len <= b.start || b.start + b.len <= a.start,
                    "pieces overlap: {a:?} {b:?}"
                );
            }
        }
        assert!(burst.iter().any(|&(_, m)| m > 100), "new memory given out");
    }

    /// Nine full blocks, then the first emptied and holding one small piece again (returned).
    fn first_sparse(pool: &mut Pool<u32>, make: &mut impl FnMut() -> Option<u32>) -> Piece {
        let half = BLOCK / 2;
        let first: Vec<Piece> = (0..2).map(|_| pool.take(half, K64, 0, &mut *make).unwrap().0).collect();
        for _ in 0..16 {
            pool.take(half, K64, 0, &mut *make).unwrap();
        }
        assert_eq!(pool.blocks(), 9);
        for p in first {
            pool.give(p, 0);
        }
        pool.reclaim(REST, 0, SPARE_KEPT);
        let small = pool.take(K64, K64, REST, &mut *make).unwrap().0;
        assert_eq!(small.block, 0);
        small
    }

    /// A draining block is not cut from; once its piece is back and rested it goes at once
    /// (no idle wait), and a live piece keeps it.
    #[test]
    fn a_draining_block_is_skipped_and_goes_once_empty() {
        static ALIVE_HERE: AtomicU64 = AtomicU64::new(0);
        let mut pool: Pool<u32> = Pool::new(SPARE_KEPT, &ALIVE_HERE);
        let mut make = counter();
        let small = first_sparse(&mut pool, &mut make);
        let t = REST;
        let (_, done) = pool.idle_trim(t, 0, SPARE_KEPT, 1_000_000, 0, true);
        assert_eq!(done.marked, 1, "the sparse block drains");
        assert!(pool.blocks[0].as_ref().unwrap().drain != 0);
        // A cut that would fit block 0 goes to a new block instead.
        let other = pool.take(K64, K64, t, &mut make).unwrap().0;
        assert_ne!(other.block, 0);
        // Its live piece keeps it.
        pool.idle_trim(t + 1, 0, SPARE_KEPT, 0, 0, true);
        assert!(pool.blocks[0].is_some());
        // Back and rested: it goes at once, idle time or not.
        pool.give(small, t + 2);
        let (_, done) = pool.idle_trim(t + 2 + REST, 0, SPARE_KEPT, 1_000_000, 0, true);
        assert_eq!(done.drained, 1);
        assert!(pool.blocks[0].is_none());
    }

    /// A drain that does not empty the block times out and the block is left alone.
    #[test]
    fn a_drain_times_out_and_pins_the_block() {
        static ALIVE_HERE: AtomicU64 = AtomicU64::new(0);
        let mut pool: Pool<u32> = Pool::new(SPARE_KEPT, &ALIVE_HERE);
        let mut make = counter();
        let _small = first_sparse(&mut pool, &mut make);
        assert_eq!(pool.drain_tick(1), (1, 0));
        assert_eq!(pool.drain_tick(1 + DRAIN_MS), (0, 1));
        assert_eq!(pool.blocks[0].as_ref().unwrap().drain, 0);
        assert_eq!(pool.drain_tick(2 + DRAIN_MS), (0, 0), "pinned");
        assert_eq!(pool.drain_tick(2 + DRAIN_MS + PINNED_MS), (1, 0));
    }

    #[test]
    fn frag_counts_blocks_by_how_full_they_are() {
        static ALIVE_HERE: AtomicU64 = AtomicU64::new(0);
        let mut pool: Pool<u32> = Pool::new(SPARE_KEPT, &ALIVE_HERE);
        let mut make = counter();
        let a = pool.take(K64, K64, 0, &mut make).unwrap().0;
        pool.take(BLOCK / 2, K64, 0, &mut make).unwrap();
        pool.take(BLOCK / 2 - K64, K64, 0, &mut make).unwrap();
        pool.take(BLOCK / 2, K64, 0, &mut make).unwrap();
        pool.give(a, 0);
        pool.reclaim(REST, 0, SPARE_KEPT);
        let f = pool.frag();
        assert_eq!(
            (f.blocks, f.empty, f.sparse, f.half, f.full),
            (2, 0, 0, 1, 1)
        );
        assert_eq!(f.holes, K64 + BLOCK / 2);
    }
}
