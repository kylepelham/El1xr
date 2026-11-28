//! (popin, #55) `VICTORY_DETILE_FIXED_RUNS=1` (live): the CPU detiler copies
//! the rows of swizzles with flips (the `_X`/`_T` ones titles use) whose runs
//! are all 16, 32 or 64 bytes as fixed-size copies instead of calling a copy
//! of any length per run (`victory_formats::texture::set_fixed_runs`). The same
//! bytes; 2-5x the MB/s on large BC1/BC7 levels offline
//! (`detile_fixed_runs_bench`).

//!
//! (portscout) `VICTORY_DETILE_RUN_CACHE=1` (live): a texture's layout keeps the
//! runs it finds for each mip of those swizzles instead of finding them again
//! for every slice and every refresh (`victory_formats::texture::set_run_cache`,
//! after TaynanGT/Vice-Tay `5636d87`). The same bytes (`kept_runs_are_byte_exact`).

/// Hands the switches to the detiler; asked before each staging buffer is
/// detiled.
pub(super) fn apply() {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_DETILE_FIXED_RUNS");
    static KEEP: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_DETILE_RUN_CACHE");
    victory_formats::texture::set_fixed_runs(ON.get_bool());
    victory_formats::texture::set_run_cache(KEEP.get_bool());
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_switch_is_live_and_off_by_default() {
        static ON: victory_core::settings::Live =
            victory_core::settings::Live::flag("VICTORY_DETILE_FIXED_RUNS");
        victory_core::settings::check_live(
            "VICTORY_DETILE_FIXED_RUNS",
            "1",
            || ON.get_bool(),
            false,
            true,
        );
        static KEEP: victory_core::settings::Live =
            victory_core::settings::Live::flag("VICTORY_DETILE_RUN_CACHE");
        victory_core::settings::check_live(
            "VICTORY_DETILE_RUN_CACHE",
            "1",
            || KEEP.get_bool(),
            false,
            true,
        );
    }
}
