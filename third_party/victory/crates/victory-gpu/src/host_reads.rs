//! How much of what shaders may pick from the view heap lies in the PC's memory
//! (`VICTORY_HOST_READ_COUNT=1`, off by default; a count only, nothing changes).
//!
//! A shader that picks buffers from the view heap by an index it computes (SM 6.6 dynamic
//! resources: the title's mesh programs) reads whatever copy each view stands on. Windows of
//! title memory and title buffers' copies go to the card's memory first come, up to its budget
//! (`shadow::window_card_for`, `card_for`); the rest stay in the PC's memory and are read over
//! the bus. trustno1-coder/VIctory-NVIDIA issue #4036 (RTX 5060, Nsight GPU Trace) found its
//! mesh programs waiting on such reads: 266 windows, 1,140 MB, never counted as used; moving
//! them to the card took the card's frame from 57-60 to 32 ms. This counts, once a frame in
//! the heap pass (`draw.rs` `heap_buffers`), the copies the heap's views cover and their bytes,
//! by where they are: windows on the card, windows in the PC's memory, buffer copies on the
//! card, buffer copies in the PC's memory. One line every 300 frames.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// `VICTORY_HOST_READ_COUNT=1`.
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_HOST_READ_COUNT").is_ok_and(|v| v.trim() == "1"))
}

/// Since the last line: (copies, bytes) per class: window on the card, window in the PC,
/// buffer copy on the card, buffer copy in the PC; then the passes counted.
static COUNTS: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];

/// Frames between lines.
const EVERY: u64 = 300;

/// One span the heap pass readies: the copy is a window or not, on the card or not, `bytes`
/// of it covered by the heap's views.
pub(crate) fn note(window: bool, on_card: bool, bytes: u64) {
    let class = usize::from(!window) * 2 + usize::from(!on_card);
    COUNTS[2 * class].fetch_add(1, Relaxed);
    COUNTS[2 * class + 1].fetch_add(bytes, Relaxed);
}

/// After a heap pass: the line, every [`EVERY`] passes.
pub(crate) fn pass_done() {
    let passes = COUNTS[8].fetch_add(1, Relaxed) + 1;
    if passes < EVERY {
        return;
    }
    let mut c = [0u64; 9];
    for (k, x) in COUNTS.iter().enumerate() {
        c[k] = x.swap(0, Relaxed);
    }
    let per = |k: usize| c[k] / c[8].max(1);
    let mb = |k: usize| (c[k] / c[8].max(1)) as f64 / (1u64 << 20) as f64;
    tracing::info!(
        "host reads (VICTORY_HOST_READ_COUNT): heap-picked copies a pass over {} passes: windows on the card {} ({:.1} MB), \
         windows in the PC's memory {} ({:.1} MB), buffer copies on the card {} ({:.1} MB), buffer copies in the PC's memory {} ({:.1} MB)",
        c[8],
        per(0),
        mb(1),
        per(2),
        mb(3),
        per(4),
        mb(5),
        per(6),
        mb(7),
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn spans_land_in_their_class() {
        let before: Vec<u64> = super::COUNTS.iter().map(|c| c.load(super::Relaxed)).collect();
        super::note(true, false, 100);
        super::note(false, true, 7);
        let after: Vec<u64> = super::COUNTS.iter().map(|c| c.load(super::Relaxed)).collect();
        assert_eq!(after[2] - before[2], 1, "a window in the PC's memory");
        assert_eq!(after[3] - before[3], 100);
        assert_eq!(after[4] - before[4], 1, "a buffer copy on the card");
        assert_eq!(after[5] - before[5], 7);
    }
}
