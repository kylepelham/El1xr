//! Unit and D3D12 (hardware + WARP) execution tests for shader-translator fixes:
//! - `VICTORY_D16_INT=1`: 16-bit integer `image_load d16` preservation alongside float/UNORM.
//! - `VICTORY_SCC_SIGNED_ADD=1`: signed overflow SCC on `s_add_i32`/`s_sub_i32`/`s_addk_i32` (tn1 #1421).
//! - `VICTORY_LDS_SUBWORD_CAS=1`: atomic CAS loop for `ds_write_b8`/`ds_write_b16` (and `_d16_hi`).

use super::host::{Dispatch, Host, Root, View};
use super::isa_fixes::{Fix, set_for_test};
use super::{HostShader, emit, validator};
use crate::dxbc::Container;
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{io, ir, resource, structure};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_R16G16_FLOAT, DXGI_FORMAT_R16G16_SINT, DXGI_FORMAT_R16G16_UINT,
    DXGI_FORMAT_R16G16_UNORM,
};

const S_ENDPGM: u32 = 0xBF81_0000;

fn validate(shader: &HostShader) {
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
}

fn try_lower_cs(
    body: &[u32],
    threads: [u32; 3],
    lds_bytes: u32,
    user_sgprs: u32,
    layout: Vec<RootParam>,
    used: Vec<UsedResource>,
) -> Result<HostShader, crate::ShaderError> {
    let mut words = body.to_vec();
    words.push(S_ENDPGM);
    let code: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 16,
        layout,
        used,
        io: StageIo::Cs(ComputeIo {
            rsrc2: (user_sgprs << 1) | ((lds_bytes / 512) << 15),
            threads,
        }),
        code,
    };
    let c = Container {
        digest: [0; 16],
        version: (1, 0),
        parts: vec![],
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs)?;
    let st = structure::structure(&p)?;
    let res = resource::track(&p, &native.layout, native.stage, Some(&st))?;
    let io = io::raise(&p, &native)?;
    emit(&c, &native, &p, &st, &io, &res)
}

fn with_fix<T>(fix: Fix, on: bool, f: impl FnOnce() -> T) -> T {
    set_for_test(fix, Some(on));
    let r = f();
    set_for_test(fix, None);
    r
}

fn build_roots(shader: &HostShader, constants: &[u32; 4]) -> Vec<u32> {
    let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
    for u in &shader.user_data {
        ud[u.index as usize] = match (u.root, u.slot) {
            (RootType::Constants, 0) => constants[u.dword as usize],
            (RootType::Table, _) => 0,
            other => panic!("unexpected user data {other:?}"),
        };
    }
    ud
}

