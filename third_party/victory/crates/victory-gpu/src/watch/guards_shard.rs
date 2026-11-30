//! 64-stripe address-sharded guard locks (`VICTORY_GUARDS_SHARD=1`, default off).
//!
//! Port of `trustno1-coder/VIctory-NVIDIA` PR #1925 (`VICTORY_GUARDS_SHARD=1`,
//! +1.33 fps across 4/4 phases upstream), adapted to El1xr's lock-free atomic
//! `GuardBlocks` and `VICTORY_PORT_GUARD=1` shared+claims path.
//!
//! Each stripe covers 16 blocks (1 MiB of title virtual address space):
//! `shard_of(block) = (block >> 4) & 63`. A set of stripes fits in a single
//! `u64` bitmask, and iterating set bits from LSB to MSB always acquires
//! stripes in strictly ascending order `0..64` (deadlock-free by construction,
//! zero heap allocation for single-stripe calls).
//!
//! Lock hierarchy:
//!   `GUARDS_GLOBAL` (acquired only when `!on()`)
//!   -> `STRIPE_LOCKS[0..64]` (strictly ascending shard index)
//!   -> per-block `BUSY` claims (strictly ascending block index)
//!
//! In non-test builds, when `VICTORY_GUARDS_SHARD=0` (default), only
//! `GUARDS_GLOBAL` is acquired — zero extra lock overhead over baseline.
//! When `VICTORY_GUARDS_SHARD=1`, `GUARDS_GLOBAL` is bypassed and only the
//! touched 1-MiB stripes are locked, so remaps, DirectStorage writes, and
//! kernel writes on one region never stall unrelated guard walks or VEH faults.

use std::ops::Deref;
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Instant;

use super::guard_split::{self, Who};
use super::{BLOCK, Guards};

/// Number of address-striped guard shards (`VICTORY_GUARDS_SHARD=1`).
pub(super) const SHARDS: usize = 64;
/// 16 blocks * 64 KiB = 1 MiB per stripe.
const SHARD_SHIFT: usize = 4;

#[repr(align(64))]
struct PaddedRwLock(RwLock<()>);

/// Global gate acquired only when `VICTORY_GUARDS_SHARD=0`.
static GUARDS_GLOBAL: RwLock<()> = RwLock::new(());

/// 64 cache-line-padded 1-MiB address stripes.
static STRIPE_LOCKS: [PaddedRwLock; SHARDS] = [const { PaddedRwLock(RwLock::new(())) }; SHARDS];

#[cfg(test)]
thread_local! {
    /// Per-thread override for tests exercising sharded and mixed-mode locking.
    pub(super) static SHARD_IN_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Set when any test enables `SHARD_IN_TEST` so non-sharded threads in the
/// same test process also acquire stripes under `GUARDS_GLOBAL` and never race
/// with sharded threads.
#[cfg(test)]
static TEST_SHARD_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Enables or disables `SHARD_IN_TEST` on the current thread (tests only).
#[cfg(test)]
pub(super) fn set_test_sharded(enabled: bool) {
    if enabled {
        TEST_SHARD_ACTIVE.store(true, Ordering::Release);
    }
    SHARD_IN_TEST.set(enabled);
}

/// Whether guard locking is sharded across 64 1-MiB address stripes
/// (`VICTORY_GUARDS_SHARD=1`; default off).
#[inline]
pub(super) fn on() -> bool {
    #[cfg(test)]
    if SHARD_IN_TEST.get() {
        return true;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("VICTORY_GUARDS_SHARD").is_some_and(|v| v == "1");
        if on {
            tracing::info!(
                shards = SHARDS,
                stripe_kb = (1usize << SHARD_SHIFT) * (BLOCK >> 10),
                "watch guards sharded across 64 1-MiB address stripes (VICTORY_GUARDS_SHARD=1)"
            );
        }
        on
    })
}

/// Whether stripe locks must be acquired even when `!on()` (only in mixed-mode
/// unit tests where one thread toggles `SHARD_IN_TEST` while another runs unsharded).
#[inline]
fn need_stripes_when_off() -> bool {
    #[cfg(test)]
    {
        TEST_SHARD_ACTIVE.load(Ordering::Acquire)
    }
    #[cfg(not(test))]
    {
        false
    }
}

/// Stripe index `0..64` for 64 KiB block `block`.
#[inline]
pub(super) const fn shard_of(block: usize) -> usize {
    (block >> SHARD_SHIFT) & (SHARDS - 1)
}

/// Single-bit shard mask for 64 KiB block `block`.
#[inline]
pub(super) const fn shard_bit(block: usize) -> u64 {
    1u64 << shard_of(block)
}

