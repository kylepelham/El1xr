use super::TEST_ON;
use crate::dxbc::{Container, FourCC};
use crate::emit::HostShader;
use crate::emit::container::{self, SigElement};
use crate::native::{HwStage, MeshIo, NativeProgram, RootParam, RootType, StageIo};
use crate::{io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;

/// The console program's own thread index (wave index from s3, lane from `v_mbcnt`), in v0.
const THREAD: [u32; 8] = [
    0xD765_0000,
    0x0001_00C1, // v_mbcnt_lo_u32_b32 v0, -1, 0
    0xD766_0000,
    0x0002_00C1, // v_mbcnt_hi_u32_b32 v0, -1, v0
    0x9381_FF03,
    0x0004_0018, // s_bfe_u32 s1, s3, 0x40018
    0xD746_0000,
    0x0401_0C01, // v_lshl_add_u32 v0, s1, 6, v0
];

/// 128 lanes as two console waves: lanes 0-2 are a full-target triangle's corners
/// ((-1,-1), (-1,3), (3,-1)), lane 0 exports it and every other lane a culled one; the first
/// lane of the group asks for the counts in `count` (`m0`, as the title's mesh programs do it:
/// `v_readfirstlane_b32`, then in the first lane alone `s_sendmsg` GS_ALLOC_REQ).
fn program(count: &[u32]) -> Vec<u32> {
    let mut w = THREAD.to_vec();
    w.extend_from_slice(count);
    w.extend([
        0x7E0C_0506, // v_readfirstlane_b32 s6, v6
        0xBE8A_047E, // s_mov_b64 s[10:11], exec
        0x7DA4_0080, // v_cmpx_eq_u32 exec, 0, v0
        0xBF88_0002, // s_cbranch_execz past the request
        0xBEFC_0306, // s_mov_b32 m0, s6
        0xBF90_0009, // s_sendmsg GS_ALLOC_REQ
        0xBEFE_040A, // s_mov_b64 exec, s[10:11]
        0x2C04_0081, // v_lshrrev_b32 v2, 1, v0
        0x3606_0081, // v_and_b32 v3, 1, v0
        0x7E04_0D02, // v_cvt_f32_u32 v2, v2
        0x7E06_0D03, // v_cvt_f32_u32 v3, v3
        0xD54B_0002,
        0x03CD_ED02, // v_fma_f32 v2, v2, 4.0, -1.0
        0xD54B_0003,
        0x03CD_ED03, // v_fma_f32 v3, v3, 4.0, -1.0
        0x7E08_0280, // v_mov_b32 v4, 0
        0x7E0A_02F2, // v_mov_b32 v5, 1.0
        0x7D84_0080, // v_cmp_eq_u32 vcc, 0, v0
        0x7E0E_02FF,
        0x0020_0400, // v_mov_b32 v7, 0 | 1 << 10 | 2 << 20
        0x0202_0EFF,
        0x8000_0000, // v_cndmask_b32 v1, 1 << 31 (culled), v7, vcc
        0xF800_0941,
        0x0000_0001, // exp prim, v1 done
        0xF800_08CF,
        0x0504_0302, // exp pos0, v2, v3, v4, v5 done
        S_ENDPGM,
    ]);
    w
}

/// The counts from user data 0 (s8): the same in every lane.
const FROM_USER_DATA: [u32; 1] = [0x7E0C_0208]; // v_mov_b32 v6, s8
/// The counts from the lane's own index: not one value for the group.
const FROM_LANE: [u32; 1] = [0x7E0C_0300]; // v_mov_b32 v6, v0

fn mesh(words: &[u32], on: bool) -> HostShader {
    let native = NativeProgram {
        stage: HwStage::Ms,
        wave64: true,
        vgprs: 8,
        layout: vec![RootParam {
            root: RootType::Constants,
            table_offset_dwords: 0,
            sgprs: 1,
            base_register: 0,
            user_data: 0,
            slot: 0,
        }],
        used: vec![],
        io: StageIo::Ms(MeshIo {
            outputs: vec![],
            clip_cntl: 0,
            threads: 128,
            max_vertices: 128,
            max_primitives: 128,
            topology: 2,
            lds_bytes: 0,
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let pos = SigElement {
        name: "SV_Position".into(),
        index: 0,
        kind: 3,
        comp: 9,
        interp: 0,
        row: Some(0),
        col: 0,
        cols: 4,
        usage: 0,
        half: false,
    };
    let isg1 = container::signature(&[], true);
    let osg1 = container::signature(&[pos], false);
    let bytes = crate::dxbc::build(&[(FourCC::ISG1, &isg1), (FourCC::OSG1, &osg1)]);
    let c = Container::parse(&bytes).unwrap();
    let p = ir::build(&native.patched_code(), native.wave64, native.vgprs).unwrap();
    let res = resource::track(&p, &native.layout, native.stage, None).unwrap();
    let io = io::raise(&p, &native).unwrap();
    let st = structure::structure(&p).unwrap();
    let prev = TEST_ON.replace(Some(on));
    let s = crate::emit::emit(&c, &native, &p, &st, &io, &res);
    TEST_ON.set(prev);
    s.unwrap()
}

fn validate(s: &HostShader) {
    #[cfg(windows)]
    if let Ok(mut v) = crate::emit::validator::Validator::load(
        crate::emit::validator::Validator::default_path().as_deref(),
    ) {
        v.validate(&mut s.dxil.clone()).unwrap();
    }
}

/// Counts traced to user data: the translation changes, validates, and the switch off leaves
/// the translation as it was.
#[test]
fn counts_from_group_uniform_values_are_the_programs() {
    let words = program(&FROM_USER_DATA);
    let off = mesh(&words, false);
    let on = mesh(&words, true);
    assert_ne!(off.dxil, on.dxil);
    assert_eq!(off.dxil, mesh(&words, false).dxil);
    validate(&off);
    validate(&on);
}

/// Counts that differ by lane cannot be one call's: the program keeps its maxima.
#[test]
fn counts_from_lane_values_keep_the_maxima() {
    let words = program(&FROM_LANE);
    assert_eq!(mesh(&words, false).dxil, mesh(&words, true).dxil);
}

/// Drawn (WARP), the program's counts give the same picture as the maxima: one full-target
/// triangle from 3 vertices and 1 primitive.
#[cfg(windows)]
#[test]
fn counts_from_the_program_draw_what_the_maxima_draw() {
    use crate::emit::host::{Draw, Host, Root};
    use windows::Win32::Graphics::Direct3D12::D3D12_SHADER_VISIBILITY_MESH;
    let Some(dxc) = crate::emit::validator::Validator::default_path()
        .map(|p| p.with_file_name("dxc.exe"))
        .filter(|p| p.exists())
    else {
        eprintln!("no dxc.exe beside dxil.dll; skipped");
        return;
    };
    let Ok(host) = Host::new(true) else {
        eprintln!("no WARP device; skipped");
        return;
    };
    let dir = std::env::temp_dir().join(format!("victory-mesh-counts-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("ps.hlsl");
    std::fs::write(
        &src,
        "float4 main(float4 p : SV_Position) : SV_Target { return float4(1, 0.5, 0.25, 1); }\n",
    )
    .unwrap();
    let out = dir.join("ps.bin");
    let status = std::process::Command::new(&dxc)
        .args(["-T", "ps_6_5", "-E", "main", "-Fo"])
        .arg(&out)
        .arg(&src)
        .status()
        .unwrap();
    assert!(status.success());
    let ps = std::fs::read(&out).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let words = program(&FROM_USER_DATA);
    let counts = 3 | 1 << 12;
    let picture = |s: &HostShader| {
        let root = host
            .root_signature_for(&[(s, D3D12_SHADER_VISIBILITY_MESH)])
            .unwrap();
        let pso = host.mesh_pipeline_with(&root, &s.dxil, &ps).unwrap();
        let draw = Draw {
            roots: vec![(
                0,
                Root::Constants(vec![counts; s.user_data_dwords().max(1) as usize]),
            )],
            textures: &[],
            samplers: &[],
            vertices: &[],
            stride: 0,
            size: (16, 16),
            mesh_groups: 1,
        };
        host.draw(&root, &pso, &draw).unwrap()
    };
    let off = picture(&mesh(&words, false));
    let on = picture(&mesh(&words, true));
    assert!(off.iter().all(|t| *t == [1.0, 0.5, 0.25, 1.0]), "{off:?}");
    assert_eq!(off, on);
}
