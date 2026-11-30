//! Off-submit background sweep (`VICTORY_SWEEP_ASYNC=1`, default off).
//!
//! Port of `trustno1-coder/VIctory-NVIDIA` PR #1925 (`VICTORY_SWEEP_ASYNC=1`,
//! eliminates 44–73 ms periodic sweep hitches on `victory-submit`, +0.97 fps
//! upstream).
//!
//! Unlike `VICTORY_SWEEP_ASIDE=1` (`host_sweep.rs`), which still acquires
//! `host.submitted` (blocking `victory-submit` for the full sweep duration) and
//! still runs synchronously on `victory-submit` whenever `!behind`,
//! `VICTORY_SWEEP_ASYNC=1`:
//! 1. Dispatches every periodic sweep to a dedicated `BELOW_NORMAL`-priority
//!    background thread (`victory-sweep-async`, pinned to background cores)
//!    WITHOUT acquiring `host.submitted`.
//! 2. Never blocks `victory-submit`: `trigger()` uses `try_lock()` + an atomic
//!    `pending` flag so concurrent triggers coalesce cleanly.
//! 3. Pairs with chunked `resource::let_go_idle()` (2048-entry chunks releasing
//!    `TEXTURES` between chunks, calling `host::retire()` outside the lock) and
//!    deferred `texture::let_go_idle()` retirement outside the `STAGING` lock.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Instant;

use victory_core::settings::Live;

/// `VICTORY_SWEEP_ASYNC=1`: run periodic sweeps off `victory-submit` on a
/// `BELOW_NORMAL` background thread without holding `host.submitted`.
static ON: Live = Live::flag("VICTORY_SWEEP_ASYNC");

/// Telemetry: `[runs, total_us, max_us, skipped_triggers]`.
static STATS: [AtomicU64; 4] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];

/// Whether `VICTORY_SWEEP_ASYNC=1` is currently active (live-toggleable).
#[inline]
pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Snapshot of `(runs, total_us, max_us, coalesced_triggers)` for diagnostics.
#[allow(dead_code)]
pub(crate) fn stats() -> [u64; 4] {
    [
        STATS[0].load(Ordering::Relaxed),
        STATS[1].load(Ordering::Relaxed),
        STATS[2].load(Ordering::Relaxed),
        STATS[3].load(Ordering::Relaxed),
    ]
}

struct Signal {
    pending: AtomicBool,
    lock: Mutex<bool>,
    cv: Condvar,
}

impl Signal {
    fn new() -> Self {
        Self {
            pending: AtomicBool::new(false),
            lock: Mutex::new(false),
            cv: Condvar::new(),
        }
    }

    /// Requests a sweep without ever blocking the caller on the worker.
    fn trigger(&self) -> bool {
        self.pending.store(true, Ordering::Release);
        if let Ok(mut dirty) = self.lock.try_lock() {
            *dirty = true;
            self.cv.notify_one();
            true
        } else {
            STATS[3].fetch_add(1, Ordering::Relaxed);
            false
        }
    }

    /// Waits for work (or `stop` becoming true), returning `false` on shutdown.
    fn wait(&self, stop: &AtomicBool) -> bool {
        let mut dirty = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if stop.load(Ordering::Acquire) {
                return false;
            }
            if *dirty || self.pending.swap(false, Ordering::AcqRel) {
                *dirty = false;
                self.pending.store(false, Ordering::Release);
                return true;
            }
            dirty = self.cv.wait(dirty).unwrap_or_else(|e| e.into_inner());
        }
    }
}

static WORKER: OnceLock<Arc<Signal>> = OnceLock::new();

#[cfg(windows)]
fn lower_thread_priority() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };
    // SAFETY: `GetCurrentThread()` is always a valid pseudo-handle for the
    // calling thread.
    unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

#[cfg(not(windows))]
fn lower_thread_priority() {}

