//! (watchcut, #448) The title's descriptor writes (`Create*View` and copies into shader-visible
//! heaps, [`super::mirror`]) and the locks they take on its recording threads: the heap's
//! `pending` list, then the host heap's `made` records (held by the heap-sync pass for a page
//! at a time, by draws' tables and by the sweeps). One line per frame-meter cadence, always on
//! (a `try_lock` first; the clock only when it would wait). perfaudit lever #6, r22 #17.
//!
//! `VICTORY_MIRROR_FAST=1` (live; off by default): a write into a heap whose host heap is made
//! goes to it without taking `pending` (MiniVI #222's fast path). The host heap is published
//! (`OnceLock`) only after the queued writes are replayed under `pending`, so a writer that sees
//! it made has nothing left to queue: the same as taking the lock, finding it made and letting go.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, TryLockError};
use victory_core::settings::Live;

pub(super) fn fast() -> bool {
    static ON: Live = Live::flag("VICTORY_MIRROR_FAST");
    ON.get_bool()
}

thread_local! {
    static IN_WRITE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Writes; `pending` taken, waited for, ns; `made` taken, waited for, ns; taken past `pending`.
static TOLD: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
const WRITES: usize = 0;
const PENDING: usize = 1;
const MADE: usize = 4;
const FAST: usize = 7;

/// The calling thread makes a title descriptor write until the guard drops.
pub(super) struct Writing(bool);

pub(super) fn writing() -> Writing {
    TOLD[WRITES].fetch_add(1, Relaxed);
    Writing(IN_WRITE.with(|w| w.replace(true)))
}

impl Drop for Writing {
    fn drop(&mut self) {
        IN_WRITE.with(|w| w.set(self.0));
    }
}

pub(super) fn fast_taken() {
    TOLD[FAST].fetch_add(1, Relaxed);
}

/// `lock`, its wait counted under `at` when the calling thread makes a title descriptor write.
fn timed<T>(lock: &Mutex<T>, at: usize) -> MutexGuard<'_, T> {
    timed_with(lock, at).0
}

/// [`timed`], and whether it was counted and waited.
fn timed_with<T>(lock: &Mutex<T>, at: usize) -> (MutexGuard<'_, T>, bool, bool) {
    if !IN_WRITE.with(std::cell::Cell::get) {
        return (lock.lock().unwrap_or_else(|e| e.into_inner()), false, false);
    }
    TOLD[at].fetch_add(1, Relaxed);
    match lock.try_lock() {
        Ok(g) => (g, true, false),
        Err(TryLockError::Poisoned(e)) => (e.into_inner(), true, false),
        Err(TryLockError::WouldBlock) => {
            let began = std::time::Instant::now();
            let g = lock.lock().unwrap_or_else(|e| e.into_inner());
            TOLD[at + 1].fetch_add(1, Relaxed);
            TOLD[at + 2].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
            (g, true, true)
        }
    }
}

/// The heap's `pending` list, for a title descriptor write.
pub(super) fn pending<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    timed(lock, PENDING)
}

/// The host heap's `made` records.
pub(crate) fn made<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    timed(lock, MADE)
}

/// Where a title write of slot `index` goes: to the host heap when it is made (`once`), else
/// queued in `pending` for the host heap's making to replay. With `fast`, a made host heap is
/// found without `pending`. `between` runs after the first look (tests: the host heap made
/// right then).
pub(super) fn route<H>(
    once: &std::sync::OnceLock<Option<H>>,
    queue: &Mutex<Vec<u32>>,
    index: u32,
    fast: bool,
    between: impl FnOnce(),
    to_host: impl FnOnce(&H),
) {
    if fast {
        if let Some(host) = once.get() {
            fast_taken();
            if let Some(host) = host {
                to_host(host);
            }
            return;
        }
    }
    between();
    let mut queued = pending(queue);
    match once.get() {
        None => queued.push(index),
        Some(host) => {
            drop(queued);
            if let Some(host) = host {
                to_host(host);
            }
        }
    }
}

