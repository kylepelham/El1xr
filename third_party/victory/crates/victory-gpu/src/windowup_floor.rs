//! (lowmem #463) `VICTORY_WINDOW_OVERFLOW_FLOOR_MB=N` (Live, 0 by default: off): while the
//! system's free commit is under N MB, a window copy that finds the window upload pool full
//! (`crate::windowup`, `VICTORY_CARD_WINDOW_UPLOAD_MB`) gets no slab of its own: it waits for a
//! pooled slab to drain instead, through `VICTORY_UPLOAD_REFUSAL_SURVIVE` (its shared 150 ms a
//! frame; then the window's pages are left to be sent again).
//!
//! savereload r2: each save load spikes private +3-4 GB for ~10 s; the pool reaches its 512 MB
//! and makes 155-270 overflow slabs of about 1 MB each, on a PC (Joe's) with 42 MB of commit
//! free: those were the refusals at `shadow.rs::copy_to_chunk`. Without
//! `VICTORY_UPLOAD_REFUSAL_SURVIVE` the floor does nothing (a refusal there would end the run).
//! Counted on the ram line's window upload part: `not made under the commit floor N`.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use victory_core::settings::Live;

static FLOOR: Live = Live::new("VICTORY_WINDOW_OVERFLOW_FLOOR_MB", mb_bits);

/// Overflow slabs not made under the floor.
static HELD: AtomicU64 = AtomicU64::new(0);

fn mb_bits(value: Option<&str>) -> u64 {
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map_or(0, |mb| mb.saturating_mul(1 << 20))
}

/// Whether an overflow slab waits: a floor set, free commit under it, and the survive path on
/// to take the refusal.
fn waits(floor: u64, free: impl FnOnce() -> u64, survive: bool) -> bool {
    floor > 0 && survive && free() < floor
}

/// Whether the overflow slab asked for now is not made (counted).
pub(crate) fn holds_overflow() -> bool {
    let held = waits(FLOOR.get(), crate::commitline::free_commit, crate::upload_survive::on());
    if held {
        HELD.fetch_add(1, Relaxed);
    }
    held
}

/// For the window line: overflow slabs not made since the start.
pub(crate) fn held() -> u64 {
    HELD.load(Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_live_and_defaults_off() {
        victory_core::settings::check_live("VICTORY_WINDOW_OVERFLOW_FLOOR_MB", "4096", || FLOOR.get(), 0, 4 << 30);
    }

    #[test]
    fn an_overflow_waits_only_under_the_floor_and_with_the_survive_path() {
        let gb = 1u64 << 30;
        assert!(waits(4 * gb, || gb, true));
        assert!(!waits(4 * gb, || 4 * gb, true), "commit to spare");
        assert!(!waits(4 * gb, || gb, false), "no survive path: the slab is made as before");
        assert!(!waits(0, || panic!("not asked when off"), true));
    }
}
