//! `VICTORY_RT_MISS_SKY=<0..1>`, `VICTORY_RT_GLASS_SKY=<0..1>`, and
//! `VICTORY_PROBE_MISS_SKY=<0..1>` (unset by
//! default; only with every ray a miss, `VICTORY_BVH_NO_HIT=1` without the
//! structure builder): how much of the sky and probe light a reflection ray
//! gets when it misses.
//!
//! With no structures every reflection ray misses, and a miss is lit as a
//! ray that left the scene: `sr_tracing`'s `CS_RayMiss` (the opaque
//! reflections) and `CS_DeferredFallbacksAlpha_SkyProbe` (the glass) shade it
//! from the sky and the environment probes and store that as the ray's
//! light. Indoors on the console those rays hit the room, so the prison cell
//! and the diner show the bright sky on glass and dark surfaces. Each program
//! stores the ray's light once, as `colour * exposure` with alpha 0; the
//! switch scales those three channels of that one store (0 lights a miss as
//! occluded). For screen probes (`CS_ScreenProbe_RayMiss_80a88544_Wrapped`),
//! `VICTORY_PROBE_MISS_SKY` scales the sky-visibility blend weight `v18` at
//! `0x1ee4` (`v_cndmask_b32 v18, 1.0, v19, vcc_lo`) before Stage C sky/cubemap
//! sampling: 0 skips Stage C and keeps the Stage B 3D irradiance probe clipmap
//! (room-aware indoor light without sky bleed); `0..1` blends proportionally.
//! All three values are part of the shader cache key.

use std::cell::Cell;
use std::sync::OnceLock;

/// A program whose miss light is scaled: its entry point's name in the
/// container, the byte offset of the `image_store` of the ray's light in its
/// code, and the switch.
const PROGRAMS: [(&[u8], usize, Switch); 2] = [
    (
        b"sr_tracing:CS_RayMiss_de6b91a6_Wrapped\0",
        0x5948,
        Switch::Miss,
    ),
    (
        b"sr_tracing:CS_DeferredFallbacksAlpha_SkyProbe_99ec4412_Wrapped\0",
        0x3dd8,
        Switch::Glass,
    ),
];

/// `CS_ScreenProbe_RayMiss_80a88544_Wrapped`: byte offset of the `v_cndmask_b32`
/// producing the sky-visibility blend weight `v18` (`0..1`) right before the
/// `v_cmpx_lt_f32 exec_lo, 0, v18` guard for Stage C (sky/cubemap/clouds).
const PROBE_SKY_WEIGHT: (&[u8], usize) = (
    b"indirect_diffuse_lighting:CS_ScreenProbe_RayMiss_80a88544_Wrapped\0",
    0x1ee4,
);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Switch {
    Miss,
    Glass,
    Probe,
}

impl Switch {
    fn name(self) -> &'static str {
        match self {
            Switch::Miss => "VICTORY_RT_MISS_SKY",
            Switch::Glass => "VICTORY_RT_GLASS_SKY",
            Switch::Probe => "VICTORY_PROBE_MISS_SKY",
        }
    }
}

/// A switch's value: a scale in `0..=1`, `None` when unset, unparsable or 1.
fn parse(value: Option<&str>) -> Option<f32> {
    let v: f32 = value?.trim().parse().ok()?;
    (v.is_finite() && v < 1.0).then(|| v.max(0.0))
}

/// The scales of `VICTORY_RT_MISS_SKY`, `VICTORY_RT_GLASS_SKY`, and
/// `VICTORY_PROBE_MISS_SKY`, read once (all `None` unless every ray is a miss).
fn scales() -> [Option<f32>; 3] {
    static SCALES: OnceLock<[Option<f32>; 3]> = OnceLock::new();
    *SCALES.get_or_init(|| {
        let read = |s: Switch| {
            super::lower::intersect::no_hit()
                .then(|| parse(std::env::var(s.name()).ok().as_deref()))
                .flatten()
        };
        [read(Switch::Miss), read(Switch::Glass), read(Switch::Probe)]
    })
}

fn scale_of(s: Switch, scales: [Option<f32>; 3]) -> Option<f32> {
    scales[match s {
        Switch::Miss => 0,
        Switch::Glass => 1,
        Switch::Probe => 2,
    }]
}

/// The store to scale in the program `container` holds, and by how much.
fn store_in(container: &[u8], scales: [Option<f32>; 3]) -> Option<(usize, f32)> {
    let has = |name: &[u8]| container.windows(name.len()).any(|w| w == name);
    PROGRAMS
        .iter()
        .find(|p| has(p.0))
        .and_then(|&(_, offset, s)| Some((offset, scale_of(s, scales)?)))
}

/// The sky-weight `v_cndmask_b32` to scale in `CS_ScreenProbe_RayMiss`, if active.
fn probe_weight_in(container: &[u8], scales: [Option<f32>; 3]) -> Option<(usize, f32)> {
    let scale = scale_of(Switch::Probe, scales)?;
    let (name, offset) = PROBE_SKY_WEIGHT;
    container
        .windows(name.len())
        .any(|w| w == name)
        .then_some((offset, scale))
}

fn format_key(scales: [Option<f32>; 3]) -> Option<String> {
    let [m, g, p] = scales;
    if m.is_none() && g.is_none() && p.is_none() {
        return None;
    }
    let mut k = format!("VICTORY_RT_MISS_SKY={m:?};VICTORY_RT_GLASS_SKY={g:?}");
    if p.is_some() {
        k.push_str(&format!(";VICTORY_PROBE_MISS_SKY={p:?}"));
    }
    Some(k)
}

