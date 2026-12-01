//! (lowmem #463) `VICTORY_HELD_WAKE=1` (Live, off by default): slots held back while the card
//! was full are woken only once the card is two points under the texture line
//! (`VICTORY_TEXTURE_ROOM_PERCENT`), and at most [`MOST`] a pass, the lowest first. Off, every
//! pass that found room woke every held slot at once, under the texture queue's lock; on a card
//! hovering at its line that is each pass, and most of them are refused and held again.
//!
//! The same thrash as trustno1-coder/VIctory-NVIDIA PR #3832 (KuNQil-o): on a 6 GB laptop 97.4 %
//! of the slots were held again and the queue's lock waited 546 ms each 5 s (up to 1.8 s),
//! blocking the threads recording lists. Their cure (held slots not woken early by a sample)
//! fits their queue; ours wakes on room, so the margin and the batch are ours.
//! Line: `held slots woken`.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use victory_core::settings::Live;

static ON: Live = Live::flag("VICTORY_HELD_WAKE");

/// Held slots woken a pass, at most.
pub(crate) const MOST: usize = 512;
/// Points under the line the card must be before held slots wake.
const MARGIN: u64 = 2;

/// Passes that woke slots, slots woken, passes held back by the margin.
static COUNTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

fn wake_at(percent: u64, line: u64) -> bool {
    percent + MARGIN <= line
}

/// Whether held slots may wake now (the pass found room).
pub(crate) fn may_wake() -> bool {
    if !ON.get_bool() {
        return true;
    }
    let ok = crate::resource::room_percent_now().is_none_or(|(percent, line)| wake_at(percent, line));
    if !ok {
        COUNTS[2].fetch_add(1, Relaxed);
    }
    ok
}

/// Held slots to wake at most this pass.
pub(crate) fn most() -> usize {
    if ON.get_bool() { MOST } else { usize::MAX }
}

/// `n` held slots were woken.
pub(crate) fn woke(n: usize) {
    if n == 0 || !ON.get_bool() {
        return;
    }
    let passes = COUNTS[0].fetch_add(1, Relaxed) + 1;
    let slots = COUNTS[1].fetch_add(n as u64, Relaxed) + n as u64;
    if passes.is_power_of_two() {
        tracing::info!(
            passes,
            slots,
            held_back = COUNTS[2].load(Relaxed),
            "held slots woken (VICTORY_HELD_WAKE): passes that woke them, slots, passes held back near the line"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_slots_wake_two_points_under_the_line() {
        assert!(wake_at(80, 93));
        assert!(wake_at(91, 93));
        assert!(!wake_at(92, 93));
        assert!(!wake_at(95, 93));
    }

    #[test]
    fn the_switch_is_live_and_defaults_off() {
        victory_core::settings::check_live("VICTORY_HELD_WAKE", "1", || ON.get_bool(), false, true);
    }
}
