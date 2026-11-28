//! (racefix, #57) `VICTORY_PARTIAL_WRITE_REREAD=1` (Live; off by default):
//! when a partly mapped staged texture (`!committed(memory, size)`, e.g. a
//! streamed texture whose lower mips are mapped while higher mips are still
//! unmapped placeholders) has a write observed by the page guards
//! (`watch::writes` reports a stamp newer than `last.asked`, such as a
//! DirectStorage write completing into already-mapped physical pages), read
//! and detile it immediately instead of letting the 30-frame partial window
//! (`partial_grown::holds`) swallow the write.
//!
//! Without it:
//! 1. Frame F reads the partly mapped texture while DirectStorage is still
//!    writing its mapped mips (zeros or torn bytes) and sets `last.partial = Some(F)`.
//! 2. DirectStorage finishes writing those already-mapped pages and opens
//!    their guards (`kernel_will_write` / `open`). `mapped_bytes` does NOT grow
//!    (those pages were already mapped at frame F).
//! 3. Frame F+1 calls `watch::writes` -> sees the write (`unwritten == false`),
//!    advances `last.asked = now` (consuming the write stamp), and then
//!    `partial_grown::holds` returns `true` and returns `0` without reading or
//!    restoring `last.asked`.
//! 4. The texture stays black or torn for the rest of the 30-frame window AND
//!    then waits for its next `hash_every` blind-hash turn (30-38 frames, >1 s)
//!    even though DirectStorage already signaled `IsComplete() == true` and
//!    the guards detected the write.
//!
//! Not in any shader or pipeline cache key.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use victory_core::settings::Live;

static ON: Live = Live::flag("VICTORY_PARTIAL_WRITE_REREAD");
static SAID: AtomicBool = AtomicBool::new(false);

/// Since start: bypass reads triggered, of them reads that found new bytes, bytes read.
static STATS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

#[cfg(test)]
thread_local! {
    static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether `VICTORY_PARTIAL_WRITE_REREAD=1` is active.
pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED.with(std::cell::Cell::get) {
        return forced;
    }
    let on = ON.get_bool();
    if on && !SAID.swap(true, Relaxed) {
        tracing::info!(
            "partial write reread (VICTORY_PARTIAL_WRITE_REREAD=1): partly mapped textures re-read immediately when guards observe a write"
        );
    }
    on
}

/// Whether `partial_grown::holds` should be bypassed because `watch::writes`
/// observed a real write/remap to the partly mapped texture's mapped pages
/// since `asked_before` (`!unseen && asked_before != 0`).
pub(super) fn bypass_hold(on: bool, guard_saw_write: bool) -> bool {
    on && guard_saw_write
}

