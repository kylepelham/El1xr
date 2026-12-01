//! (heappass, #481) `VICTORY_HEAP_MADE_STRIPES=N` (restart: 1 by default, one lock as before):
//! the record each host slot was made from (`HostHeap::made`) kept in N stripes, each under
//! its own lock: slot `i` at `i / N` of stripe `i % N`.
//!
//! After lowend-guide `b7dd95f0` (64 stripes; its profile: `HostHeap::mirror` 52 ms a frame
//! over all threads, 20 ms of it waiting for the one lock). The recording threads, the
//! submitting thread and `VICTORY_HEAP_PASS_THREADS`'s helpers make slots through `mirror`,
//! which locks only its slot's stripe ([`Made::lock_of`]); a make that finds slots of other
//! stripes stale leaves them in its lock ([`MadeLock::defer`]), and they are made null once
//! its stripe is let go, each under its own (`HostHeap::mirror_inner`). No thread holds two
//! stripes but [`Made::lock`], which takes them all in order, for the passes over many slots.
//! With N = 1 the one stripe is the old lock, and everything is done as before.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{LockResult, Mutex, MutexGuard, TryLockError};

/// The most stripes.
const MOST: u32 = 64;

/// Stripes asked for: a power of two up to [`MOST`] (1: one lock).
fn stripes() -> u32 {
    static N: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *N.get_or_init(|| parse(std::env::var("VICTORY_HEAP_MADE_STRIPES").ok().as_deref()))
}

fn parse(v: Option<&str>) -> u32 {
    let n = v
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(1)
        .clamp(1, MOST);
    if n.is_power_of_two() {
        n
    } else {
        n.next_power_of_two().min(MOST)
    }
}

/// The records host slots were made from, in stripes.
pub(crate) struct Made {
    stripes: Box<[Mutex<Vec<u64>>]>,
    bits: u32,
}

/// The stripes a thread holds: one, or all.
enum Held<'a> {
    One(MutexGuard<'a, Vec<u64>>, usize),
    All(Vec<MutexGuard<'a, Vec<u64>>>),
}

/// `made` as locked: read and written by slot index, as the one vector was.
pub(crate) struct MadeLock<'a> {
    held: Held<'a>,
    bits: u32,
    /// Slots of other stripes found stale under this lock, made null after it.
    deferred: Vec<u32>,
}

/// Since the last line: stripe locks taken; of them waited for; ns waited. (The made-lock
/// wait watchcut's `mirror_wait` timed on the one lock, for every lock of `made`.)
static WAITS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// A stripe, locked: tried first, and only a lock that is held elsewhere waited for, timed.
fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    locked_counted(m, &WAITS, || ())
}

/// [`locked`] counted in `waits`; `found_held` runs once the try found the lock held, before
/// the wait (tests: the holder lets go only then).
fn locked_counted<'a, T>(m: &'a Mutex<T>, waits: &[AtomicU64; 3], found_held: impl FnOnce()) -> MutexGuard<'a, T> {
    waits[0].fetch_add(1, Relaxed);
    match m.try_lock() {
        Ok(g) => g,
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        Err(TryLockError::WouldBlock) => {
            found_held();
            let began = std::time::Instant::now();
            let g = m.lock().unwrap_or_else(|e| e.into_inner());
            waits[1].fetch_add(1, Relaxed);
            waits[2].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
            g
        }
    }
}

/// (taken, waited, ns waited) since the last call, for a line.
pub(crate) fn take_waits() -> [u64; 3] {
    WAITS.each_ref().map(|c| c.swap(0, Relaxed))
}

/// Every 10 s from the heap-sync scan: the made-lock waits per frame, over `frames` frames.
pub(crate) fn line() {
    static LAST: Mutex<Option<(std::time::Instant, u64)>> = Mutex::new(None);
    let frame = crate::frame::current();
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    let Some((at, from)) = *last else {
        *last = Some((now, frame));
        return;
    };
    if now.duration_since(at) < std::time::Duration::from_secs(10) {
        return;
    }
    *last = Some((now, frame));
    drop(last);
    let frames = frame.saturating_sub(from).max(1) as f64;
    let [taken, waited, ns] = take_waits();
    tracing::info!(
        "heap made lock per frame (VICTORY_HEAP_MADE_STRIPES={}): {:.0} taken, {:.1} waited {:.3} ms",
        stripes(),
        taken as f64 / frames,
        waited as f64 / frames,
        ns as f64 / frames / 1e6,
    );
}

impl Made {
    pub(crate) fn new(count: u32) -> Self {
        Self::with_stripes(count, stripes())
    }

    /// One stripe of `count` slots, whatever the setting (tests of its users).
    #[cfg(test)]
    pub(crate) fn one(count: u32) -> Self {
        Self::with_stripes(count, 1)
    }

