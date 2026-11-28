//! (entryhitch, #16) `VICTORY_SHARDED_READ_LOCKS=1` (restart; off unless `1`): the
//! descriptor lookup lock ([`crate::descriptor`]'s view table) and the title buffer map
//! (`shadow::find`) become big-reader locks: a reader takes the read side of its own thread's
//! shard only, a writer takes every shard.
//!
//! Both are read far more than written (a view table entry or a buffer copy is written once and
//! looked up on every draw that uses it), and each read was an interlocked write to the one
//! cache line of the lock's state, which the title's eight recording threads, the heap sync and
//! the prepare threads all hit: 195,437 lookup lock reads a frame in `train_b5s_hl` Part Y, and
//! the multi-thread bench (`contention_bench`) loses 125 ns a view lookup and 311 ns a
//! `shadow::find` at 8 threads against 1. With its own shard a reader's interlocked write stays
//! in its own core's cache.
//!
//! Without the switch every reader and writer takes shard 0: one read-write lock, as before.
//! The switch is read once, before the first lock is taken, and holds for the process.

use std::cell::UnsafeCell;
use std::ops::{Deref, DerefMut};
use std::sync::{OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// Shards: more than the title's recording threads with the heap sync and prepare threads.
const SHARDS: usize = 16;

/// The switch, read once.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SHARDED_READ_LOCKS").is_some_and(|v| v == "1"))
}

/// A shard's lock on a cache line pair of its own (adjacent-line prefetch takes two).
#[repr(align(128))]
struct Shard(RwLock<()>);

/// A read-write lock over `T` whose readers take their thread's shard only.
pub(crate) struct BrLock<T> {
    shards: [Shard; SHARDS],
    value: UnsafeCell<T>,
}

// SAFETY: `value` is reached only through the guards: shared under some shard's read side,
// exclusive under every shard's write side (as `RwLock<T>`).
unsafe impl<T: Send> Send for BrLock<T> {}
// SAFETY: as above; readers on several threads share `&T`, so `T: Sync` too.
unsafe impl<T: Send + Sync> Sync for BrLock<T> {}

/// This thread's shard, handed out in turn.
fn shard_index() -> usize {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    thread_local! {
        static INDEX: usize = NEXT.fetch_add(1, Relaxed) % SHARDS;
    }
    INDEX.with(|i| *i)
}

impl<T> BrLock<T> {
    pub(crate) const fn new(value: T) -> Self {
        BrLock {
            shards: [const { Shard(RwLock::new(())) }; SHARDS],
            value: UnsafeCell::new(value),
        }
    }

    /// The read side: this thread's shard with the switch, else shard 0.
    pub(crate) fn read(&self) -> ReadGuard<'_, T> {
        self.read_in(on())
    }

    /// The write side: every shard with the switch, else shard 0.
    pub(crate) fn write(&self) -> WriteGuard<'_, T> {
        self.write_in(on())
    }

    /// [`BrLock::read`] in the mode given (tests and benches; every lock of one value must use
    /// one mode).
    pub(crate) fn read_in(&self, sharded: bool) -> ReadGuard<'_, T> {
        let at = if sharded { shard_index() } else { 0 };
        let held = self.shards[at].0.read().unwrap_or_else(|e| e.into_inner());
        ReadGuard {
            _held: held,
            value: &self.value,
        }
    }

    /// [`BrLock::write`] in the mode given (as [`BrLock::read_in`]). Shards are taken in order,
    /// so two writers cannot each hold some.
    pub(crate) fn write_in(&self, sharded: bool) -> WriteGuard<'_, T> {
        let count = if sharded { SHARDS } else { 1 };
        let held = self.shards[..count]
            .iter()
            .map(|s| s.0.write().unwrap_or_else(|e| e.into_inner()))
            .collect();
        WriteGuard {
            _held: held,
            value: &self.value,
        }
    }
}

pub(crate) struct ReadGuard<'a, T> {
    _held: RwLockReadGuard<'a, ()>,
    value: &'a UnsafeCell<T>,
}

impl<T> Deref for ReadGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: a read side is held, so no writer holds every shard.
        unsafe { &*self.value.get() }
    }
}

pub(crate) struct WriteGuard<'a, T> {
    _held: Vec<RwLockWriteGuard<'a, ()>>,
    value: &'a UnsafeCell<T>,
}

impl<T> Deref for WriteGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: the write side of every shard readers take is held.
        unsafe { &*self.value.get() }
    }
}

impl<T> DerefMut for WriteGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as `deref`, and `&mut self` makes this the only reference.
        unsafe { &mut *self.value.get() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writers_exclude_readers_on_every_shard() {
        for sharded in [false, true] {
            let lock = BrLock::new((0u64, 0u64));
            std::thread::scope(|s| {
                for _ in 0..8 {
                    s.spawn(|| {
                        for i in 0..20_000u64 {
                            if i % 64 == 0 {
                                let mut w = lock.write_in(sharded);
                                w.0 += 1;
                                w.1 += 1;
                            } else {
                                let r = lock.read_in(sharded);
                                assert_eq!(r.0, r.1, "a reader saw a half-made write");
                            }
                        }
                    });
                }
            });
            let r = lock.read_in(sharded);
            assert_eq!(*r, (8 * 313, 8 * 313));
        }
    }

    #[test]
    fn threads_spread_over_shards() {
        let seen: Vec<usize> = std::thread::scope(|s| {
            (0..SHARDS)
                .map(|_| s.spawn(shard_index))
                .collect::<Vec<_>>()
                .into_iter()
                .map(|h| h.join().unwrap())
                .collect()
        });
        let mut distinct = seen.clone();
        distinct.sort_unstable();
        distinct.dedup();
        // (Other tests' threads may take indices in between.)
        assert!(seen.iter().all(|&i| i < SHARDS) && distinct.len() >= 2, "{seen:?}");
    }
}