/// For the shader cache key: the switches' values, when any applies.
pub fn miss_sky_key() -> Option<String> {
    format_key(scales())
}

thread_local! {
    /// The store the translation on this thread scales ([`with_container`]).
    static STORE: Cell<Option<(usize, f32)>> = const { Cell::new(None) };
    /// The probe sky-weight `v_cndmask_b32` this thread scales ([`with_container`]).
    static PROBE_WEIGHT: Cell<Option<(usize, f32)>> = const { Cell::new(None) };
}

/// Runs the translation `f` of `container` with its miss store / probe weight known.
pub(super) fn with_container<R>(container: &[u8], f: impl FnOnce() -> R) -> R {
    let sc = scales();
    let store = store_in(container, sc);
    let probe = probe_weight_in(container, sc);
    if store.is_none() && probe.is_none() {
        return f();
    }
    let before_store = STORE.replace(store);
    let before_probe = PROBE_WEIGHT.replace(probe);
    let r = f();
    STORE.set(before_store);
    PROBE_WEIGHT.set(before_probe);
    r
}

/// The scale for the light an `image_store` at byte `offset` of the program
/// being translated stores, if it is the program's miss store.
pub(super) fn scale_at(offset: usize) -> Option<f32> {
    STORE.get().and_then(|(at, s)| (at == offset).then_some(s))
}

/// The scale for the sky-visibility blend weight produced at byte `offset`
/// of `CS_ScreenProbe_RayMiss`, when `VICTORY_PROBE_MISS_SKY` is active.
pub(super) fn probe_sky_weight_at(offset: usize) -> Option<f32> {
    PROBE_WEIGHT.get().and_then(|(at, s)| (at == offset).then_some(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_parse_to_a_scale_below_one() {
        assert_eq!(parse(None), None);
        assert_eq!(parse(Some("")), None);
        assert_eq!(parse(Some("1")), None);
        assert_eq!(parse(Some("2")), None);
        assert_eq!(parse(Some("nan")), None);
        assert_eq!(parse(Some("0")), Some(0.0));
        assert_eq!(parse(Some("0.25")), Some(0.25));
        assert_eq!(parse(Some("-1")), Some(0.0));
    }

    #[test]
    fn each_program_takes_its_own_switch() {
        let miss = b"..\0sr_tracing:CS_RayMiss_de6b91a6_Wrapped\0..";
        let vol = b"..\0sr_tracing:CS_RayMiss_Volumetrics_3c5d8c00_Wrapped\0..";
        let glass = b"..\0sr_tracing:CS_DeferredFallbacksAlpha_SkyProbe_99ec4412_Wrapped\0..";
        let water = b"..\0sr_tracing:CS_DeferredFallbacksWater_SkyProbe_05c8acba_Wrapped\0..";
        let probe = b"..\0indirect_diffuse_lighting:CS_ScreenProbe_RayMiss_80a88544_Wrapped\0..";
        let all = [Some(0.0), Some(0.5), Some(0.25)];
        assert_eq!(store_in(miss, all), Some((0x5948, 0.0)));
        assert_eq!(store_in(glass, all), Some((0x3dd8, 0.5)));
        assert_eq!(store_in(probe, all), None);
        assert_eq!(probe_weight_in(probe, all), Some((0x1ee4, 0.25)));
        assert_eq!(probe_weight_in(miss, all), None);
        assert_eq!(store_in(vol, all), None);
        assert_eq!(store_in(water, all), None);
        assert_eq!(store_in(miss, [None, Some(0.5), None]), None);
        assert_eq!(store_in(glass, [Some(0.0), None, None]), None);
        assert_eq!(probe_weight_in(probe, [Some(0.0), Some(0.5), None]), None);
    }

    #[test]
    fn only_the_named_store_is_scaled() {
        let c = b"..\0sr_tracing:CS_RayMiss_de6b91a6_Wrapped\0..";
        STORE.set(store_in(c, [Some(0.25), None, None]));
        assert_eq!(scale_at(0x5948), Some(0.25));
        assert_eq!(scale_at(0x3dd8), None);
        STORE.set(None);
        assert_eq!(scale_at(0x5948), None);
        let p = b"..\0indirect_diffuse_lighting:CS_ScreenProbe_RayMiss_80a88544_Wrapped\0..";
        PROBE_WEIGHT.set(probe_weight_in(p, [None, None, Some(0.0)]));
        assert_eq!(probe_sky_weight_at(0x1ee4), Some(0.0));
        assert_eq!(probe_sky_weight_at(0x5948), None);
        PROBE_WEIGHT.set(None);
        assert_eq!(probe_sky_weight_at(0x1ee4), None);
    }

    #[test]
    fn cache_key_preserves_existing_format_when_probe_unset() {
        assert_eq!(format_key([None, None, None]), None);
        assert_eq!(
            format_key([Some(0.0), None, None]).as_deref(),
            Some("VICTORY_RT_MISS_SKY=Some(0.0);VICTORY_RT_GLASS_SKY=None")
        );
        assert_eq!(
            format_key([None, None, Some(0.25)]).as_deref(),
            Some("VICTORY_RT_MISS_SKY=None;VICTORY_RT_GLASS_SKY=None;VICTORY_PROBE_MISS_SKY=Some(0.25)")
        );
    }

    #[test]
    fn off_by_default() {
        assert_eq!(miss_sky_key(), None);
    }
}