pub(super) fn line(frames: f64) {
    if frames <= 0.0 {
        return;
    }
    let t = TOLD.each_ref().map(|n| n.swap(0, Relaxed) as f64 / frames);
    if t[WRITES] == 0.0 {
        return;
    }
    tracing::info!(
        "title descriptor writes per frame (VICTORY_MIRROR_FAST={}): {:.0} writes, {:.0} past the pending lock; pending \
         lock {:.0} taken, {:.1} waited {:.3} ms; made lock {:.0} taken, {:.1} waited {:.3} ms",
        u8::from(fast()),
        t[WRITES],
        t[FAST],
        t[PENDING],
        t[PENDING + 1],
        t[PENDING + 2] / 1e6,
        t[MADE],
        t[MADE + 1],
        t[MADE + 2] / 1e6
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    type Host = Mutex<Vec<u32>>;

    /// The host heap's making as `Heap::host` does it: under `pending`, replay, then publish.
    fn make(once: &std::sync::OnceLock<Option<Host>>, queue: &Mutex<Vec<u32>>) {
        let mut queued = queue.lock().unwrap();
        once.get_or_init(|| Some(Mutex::new(queued.drain(..).collect())));
    }

    fn mirrored(once: &std::sync::OnceLock<Option<Host>>) -> Vec<u32> {
        let mut v = once.get().unwrap().as_ref().unwrap().lock().unwrap().clone();
        v.sort_unstable();
        v
    }

    /// Writes before, during (between the first look and the lock) and after the making: every
    /// one reaches the host heap, fast or not. Broken on purpose (queued on the first look,
    /// without looking again under the lock): the write made during the making is lost.
    #[test]
    fn no_write_is_lost_around_the_making() {
        for fast in [false, true] {
            let (once, queue) = (std::sync::OnceLock::new(), Mutex::new(Vec::new()));
            route(&once, &queue, 1, fast, || {}, |h: &Host| h.lock().unwrap().push(1));
            route(&once, &queue, 2, fast, || make(&once, &queue), |h: &Host| h.lock().unwrap().push(2));
            route(&once, &queue, 3, fast, || {}, |h: &Host| h.lock().unwrap().push(3));
            assert_eq!(mirrored(&once), vec![1, 2, 3], "fast={fast}");
        }
        let (once, queue) = (std::sync::OnceLock::<Option<Host>>::new(), Mutex::new(Vec::new()));
        // Broken on purpose: the first look decides.
        let first_look = once.get().is_none();
        make(&once, &queue);
        if first_look {
            queue.lock().unwrap().push(2);
        }
        assert!(!mirrored(&once).contains(&2), "broken on purpose and still mirrored");
    }

    /// Many writers while one makes the host heap: all writes arrive, fast on and off.
    #[test]
    fn concurrent_writers_all_arrive() {
        for fast in [false, true] {
            for _ in 0..50 {
                let (once, queue) = (std::sync::OnceLock::new(), Mutex::new(Vec::new()));
                std::thread::scope(|s| {
                    for t in 0..4u32 {
                        let (once, queue) = (&once, &queue);
                        s.spawn(move || {
                            for i in 0..200u32 {
                                let n = t * 1000 + i;
                                route(once, queue, n, fast, || {}, |h: &Host| h.lock().unwrap().push(n));
                            }
                        });
                    }
                    s.spawn(|| make(&once, &queue));
                });
                make(&once, &queue);
                let mut want: Vec<u32> = (0..4).flat_map(|t| (0..200).map(move |i| t * 1000 + i)).collect();
                want.sort_unstable();
                assert_eq!(mirrored(&once), want, "fast={fast}");
            }
        }
    }

    /// A wait is counted only on a thread making a title write, and only when the lock is held.
    #[test]
    fn waits_are_counted_on_title_writes_only() {
        static LOCK: Mutex<u32> = Mutex::new(0);
        let (g, counted, waited) = timed_with(&LOCK, MADE);
        drop(g);
        assert!(!counted && !waited, "not a title write");
        let held = LOCK.lock().unwrap();
        let (ready, go) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            let _w = writing();
            ready.send(()).unwrap();
            let (mut g, counted, waited) = timed_with(&LOCK, MADE);
            *g += 1;
            (counted, waited)
        });
        go.recv().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        drop(held);
        let (counted, waited) = waiter.join().unwrap();
        assert!(counted && waited, "a title write behind a held lock waits");
        assert_eq!(*LOCK.lock().unwrap(), 1);
        let _w = writing();
        let (g, counted, waited) = timed_with(&LOCK, MADE);
        assert!(counted && !waited, "a free lock is not a wait");
        drop(g);
    }
}