/// Bitmask of all stripes touched by half-open block range `[first, last)`.
#[inline]
pub(super) const fn mask_range(first: usize, last: usize) -> u64 {
    if first >= last {
        return 0;
    }
    let s0 = first >> SHARD_SHIFT;
    let s1 = (last - 1) >> SHARD_SHIFT;
    let count = s1 - s0 + 1;
    if count >= SHARDS {
        return u64::MAX;
    }
    let start = s0 & (SHARDS - 1);
    let bits = ((1u128 << count) - 1) << start;
    (bits as u64) | ((bits >> 64) as u64)
}

/// Bitmask of all stripes touched by `blocks`.
#[inline]
pub(super) fn mask_blocks(blocks: &[usize]) -> u64 {
    let mut mask = 0u64;
    for &b in blocks {
        mask |= shard_bit(b);
        if mask == u64::MAX {
            break;
        }
    }
    mask
}

/// Bitmask of stripes touched by `[first, last)` plus any currently mapped
/// alias views of pages in `[first, last)`.
pub(super) fn mask_with_aliases(first: usize, last: usize, view_guard: bool) -> u64 {
    let mut mask = mask_range(first, last);
    if mask == u64::MAX || !view_guard || first >= last || super::alias_skip::skip(first, last) {
        return mask;
    }
    let (sources, _, peers) =
        crate::inplace::aliases_in_range(first.saturating_mul(BLOCK), last.saturating_mul(BLOCK));
    if sources > 0 {
        for p in peers {
            mask |= shard_bit(p);
            if mask == u64::MAX {
                break;
            }
        }
    }
    mask
}

