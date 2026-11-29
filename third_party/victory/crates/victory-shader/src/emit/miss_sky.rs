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

/// The screen probes' miss program whose sky-visibility weight `VICTORY_PROBE_MISS_SKY`
/// scales; the weight itself is found by its code ([`find_sky_weight`]).
const PROBE_MISS: &[u8] = b"\0CS_ScreenProbe_RayMiss_80a88544_Wrapped\0";

/// `-0.95` and `20 - 2^-19` (`0x419ffffe`): the weight is `saturate((x - 0.95) * 20)`.
const SKY_BIAS: u32 = 0xbf73_3333;
const SKY_GAIN: u32 = 0x419f_fffe;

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

/// The sky-weight scale for `container` when it is `CS_ScreenProbe_RayMiss` and the switch is set.
fn probe_weight_in(container: &[u8], scales: [Option<f32>; 3]) -> Option<f32> {
    let scale = scale_of(Switch::Probe, scales)?;
    container
        .windows(PROBE_MISS.len())
        .any(|w| w == PROBE_MISS)
        .then_some(scale)
}

/// The byte offset of the `v_cndmask_b32` that picks the probe miss's sky-visibility weight:
/// `v_add_f32 vW, -0.95, vX`, then `v_mul_legacy_f32 vW, 20, vW clamp` (`saturate`) within
/// two instructions, then within eight a `v_cndmask_b32 vD` taking `vW`, whose very next
/// instruction is `v_cmpx_lt_f32 exec, 0, vD` (the test that skips the sky when the weight
/// is 0). Exactly one such sequence, else why not.
pub(super) fn find_sky_weight(p: &crate::ir::Program) -> Result<usize, &'static str> {
    use crate::gfx10::{Fields, Operand, Valu};
    // code order, each machine instruction once (loop entries copy blocks)
    let mut insts: Vec<&crate::ir::Inst> = p.blocks.iter().flat_map(|b| b.insts.iter()).collect();
    insts.sort_by_key(|i| i.machine.offset);
    insts.dedup_by_key(|i| i.machine.offset);
    let valu = |i: &crate::ir::Inst| match &i.fields {
        Fields::Valu(v) => Some(v.clone()),
        _ => None,
    };
    let vgpr = |o: &Option<Operand>| match o {
        Some(Operand::Vector { reg, .. }) => Some(*reg),
        _ => None,
    };
    let takes = |v: &Valu, r: u8| v.src.iter().any(|o| matches!(o, Operand::Vector { reg, .. } if *reg == r));
    let lit = |v: &Valu, k: u32| v.src.contains(&Operand::Literal(k));
    let mut found = Vec::new();
    let mut saturates = 0;
    for (a, add) in insts.iter().enumerate() {
        let Some(av) = valu(add).filter(|v| add.name() == "v_add_f32" && lit(v, SKY_BIAS)) else {
            continue;
        };
        let Some(w) = vgpr(&av.dst) else { continue };
        let Some(m) = (a + 1..insts.len().min(a + 3)).find(|&m| {
            valu(insts[m]).is_some_and(|v| {
                matches!(insts[m].name(), "v_mul_legacy_f32" | "v_mul_f32")
                    && v.clamp
                    && lit(&v, SKY_GAIN)
                    && takes(&v, w)
                    && vgpr(&v.dst) == Some(w)
            })
        }) else {
            continue;
        };
        saturates += 1;
        for k in m + 1..insts.len().min(m + 9) {
            let Some(cv) = valu(insts[k]).filter(|v| insts[k].name() == "v_cndmask_b32" && takes(v, w)) else {
                continue;
            };
            let Some(d) = vgpr(&cv.dst) else { continue };
            let guard = insts.get(k + 1).is_some_and(|g| {
                g.name() == "v_cmpx_lt_f32" && valu(g).is_some_and(|gv| takes(&gv, d))
            });
            if guard {
                found.push(insts[k].machine.offset);
            }
            break;
        }
    }
    match (found.as_slice(), saturates) {
        ([at], _) => Ok(*at),
        ([], 0) => Err("no saturate((x - 0.95) * 20) sequence"),
        ([], _) => Err("no v_cndmask_b32 taking the weight right before its v_cmpx_lt_f32 test"),
        _ => Err("more than one sky-weight sequence"),
    }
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
    /// `VICTORY_PROBE_MISS_SKY`'s scale while this thread translates the probe miss program
    /// ([`with_container`]); [`resolve`] finds the weight it applies to.
    static PROBE_SCALE: Cell<Option<f32>> = const { Cell::new(None) };
    /// The probe sky-weight `v_cndmask_b32` this thread scales ([`resolve`]).
    static PROBE_WEIGHT: Cell<Option<(usize, f32)>> = const { Cell::new(None) };
}

