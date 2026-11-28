//! `VICTORY_LDS_PRIVATE` (LooperSalty/AnyXboxX PR #489, mauroalvare, GPL-3.0): which console
//! wave64 LDS patterns are proven lane-private, and what the lowering for a 32-lane host does
//! with them.

use super::lds_private::{TEST_ON, is_lane_private};
use super::wave64_tests::native;
use super::{lower, validator};
use crate::native::{NativeProgram, StageIo};
use crate::{io, ir, resource, structure};

/// DS `op vdst, addr, data0` at offset 0.
const fn ds(op: u8, vdst: u8, addr: u8, data0: u8) -> [u32; 2] {
    [
        0x36 << 26 | (op as u32) << 18,
        (vdst as u32) << 24 | (data0 as u32) << 8 | addr as u32,
    ]
}

const DS_WRITE_B32: u8 = 0x0D;
const DS_READ_B32: u8 = 0x36;

/// Lowers `native` for a 32-lane host with `VICTORY_LDS_PRIVATE` set to `enabled`; also
/// whether the analysis calls its LDS lane-private.
fn lower_wave32(native: &NativeProgram, enabled: bool) -> (lower::Lowered, bool) {
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource");
    let io = io::raise(&p, native).expect("io");
    let parts = lower::Parts {
        native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    };
    let private = is_lane_private(&p, &st, native);
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let was = lower::TEST_HOST_WAVE.replace(Some(32));
    let was_on = TEST_ON.replace(Some(enabled));
    let lowered = lower::lower(&parts);
    TEST_ON.set(was_on);
    lower::TEST_HOST_WAVE.set(was);
    (lowered.expect("lower"), private)
}

fn barriers(dxil: &[u8]) -> bool {
    dxil.windows(13).any(|w| w == b"dx.op.barrier")
}

fn validates(dxil: &[u8]) {
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        v.validate(&mut dxil.to_vec()).expect("validates");
    }
}

/// A wave64 program with 2 KiB LDS and a divergent `s_and_saveexec_b64` + `s_cbranch_execz`
/// branch around `body` (which uses LDS), then a store of `v5` per thread.
fn divergent_lds_probe(body: &[u32], threads: [u32; 3], rsrc2_extra: u32) -> NativeProgram {
    let mut w = vec![
        0x7D88_0080,                     // v_cmp_gt_u32 vcc, 0, v0
        0xBE8C_246A,                     // s_and_saveexec_b64 s[12:13], vcc
        0xBF88_0000 | body.len() as u32, // s_cbranch_execz past the body
    ];
    w.extend_from_slice(body);
    w.extend_from_slice(&[
        0xBEFE_040C, // s_mov_b64 exec, s[12:13]
        0x3402_0082, // v_lshlrev_b32 v1, 2, v0
        0x38 << 26 | 0x1C << 18 | 1 << 12,
        0x80 << 24 | 2 << 16 | 5 << 8 | 1, // buffer_store_dword v5, v1, s[8:11], 0 offen
    ]);
    let mut prog = native(&w);
    if let StageIo::Cs(cs) = &mut prog.io {
        cs.threads = threads;
        cs.rsrc2 |= (4 << 15) | rsrc2_extra; // 2 KiB LDS
    }
    prog
}

/// AoS per-thread slices, 2D `[8, 8, 1]` groups with flattened thread ids, SoA
/// `(sp << 8) + (v0 << 2)` and an odd stride `v0 * 12` are lane-private: with the switch the
/// program runs in host waves of 32 with no barrier; without it, it keeps `WaveSize(64)`.
#[test]
fn soa_aos_and_2d_group_stacks_are_lane_private() {
    // AoS 32-byte slice: (v0 << 5) | ((v1 & 7) << 2)
    let mut aos = vec![
        0x3404_0085, // v_lshlrev_b32 v2, 5, v0
        0x3606_0287, // v_and_b32 v3, 7, v1
        0x3406_0682, // v_lshlrev_b32 v3, 2, v3
        0x3804_0702, // v_or_b32 v2, v2, v3
        0x4A08_0081, // v_add_nc_u32 v4, 1, v0
    ];
    aos.extend_from_slice(&ds(DS_WRITE_B32, 0, 2, 4));
    aos.extend_from_slice(&ds(DS_READ_B32, 5, 2, 0));
    // 2D [8, 8, 1] SoA stack: flat = (v1 << 3) | v0; (flat << 2) + (s1 << 8)
    let mut d2 = vec![
        0x3404_0283, // v_lshlrev_b32 v2, 3, v1
        0x3804_0102, // v_or_b32 v2, v2, v0
        0x3404_0482, // v_lshlrev_b32 v2, 2, v2
        0x8F03_8801, // s_lshl_b32 s3, s1, 8
        0x4A04_0403, // v_add_nc_u32 v2, s3, v2
        0x4A08_0081, // v_add_nc_u32 v4, 1, v0
    ];
    d2.extend_from_slice(&ds(DS_WRITE_B32, 0, 2, 4));
    d2.extend_from_slice(&ds(DS_READ_B32, 5, 2, 0));
    // odd stride: v0 * 12
    let mut odd = vec![
        0x1604_008C, // v_mul_u32_u24 v2, 12, v0
        0x4A08_0081, // v_add_nc_u32 v4, 1, v0
    ];
    odd.extend_from_slice(&ds(DS_WRITE_B32, 0, 2, 4));
    odd.extend_from_slice(&ds(DS_READ_B32, 5, 2, 0));
    let cases = [
        ("aos", divergent_lds_probe(&aos, [64, 1, 1], 0)),
        // rsrc2 bit 11: TIDIG_COMP_CNT = 1 (v0 and v1)
        ("2d", divergent_lds_probe(&d2, [8, 8, 1], 1 << 11)),
        ("odd", divergent_lds_probe(&odd, [64, 1, 1], 0)),
    ];
    for (name, prog) in cases {
        let (on, private) = lower_wave32(&prog, true);
        assert!(private, "{name}: lane-private");
        assert_eq!(on.wave_size, None, "{name}");
        assert!(!barriers(&on.dxil), "{name}: no barrier");
        let (off, _) = lower_wave32(&prog, false);
        assert_eq!(off.wave_size, Some(64), "{name}: off keeps 64-lane waves");
        assert_ne!(on.dxil, off.dxil, "{name}");
        validates(&on.dxil);
        validates(&off.dxil);
    }
}

