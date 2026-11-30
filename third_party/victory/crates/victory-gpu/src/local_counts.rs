//! (cpuhot, #469; speed audit round 5 #8, #9) Shared counters added to from
//! every bind (`draw::TABLES`, `draw::BIND_NS`) are summed per thread first
//! and added to the shared ones every [`FLUSH_EVERY`] adds, when a list
//! closes (`flush_here`), and when the thread ends. Before, each bind made
//! one to four atomic adds on the same few cache lines from every recording
//! thread, on both CCDs. Only the counter lines read them; the sums are the
//! same, a 10 s line may see up to [`FLUSH_EVERY`] adds per thread later.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Adds a thread keeps before it adds them to the shared counters.
pub(crate) const FLUSH_EVERY: u32 = 64;

/// One thread's sums for the shared counters `to`.
pub(crate) struct Local<const N: usize> {
    to: &'static [AtomicU64; N],
    sums: [Cell<u64>; N],
    adds: Cell<u32>,
}

impl<const N: usize> Local<N> {
    pub(crate) const fn new(to: &'static [AtomicU64; N]) -> Self {
        Local {
            to,
            sums: [const { Cell::new(0) }; N],
            adds: Cell::new(0),
        }
    }

    pub(crate) fn add(&self, i: usize, n: u64) {
        self.sums[i].set(self.sums[i].get().wrapping_add(n));
        let adds = self.adds.get() + 1;
        if adds >= FLUSH_EVERY {
            self.flush();
        } else {
            self.adds.set(adds);
        }
    }

    pub(crate) fn flush(&self) {
        for (sum, to) in self.sums.iter().zip(self.to) {
            let n = sum.replace(0);
            if n != 0 {
                to.fetch_add(n, Relaxed);
            }
        }
        self.adds.set(0);
    }
}

impl<const N: usize> Drop for Local<N> {
    fn drop(&mut self) {
        self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shared_sums_are_the_same_once_flushed() {
        static TO: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
        let local = Local::new(&TO);
        let mut want = [0u64; 3];
        for k in 0..1000u64 {
            let i = (k % 3) as usize;
            local.add(i, k);
            want[i] += k;
        }
        local.flush();
        assert_eq!(TO.each_ref().map(|a| a.load(Relaxed)), want);
    }

    #[test]
    fn adds_reach_the_shared_counters_within_flush_every() {
        static TO: [AtomicU64; 1] = [const { AtomicU64::new(0) }; 1];
        let local = Local::new(&TO);
        for _ in 0..FLUSH_EVERY - 1 {
            local.add(0, 1);
        }
        assert_eq!(TO[0].load(Relaxed), 0, "kept on the thread");
        local.add(0, 1);
        assert_eq!(TO[0].load(Relaxed), u64::from(FLUSH_EVERY));
    }

    #[test]
    fn a_thread_that_ends_leaves_its_sums() {
        static TO: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
        thread_local! {
            static HERE: Local<2> = const { Local::new(&TO) };
        }
        std::thread::spawn(|| HERE.with(|h| h.add(1, 7)))
            .join()
            .unwrap();
        assert_eq!(TO[1].load(Relaxed), 7);
    }
}