/// Requests an asynchronous sweep on the `victory-sweep-async` background
/// thread. Never blocks `victory-submit`.
pub(crate) fn trigger() {
    let signal = WORKER.get_or_init(|| {
        let signal = Arc::new(Signal::new());
        let worker_signal = Arc::clone(&signal);
        let _ = std::thread::Builder::new()
            .name("victory-sweep-async".into())
            .spawn(move || {
                crate::topology::pin_background("victory-sweep-async");
                lower_thread_priority();
                let never_stop = AtomicBool::new(false);
                while worker_signal.wait(&never_stop) {
                    let started = Instant::now();
                    crate::host::sweep_for_async();
                    let us = started.elapsed().as_micros() as u64;
                    STATS[0].fetch_add(1, Ordering::Relaxed);
                    STATS[1].fetch_add(us, Ordering::Relaxed);
                    STATS[2].fetch_max(us, Ordering::Relaxed);
                }
            });
        signal
    });
    let _ = signal.trigger();
}

/// Chunked pagination helper for `BTreeSet<usize>` idle scans
/// (`resource::let_go_idle` under `VICTORY_SWEEP_ASYNC=1`).
///
/// Calls `visit_chunk` repeatedly with up to `chunk_size` keys per call until
/// the entire ordered key space has been visited, advancing the cursor past the
/// last visited key even when entries are inserted or removed between chunks.
pub(crate) fn next_chunk_cursor(last_key: Option<usize>) -> Option<usize> {
    last_key.and_then(|k| k.checked_add(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    #[test]
    fn trigger_coalesces_and_re_runs_when_triggered_while_busy() {
        let signal = Arc::new(Signal::new());
        let stop = Arc::new(AtomicBool::new(false));
        let runs = Arc::new(AtomicUsize::new(0));
        let in_first = Arc::new(AtomicBool::new(false));
        let release_first = Arc::new(AtomicBool::new(false));

        let (s_w, stop_w, runs_w, in_w, rel_w) = (
            Arc::clone(&signal),
            Arc::clone(&stop),
            Arc::clone(&runs),
            Arc::clone(&in_first),
            Arc::clone(&release_first),
        );
        let handle = std::thread::spawn(move || {
            while s_w.wait(&stop_w) {
                let n = runs_w.fetch_add(1, Ordering::AcqRel);
                if n == 0 {
                    in_w.store(true, Ordering::Release);
                    while !rel_w.load(Ordering::Acquire) {
                        std::thread::yield_now();
                    }
                }
            }
        });

        // First trigger starts run #1.
        assert!(signal.trigger());
        let deadline = Instant::now() + Duration::from_secs(2);
        while !in_first.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "worker did not enter run #1");
            std::thread::yield_now();
        }

        // Multiple triggers while run #1 is executing coalesce into one
        // follow-up run (#2) and never block the caller.
        for _ in 0..8 {
            let _ = signal.trigger();
        }
        release_first.store(true, Ordering::Release);

        let deadline = Instant::now() + Duration::from_secs(2);
        while runs.load(Ordering::Acquire) < 2 {
            assert!(
                Instant::now() < deadline,
                "coalesced run #2 did not execute"
            );
            std::thread::yield_now();
        }
        assert_eq!(runs.load(Ordering::Acquire), 2);

        stop.store(true, Ordering::Release);
        {
            let _g = signal.lock.lock().unwrap();
            signal.cv.notify_one();
        }
        handle.join().unwrap();
    }

    #[test]
    fn chunked_btree_cursor_visits_every_entry_and_handles_max_key() {
        let mut set: BTreeSet<usize> = (0..5000usize).map(|i| i * 3 + 1).collect();
        set.insert(usize::MAX);
        let mut visited = Vec::new();
        let mut cursor = 0usize;
        loop {
            let chunk: Vec<usize> = set.range(cursor..).take(1024).copied().collect();
            if chunk.is_empty() {
                break;
            }
            let last = *chunk.last().unwrap();
            visited.extend(chunk);
            match next_chunk_cursor(Some(last)) {
                Some(next) => cursor = next,
                None => break,
            }
        }
        assert_eq!(visited.len(), set.len());
        assert_eq!(visited.first().copied(), Some(1));
        assert_eq!(visited.last().copied(), Some(usize::MAX));
        assert_eq!(next_chunk_cursor(None), None);
        assert_eq!(next_chunk_cursor(Some(usize::MAX)), None);
    }
}