/// Shared, aliasing, atomic, overlapping-offset or unbounded patterns are refused and keep
/// `WaveSize(64)` with the switch on.
#[test]
fn shared_and_unsafe_patterns_are_refused() {
    let mut shared_const = vec![0x7E04_0280, 0x4A08_0081]; // v2 = 0, v4 = v0 + 1
    shared_const.extend_from_slice(&ds(DS_WRITE_B32, 0, 2, 4));
    shared_const.extend_from_slice(&ds(DS_READ_B32, 5, 2, 0));
    // cross-half alias: (v0 ^ 32) << 2 read beside a v0 << 2 write
    let mut xor_alias = vec![
        0x3404_0082, // v2 = v0 << 2
        0x3A06_00A0, // v_xor_b32 v3, 32, v0
        0x3406_0682, // v3 = (v0 ^ 32) << 2
        0x4A08_0081,
    ];
    xor_alias.extend_from_slice(&ds(DS_WRITE_B32, 0, 2, 4));
    xor_alias.extend_from_slice(&ds(DS_READ_B32, 5, 3, 0));
    // 32-lane wrap: (v0 & 31) << 2
    let mut mask31 = vec![
        0x3604_009F, // v_and_b32 v2, 31, v0
        0x3404_0482, // v2 <<= 2
        0x4A08_0081,
    ];
    mask31.extend_from_slice(&ds(DS_WRITE_B32, 0, 2, 4));
    mask31.extend_from_slice(&ds(DS_READ_B32, 5, 2, 0));
    // write at v0 << 2, read at (v0 << 2) + 4
    let mut overlap = vec![0x3404_0082, 0x4A08_0081];
    overlap.extend_from_slice(&ds(DS_WRITE_B32, 0, 2, 4));
    overlap.extend_from_slice(&[0x36 << 26 | (DS_READ_B32 as u32) << 18 | 4, (5 << 24) | 2]);
    // write at v0 << 2, read at v0 << 3
    let mut mixed = vec![0x3404_0082, 0x3406_0083, 0x4A08_0081];
    mixed.extend_from_slice(&ds(DS_WRITE_B32, 0, 2, 4));
    mixed.extend_from_slice(&ds(DS_READ_B32, 5, 3, 0));
    // AoS slice overflow: (v0 << 5) | ((v1 & 15) << 2) reaches 64 > 32
    let mut aos_overflow = vec![
        0x3404_0085,
        0x3606_028F, // v3 = v1 & 15
        0x3406_0682,
        0x3804_0702,
        0x4A08_0081,
    ];
    aos_overflow.extend_from_slice(&ds(DS_WRITE_B32, 0, 2, 4));
    aos_overflow.extend_from_slice(&ds(DS_READ_B32, 5, 2, 0));
    // an LDS atomic (ds_add_u32), even at v0 << 2
    let mut atomic = vec![0x3404_0082, 0x4A08_0081];
    atomic.extend_from_slice(&ds(0x00, 0, 2, 4));
    atomic.extend_from_slice(&ds(DS_READ_B32, 5, 2, 0));
    // 2D [8, 8, 1] group using only v0 << 2: (0,0) meets (0,1)
    let mut d2_bad = vec![0x3404_0082, 0x4A08_0081];
    d2_bad.extend_from_slice(&ds(DS_WRITE_B32, 0, 2, 4));
    d2_bad.extend_from_slice(&ds(DS_READ_B32, 5, 2, 0));
    let cases = [
        (
            "shared_const",
            divergent_lds_probe(&shared_const, [64, 1, 1], 0),
        ),
        (
            "xor_half_alias",
            divergent_lds_probe(&xor_alias, [64, 1, 1], 0),
        ),
        ("mask31_alias", divergent_lds_probe(&mask31, [64, 1, 1], 0)),
        (
            "overlap_offset4",
            divergent_lds_probe(&overlap, [64, 1, 1], 0),
        ),
        ("mixed_shift", divergent_lds_probe(&mixed, [64, 1, 1], 0)),
        (
            "aos_overflow",
            divergent_lds_probe(&aos_overflow, [64, 1, 1], 0),
        ),
        ("ds_atomic", divergent_lds_probe(&atomic, [64, 1, 1], 0)),
        (
            "2d_v0_only",
            divergent_lds_probe(&d2_bad, [8, 8, 1], 1 << 11),
        ),
    ];
    for (name, prog) in cases {
        let (on, private) = lower_wave32(&prog, true);
        assert!(!private, "{name}: refused");
        assert_eq!(on.wave_size, Some(64), "{name}: keeps 64-lane waves");
        let (off, _) = lower_wave32(&prog, false);
        assert_eq!(on.dxil, off.dxil, "{name}: unchanged");
    }
}
