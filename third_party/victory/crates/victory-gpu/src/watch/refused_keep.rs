//! (cpuhot, #469) `VICTORY_REFUSED_KEEP=1` (live; off by default): a range the
//! kernel refused a write-watch asking for (`GetWriteWatch` failed: not all
//! write-watched memory of one reservation) is not asked about again by the
//! submission's asking (`ask_once` under `VICTORY_WATCH_RESERVATION=1`) for
//! the rest of its [`STAND_FRAMES`]-frame stretch, unless title memory over
//! it is remapped meanwhile ([`forget`]).
//!
//! The reservation asking asks a joined group, and when the kernel refuses
//! it, each of its pieces on its own; refused pieces are asked again by every
//! submission (29-64 a frame), though nothing about them changed. A refusal
//! kept costs no correctness: a range the asking does not answer for is left
//! out of what it stands for, and a refresh of it asks the kernel itself, as
//! it does for every refused range today. Every [`STAND_FRAMES`] frames all
//! are asked again, in case memory changed with nobody telling.
//!
//! Ported from trustno1-coder/VIctory-NVIDIA `897b0f92` (`VICTORY_REFUSED_KEEP`,
//! there on by default, thread-local sets); here one set behind a lock taken
//! only while the switch is on, and remaps instead of allocations clear it.

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use victory_core::settings::Live;

/// Frames a refusal stands for at most.
pub(super) const STAND_FRAMES: u64 = 64;

pub(super) fn on() -> bool {
    static ON: Live = Live::flag("VICTORY_REFUSED_KEEP");
    ON.get_bool()
}

/// The refused ranges (64 KiB pages, first and past the last) and the
/// stretch they stand in.
struct Kept {
    stand: u64,
    ranges: Option<HashSet<(usize, usize)>>,
}

/// Since the last line: askings refused, their microseconds, askings not made.
static STATS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// One set of refusals; the tests make their own.
struct Book(Mutex<Kept>);

static BOOK: Book = Book::new();

impl Book {
    const fn new() -> Self {
        Book(Mutex::new(Kept {
            stand: u64::MAX,
            ranges: None,
        }))
    }

    fn with<T>(&self, stand: u64, f: impl FnOnce(&mut HashSet<(usize, usize)>) -> T) -> T {
        let mut k = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let fresh = k.stand != stand;
        k.stand = stand;
        let ranges = k.ranges.get_or_insert_with(HashSet::new);
        if fresh {
            ranges.clear();
        }
        f(ranges)
    }

    /// Whether `[first, last)` stands refused in stretch `stand` (counted when it does).
    fn skip(&self, on: bool, stand: u64, first: usize, last: usize) -> bool {
        if !on {
            return false;
        }
        let skipped = self.with(stand, |r| r.contains(&(first, last)));
        if skipped {
            STATS[2].fetch_add(1, Relaxed);
        }
        skipped
    }

    fn refused(&self, on: bool, stand: u64, first: usize, last: usize, asked: std::time::Instant) {
        STATS[0].fetch_add(1, Relaxed);
        STATS[1].fetch_add(asked.elapsed().as_micros() as u64, Relaxed);
        if on {
            self.with(stand, |r| r.insert((first, last)));
        }
    }

    /// Refusals overlapping pages `[a, b)` are dropped.
    fn forget(&self, a: usize, b: usize) {
        let mut k = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ranges) = k.ranges.as_mut()
            && !ranges.is_empty()
        {
            ranges.retain(|&(first, last)| last <= a || b <= first);
        }
    }
}

fn stand() -> u64 {
    crate::frame::current() / STAND_FRAMES
}

/// Whether `[first, last)` (64 KiB pages) is to be left unasked.
pub(super) fn skip(first: usize, last: usize) -> bool {
    BOOK.skip(on(), stand(), first, last)
}

/// The kernel refused `[first, last)` (64 KiB pages), asked at `asked`.
pub(super) fn refused(first: usize, last: usize, asked: std::time::Instant) {
    BOOK.refused(on(), stand(), first, last, asked);
}

/// Title memory `[at, at + len)` (bytes) was remapped: refusals over it are asked again.
pub(super) fn forget(at: usize, len: usize) {
    if len == 0 || !on() {
        return;
    }
    BOOK.forget(
        at / super::PAGE,
        at.saturating_add(len).div_ceil(super::PAGE),
    );
}

pub(super) fn line(frames: f64) {
    let [refused, us, skipped] = STATS.each_ref().map(|n| n.swap(0, Relaxed) as f64);
    if frames > 0.0 && (refused > 0.0 || skipped > 0.0) {
        tracing::info!(
            "write-watch refusals per frame (VICTORY_REFUSED_KEEP={}): {:.1} askings the kernel refused in {:.3} ms, \
             {:.1} not asked again (refused earlier in this {STAND_FRAMES}-frame stretch)",
            u8::from(on()),
            refused / frames,
            us / frames / 1000.0,
            skipped / frames
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_stands_for_its_stretch_until_memory_over_it_is_remapped() {
        let book = Book::new();
        let now = std::time::Instant::now();
        book.refused(true, 7, 100, 110, now);
        assert!(book.skip(true, 7, 100, 110));
        // Another range, even one inside it, is asked.
        assert!(!book.skip(true, 7, 100, 105));
        // Switched off, it is asked.
        assert!(!book.skip(false, 7, 100, 110));
        // The next stretch asks everything again.
        assert!(!book.skip(true, 8, 100, 110));
        book.refused(true, 8, 100, 110, now);
        // A remap elsewhere leaves it; one over its last page clears it.
        book.forget(200, 201);
        book.forget(90, 100);
        assert!(book.skip(true, 8, 100, 110));
        book.forget(109, 110);
        assert!(!book.skip(true, 8, 100, 110));
    }

    #[test]
    fn refused_while_off_nothing_is_kept() {
        let book = Book::new();
        book.refused(false, 3, 1, 2, std::time::Instant::now());
        assert!(!book.skip(true, 3, 1, 2));
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_REFUSED_KEEP", "1", on, false, true);
    }
}
