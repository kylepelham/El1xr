//! `VICTORY_VOLUMETRICS_WIDE=1|2` on a host of 32-lane waves with the paired form off (the RTX
//! 5090's `VICTORY_WAVE_PAIRS=0`): `1` takes the untiled `CS_TransmissionVolumetrics` to the
//! wave-wide form; `2` takes all three water transmission volumetrics (`6871d6e4b3ac9a10`,
//! `926c46bab3b86bd6` Submerged, `a10179ab7eda0dc3` VolumePortalsOnly) to 32-lane waves.

use super::super::{Container, HostShader, emit_forms, lower, validator};
use super::{DIGESTS, TEST_UNDERWATER_WIDE, TEST_VOLUMETRICS_WIDE, UNTILED};
use crate::native::{HwStage, NativeProgram};
use crate::{ShaderError, io, ir, resource, structure};

/// `native` (its program `p`) in the container `bytes` through [`emit_forms`] on a 32-lane
/// host without the paired form, with `VICTORY_VOLUMETRICS_WIDE` at `level`.
fn forms(
    native: &NativeProgram,
    p: &ir::Program,
    bytes: &[u8],
    level: u8,
) -> Result<(HostShader, Option<u32>), ShaderError> {
    let c = Container::parse(bytes).expect("a container");
    let st = structure::structure(p).expect("structure");
    let res = resource::track(p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(p, native).expect("io::raise");
    let wave = lower::TEST_HOST_WAVE.replace(Some(32));
    let pairs = super::super::TEST_PAIRS.replace(Some(false));
    let under = TEST_UNDERWATER_WIDE.replace(Some(false));
    let switch = TEST_VOLUMETRICS_WIDE.replace(Some(level));
    let chosen = emit_forms(&c, native, p, &st, &io, &res);
    TEST_VOLUMETRICS_WIDE.set(switch);
    TEST_UNDERWATER_WIDE.set(under);
    super::super::TEST_PAIRS.set(pairs);
    lower::TEST_HOST_WAVE.set(wave);
    chosen
}

fn validates(shader: &HostShader) {
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
}

fn load_compute(
    dir: &std::ffi::OsStr,
    hash: &str,
    digest: [u8; 16],
) -> (Vec<u8>, NativeProgram, ir::Program) {
    let path = std::fs::read_dir(dir)
        .expect("the folder")
        .flatten()
        .map(|e| e.path())
        .find(|p| p.to_string_lossy().contains(&format!(".{hash}.")))
        .unwrap_or_else(|| panic!("no container for {hash}"));
    let bytes = std::fs::read(path).expect("the container");
    assert_eq!(bytes[4..20], digest, "{hash} digest");
    let c = Container::parse(&bytes).expect("a container");
    let part = super::super::program_part(&c).expect("a program part");
    let native = crate::native_programs(part.data)
        .expect("native programs")
        .into_iter()
        .find(|p| p.stage == HwStage::Cs)
        .expect("a compute program");
    let p = crate::spill::build(&native).expect("spill::build");
    (bytes, native, p)
}

/// The title's program (not in the repository: set `MASK_TRACE_DIR` to a folder of
/// containers `<name>.<hash>.cdxil`, as `mask_elsewhere_tests` reads): with `=1` untiled
/// comes out with 32-lane waves and validates; with `=2` all three water transmission
/// volumetrics (`6871d6e4b3ac9a10`, `926c46bab3b86bd6`, `a10179ab7eda0dc3`) do.
#[test]
fn the_title_program_comes_out_with_32_lane_waves() {
    let Some(dir) = std::env::var_os("MASK_TRACE_DIR") else {
        eprintln!("MASK_TRACE_DIR not set: skipped");
        return;
    };
    let (bytes, native, p) = load_compute(&dir, "6871d6e4b3ac9a10", UNTILED);
    let on = forms(&native, &p, &bytes, 1).expect("level 1");
    assert_eq!(on.1, Some(32), "32-lane waves");
    validates(&on.0);
    let off = forms(&native, &p, &bytes, 0);
    assert!(
        !matches!(&off, Ok((s, Some(32))) if s.dxil == on.0.dxil),
        "off: refused, 64-lane, or another form"
    );
    for (hash, digest) in [
        ("6871d6e4b3ac9a10", UNTILED),
        ("926c46bab3b86bd6", DIGESTS[0]),
        ("a10179ab7eda0dc3", DIGESTS[1]),
    ] {
        let (bytes, native, p) = load_compute(&dir, hash, digest);
        let two = forms(&native, &p, &bytes, 2).unwrap_or_else(|e| panic!("{hash} level 2: {e}"));
        assert_eq!(two.1, Some(32), "{hash}: 32-lane waves at level 2");
        validates(&two.0);
        if hash != "6871d6e4b3ac9a10" {
            let one = forms(&native, &p, &bytes, 1);
            assert!(
                !matches!(&one, Ok((_, Some(32)))),
                "{hash}: level 1 should not take it to 32-lane waves"
            );
        }
    }
}