/// `VICTORY_D16_INT=1`: `image_load d16` on `R16G16_UINT` and `R16G16_SINT` textures
/// preserves exact 16-bit integer values packed in one VGPR, while `R16G16_FLOAT` and
/// `R16G16_UNORM` keep bit-exact f16 values. Also verified with `VICTORY_FP32_DENORM=ftz`.
#[test]
fn d16_int_preserves_uint_sint_and_keeps_float_unorm() {
    let layout = vec![RootParam {
        root: RootType::Table,
        table_offset_dwords: 0,
        sgprs: 1,
        base_register: 0,
        user_data: 0,
        slot: 0,
    }];
    let used = vec![
        UsedResource {
            kind: ResourceType::Srv,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 8,
            dwords: 8,
            user_data: 0,
            slot: 0,
        },
        UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 8,
            lower_bound: 0,
            stride: 4,
            dwords: 4,
            user_data: 0,
            slot: 0,
        },
    ];
    let body: [u32; 14] = [
        0xBE81_0380, // s_mov_b32 s1, 0
        0xF40C_0100,
        0xFA00_0000, // s_load_dwordx8 s[4:11], s[0:1], 0x0
        0xF408_0300,
        0xFA00_0020, // s_load_dwordx4 s[12:15], s[0:1], 0x20
        0xBF8C_C07F, // s_waitcnt lgkmcnt(0)
        0x7E04_0300, // v_mov_b32 v2, v0
        0x7E06_0280, // v_mov_b32 v3, 0
        0xF000_1308,
        0x8001_0102, // image_load v1, v[2:3], s[4:11] dmask:0x3 dim:2D unorm d16
        0xBF8C_3F70, // s_waitcnt vmcnt(0)
        0x3408_0082, // v_lshlrev_b32 v4, 2, v0
        0xE070_1000,
        0x8003_0104, // buffer_store_dword v1, v4, s[12:15], 0 offen
    ];

    let off = with_fix(Fix::D16Int, false, || {
        try_lower_cs(&body, [4, 1, 1], 0, 1, layout.clone(), used.clone())
    })
    .expect("d16 OFF lowers");
    let on = with_fix(Fix::D16Int, true, || {
        try_lower_cs(&body, [4, 1, 1], 0, 1, layout.clone(), used.clone())
    })
    .expect("d16 ON lowers");
    let on_ftz = {
        let prev = super::denorm::FORCED.replace(Some("ftz"));
        let res = with_fix(Fix::D16Int, true, || {
            try_lower_cs(&body, [4, 1, 1], 0, 1, layout, used)
        });
        super::denorm::FORCED.set(prev);
        res.expect("d16 ON + ftz lowers")
    };
    assert_ne!(off.dxil, on.dxil, "VICTORY_D16_INT=1 must change DXIL");
    validate(&off);
    validate(&on);
    validate(&on_ftz);

    let run = |host: &Host, shader: &HostShader, fmt: DXGI_FORMAT, texels: &[u32; 4]| -> Vec<u32> {
        let bytes: Vec<u8> = texels.iter().flat_map(|w| w.to_le_bytes()).collect();
        let (root, pso) = host.compute_pipeline(shader).expect("compute PSO");
        let ud = build_roots(shader, &[0; 4]);
        let out = host
            .dispatch(
                &root,
                &pso,
                &Dispatch {
                    roots: vec![(0, Root::Constants(ud))],
                    views: &[
                        View::FormattedTexture(fmt, 4, 1, 4, &bytes),
                        View::RawUav(4),
                    ],
                    samplers: &[],
                    groups: [1, 1, 1],
                },
            )
            .expect("dispatch");
        out[0].clone()
    };

    let uint_texels: [u32; 4] = [0x0001_0000, 0x7FFF_002A, 0xFFFF_8000, 0xBEEF_CAFE];
    let sint_texels: [u32; 4] = [0xFFFF_0000, 0x8000_7FFF, 0xFFD6_007B, 0xFF80_007F];
    let float_texels: [u32; 4] = [0x8000_0000, 0xC100_3C00, 0x0001_7BFF, 0xB800_3800];
    let unorm_texels: [u32; 4] = [0xFFFF_0000, 0x4000_8000, 0xFFFE_0001, 0x2000_C000];

    let mut ran = 0;
    for (label, warp) in [("hardware", false), ("warp", true)] {
        let Ok(host) = Host::new(warp) else {
            continue;
        };
        ran += 1;

        let got_off_u = run(&host, &off, DXGI_FORMAT_R16G16_UINT, &uint_texels);
        assert_eq!(
            got_off_u,
            vec![0, 0, 0, 0],
            "{label}: OFF should show legacyF32ToF16 zero-out on R16G16_UINT"
        );

        let got_on_u = run(&host, &on, DXGI_FORMAT_R16G16_UINT, &uint_texels);
        assert_eq!(got_on_u, uint_texels, "{label}: ON R16G16_UINT");

        let got_on_s = run(&host, &on, DXGI_FORMAT_R16G16_SINT, &sint_texels);
        assert_eq!(got_on_s, sint_texels, "{label}: ON R16G16_SINT");

        let got_ftz_u = run(&host, &on_ftz, DXGI_FORMAT_R16G16_UINT, &uint_texels);
        assert_eq!(got_ftz_u, uint_texels, "{label}: ON+FTZ R16G16_UINT");
        let got_ftz_s = run(&host, &on_ftz, DXGI_FORMAT_R16G16_SINT, &sint_texels);
        assert_eq!(got_ftz_s, sint_texels, "{label}: ON+FTZ R16G16_SINT");

        let got_off_f = run(&host, &off, DXGI_FORMAT_R16G16_FLOAT, &float_texels);
        let got_on_f = run(&host, &on, DXGI_FORMAT_R16G16_FLOAT, &float_texels);
        assert_eq!(got_on_f, float_texels, "{label}: ON R16G16_FLOAT");
        assert_eq!(got_on_f, got_off_f, "{label}: ON vs OFF R16G16_FLOAT");

        let got_off_un = run(&host, &off, DXGI_FORMAT_R16G16_UNORM, &unorm_texels);
        let got_on_un = run(&host, &on, DXGI_FORMAT_R16G16_UNORM, &unorm_texels);
        assert_eq!(got_on_un, got_off_un, "{label}: ON vs OFF R16G16_UNORM");
    }
    assert!(ran > 0, "no SM 6.6 device available");
}

