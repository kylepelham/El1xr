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
//! `=2` (#26 boot): loading bakes too. In the diner boot (`train_b5aa/01_g0`, `08_g0h`) the
//! first bake pass lands at 16.4-16.8 s and the world at 23.6-25.0 s. In that span bake passes
//! spent 0.88-0.89 s of their budget on the general queue on the recording thread (`bake watch:
//! ... used_ms` summed; `early/bake textures` on all threads 2.9-3.2 s), with `bake inputs frame
//! ... uploaded=0-7 short=0 pending=0`: the bakes' own textures were ready. That queue still
//! drains while loading through the frame's first early pass (the loading drain, 400 ms), the
//! prepare threads and `VICTORY_BAKE_STAGE_ALL`.
//!
//! Counted as `world_own=N` (bake draws kept to their own textures) on the `bake inputs frame`
//! line; their passes' time is its `own_us`.

/// Live: read at each bake draw. 0 off, 1 in the world, 2 in the world and while loading.
static MODE: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_BAKE_WORLD_OWN", parse);

fn parse(v: Option<&str>) -> u64 {
    match v.map(str::trim) {
        Some("1") => 1,
        Some("2") => 2,
        _ => 0,
    }
}

/// `VICTORY_BAKE_WORLD_OWN` (0, 1 or 2).
pub(crate) fn mode() -> u64 {
    MODE.get()
}

/// Whether a bake draw's pass is kept to its own textures: with the switch, in the world (or
/// while loading at 2), and when its own textures were read (`pinned`; a bake whose inputs are
/// unknown keeps the budget).
pub(crate) fn keeps(mode: u64, world: bool, pinned: bool) -> bool {
    pinned && (mode >= 2 || (mode == 1 && world))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_bakes_with_known_inputs_are_kept_where_the_mode_says() {
        assert!(keeps(1, true, true));
        assert!(!keeps(0, true, true), "off: as before");
        assert!(!keeps(1, false, true), "1: loading bakes keep their budget");
        assert!(keeps(2, false, true), "2: loading bakes are kept too");
        assert!(keeps(2, true, true));
        assert!(
            !keeps(2, true, false),
            "a bake whose inputs are unknown keeps its budget"
        );
    }

    #[test]
    fn values_parse() {
        assert_eq!(parse(Some("1")), 1);
        assert_eq!(parse(Some(" 2 ")), 2);
        assert_eq!(parse(Some("0")), 0);
        assert_eq!(parse(Some("x")), 0);
        assert_eq!(parse(None), 0);
    }

    #[test]
    fn the_switch_is_live_and_off_by_default() {
        use victory_core::settings::check_live;
        check_live("VICTORY_BAKE_WORLD_OWN", "2", mode, 0, 2);
    }
}
