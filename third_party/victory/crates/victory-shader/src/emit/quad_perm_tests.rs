//! `VICTORY_QUAD_PERM_FAST=1` (`lower/quad_perm.rs`): a pixel program's DPP `quad_perm` moves,
//! translated with `VICTORY_QUAD_HELPERS=1` with the switch off and on, validated by `dxil.dll`
//! when present and drawn on the host GPU and WARP. Each pixel's value is its own position; a
//! 15x15 target leaves the right column's and bottom row's quads with helper lanes past it,
//! whose positions the reads must still see.

use super::container::SigElement;
use super::host::{Draw, Host, Root};
use super::*;
use crate::native::{HwStage, NativeProgram, StageIo};

const SIZE: u32 = 15;

/// Patterns: the three neighbours, broadcasts, the identity and three mixed ones.
const PERMS: [u8; 11] = [
    0xB1, 0x4E, 0x1B, 0x00, 0x55, 0xAA, 0xFF, 0xE4, 0xA0, 0x93, 0x5F,
];

fn element(name: &str, kind: u8) -> SigElement {
    SigElement {
        name: name.into(),
        index: 0,
        kind,
        comp: 9,
        interp: 0,
        row: Some(0),
        col: 0,
        cols: 4,
        usage: 0,
        half: false,
    }
}

/// `v4 = quad_perm(perm) of float(x | y << 6)`, (x, y) the pixel, exported to target 0.
fn words(perm: u8) -> [u32; 10] {
    [
        0x7E04_0F00,                        // v_cvt_u32_f32 v2, v0 (x)
        0x7E06_0F01,                        // v_cvt_u32_f32 v3, v1 (y)
        0x3406_0686,                        // v_lshlrev_b32 v3, 6, v3
        0x3804_0702,                        // v_or_b32 v2, v2, v3
        0x7E04_0D02,                        // v_cvt_f32_u32 v2, v2
        0x7E08_02FA,                        // v_mov_b32_dpp v4, v2 quad_perm:perm
        0xFF00_0002 | u32::from(perm) << 8, // row_mask:0xf bank_mask:0xf
        0xF800_180F,
        0x0404_0404, // exp mrt0, v4, v4, v4, v4 done vm
        0xBF81_0000, // s_endpgm
    ]
}

/// The program translated with quad helpers on and `VICTORY_QUAD_PERM_FAST` `fast`.
fn pixel(perm: u8, fast: bool) -> HostShader {
    let code = words(perm);
    let native = NativeProgram {
        stage: HwStage::Ps,
        wave64: false,
        vgprs: 8,
        layout: vec![],
        used: vec![],
        io: StageIo::Ps {
            inputs: vec![],
            // POS_X_FLOAT and POS_Y_FLOAT: v0, v1.
            input_addr: 1 << 8 | 1 << 9,
            db_shader_control: 0,
            patches: vec![],
        },
        code: code.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let mut position = element("SV_Position", 3);
    position.usage = 3;
    let mut target = element("SV_Target", 16);
    target.usage = 15;
    let isg1 = container::signature(&[position], true);
    let osg1 = container::signature(&[target], false);
    let bytes = crate::dxbc::build(&[(FourCC::ISG1, &isg1), (FourCC::OSG1, &osg1)]);
    let c = Container::parse(&bytes).unwrap();
    quad_helpers::with(true, || {
        lower::quad_perm::with(fast, || {
            let p = ir::build(&native.patched_code(), native.wave64, native.vgprs).unwrap();
            let res = resource::track(&p, &native.layout, native.stage, None).unwrap();
            let io = io::raise(&p, &native).unwrap();
            let st = structure::structure(&p).unwrap();
            emit(&c, &native, &p, &st, &io, &res).unwrap()
        })
    })
}

fn validate(shader: &HostShader) {
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        v.validate(&mut shader.dxil.clone()).unwrap();
    }
}

fn dxc() -> Option<std::path::PathBuf> {
    let dxc = validator::Validator::default_path()?.with_file_name("dxc.exe");
    dxc.exists().then_some(dxc)
}

