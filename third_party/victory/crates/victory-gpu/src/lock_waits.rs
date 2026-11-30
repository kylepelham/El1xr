//! (cpuhot, #469) `VICTORY_LOCK_WAITS=1` (live; off by default; a
//! measurement): three locks the list threads take on every draw are taken
//! through [`lock`], which with the switch on tries first and times only a
//! taking that had to wait. The 10 s line `list-thread lock waits per frame`
//! gives, per lock, the takings, those that waited, and the milliseconds
//! waited (all threads).
//!
//! The locks are the ones scout r23 named:
//! - the per-slot lock of `HostHeap::keep_ref` (trustno1 #3905: 7.8 ms of the
//!   list threads, most of it in taking the lock);
//! - `MEMORY` in `memory::ready` (trustno1 #3943: a convoy on list threads);
//! - `PLACED_TEXTURES` behind each thread's placed-texture cache
//!   (`resource::texture_at`; mandy `3472e6e6`: 55 % of contended waits).
//!
//! Off, `lock` is `Mutex::lock` and nothing is counted.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, TryLockError};

use victory_core::settings::Live;

/// The locks counted.
#[derive(Clone, Copy)]
pub(crate) enum Which {
    KeepRef = 0,
    Memory = 1,
    Placed = 2,
}

const NAMES: [&str; 3] = ["keep_ref slot", "memory::ready MEMORY", "PLACED_TEXTURES"];

pub(crate) fn on() -> bool {
    static ON: Live = Live::flag("VICTORY_LOCK_WAITS");
    ON.get_bool()
}

/// Since the last line, per lock: takings, waits, nanoseconds waited.
static STATS: [[AtomicU64; 3]; 3] = [const { [const { AtomicU64::new(0) }; 3] }; 3];

/// `m` locked (poisoning ignored, as at every one of these sites), counted
/// as `which` with the switch on.
pub(crate) fn lock<T>(m: &Mutex<T>, which: Which) -> MutexGuard<'_, T> {
    if !on() {
        return m.lock().unwrap_or_else(|e| e.into_inner());
    }
    counted(m, &STATS[which as usize])
}

/// [`lock`] with the switch on, counted in `row`.
fn counted<'a, T>(m: &'a Mutex<T>, row: &[AtomicU64; 3]) -> MutexGuard<'a, T> {
    row[0].fetch_add(1, Relaxed);
    match m.try_lock() {
        Ok(guard) => guard,
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        Err(TryLockError::WouldBlock) => {
            let started = std::time::Instant::now();
            let guard = m.lock().unwrap_or_else(|e| e.into_inner());
            row[1].fetch_add(1, Relaxed);
            row[2].fetch_add(started.elapsed().as_nanos() as u64, Relaxed);
            guard
        }
    }
}

pub(crate) fn log(frames: f64) {
    if frames <= 0.0 {
        return;
    }
    let rows = STATS
        .each_ref()
        .map(|r| r.each_ref().map(|n| n.swap(0, Relaxed) as f64 / frames));
    if rows.iter().all(|r| r[0] == 0.0) {
        return;
    }
    let cells: Vec<String> = NAMES
        .iter()
        .zip(rows)
        .map(|(name, [taken, waited, ns])| {
            format!(
                "{name} {taken:.0} taken, {waited:.1} waited {:.3} ms",
                ns / 1e6
            )
        })
        .collect();
    tracing::info!(
        "list-thread lock waits per frame (VICTORY_LOCK_WAITS=1, all threads): {}",
        cells.join("; ")
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_lock_is_counted_as_a_wait() {
        // A row of its own; tries again while a loaded machine lets the
        // holder let go before the other thread came to the lock.
        static ROW: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
        let m = std::sync::Arc::new(Mutex::new(0u32));
        for round in 1..=20u32 {
            let held = m.lock().unwrap();
            let other = {
                let m = m.clone();
                std::thread::spawn(move || {
                    *counted(&m, &ROW) += 1;
                })
            };
            while ROW[0].load(Relaxed) < u64::from(round) {
                std::thread::yield_now();
            }
            std::thread::sleep(std::time::Duration::from_millis(10 * u64::from(round)));
            drop(held);
            other.join().unwrap();
            assert_eq!(*m.lock().unwrap(), round);
            if ROW[1].load(Relaxed) > 0 {
                assert!(ROW[2].load(Relaxed) > 0, "a wait has a duration");
                return;
            }
        }
        panic!("a held lock was never counted as a wait");
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_LOCK_WAITS", "1", on, false, true);
    }
}