/// Runs the emission `f` of the program in `c` with its miss store / probe weight known (the
/// name is in one of the container's parts). In [`super::emit`], so `victory translate` and a
/// run translate alike.
pub(super) fn with_container<R>(c: &crate::dxbc::Container, f: impl FnOnce() -> R) -> R {
    let sc = scales();
    let store = c.parts.iter().find_map(|part| store_in(part.data, sc));
    let probe = c.parts.iter().find_map(|part| probe_weight_in(part.data, sc));
    if store.is_none() && probe.is_none() {
        return f();
    }
    let before_store = STORE.replace(store);
    let before_scale = PROBE_SCALE.replace(probe);
    let before_probe = PROBE_WEIGHT.replace(None);
    let r = f();
    STORE.set(before_store);
    PROBE_SCALE.set(before_scale);
    PROBE_WEIGHT.set(before_probe);
    r
}

/// Before the probe miss program `p` is lowered: finds its sky weight for
/// `VICTORY_PROBE_MISS_SKY`, or leaves the program as it is and says why once.
pub(super) fn resolve(p: &crate::ir::Program) {
    let Some(scale) = PROBE_SCALE.get() else {
        return;
    };
    match find_sky_weight(p) {
        Ok(at) => PROBE_WEIGHT.set(Some((at, scale))),
        Err(why) => {
            PROBE_WEIGHT.set(None);
            static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
                eprintln!(
                    "VICTORY_PROBE_MISS_SKY refused: CS_ScreenProbe_RayMiss left unscaled ({why})"
                );
            }
        }
    }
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
        let probe = b"..\0CS_ScreenProbe_RayMiss_80a88544_Wrapped\0..";
        let all = [Some(0.0), Some(0.5), Some(0.25)];
        assert_eq!(store_in(miss, all), Some((0x5948, 0.0)));
        assert_eq!(store_in(glass, all), Some((0x3dd8, 0.5)));
        assert_eq!(store_in(probe, all), None);
        assert_eq!(probe_weight_in(probe, all), Some(0.25));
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
        let p = b"..\0CS_ScreenProbe_RayMiss_80a88544_Wrapped\0..";
        PROBE_WEIGHT.set(probe_weight_in(p, [None, None, Some(0.0)]).map(|s| (0x1ee4, s)));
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

    /// The weight's code as `CS_ScreenProbe_RayMiss` has it (0x1eac..0x1ee8), from byte 0.
    fn weight_code(bias: u32) -> Vec<u8> {
        [
            0x0626_40FF, bias,                     // v_add_f32 v19, lit, v32
            0xD507_8013, 0x0002_26FF, SKY_GAIN,    // v_mul_legacy_f32 v19, lit, v19 clamp
            0x2C24_2483,                           // v_lshrrev_b32 v18, 3, v18
            0x3624_2481,                           // v_and_b32 v18, 1, v18
            0x7D84_2481,                           // v_cmp_eq_u32 vcc_lo, 1, v18
            0x0224_26F2,                           // v_cndmask_b32 v18, 1.0, v19, vcc_lo
            0x7C22_2480,                           // v_cmpx_lt_f32 exec_lo, 0, v18
            0xBF81_0000,                           // s_endpgm
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect()
    }

    #[test]
    fn the_sky_weight_is_found_by_its_code() {
        let p = crate::ir::build(&weight_code(SKY_BIAS), false, 40).unwrap();
        assert_eq!(find_sky_weight(&p), Ok(0x20));
        let shifted: Vec<u8> = [0x7E00_0280u32.to_le_bytes(), 0x7E00_0280u32.to_le_bytes()]
            .concat()
            .into_iter()
            .chain(weight_code(SKY_BIAS))
            .collect();
        let p = crate::ir::build(&shifted, false, 40).unwrap();
        assert_eq!(find_sky_weight(&p), Ok(0x28), "follows the code, not an offset");
        let p = crate::ir::build(&weight_code(0xbf00_0000), false, 40).unwrap();
        assert_eq!(find_sky_weight(&p), Err("no saturate((x - 0.95) * 20) sequence"));
        let mut no_guard = weight_code(SKY_BIAS);
        no_guard[36..40].copy_from_slice(&0x7E00_0280u32.to_le_bytes()); // v_mov_b32 v0, 0
        let p = crate::ir::build(&no_guard, false, 40).unwrap();
        assert!(find_sky_weight(&p).is_err());
    }

    #[test]
    fn a_program_without_the_weight_is_left_as_it_is() {
        let p = crate::ir::build(&weight_code(0xbf00_0000), false, 40).unwrap();
        let before = PROBE_SCALE.replace(Some(0.0));
        resolve(&p);
        assert_eq!(probe_sky_weight_at(0x20), None, "refused, nothing scaled");
        let p = crate::ir::build(&weight_code(SKY_BIAS), false, 40).unwrap();
        resolve(&p);
        assert_eq!(probe_sky_weight_at(0x20), Some(0.0));
        PROBE_SCALE.set(before);
        PROBE_WEIGHT.set(None);
    }

    /// The title's `CS_ScreenProbe_RayMiss_80a88544_Wrapped` container (b48d48f8304e5bd3; dump
    /// it with `VICTORY_DUMP_MATCH=<dir>;ScreenProbe_RayMiss victory translate --list
    /// shaders.rpf`) in `PROBE_MISS_CONTAINER`: the weight is found at 0x1ee4, and at scale 0
    /// the sky code drops out of the translation, which validates. Skipped when unset.
    #[test]
    fn the_title_probe_miss_weight_is_found_and_scaled() {
        let Some(path) = std::env::var_os("PROBE_MISS_CONTAINER") else {
            eprintln!("PROBE_MISS_CONTAINER not set: skipped");
            return;
        };
        let bytes = std::fs::read(path).expect("the container");
        assert_eq!(probe_weight_in(&bytes, [None, None, Some(0.0)]), Some(0.0));
        let c = crate::dxbc::Container::parse(&bytes).expect("a container");
        let part = super::super::program_part(&c).expect("a program part");
        let native = crate::native_programs(part.data)
            .expect("native programs")
            .into_iter()
            .find(|p| p.stage == crate::native::HwStage::Cs)
            .expect("a compute program");
        let p = crate::spill::build(&native).expect("spill::build");
        assert_eq!(find_sky_weight(&p), Ok(0x1ee4));
        let st = crate::structure::structure(&p).expect("structure");
        let res = crate::resource::track(&p, &native.layout, native.stage, Some(&st)).expect("track");
        let io = crate::io::raise(&p, &native).expect("io");
        let emit = |scale: Option<f32>| {
            let before = PROBE_SCALE.replace(scale);
            let r = super::super::with_test_host_wave(32, || {
                super::super::emit(&c, &native, &p, &st, &io, &res)
            })
            .expect("emit");
            PROBE_SCALE.set(before);
            PROBE_WEIGHT.set(None);
            r
        };
        let off = emit(None);
        let zero = emit(Some(0.0));
        let half = emit(Some(0.5));
        eprintln!("probe miss dxil: off {} zero {} half {}", off.dxil.len(), zero.dxil.len(), half.dxil.len());
        assert!(zero.dxil.len() * 2 < off.dxil.len(), "the sky code is gone at 0");
        assert_ne!(half.dxil, off.dxil);
        if let Ok(mut v) = super::super::validator::Validator::load(
            super::super::validator::Validator::default_path().as_deref(),
        ) {
            for s in [&off, &zero, &half] {
                v.validate(&mut s.dxil.clone()).expect("DXIL validation failed");
            }
        }
    }
}
