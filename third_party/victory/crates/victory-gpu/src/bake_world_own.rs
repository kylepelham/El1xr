//! `VICTORY_BAKE_WORLD_OWN=1` (#26, live): in the world, a decoration bake draw whose own
//! textures were read (`VICTORY_BAKE_INPUTS`, `bake_pass::PINNED`) gets no share of the general
//! due queue. Its own textures are still made first, whatever they take (the pass for them alone,
//! as when the frame's bake budget is spent); the rest of the queue keeps the plain gameplay pace
//! (the frame's first early pass and the heap pass, with the prepare threads).
//!
//! Part Z hitch census (`train_b5z/03_g0`, `05_st`, diner, world frames of 100 ms or more):
//! 22 and 18 hitches (3.9 s and 3.2 s) are bake passes in the world. Each matches a `bake watch:
//! ... used_ms=50-383 budget_ms=500` line in the same frame, with hundreds of general slots still
//! due (`due_left` 40-1,580). Such a pass (`PASS_BUDGET` with `now`) gets up to
//! `VICTORY_BAKE_TEXTURES_MS` (500 in the launcher) a frame, all due slots and 2 GiB, and makes
//! their host copies on the title's recording thread (a `now` pass never hands slots to the
//! prepare threads). The bake's own inputs were there already in almost every one of them
//! (`bake inputs frame ... uploaded=0-3 own_us=0`). `VICTORY_BAKE_SPREAD=12` removed those
//! hitches (parts T and U: 12-15 to 2) but cost 1.2-2.2 fps steady, because every spread pass
//! hands the general queue to the prepare threads. This switch drains nothing extra.
//!
//! Counted as `world_own=N` (bake draws kept to their own textures) on the `bake inputs frame`
//! line; their passes' time is its `own_us`.

/// Live: read at each bake draw.
static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_BAKE_WORLD_OWN");

/// `VICTORY_BAKE_WORLD_OWN=1`.
pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Whether a bake draw's pass is kept to its own textures: with the switch, in the world, and
/// when its own textures were read (`pinned`; a bake whose inputs are unknown keeps the budget).
pub(crate) fn keeps(on: bool, world: bool, pinned: bool) -> bool {
    on && world && pinned
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_world_bakes_with_known_inputs_are_kept() {
        assert!(keeps(true, true, true));
        assert!(!keeps(false, true, true), "off: as before");
        assert!(!keeps(true, false, true), "loading bakes keep their budget");
        assert!(
            !keeps(true, true, false),
            "a bake whose inputs are unknown keeps its budget"
        );
    }

    #[test]
    fn the_switch_is_live_and_off_by_default() {
        use victory_core::settings::check_live;
        check_live("VICTORY_BAKE_WORLD_OWN", "1", on, false, true);
    }
}