    fn with_stripes(count: u32, n: u32) -> Self {
        let stripes = (0..n)
            .map(|p| Mutex::new(vec![0; count.saturating_sub(p).div_ceil(n) as usize]))
            .collect();
        Made {
            stripes,
            bits: n.trailing_zeros(),
        }
    }

    /// Every stripe, locked in order (with one stripe: the one lock). Never fails: a
    /// poisoned stripe is taken as it is (the `LockResult` keeps the old callers' shape).
    pub(crate) fn lock(&self) -> LockResult<MadeLock<'_>> {
        let held = if self.stripes.len() == 1 {
            Held::One(locked(&self.stripes[0]), 0)
        } else {
            Held::All(self.stripes.iter().map(locked).collect())
        };
        Ok(MadeLock {
            held,
            bits: self.bits,
            deferred: Vec::new(),
        })
    }

    /// The stripe of slot `index`, locked.
    pub(crate) fn lock_of(&self, index: u32) -> LockResult<MadeLock<'_>> {
        let stripe = (index & ((1 << self.bits) - 1)) as usize;
        let held = Held::One(locked(&self.stripes[stripe]), stripe);
        Ok(MadeLock {
            held,
            bits: self.bits,
            deferred: Vec::new(),
        })
    }
}

impl MadeLock<'_> {
    /// Stripe and place of slot `index`, if this lock holds its stripe.
    fn place(&self, index: usize) -> Option<(usize, usize)> {
        let stripe = index & ((1 << self.bits) - 1);
        let at = index >> self.bits;
        match &self.held {
            Held::One(_, mine) => (stripe == *mine).then_some((0, at)),
            Held::All(_) => Some((stripe, at)),
        }
    }

    fn stripe(&self, n: usize) -> &Vec<u64> {
        match &self.held {
            Held::One(g, _) => g,
            Held::All(all) => &all[n],
        }
    }

    fn stripe_mut(&mut self, n: usize) -> &mut Vec<u64> {
        match &mut self.held {
            Held::One(g, _) => g,
            Held::All(all) => &mut all[n],
        }
    }

    /// Whether this lock holds slot `index`'s stripe.
    pub(crate) fn holds(&self, index: u32) -> bool {
        self.place(index as usize).is_some()
    }

    /// Slot `index`'s record (`None`: past the heap, or a stripe not held).
    pub(crate) fn get(&self, index: usize) -> Option<&u64> {
        let (n, at) = self.place(index)?;
        self.stripe(n).get(at)
    }

    pub(crate) fn get_mut(&mut self, index: usize) -> Option<&mut u64> {
        let (n, at) = self.place(index)?;
        self.stripe_mut(n).get_mut(at)
    }

    /// Slot `index` of another stripe, found stale: made null after this lock.
    pub(crate) fn defer(&mut self, index: u32) {
        self.deferred.push(index);
    }

    /// The slots [`MadeLock::defer`] was given.
    pub(crate) fn take_deferred(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.deferred)
    }
}

impl std::ops::Index<usize> for MadeLock<'_> {
    type Output = u64;

    fn index(&self, index: usize) -> &u64 {
        self.get(index).expect("a made slot of a stripe held")
    }
}

