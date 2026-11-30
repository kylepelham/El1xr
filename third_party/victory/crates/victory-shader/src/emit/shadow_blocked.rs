//! `VICTORY_SHADOW_RAYS_BLOCKED=1` (off by default; only with every ray a miss,
//! `VICTORY_BVH_NO_HIT=1` without the structure builder, and not while the shadow traces go to
//! host top levels, `VICTORY_NATIVE_SHADOW=1`): the title's shadow rays count as blocked, not lit.
//!
//! After trustno1 #3874 (stasadance). A `CS_RaytraceShadows*` program (`_Mixed`,
//! `0873f80dd84a3c5c`, among them) marks a ray occluded only when its walk ends on a triangle
//! (it writes the ray's entry with bit 15 set on a hit and leaves it as it was otherwise). With
//! every node test a miss, every ray it traces is unshadowed: what the title shades with these
//! rays is lit in shade (#466: characters lit in dark places; #3874: a grid of white dots on
//! skin, shirts and walls in shade at dusk). With the switch, a node test in such a program
//! answers as occluding geometry: a box enters one child ([`OCCLUDER`]), and a triangle is hit
//! just short of the ray's end ([`OCCLUDER_AT`]). Instances and procedural nodes are missed.
//! Nothing is read. The other tracers (reflections, probes, collision rays) are left as they are.
//!
//! Part of the translation: the shader cache keys on it.

use std::cell::Cell;
use std::sync::OnceLock;

/// The pointer a box of a shadow program gives as its one child: a triangle (kind 0) one node
/// past the structure's start, and not 0xffffffff, which the title's walk takes for "no hit".
pub(super) const OCCLUDER: u32 = 8;

/// Where along the ray the stand-in triangle is hit, as a share of its extent: past its start
/// (which the walk takes as the least distance), and never at infinity.
pub(super) const OCCLUDER_AT: f32 = 0.996;

/// The entry point names of the title's shadow ray programs start with this.
const NAME: &[u8] = b"CS_RaytraceShadows";

/// Whether the switch's value turns it on.
fn parse(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// Whether the switch applies: every ray a miss (`no_hit`), and the shadow traces not on host
/// top levels (`native_shadow`: then they are traced for real).
fn applies(no_hit: bool, native_shadow: bool) -> bool {
    no_hit && !native_shadow
}

/// Read once: on, and [`applies`].
fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        applies(
            super::lower::intersect::no_hit(),
            super::shadow_splice::native_shadow(),
        ) && parse(std::env::var("VICTORY_SHADOW_RAYS_BLOCKED").ok().as_deref())
    })
}

/// For the shader cache key: present when the switch is on and applies.
pub fn shadow_blocked_key() -> Option<&'static str> {
    on().then_some("VICTORY_SHADOW_RAYS_BLOCKED=1")
}

/// Whether a program part holds a shadow ray program's name.
fn shadow_program(part: &[u8]) -> bool {
    part.windows(NAME.len()).any(|w| w == NAME)
}

thread_local! {
    /// Whether the program being translated on this thread is a shadow ray program and the
    /// switch is on ([`with_container`]).
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    /// The tests' way to translate as a shadow ray program with the switch on.
    #[cfg(test)]
    pub(super) static TEST_ACTIVE: Cell<bool> = const { Cell::new(false) };
}

/// Runs the emission `f` of the program in `c` with whether it is a shadow ray program known.
pub(super) fn with_container<R>(c: &crate::dxbc::Container, f: impl FnOnce() -> R) -> R {
    if !on() || !c.parts.iter().any(|part| shadow_program(part.data)) {
        return f();
    }
    let before = ACTIVE.replace(true);
    let r = f();
    ACTIVE.set(before);
    r
}

/// Whether node tests of the program being translated answer as occluding geometry.
pub(super) fn active() -> bool {
    #[cfg(test)]
    if TEST_ACTIVE.get() {
        return true;
    }
    ACTIVE.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_off_unless_set_to_1() {
        assert!(!parse(None));
        assert!(!parse(Some("")));
        assert!(!parse(Some("0")));
        assert!(!parse(Some("2")));
        assert!(parse(Some("1")));
        assert!(parse(Some(" 1 ")));
    }

    #[test]
    fn only_with_every_ray_a_miss_and_no_host_shadow_traces() {
        assert!(applies(true, false));
        assert!(!applies(false, false));
        assert!(!applies(true, true));
        assert!(!applies(false, true));
    }

    /// Shadow ray programs are told by name: not the other tracers (reflections, probes, the
    /// collision rays, the miss shading).
    #[test]
    fn shadow_ray_programs_are_told_by_name() {
        assert!(shadow_program(
            b"..CS_RaytraceShadows_Mixed_22f3acbc_Wrapped.."
        ));
        assert!(!shadow_program(b"..CS_RaytraceVBuffer_0a1b2c3d_Wrapped.."));
        assert!(!shadow_program(b"..CS_ScreenProbes_TraceRays_BVH.."));
        assert!(!shadow_program(b"..CS_CollisionRaytraced.."));
        assert!(!shadow_program(b"..CS_RayMiss_de6b91a6_Wrapped.."));
        assert!(!shadow_program(b"..CS_RTDistantShadowTrace32_Tiled.."));
    }

    #[test]
    fn the_stand_in_hit_lies_inside_the_ray() {
        assert!(OCCLUDER_AT > 0.0 && OCCLUDER_AT < 1.0);
        assert_eq!(OCCLUDER & 7, 0, "a triangle node");
        assert_ne!(OCCLUDER, crate::bvh::NONE);
    }

    #[test]
    fn no_key_unless_set() {
        if std::env::var_os("VICTORY_SHADOW_RAYS_BLOCKED").is_none() {
            assert_eq!(shadow_blocked_key(), None);
        }
    }
}