#[allow(dead_code)]
enum StripeRead {
    None,
    One(RwLockReadGuard<'static, ()>),
    Many(Vec<RwLockReadGuard<'static, ()>>),
}

#[allow(dead_code)]
enum StripeWrite {
    None,
    One(RwLockWriteGuard<'static, ()>),
    Many(Vec<RwLockWriteGuard<'static, ()>>),
}

/// Shared guard lock over either `GUARDS_GLOBAL` (`!on()`) or a subset of
/// `STRIPE_LOCKS` (`on()`), dereferencing to `&Guards`.
pub(super) struct ReadGuard {
    _global: Option<RwLockReadGuard<'static, ()>>,
    _stripes: StripeRead,
    mask: u64,
}

impl ReadGuard {
    /// Bitmask of stripes protected by this guard (`u64::MAX` when unsharded).
    #[inline]
    pub(super) fn held_mask(&self) -> u64 {
        self.mask
    }
}

impl Deref for ReadGuard {
    type Target = Guards;
    #[inline]
    fn deref(&self) -> &Guards {
        &super::GUARDS_DATA
    }
}

/// Exclusive guard lock over either `GUARDS_GLOBAL` (`!on()`) or a subset of
/// `STRIPE_LOCKS` (`on()`), dereferencing to `&Guards`.
pub(super) struct WriteGuard {
    _global: Option<RwLockWriteGuard<'static, ()>>,
    _stripes: StripeWrite,
    mask: u64,
    held: Option<(Instant, Who)>,
}

impl WriteGuard {
    /// Bitmask of stripes protected by this guard (`u64::MAX` when unsharded).
    #[inline]
    pub(super) fn held_mask(&self) -> u64 {
        self.mask
    }
}

impl Deref for WriteGuard {
    type Target = Guards;
    #[inline]
    fn deref(&self) -> &Guards {
        &super::GUARDS_DATA
    }
}

impl Drop for WriteGuard {
    fn drop(&mut self) {
        if let Some((t, who)) = self.held {
            guard_split::record_excl_hold(who, t);
        }
    }
}

#[inline]
fn lock_stripes_read(mask: u64) -> StripeRead {
    if mask == 0 {
        return StripeRead::None;
    }
    if mask.is_power_of_two() {
        let sid = mask.trailing_zeros() as usize;
        return StripeRead::One(
            STRIPE_LOCKS[sid]
                .0
                .read()
                .unwrap_or_else(|e| e.into_inner()),
        );
    }
    let mut guards = Vec::with_capacity(mask.count_ones() as usize);
    let mut m = mask;
    while m != 0 {
        let sid = m.trailing_zeros() as usize;
        m &= m - 1;
        guards.push(
            STRIPE_LOCKS[sid]
                .0
                .read()
                .unwrap_or_else(|e| e.into_inner()),
        );
    }
    StripeRead::Many(guards)
}

#[inline]
fn lock_stripes_write(mask: u64) -> StripeWrite {
    if mask == 0 {
        return StripeWrite::None;
    }
    if mask.is_power_of_two() {
        let sid = mask.trailing_zeros() as usize;
        return StripeWrite::One(
            STRIPE_LOCKS[sid]
                .0
                .write()
                .unwrap_or_else(|e| e.into_inner()),
        );
    }
    let mut guards = Vec::with_capacity(mask.count_ones() as usize);
    let mut m = mask;
    while m != 0 {
        let sid = m.trailing_zeros() as usize;
        m &= m - 1;
        guards.push(
            STRIPE_LOCKS[sid]
                .0
                .write()
                .unwrap_or_else(|e| e.into_inner()),
        );
    }
    StripeWrite::Many(guards)
}

/// Shared lock for a single 64 KiB block.
#[inline]
pub(super) fn read_one(block: usize) -> ReadGuard {
    read_mask(shard_bit(block))
}

/// Shared lock for half-open block range `[first, last)`.
#[inline]
pub(super) fn read_range(first: usize, last: usize) -> ReadGuard {
    read_mask(mask_range(first, last))
}

/// Shared lock for the stripes in `mask`.
#[inline]
pub(super) fn read_mask(mask: u64) -> ReadGuard {
    if on() {
        ReadGuard {
            _global: None,
            _stripes: lock_stripes_read(mask),
            mask,
        }
    } else {
        let global = GUARDS_GLOBAL.read().unwrap_or_else(|e| e.into_inner());
        let stripes = if need_stripes_when_off() {
            lock_stripes_read(mask)
        } else {
            StripeRead::None
        };
        ReadGuard {
            _global: Some(global),
            _stripes: stripes,
            mask: u64::MAX,
        }
    }
}

/// Shared lock for the stripes in `mask`, counted in `guard_split` (`VICTORY_FLUSH_PROF`).
#[inline]
pub(super) fn read_mask_timed(mask: u64) -> ReadGuard {
    let asked = guard_split::start();
    let g = read_mask(mask);
    if asked.is_some() {
        guard_split::add(guard_split::S::LockCalls, 1);
        guard_split::finish(guard_split::S::LockWaitUs, asked);
    }
    g
}

/// Exclusive lock for half-open block range `[first, last)`.
#[inline]
pub(super) fn write_range(first: usize, last: usize, who: Who) -> WriteGuard {
    write_mask(mask_range(first, last), who)
}

/// Exclusive lock for the stripes in `mask`, timed under `who`.
#[inline]
pub(super) fn write_mask(mask: u64, who: Who) -> WriteGuard {
    let asked = guard_split::start();
    let (global, stripes, held_mask) = if on() {
        (None, lock_stripes_write(mask), mask)
    } else {
        let g = GUARDS_GLOBAL.write().unwrap_or_else(|e| e.into_inner());
        let s = if need_stripes_when_off() {
            lock_stripes_write(mask)
        } else {
            StripeWrite::None
        };
        (Some(g), s, u64::MAX)
    };
    let held = asked.map(|t| {
        guard_split::record_excl_wait(who, t);
        (Instant::now(), who)
    });
    WriteGuard {
        _global: global,
        _stripes: stripes,
        mask: held_mask,
        held,
    }
}

/// Exclusive lock across all 64 stripes (used by tests that inspect global state).
#[cfg(test)]
pub(super) fn write_all(who: Who) -> WriteGuard {
    write_mask(u64::MAX, who)
}

/// Returns whether block `block`'s stripe is held by `held_mask`.
#[inline]
pub(super) const fn mask_holds(held_mask: u64, block: usize) -> bool {
    (held_mask & shard_bit(block)) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shard_mapping_and_mask_range_cover_exact_stripes() {
        assert_eq!(shard_of(0), 0);
        assert_eq!(shard_of(15), 0);
        assert_eq!(shard_of(16), 1);
        assert_eq!(shard_of(63 * 16), 63);
        assert_eq!(shard_of(64 * 16), 0);

        assert_eq!(mask_range(10, 10), 0);
        assert_eq!(mask_range(10, 5), 0);
        assert_eq!(mask_range(0, 16), 1u64 << 0);
        assert_eq!(mask_range(15, 17), (1u64 << 0) | (1u64 << 1));
        // Wrap-around from stripe 63 to stripe 1.
        assert_eq!(
            mask_range(63 * 16 + 4, 65 * 16 + 2),
            (1u64 << 63) | (1u64 << 0) | (1u64 << 1)
        );
        // Full 64-MiB range covers all 64 stripes.
        assert_eq!(mask_range(0, 64 * 16), u64::MAX);
        assert_eq!(mask_range(7, 7 + 100 * 16), u64::MAX);
    }

    #[test]
    fn disjoint_stripes_lock_concurrently_without_blocking() {
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|s| {
            let b1 = &barrier;
            s.spawn(move || {
                set_test_sharded(true);
                // Hold stripe 0 exclusively while waiting at the barrier: if
                // stripe 1 contended with stripe 0, the barrier would deadlock.
                let _g = write_range(0, 16, Who::Other);
                b1.wait();
                set_test_sharded(false);
            });
            set_test_sharded(true);
            let _g = write_range(16, 32, Who::Other);
            barrier.wait();
            set_test_sharded(false);
        });
    }
}