impl std::ops::IndexMut<usize> for MadeLock<'_> {
    fn index_mut(&mut self, index: usize) -> &mut u64 {
        self.get_mut(index).expect("a made slot of a stripe held")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stripes_are_powers_of_two_up_to_64_and_one_by_default() {
        assert_eq!(parse(None), 1);
        assert_eq!(parse(Some("0")), 1);
        assert_eq!(parse(Some("64")), 64);
        assert_eq!(parse(Some("48")), 64);
        assert_eq!(parse(Some("5")), 8);
        assert_eq!(parse(Some("1000")), 64);
    }

    /// Any number of stripes keeps every slot's record where the one vector did: written
    /// through one stripe's lock or all, read back through either.
    #[test]
    fn every_slot_reads_back_what_was_written_through_either_lock() {
        for n in [1, 2, 8, 64] {
            let count = 1000;
            let made = Made::with_stripes(count, n);
            for i in 0..count {
                let mut one = made.lock_of(i).unwrap();
                assert!(one.holds(i));
                assert_eq!(one.holds(i + 1), n == 1);
                one[i as usize] = u64::from(i) * 3 + 1;
            }
            let all = made.lock().unwrap();
            assert!(all.get(count as usize).is_none());
            for i in 0..count {
                assert_eq!(all[i as usize], u64::from(i) * 3 + 1, "{n} stripes");
            }
            drop(all);
            {
                let mut all = made.lock().unwrap();
                *all.get_mut(7).unwrap() = 0;
            }
            assert_eq!(made.lock_of(7).unwrap().get(7), Some(&0));
            if n > 1 {
                assert_eq!(made.lock_of(7).unwrap().get(8), None);
            }
        }
    }

    #[test]
    fn the_slots_another_stripe_holds_wait_for_after_the_lock() {
        let made = Made::with_stripes(64, 4);
        let mut one = made.lock_of(5).unwrap();
        one.defer(6);
        one.defer(10);
        assert_eq!(one.take_deferred(), vec![6, 10]);
        assert!(one.take_deferred().is_empty());
    }

    /// One stripe is the old single lock: `lock` and `lock_of` take the same mutex, hold every
    /// slot (nothing is ever deferred), and a run of reads and writes leaves what a plain
    /// vector under one mutex leaves.
    #[test]
    fn one_stripe_is_the_one_lock_as_before() {
        let count = 5000u32;
        let made = Made::with_stripes(count, 1);
        assert_eq!(made.stripes.len(), 1);
        let old = Mutex::new(vec![0u64; count as usize]);
        let mut seed = 0x0123_4567_89ab_cdefu64;
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for step in 0..20_000u64 {
            let i = next(u64::from(count) + 10) as usize;
            let v = next(1 << 40);
            let mut was = old.lock().unwrap();
            let mut now = if step % 2 == 0 { made.lock().unwrap() } else { made.lock_of(i as u32).unwrap() };
            assert!(now.holds(i as u32));
            assert_eq!(now.get(i), was.get(i));
            if let (Some(a), Some(b)) = (was.get_mut(i), now.get_mut(i)) {
                *a = v;
                *b = v;
            }
            // One mutex: while held, the other lock is not to be had.
            assert!(made.stripes[0].try_lock().is_err());
            assert!(now.take_deferred().is_empty());
        }
        let all = made.lock().unwrap();
        let was = old.lock().unwrap();
        assert!((0..count as usize).all(|i| all[i] == was[i]));
    }

    /// Makes (`mirror`: the slot's stripe, then stale slots of other stripes one at a time
    /// after it) and the passes over many slots (`lock`: every stripe in order, as
    /// `mirror_changed` and the heap-sync scan take it) on 12 threads at once end, and every
    /// write is there after.
    #[test]
    fn makes_and_whole_passes_at_once_do_not_deadlock() {
        let count = 4096u32;
        let made = std::sync::Arc::new(Made::with_stripes(count, 64));
        let (done, wait) = std::sync::mpsc::channel();
        for t in 0..12u32 {
            let (made, done) = (made.clone(), done.clone());
            std::thread::spawn(move || {
                let mut seed = 0x9e37_79b9_u64 + u64::from(t);
                let mut next = move |n: u32| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    (seed % u64::from(n)) as u32
                };
                for _ in 0..3000 {
                    if t % 4 == 0 {
                        let mut all = made.lock().unwrap();
                        for _ in 0..64 {
                            let i = next(count) as usize;
                            all[i] = all[i].wrapping_add(1);
                        }
                    } else {
                        let i = next(count);
                        let mut own = made.lock_of(i).unwrap();
                        own[i as usize] = u64::from(t) << 32 | u64::from(i);
                        for _ in 0..3 {
                            let stale = next(count);
                            if own.holds(stale) {
                                own[stale as usize] = 0;
                            } else {
                                own.defer(stale);
                            }
                        }
                        let later = own.take_deferred();
                        drop(own);
                        for stale in later {
                            made.lock_of(stale).unwrap()[stale as usize] = 0;
                        }
                    }
                }
                done.send(t).unwrap();
            });
        }
        drop(done);
        for _ in 0..12 {
            wait.recv_timeout(std::time::Duration::from_secs(60)).expect("a thread is stuck: deadlock");
        }
        let all = made.lock().unwrap();
        assert!(all.get(count as usize - 1).is_some());
    }

    /// A stripe another thread holds is waited for, and the wait counted; one free is not. The
    /// holder lets go only once the waiter has found the stripe held (no sleep to race), and the
    /// counts are the test's own (other tests take stripes at the same time).
    #[test]
    fn a_held_stripe_is_waited_for_and_counted() {
        let made = std::sync::Arc::new(Made::with_stripes(64, 4));
        let waits = std::sync::Arc::new([const { AtomicU64::new(0) }; 3]);
        drop(locked_counted(&made.stripes[1], &waits, || panic!("a free stripe is not waited for")));
        assert_eq!(waits.each_ref().map(|c| c.load(Relaxed)), [1, 0, 0]);
        let held = made.lock_of(1).unwrap();
        let (found, found_held) = std::sync::mpsc::channel();
        let (other, counts) = (made.clone(), waits.clone());
        let waiter = std::thread::spawn(move || {
            // Slot 5's stripe (`lock_of(5)`): 5 % 4 = 1.
            drop(locked_counted(&other.stripes[1], &counts, || found.send(()).unwrap()));
        });
        found_held.recv().expect("the waiter finds stripe 1 held");
        drop(held);
        waiter.join().unwrap();
        let [taken, waited, _] = waits.each_ref().map(|c| c.load(Relaxed));
        assert_eq!((taken, waited), (2, 1), "the wait on stripe 1 is counted");
    }
}