/// `VICTORY_SCC_SIGNED_ADD=1` (tn1 #1421): `s_add_i32`, `s_sub_i32`, and `s_addk_i32`
/// set SCC to signed overflow (off: refused when SCC is read).
#[test]
fn scc_signed_add_preserves_overflow_flag() {
    let layout = vec![
        RootParam {
            root: RootType::Constants,
            table_offset_dwords: 0,
            sgprs: 4,
            base_register: 0,
            user_data: 0,
            slot: 0,
        },
        RootParam {
            root: RootType::Table,
            table_offset_dwords: 0,
            sgprs: 1,
            base_register: 0,
            user_data: 4,
            slot: 1,
        },
    ];
    let used = vec![UsedResource {
        kind: ResourceType::Uav,
        root: RootType::Table,
        table_offset_dwords: 0,
        lower_bound: 0,
        stride: 0,
        dwords: 4,
        user_data: 4,
        slot: 1,
    }];
    let body: [u32; 34] = [
        0xBE85_0380, // s_mov_b32 s5, 0
        0xF408_0202,
        0xFA00_0000, // s_load_dwordx4 s[8:11], s[4:5], 0
        0xBF8C_C07F, // s_waitcnt lgkmcnt(0)
        0x8106_0100, // s_add_i32 s6, s0, s1
        0x8507_8081, // s_cselect_b32 s7, 1, 0
        0x7E0A_0206, // v_mov_b32 v5, s6
        0xE070_0004,
        0x8002_0500, // buffer_store_dword v5, off, s[8:11], 0 offset:4
        0x8186_0100, // s_sub_i32 s6, s0, s1
        0x850C_8082, // s_cselect_b32 s12, 2, 0
        0x7E0A_0206, // v_mov_b32 v5, s6
        0xE070_0008,
        0x8002_0500, // buffer_store_dword v5, off, s[8:11], 0 offset:8
        0x8807_0C07, // s_or_b32 s7, s7, s12
        0xBE86_0300, // s_mov_b32 s6, s0
        0xB786_0001, // s_addk_i32 s6, 1
        0x850C_8084, // s_cselect_b32 s12, 4, 0
        0x7E0A_0206, // v_mov_b32 v5, s6
        0xE070_000C,
        0x8002_0500, // buffer_store_dword v5, off, s[8:11], 0 offset:12
        0x8807_0C07, // s_or_b32 s7, s7, s12
        0xBE86_0300, // s_mov_b32 s6, s0
        0xB786_FFFF, // s_addk_i32 s6, -1
        0x850C_8088, // s_cselect_b32 s12, 8, 0
        0x7E0A_0206, // v_mov_b32 v5, s6
        0xE070_0010,
        0x8002_0500, // buffer_store_dword v5, off, s[8:11], 0 offset:16
        0x8807_0C07, // s_or_b32 s7, s7, s12
        0x7E00_0207, // v_mov_b32 v0, s7
        0xE070_0000,
        0x8002_0000, // buffer_store_dword v0, off, s[8:11], 0 offset:0
        0xBF8C_0F70, // s_waitcnt vmcnt(0)
        0xBF80_0000, // s_nop 0
    ];

    let off = with_fix(Fix::SccSignedAdd, false, || {
        try_lower_cs(&body, [1, 1, 1], 0, 5, layout.clone(), used.clone())
    });
    assert!(off.is_err(), "OFF must refuse reading signed add SCC");

    let on = with_fix(Fix::SccSignedAdd, true, || {
        try_lower_cs(&body, [1, 1, 1], 0, 5, layout, used)
    })
    .expect("ON must lower signed scalar SCC");
    validate(&on);

    let cases = [
        (i32::MAX, 1),
        (i32::MAX, -1),
        (i32::MIN, 1),
        (i32::MIN, -1),
        (i32::MAX, i32::MAX),
        (i32::MIN, i32::MIN),
        (0, i32::MIN),
        (-1, 1),
        (0, 1),
        (1, -1),
        (0, 0),
    ];
    let mut ran = 0;
    for (label, warp) in [("hardware", false), ("warp", true)] {
        let Ok(host) = Host::new(warp) else {
            continue;
        };
        ran += 1;
        let (root, pso) = host.compute_pipeline(&on).expect("PSO");
        for (a, b) in cases {
            let ud = build_roots(&on, &[a as u32, b as u32, 0, 0]);
            let out = host
                .dispatch(
                    &root,
                    &pso,
                    &Dispatch {
                        roots: vec![(0, Root::Constants(ud))],
                        views: &[View::RawUav(5)],
                        samplers: &[],
                        groups: [1, 1, 1],
                    },
                )
                .expect("dispatch");
            let (sum, add) = a.overflowing_add(b);
            let (diff, sub) = a.overflowing_sub(b);
            let (inc, inc_ov) = a.overflowing_add(1);
            let (dec, dec_ov) = a.overflowing_add(-1);
            let scc = u32::from(add)
                | u32::from(sub) << 1
                | u32::from(inc_ov) << 2
                | u32::from(dec_ov) << 3;
            assert_eq!(
                out[0],
                vec![scc, sum as u32, diff as u32, inc as u32, dec as u32],
                "{label}: a={a} b={b}"
            );
        }
    }
    assert!(ran > 0, "no SM 6.6 device available");
}