/// Records a bypassed partial read (and whether its hash changed).
pub(super) fn note_read(changed: bool, bytes: usize) {
    let reads = STATS[0].fetch_add(1, Relaxed) + 1;
    if changed {
        STATS[1].fetch_add(1, Relaxed);
    }
    let total_bytes = STATS[2].fetch_add(bytes as u64, Relaxed) + bytes as u64;
    if reads <= 8 || reads.is_power_of_two() {
        tracing::info!(
            reads,
            changed = STATS[1].load(Relaxed),
            read_mb = total_bytes >> 20,
            "partial write reread (VICTORY_PARTIAL_WRITE_REREAD=1): partly mapped texture re-read on guard-seen write"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::texture::partial_grown::{self, Grown};

    /// Model of `Staging::refresh_timed`'s guarded + partly mapped path:
    /// models `last.asked`, `last.partial`, `last.grown`, `last.hash`,
    /// `watch::writes`, and DirectStorage writing into already-mapped pages.
    struct PartialModel {
        /// Current version of bytes in title memory (0 = zeros before DirectStorage).
        mem_ver: u64,
        /// Monotonic guard write stamp updated whenever DirectStorage completes a write.
        guard_stamp: u64,
        /// Monotonic asking counter.
        asking: u64,
        /// Mapped bytes (constant when DirectStorage writes into already-mapped pages).
        mapped: u64,
        /// `Staging::last` fields.
        last_asked: u64,
        last_partial: Option<u64>,
        last_grown: Grown,
        last_detiled_ver: u64,
        hash_every: u64,
    }

    impl PartialModel {
        fn new(mapped: u64) -> Self {
            Self {
                mem_ver: 0,
                guard_stamp: 1,
                asking: 1,
                mapped,
                last_asked: 0,
                last_partial: None,
                last_grown: Grown::default(),
                last_detiled_ver: 0,
                hash_every: 8,
            }
        }

        /// DirectStorage finishes writing `ver` into already-mapped physical pages
        /// and calls `kernel_will_write` -> `watch::open()`.
        fn dstorage_write(&mut self, ver: u64) {
            self.mem_ver = ver;
            self.asking += 1;
            self.guard_stamp = self.asking;
        }

        /// Simulates one submission's `Staging::refresh_timed` at `frame`.
        /// Returns whether the texture was actually read & detiled with `mem_ver`.
        fn refresh(&mut self, frame: u64, partial_grown_on: bool, write_reread_on: bool) -> bool {
            self.asking += 1;
            let now = self.asking;
            let asked_before = self.last_asked;
            let unwritten = asked_before != 0 && self.guard_stamp <= asked_before;
            self.last_asked = now;
            let turn = frame.is_multiple_of(self.hash_every);
            if unwritten && !turn {
                return false;
            }
            let guard_saw_write = !unwritten && asked_before != 0;
            let bypass = bypass_hold(write_reread_on, guard_saw_write);
            if !bypass
                && partial_grown::holds(
                    self.last_partial,
                    frame,
                    partial_grown_on,
                    &mut self.last_grown,
                    || self.mapped,
                )
            {
                if self.last_grown.waiting() {
                    self.last_asked = asked_before;
                }
                return false;
            }
            if partial_grown_on {
                let early = self
                    .last_partial
                    .is_some_and(|at| frame < at + partial_grown::WINDOW);
                partial_grown::read(&mut self.last_grown, self.mapped, early);
            }
            self.last_partial = Some(frame);
            if self.last_detiled_ver != self.mem_ver {
                self.last_detiled_ver = self.mem_ver;
                return true;
            }
            false
        }
    }

    /// Deterministic repro: frame 100 reads a partly mapped texture while
    /// DirectStorage has not finished writing (all zeros). DirectStorage
    /// finishes before frame 101 and opens the page guards.
    ///
    /// Off: frame 101 consumes `last.asked` and `partial_grown::holds` returns
    /// early, leaving the texture black for >= 30 frames (even with
    /// `VICTORY_PARTIAL_GROWN=1`).
    /// On: frame 101 catches the DirectStorage write immediately (0 frames lag).
    #[test]
    fn dstorage_write_to_mapped_mip_of_partial_texture_lost_when_off_and_caught_when_on() {
        for partial_grown_on in [false, true] {
            // OFF: reproduces >= 30 frames stale/black after DirectStorage completes.
            let mut off = PartialModel::new(64 << 10);
            off.refresh(100, partial_grown_on, false);
            assert_eq!(off.last_detiled_ver, 0);
            off.dstorage_write(1);
            let mut first_seen_off = None;
            for f in 101..150 {
                off.refresh(f, partial_grown_on, false);
                if off.last_detiled_ver == 1 {
                    first_seen_off = Some(f);
                    break;
                }
            }
            assert!(
                first_seen_off.is_some_and(|f| f >= 130),
                "off (partial_grown={partial_grown_on}) must reproduce >=30-frame stale window, saw {first_seen_off:?}"
            );

            // ON: caught on frame 101 immediately.
            let mut on = PartialModel::new(64 << 10);
            on.refresh(100, partial_grown_on, true);
            assert_eq!(on.last_detiled_ver, 0);
            on.dstorage_write(1);
            assert!(on.refresh(101, partial_grown_on, true));
            assert_eq!(on.last_detiled_ver, 1);
        }
    }

    /// Randomized 500-round model: random start frame, random DirectStorage
    /// completion lag inside the 30-frame window, multiple sequential writes,
    /// and both `VICTORY_PARTIAL_GROWN=0/1`.
    #[test]
    fn randomized_partial_dstorage_writes_never_swallowed_when_on() {
        let mut rng = 0xD570_4A6E_9988_7766u64;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };

        let mut off_stale_frames = 0u64;
        let mut on_stale_frames = 0u64;

        for _ in 0..500 {
            let start_frame = 10 + (next() % 500);
            let grown_on = (next() % 2) == 1;
            let lag = 1 + (next() % 25);
            let mut off = PartialModel::new(64 << 10);
            let mut on = PartialModel::new(64 << 10);
            off.refresh(start_frame, grown_on, false);
            on.refresh(start_frame, grown_on, true);

            let mut ver = 0u64;
            let write_at = start_frame + lag;
            let second_write_at = write_at + 1 + (next() % 10);
            for f in (start_frame + 1)..=(start_frame + 60) {
                if f == write_at || f == second_write_at {
                    ver += 1;
                    off.dstorage_write(ver);
                    on.dstorage_write(ver);
                }
                off.refresh(f, grown_on, false);
                on.refresh(f, grown_on, true);
                if off.last_detiled_ver != ver {
                    off_stale_frames += 1;
                }
                if on.last_detiled_ver != ver {
                    on_stale_frames += 1;
                }
            }
        }
        assert!(
            off_stale_frames > 1000,
            "off must reproduce heavy stale frames ({off_stale_frames})"
        );
        assert_eq!(
            on_stale_frames, 0,
            "on: zero stale frames after guard-detected DirectStorage writes"
        );
    }
}
