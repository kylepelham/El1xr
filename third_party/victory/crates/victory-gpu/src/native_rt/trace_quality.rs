//! How fast the host bottom levels trace (El1xr rtport #476, both off by
//! default, with `VICTORY_NATIVE_BVH=1`).
//!
//! The title builds its moving bottom levels with flags 0xb (allow update,
//! allow compaction, prefer fast build) and asks for an update of most of
//! them every frame (about 4,300 refits per 5 s at the house, 12-34 fresh
//! builds). Passed through as they are, the host structures are built for
//! build speed and then only refit, so their boxes grow as the meshes move
//! and rays visit more of them.
//! - `VICTORY_NATIVE_BVH_FAST_TRACE=1`: a bottom level the title asks to
//!   prefer fast build is built (and refit: DXR wants the same flags) with
//!   prefer fast trace instead. Top levels keep the title's flags.
//! - `VICTORY_NATIVE_BVH_REBUILD_REFITS=N`: a bottom level refit `N` times
//!   in a row is built from its inputs again in place of the next refit
//!   (0: never).

use victory_core::settings::Live;

/// `D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE`.
const PREFER_FAST_TRACE: u32 = 0x4;
/// `D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_BUILD`.
const PREFER_FAST_BUILD: u32 = 0x8;

/// Whether bottom levels are built to trace fast
/// (`VICTORY_NATIVE_BVH_FAST_TRACE=1`).
/// Live: a structure built with the other choice is built again, not refit
/// ([`refit_keeps_flags`]).
pub fn fast_trace() -> bool {
    static ON: Live = Live::flag("VICTORY_NATIVE_BVH_FAST_TRACE");
    ON.get_bool()
}

/// Refits in a row after which a bottom level is built again
/// (`VICTORY_NATIVE_BVH_REBUILD_REFITS`, 0: never).
/// Live.
pub fn rebuild_after() -> u32 {
    static N: Live = Live::new("VICTORY_NATIVE_BVH_REBUILD_REFITS", |v| {
        v.and_then(|v| v.trim().parse::<u32>().ok()).map_or(0, u64::from)
    });
    N.get() as u32
}

/// Whether a refit may use `now` (the fast-trace choice) on a source built
/// with `built`: DXR wants a refit's flags to be its source's, so a source
/// built with the other choice is built again instead.
pub(super) fn refit_keeps_flags(built: bool, now: bool) -> bool {
    built == now
}

/// A bottom level's host flags `host` with fast trace preferred over fast
/// build when `on`. The same title flags give the same result for a build
/// and for its refits, as DXR requires.
pub(super) fn bottom_flags(host: u32, on: bool) -> u32 {
    if on && host & PREFER_FAST_BUILD != 0 {
        (host & !PREFER_FAST_BUILD) | PREFER_FAST_TRACE
    } else {
        host
    }
}

/// Whether a structure refit `refits` times in a row is built again
/// instead of refit once more (`every`: [`rebuild_after`]).
pub(super) fn rebuild_due(refits: u32, every: u32) -> bool {
    every != 0 && refits >= every
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_by_default() {
        assert!(std::env::var_os("VICTORY_NATIVE_BVH_FAST_TRACE").is_none());
        assert!(std::env::var_os("VICTORY_NATIVE_BVH_REBUILD_REFITS").is_none());
        assert!(!fast_trace());
        assert_eq!(rebuild_after(), 0);
    }

    #[test]
    fn fast_build_becomes_fast_trace_and_the_rest_stays() {
        // The title's moving bottom levels: update | compaction | fast build.
        assert_eq!(bottom_flags(0xb, true), 0x7);
        assert_eq!(bottom_flags(0xb, false), 0xb);
        // Its refit: the same swap, so build and refit flags agree.
        assert_eq!(bottom_flags(0x2b, true), 0x27);
        assert_eq!(bottom_flags(0x1, true), 0x1, "no preference given");
        assert_eq!(bottom_flags(0x4, true), 0x4);
    }

    #[test]
    fn a_change_of_choice_rebuilds_rather_than_refits() {
        assert!(refit_keeps_flags(true, true));
        assert!(refit_keeps_flags(false, false));
        assert!(!refit_keeps_flags(false, true));
        assert!(!refit_keeps_flags(true, false));
    }

    #[test]
    fn the_switches_are_live() {
        victory_core::settings::check_live("VICTORY_NATIVE_BVH_FAST_TRACE", "1", fast_trace, false, true);
        victory_core::settings::check_live("VICTORY_NATIVE_BVH_REBUILD_REFITS", "64", rebuild_after, 0, 64);
        victory_core::settings::check_live("VICTORY_NATIVE_BVH_POOLED", "1", super::super::pooled::on, false, true);
    }

    #[test]
    fn a_rebuild_comes_after_the_set_number_of_refits() {
        assert!(!rebuild_due(1_000, 0), "never when off");
        assert!(!rebuild_due(63, 64));
        assert!(rebuild_due(64, 64));
    }
}