/// `VICTORY_LDS_SUBWORD_CAS=1`: `ds_write_b8`, `ds_write_b16`, and `ds_write_b16_d16_hi`
/// emit atomic CAS loops (`cmpxchg`) instead of two-step `atomic_and` + `atomic_or`,
/// and concurrent lanes writing distinct bytes/halves of the same LDS dword keep every
/// lane's value intact.
#[test]
fn lds_subword_cas_concurrent_bytes_and_halves() {
    let layout = vec![RootParam {
        root: RootType::Table,
        table_offset_dwords: 0,
        sgprs: 1,
        base_register: 0,
        user_data: 0,
        slot: 0,
    }];
    let used = vec![UsedResource {
        kind: ResourceType::Uav,
        root: RootType::Table,
        table_offset_dwords: 0,
        lower_bound: 0,
        stride: 0,
        dwords: 4,
        user_data: 0,
        slot: 0,
    }];
    let ds = |op: u32, offset0: u32, addr: u32, data0: u32, vdst: u32| -> [u32; 2] {
        [
            0xD800_0000 | (op << 18) | (offset0 & 0xFF),
            (vdst << 24) | (data0 << 8) | addr,
        ]
    };
    let mut body = vec![
        0xBE81_0380, // s_mov_b32 s1, 0
        0xF408_0200,
        0xFA00_0000, // s_load_dwordx4 s[8:11], s[0:1], 0
        0xBF8C_C07F, // s_waitcnt lgkmcnt(0)
        0x4A02_00FF,
        0x0000_00A0, // v_add_nc_u32 v1, 0xA0, v0
    ];
    body.extend(ds(0x1E, 0, 0, 1, 0)); // ds_write_b8 v0, v1
    body.extend([
        0x3604_0081, // v_and_b32 v2, 1, v0
        0x3404_0481, // v_lshlrev_b32 v2, 1, v2
        0x3606_0081, // v_and_b32 v3, 1, v0
        0x4A06_06FF,
        0x0000_1110, // v_add_nc_u32 v3, 0x1110, v3
    ]);
    body.extend(ds(0x1F, 4, 2, 3, 0)); // ds_write_b16 v2, v3 offset:4
    body.extend([
        0x3608_0081, // v_and_b32 v4, 1, v0
        0x4A08_08FF,
        0x0000_2220, // v_add_nc_u32 v4, 0x2220, v4
        0x3408_0890, // v_lshlrev_b32 v4, 16, v4
    ]);
    body.extend(ds(0xA1, 8, 2, 4, 0)); // ds_write_b16_d16_hi v2, v4 offset:8
    body.extend([
        0xBF8C_007F, // s_waitcnt lgkmcnt(0)
        0xBF8A_0000, // s_barrier
        0x7E0A_0280, // v_mov_b32 v5, 0
    ]);
    body.extend(ds(0x36, 0, 5, 0, 6)); // ds_read_b32 v6, v5 offset:0
    body.extend(ds(0x36, 4, 5, 0, 7)); // ds_read_b32 v7, v5 offset:4
    body.extend(ds(0x36, 8, 5, 0, 8)); // ds_read_b32 v8, v5 offset:8
    body.extend([
        0xBF8C_007F, // s_waitcnt lgkmcnt(0)
        0xE070_0000,
        0x8002_0600, // buffer_store_dword v6, off, s[8:11], 0 offset:0
        0xE070_0004,
        0x8002_0700, // buffer_store_dword v7, off, s[8:11], 0 offset:4
        0xE070_0008,
        0x8002_0800, // buffer_store_dword v8, off, s[8:11], 0 offset:8
        0xBF8C_0F70, // s_waitcnt vmcnt(0)
    ]);

    let off = with_fix(Fix::LdsSubwordCas, false, || {
        try_lower_cs(&body, [4, 1, 1], 512, 1, layout.clone(), used.clone())
    })
    .expect("LDS subword OFF lowers");
    let on = with_fix(Fix::LdsSubwordCas, true, || {
        try_lower_cs(&body, [4, 1, 1], 512, 1, layout, used)
    })
    .expect("LDS subword ON lowers");
    assert_ne!(off.dxil, on.dxil, "VICTORY_LDS_SUBWORD_CAS=1 must change DXIL");
    validate(&off);
    validate(&on);

    let want = vec![0xA3A2_A1A0u32, 0x1111_1110, 0x2221_2220];
    let mut ran = 0;
    for (label, warp) in [("hardware", false), ("warp", true)] {
        let Ok(host) = Host::new(warp) else {
            continue;
        };
        ran += 1;
        let (root, pso) = match host.compute_pipeline(&on) {
            Ok(p) => p,
            Err(e) if warp => {
                eprintln!("warp skipped (WaveSize): {e}");
                continue;
            }
            Err(e) => panic!("{label}: CAS compute PSO: {e}"),
        };
        let ud = build_roots(&on, &[0; 4]);
        let out = host
            .dispatch(
                &root,
                &pso,
                &Dispatch {
                    roots: vec![(0, Root::Constants(ud))],
                    views: &[View::RawUav(3)],
                    samplers: &[],
                    groups: [1, 1, 1],
                },
            )
            .expect("dispatch");
        assert_eq!(out[0], want, "{label}: concurrent subword LDS CAS writes");
    }
    assert!(ran > 0, "no SM 6.6 device available");
}
