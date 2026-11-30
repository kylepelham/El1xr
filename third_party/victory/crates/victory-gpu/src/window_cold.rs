//! (El1xr, gpufast) Windows the CPU writes stay in the PC's memory
//! (`VICTORY_CARD_WINDOWS_COLD=1`; off by default).
//!
//! A window outside buffers that gets a card side under
//! `VICTORY_CARD_WINDOW_UPLOAD=1` keeps no CPU side: every page the CPU writes
//! again goes up through the window upload pool before the draws that read
//! it. Measured on the RTX 5090 at the dock (gpufast round 11, launcher pin
//! unset, back to back on one build): windows up to 4,096 MB ran 10.6 fps
//! with 1,712 windows on the card, 2,016 upload pool overflow allocations and
//! 2,081 MB sent from chunks per ram line; capped at 1,536 MB, 16.8 fps with
//! 1,283 windows, 578 overflow allocations and 659 MB. The buffers' copies
//! were the same 3,410 in both. Both runs held the same card copies at
//! world+25 s: the windows past 1,536 MB are those made in the world, which
//! the CPU writes again.
//!
//! With the switch a window goes to the card only while the world loads; one
//! made after the world's first frame stays in the PC's memory, where draws
//! read what the CPU wrote with no upload. A card window whose pages the CPU
//! sent up past [`HOT_TIMES`] its size since the world's first frame is
//! remembered by its 1 MiB cell: once let go (idle), it comes back in the PC's
//! memory too. Windows made while loading and never written again keep their
//! card side.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// A card window sent up past this many times its own size after the world's
/// first frame is hot.
const HOT_TIMES: u64 = 2;

/// Cells of title memory the sent bytes are counted by (1 MiB, the windows'
/// own size with the launcher's `VICTORY_WINDOW_KB=1024`).
const CELL_SHIFT: u32 = 20;

/// Counters for that many cells, by address modulo their number (64 GiB of
/// title memory without two cells sharing one).
const CELLS: usize = 1 << 16;

/// Whether the switch is on.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_CARD_WINDOWS_COLD").is_ok_and(|v| v.trim() == "1"))
}

/// Bytes sent up from chunks after the world's first frame, by cell.
static SENT: [AtomicU64; CELLS] = [const { AtomicU64::new(0) }; CELLS];

/// Windows kept in the PC's memory: made after the world's first frame
/// (count, bytes), by their cell's record (count, bytes); cells found hot.
pub(crate) static KEPT: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

fn cell(start: u64) -> usize {
    ((start >> CELL_SHIFT) as usize) % CELLS
}

/// Why a window stays in the PC's memory, if it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Keep {
    /// Made after the world's first frame.
    InWorld,
    /// Its cell was sent up past [`HOT_TIMES`] its size.
    Hot,
}

/// The rule: `sent` bytes sent up from the window's cell after the world's
/// first frame, `len` the window's size, `in_world` the world's first frame
/// seen.
pub(crate) fn rule(in_world: bool, sent: u64, len: u64) -> Option<Keep> {
    if sent > len.saturating_mul(HOT_TIMES) {
        Some(Keep::Hot)
    } else if in_world {
        Some(Keep::InWorld)
    } else {
        None
    }
}

/// Whether the window of `len` bytes at `start` stays off the card (and is
/// counted when it does). Always `false` with the switch off.
pub(crate) fn keep_in_pc(start: u64, len: u64) -> bool {
    if !on() {
        return false;
    }
    let sent = SENT[cell(start)].load(Relaxed);
    match rule(crate::load_rate::in_world(), sent, len) {
        Some(Keep::InWorld) => {
            KEPT[0].fetch_add(1, Relaxed);
            KEPT[1].fetch_add(len, Relaxed);
            true
        }
        Some(Keep::Hot) => {
            KEPT[2].fetch_add(1, Relaxed);
            KEPT[3].fetch_add(len, Relaxed);
            true
        }
        None => false,
    }
}

/// `n` bytes of the card window of `len` bytes at `start` sent up from a
/// chunk (`Shadow::copy_to_chunk`).
pub(crate) fn sent(start: u64, len: u64, n: u64) {
    if !on() || !crate::load_rate::in_world() {
        return;
    }
    let before = SENT[cell(start)].fetch_add(n, Relaxed);
    let limit = len.saturating_mul(HOT_TIMES);
    if before <= limit && before + n > limit {
        KEPT[4].fetch_add(1, Relaxed);
    }
}

/// The ram line's part, with the switch on.
pub(crate) fn line() -> String {
    if !on() {
        return String::new();
    }
    format!(
        "; windows kept in the PC's memory (VICTORY_CARD_WINDOWS_COLD): made in the world {} ({} MB), by a hot cell {} ({} MB); card windows found hot {}",
        KEPT[0].load(Relaxed),
        KEPT[1].load(Relaxed) >> 20,
        KEPT[2].load(Relaxed),
        KEPT[3].load(Relaxed) >> 20,
        KEPT[4].load(Relaxed),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loading_windows_keep_their_card_side() {
        assert_eq!(rule(false, 0, 1 << 20), None);
        assert_eq!(rule(false, 2 << 20, 1 << 20), None);
    }

    #[test]
    fn windows_made_in_the_world_stay_in_the_pc() {
        assert_eq!(rule(true, 0, 1 << 20), Some(Keep::InWorld));
    }

    #[test]
    fn a_cell_sent_past_twice_its_size_is_hot() {
        assert_eq!(rule(false, (2 << 20) + 1, 1 << 20), Some(Keep::Hot));
        assert_eq!(rule(true, 3 << 20, 1 << 20), Some(Keep::Hot));
    }

    #[test]
    fn cells_are_one_mib_and_wrap() {
        assert_eq!(cell(0x1_0000_0000), cell(0x1_000f_ffff));
        assert_ne!(cell(0x1_0000_0000), cell(0x1_0010_0000));
        assert_eq!(cell(0), cell((CELLS as u64) << CELL_SHIFT));
    }

    #[test]
    fn the_switch_is_registered() {
        assert!(victory_core::settings::info("VICTORY_CARD_WINDOWS_COLD").is_some());
    }
}
