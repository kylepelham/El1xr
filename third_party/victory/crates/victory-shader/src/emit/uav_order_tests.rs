//! `VICTORY_UAV_ORDER=1` ([`super::lower::uav_order`]): a console wave64 compute program whose
//! one half writes a UAV dword that the other half then reads, with no `s_barrier` between.
//! Ported from trustno1-coder/VIctory-NVIDIA PR #2421 (steven-seagull27), GPL-3.0-or-later.

use super::host::{Dispatch, Host, Root, View};
use super::lower::uav_order::TEST_UAV_ORDER;
use super::{HostShader, lower, validator};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;

/// 64 threads, one console wave, no lane reads and no LDS: lane `writer` loads, increments and
/// stores `uav[2 * group]`, then lane `reader` loads `uav[2 * group]` and stores what it saw to
/// `uav[2 * group + 1]`. `branched`: each role inside an `s_cbranch_execz` lane branch, a join
/// every lane runs between; else both masked in one block.
fn cross_half(writer: u32, reader: u32, branched: bool) -> NativeProgram {
    assert!(writer < 64 && reader < 64);
    let mut words = vec![
        0x7E06_0205, // v_mov_b32 v3, s5 (GroupId.x)
        0x3406_0683, // v_lshlrev_b32 v3, 3, v3 (byte offset = group_id * 8)
        0xBE85_0380, // s_mov_b32 s5, 0
        0x3D << 26 | 0x02 << 18 | 8 << 6 | 2,
        125 << 25,                     // s_load_dwordx4 s[8:11], s[4:5], 0
        0x7D84_0000 | (0x80 + writer), // v_cmp_eq_u32 vcc, writer, v0
        0xBE8C_246A,                   // s_and_saveexec_b64 s[12:13], vcc
    ];
    if branched {
        words.push(0xBF88_0005); // s_cbranch_execz over load + add + store (5 words)
    }
    words.extend_from_slice(&[
        0xE030_1000,
        0x8002_0103, // buffer_load_dword v1, v3, s[8:11], 0 offen
        0x4A02_0281, // v_add_nc_u32 v1, 1, v1
        0xE070_1000,
        0x8002_0103,                   // buffer_store_dword v1, v3, s[8:11], 0 offen
        0xBEFE_040C,                   // s_mov_b64 exec, s[12:13]
        0x7D84_0000 | (0x80 + reader), // v_cmp_eq_u32 vcc, reader, v0
        0xBE8C_246A,                   // s_and_saveexec_b64 s[12:13], vcc
    ]);
    if branched {
        words.push(0xBF88_0004); // s_cbranch_execz over load + store (4 words)
    }
    words.extend_from_slice(&[
        0xE030_1000,
        0x8002_0203, // buffer_load_dword v2, v3, s[8:11], 0 offen
        0xE070_1004,
        0x8002_0203, // buffer_store_dword v2, v3, s[8:11], 0 offen offset:4
        0xBEFE_040C, // s_mov_b64 exec, s[12:13]
        S_ENDPGM,
    ]);
    NativeProgram {
        stage: HwStage::Cs,
        wave64: true,
        vgprs: 16,
        layout: vec![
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
        ],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 4,
            slot: 1,
        }],
        io: StageIo::Cs(ComputeIo {
            rsrc2: (5 << 1) | (1 << 7), // 5 user SGPRs (s0..s4) + GroupId.x in s5
            threads: [64, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// `native` lowered for a host of `host_wave`-lane waves with the switch `on`: the wave size it
/// asks for, its barriers' modes, and the shader.
fn lowered(
    native: &NativeProgram,
    host_wave: u32,
    on: bool,
) -> (Option<u32>, Vec<u32>, HostShader) {
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res =
        resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, native).expect("io::raise");
    let was = (
        lower::TEST_HOST_WAVE.replace(Some(host_wave)),
        TEST_UAV_ORDER.replace(Some(on)),
    );
    let out = lower::lower(&lower::Parts {
        native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    });
    lower::TEST_HOST_WAVE.set(was.0);
    TEST_UAV_ORDER.set(was.1);
    let out = out.expect("lower");
    let shader = HostShader {
        stage: HwStage::Cs,
        dxil: out.dxil,
        user_data: out.user_data,
        samplers: out.samplers,
        static_samplers: Vec::new(),
        root_cbvs: out.root_cbvs,
        root_srvs: out.root_srvs,
        root_uavs: out.root_uavs,
        root_indexed_views: res.root_indexed_views,
        half_views: out.half_views,
        table_address_srvs: out.table_address_srvs,
        table_address_places: out.table_address_places,
    };
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        v.validate(&mut shader.dxil.clone())
            .unwrap_or_else(|e| panic!("DXIL invalid: {e}"));
    }
    (out.wave_size, out.barrier_modes, shader)
}

/// Dispatches `shader` `runs` times over `groups` groups; how many groups' reads were stale.
fn stale(host: &Host, shader: &HostShader, groups: u32, runs: u32) -> u32 {
    let (root, pso) = host
        .compute_pipeline(shader)
        .unwrap_or_else(|e| panic!("compute_pipeline: {e}"));
    let ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
    let mut stale = 0;
    for _ in 0..runs {
        let out = host
            .dispatch(
                &root,
                &pso,
                &Dispatch {
                    roots: vec![(0, Root::Constants(ud.clone()))],
                    views: &[View::RawUav(2 * groups)],
                    samplers: &[],
                    groups: [groups, 1, 1],
                },
            )
            .unwrap_or_else(|e| panic!("dispatch: {e}"));
        stale += (0..groups as usize)
            .filter(|&g| out[0][2 * g] != 1 || out[0][2 * g + 1] != 1)
            .count() as u32;
    }
    stale
}

/// On a 64-lane host the program asks for `WaveSize(64)` and gets no barrier; on a 32-lane host
/// one group barrier with a UAV fence (mode 3), and on the hardware no read is stale. Off, the
/// translation is the one before.
#[test]
fn a_write_in_one_half_is_seen_by_a_read_in_the_other() {
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let host = Host::new(false).ok();
    for (writer, reader, branched) in [(5, 40, true), (40, 5, true), (5, 40, false), (40, 5, false)]
    {
        let label = format!("{writer}->{reader} branched={branched}");
        let native = cross_half(writer, reader, branched);
        let (wave, modes, _) = lowered(&native, 64, true);
        assert_eq!(wave, Some(64), "{label}");
        assert!(modes.is_empty(), "{label}: {modes:?}");
        let (wave, modes, shader) = lowered(&native, 32, true);
        assert_eq!(wave, None, "{label}");
        assert_eq!(modes, vec![1 | 2], "{label}");
        let (wave, modes, _) = lowered(&native, 32, false);
        assert_eq!((wave, modes), (None, vec![]), "{label}: off");
        if let Some(host) = &host {
            match host.compute_pipeline(&shader) {
                Ok(_) => assert_eq!(stale(host, &shader, 16, 256), 0, "{label}"),
                Err(e) => eprintln!("{label}: the hardware device does not take it: {e}; not run"),
            }
        }
    }
}

/// Write only, read only, a read before the write, and a wave32 program: no barrier, no
/// `WaveSize(64)`. A write then read inside one lane branch: a UAV fence alone (mode 2, never a
/// group wait), and the hardware does not hang when the upper half skips the branch.
#[test]
fn no_barrier_where_none_is_needed_and_no_wait_in_a_lane_branch() {
    let native_of = super::wave64_tests::native_of;
    let write_only = native_of(&[0x3402_0082, 0xE070_1000, 0x8002_0001], true, 64);
    let read_only = native_of(&[0x3402_0082, 0xE030_1000, 0x8002_0201], true, 64);
    let read_then_write = native_of(
        &[
            0x3402_0082,
            0xE030_1000,
            0x8002_0201,
            0x4A04_0481,
            0xE070_1000,
            0x8002_0201,
        ],
        true,
        64,
    );
    for (label, native) in [
        ("write only", write_only),
        ("read only", read_only),
        ("read then write", read_then_write),
    ] {
        let (wave, modes, _) = lowered(&native, 64, true);
        assert_eq!((wave, modes), (None, vec![]), "{label} on 64");
        let (_, modes, _) = lowered(&native, 32, true);
        assert!(modes.is_empty(), "{label} on 32: {modes:?}");
    }
    let wave32 = native_of(
        &[
            0xE070_0000,
            0x8002_0000,
            0xE030_0000,
            0x8002_0100,
            0xE070_0004,
            0x8002_0100,
        ],
        false,
        64,
    );
    let (_, modes, _) = lowered(&wave32, 32, true);
    assert!(modes.is_empty(), "wave32: {modes:?}");

    let divergent = native_of(
        &[
            0x3402_0082, // v_lshlrev_b32 v1, 2, v0
            0x7D88_0000, // v_cmp_gt_u32 vcc, s0, v0 (v0 < s0)
            0xBE8C_246A, // s_and_saveexec_b64 s[12:13], vcc
            0xBF88_0006, // s_cbranch_execz over store + load + store (6 words)
            0xE070_1000,
            0x8002_0001, // buffer_store_dword v0, v1, s[8:11], 0 offen
            0xE030_1000,
            0x8002_0201, // buffer_load_dword v2, v1, s[8:11], 0 offen
            0xE070_1000,
            0x8002_0201, // buffer_store_dword v2, v1, s[8:11], 0 offen
            0xBEFE_040C, // s_mov_b64 exec, s[12:13]
        ],
        true,
        64,
    );
    let (_, modes, shader) = lowered(&divergent, 32, true);
    assert_eq!(modes, vec![2], "a lane branch gets the fence alone");
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Ok(host) = Host::new(false) else {
        return;
    };
    let Ok((root, pso)) = host.compute_pipeline(&shader) else {
        eprintln!("the hardware device does not take it; not run");
        return;
    };
    let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
    ud[0] = 16; // lanes 0..15 enter; the upper half skips the branch
    let out = host
        .dispatch(
            &root,
            &pso,
            &Dispatch {
                roots: vec![(0, Root::Constants(ud))],
                views: &[View::RawUav(64)],
                samplers: &[],
                groups: [1, 1, 1],
            },
        )
        .expect("the lane branch's dispatch does not hang");
    let expected: Vec<u32> = (0..64).map(|i| if i < 16 { i } else { 0 }).collect();
    assert_eq!(out[0], expected);
}
