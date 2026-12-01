//! Live bytes of the Rust heap, kept by the binary's global allocator for the resident line
//! (`victory-gpu`'s `ramline`). Here because `apps/victory` and `victory-gpu` both depend on this crate.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering::Relaxed};

/// Shards of the count, each on its own cache lines; a thread adds to its own (threads past
/// [`SHARDS`] share). One shared line written by every allocation on ~30 threads cost 64 ns an
/// allocation against 0.7 ns sharded (Ryzen 9 9950X3D, 30 threads, mimalloc).
const SHARDS: usize = 64;

#[repr(align(128))]
struct Shard(AtomicI64);

static SHARD: [Shard; SHARDS] = [const { Shard(AtomicI64::new(0)) }; SHARDS];
static NEXT: AtomicUsize = AtomicUsize::new(0);
/// The highest [`live`] read.
static PEAK: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// This thread's shard plus one (0: not given yet). Const and without a destructor, so the
    /// allocator can use it at any time, without allocating.
    static SLOT: Cell<usize> = const { Cell::new(0) };
}

/// Whether the counting is on (`VICTORY_HEAP_COUNT=1`, set once by `main`). Off by default.
static ON: AtomicBool = AtomicBool::new(false);

/// Turns the counting on or off; called by `main` before the runtime starts (the allocator
/// itself must not read the environment: that allocates).
pub fn enable(on: bool) {
    ON.store(on, Relaxed);
}

fn shard() -> &'static AtomicI64 {
    let slot = SLOT.with(|s| {
        if s.get() == 0 {
            s.set(NEXT.fetch_add(1, Relaxed) % SHARDS + 1);
        }
        s.get() - 1
    });
    &SHARD[slot].0
}

/// `bytes` more are live.
pub fn grow(bytes: usize) {
    if ON.load(Relaxed) {
        shard().fetch_add(bytes as i64, Relaxed);
    }
}

/// `bytes` are released.
pub fn shrink(bytes: usize) {
    if ON.load(Relaxed) {
        // A block freed on another thread than made it takes this shard below zero: only the sum counts.
        shard().fetch_sub(bytes as i64, Relaxed);
    }
}

/// Live bytes now (the shards summed; 0 if below, as blocks made before `main` turned the
/// counting on were never added). Raises [`peak`].
pub fn live() -> u64 {
    let sum: i64 = SHARD.iter().map(|s| s.0.load(Relaxed)).sum();
    let live = sum.max(0) as u64;
    PEAK.fetch_max(live, Relaxed);
    live
}

/// The highest live bytes [`live`] has read (the resident line reads it every line).
pub fn peak() -> u64 {
    PEAK.load(Relaxed).max(live())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shards_sum_across_threads_freeing_each_other_s_blocks() {
        enable(true);
        let before = live();
        let made: Vec<_> = (0..8)
            .map(|_| std::thread::spawn(|| (0..1000).for_each(|_| grow(100))))
            .collect();
        made.into_iter().for_each(|t| t.join().unwrap());
        assert_eq!(live(), before + 800_000);
        // Freed on other threads than made them.
        let freed: Vec<_> = (0..4)
            .map(|_| std::thread::spawn(|| (0..2000).for_each(|_| shrink(100))))
            .collect();
        freed.into_iter().for_each(|t| t.join().unwrap());
        assert_eq!(live(), before);
        assert!(peak() >= before + 800_000);
        enable(false);
        grow(1 << 30);
        assert_eq!(live(), before);
    }
}