/// The calls of `dx.op.quadReadLaneAt` and of `dx.op.quadOp` in `shader` (its disassembly).
fn reads(shader: &HostShader, name: &str) -> (usize, usize) {
    let dir = std::env::temp_dir().join(format!("victory-quad-perm-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp");
    let path = dir.join(format!("{name}.dxil"));
    std::fs::write(&path, &shader.dxil).expect("write");
    let ran = std::process::Command::new(dxc().expect("dxc")).arg("-dumpbin").arg(&path).output();
    let text = String::from_utf8_lossy(&ran.expect("dxc").stdout).into_owned();
    (
        text.matches("call i32 @dx.op.quadReadLaneAt").count(),
        text.matches("call i32 @dx.op.quadOp").count(),
    )
}

/// A vertex shader passing POSITION through, from the Windows SDK's `dxc.exe`.
fn vertex_shader() -> Option<HostShader> {
    let dxc = dxc()?;
    let dir = std::env::temp_dir().join(format!("victory-quad-perm-{}", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    let (src, out) = (dir.join("vs.hlsl"), dir.join("vs.bin"));
    std::fs::write(
        &src,
        "float4 vs(float4 p : POSITION) : SV_Position { return p; }",
    )
    .ok()?;
    let ran = std::process::Command::new(dxc)
        .args(["-T", "vs_6_6", "-E", "vs", "-Fo"])
        .arg(&out)
        .arg(&src)
        .output()
        .ok()?;
    assert!(
        ran.status.success(),
        "{}",
        String::from_utf8_lossy(&ran.stderr)
    );
    let mut vs = host::stub_vs(&host::stub_ps()).ok()?;
    vs.dxil = std::fs::read(out).ok()?;
    Some(vs)
}

fn draw(host: &Host, vs: &HostShader, ps: &HostShader) -> Vec<[f32; 4]> {
    let (root, pso) = host.pipeline(vs, ps).expect("pipeline");
    let vertices = [
        -1.0, -1.0, 0.5, 1.0, -1.0, 3.0, 0.5, 1.0, 3.0, -1.0, 0.5, 1.0,
    ];
    let roots = vec![
        (
            0,
            Root::Constants(vec![0; vs.user_data_dwords().max(1) as usize]),
        ),
        (
            1,
            Root::Constants(vec![0; ps.user_data_dwords().max(1) as usize]),
        ),
    ];
    let d = Draw {
        roots,
        textures: &[],
        samplers: &[],
        vertices: &vertices,
        stride: 16,
        size: (SIZE, SIZE),
        mesh_groups: 0,
    };
    host.draw(&root, &pso, &d).expect("draw")
}

/// What pixel (x, y) reads under `perm`: the quad lane it names, helpers included.
fn want(perm: u8, x: u32, y: u32) -> f32 {
    let lane = (x & 1 | (y & 1) << 1) as usize;
    let pick = u32::from(lower::quad_perm::lanes(perm)[lane]);
    let (sx, sy) = (x & !1 | pick & 1, y & !1 | pick >> 1);
    (sx | sy << 6) as f32
}

#[test]
fn constant_quad_patterns_read_only_the_lanes_they_name() {
    for perm in PERMS {
        let (off, on) = (pixel(perm, false), pixel(perm, true));
        validate(&off);
        validate(&on);
        if dxc().is_none() {
            continue;
        }
        let distinct = {
            let mut l = lower::quad_perm::lanes(perm).to_vec();
            l.sort_unstable();
            l.dedup();
            l.len()
        };
        let want = match perm {
            0xE4 => (0, 0),
            0xB1 | 0x4E | 0x1B => (0, 1),
            _ => (distinct, 0),
        };
        assert_eq!(reads(&off, &format!("off{perm:02x}")), (4, 0), "{perm:#04x} off");
        assert_eq!(reads(&on, &format!("on{perm:02x}")), want, "{perm:#04x} on");
    }
    let Some(vs) = vertex_shader() else {
        eprintln!("no dxc.exe; the draws skipped");
        return;
    };
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for (label, warp) in [("hardware", false), ("warp", true)] {
        let Ok(host) = Host::new(warp) else {
            eprintln!("no SM 6.6 {label} device; skipped");
            continue;
        };
        for perm in PERMS {
            for fast in [false, true] {
                let texels = draw(&host, &vs, &pixel(perm, fast));
                assert_eq!(texels.len(), (SIZE * SIZE) as usize);
                for y in 0..SIZE {
                    for x in 0..SIZE {
                        let got = texels[(y * SIZE + x) as usize][0];
                        assert_eq!(
                            got,
                            want(perm, x, y),
                            "{label}: perm {perm:#04x}, fast {fast}, pixel ({x}, {y})"
                        );
                    }
                }
            }
        }
    }
}
