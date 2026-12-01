//! (watchcut, #448) Where the heap-sync pass's time goes ([`super::sync_heaps`]), with or
//! without `VICTORY_HEAP_SYNC_4K`: one line per frame-meter cadence, always on (a few clock
//! reads per heap and per page).
//!
//! Batch 10 found the 4 KiB pass looking at 66-85% fewer slots with no fall in `sync_heaps`:
//! the reading and comparing it cuts is a small part of the pass.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Heap-cap watch and the early buffer-ranges refresh of every heap.
pub(super) const CAP: usize = 0;
/// Taking the changed pages (`Tracked::take` / `take_4k`, retries).
pub(super) const TAKE: usize = 1;
/// The capped heaps' notes and buffer-ranges refresh after the take.
pub(super) const NOTES: usize = 2;
/// Which slots are left to their draws (`not_left_to_draws`), and with the switch the
/// pending slots' poll.
pub(super) const NOT_LEFT: usize = 3;
/// Reading, comparing and mirroring.
pub(super) const READ: usize = 4;
/// Waiting for the shader heaps' lock.
pub(super) const LOCK: usize = 5;
/// Passes.
pub(super) const PASSES: usize = 6;

static PARTS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

/// Adds the microseconds since `began` to `part`.
#[inline]
pub(super) fn since(part: usize, began: std::time::Instant) {
    PARTS[part].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
}

/// Per way a take was answered (`watch::take_path`: none, journal, published, guards,
/// kernel): takes and nanoseconds; and bytes of heap taken.
static PATHS: [[AtomicU64; 2]; 5] = [const { [const { AtomicU64::new(0) }; 2] }; 5];
static TAKEN_BYTES: AtomicU64 = AtomicU64::new(0);

/// A take of `bytes` of heap that began at `began`, answered the way the last `watch::writes`
/// on this thread was.
pub(super) fn took(began: std::time::Instant, bytes: usize) {
    let path = crate::watch::take_path::take() as usize;
    if let Some([n, ns]) = PATHS.get(path) {
        n.fetch_add(1, Relaxed);
        ns.fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
    }
    TAKEN_BYTES.fetch_add(bytes as u64, Relaxed);
}

pub(super) fn pass() {
    PARTS[PASSES].fetch_add(1, Relaxed);
}

/// With the frame line.
pub(super) fn line(frames: f64) {
    let p = PARTS.each_ref().map(|n| n.swap(0, Relaxed) as f64 / frames);
    if frames <= 0.0 || p[PASSES] == 0.0 {
        return;
    }
    let ms = |i: usize| p[i] / 1e6;
    let paths = PATHS.each_ref().map(|[n, ns]| (n.swap(0, Relaxed) as f64 / frames, ns.swap(0, Relaxed) as f64 / frames / 1e6));
    let taken = TAKEN_BYTES.swap(0, Relaxed) as f64 / frames;
    tracing::info!(
        "heap-sync takes per frame by way answered: {:.1} MB of heap taken; kernel {:.1} takes {:.2} ms, guards {:.1} takes \
         {:.2} ms, guards' published blocks {:.1} takes {:.2} ms, journal (asked ahead) {:.1} takes {:.2} ms, none {:.1} takes {:.2} ms",
        taken / 1e6,
        paths[4].0,
        paths[4].1,
        paths[3].0,
        paths[3].1,
        paths[2].0,
        paths[2].1,
        paths[1].0,
        paths[1].1,
        paths[0].0,
        paths[0].1
    );
    tracing::info!(
        "heap-sync pass parts per frame (VICTORY_HEAP_SYNC_4K={}): {:.1} passes; heap lock {:.2} ms, cap watch and \
         buffer refresh {:.2} ms, taking changed pages {:.2} ms, cap notes and buffer refresh {:.2} ms, \
         slots left to draws {:.2} ms, reading comparing and mirroring {:.2} ms",
        u8::from(super::sync_4k::on()),
        p[PASSES],
        ms(LOCK),
        ms(CAP),
        ms(TAKE),
        ms(NOTES),
        ms(NOT_LEFT),
        ms(READ)
    );
}
