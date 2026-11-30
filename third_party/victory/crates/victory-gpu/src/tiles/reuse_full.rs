//! (lowmem #463) `VICTORY_TILES_REUSE_FULL=1` (Live, off by default): while the card has no
//! room for more host copies, the held levels of a texture made level by level still get tiles
//! from the free holes of the pool's existing heaps, the packed tail and smallest levels first;
//! no new heap is made for them. Off, they got none until the card had room (black).
//!
//! The tiles already belong to the pool, so the card's memory in use does not grow. Concept from
//! Androtim/MiniVI PR #205 (GPL-3.0; `VICTORY_TILES_REUSE_FULL` there, on by default); the
//! code is ours. Line: `tile levels mapped into existing pool holes while the card is full`.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use victory_core::settings::Live;

static ON: Live = Live::flag("VICTORY_TILES_REUSE_FULL");

thread_local! {
    /// Set while levels are mapped from existing holes only.
    static NO_GROW: Cell<bool> = const { Cell::new(false) };
}

static REUSED: AtomicU64 = AtomicU64::new(0);

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Whether the pool may make a new heap now.
pub(crate) fn may_grow() -> bool {
    !NO_GROW.get()
}

/// Runs `map` with new heaps forbidden.
pub(crate) fn existing_only<T>(map: impl FnOnce() -> T) -> T {
    let before = NO_GROW.replace(true);
    let out = map();
    NO_GROW.set(before);
    out
}

/// Orders the levels to map (subresource, tiles, own level) for holes only: the packed tail
/// and the smallest levels first, so a view's first level moves up without gaps.
pub(crate) fn order<T>(wanted: &mut [T]) {
    if !may_grow() {
        wanted.reverse();
    }
}

/// Counts levels mapped from holes.
pub(crate) fn mapped(levels: u32) {
    if levels == 0 {
        return;
    }
    let n =
        REUSED.fetch_add(u64::from(levels.count_ones()), Relaxed) + u64::from(levels.count_ones());
    if n.is_power_of_two() || n == u64::from(levels.count_ones()) {
        tracing::info!(
            so_far = n,
            "tile levels mapped into existing pool holes while the card is full (VICTORY_TILES_REUSE_FULL)"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holes_only_while_asked_and_smallest_first() {
        assert!(may_grow());
        let mut wanted = [0, 1, 2, 9];
        order(&mut wanted);
        assert_eq!(wanted, [0, 1, 2, 9]);
        existing_only(|| {
            assert!(!may_grow());
            order(&mut wanted);
        });
        assert_eq!(wanted, [9, 2, 1, 0]);
        assert!(may_grow());
    }

    #[test]
    fn the_switch_is_live_and_defaults_off() {
        victory_core::settings::check_live(
            "VICTORY_TILES_REUSE_FULL",
            "1",
            || ON.get_bool(),
            false,
            true,
        );
    }
}
