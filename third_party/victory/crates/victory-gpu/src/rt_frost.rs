//! (El1xr, rtfrost #477) `VICTORY_RT_REFLECT_BOUND=0|1|2` (live, off by
//! default): with ray tracing on, the reflection bounds of the stand-in keep
//! working instead of stepping aside.
//!
//! With `VICTORY_RAY_TRACING=on` the reflections' trace walks the structures
//! (`VICTORY_RT_HIT_ONLY`), so `crate::ambient::on` steps every reflection
//! stand-in aside, the bounds included: the hold of the reflections' temporal
//! resolves (`VICTORY_AMBIENT_REFLECT`, `Role::Reflect`), the history knee
//! (`VICTORY_REFLECT_KNEE`, `Role::Knee`) and the sky bound of the alpha
//! layer's misses (`VICTORY_AMBIENT_SKY_BOUND`, `Role::Miss`). Those are caps,
//! not light added, so nothing is lit twice when they stay; without them the
//! rays that still miss indoors (and the bright texels the temporal filters
//! spread) come back as white frost on floors, table tops and glass, as with
//! ray tracing off before the bounds (#387).
//!
//! - `1`: the bounds stay (`Role::Reflect`, `Role::Knee`, and `Role::Miss`
//!   while `VICTORY_AMBIENT_SPECULAR` is unset, so its estimate is not added).
//! - `2`: also leaves out `CS_RayMiss` for opaque and transparent surfaces
//!   (as `VICTORY_RAYMISS_LEAVE_OUT` does with ray tracing off): a diagnosis
//!   of whether the white is the misses' sky.

use victory_core::settings::Live;

use crate::ambient::Role;

fn level() -> u64 {
    static SET: Live = Live::new("VICTORY_RT_REFLECT_BOUND", parse);
    SET.get()
}

fn parse(value: Option<&str>) -> u64 {
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map_or(0, |v| v.min(2))
}

/// Whether the stand-in of `role` stays while the reflections walk the
/// structures.
pub(crate) fn keeps(role: Role) -> bool {
    keeps_of(role, level(), crate::ambient::specular().is_some())
}

fn keeps_of(role: Role, level: u64, specular: bool) -> bool {
    level >= 1
        && match role {
            Role::Reflect | Role::Knee => true,
            Role::Miss => !specular,
            Role::Resolve | Role::Radiance | Role::Air | Role::Alpha => false,
        }
}

/// Whether `CS_RayMiss` of the opaque and alpha layers is left out while the
/// reflections are traced.
pub(crate) fn miss_left_out() -> bool {
    level() >= 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_levels() {
        assert_eq!(parse(None), 0);
        assert_eq!(parse(Some("")), 0);
        assert_eq!(parse(Some("x")), 0);
        assert_eq!(parse(Some(" 1 ")), 1);
        assert_eq!(parse(Some("2")), 2);
        assert_eq!(parse(Some("9")), 2);
    }

    #[test]
    fn keeps_only_the_bounds() {
        for role in [Role::Reflect, Role::Knee, Role::Miss] {
            assert!(!keeps_of(role, 0, false), "{role:?}");
            assert!(keeps_of(role, 1, false), "{role:?}");
            assert!(keeps_of(role, 2, false), "{role:?}");
        }
        assert!(!keeps_of(Role::Miss, 1, true));
        assert!(keeps_of(Role::Reflect, 1, true));
        for role in [Role::Resolve, Role::Radiance, Role::Air, Role::Alpha] {
            assert!(!keeps_of(role, 2, false), "{role:?}");
        }
    }
}
