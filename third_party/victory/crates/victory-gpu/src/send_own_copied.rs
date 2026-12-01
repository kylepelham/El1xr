//! (submitpipe, #480) `VICTORY_SEND_OWN_COPIED=1` (Live, off by default; acts only with
//! `VICTORY_SEND_OWN=1`): only the card copies whose sends touch a 64 KiB block that a title
//! buffer copy (`HostList::defer_copy`) wrote in the last [`FRAMES`] frames take their bytes into
//! memory of the submission's own; the others send straight out of their CPU sides, as with
//! `VICTORY_SEND_OWN=0`.
//!
//! Ported by hand from trustno1 PR #3726 (remijn, `send::own_copied`, `note_copied`,
//! `copied_lately`). The case the own memory exists for is "a value copied to a buffer, a draw
//! that reads it", twice in a row in submissions prepared while the first is still in the air:
//! the title's own copies, which we replay at preparing. The title's CPU writes do not change
//! bytes the card is reading, as on the console. Upstream, an RTX 3080 went from 21.1 to
//! 21.8 fps (preparing 35.1 -> 32.9 ms) against `SEND_OWN=1`.
//!
//! Risk: a send of bytes the title's CPU wrote while an earlier submission that reads them is
//! still queued reads the newer bytes, as with `SEND_OWN=0` (the launcher's setting).

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_SEND_OWN_COPIED");

/// How many frames a block a copy wrote keeps its sends in own memory: past every submission
/// that may still be in the air (the relay's two frames).
const FRAMES: u64 = 8;

/// Blocks of this size are noted.
const BLOCK_SHIFT: u32 = 16;

/// Map size above which blocks no copy wrote for [`FRAMES`] frames are dropped.
const PRUNE_AT: usize = 4096;

/// The 64 KiB blocks of title memory the title's buffer copies wrote, and the frame they last did.
static COPIED: Mutex<Option<HashMap<usize, u64>>> = Mutex::new(None);

/// Copies taken into own memory, copies sent straight from their CPU sides, since the last line.
static COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Whether the filter acts.
pub(crate) fn on() -> bool {
    crate::send_own::on() && ON.get_bool()
}

fn blocks(at: usize, len: usize) -> std::ops::RangeInclusive<usize> {
    at >> BLOCK_SHIFT..=(at + len - 1) >> BLOCK_SHIFT
}

fn note_in(map: &mut HashMap<usize, u64>, frame: u64, at: usize, len: usize) {
    for block in blocks(at, len) {
        map.insert(block, frame);
    }
    if map.len() > PRUNE_AT {
        map.retain(|_, f| frame.saturating_sub(*f) <= FRAMES);
    }
}

fn lately_in(map: &HashMap<usize, u64>, frame: u64, at: usize, len: usize) -> bool {
    len != 0
        && blocks(at, len).any(|b| {
            map.get(&b)
                .is_some_and(|f| frame.saturating_sub(*f) <= FRAMES)
        })
}

/// A title buffer copy writes `[at, at + len)`.
pub(crate) fn note_copied(at: usize, len: usize) {
    if len == 0 || !on() {
        return;
    }
    let frame = crate::queue::presented();
    let mut map = COPIED.lock().unwrap_or_else(|e| e.into_inner());
    note_in(map.get_or_insert_with(HashMap::new), frame, at, len);
}

/// Whether any of `ranges` (offsets in the copy starting at `start`) touches a block a title
/// buffer copy wrote lately; counted.
pub(crate) fn wanted(start: usize, ranges: &[(usize, usize)]) -> bool {
    let frame = crate::queue::presented();
    let map = COPIED.lock().unwrap_or_else(|e| e.into_inner());
    let hit = map.as_ref().is_some_and(|m| {
        ranges
            .iter()
            .any(|&(a, b)| b > a && lately_in(m, frame, start + a, b - a))
    });
    COUNTS[usize::from(!hit)].fetch_add(1, Relaxed);
    hit
}

/// With the send-own line.
pub(crate) fn line(frames: f64) {
    let [own, direct] = [0, 1].map(|i| COUNTS[i].swap(0, Relaxed) as f64 / frames);
    if on() {
        tracing::info!(
            "send own copied per frame (VICTORY_SEND_OWN_COPIED=1): {own:.1} card copies taken into own memory \
             (a title buffer copy wrote them lately), {direct:.1} sent straight from their CPU sides"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{FRAMES, lately_in, note_in};
    use std::collections::HashMap;

    #[test]
    fn a_block_counts_as_copied_for_eight_frames() {
        let mut m = HashMap::new();
        note_in(&mut m, 10, 0x12_0000 + 100, 0x1_0000);
        assert!(lately_in(&m, 10, 0x12_0000, 1));
        assert!(
            lately_in(&m, 10, 0x13_0000, 1),
            "the copy reaches into the next block"
        );
        assert!(!lately_in(&m, 10, 0x14_0000, 1));
        assert!(lately_in(&m, 10 + FRAMES, 0x12_ffff, 1));
        assert!(!lately_in(&m, 11 + FRAMES, 0x12_0000, 1));
        assert!(!lately_in(&m, 10, 0x12_0000, 0), "an empty range");
    }

    #[test]
    fn old_blocks_go_when_the_map_grows() {
        let mut m = HashMap::new();
        for i in 0..=super::PRUNE_AT {
            note_in(&mut m, 1, i << 16, 1);
        }
        note_in(&mut m, 100, 0x7fff_0000, 1);
        assert_eq!(m.len(), 1);
    }
}
