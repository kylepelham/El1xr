//! End-to-end tests of synthetic GFX10 VALU shaders lowered to DXIL, validated
//! by `dxil.dll` when present, and executed on the host GPU and WARP.
//!
//! Covers RDNA2 hardware semantics that differ from naive DXIL lowering:
//! `v_med3_f32`/`v_med3_f16` with NaN operands, `v_fract_f32`/`v_fract_f16`
//! near `1.0`, turn-range reduction for `v_sin_*`/`v_cos_*`, and the LDS
//! float atomics `ds_min_f32`/`ds_max_f32`.

use super::host::{Dispatch, Host, Root, View};
use super::{HostShader, lower, validator};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;

/// SOP1 `s_mov_b32 sdst, src0`.
const fn s_mov_b32(sdst: u8, src0: u8) -> u32 {
    0xBE80_0000 | (sdst as u32) << 16 | 0x03 << 8 | src0 as u32
}

/// SOP2 `op sdst, src0, src1`.
const fn sop2(op: u8, sdst: u8, src0: u8, src1: u8) -> u32 {
    0x8000_0000
        | (op as u32 & 0x7F) << 23
        | (sdst as u32 & 0x7F) << 16
        | (src1 as u32) << 8
        | src0 as u32
}

/// SMEM `s_load_dwordx4 s[dst:dst+3], s[base:base+1], 0` (soffset = null).
const fn s_load_dwordx4(dst: u8, base: u8) -> [u32; 2] {
    [
        0x3D << 26 | 0x02 << 18 | (dst as u32) << 6 | (base as u32 >> 1),
        125 << 25,
    ]
}

/// VOP1 `op vdst, src0` (`src0`: 0..105 = SGPR, 256..511 = VGPR).
const fn vop1(op: u16, vdst: u8, src0: u16) -> u32 {
    0x7E00_0000 | (vdst as u32) << 17 | (op as u32) << 9 | (src0 as u32 & 0x1FF)
}

/// VOP3 `op vdst, src0, src1, src2` (no modifiers).
const fn vop3(op: u16, vdst: u8, src0: u16, src1: u16, src2: u16) -> [u32; 2] {
    vop3_mod(op, vdst, src0, src1, src2, 0, 0, 0, false)
}

/// VOP3P `op vdst, src0, src1, src2` (default opsel_hi: high halves for second element).
const fn vop3p(op: u16, vdst: u8, src0: u16, src1: u16, src2: u16) -> [u32; 2] {
    [
        0x33 << 26 | (op as u32 & 0x7F) << 16 | vdst as u32,
        (src0 as u32 & 0x1FF) | (src1 as u32 & 0x1FF) << 9 | (src2 as u32 & 0x1FF) << 18 | (3 << 27),
    ]
}

/// VOP3 `op vdst, src0, src1, src2` with explicit `abs`, `neg`, `omod`, `clamp`.
#[allow(clippy::too_many_arguments)]
const fn vop3_mod(
    op: u16,
    vdst: u8,
    src0: u16,
    src1: u16,
    src2: u16,
    abs: u8,
    neg: u8,
    omod: u8,
    clamp: bool,
) -> [u32; 2] {
    [
        0x35 << 26
            | (op as u32 & 0x3FF) << 16
            | (clamp as u32) << 15
            | (abs as u32 & 7) << 8
            | vdst as u32,
        (neg as u32 & 7) << 29
            | (omod as u32 & 3) << 27
            | (src0 as u32 & 0x1FF)
            | (src1 as u32 & 0x1FF) << 9
            | (src2 as u32 & 0x1FF) << 18,
    ]
}

/// MUBUF `buffer_store_dword vdata, off, s[srsrc:srsrc+3], 0 offset:byte_off`.
const fn buffer_store_dword(vdata: u8, srsrc: u8, byte_off: u16) -> [u32; 2] {
    [
        0x38 << 26 | 0x1C << 18 | (byte_off as u32 & 0xFFF),
        0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8,
    ]
}

const fn sgpr(n: u8) -> u16 {
    n as u16
}

const fn vgpr(n: u8) -> u16 {
    256 + n as u16
}

/// Builds and lowers a 1-thread synthetic RDNA2 compute shader that receives
/// 4 dwords of root constants in `s0..s3`, runs `body` (leaving its result in
/// `v0`), and stores `v0` to dword 0 of the raw UAV at heap index 0.
fn build_valu_cs(body: &[u32]) -> HostShader {
    build_cs(body, 1, 0)
}

/// [`build_valu_cs`] with `threads` threads in x (thread index in `v0`
/// on entry, before `body`) and `lds_bytes` of LDS (a multiple of 512).
fn build_cs(body: &[u32], threads: u32, lds_bytes: u32) -> HostShader {
    let mut words = Vec::new();
    // s[4:5] = descriptor table address (heap index 0 -> byte offset 0).
    words.push(s_mov_b32(5, 0x80)); // inline constant 0
    words.extend_from_slice(&s_load_dwordx4(8, 4));
    // Copy root constants s0..s3 into v1..v4 so VALU instructions operate on
    // VGPRs just as they do in real shaders.
    for i in 0..4u8 {
        words.push(vop1(0x001, i + 1, sgpr(i))); // v_mov_b32
    }
    words.extend_from_slice(body);
    words.extend_from_slice(&buffer_store_dword(0, 8, 0));
    words.push(S_ENDPGM);

    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 8,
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
            rsrc2: (5 << 1) | ((lds_bytes / 512) << 15), // 5 user SGPRs: s0..s4
            threads: [threads, 1, 1],
        }),
        code,
    };

    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res =
        resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, &native).expect("io::raise");
    let lowered = lower::lower(&lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    })
    .expect("lower");

    let shader = HostShader {
        stage: HwStage::Cs,
        dxil: lowered.dxil,
        user_data: lowered.user_data,
        samplers: lowered.samplers,
        static_samplers: Vec::new(),
        root_cbvs: lowered.root_cbvs,
        root_srvs: lowered.root_srvs,
        root_uavs: lowered.root_uavs,
        root_indexed_views: res.root_indexed_views,
        half_views: lowered.half_views,
        table_address_srvs: lowered.table_address_srvs,
        table_address_places: lowered.table_address_places,
    };

    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        let ours = copy[4..20].to_vec();
        v.validate(&mut copy).expect("DXIL validation failed");
        assert_eq!(copy[4..20], ours[..], "container hash mismatch");
    }

    shader
}

/// One GPU test at a time. With these tests on the hardware adapter and WARP
/// from several test threads at once, now and then none of their dispatches
/// ever completes and the test binary hangs; and two GPU tests at once on
/// WARP can end the test process with an access violation. Other GPU test
/// modules take this lock too.
pub(super) static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// How long [`host_waiting`] asks for a device that is there.
const DEVICE_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// [`Host::new`], asked again for up to [`DEVICE_WAIT`] when it fails for
/// another reason than a missing or too old device: a card that another
/// process holds or that is being reset can refuse a device for a while.
/// Once one wait has run out, later calls in the process ask only once.
fn host_waiting(label: &str, warp: bool) -> Result<Host, String> {
    static GAVE_UP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let start = std::time::Instant::now();
    let mut said = false;
    loop {
        match Host::new(warp) {
            Err(e)
                if !e.starts_with("the default device is the software adapter")
                    && !e.starts_with("the device supports SM")
                    && e != super::host::NO_CARD
                    && !GAVE_UP.load(std::sync::atomic::Ordering::Relaxed) =>
            {
                if start.elapsed() >= DEVICE_WAIT {
                    GAVE_UP.store(true, std::sync::atomic::Ordering::Relaxed);
                    return Err(format!("{e}, still after {DEVICE_WAIT:?}"));
                }
                if !said {
                    eprintln!("{label}: no device yet ({e}); asking again");
                    said = true;
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            made => return made,
        }
    }
}

/// Runs `shader` on every available SM 6.6 host (hardware GPU and WARP) for
/// each 4-dword input set and invokes `check(backend, case_index, inputs, result_dword)`.
fn run_cases(
    shader: &HostShader,
    cases: &[[u32; 4]],
    check: impl FnMut(&str, usize, [u32; 4], u32),
) {
    run_cases_on(shader, cases, &[("hardware", false), ("warp", true)], check);
}

fn run_cases_on(
    shader: &HostShader,
    cases: &[[u32; 4]],
    devices: &[(&str, bool)],
    mut check: impl FnMut(&str, usize, [u32; 4], u32),
) {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut ran = 0;
    for &(label, warp) in devices {
        let host = match host_waiting(label, warp) {
            Ok(host) => host,
            Err(e) => {
                eprintln!("no SM 6.6 {label} device ({e}); skipped");
                continue;
            }
        };
        let (root, pso) = host
            .compute_pipeline(shader)
            .unwrap_or_else(|e| panic!("{label}: compute_pipeline failed: {e}"));
        for (i, &inputs) in cases.iter().enumerate() {
            let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
            for u in &shader.user_data {
                ud[u.index as usize] = match (u.root, u.slot) {
                    (RootType::Constants, 0) => inputs[u.dword as usize],
                    (RootType::Table, 1) => 0,
                    other => panic!("unexpected user data {other:?}"),
                };
            }
            let out = host
                .dispatch(
                    &root,
                    &pso,
                    &Dispatch {
                        roots: vec![(0, Root::Constants(ud))],
                        views: &[View::RawUav(1)],
                        samplers: &[],
                        groups: [1, 1, 1],
                    },
                )
                .unwrap_or_else(|e| panic!("{label}: dispatch failed: {e}"));
            check(label, i, inputs, out[0][0]);
        }
        ran += 1;
    }
    if ran == 0 && devices.iter().all(|&(_, warp)| !warp) {
        // A case for the hardware adapter alone, on a machine without one.
        eprintln!("no SM 6.6 hardware device; a hardware-only case not run");
        return;
    }
    assert!(ran > 0, "no SM 6.6 device available ({devices:?})");
}

fn is_f16_nan(bits: u16) -> bool {
    (bits & 0x7FFF) > 0x7C00
}

fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits >> 15) << 31;
    let exp = (bits >> 10) & 0x1F;
    let mant = bits & 0x3FF;
    let f32_bits = match exp {
        0 => {
            if mant == 0 {
                sign
            } else {
                let mut m = u32::from(mant);
                let mut e = 127 - 14;
                while (m & 0x400) == 0 {
                    m <<= 1;
                    e -= 1;
                }
                sign | (e << 23) | ((m & 0x3FF) << 13)
            }
        }
        0x1F => sign | (0xFF << 23) | (u32::from(mant) << 13),
        _ => sign | ((u32::from(exp) + 112) << 23) | (u32::from(mant) << 13),
    };
    f32::from_bits(f32_bits)
}

#[test]
fn packed_add_selects_halves_of_inline_constants() {
    // Add the inline constant 1/(2*pi) to v1 (zero) to read back its two halves.
    // The same GFX10 source field (248) has a different bit pattern for a
    // packed floating-point and a packed integer instruction.
    let cases = [
        // v_pk_add_f16 v0, 0x3118, v1
        ([0xcc0f4000, 0x1a0202f8], 0x0000_3118),
        // v_pk_add_f16 v0, 0x3118, v1 op_sel_hi:[0,1] (use low twice)
        ([0xcc0f4000, 0x120202f8], 0x3118_3118),
        // v_pk_add_u16 v0, 0x3e22f983, v1
        ([0xcc0a4000, 0x1a0202f8], 0x3e22_f983),
    ];
    for (words, expected) in cases {
        let shader = build_valu_cs(&words);
        run_cases(&shader, &[[0; 4]], |backend, _, _, got| {
            assert_eq!(got, expected, "{backend}: {words:08x?}");
        });
    }
}

/// 64-bit floats, which the title's water volumetrics count their lanes in: `v_add_f64` and
/// `v_mul_f64` of register pairs (one operand negated, one an inline double),
/// `v_cvt_f64_f32`, and `v_cvt_f32_f64` rounding to nearest (1 + 0.75 of a float's last
/// place becomes 1 + one place). The doubles come in s0..s3 (v1..v4): a in v[1:2], b in
/// v[3:4].
#[test]
fn f64_arithmetic_and_conversions_are_ieee() {
    let to_f32 = vop1(0x0F, 0, vgpr(5)); // v_cvt_f32_f64 v0, v[5:6]
    let d = |a: f64, b: f64| {
        let (a, b) = (a.to_bits(), b.to_bits());
        [a as u32, (a >> 32) as u32, b as u32, (b >> 32) as u32]
    };
    let with = |first: &[u32]| {
        let mut w = first.to_vec();
        w.push(to_f32);
        w
    };
    let add = with(&vop3(0x164, 5, vgpr(1), vgpr(3), 0)); // v_add_f64 v[5:6], v[1:2], v[3:4]
    let neg_mul = with(&vop3_mod(0x165, 5, vgpr(1), vgpr(3), 0, 0, 1, 0, false)); // -a * b
    let half = with(&vop3(0x164, 5, 240, vgpr(1), 0)); // v_add_f64 v[5:6], 0.5, v[1:2]
    let mut wide = vec![vop1(0x10, 5, vgpr(1))]; // v_cvt_f64_f32 v[5:6], v1
    wide.extend(vop3(0x164, 5, vgpr(5), vgpr(5), 0)); // v_add_f64 v[5:6], v[5:6], v[5:6]
    wide.push(to_f32);
    let near = 1.0 + 3.0 * 2f64.powi(-25);
    let cases: [(&[u32], [u32; 4], f32); 6] = [
        (&add, d(1.5, 2.25), 3.75),
        (&add, d(near, 0.0), f32::from_bits(0x3F80_0001)),
        (&add, d(1e300, -1e300), 0.0),
        (&neg_mul, d(3.0, 0.5), -1.5),
        (&half, d(2.0, 0.0), 2.5),
        (&wide, [1.25f32.to_bits(), 0, 0, 0], 2.5),
    ];
    for (body, inputs, want) in cases {
        let shader = build_valu_cs(body);
        run_cases(&shader, &[inputs], |backend, _, _, got| {
            assert_eq!(
                f32::from_bits(got),
                want,
                "{backend}: {body:08x?} on {inputs:08x?}"
            );
        });
    }
}

/// The lane `v_permlane16_b32` (`cross` false) or `v_permlanex16_b32` reads
/// for `lane`, with selector dwords `s1` (lanes 0-7 of a row) and `s2`.
fn permlane_source(lane: u32, s1: u32, s2: u32, cross: bool) -> u32 {
    let sel = u64::from(s1) | u64::from(s2) << 32;
    let pick = (sel >> (4 * (lane & 15)) & 15) as u32;
    let row = if cross {
        (lane & !31) | ((lane & 16) ^ 16)
    } else {
        lane & !15
    };
    row | pick
}

#[test]
fn v_permlane16_and_x16_read_the_lanes_their_selectors_pick() {
    // 32 lanes, each with its lane number in v0; v1 = permute(v0, s0, s1);
    // lane `read` of v1 into s12, then into v0 for the store.
    let selectors: [(u32, u32); 3] = [
        (0x7654_3210, 0xfedc_ba98), // identity within the row
        (0x89ab_cdef, 0x0123_4567), // reversed
        (0x1111_1111, 0xf0f0_f0f0), // repeats
    ];
    for (op, cross) in [(0x377u16, false), (0x378, true)] {
        for read in [0u8, 5, 15, 16, 22, 31] {
            let mut body = Vec::new();
            body.extend_from_slice(&vop3(op, 1, vgpr(0), sgpr(0), sgpr(1)));
            // v_readlane_b32 s12, v1, read (inline constant 128 + read)
            body.extend_from_slice(&vop3(0x360, 12, vgpr(1), 128 + u16::from(read), 0));
            body.push(vop1(0x001, 0, sgpr(12))); // v_mov_b32 v0, s12
            let shader = build_cs(&body, 32, 0);
            let inputs: Vec<[u32; 4]> = selectors.iter().map(|&(a, b)| [a, b, 0, 0]).collect();
            // Cross-lane code declares WaveSize(32), which WARP's pipeline
            // creation refuses: hardware only.
            run_cases_on(
                &shader,
                &inputs,
                &[("hardware", false)],
                |backend, i, inp, got| {
                    let want = permlane_source(u32::from(read), inp[0], inp[1], cross);
                    assert_eq!(
                        got, want,
                        "{backend}: op {op:#x} selectors {:08x?}, lane {read}",
                        selectors[i]
                    );
                },
            );
        }
    }
}

/// Lowers `body` with `fix` set as `on` for this thread.
fn build_cs_with(fix: lower::isa_fixes::Fix, on: bool, body: &[u32], threads: u32) -> HostShader {
    lower::isa_fixes::set_for_test(fix, Some(on));
    let shader = build_cs(body, threads, 0);
    lower::isa_fixes::set_for_test(fix, None);
    shader
}

#[test]
fn s_min_and_s_max_set_scc_when_the_first_operand_is_chosen() {
    use lower::isa_fixes::Fix;
    let cases: [[u32; 4]; 7] = [
        [5, 3, 0, 0],
        [3, 5, 0, 0],
        [4, 4, 0, 0],
        [0, 7, 0, 0],
        [7, 0, 0, 0],
        [u32::MAX, 1, 0, 0],
        [1, u32::MAX, 0, 0],
    ];
    // (SOP2 opcode, name, first operand chosen, the result)
    type Rule = fn(u32, u32) -> bool;
    let ops: [(u8, &str, Rule); 4] = [
        (6, "s_min_i32", |a, b| (a as i32) < (b as i32)),
        (7, "s_min_u32", |a, b| a < b),
        (8, "s_max_i32", |a, b| (a as i32) > (b as i32)),
        (9, "s_max_u32", |a, b| a > b),
    ];
    for (op, name, first) in ops {
        for fixed in [true, false] {
            let body = [
                sop2(op, 12, 0, 1),
                sop2(10, 13, 129, 128),       // s_cselect_b32 s13, 1, 0
                vop1(0x001, 0, sgpr(13)), // v_mov_b32 v0, s13
            ];
            let shader = build_cs_with(Fix::SccMinMax, fixed, &body, 1);
            run_cases(&shader, &cases, |backend, _, [a, b, ..], got| {
                let chosen = if first(a, b) { a } else { b };
                // Off: SCC = (D != 0), as before the fix.
                let want = if fixed { first(a, b) } else { chosen != 0 };
                assert_eq!(got, u32::from(want), "{backend}: {name} {a:#x}, {b:#x} (fixed: {fixed})");
            });
        }
    }
}

#[test]
fn v_writelane_takes_its_lane_from_s1_masked_to_the_wave() {
    use lower::isa_fixes::Fix;
    // 32 lanes, each with its lane number in v0; v_writelane_b32 v0, s0, s1; then lane s2
    // of v0 into s12, and into v0 for the store.
    let body = [
        vop3(0x361, 0, sgpr(0), sgpr(1), 0)[0],
        vop3(0x361, 0, sgpr(0), sgpr(1), 0)[1],
        vop3(0x360, 12, vgpr(0), sgpr(2), 0)[0],
        vop3(0x360, 12, vgpr(0), sgpr(2), 0)[1],
        vop1(0x001, 0, sgpr(12)),
    ];
    // (value, lane select, lane read)
    let cases: [[u32; 4]; 5] = [[7, 1, 1, 0], [7, 33, 1, 0], [7, 33, 2, 0], [7, 63, 31, 0], [7, 0x8000_0005, 5, 0]];
    for fixed in [true, false] {
        let shader = build_cs_with(Fix::WritelaneMask, fixed, &body, 32);
        // Cross-lane code declares WaveSize(32), which WARP refuses: hardware only.
        run_cases_on(&shader, &cases, &[("hardware", false)], |backend, _, [value, select, read, _], got| {
            let lane = if fixed { select & 31 } else { select };
            let want = if lane == read { value } else { read };
            assert_eq!(got, want, "{backend}: write lane {select:#x}, read lane {read} (fixed: {fixed})");
        });
    }
}

#[test]
fn v_med3_f32_matches_rdna2_with_nan() {
    // v_med3_f32 v0, v1, v2, v3 (VOP3 opcode 0x157)
    let shader = build_valu_cs(&vop3(0x157, 0, vgpr(1), vgpr(2), vgpr(3)));
    let nan = f32::NAN.to_bits();
    let f = f32::to_bits;

    let cases: &[([u32; 4], Option<f32>)] = &[
        // Normal medians (all orderings).
        ([f(1.0), f(2.0), f(3.0), 0], Some(2.0)),
        ([f(3.0), f(1.0), f(2.0), 0], Some(2.0)),
        ([f(-5.0), f(0.0), f(5.0), 0], Some(0.0)),
        ([f(1.0), f(1.0), f(2.0), 0], Some(1.0)),
        // One NaN: RDNA2 returns min3 of the non-NaN operands.
        ([f(1.0), f(2.0), nan, 0], Some(1.0)),
        ([nan, f(1.0), f(0.0), 0], Some(0.0)),
        ([nan, f(0.0), f(1.0), 0], Some(0.0)),
        ([f(2.0), nan, f(1.0), 0], Some(1.0)),
        ([f(-3.0), nan, f(4.0), 0], Some(-3.0)),
        // Two NaNs: returns the sole non-NaN operand.
        ([nan, f(5.0), nan, 0], Some(5.0)),
        ([nan, nan, f(-2.0), 0], Some(-2.0)),
        ([f(7.0), nan, nan, 0], Some(7.0)),
        // Three NaNs: returns NaN.
        ([nan, nan, nan, 0], None),
    ];

    let inputs: Vec<[u32; 4]> = cases.iter().map(|c| c.0).collect();
    run_cases(&shader, &inputs, |backend, i, inp, got| {
        let expect = cases[i].1;
        let got_f = f32::from_bits(got);
        match expect {
            Some(want) => assert_eq!(
                got_f,
                want,
                "{backend}: v_med3_f32({:?}, {:?}, {:?}) = {got_f} ({got:#010x}), want {want}",
                f32::from_bits(inp[0]),
                f32::from_bits(inp[1]),
                f32::from_bits(inp[2]),
            ),
            None => assert!(
                got_f.is_nan(),
                "{backend}: v_med3_f32(NaN, NaN, NaN) = {got_f} ({got:#010x}), want NaN",
            ),
        }
    });
}

/// RDNA2 orders -0 below +0 in its maximums and minimums; DXIL's FMax and
/// FMin compare and select, which can give either zero.
#[test]
fn max_and_min_order_negative_zero_below_positive_zero() {
    let (pz, nz) = (0_u32, 0x8000_0000_u32);
    // Each case has a -0 and a +0 among its first two operands.
    let cases = [
        [nz, pz, nz, 0],
        [pz, nz, nz, 0],
        [nz, pz, pz, 0],
        [pz, nz, pz, 0],
    ];
    let ops = [
        ("v_max_f32", 0x110, pz),
        ("v_min_f32", 0x10F, nz),
        ("v_max3_f32", 0x154, pz),
        ("v_min3_f32", 0x151, nz),
    ];
    for (name, op, want) in ops {
        let shader = build_valu_cs(&vop3(op, 0, vgpr(1), vgpr(2), vgpr(3)));
        run_cases(&shader, &cases, |backend, _, inp, got| {
            assert_eq!(got, want, "{backend}: {name} {inp:x?}");
        });
    }
}

#[test]
fn v_med3_f16_matches_rdna2_with_nan() {
    // v_med3_f16 v0, v1, v2, v3 (VOP3 opcode 0x357)
    let shader = build_valu_cs(&vop3(0x357, 0, vgpr(1), vgpr(2), vgpr(3)));
    let h0 = 0x0000u32; // 0.0
    let h1 = 0x3C00u32; // 1.0
    let h2 = 0x4000u32; // 2.0
    let h3 = 0x4200u32; // 3.0
    let h5 = 0x4500u32; // 5.0
    let hn2 = 0xC000u32; // -2.0
    let nan = 0x7E00u32;

    let cases: &[([u32; 4], Option<u16>)] = &[
        ([h1, h2, h3, 0], Some(h2 as u16)),
        ([hn2, h0, h3, 0], Some(h0 as u16)),
        ([h1, h2, nan, 0], Some(h1 as u16)),
        ([nan, h1, h0, 0], Some(h0 as u16)),
        ([nan, h0, h1, 0], Some(h0 as u16)),
        ([h2, nan, h1, 0], Some(h1 as u16)),
        ([nan, h5, nan, 0], Some(h5 as u16)),
        ([nan, nan, nan, 0], None),
    ];

    let inputs: Vec<[u32; 4]> = cases.iter().map(|c| c.0).collect();
    run_cases(&shader, &inputs, |backend, i, inp, got| {
        let expect = cases[i].1;
        let got_h = got as u16;
        match expect {
            Some(want) => assert_eq!(
                got_h, want,
                "{backend}: v_med3_f16({:#06x}, {:#06x}, {:#06x}) = {got_h:#06x}, want {want:#06x}",
                inp[0], inp[1], inp[2],
            ),
            None => assert!(
                is_f16_nan(got_h),
                "{backend}: v_med3_f16(NaN, NaN, NaN) = {got_h:#06x}, want NaN",
            ),
        }
    });
}

/// `v_cmp_lg_*` is "less or greater": ordered and not equal, so false when
/// either operand is a NaN (RDNA2 ISA; the same on gfx1036 hardware).
#[test]
fn v_cmp_lg_is_false_for_nan() {
    // v_cmp_lg_{f32,f16}_e64 s20, v1, v2 (VOPC 0x005 / 0x0cd in VOP3);
    // v_cndmask_b32_e64 v0, 0, 1, s20 (VOP3 0x101)
    let nan = f32::NAN.to_bits();
    let (inf, ninf) = (f32::INFINITY.to_bits(), f32::NEG_INFINITY.to_bits());
    let f = f32::to_bits;
    let f32_cases: &[([u32; 4], u32)] = &[
        ([f(1.0), f(2.0), 0, 0], 1),
        ([f(2.0), f(1.0), 0, 0], 1),
        ([f(1.0), f(1.0), 0, 0], 0),
        ([f(0.0), f(-0.0), 0, 0], 0),
        ([inf, ninf, 0, 0], 1),
        ([inf, inf, 0, 0], 0),
        ([nan, f(1.0), 0, 0], 0),
        ([f(1.0), nan, 0, 0], 0),
        ([nan, nan, 0, 0], 0),
        ([0x7F80_0001, f(0.0), 0, 0], 0), // a signalling NaN
    ];
    let f16_cases: &[([u32; 4], u32)] = &[
        ([0x3C00, 0x4000, 0, 0], 1),
        ([0x4000, 0x3C00, 0, 0], 1),
        ([0x3C00, 0x3C00, 0, 0], 0),
        ([0x0000, 0x8000, 0, 0], 0),
        ([0x7C00, 0xFC00, 0, 0], 1),
        ([0x7E00, 0x3C00, 0, 0], 0),
        ([0x3C00, 0x7E00, 0, 0], 0),
        ([0x7E00, 0x7E00, 0, 0], 0),
        ([0x7C01, 0x0000, 0, 0], 0),           // a signalling NaN
        ([0xABCD_3C00, 0x1234_7E00, 0, 0], 0), // only the low halves are read
    ];
    for (op, what, cases) in [
        (0x005u16, "v_cmp_lg_f32", f32_cases),
        (0x0cd, "v_cmp_lg_f16", f16_cases),
    ] {
        let mut body = vop3(op, 20, vgpr(1), vgpr(2), 0x80).to_vec();
        body.extend_from_slice(&vop3(0x101, 0, 0x80, 0x81, sgpr(20)));
        let shader = build_valu_cs(&body);
        let inputs: Vec<[u32; 4]> = cases.iter().map(|c| c.0).collect();
        run_cases(&shader, &inputs, |backend, i, inp, got| {
            let want = cases[i].1;
            assert_eq!(
                got, want,
                "{backend}: {what}({:#010x}, {:#010x}) = {got}, want {want}",
                inp[0], inp[1],
            );
        });
    }
}

#[test]
fn v_fract_f32_never_returns_one() {
    // v_fract_f32 v0, v1 (VOP1 opcode 0x020)
    let shader = build_valu_cs(&[vop1(0x020, 0, vgpr(1))]);
    let f = f32::to_bits;
    let below_one = 0x3F7F_FFFFu32;

    let cases: &[(u32, Option<u32>)] = &[
        // Tiny negatives: must clamp strictly below 1.0 (not 0x3f800000).
        (f(-1e-10), Some(below_one)),
        (f(-1e-8), Some(below_one)),
        (f(-2.0f32.powi(-25)), Some(below_one)),
        (f(-2.0f32.powi(-24)), Some(below_one)),
        // Normal values.
        (f(0.0), Some(f(0.0))),
        (f(-0.0), Some(f(0.0))),
        (f(0.25), Some(f(0.25))),
        (f(3.75), Some(f(0.75))),
        (f(-0.25), Some(f(0.75))),
        (f(-3.25), Some(f(0.75))),
        (f(1.0), Some(f(0.0))),
        (f(-1.0), Some(f(0.0))),
        // Non-finite inputs yield NaN.
        (f(f32::NAN), None),
        (f(f32::INFINITY), None),
        (f(f32::NEG_INFINITY), None),
    ];

    let inputs: Vec<[u32; 4]> = cases.iter().map(|&(x, _)| [x, 0, 0, 0]).collect();
    run_cases(&shader, &inputs, |backend, i, inp, got| {
        let expect = cases[i].1;
        match expect {
            Some(want) => assert_eq!(
                got,
                want,
                "{backend}: v_fract_f32({:?} / {:#010x}) = {got:#010x} ({:?}), want {want:#010x}",
                f32::from_bits(inp[0]),
                inp[0],
                f32::from_bits(got),
            ),
            None => assert!(
                f32::from_bits(got).is_nan(),
                "{backend}: v_fract_f32({:?}) = {got:#010x}, want NaN",
                f32::from_bits(inp[0]),
            ),
        }
    });
}

#[test]
fn v_fract_f16_never_returns_one() {
    // v_fract_f16 v0, v1 (VOP1 opcode 0x05f)
    let shader = build_valu_cs(&[vop1(0x05f, 0, vgpr(1))]);
    let below_one = 0x3BFFu16; // 1.0 - 2^-11

    assert_eq!(f16_to_f32(0x9400), -2.0f32.powi(-10));
    assert_eq!(f16_to_f32(0x9000), -2.0f32.powi(-11));
    assert_eq!(f16_to_f32(0x8C00), -2.0f32.powi(-12));

    let cases: &[(u16, Option<u16>)] = &[
        // Negatives in (-2^-11, 0): must clamp to 0x3BFF, never 0x3C00 (1.0).
        (0x8C00, Some(below_one)), // -2^-12
        (0x8400, Some(below_one)), // -2^-14
        (0x8001, Some(below_one)), // -2^-24 (smallest negative f16 subnormal)
        (0x9000, Some(below_one)), // -2^-11 (exact 1 - 2^-11 = 0x3BFF)
        (0x9400, Some(0x3BFE)),    // -2^-10 (exact 1 - 2^-10 = 0x3BFE)
        // Normal values.
        (0x0000, Some(0x0000)), // 0.0 -> 0.0
        (0x3400, Some(0x3400)), // 0.25 -> 0.25
        (0xB400, Some(0x3A00)), // -0.25 -> 0.75
        (0x4300, Some(0x3800)), // 3.5 -> 0.5
        (0x3C00, Some(0x0000)), // 1.0 -> 0.0
        // Non-finite inputs yield NaN.
        (0x7E00, None), // NaN
        (0x7C00, None), // +inf
        (0xFC00, None), // -inf
    ];

    let inputs: Vec<[u32; 4]> = cases
        .iter()
        .map(|&(x, _)| [u32::from(x), 0, 0, 0])
        .collect();
    run_cases(&shader, &inputs, |backend, i, inp, got| {
        let expect = cases[i].1;
        let got_h = got as u16;
        match expect {
            Some(want) => assert_eq!(
                got_h, want,
                "{backend}: v_fract_f16({:#06x}) = {got_h:#06x}, want {want:#06x}",
                inp[0],
            ),
            None => assert!(
                is_f16_nan(got_h),
                "{backend}: v_fract_f16({:#06x}) = {got_h:#06x}, want NaN",
                inp[0],
            ),
        }
    });
}

/// RDNA2's flt16_to_snorm16 / flt16_to_unorm16: clamp, scale by 32767 or
/// 65535, round the exact product to nearest even; NaN gives 0.
fn cvt_norm16_reference(bits: u16, signed: bool) -> u16 {
    let x = f16_to_f32(bits);
    if x.is_nan() {
        return 0;
    }
    let (lo, scale) = if signed {
        (-1.0, 32767.0)
    } else {
        (0.0, 65535.0)
    };
    // f64 holds the product of an f16 and a 16-bit scale exactly.
    let p = f64::from(x.clamp(lo, 1.0)) * scale;
    p.round_ties_even() as i32 as u16
}

/// `v_cvt_norm_*16_f16` against the exact product, rounded once. One test per instruction: each
/// is ~1,200 one-dispatch cases on two devices (100 s under load), so the gate's shards can run
/// them side by side.
fn cvt_norm16_rounds_the_exact_product(op: u16, signed: bool, what: &str) {
    // Every 251st f16 pattern, plus the values where an f32 product would
    // round before the rounding to an integer, ties, and the edges.
    let mut bits: Vec<u16> = (0..=u16::MAX).step_by(251).collect();
    bits.extend([
        0x0000, 0x8000, 0x0001, 0x8001, 0x03FF, 0x0400, 0x3800, 0xB800, 0x3801, 0xB801, 0x37FF,
        0x3BFF, 0xBBFF, 0x3C00, 0xBC00, 0x3C01, 0x7BFF, 0x7C00, 0xFC00, 0x7E00, 0xFE00, 0x7C01,
        0x3A9B, 0xBA9B, 0x2E66, 0x1400,
    ]);
    // v_cvt_norm_*16_f16 v0, v1 (VOP1); v0's high half starts at 0.
    let shader = build_valu_cs(&[vop1(0x001, 0, 128), vop1(op, 0, vgpr(1))]);
    let inputs: Vec<[u32; 4]> = bits.iter().map(|&b| [u32::from(b), 0, 0, 0]).collect();
    run_cases(&shader, &inputs, |backend, i, _, got| {
        let want = cvt_norm16_reference(bits[i], signed);
        assert_eq!(
            got,
            u32::from(want),
            "{backend}: {what}({:#06x}) = {got:#010x}, want {want:#06x}",
            bits[i],
        );
    });
}

#[test]
fn v_cvt_norm_i16_f16_rounds_the_exact_product() {
    cvt_norm16_rounds_the_exact_product(0x063, true, "v_cvt_norm_i16_f16");
}

#[test]
fn v_cvt_norm_u16_f16_rounds_the_exact_product() {
    cvt_norm16_rounds_the_exact_product(0x064, false, "v_cvt_norm_u16_f16");
}

#[test]
fn v_sin_and_v_cos_f32_reduce_large_turns() {
    let sin_shader = build_valu_cs(&[vop1(0x035, 0, vgpr(1))]);
    let cos_shader = build_valu_cs(&[vop1(0x036, 0, vgpr(1))]);
    let f = f32::to_bits;
    let half_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;

    let sin_cases: &[(f32, Option<f32>)] = &[
        (0.0, Some(0.0)),
        (0.25, Some(1.0)),
        (255.0, Some(0.0)),
        (255.25, Some(1.0)),
        (255.5, Some(0.0)),
        (-255.25, Some(-1.0)),
        (10_000.125, Some(half_sqrt2)),
        (f32::NAN, None),
        (f32::INFINITY, None),
        (f32::NEG_INFINITY, None),
    ];
    let sin_inputs: Vec<[u32; 4]> = sin_cases.iter().map(|&(x, _)| [f(x), 0, 0, 0]).collect();
    run_cases(&sin_shader, &sin_inputs, |backend, i, inp, got| {
        let expect = sin_cases[i].1;
        let got_f = f32::from_bits(got);
        match expect {
            Some(want) => assert!(
                (got_f - want).abs() < 1e-5,
                "{backend}: v_sin_f32({}) = {got_f}, want {want} (err = {})",
                f32::from_bits(inp[0]),
                (got_f - want).abs(),
            ),
            None => assert!(
                got_f.is_nan(),
                "{backend}: v_sin_f32({}) = {got_f}, want NaN",
                f32::from_bits(inp[0]),
            ),
        }
    });

    let cos_cases: &[(f32, Option<f32>)] = &[
        (0.0, Some(1.0)),
        (0.25, Some(0.0)),
        (255.0, Some(1.0)),
        (255.25, Some(0.0)),
        (255.5, Some(-1.0)),
        (-255.5, Some(-1.0)),
        (10_000.125, Some(half_sqrt2)),
        (f32::NAN, None),
        (f32::INFINITY, None),
        (f32::NEG_INFINITY, None),
    ];
    let cos_inputs: Vec<[u32; 4]> = cos_cases.iter().map(|&(x, _)| [f(x), 0, 0, 0]).collect();
    run_cases(&cos_shader, &cos_inputs, |backend, i, inp, got| {
        let expect = cos_cases[i].1;
        let got_f = f32::from_bits(got);
        match expect {
            Some(want) => assert!(
                (got_f - want).abs() < 1e-5,
                "{backend}: v_cos_f32({}) = {got_f}, want {want} (err = {})",
                f32::from_bits(inp[0]),
                (got_f - want).abs(),
            ),
            None => assert!(
                got_f.is_nan(),
                "{backend}: v_cos_f32({}) = {got_f}, want NaN",
                f32::from_bits(inp[0]),
            ),
        }
    });

    // Main's `trig_turns` preserves sin(-0.0) = -0.0 and produces exact +0.0 at
    // half-turns (sin) and quarter-turns (cos).
    let exact_sin: &[(u32, u32)] = &[
        (0x8000_0000, 0x8000_0000), // sin(-0.0) = -0.0
        (f(255.0), 0),              // sin(255.0) = +0.0
        (f(255.5), 0),              // sin(255.5) = +0.0
    ];
    let exact_sin_in: Vec<[u32; 4]> = exact_sin.iter().map(|&(x, _)| [x, 0, 0, 0]).collect();
    run_cases(&sin_shader, &exact_sin_in, |backend, i, inp, got| {
        let want = exact_sin[i].1;
        assert_eq!(
            got, want,
            "{backend}: v_sin_f32({:#010x}) = {got:#010x}, want {want:#010x}",
            inp[0],
        );
    });
    let exact_cos: &[(u32, u32)] = &[
        (f(0.25), 0),   // cos(0.25) = +0.0
        (f(255.25), 0), // cos(255.25) = +0.0
    ];
    let exact_cos_in: Vec<[u32; 4]> = exact_cos.iter().map(|&(x, _)| [x, 0, 0, 0]).collect();
    run_cases(&cos_shader, &exact_cos_in, |backend, i, inp, got| {
        let want = exact_cos[i].1;
        assert_eq!(
            got, want,
            "{backend}: v_cos_f32({:#010x}) = {got:#010x}, want {want:#010x}",
            inp[0],
        );
    });
}

#[test]
fn v_cvt_u16_and_i16_f16_saturate() {
    // v_mov_b32 v0, 0; v_cvt_u16_f16 / v_cvt_i16_f16 v0, v1 (VOP1 0x052 / 0x053).
    let cases: &[(u16, u16, u16)] = &[
        // (f16 input, u16 result, i16 result)
        (0x0000, 0, 0),          // 0
        (0x8000, 0, 0),          // -0
        (0x3E00, 1, 1),          // 1.5 -> 1 (toward zero)
        (0xBE00, 0, 0xFFFF),     // -1.5 -> 0 / -1
        (0x57D0, 125, 125),      // 125.0
        (0x7800, 32768, 32767),  // 32768 saturates i16
        (0x77FF, 32752, 32752),  // 32752, the largest f16 below 32768
        (0xF800, 0, 0x8000),     // -32768 fits i16
        (0xF801, 0, 0x8000),     // -32800 saturates i16
        (0x7BFF, 65504, 32767),  // max finite f16
        (0xFBFF, 0, 0x8000),     // -65504
        (0x7C00, 0xFFFF, 32767), // +inf
        (0xFC00, 0, 0x8000),     // -inf
        (0x7E00, 0, 0),          // NaN
        (0xFE00, 0, 0),          // -NaN
        (0x0001, 0, 0),          // smallest subnormal
    ];
    for (op, what, pick) in [
        (0x052u16, "v_cvt_u16_f16", 0usize),
        (0x053, "v_cvt_i16_f16", 1),
    ] {
        let shader = build_valu_cs(&[vop1(0x001, 0, 128), vop1(op, 0, vgpr(1))]);
        let inputs: Vec<[u32; 4]> = cases.iter().map(|c| [u32::from(c.0), 0, 0, 0]).collect();
        run_cases(&shader, &inputs, |backend, i, _, got| {
            let want = if pick == 0 { cases[i].1 } else { cases[i].2 };
            assert_eq!(
                got,
                u32::from(want),
                "{backend}: {what}({:#06x}) = {got:#010x}, want {want:#06x}",
                cases[i].0,
            );
        });
    }
}

#[test]
fn v_sin_and_v_cos_f16_reduce_large_turns() {
    let sin_shader = build_valu_cs(&[vop1(0x060, 0, vgpr(1))]);
    let cos_shader = build_valu_cs(&[vop1(0x061, 0, vgpr(1))]);

    // Sanity-check the f16 bit encodings of large turns.
    assert_eq!(f16_to_f32(0x5BF8), 255.0);
    assert_eq!(f16_to_f32(0x5BFA), 255.25);
    assert_eq!(f16_to_f32(0x5BFC), 255.5);
    assert_eq!(f16_to_f32(0x7BFF), 65504.0);

    let sin_cases: &[(u16, Option<f32>)] = &[
        (0x5BF8, Some(0.0)),  // 255.0
        (0x5BFA, Some(1.0)),  // 255.25
        (0x5BFC, Some(0.0)),  // 255.5
        (0xDBFA, Some(-1.0)), // -255.25
        (0x7BFF, Some(0.0)),  // 65504.0 (largest finite f16, exact integer)
        (0x7E00, None),       // NaN
        (0x7C00, None),       // +inf
        (0xFC00, None),       // -inf
    ];
    let sin_inputs: Vec<[u32; 4]> = sin_cases
        .iter()
        .map(|&(x, _)| [u32::from(x), 0, 0, 0])
        .collect();
    run_cases(&sin_shader, &sin_inputs, |backend, i, inp, got| {
        let expect = sin_cases[i].1;
        let got_h = got as u16;
        match expect {
            Some(want) => {
                let got_f = f16_to_f32(got_h);
                assert!(
                    (got_f - want).abs() < 1e-3,
                    "{backend}: v_sin_f16({:#06x} = {}) = {got_f} ({got_h:#06x}), want {want}",
                    inp[0],
                    f16_to_f32(inp[0] as u16),
                );
            }
            None => assert!(
                is_f16_nan(got_h),
                "{backend}: v_sin_f16({:#06x}) = {got_h:#06x}, want NaN",
                inp[0],
            ),
        }
    });

    let cos_cases: &[(u16, Option<f32>)] = &[
        (0x5BF8, Some(1.0)),  // 255.0
        (0x5BFA, Some(0.0)),  // 255.25
        (0x5BFC, Some(-1.0)), // 255.5
        (0x7BFF, Some(1.0)),  // 65504.0 (largest finite f16, exact integer)
        (0x7E00, None),       // NaN
        (0x7C00, None),       // +inf
        (0xFC00, None),       // -inf
    ];
    let cos_inputs: Vec<[u32; 4]> = cos_cases
        .iter()
        .map(|&(x, _)| [u32::from(x), 0, 0, 0])
        .collect();
    run_cases(&cos_shader, &cos_inputs, |backend, i, inp, got| {
        let expect = cos_cases[i].1;
        let got_h = got as u16;
        match expect {
            Some(want) => {
                let got_f = f16_to_f32(got_h);
                assert!(
                    (got_f - want).abs() < 1e-3,
                    "{backend}: v_cos_f16({:#06x} = {}) = {got_f} ({got_h:#06x}), want {want}",
                    inp[0],
                    f16_to_f32(inp[0] as u16),
                );
            }
            None => assert!(
                is_f16_nan(got_h),
                "{backend}: v_cos_f16({:#06x}) = {got_h:#06x}, want NaN",
                inp[0],
            ),
        }
    });
}

#[test]
fn bfe_signed_and_unsigned_match_rdna2() {
    // v_bfe_i32 v0, v1, v2, v3 (VOP3 opcode 0x149)
    let v_signed = build_valu_cs(&vop3(0x149, 0, vgpr(1), vgpr(2), vgpr(3)));
    // v_bfe_u32 v0, v1, v2, v3 (VOP3 opcode 0x148)
    let v_unsigned = build_valu_cs(&vop3(0x148, 0, vgpr(1), vgpr(2), vgpr(3)));
    // s_bfe_i32 s6, s0, s1 (SOP2 opcode 0x28: s1 = off[4:0] | width[22:16]); v_mov_b32 v0, s6
    let s_signed = build_valu_cs(&[sop2(0x28, 6, 0, 1), vop1(0x001, 0, sgpr(6))]);

    let signed_cases: &[([u32; 4], u32)] = &[
        // Field crosses bit 31: extends from bit 31.
        ([0xd2f9_0159, 28, 16, 0], 0xffff_fffd),
        ([0x8000_0000, 31, 4, 0], 0xffff_ffff),
        ([0x7000_0000, 28, 8, 0], 0x0000_0007),
        // Normal fields inside 32 bits.
        ([0x0000_0080, 4, 4, 0], 0xffff_fff8),
        ([0x0000_0070, 4, 4, 0], 0x0000_0007),
        // Edge widths: 0 yields 0; v_bfe masks width to 5 bits (32 -> 0),
        // while 31 extracts all remaining bits from offset 4.
        ([0xffff_ffff, 4, 0, 0], 0),
        ([0x8000_0000, 4, 31, 0], 0xf800_0000),
    ];
    let v_in: Vec<[u32; 4]> = signed_cases.iter().map(|c| c.0).collect();
    run_cases(&v_signed, &v_in, |backend, i, inp, got| {
        let want = signed_cases[i].1;
        assert_eq!(
            got, want,
            "{backend}: v_bfe_i32({:#010x}, {}, {}) = {got:#010x}, want {want:#010x}",
            inp[0], inp[1], inp[2],
        );
    });
    // v_bfe_i32 width is 5-bit (src2[4:0]), so width=32 wraps to 0.
    run_cases(
        &v_signed,
        &[[0x8000_0000, 4, 32, 0]],
        |backend, _, _, got| {
            assert_eq!(got, 0, "{backend}: v_bfe_i32 width 32 should mask to 0");
        },
    );

    // s_bfe_i32 width is 7-bit (src1[22:16]), so width=32 keeps all 32 bits.
    let mut s_cases = signed_cases.to_vec();
    s_cases.push(([0x8000_0000, 4, 32, 0], 0xf800_0000));
    let s_in: Vec<[u32; 4]> = s_cases
        .iter()
        .map(|&(inp, _)| [inp[0], (inp[1] & 31) | ((inp[2] & 0x7F) << 16), 0, 0])
        .collect();
    run_cases(&s_signed, &s_in, |backend, i, inp, got| {
        let want = s_cases[i].1;
        assert_eq!(
            got, want,
            "{backend}: s_bfe_i32({:#010x}, {:#010x}) = {got:#010x}, want {want:#010x}",
            inp[0], inp[1],
        );
    });

    let unsigned_cases: &[([u32; 4], u32)] = &[
        ([0xd2f9_0159, 28, 16, 0], 0x0000_000d),
        ([0x8000_0000, 31, 4, 0], 0x0000_0001),
        ([0xffff_ffff, 4, 0, 0], 0),
        ([0x8000_0000, 4, 31, 0], 0x0800_0000),
    ];
    let u_in: Vec<[u32; 4]> = unsigned_cases.iter().map(|c| c.0).collect();
    run_cases(&v_unsigned, &u_in, |backend, i, inp, got| {
        let want = unsigned_cases[i].1;
        assert_eq!(
            got, want,
            "{backend}: v_bfe_u32({:#010x}, {}, {}) = {got:#010x}, want {want:#010x}",
            inp[0], inp[1], inp[2],
        );
    });
}

#[test]
fn f16_omod_applies_before_clamp() {
    // VOP3 v_add_f16 (0x132 = 0x100 + VOP2 0x32): v0 = (v1 + v2) * omod [clamp]
    let mul2 = build_valu_cs(&vop3_mod(0x132, 0, vgpr(1), vgpr(2), 0, 0, 0, 1, false));
    let mul4 = build_valu_cs(&vop3_mod(0x132, 0, vgpr(1), vgpr(2), 0, 0, 0, 2, false));
    let div2 = build_valu_cs(&vop3_mod(0x132, 0, vgpr(1), vgpr(2), 0, 0, 0, 3, false));
    let div2_clamp = build_valu_cs(&vop3_mod(0x132, 0, vgpr(1), vgpr(2), 0, 0, 0, 3, true));

    // f16 constants: 0.25=0x3400, 0.5=0x3800, 0.75=0x3A00, 1.0=0x3C00, 1.5=0x3E00, 2.0=0x4000, -0.5=0xB800
    run_cases(
        &mul2,
        &[[0x3400, 0x3800, 0, 0]], // (0.25 + 0.5) * 2 = 1.5 (0x3E00)
        |backend, _, _, got| {
            assert_eq!(got as u16, 0x3E00, "{backend}: v_add_f16 mul:2");
        },
    );
    run_cases(
        &mul4,
        &[[0x3400, 0x3400, 0, 0]], // (0.25 + 0.25) * 4 = 2.0 (0x4000)
        |backend, _, _, got| {
            assert_eq!(got as u16, 0x4000, "{backend}: v_add_f16 mul:4");
        },
    );
    run_cases(
        &div2,
        &[[0x3E00, 0x3E00, 0, 0]], // (1.5 + 1.5) / 2 = 1.5 (0x3E00)
        |backend, _, _, got| {
            assert_eq!(got as u16, 0x3E00, "{backend}: v_add_f16 div:2");
        },
    );
    // Ordering check: (0.75 + 0.75) = 1.5; div:2 before clamp gives 0.75 (0x3A00),
    // whereas clamp before div:2 would give 0.5 (0x3800).
    let clamp_cases: &[(u16, u16, u16)] = &[
        (0x3A00, 0x3A00, 0x3A00), // (0.75 + 0.75) / 2 = 0.75 -> 0.75
        (0x3E00, 0x3E00, 0x3C00), // (1.5 + 1.5) / 2 = 1.5 -> clamped to 1.0
        (0xB800, 0xB800, 0x0000), // (-0.5 + -0.5) / 2 = -0.5 -> clamped to 0.0
    ];
    let inputs: Vec<[u32; 4]> = clamp_cases
        .iter()
        .map(|&(a, b, _)| [u32::from(a), u32::from(b), 0, 0])
        .collect();
    run_cases(&div2_clamp, &inputs, |backend, i, _, got| {
        let want = clamp_cases[i].2;
        assert_eq!(
            got as u16, want,
            "{backend}: v_add_f16 div:2 clamp case {i}: got {:#06x}, want {want:#06x}",
            got as u16,
        );
    });
}

#[test]
fn cvt_16bit_int_from_f16_saturates_and_honors_modifiers() {
    // VOP3 v_cvt_u16_f16 = 0x1D2 (0x180 + VOP1 0x52)
    // VOP3 v_cvt_i16_f16 = 0x1D3 (0x180 + VOP1 0x53)
    let cvt_u16 = build_valu_cs(&vop3_mod(0x1D2, 0, vgpr(1), 0, 0, 0, 0, 0, false));
    let cvt_u16_abs = build_valu_cs(&vop3_mod(0x1D2, 0, vgpr(1), 0, 0, 1, 0, 0, false));
    let cvt_i16 = build_valu_cs(&vop3_mod(0x1D3, 0, vgpr(1), 0, 0, 0, 0, 0, false));
    let cvt_i16_neg = build_valu_cs(&vop3_mod(0x1D3, 0, vgpr(1), 0, 0, 0, 1, 0, false));

    let u16_cases: &[(u16, u16)] = &[
        (0xBC00, 0),      // -1.0 -> 0
        (0xFC00, 0),      // -inf -> 0
        (0x7E00, 0),      // NaN -> 0
        (0x57BC, 123),    // 123.75 -> 123
        (0x7BFF, 65504),  // 65504.0 (max finite f16) -> 65504
        (0x7C00, 0xFFFF), // +inf -> 65535 (saturated)
    ];
    let u16_in: Vec<[u32; 4]> = u16_cases
        .iter()
        .map(|&(x, _)| [u32::from(x), 0, 0, 0])
        .collect();
    run_cases(&cvt_u16, &u16_in, |backend, i, inp, got| {
        let want = u16_cases[i].1;
        assert_eq!(
            got as u16, want,
            "{backend}: v_cvt_u16_f16({:#06x}) = {:#06x}, want {want:#06x}",
            inp[0], got as u16,
        );
    });
    run_cases(
        &cvt_u16_abs,
        &[[0xD7BC, 0, 0, 0]], // |-123.75| -> 123
        |backend, _, _, got| {
            assert_eq!(got as u16, 123, "{backend}: v_cvt_u16_f16 |src0|");
        },
    );

    let i16_cases: &[(u16, u16)] = &[
        (0xFC00, 0x8000),           // -inf -> -32768
        (0xF8E2, 0x8000),           // -40000.0 -> -32768 (saturated, not wrapped)
        (0xD7BC, (-123i16) as u16), // -123.75 -> -123
        (0x7E00, 0),                // NaN -> 0
        (0x57BC, 123),              // 123.75 -> 123
        (0x78E2, 0x7FFF),           // +40000.0 -> 32767 (saturated, not wrapped)
        (0x7C00, 0x7FFF),           // +inf -> 32767
    ];
    let i16_in: Vec<[u32; 4]> = i16_cases
        .iter()
        .map(|&(x, _)| [u32::from(x), 0, 0, 0])
        .collect();
    run_cases(&cvt_i16, &i16_in, |backend, i, inp, got| {
        let want = i16_cases[i].1;
        assert_eq!(
            got as u16, want,
            "{backend}: v_cvt_i16_f16({:#06x}) = {:#06x}, want {want:#06x}",
            inp[0], got as u16,
        );
    });
    run_cases(
        &cvt_i16_neg,
        &[[0x57BC, 0, 0, 0], [0x78E2, 0, 0, 0]], // -(123.75) -> -123; -(40000.0) -> -32768
        |backend, i, _, got| {
            let want = [(-123i16) as u16, 0x8000][i];
            assert_eq!(got as u16, want, "{backend}: v_cvt_i16_f16 -src0 case {i}");
        },
    );
}

const S_BARRIER: u32 = 0xBF8A_0000;

/// VOP2 `op vdst, src0, vsrc1`.
const fn vop2(op: u8, vdst: u8, src0: u16, vsrc1: u8) -> u32 {
    (op as u32 & 0x3F) << 25 | (vdst as u32) << 17 | (vsrc1 as u32) << 9 | (src0 as u32 & 0x1FF)
}

/// DS `op vdst, addr, data0` at offset 0.
const fn ds(op: u8, vdst: u8, addr: u8, data0: u8) -> [u32; 2] {
    [
        0x36 << 26 | (op as u32) << 18,
        (vdst as u32) << 24 | (data0 as u32) << 8 | addr as u32,
    ]
}

const DS_WRITE_B32: u8 = 0x0D;
const DS_MIN_F32: u8 = 0x12;
const DS_MAX_F32: u8 = 0x13;
const DS_MIN_RTN_F32: u8 = 0x32;
const DS_MAX_RTN_F32: u8 = 0x33;
const DS_READ_B32: u8 = 0x36;

/// What RDNA2 writes for `ds_max_f32` / `ds_min_f32` over a dword holding
/// `old` with `data` (bits), as measured on gfx1036 with f32 denormals kept:
/// an sNaN, data first, then memory, is written quieted; otherwise a NaN
/// loses to a number (two quiet NaNs give the data); numbers compare as
/// floats with -0 below +0.
fn lds_min_max_ref(old: u32, data: u32, max: bool) -> u32 {
    let nan = |x: u32| x & 0x7FFF_FFFF > 0x7F80_0000;
    let snan = |x: u32| nan(x) && x & 0x40_0000 == 0;
    let key = |x: u32| {
        let b = x as i32;
        if b < 0 { b ^ 0x7FFF_FFFF } else { b }
    };
    if snan(data) {
        return data | 0x40_0000;
    }
    if snan(old) {
        return old | 0x40_0000;
    }
    match (nan(data), nan(old)) {
        (true, true) | (false, true) => return data,
        (true, false) => return old,
        (false, false) => {}
    }
    let take = if max {
        key(data) > key(old)
    } else {
        key(data) < key(old)
    };
    if take { data } else { old }
}

#[test]
fn ds_min_max_f32_order_floats_and_return_the_old_value() {
    let values = [
        0.0f32,
        -0.0,
        1.0,
        -1.0,
        2.5,
        -2.5,
        1e-30,
        -1e-30,
        f32::from_bits(1), // denormal
        f32::from_bits(0x8000_0001),
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MAX,
        f32::MIN,
    ];
    // Quiet and signalling NaNs of both signs, in memory and as data.
    let nans = [
        0x7FC0_0000u32,
        0xFFC0_0000,
        0x7F80_0001,
        0xFFA0_0000,
        0x7FBF_FFFF,
    ];
    let bits: Vec<u32> = values.iter().map(|v| v.to_bits()).chain(nans).collect();
    let mut cases: Vec<[u32; 4]> = Vec::new();
    for &old in &bits {
        for &data in &bits {
            cases.push([old, data, 0, 0]);
        }
    }
    for (rtn, plain, max, what) in [
        (DS_MAX_RTN_F32, DS_MAX_F32, true, "ds_max"),
        (DS_MIN_RTN_F32, DS_MIN_F32, false, "ds_min"),
    ] {
        // v5 = 0; LDS[v5] = v1; the atomic with v2; v0 = the old value
        // (rtn) or the dword afterwards (read back).
        let mut returns_old = vec![vop1(0x001, 5, 0x80)];
        returns_old.extend(ds(DS_WRITE_B32, 0, 5, 1));
        returns_old.extend(ds(rtn, 0, 5, 2));
        let mut returns_new = vec![vop1(0x001, 5, 0x80)];
        returns_new.extend(ds(DS_WRITE_B32, 0, 5, 1));
        returns_new.extend(ds(plain, 0, 5, 2));
        returns_new.extend(ds(DS_READ_B32, 0, 5, 0));
        for (body, old_result) in [(returns_old, true), (returns_new, false)] {
            // One thread with LDS declares WaveSize(32), which WARP's
            // pipeline creation refuses: hardware only (the 64-thread test
            // below runs on WARP too).
            let shader = build_cs(&body, 1, 512);
            run_cases_on(
                &shader,
                &cases,
                &[("hardware", false)],
                |backend, _, inp, got| {
                    let (old, data) = (f32::from_bits(inp[0]), f32::from_bits(inp[1]));
                    let want = if old_result {
                        inp[0]
                    } else {
                        lds_min_max_ref(inp[0], inp[1], max)
                    };
                    assert_eq!(
                        got,
                        want,
                        "{backend}: {what}_f32 on {old:e} [{:#010x}] with {data:e} [{:#010x}] gave {got:#010x}, want {want:#010x} ({})",
                        inp[0],
                        inp[1],
                        if old_result {
                            "old value"
                        } else {
                            "dword after"
                        },
                    );
                },
            );
        }
    }
}

#[test]
fn ds_min_max_f32_are_atomic_across_waves() {
    // 64 threads (two host waves of 32 or one of 64): LDS[0] = v1, then
    // every thread applies (thread - 32) as a float; v0 = LDS[0].
    for (op, max, init, want) in [
        (DS_MAX_F32, true, f32::NEG_INFINITY, 31.0f32),
        (DS_MAX_F32, true, 100.0, 100.0),
        (DS_MIN_F32, false, f32::INFINITY, -32.0),
        (DS_MIN_F32, false, -0.0, -32.0),
    ] {
        let mut body = vec![vop1(0x001, 5, 0x80)];
        body.extend(ds(DS_WRITE_B32, 0, 5, 1));
        body.push(S_BARRIER);
        body.push(vop2(0x26, 6, vgpr(0), 3)); // v_sub_nc_u32 v6, v0, v3
        body.push(vop1(0x005, 6, vgpr(6))); // v_cvt_f32_i32
        body.extend(ds(op, 0, 5, 6));
        body.push(S_BARRIER);
        body.extend(ds(DS_READ_B32, 0, 5, 0));
        let shader = build_cs(&body, 64, 512);
        run_cases(
            &shader,
            &[[init.to_bits(), 0, 32, 0]],
            |backend, _, _, got| {
                assert_eq!(
                    f32::from_bits(got),
                    want,
                    "{backend}: {} from {init} over 64 threads",
                    if max { "max" } else { "min" },
                );
            },
        );
    }
}

const DS_ADD_RTN_U32: u8 = 0x20;
const DS_SUB_RTN_U32: u8 = 0x21;

/// `buffer_store_dword v<data>, v<addr>, s[8:11], 0 offen offset:<offset>`.
const fn store_at(data: u8, addr: u8, offset: u16) -> [u32; 2] {
    [
        0xE070_1000 | offset as u32,
        0x8002_0000 | (data as u32) << 8 | addr as u32,
    ]
}

/// One console wave of 32 threads takes slots off an LDS counter as the title's
/// `weatherParticle:CS_BeginUpdate` does: `v_sub_nc_u32 v7, 0, v6` then `ds_add_rtn_u32` of
/// that negation (HLSL's `InterlockedAdd(shared, -x)`), and the same with `ds_sub_rtn_u32`.
/// NVIDIA's compiler refuses either as an atomic on group-shared memory (`E_OUTOFMEMORY` at
/// pipeline creation, RTX 5090): the translation's compare-exchange loop gets a pipeline.
/// Thread t takes t ^ s1 (s1 = 0x100, unknown to any compiler: the negation stays one) from
/// 1,000,000; each must get the counter as it stood before its own subtraction, in some
/// order of the threads, and the counter must end at the total.
#[test]
fn lds_subtractions_get_a_pipeline_and_stay_atomic() {
    const INIT: u32 = 1_000_000;
    const S1: u32 = 0x100;
    for (op, negate, what) in [
        (DS_ADD_RTN_U32, true, "ds_add_rtn_u32 of 0 - x"),
        (DS_SUB_RTN_U32, false, "ds_sub_rtn_u32"),
    ] {
        let mut body = vec![vop1(0x001, 5, 0x80)]; // v_mov_b32 v5, 0: the counter's address
        body.extend(ds(DS_WRITE_B32, 0, 5, 1)); // the counter = s0 (every thread the same)
        body.push(S_BARRIER);
        body.push(vop2(0x1D, 6, sgpr(1), 0)); // v_xor_b32 v6, s1, v0: x = t ^ s1
        body.push(vop2(0x26, 7, 0x80, 6)); // v_sub_nc_u32 v7, 0, v6: -x
        body.extend(ds(op, 2, 5, if negate { 7 } else { 6 })); // v2: the counter found
        body.push(vop2(0x1A, 3, 0x82, 0)); // v_lshlrev_b32 v3, 2, v0
        body.extend(store_at(2, 3, 4)); // dword t + 1: what thread t got
        body.push(S_BARRIER);
        body.extend(ds(DS_READ_B32, 0, 5, 0)); // dword 0: the counter at the end
        let shader = build_cs(&body, 32, 512);
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(host) = Host::new(false) else {
            eprintln!("no SM 6.6 hardware device; not run");
            return;
        };
        // (the refusal this is about: a pipeline must be made)
        let (root, pso) = host
            .compute_pipeline(&shader)
            .unwrap_or_else(|e| panic!("{what}: compute_pipeline failed: {e}"));
        let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
        for u in &shader.user_data {
            if let (RootType::Constants, 0, d @ 0..=1) = (u.root, u.slot, u.dword) {
                ud[u.index as usize] = [INIT, S1][d as usize];
            }
        }
        let out = host
            .dispatch(
                &root,
                &pso,
                &Dispatch {
                    roots: vec![(0, Root::Constants(ud))],
                    views: &[View::RawUav(33)],
                    samplers: &[],
                    groups: [1, 1, 1],
                },
            )
            .unwrap_or_else(|e| panic!("{what}: dispatch failed: {e}"));
        let got = &out[0];
        // In the order the subtractions took effect (largest counter first), each thread
        // found what the one before left.
        let mut order: Vec<(u32, u32)> = (0..32).map(|t| (got[t as usize + 1], t ^ S1)).collect();
        order.sort_unstable_by(|a, b| b.cmp(a));
        let mut counter = INIT;
        for (old, x) in order {
            assert_eq!(
                old, counter,
                "{what}: the thread taking {x} found {old}, the counter stood at {counter}"
            );
            counter -= x;
        }
        assert_eq!(got[0], counter, "{what}: the counter at the end");
        assert_eq!(counter, INIT - (0..32).map(|t| t ^ S1).sum::<u32>());
    }
    eprintln!("ran on the hardware device: LDS subtractions as compare-exchange loops, atomic");
}

#[test]
fn v_cmp_class_f16_matches_rdna2() {
    // v_cmp_class_f16_e64 s6, v1, v2 (VOP3 opcode 0x08f); v_cndmask_b32_e64 v0, 0, 1, s6
    let cmp_lo = build_valu_cs(&[
        vop3(0x08f, 6, vgpr(1), vgpr(2), 0)[0],
        vop3(0x08f, 6, vgpr(1), vgpr(2), 0)[1],
        vop3(0x101, 0, 0x80, 0x81, sgpr(6))[0],
        vop3(0x101, 0, 0x80, 0x81, sgpr(6))[1],
    ]);
    // Same with op_sel:[1,0] (high half of v1) + neg on src0 (bit 29 of w1).
    let [mut w0, mut w1] = vop3(0x08f, 6, vgpr(1), vgpr(2), 0);
    w0 |= 1 << 11; // opsel[0] = 1 (high half)
    w1 |= 1 << 29; // neg[0] = 1
    let cmp_hi_neg = build_valu_cs(&[
        w0,
        w1,
        vop3(0x101, 0, 0x80, 0x81, sgpr(6))[0],
        vop3(0x101, 0, 0x80, 0x81, sgpr(6))[1],
    ]);

    // All 10 IEEE-754 binary16 classes: bit k corresponds to class k.
    let classes: &[(u32, u32)] = &[
        (0x7C01, 0), // sNaN (+sNaN, quiet bit 0x0200 clear)
        (0xFDFF, 0), // -sNaN (sign ignored for NaNs)
        (0x7E00, 1), // +qNaN
        (0xFE01, 1), // -qNaN
        (0xFC00, 2), // -inf
        (0xBC00, 3), // -normal (-1.0)
        (0x8001, 4), // -denormal
        (0x8000, 5), // -0.0
        (0x0000, 6), // +0.0
        (0x0001, 7), // +denormal
        (0x3C00, 8), // +normal (+1.0)
        (0x7C00, 9), // +inf
    ];
    let mut cases = Vec::new();
    for &(bits, cls) in classes {
        // Exact class bit -> true; complement of class bit across all 10 bits -> false.
        cases.push(([bits, 1u32 << cls, 0, 0], 1u32));
        cases.push(([bits, 0x3FF & !(1u32 << cls), 0, 0], 0u32));
    }
    let inputs: Vec<[u32; 4]> = cases.iter().map(|c| c.0).collect();
    run_cases(&cmp_lo, &inputs, |backend, i, inp, got| {
        let want = cases[i].1;
        assert_eq!(
            got, want,
            "{backend}: v_cmp_class_f16({:#06x}, {:#05x}) = {got}, want {want}",
            inp[0], inp[1],
        );
    });

    // High half with neg: high half 0x3C00 (+1.0) negated -> -normal (class 3);
    // high half 0x7C01 (+sNaN) negated -> still sNaN (class 0, not quieted).
    let hi_cases: &[([u32; 4], u32)] = &[
        ([0x3C00_0000, 1 << 3, 0, 0], 1),
        ([0x3C00_0000, 1 << 8, 0, 0], 0),
        ([0x7C01_FFFF, 1 << 0, 0, 0], 1),
        ([0x7C01_FFFF, 1 << 1, 0, 0], 0),
    ];
    let hi_in: Vec<[u32; 4]> = hi_cases.iter().map(|c| c.0).collect();
    run_cases(&cmp_hi_neg, &hi_in, |backend, i, inp, got| {
        let want = hi_cases[i].1;
        assert_eq!(
            got, want,
            "{backend}: v_cmp_class_f16(-hi({:#010x}), {:#05x}) = {got}, want {want}",
            inp[0], inp[1],
        );
    });
}

#[test]
fn v_cvt_f32_f64_matches_ieee754() {
    // v_cvt_f32_f64 v0, v[1:2] (VOP1 opcode 0x00f -> VOP3 opcode 0x18f).
    let plain = build_valu_cs(&[vop1(0x00f, 0, vgpr(1))]);
    // Same with abs + neg on src0 (VOP3: abs[0] = bit 8 of w0, neg[0] = bit 29 of w1).
    let [mut w0, mut w1] = vop3(0x18f, 0, vgpr(1), 0, 0);
    w0 |= 1 << 8;
    w1 |= 1 << 29;
    let neg_abs = build_valu_cs(&[w0, w1]);

    let values: &[f64] = &[
        0.0,
        -0.0,
        1.0,
        -1.0,
        3.5,
        -123456.75,
        // Tie-to-even: even mantissa stays, odd mantissa rounds up.
        f64::from_bits(0x3FF0_0000_1000_0000), // 1.0 + 0.5 ulp(f32) -> 1.0
        f64::from_bits(0x3FF0_0000_3000_0000), // (1.0 + 1 ulp) + 0.5 ulp -> 1.0 + 2 ulp
        f64::from_bits(0x3FF0_0000_1000_0001), // > 0.5 ulp -> rounds up
        // Largest finite f32 and overflow to +Inf / -Inf.
        f64::from(f32::MAX),
        f64::from(f32::MAX) * 1.000_001,
        -f64::from(f32::MAX) * 1.000_001,
        1e300,
        // Subnormal range (exp64 in [874, 896]), including carry into smallest normal.
        f64::from(f32::MIN_POSITIVE),
        f64::from(f32::MIN_POSITIVE) * 0.5,
        f64::from(f32::MIN_POSITIVE) * 0.75,
        f64::from(f32::from_bits(0x007F_FFFF)),
        f64::from_bits(0x380F_FFFF_F000_0000), // max subnormal + 0.5 ulp -> min normal
        // exp64 == 873: exact 2^-150 ties to 0; strictly greater rounds to min subnormal (1).
        f64::from_bits(0x3690_0000_0000_0000),
        f64::from_bits(0x3690_0000_0000_0001),
        f64::from_bits(0xB690_0000_0000_0001),
        // Deep underflow -> +/-0.0.
        1e-200,
        -1e-200,
        // Infinities and NaNs.
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::from_bits(0x7FF8_0000_0000_0000), // +qNaN
        f64::from_bits(0x7FF0_0000_0000_0001), // +sNaN -> quieted
    ];
    let inputs: Vec<[u32; 4]> = values
        .iter()
        .map(|&x| {
            let b = x.to_bits();
            [b as u32, (b >> 32) as u32, 0, 0]
        })
        .collect();
    run_cases(&plain, &inputs, |backend, i, _, got| {
        let x = values[i];
        let want = (x as f32).to_bits();
        if x.is_nan() {
            assert!(
                f32::from_bits(got).is_nan() && (got & 0x0040_0000) != 0,
                "{backend}: v_cvt_f32_f64({:#018x}) = {got:#010x}, expected qNaN",
                x.to_bits(),
            );
        } else {
            assert_eq!(
                got,
                want,
                "{backend}: v_cvt_f32_f64({x} / {:#018x}) = {got:#010x}, want {want:#010x}",
                x.to_bits(),
            );
        }
    });

    // -|x| via VOP3 abs + neg modifiers.
    let mod_values: &[f64] = &[2.5, -2.5, 0.0, f64::INFINITY];
    let mod_in: Vec<[u32; 4]> = mod_values
        .iter()
        .map(|&x| {
            let b = x.to_bits();
            [b as u32, (b >> 32) as u32, 0, 0]
        })
        .collect();
    run_cases(&neg_abs, &mod_in, |backend, i, _, got| {
        let x = mod_values[i];
        let want = (-(x.abs()) as f32).to_bits();
        assert_eq!(
            got, want,
            "{backend}: v_cvt_f32_f64(-|{x}|) = {got:#010x}, want {want:#010x}",
        );
    });
}

#[test]
fn whole_wave_f64_sum_and_cvt_f32_f64() {
    let s_or_saveexec_b32 =
        |sdst: u8, src0: u8| 0xBE80_0000 | (sdst as u32) << 16 | 0x3D << 8 | src0 as u32;
    let v_mov_dpp8 =
        |vdst: u8, vsrc: u8, sel: u32| [vop1(0x001, vdst, 0xE9), vsrc as u32 | (sel << 8)];
    let v_mov_row_mirror = |vdst: u8, vsrc: u8| {
        [
            vop1(0x001, vdst, 0xFA),
            vsrc as u32 | (0x140 << 8) | (1 << 19) | (0xF << 24) | (0xF << 28),
        ]
    };

    let mut words = Vec::new();
    words.push(s_mov_b32(5, 0x80));
    words.extend_from_slice(&s_load_dwordx4(8, 4));
    // Per-lane f64 input in v[6:7] = (s0, s1).
    words.push(vop1(0x001, 6, sgpr(0)));
    words.push(vop1(0x001, 7, sgpr(1)));
    // Whole-wave f64 sum over Wave32 with s_mov_b32 copy before EXEC restore.
    words.push(s_or_saveexec_b32(12, 0xC1));
    words.extend_from_slice(&vop3(0x101, 2, 0x80, vgpr(6), sgpr(12)));
    words.extend_from_slice(&vop3(0x101, 3, 0x80, vgpr(7), sgpr(12)));
    for sel in [14570689u32, 9658386, 2340] {
        words.extend_from_slice(&v_mov_dpp8(4, 2, sel));
        words.extend_from_slice(&v_mov_dpp8(5, 3, sel));
        words.extend_from_slice(&vop3(0x164, 2, vgpr(4), vgpr(2), 0)); // v_add_f64
    }
    words.extend_from_slice(&v_mov_row_mirror(4, 2));
    words.extend_from_slice(&v_mov_row_mirror(5, 3));
    words.extend_from_slice(&vop3(0x164, 2, vgpr(4), vgpr(2), 0));
    words.extend_from_slice(&vop3(0x378, 4, vgpr(2), 0x80, 0x80)); // v_permlanex16_b32
    words.extend_from_slice(&vop3(0x378, 5, vgpr(3), 0x80, 0x80));
    words.extend_from_slice(&vop3(0x164, 2, vgpr(4), vgpr(2), 0));
    words.extend_from_slice(&vop3(0x360, 14, vgpr(2), 0x80, 0)); // v_readlane_b32 s14, v2, 0
    words.extend_from_slice(&vop3(0x360, 15, vgpr(3), 0x80, 0)); // v_readlane_b32 s15, v3, 0
    words.push(s_mov_b32(16, 14));
    words.push(s_mov_b32(17, 15));
    words.push(s_mov_b32(126, 12)); // restore exec_lo
    words.push(vop1(0x00f, 0, sgpr(16))); // v_cvt_f32_f64 v0, s[16:17]
    words.extend_from_slice(&buffer_store_dword(0, 8, 0));
    words.push(S_ENDPGM);

    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 12,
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
            rsrc2: 5 << 1,
            threads: [4, 1, 1],
        }),
        code,
    };

    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res =
        resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, &native).expect("io::raise");
    let lowered = lower::lower(&lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    })
    .expect("lower");

    let shader = HostShader {
        stage: HwStage::Cs,
        dxil: lowered.dxil,
        user_data: lowered.user_data,
        samplers: lowered.samplers,
        static_samplers: Vec::new(),
        root_cbvs: lowered.root_cbvs,
        root_srvs: lowered.root_srvs,
        root_uavs: lowered.root_uavs,
        root_indexed_views: Vec::new(),
        half_views: lowered.half_views,
        table_address_srvs: lowered.table_address_srvs,
        table_address_places: lowered.table_address_places,
    };
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }

    let cases: &[(f64, f32)] = &[(1.25, 5.0), (-0.75, -3.0)];
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for (label, warp) in [("hardware", false), ("warp", true)] {
        let Ok(host) = Host::new(warp) else {
            continue;
        };
        let (root, pso) = match host.compute_pipeline(&shader) {
            Ok(p) => p,
            // WARP does not support fixed WaveSize(32) on SM 6.6.
            Err(e) if warp => {
                eprintln!("{label}: compute_pipeline skipped ({e})");
                continue;
            }
            Err(e) => panic!("{label}: compute_pipeline failed: {e}"),
        };
        for &(x, want) in cases {
            let b = x.to_bits();
            let inputs = [b as u32, (b >> 32) as u32, 0, 0];
            let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
            for u in &shader.user_data {
                ud[u.index as usize] = match (u.root, u.slot) {
                    (RootType::Constants, 0) => inputs[u.dword as usize],
                    (RootType::Table, 1) => 0,
                    other => panic!("unexpected user data {other:?}"),
                };
            }
            let out = host
                .dispatch(
                    &root,
                    &pso,
                    &Dispatch {
                        roots: vec![(0, Root::Constants(ud))],
                        views: &[View::RawUav(1)],
                        samplers: &[],
                        groups: [1, 1, 1],
                    },
                )
                .unwrap_or_else(|e| panic!("{label}: dispatch failed: {e}"));
            assert_eq!(
                out[0][0],
                want.to_bits(),
                "{label}: wave f64 sum({x}) = {:#010x}, want {:#010x}",
                out[0][0],
                want.to_bits(),
            );
        }
    }
}
/// A program that moves a typed buffer's 16-bit channels
/// (`buffer_load_format_d16_xyzw` from the table's first view,
/// `buffer_store_format_d16_xyzw` to its second) names both places for the
/// host (`HostShader::half_views`) and moves every pattern as it is through
/// unsigned views: half floats, the not-a-number ones among them, and
/// plain 16-bit integers (the title keeps both in such buffers; the
/// network that moves its faces reads indices this way). A program that
/// moves no halves names nothing.
#[test]
fn halves_go_through_a_table_as_they_are_and_name_their_views() {
    use super::host::Stride;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R16G16B16A16_UINT;
    /// MUBUF `op vdata, vaddr, s[srsrc:srsrc+3], 0 idxen`.
    const fn mubuf_idxen(op: u32, vdata: u8, vaddr: u8, srsrc: u8) -> [u32; 2] {
        [
            0x38 << 26 | op << 18 | 1 << 13,
            0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8 | vaddr as u32,
        ]
    }
    const LOAD_D16_XYZW: u32 = 0x83;
    const STORE_D16_XYZW: u32 = 0x87;
    const THREADS: u32 = 32;
    // The table's second descriptor, 0x20 bytes on.
    let mut second = s_load_dwordx4(12, 4);
    second[1] |= 0x20;
    let mut words = vec![s_mov_b32(5, 0x80)];
    words.extend_from_slice(&s_load_dwordx4(8, 4));
    words.extend_from_slice(&second);
    // v[1:2] = first[thread] (four halves), second[thread] = v[1:2].
    words.extend_from_slice(&mubuf_idxen(LOAD_D16_XYZW, 1, 0, 8));
    words.extend_from_slice(&mubuf_idxen(STORE_D16_XYZW, 1, 0, 12));
    words.push(S_ENDPGM);
    let view = |kind: ResourceType, table_offset_dwords: u32| UsedResource {
        kind,
        root: RootType::Table,
        table_offset_dwords,
        lower_bound: table_offset_dwords / 8,
        stride: 4,
        dwords: 4,
        user_data: 4,
        slot: 1,
    };
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 8,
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
        used: vec![view(ResourceType::Srv, 0), view(ResourceType::Uav, 8)],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 5 << 1,
            threads: [THREADS, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res =
        resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, &native).expect("io::raise");
    let lowered = lower::lower(&lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    })
    .expect("lower");
    assert_eq!(lowered.half_views, [(1, 0), (1, 8)]);
    let shader = HostShader {
        stage: HwStage::Cs,
        dxil: lowered.dxil,
        user_data: lowered.user_data,
        samplers: lowered.samplers,
        static_samplers: Vec::new(),
        root_cbvs: lowered.root_cbvs,
        root_srvs: lowered.root_srvs,
        root_uavs: lowered.root_uavs,
        root_indexed_views: res.root_indexed_views,
        half_views: lowered.half_views,
        table_address_srvs: lowered.table_address_srvs,
        table_address_places: lowered.table_address_places,
    };
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut dxil = shader.dxil.clone();
        v.validate(&mut dxil).expect("DXIL validation failed");
    }
    // A raw store through the same table: no halves, nothing named.
    assert!(build_valu_cs(&[]).half_views.is_empty());

    // Four halves a thread: numbers, both zeros, subnormals, infinities,
    // not-a-numbers of both signs, and integers past the largest number's
    // pattern, as indices are.
    const SPECIAL: [u16; 16] = [
        0x0000, 0x0001, 0x03ff, 0x0400, 0x3c00, 0x7bff, 0x7c00, 0x7c01, 0x7e00, 0x7fff, 0x8000,
        0x8001, 0xbc00, 0xfc00, 0xfc01, 0xffff,
    ];
    let halves: Vec<u16> = (0..4 * THREADS as usize)
        .map(|i| match i {
            0..16 => SPECIAL[i],
            _ => (i as u16).wrapping_mul(0x0203).wrapping_add(0x7b00),
        })
        .collect();
    let data: Vec<u32> = halves
        .chunks(2)
        .map(|pair| u32::from(pair[0]) | u32::from(pair[1]) << 16)
        .collect();
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut ran = 0;
    for (label, warp) in [("hardware", false), ("warp", true)] {
        let Ok(host) = Host::new(warp) else {
            eprintln!("no SM 6.6 {label} device; skipped");
            continue;
        };
        let (root, pso) = host
            .compute_pipeline(&shader)
            .unwrap_or_else(|e| panic!("{label}: compute_pipeline failed: {e}"));
        let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
        for u in &shader.user_data {
            ud[u.index as usize] = match (u.root, u.slot) {
                (RootType::Table, 1) => 0,
                other => panic!("unexpected user data {other:?}"),
            };
        }
        let out = host
            .dispatch(
                &root,
                &pso,
                &Dispatch {
                    roots: vec![(0, Root::Constants(ud))],
                    views: &[
                        View::Buffer {
                            data: &data,
                            stride: Stride::Format(DXGI_FORMAT_R16G16B16A16_UINT, 8),
                        },
                        View::HalfUintUav(THREADS),
                    ],
                    samplers: &[],
                    groups: [1, 1, 1],
                },
            )
            .unwrap_or_else(|e| panic!("{label}: dispatch failed: {e}"));
        assert_eq!(
            out[0], data,
            "{label}: the halves stored are the halves loaded"
        );
        ran += 1;
    }
    assert!(ran > 0, "no SM 6.6 device available");
}

/// The places a program that moves halves names are the descriptors it
/// loads, not the start of the range their used-resource entry describes:
/// with one entry for a range from dword 0, a load at byte 0x20 names
/// dword 8 (a host view there in a 16-bit float format is the one shown
/// as its unsigned twin). A descriptor picked at run time (the load's
/// offset in an SGPR) names nothing and keeps the float path: which slot
/// it reads, and in which format, is known only then.
#[test]
fn half_places_are_the_descriptors_the_program_loads() {
    /// MUBUF `op vdata, vaddr, s[srsrc:srsrc+3], 0 idxen`.
    const fn mubuf_idxen(op: u32, vdata: u8, vaddr: u8, srsrc: u8) -> [u32; 2] {
        [
            0x38 << 26 | op << 18 | 1 << 13,
            0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8 | vaddr as u32,
        ]
    }
    const LOAD_D16_XYZW: u32 = 0x83;
    const STORE_D16_XYZW: u32 = 0x87;
    let lowered = |words: &[u32]| {
        let range = |kind: ResourceType, table_offset_dwords: u32| UsedResource {
            kind,
            root: RootType::Table,
            table_offset_dwords,
            lower_bound: table_offset_dwords / 8,
            stride: 4,
            dwords: 4,
            user_data: 4,
            slot: 1,
        };
        let native = NativeProgram {
            stage: HwStage::Cs,
            wave64: false,
            vgprs: 8,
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
            // One entry for a range of views from dword 0, one at 16.
            used: vec![range(ResourceType::Srv, 0), range(ResourceType::Uav, 16)],
            io: StageIo::Cs(ComputeIo {
                rsrc2: 5 << 1,
                threads: [32, 1, 1],
            }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res =
            resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
        let io = io::raise(&p, &native).expect("io::raise");
        lower::lower(&lower::Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &io,
            res: &res,
            inputs: Vec::new(),
            outputs: Vec::new(),
            prims: Vec::new(),
            mesh_stride: 0,
        })
        .expect("lower")
    };
    // `s_load_dwordx4 s[dst:dst+3], s[4:5], offset` (soffset null), or with
    // the offset in `soffset` instead.
    let at = |dst: u8, offset: u32| {
        let mut w = s_load_dwordx4(dst, 4);
        w[1] |= offset;
        w
    };
    let picked = |dst: u8, soffset: u8| {
        let mut w = s_load_dwordx4(dst, 4);
        w[1] = u32::from(soffset) << 25;
        w
    };
    let mut fixed = vec![s_mov_b32(5, 0x80)];
    fixed.extend_from_slice(&at(8, 0x20));
    fixed.extend_from_slice(&at(12, 0x40));
    fixed.extend_from_slice(&mubuf_idxen(LOAD_D16_XYZW, 1, 0, 8));
    fixed.extend_from_slice(&mubuf_idxen(STORE_D16_XYZW, 1, 0, 12));
    fixed.push(S_ENDPGM);
    assert_eq!(lowered(&fixed).half_views, [(1, 8), (1, 16)]);
    // `VICTORY_HALF_VIEWS_OFF=1`: the d16 accesses take the float path, no
    // view named; `=loads` keeps the d16 views.
    use super::lower::halves::{HalfViewsOff, TEST_HALF_VIEWS_OFF};
    TEST_HALF_VIEWS_OFF.set(Some(HalfViewsOff::All));
    let off = lowered(&fixed);
    assert!(off.half_views.is_empty());
    TEST_HALF_VIEWS_OFF.set(Some(HalfViewsOff::Loads));
    assert_eq!(lowered(&fixed).half_views, [(1, 8), (1, 16)]);
    TEST_HALF_VIEWS_OFF.set(None);
    assert_ne!(off.dxil, lowered(&fixed).dxil);
    // The load's offset in s20, from the first lane's thread index
    // (`v_readfirstlane_b32 s20, v0`): picked at run time. The pick may land
    // on the store's place too, so no place of that table is named: the d16
    // accesses there take the float path, as before half views.
    let mut runtime = vec![s_mov_b32(5, 0x80), vop1(0x02, 20, vgpr(0))];
    runtime.extend_from_slice(&picked(8, 20));
    runtime.extend_from_slice(&at(12, 0x40));
    runtime.extend_from_slice(&mubuf_idxen(LOAD_D16_XYZW, 1, 0, 8));
    runtime.extend_from_slice(&mubuf_idxen(STORE_D16_XYZW, 1, 0, 12));
    runtime.push(S_ENDPGM);
    assert!(lowered(&runtime).half_views.is_empty());
}

/// A format load of whole dwords (`buffer_load_format_x`, not d16) whose
/// result the program only reads one half of as a half float
/// (`v_cvt_f32_f16`) is moving 16-bit integers: the head program reads the
/// face network's output so, from an `R16_UINT` view. It names its view for
/// the host and loads the integer: 0x3c00 comes through as 1.0. Used as a
/// whole float instead (`v_add_f32`), the load stays a float load and names
/// nothing; so does a load of halves beside a load of the same view read as
/// a whole float (a view of numbers the program also picks one half float
/// out of, as hundreds of the title's pixel programs do).
#[test]
fn a_format_load_read_as_halves_loads_the_integer() {
    use super::host::Stride;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R16_UINT;
    /// MUBUF `op vdata, vaddr, s[srsrc:srsrc+3], 0 idxen`.
    const fn mubuf_idxen(op: u32, vdata: u8, vaddr: u8, srsrc: u8) -> [u32; 2] {
        [
            0x38 << 26 | op << 18 | 1 << 13,
            0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8 | vaddr as u32,
        ]
    }
    const LOAD_FORMAT_X: u32 = 0x00;
    const V_CVT_F32_F16: u16 = 0x0B;
    const V_ADD_F32: u8 = 0x03;
    let lowered = |body: &[u32]| {
        let view = |kind: ResourceType, table_offset_dwords: u32, stride: u32| UsedResource {
            kind,
            root: RootType::Table,
            table_offset_dwords,
            lower_bound: table_offset_dwords / 8,
            stride,
            dwords: 4,
            user_data: 4,
            slot: 1,
        };
        let mut second = s_load_dwordx4(12, 4);
        second[1] |= 0x20;
        let mut words = vec![s_mov_b32(5, 0x80)];
        words.extend_from_slice(&s_load_dwordx4(8, 4));
        words.extend_from_slice(&second);
        // `body` leaves v2, stored raw.
        words.extend_from_slice(body);
        words.extend_from_slice(&buffer_store_dword(2, 12, 0));
        words.push(S_ENDPGM);
        let native = NativeProgram {
            stage: HwStage::Cs,
            wave64: false,
            vgprs: 8,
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
            used: vec![view(ResourceType::Srv, 0, 4), view(ResourceType::Uav, 8, 0)],
            io: StageIo::Cs(ComputeIo {
                rsrc2: 5 << 1,
                threads: [1, 1, 1],
            }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res =
            resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
        let io = io::raise(&p, &native).expect("io::raise");
        let l = lower::lower(&lower::Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &io,
            res: &res,
            inputs: Vec::new(),
            outputs: Vec::new(),
            prims: Vec::new(),
            mesh_stride: 0,
        })
        .expect("lower");
        HostShader {
            stage: HwStage::Cs,
            dxil: l.dxil,
            user_data: l.user_data,
            samplers: l.samplers,
            static_samplers: Vec::new(),
            root_cbvs: l.root_cbvs,
            root_srvs: l.root_srvs,
            root_uavs: l.root_uavs,
            root_indexed_views: res.root_indexed_views,
            half_views: l.half_views,
            table_address_srvs: l.table_address_srvs,
            table_address_places: l.table_address_places,
        }
    };
    // v1 = first[v0] (one channel).
    let load = mubuf_idxen(LOAD_FORMAT_X, 1, 0, 8);
    let half = vop1(V_CVT_F32_F16, 2, vgpr(1));
    let as_halves = lowered(&[&load[..], &[half]].concat());
    assert_eq!(as_halves.half_views, [(1, 0)]);
    // `VICTORY_HALF_VIEWS_OFF=1` or `=loads`: a float load, as before, no view.
    use super::lower::halves::{HalfViewsOff, TEST_HALF_VIEWS_OFF};
    for off in [HalfViewsOff::All, HalfViewsOff::Loads] {
        TEST_HALF_VIEWS_OFF.set(Some(off));
        let floats = lowered(&[&load[..], &[half]].concat());
        TEST_HALF_VIEWS_OFF.set(None);
        assert!(floats.half_views.is_empty(), "{off:?}");
        assert_ne!(floats.dxil, as_halves.dxil, "{off:?}");
    }
    let as_float = lowered(&[&load[..], &[vop2(V_ADD_F32, 2, vgpr(1), 1)]].concat());
    assert!(as_float.half_views.is_empty());
    // v3 = first[v0] too, read as a whole float: v2 = half(v1) + v3.
    let mut beside = load.to_vec();
    beside.extend_from_slice(&mubuf_idxen(LOAD_FORMAT_X, 3, 0, 8));
    beside.push(half);
    beside.push(vop2(V_ADD_F32, 2, vgpr(3), 2));
    assert!(lowered(&beside).half_views.is_empty());
    // Behind a branch, as the head program has it: where the lanes meet
    // again the loaded value goes on through a phi, and a later write of
    // v1 under EXEC reads it only to keep it in the lanes it leaves alone.
    const SAVE_EXEC: u32 = 0xBE90_037E; // s_mov_b32 s16, exec_lo
    const ONLY_LANE_0: u32 = 0x7DA4_0080; // v_cmpx_eq_u32 exec_lo, 0, v0
    const SKIP_3: u32 = 0xBF88_0003; // s_cbranch_execz over the next 3 words
    const RESTORE_EXEC: u32 = 0xBEFE_0310; // s_mov_b32 exec_lo, s16
    let zero = vop1(0x01, 2, 128); // v_mov_b32 v2, 0
    let rewrite = vop1(0x01, 1, 128); // v_mov_b32 v1, 0
    let branched = lowered(
        &[
            &[zero, SAVE_EXEC, ONLY_LANE_0, SKIP_3][..],
            &load,
            &[
                half,
                RESTORE_EXEC,
                SAVE_EXEC,
                ONLY_LANE_0,
                rewrite,
                RESTORE_EXEC,
            ],
        ]
        .concat(),
    );
    assert_eq!(branched.half_views, [(1, 0)]);
    // A d16 load names its place where it is the only access there...
    const LOAD_FORMAT_D16_X: u32 = 0x80;
    let d16 = mubuf_idxen(LOAD_FORMAT_D16_X, 1, 0, 8);
    let d16_alone = lowered(&[&d16[..], &[half]].concat());
    assert_eq!(d16_alone.half_views, [(1, 0)]);
    // ...and not beside a whole float read through the same place, which
    // would see the unsigned twin: v2 = half(d16 v1) + v3.
    let mut d16_beside = d16.to_vec();
    d16_beside.extend_from_slice(&mubuf_idxen(LOAD_FORMAT_X, 3, 0, 8));
    d16_beside.push(half);
    d16_beside.push(vop2(V_ADD_F32, 2, vgpr(3), 2));
    assert!(lowered(&d16_beside).half_views.is_empty());
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        for shader in [&as_halves, &branched, &d16_alone] {
            let mut dxil = shader.dxil.clone();
            v.validate(&mut dxil).expect("DXIL validation failed");
        }
    }
    // Element 0 of an R16_UINT buffer holds the half 1.0 (0x3c00).
    let data = [0x0000_3c00u32, 0];
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut ran = 0;
    for (label, warp) in [("hardware", false), ("warp", true)] {
        let Ok(host) = Host::new(warp) else {
            eprintln!("no SM 6.6 {label} device; skipped");
            continue;
        };
        for (name, shader) in [("straight", &as_halves), ("branched", &branched)] {
            let (root, pso) = host
                .compute_pipeline(shader)
                .unwrap_or_else(|e| panic!("{label}: compute_pipeline failed: {e}"));
            let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
            for u in &shader.user_data {
                ud[u.index as usize] = match (u.root, u.slot) {
                    (RootType::Table, 1) => 0,
                    other => panic!("unexpected user data {other:?}"),
                };
            }
            let out = host
                .dispatch(
                    &root,
                    &pso,
                    &Dispatch {
                        roots: vec![(0, Root::Constants(ud))],
                        views: &[
                            View::Buffer {
                                data: &data,
                                stride: Stride::Format(DXGI_FORMAT_R16_UINT, 2),
                            },
                            View::RawUav(1),
                        ],
                        samplers: &[],
                        groups: [1, 1, 1],
                    },
                )
                .unwrap_or_else(|e| panic!("{label}: dispatch failed: {e}"));
            assert_eq!(
                out[0][0],
                1.0f32.to_bits(),
                "{label}, {name}: the half read as an integer's bits"
            );
        }
        ran += 1;
    }
    assert!(ran > 0, "no SM 6.6 device available");
}

#[test]
fn v_mul_legacy_f32_treats_denormals_as_zero() {
    v_mul_legacy_f32_cases(false);
}

/// `VICTORY_LEGACY_MUL_MIN=1`: the min-of-magnitudes zero test gives the same bits.
#[test]
fn v_mul_legacy_f32_min_test_matches() {
    let off = build_valu_cs(&vop3(0x107, 0, vgpr(1), vgpr(2), vgpr(0)));
    super::lower::halves::LEGACY_MUL_MIN_HERE.set(Some(true));
    let on = build_valu_cs(&vop3(0x107, 0, vgpr(1), vgpr(2), vgpr(0)));
    super::lower::halves::LEGACY_MUL_MIN_HERE.set(None);
    assert_ne!(off.dxil, on.dxil, "the switch changes the translation");
    v_mul_legacy_f32_cases(true);
}

fn v_mul_legacy_f32_cases(min_test: bool) {
    // v_mul_legacy_f32 v0, v1, v2 (VOP2 opcode 0x007 in its VOP3 encoding)
    super::lower::halves::LEGACY_MUL_MIN_HERE.set(Some(min_test));
    let shader = build_valu_cs(&vop3(0x107, 0, vgpr(1), vgpr(2), vgpr(0)));
    super::lower::halves::LEGACY_MUL_MIN_HERE.set(None);
    let f = f32::to_bits;
    let (denorm, neg_denorm, min_normal) = (0x0000_0001u32, 0x8040_0000u32, 0x0080_0000u32);

    let cases: &[(u32, u32, u32)] = &[
        // Zero or denormal times anything, non-finite included, is +0.
        (f(0.0), f(f32::INFINITY), f(0.0)),
        (f(-0.0), f(f32::NAN), f(0.0)),
        (f(f32::NAN), f(0.0), f(0.0)),
        (denorm, f(f32::INFINITY), f(0.0)),
        (f(f32::NAN), neg_denorm, f(0.0)),
        (denorm, f(2.0f32.powi(100)), f(0.0)),
        // The smallest normal is not zero.
        (min_normal, f(2.0), f(f32::MIN_POSITIVE * 2.0)),
        // Ordinary products.
        (f(1.5), f(-4.0), f(-6.0)),
        (f(3.0), f(0.5), f(1.5)),
        // A signed zero factor is +0; non-finite factors without a zero keep IEEE rules.
        (f(-0.0), f(-3.0), f(0.0)),
        (f(-3.0), f(0.0), f(0.0)),
        (f(f32::INFINITY), f(-2.0), f(f32::NEG_INFINITY)),
        (f(f32::NEG_INFINITY), min_normal, f(f32::NEG_INFINITY)),
        (f(0.0), denorm, f(0.0)),
    ];

    let inputs: Vec<[u32; 4]> = cases.iter().map(|&(a, b, _)| [a, b, 0, 0]).collect();
    run_cases(&shader, &inputs, |backend, i, inp, got| {
        let want = cases[i].2;
        assert_eq!(
            got, want,
            "{backend}: v_mul_legacy_f32({:#010x}, {:#010x}) = {got:#010x}, want {want:#010x}",
            inp[0], inp[1],
        );
    });
}

/// `v_fmac_f32` in the VOP3 encoding takes `neg[2]` (`-acc`) and `abs[2]` (`|acc|`) on its
/// accumulator, the destination register (upstream #3158). The rows are measured on RDNA2
/// (gfx1031, IEEE mode off, f32 denormals flushed) as published by the AnyPS5 project
/// (`VFmacF32AccumulatorModifiers.cpp`, 85129d854d); a NaN is compared as any NaN, as hosts
/// give NaNs bits of their own.
#[test]
fn v_fmac_f32_takes_the_accumulator_modifiers() {
    // ([a, b, acc], with neg[2], with abs[2])
    const ROWS: [([u32; 3], u32, u32); 16] = [
        (
            [0x3F80_0000, 0x4000_0000, 0x3F80_0000],
            0x3F80_0000,
            0x4040_0000,
        ),
        (
            [0x3F80_0000, 0x4000_0000, 0xBF80_0000],
            0x4040_0000,
            0x4040_0000,
        ),
        (
            [0x4000_0000, 0x4040_0000, 0xC0C0_0000],
            0x4140_0000,
            0x4140_0000,
        ),
        (
            [0x4000_0000, 0xC040_0000, 0xC0C0_0000],
            0x0000_0000,
            0x0000_0000,
        ),
        (
            [0x0000_0000, 0xBF80_0000, 0x0000_0000],
            0x8000_0000,
            0x0000_0000,
        ),
        (
            [0x0000_0000, 0xBF80_0000, 0x8000_0000],
            0x0000_0000,
            0x0000_0000,
        ),
        (
            [0x3F80_0000, 0x3F80_0000, 0x7F80_0000],
            0xFF80_0000,
            0x7F80_0000,
        ),
        (
            [0x3F80_0000, 0x3F80_0000, 0xFF80_0000],
            0x7F80_0000,
            0x7F80_0000,
        ),
        (
            [0x7F80_0000, 0x3F80_0000, 0xFF80_0000],
            0x7F80_0000,
            0x7F80_0000,
        ),
        (
            [0x3F80_0000, 0x3F80_0000, 0x7FC0_0001],
            0xFFC0_0001,
            0x7FC0_0001,
        ),
        (
            [0x3F80_0000, 0x3F80_0000, 0xFFA0_0000],
            0x7FA0_0000,
            0x7FA0_0000,
        ),
        (
            [0x3F80_0000, 0x3F80_0000, 0x0000_0001],
            0x3F80_0000,
            0x3F80_0000,
        ),
        (
            [0x0080_0000, 0x3F80_0000, 0x8080_0001],
            0x0100_0000,
            0x0100_0000,
        ),
        (
            [0x4040_0000, 0x3EAA_AAAB, 0xBF80_0000],
            0x4000_0000,
            0x4000_0000,
        ),
        (
            [0x7F7F_FFFF, 0x4000_0000, 0xFF7F_FFFF],
            0x7F80_0000,
            0x7F80_0000,
        ),
        (
            [0xBF80_0000, 0x4000_0000, 0x4000_0000],
            0xC080_0000,
            0x0000_0000,
        ),
    ];
    let nan = |x: u32| x & 0x7FFF_FFFF > 0x7F80_0000;
    let cases: Vec<[u32; 4]> = ROWS
        .iter()
        .map(|&([a, b, acc], _, _)| [a, b, acc, 0])
        .collect();
    for (label, abs, neg) in [("neg[2]", 0, 4), ("abs[2]", 4, 0)] {
        // v_mov_b32 v5, v3; v_fmac_f32 v5, v1, v2 (VOP3, the modifier on src2); v_mov_b32 v0, v5
        let mut body = vec![vop1(0x001, 5, vgpr(3))];
        body.extend(vop3_mod(0x12B, 5, vgpr(1), vgpr(2), 0, abs, neg, 0, false));
        body.push(vop1(0x001, 0, vgpr(5)));
        let shader = build_valu_cs(&body);
        run_cases(&shader, &cases, |backend, i, _, got| {
            let want = if neg != 0 { ROWS[i].1 } else { ROWS[i].2 };
            assert!(
                got == want || nan(got) && nan(want),
                "{backend}: {label} row {i}: {got:#010x}, want {want:#010x}"
            );
        });
    }
}

/// `v_mad_legacy_f32` and `v_mac_legacy_f32` as RDNA 2 runs them (fork PR #1026): fused,
/// as `v_fma_legacy_f32` and `v_fmac_legacy_f32`, with subnormal sources flushed and the
/// legacy rule that a zero factor makes the product +0.
#[test]
fn legacy_multiply_adds_fuse_their_product_and_flush_their_sources() {
    let mad = build_valu_cs(&vop3(0x140, 0, vgpr(1), vgpr(2), vgpr(3)));
    // v_mac_legacy_f32 v3, v1, v2; v_mov_b32 v0, v3
    let mac = build_valu_cs(&[vop2(0x06, 3, vgpr(1), 2), vop1(0x001, 0, vgpr(3))]);
    let cases = [
        // (1 + 2^-23) * (1 - 2^-23) - 1 is -2^-46 exactly: kept by one rounding,
        // lost when the product is rounded before the add.
        [0x3f80_0001, 0x3f7f_fffe, 0xbf80_0000, 0],
        // A subnormal source flushes to zero: subnormal * 1.0 + 0.0 == 0.0.
        [0x0000_0001, 0x3f80_0000, 0x0000_0000, 0],
        // A flushed subnormal factor is a zero factor, even against +inf.
        [0x0000_0001, 0x7f80_0000, 0x3f80_0000, 0],
        // A zero factor gives a +0 product even with an infinite factor.
        [0, 0x7f80_0000, 0x3f80_0000, 0],
        // A zero factor's product is +0 whatever the other factor's sign: +0 + -0 is +0.
        [0, 0xbf80_0000, 0x8000_0000, 0],
    ];
    let want = [
        0xa880_0000u32,
        0x0000_0000,
        0x3f80_0000,
        0x3f80_0000,
        0x0000_0000,
    ];
    for (name, shader) in [("v_mad_legacy_f32", &mad), ("v_mac_legacy_f32", &mac)] {
        run_cases(shader, &cases, |backend, i, _, got| {
            if backend == "warp" && i == 0 {
                // WARP rounds the product before the add; the hardware's single
                // rounding is the reference for the fused form.
                eprintln!("{backend}: fused rounding differs on WARP; skipped");
                return;
            }
            assert_eq!(got, want[i], "{backend}: {name} case {i}");
        });
    }
}

/// Squaring (`a == b`) and constant zero factors in `v_mul_legacy_f32` and
/// `v_mad_legacy_f32` preserve `+0.0`, `-0.0`, subnormals, `±inf`, and `NaN`
/// with the plain product/fma fast paths.
#[test]
fn fast_legacy_mul_drops_guard_chains_and_validates() {
    use crate::emit::lower::halves::TEST_FAST_LEGACY_MUL;
    let off_mul = build_valu_cs(&[vop2(0x07, 0, vgpr(1), 2)]);
    let off_mad = build_valu_cs(&vop3(0x140, 0, vgpr(1), vgpr(2), vgpr(3)));

    TEST_FAST_LEGACY_MUL.with(|c| c.set(Some(true)));
    let on_mul = build_valu_cs(&[vop2(0x07, 0, vgpr(1), 2)]);
    let on_mad = build_valu_cs(&vop3(0x140, 0, vgpr(1), vgpr(2), vgpr(3)));
    TEST_FAST_LEGACY_MUL.with(|c| c.set(None));

    // Fast path strips the denorm-flush & zero-guard select chains (build_valu_cs already runs Validator).
    assert!(
        on_mul.dxil.len() < off_mul.dxil.len(),
        "fast legacy mul should shrink DXIL: {} vs {}",
        on_mul.dxil.len(),
        off_mul.dxil.len()
    );
    assert!(
        on_mad.dxil.len() < off_mad.dxil.len(),
        "fast legacy mad should shrink DXIL: {} vs {}",
        on_mad.dxil.len(),
        off_mad.dxil.len()
    );
}

#[test]
fn legacy_square_and_zero_fastpaths_match_full_semantics() {
    let mul_sq = build_valu_cs(&[vop2(0x07, 0, vgpr(1), 1)]);
    let mad_sq = build_valu_cs(&vop3(0x140, 0, vgpr(1), vgpr(1), vgpr(2)));
    // Inline 0.0 (src0 = 0x80) against a runtime factor (including +inf).
    let mul_zero = build_valu_cs(&[vop2(0x07, 0, 0x80, 1)]);
    let mad_zero = build_valu_cs(&vop3(0x140, 0, 0x80, vgpr(1), vgpr(2)));

    let mul_cases = [
        [0x0000_0000, 0, 0, 0], // +0 * +0 -> +0
        [0x8000_0000, 0, 0, 0], // -0 * -0 -> +0
        [0x0000_0001, 0, 0, 0], // subnormal^2 -> +0
        [0x8000_0001, 0, 0, 0], // (-subnormal)^2 -> +0
        [0x7f80_0000, 0, 0, 0], // +inf * +inf -> +inf
        [0xff80_0000, 0, 0, 0], // -inf * -inf -> +inf
        [0x4040_0000, 0, 0, 0], // 3.0 * 3.0 -> 9.0
    ];
    let mul_want = [
        0x0000_0000u32,
        0x0000_0000,
        0x0000_0000,
        0x0000_0000,
        0x7f80_0000,
        0x7f80_0000,
        0x4110_0000,
    ];
    run_cases(&mul_sq, &mul_cases, |backend, i, _, got| {
        assert_eq!(got, mul_want[i], "{backend}: mul_sq case {i}");
    });

    let mad_cases = [
        [0x8000_0000, 0x8000_0000, 0, 0], // (-0)^2 + -0 -> +0
        [0x0000_0001, 0x3f80_0000, 0, 0], // subnormal^2 + 1.0 -> 1.0
        [0x4000_0000, 0xbf80_0000, 0, 0], // 2.0^2 - 1.0 -> 3.0
    ];
    let mad_want = [0x0000_0000u32, 0x3f80_0000, 0x4040_0000];
    run_cases(&mad_sq, &mad_cases, |backend, i, _, got| {
        assert_eq!(got, mad_want[i], "{backend}: mad_sq case {i}");
    });

    let zero_mul_cases = [
        [0x7f80_0000, 0, 0, 0], // 0 * +inf -> +0
        [0x7fc0_0000, 0, 0, 0], // 0 * NaN -> +0
    ];
    run_cases(&mul_zero, &zero_mul_cases, |backend, i, _, got| {
        assert_eq!(got, 0x0000_0000, "{backend}: mul_zero case {i}");
    });

    let zero_mad_cases = [
        [0x7f80_0000, 0x3f80_0000, 0, 0], // 0 * +inf + 1.0 -> 1.0
        [0x7f80_0000, 0x8000_0000, 0, 0], // 0 * +inf + -0.0 -> +0.0
        [0x7f80_0000, 0x0000_0001, 0, 0], // 0 * +inf + subnormal -> +0.0 (acc flushed)
    ];
    let zero_mad_want = [0x3f80_0000u32, 0x0000_0000, 0x0000_0000];
    run_cases(&mad_zero, &zero_mad_cases, |backend, i, _, got| {
        assert_eq!(got, zero_mad_want[i], "{backend}: mad_zero case {i}");
    });
}

/// `v_cmp_f_{f32,f16}` and `v_cmp_tru_{f32,f16}` are constant false/true
/// regardless of operands (even NaNs). Lowering them as `fcmp false`/`fcmp true`
/// causes WARP to remove the D3D12 device at dispatch; lowering them as constant
/// lane booleans matches the integer `v_cmp_{f,t}_*` path and runs on both
/// hardware and WARP.
#[test]
fn v_cmp_f_and_tru_lower_as_constant_booleans() {
    let f = f32::to_bits;
    let f32_inputs = [
        [f(1.0), f(2.0), 0, 0],
        [f(1.0), f(1.0), 0, 0],
        [f(f32::INFINITY), f(f32::NEG_INFINITY), 0, 0],
        [0x7FC0_0000, f(0.0), 0, 0],      // qNaN
        [0x7F80_0001, 0x7FC0_0000, 0, 0], // sNaN, qNaN
    ];
    let f16_inputs = [
        [0x3C00, 0x4000, 0, 0],
        [0x3C00, 0x3C00, 0, 0],
        [0x7C00, 0xFC00, 0, 0],
        [0x7E00, 0x0000, 0, 0], // qNaN
        [0x7C01, 0x7E00, 0, 0], // sNaN, qNaN
    ];
    for (op, name, want, inputs) in [
        (0x000u16, "v_cmp_f_f32", 0u32, &f32_inputs[..]),
        (0x00f, "v_cmp_tru_f32", 1, &f32_inputs[..]),
        (0x0c8, "v_cmp_f_f16", 0, &f16_inputs[..]),
        (0x0ef, "v_cmp_tru_f16", 1, &f16_inputs[..]),
    ] {
        // v_cmp_{f,tru}_{f32,f16}_e64 s20, v1, v2; v_cndmask_b32_e64 v0, 0, 1, s20
        let mut body = vop3(op, 20, vgpr(1), vgpr(2), 0x80).to_vec();
        body.extend_from_slice(&vop3(0x101, 0, 0x80, 0x81, sgpr(20)));
        let shader = build_valu_cs(&body);
        run_cases(&shader, inputs, |backend, i, inp, got| {
            assert_eq!(
                got, want,
                "{backend}: {name}({:#010x}, {:#010x}) case {i} = {got}, want {want}",
                inp[0], inp[1],
            );
        });
    }
}

/// Out-of-bounds console LDS accesses read 0 and drop writes/atomics
/// without touching valid slots or host scratch slots.
#[test]
fn lds_out_of_bounds_reads_zero_and_drops_writes_and_atomics() {
    let ds = |op: u32, addr: u32, data0: u32, vdst: u32| -> [u32; 2] {
        [
            0xD800_0000 | (op << 18),
            (vdst << 24) | (data0 << 8) | addr,
        ]
    };
    let mut body = vec![
        vop1(0x001, 4, 0x80), // v_mov_b32 v4, 0
        vop1(0x001, 5, 0xFF), // v_mov_b32 v5, literal
        0xCAFE_BABE,
    ];
    body.extend_from_slice(&ds(0x0D, 4, 5, 0)); // ds_write_b32 v4, v5
    body.extend_from_slice(&ds(0x0D, 1, 2, 0)); // ds_write_b32 v1, v2
    body.extend_from_slice(&ds(0x36, 1, 0, 0)); // ds_read_b32 v0, v1
    // 64 threads avoids WaveSize(32) so both hardware and WARP run it.
    let rw_shader = build_cs(&body, 64, 512);
    run_cases(
        &rw_shader,
        &[
            [4, 0x1234_5678, 0, 0],      // in-bounds write & read
            [512, 0xDEAD_BEEF, 0, 0],    // exact-end OOB read returns 0
            [0x1000, 0xDEAD_BEEF, 0, 0], // far OOB read returns 0
        ],
        |backend, i, _, got| {
            let want = [0x1234_5678, 0, 0][i];
            assert_eq!(
                got, want,
                "{backend}: LDS read/write case {i} = {got:#x}, want {want:#x}"
            );
        },
    );

    // OOB write/atomic at v1 must not clobber LDS[0], and OOB ds_add_rtn_u32 returns 0.
    // Single-thread LDS declares WaveSize(32), which WARP refuses: run on hardware.
    let mut atomic_body = vec![
        vop1(0x001, 4, 0x80), // v_mov_b32 v4, 0
        vop1(0x001, 5, 0xFF), // v_mov_b32 v5, 0x1111_2222
        0x1111_2222,
    ];
    atomic_body.extend_from_slice(&ds(0x0D, 4, 5, 0)); // ds_write_b32 v4, v5
    atomic_body.extend_from_slice(&ds(0x20, 1, 2, 0)); // ds_add_rtn_u32 v0, v1, v2
    atomic_body.extend_from_slice(&ds(0x36, 4, 0, 6)); // ds_read_b32 v6, v4 (verify LDS[0] intact)
    atomic_body.push(vop2(0x25, 0, vgpr(0), 6)); // v_add_nc_u32 v0, v0, v6
    let atomic_shader = build_cs(&atomic_body, 1, 512);
    run_cases_on(
        &atomic_shader,
        &[
            [0, 5, 0, 0],   // in-bounds: old=0x1111_2222, new LDS[0]=0x1111_2227 -> sum=0x2222_4449
            [512, 5, 0, 0], // OOB: rtn=0, LDS[0] untouched=0x1111_2222 -> sum=0x1111_2222
        ],
        &[("hardware", false)],
        |backend, i, _, got| {
            let want = [0x2222_4449, 0x1111_2222][i];
            assert_eq!(
                got, want,
                "{backend}: LDS atomic case {i} = {got:#x}, want {want:#x}"
            );
        },
    );
}

/// `VICTORY_LDS_BOUNDS_EXEMPT`: a named program's shared memory runs on past its header (512
/// bytes here) up to `face_lds::EXEMPT_DWORDS`: a write there is read back; past that a read
/// still gives 0.
#[test]
fn an_exempt_program_keeps_shared_memory_past_its_header() {
    let ds = |op: u32, addr: u32, data0: u32, vdst: u32| -> [u32; 2] {
        [0xD800_0000 | (op << 18), (vdst << 24) | (data0 << 8) | addr]
    };
    let mut body = Vec::new();
    body.extend_from_slice(&ds(0x0D, 1, 2, 0)); // ds_write_b32 v1, v2
    body.extend_from_slice(&ds(0x36, 1, 0, 0)); // ds_read_b32 v0, v1
    let shader = super::face_lds::with_here_for_test(|| build_cs(&body, 64, 512));
    let end = super::face_lds::EXEMPT_DWORDS * 4;
    run_cases(
        &shader,
        &[
            [4, 0x1234_5678, 0, 0],
            [512, 0xDEAD_BEEF, 0, 0],
            [end - 4, 0x0BAD_F00D, 0, 0],
            [end, 0xDEAD_BEEF, 0, 0],
        ],
        |backend, i, _, got| {
            let want = [0x1234_5678, 0xDEAD_BEEF, 0x0BAD_F00D, 0][i];
            assert_eq!(got, want, "{backend}: exempt LDS case {i} = {got:#x}, want {want:#x}");
        },
    );
}

/// A 32-bit literal in a signed 64-bit operand is sign-extended (an
/// unsigned one's is zero-extended): -100 compared with `v[1:2]`, and
/// shifted by `s_ashr_i64`.
#[test]
fn signed_64_bit_operands_sign_extend_their_literal() {
    const MINUS_100: u32 = -100_i32 as u32;
    let check = |name: &str, body: &[u32], cases: &[([u32; 4], u32)]| {
        let shader = build_valu_cs(body);
        let inputs: Vec<[u32; 4]> = cases.iter().map(|c| c.0).collect();
        run_cases(&shader, &inputs, |backend, i, inp, got| {
            let want = cases[i].1;
            assert_eq!(got, want, "{backend}: {name} {inp:x?}");
        });
    };
    // v_cmp_*_i64 s6, v[1:2], -100 (VOP3, literal src1), then
    // v_cndmask_b32 v0, 0, 1, s6.
    let compare = |op: u16| {
        let [a, b] = vop3(op, 6, vgpr(1), 255, 0);
        let [c, d] = vop3(0x101, 0, 0x80, 0x81, sgpr(6));
        [a, b, MINUS_100, c, d]
    };
    // An i64 as the two input dwords of `v[1:2]`.
    let pair = |n: i64| [n as u32, (n >> 32) as u32, 0, 0];
    let eq = [(pair(-100), 1), ([MINUS_100, 0, 0, 0], 0), (pair(0), 0)];
    check("v_cmp_eq_i64", &compare(0x0A2), &eq);
    let lt = [(pair(-200), 1), (pair(-50), 0), (pair(0), 0)];
    check("v_cmp_lt_i64", &compare(0x0A1), &lt);
    // s_ashr_i64 s[6:7], -100, 4; v_mov_b32 v0, s7: the high dword.
    let ashr = [sop2(0x23, 6, 255, 0x84), MINUS_100, vop1(0x001, 0, sgpr(7))];
    check("s_ashr_i64", &ashr, &[([0; 4], u32::MAX)]);
}

#[test]
fn packed_dot_products_and_clamps_execute_cleanly() {
    let [iw0, iw1] = vop3p(0x016, 0, vgpr(1), vgpr(2), vgpr(3));
    let dot4_i8_shader = build_valu_cs(&[iw0, iw1]);
    let inputs = [[0x0403_0201u32, 0x0504_0302u32, 10u32, 0]];
    run_cases(&dot4_i8_shader, &inputs, |backend, _i, _inp, got| {
        assert_eq!(got, 50, "{backend}: v_dot4_i32_i8 got {got}, want 50");
    });

    // v_mov_b32 v0, v3; v_dot4c_i32_i8 v0, v1, v2
    let d4c_copy = vop1(0x001, 0, vgpr(3));
    let d4c = (0x0Du32 << 25) | (2u32 << 9) | (vgpr(1) as u32);
    let dot4c_i8_shader = build_valu_cs(&[d4c_copy, d4c]);
    run_cases(&dot4c_i8_shader, &inputs, |backend, _i, _inp, got| {
        assert_eq!(got, 50, "{backend}: v_dot4c_i32_i8 got {got}, want 50");
    });

    let [uw0, uw1] = vop3p(0x017, 0, vgpr(1), vgpr(2), vgpr(3));
    let dot4_u8_shader = build_valu_cs(&[uw0, uw1]);
    run_cases(&dot4_u8_shader, &inputs, |backend, _i, _inp, got| {
        assert_eq!(got, 50, "{backend}: v_dot4_u32_u8 got {got}, want 50");
    });

    // opsel_hi / opsel swapping the halves of s0 on v_dot4_u32_u8 (opsel=0b001, opsel_hi=0b110)
    let mut u8_op = vop3p(0x017, 0, vgpr(1), vgpr(2), vgpr(3));
    u8_op[0] |= 1 << 11;
    u8_op[1] = (u8_op[1] & !(3 << 27)) | (2 << 27);
    let dot4_u8_opsel_shader = build_valu_cs(&u8_op);
    run_cases(&dot4_u8_opsel_shader, &inputs, |backend, _i, _inp, got| {
        assert_eq!(got, 42, "{backend}: v_dot4_u32_u8 opsel got {got}, want 42");
    });

    let [d2i_w0, d2i_w1] = vop3p(0x014, 0, vgpr(1), vgpr(2), vgpr(3));
    let dot2_i16_shader = build_valu_cs(&[d2i_w0, d2i_w1]);
    run_cases(
        &dot2_i16_shader,
        &[[0x0003_FFFEu32, 0xFFFB_0004u32, 10u32, 0]],
        |backend, _i, _inp, got| {
            assert_eq!(got, 0xFFFF_FFF3, "{backend}: v_dot2_i32_i16 got {got:#x}");
        },
    );

    let [d2u_w0, d2u_w1] = vop3p(0x015, 0, vgpr(1), vgpr(2), vgpr(3));
    let dot2_u16_shader = build_valu_cs(&[d2u_w0, d2u_w1]);
    run_cases(
        &dot2_u16_shader,
        &[[0x0003_0002u32, 0x0005_0004u32, 10u32, 0]],
        |backend, _i, _inp, got| {
            assert_eq!(got, 33, "{backend}: v_dot2_u32_u16 got {got}, want 33");
        },
    );

    let [d8u_w0, d8u_w1] = vop3p(0x019, 0, vgpr(1), vgpr(2), vgpr(3));
    let dot8_u4_shader = build_valu_cs(&[d8u_w0, d8u_w1]);
    run_cases(
        &dot8_u4_shader,
        &[[0x1111_1111u32, 0x2222_2222u32, 10u32, 0]],
        |backend, _i, _inp, got| {
            assert_eq!(got, 26, "{backend}: v_dot8_u32_u4 got {got}, want 26");
        },
    );

    // Signed nibbles: -1 * 7 in every lane plus 100, and -8 * -8 in every lane.
    let [d8i_w0, d8i_w1] = vop3p(0x018, 0, vgpr(1), vgpr(2), vgpr(3));
    let dot8_i4_shader = build_valu_cs(&[d8i_w0, d8i_w1]);
    run_cases(
        &dot8_i4_shader,
        &[
            [0xFFFF_FFFFu32, 0x7777_7777u32, 100u32, 0],
            [0x8888_8888u32, 0x8888_8888u32, 0u32, 0],
        ],
        |backend, i, _inp, got| {
            let want = [44, 512][i];
            assert_eq!(got, want, "{backend}: v_dot8_i32_i4 case {i} got {got}, want {want}");
        },
    );

    let [mut d2f_w0, d2f_w1] = vop3p(0x013, 0, vgpr(1), vgpr(2), vgpr(3));
    let d2f_in = [[0x4000_3C00u32, 0x4400_4200u32, 5.0f32.to_bits(), 0]];
    let dot2_f16_shader = build_valu_cs(&[d2f_w0, d2f_w1]);
    run_cases(&dot2_f16_shader, &d2f_in, |backend, _i, _inp, got| {
        assert_eq!(got, 16.0f32.to_bits(), "{backend}: v_dot2_f32_f16 got {got:#x}");
    });
    d2f_w0 |= 1 << 15;
    let dot2_f16_clamp_shader = build_valu_cs(&[d2f_w0, d2f_w1]);
    run_cases(&dot2_f16_clamp_shader, &d2f_in, |backend, _i, _inp, got| {
        assert_eq!(got, 1.0f32.to_bits(), "{backend}: v_dot2_f32_f16 clamp got {got:#x}");
    });

    // VOP2 v_dot2c_f32_f16 v3, v1, v2 (opcode 0x02): 1.0*3.0 + 2.0*4.0 + 5.0 = 16.0
    let d2c = (0x02u32 << 25) | (3u32 << 17) | ((2u32) << 9) | (vgpr(1) as u32);
    let copy_v3_v0 = vop1(0x001, 0, vgpr(3));
    let dot2c_f16_shader = build_valu_cs(&[d2c, copy_v3_v0]);
    run_cases(&dot2c_f16_shader, &d2f_in, |backend, _i, _inp, got| {
        assert_eq!(got, 16.0f32.to_bits(), "{backend}: v_dot2c_f32_f16 got {got:#x}");
    });

    // Clamped integer dot products saturate instead of wrapping.
    let [mut cu_w0, cu_w1] = vop3p(0x017, 0, vgpr(1), vgpr(2), vgpr(3));
    cu_w0 |= 1 << 15;
    let clamp_u8_shader = build_valu_cs(&[cu_w0, cu_w1]);
    run_cases(
        &clamp_u8_shader,
        &[[0xFFFF_FFFFu32, 0xFFFF_FFFFu32, 0xFFFF_FFF0u32, 0]],
        |backend, _i, _inp, got| {
            assert_eq!(got, 0xFFFF_FFFFu32, "{backend}: v_dot4_u32_u8 clamp got {got:#x}");
        },
    );

    let [mut ci_w0, ci_w1] = vop3p(0x016, 0, vgpr(1), vgpr(2), vgpr(3));
    ci_w0 |= 1 << 15;
    let clamp_i8_shader = build_valu_cs(&[ci_w0, ci_w1]);
    let ci_in = [
        [0x7F7F_7F7Fu32, 0x7F7F_7F7Fu32, 0x7FFF_FFF0u32, 0],
        [0x7F7F_7F7Fu32, 0xFFFF_FFFFu32, 0x8000_0010u32, 0],
    ];
    run_cases(&clamp_i8_shader, &ci_in, |backend, i, _inp, got| {
        let want = if i == 0 { 0x7FFF_FFFFu32 } else { 0x8000_0000u32 };
        assert_eq!(got, want, "{backend}: v_dot4_i32_i8 clamp case {i} got {got:#x}");
    });
}

#[test]
fn scalar_quad_masks_pack_nibbles_and_set_scc() {
    let pack_words = |opcode: u32| {
        [
            0xBE90_0000 | opcode << 8, // s_quadmask s16, s0 (pairs for b64)
            sop2(0x0a, 18, 129, 128),  // s_cselect_b32 s18, 1, 0
            sop2(0x1e, 18, 18, 144),   // s_lshl_b32 s18, s18, 16
            sop2(0x10, 16, 16, 18),    // s_or_b32 s16, s16, s18
            vop1(1, 0, sgpr(16)),      // v_mov_b32 v0, s16
        ]
    };
    let cases = [
        ([0, 0, 0, 0], [0, 0]),
        ([0x8000_0420, 0x0100_0001, 0, 0], [0x1_0086, 0x1_4186]),
        ([0, 0x8000_0000, 0, 0], [0, 0x1_8000]),
        ([u32::MAX, u32::MAX, 0, 0], [0x1_00ff, 0x1_ffff]),
    ];
    let inputs = cases.map(|(input, _)| input);
    for (wide, opcode) in [0x2c, 0x2d].into_iter().enumerate() {
        let shader = build_valu_cs(&pack_words(opcode));
        run_cases(&shader, &inputs, |backend, i, _, got| {
            assert_eq!(got, cases[i].1[wide], "{backend}, opcode {opcode:#x}");
        });
    }
    let high = build_valu_cs(&[
        0xBE90_2D00, // s_quadmask_b64 s[16:17], s[0:1]
        vop1(1, 0, sgpr(17)),
    ]);
    run_cases(&high, &inputs, |backend, _, _, got| {
        assert_eq!(got, 0, "{backend}: high dword");
    });
}

/// SDWA `dst_sel:WORD_0` with `dst_unused:UNUSED_SEXT` (1) sign-extends bit 15
/// into the upper halfword, whereas `UNUSED_PAD` (0) zero-pads it and reserved
/// `dst_unused` (3) is refused (upstream #3124).
#[test]
fn sdwa_16bit_word0_sext_sign_extends_and_refuses_reserved_unused() {
    let sdwa_ext = |dst_sel: u32, dst_unused: u32| -> u32 {
        1u32 | (dst_sel << 8) | (dst_unused << 11) | (6 << 16)
    };
    // v_cvt_i16_f16_sdwa v0, v1 dst_sel:WORD_0 dst_unused:{SEXT,PAD} src0_sel:DWORD
    let sext = build_valu_cs(&[vop1(0x053, 0, 0xF9), sdwa_ext(4, 1)]);
    let pad = build_valu_cs(&[vop1(0x053, 0, 0xF9), sdwa_ext(4, 0)]);

    let inputs = [
        [0xBC00, 0, 0, 0], // -1.0f16 -> -1i16 (0xFFFF)
        [0xC400, 0, 0, 0], // -4.0f16 -> -4i16 (0xFFFC)
        [0x3C00, 0, 0, 0], // +1.0f16 -> +1i16 (0x0001)
        [0x0000, 0, 0, 0], //  0.0f16 ->  0i16 (0x0000)
    ];
    let want_sext = [0xFFFF_FFFFu32, 0xFFFF_FFFC, 0x0000_0001, 0x0000_0000];
    let want_pad = [0x0000_FFFFu32, 0x0000_FFFC, 0x0000_0001, 0x0000_0000];
    run_cases(&sext, &inputs, |backend, i, _, got| {
        assert_eq!(got, want_sext[i], "{backend}: sdwa sext case {i}");
    });
    run_cases(&pad, &inputs, |backend, i, _, got| {
        assert_eq!(got, want_pad[i], "{backend}: sdwa pad case {i}");
    });

    // Reserved dst_unused = 3 must be refused once the result is observed.
    let bad = [
        vop1(0x053, 0, 0xF9),
        sdwa_ext(4, 3),
        0x36 << 26 | 0x0D << 18, // ds_write_b32 v1, v0
        1,
        S_ENDPGM,
    ];
    let code: Vec<u8> = bad.into_iter().flat_map(u32::to_le_bytes).collect();
    let native = crate::native::NativeProgram {
        stage: crate::native::HwStage::Cs,
        wave64: false,
        vgprs: 4,
        layout: vec![],
        used: vec![],
        io: crate::native::StageIo::Cs(crate::native::ComputeIo {
            rsrc2: 1 << 15,
            threads: [32, 1, 1],
        }),
        code,
    };
    let p = crate::ir::build(&native.code, false, 4).unwrap();
    let st = crate::structure::structure(&p).unwrap();
    let io = crate::io::raise(&p, &native).unwrap();
    let res = crate::resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
    let err = super::lower::lower(&super::lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: vec![],
        outputs: vec![],
        prims: vec![],
        mesh_stride: 0,
    });
    assert!(err.is_err(), "reserved dst_unused=3 must be refused");
}

/// MTBUF `op vdata, off, s[srsrc:srsrc+3], 0 format:format` (at byte 0).
const fn mtbuf(op: u8, vdata: u8, srsrc: u8, format: u8) -> [u32; 2] {
    [
        0x3A << 26 | (format as u32 & 0x7F) << 19 | (op as u32 & 7) << 16,
        0x80 << 24 | (op as u32 >> 3 & 1) << 21 | (srsrc as u32 >> 2 & 0x1F) << 16 | (vdata as u32) << 8,
    ]
}

#[test]
fn v_dot2_f32_f16_negates_its_accumulator_once() {
    use lower::isa_fixes::Fix;
    // v_dot2_f32_f16 v0, v1, v2, -v3 (neg_lo[2]): 1*3 + 2*4 - 5 = 6 (ISA: neg applies to
    // src2 once; the reference interpreter runs no dot2 modifier). Off: +5, 16.
    let [w0, w1] = vop3p(0x013, 0, vgpr(1), vgpr(2), vgpr(3));
    let input = [[0x4000_3C00u32, 0x4400_4200, 5.0f32.to_bits(), 0]];
    for fixed in [true, false] {
        let shader = build_cs_with(Fix::Dot2AccNeg, fixed, &[w0, w1 | 4 << 29], 1);
        run_cases(&shader, &input, |backend, _, _, got| {
            let want = if fixed { 6.0f32 } else { 16.0 };
            assert_eq!(got, want.to_bits(), "{backend}: v_dot2_f32_f16 -acc (fixed: {fixed})");
        });
    }
}

#[test]
fn s_lshl_add_sets_scc_to_the_carry_of_the_wide_sum() {
    use lower::isa_fixes::Fix;
    // The reference interpreter (`rdna2_exec_bits.py` `lshl_add`): SCC = ((S0 << n) + S1) >> 32
    // != 0, the shift taken in 64 bits. Off: SCC = D != 0.
    let cases: [[u32; 4]; 8] = [
        [5, 3, 0, 0],
        [0, 0, 0, 0],
        [0x8000_0000, 0, 0, 0],
        [0x4000_0000, 0xC000_0000, 0, 0],
        [0x7FFF_FFFF, 2, 0, 0],
        [0x0FFF_FFFF, 0xF000_0000, 0, 0],
        [0x1000_0000, 0, 0, 0],
        [u32::MAX, u32::MAX, 0, 0],
    ];
    for n in 1..=4u8 {
        for fixed in [true, false] {
            let body = [
                sop2(0x2D + n, 12, 0, 1),
                sop2(10, 13, 129, 128),   // s_cselect_b32 s13, 1, 0
                vop1(0x001, 0, sgpr(13)), // v_mov_b32 v0, s13
            ];
            let shader = build_cs_with(Fix::SccShiftAdd, fixed, &body, 1);
            run_cases(&shader, &cases, |backend, _, [a, b, ..], got| {
                let wide = (u64::from(a) << n) + u64::from(b);
                let want = if fixed { wide >> 32 != 0 } else { wide as u32 != 0 };
                assert_eq!(got, u32::from(want), "{backend}: s_lshl{n}_add_u32 {a:#x}, {b:#x} (fixed: {fixed})");
            });
        }
    }
}

#[test]
fn tbuffer_d16_loads_pack_two_channels_a_vgpr() {
    use lower::isa_fixes::Fix;
    let (x, xy) = (8u8, 9u8);
    // (opcode, format, dword stored, the result as `rdna2_buffer_d16.py` gives it). v0 holds
    // 0xA5A5_xxxx first: d16_x fills the low half and keeps the high one.
    let cases: &[(u8, u8, u32, u32)] = &[
        (xy, 29, 0x4000_3C00, 0x4000_3C00), // 16_16_FLOAT: the halves as stored
        (xy, 27, 0xBEEF_1234, 0xBEEF_1234), // 16_16_UINT: the low 16 bits
        (xy, 23, 0xFFFF_0000, 0x3C00_0000), // 16_16_UNORM: 0.0 and 1.0 as f16
        (x, 13, 0x4000_3C00, 0xA5A5_3C00),  // 16_FLOAT, one channel
    ];
    for &(op, format, stored, want) in cases {
        let mut body = vec![vop1(0x001, 0, vgpr(2))]; // v_mov_b32 v0, v2
        body.extend(buffer_store_dword(1, 8, 0));
        body.extend(mtbuf(op, 0, 8, format));
        let shader = build_cs_with(Fix::TbufferD16, true, &body, 1);
        run_cases(&shader, &[[stored, 0xA5A5_5A5A, 0, 0]], |backend, _, _, got| {
            assert_eq!(got, want, "{backend}: d16 op {op} format {format} of {stored:#010x} = {got:#010x}");
        });
    }
    // Off: the destination takes the first channel as a whole float (the second is dropped:
    // the decoder gives the load one VGPR, and the write past it goes nowhere). The VGPR after
    // the destination keeps its value either way.
    for fixed in [true, false] {
        let mut body = buffer_store_dword(1, 8, 0).to_vec();
        body.extend(mtbuf(xy, 0, 8, 29));
        let loaded = build_cs_with(Fix::TbufferD16, fixed, &body, 1);
        body.push(vop1(0x001, 0, vgpr(1))); // v_mov_b32 v0, v1
        let next = build_cs_with(Fix::TbufferD16, fixed, &body, 1);
        run_cases(&loaded, &[[0x4000_3C00, 0, 0, 0]], |backend, _, _, got| {
            let want = if fixed { 0x4000_3C00 } else { 1.0f32.to_bits() };
            assert_eq!(got, want, "{backend}: a d16_xy load of 16_16_FLOAT (fixed: {fixed})");
        });
        run_cases(&next, &[[0x4000_3C00, 0, 0, 0]], |backend, _, _, got| {
            assert_eq!(got, 0x4000_3C00, "{backend}: v1 after a d16_xy load into v0 (fixed: {fixed})");
        });
    }
}

/// Codes of a normalized field to try: every code up to 10 bits; for 16 a stride, the codes
/// an RX 6700 XT's division missed (257, 261, ...) and the ends.
fn normalized_codes(bits: u32) -> Vec<u32> {
    if bits <= 10 {
        return (0..1 << bits).collect();
    }
    let edges = [1, 2, 3, 255, 256, 257, 261, 265, 269, 511, 512, 1000, 0x7FFF, 0x8000, 0x8001, 0xFFFE, 0xFFFF];
    (0..=0xFFFF).step_by(257).chain(edges).collect()
}

/// The quotient nearest `code / (2^bits - 1)` (SNORM: of the signed code over `2^(bits-1) - 1`,
/// at least -1), as the reference interpreter's `unorm_bits`/`snorm_bits`: a correctly
/// rounded division never ties (the quotient's bits repeat without end).
fn normalized_reference(code: u32, bits: u32, signed: bool) -> u32 {
    if signed {
        let top = (1i32 << (bits - 1)) - 1;
        let s = ((code << (32 - bits)) as i32) >> (32 - bits);
        (s.max(-top) as f32 / top as f32).to_bits()
    } else {
        (code as f32 / ((1u32 << bits) - 1) as f32).to_bits()
    }
}

/// Normalized buffer fields of `formats` (format, bits, signed) load the nearest float. Split by
/// format family into tests the gate's shards can run side by side (all eight took 113 s in one).
fn normalized_buffer_fields_load_the_nearest_float(formats: &[(u8, u32, bool)]) {
    use lower::isa_fixes::Fix;
    for &(format, bits, signed) in formats {
        let mut body = buffer_store_dword(1, 8, 0).to_vec();
        body.extend(mtbuf(0, 0, 8, format));
        let shader = build_cs_with(Fix::NormNearest, true, &body, 1);
        let cases: Vec<[u32; 4]> = normalized_codes(bits).iter().map(|&a| [a, 0, 0, 0]).collect();
        run_cases(&shader, &cases, |backend, _, [a, ..], got| {
            let want = normalized_reference(a, bits, signed);
            assert_eq!(got, want, "{backend}: format {format} code {a:#x} = {got:#010x}, want {want:#010x}");
        });
    }
}

/// 8_UNORM and 8_SNORM.
#[test]
fn normalized_8_bit_buffer_fields_load_the_nearest_float() {
    normalized_buffer_fields_load_the_nearest_float(&[(1, 8, false), (2, 8, true)]);
}

/// 16_UNORM and 16_SNORM.
#[test]
fn normalized_16_bit_buffer_fields_load_the_nearest_float() {
    normalized_buffer_fields_load_the_nearest_float(&[(7, 16, false), (8, 16, true)]);
}

/// 2_10_10_10_UNORM and _SNORM (x: 10 bits).
#[test]
fn normalized_10_bit_buffer_fields_load_the_nearest_float() {
    normalized_buffer_fields_load_the_nearest_float(&[(50, 10, false), (51, 10, true)]);
}

/// 10_10_10_2_UNORM and _SNORM (x: 2 bits).
#[test]
fn normalized_2_bit_buffer_fields_load_the_nearest_float() {
    normalized_buffer_fields_load_the_nearest_float(&[(44, 2, false), (45, 2, true)]);
}

/// `VICTORY_F16_ROUND_MODE=1`: `v_cvt_f16_f32` rounds as MODE's 16/64-bit field says.
/// 1 + 3/4 of an f16 step is 0x3C01 to nearest, 0x3C00 toward zero; after
/// `s_setreg_imm32_b32 hwreg(HW_REG_MODE, 2, 2), 3` (as the title sets it) toward zero, on
/// every host, where the host's own conversion rounds to nearest (WARP) or toward zero
/// (NVIDIA) whatever the mode.
#[test]
fn f16_results_round_as_the_mode_says() {
    // v_cvt_f16_f32 v0, v1 (v0 = 0 on entry: the high half stays 0).
    let cvt = vop1(0x0A, 0, vgpr(1));
    // s_setreg_imm32_b32 hwreg(HW_REG_MODE, 2, 2), lit(value)
    let setreg = |value: u32| [0xBA80_0881u32, value];
    let x = 1.0f32 + 0.75 / 1024.0;
    let cases = [[x.to_bits(), 0, 0, 0]];
    super::lower::f16_round::FORCED.set(true);
    let nearest = build_valu_cs(&[cvt]);
    let zero = build_valu_cs(&[&setreg(3)[..], &[cvt]].concat());
    let back = build_valu_cs(&[&setreg(3)[..], &setreg(0)[..], &[cvt]].concat());
    super::lower::f16_round::FORCED.set(false);
    for (name, shader, want) in [("nearest", &nearest, 0x3C01), ("zero", &zero, 0x3C00), ("back", &back, 0x3C01)] {
        run_cases(shader, &cases, |backend, _, _, got| {
            assert_eq!(got, want, "{backend}: {name}");
        });
    }
}

/// `VICTORY_FIXED_TRIPS=1`: a loop whose count the code fixes runs to its end, past the
/// compute stage's loop limit (4,096): 8,192 trips of `v0 += 1` store 8,192. Off, the loop is
/// cut at the limit and the lane leaves without its store. (DexNom/VIctory PR #137.)
#[test]
fn a_counted_loop_past_the_stage_limit_runs_to_its_end() {
    use lower::isa_fixes::Fix;
    const TRIPS: u32 = 8192;
    let body = [
        vop1(0x001, 0, 128),   // v_mov_b32 v0, 0
        0xBE86_03FF,           // s_mov_b32 s6, TRIPS
        TRIPS,
        0x4A00_0081,           // loop: v_add_nc_u32 v0, 1, v0
        sop2(0x01, 6, 6, 129), // s_sub_u32 s6, s6, 1
        0xBF07_8006,           // s_cmp_lg_u32 s6, 0
        0xBF85_FFFC,           // s_cbranch_scc1 loop
    ];
    for fixed in [true, false] {
        let shader = build_cs_with(Fix::FixedTrips, fixed, &body, 1);
        run_cases(&shader, &[[0; 4]], |backend, _, _, got| {
            if fixed {
                assert_eq!(got, TRIPS, "{backend}: trips of a loop counted to {TRIPS}");
            } else {
                assert_ne!(got, TRIPS, "{backend}: off, the loop is cut at the stage limit");
            }
        });
    }
}

/// `VICTORY_FIXED_TRIPS_CHAIN=1`: a 4x-unrolled loop stepping its counter through a chain of four
/// `+1` adds (including a scratch SGPR, like `PS_IntegrateEnvBRDF*`'s 1024-sample loops) runs past
/// the compute stage's 4,096-iteration cap (`20,000 / 4 = 5,000` iterations). Off (or with only
/// `VICTORY_FIXED_TRIPS=1`), the loop is cut at 4,096.
#[test]
fn an_unrolled_chained_loop_past_the_stage_limit_runs_to_its_end() {
    use lower::isa_fixes::Fix;
    const TARGET: u32 = 20_000; // 5,000 iterations of +4 (past compute's 4,096 cap)
    let body = [
        vop1(0x001, 0, 128), // v_mov_b32 v0, 0
        0xBE86_0380,         // s_mov_b32 s6, 0
        0x4A00_0081,         // loop: v_add_nc_u32 v0, 1, v0
        0x8107_8106,         // s_add_i32 s7, s6, 1
        0x8107_8107,         // s_add_i32 s7, s7, 1
        0x8107_8107,         // s_add_i32 s7, s7, 1
        0x8106_8107,         // s_add_i32 s6, s7, 1
        0xB186_4E20,         // s_cmpk_eq_i32 s6, 20000
        0xBF84_FFF9,         // s_cbranch_scc0 loop (-7 dwords)
    ];
    for chained in [true, false] {
        let shader = build_cs_with(Fix::FixedTripsChain, chained, &body, 1);
        run_cases(&shader, &[[0; 4]], |backend, _, _, got| {
            if chained {
                assert_eq!(got, TARGET / 4, "{backend}: chained 4x unroll ran all 5000 trips");
            } else {
                assert_ne!(got, TARGET / 4, "{backend}: off, cut at the 4096 stage cap");
            }
        });
    }
}

/// `VICTORY_WREXEC_SCC=1`: the console compiler's waterfall loop (run the lanes holding the
/// first lane's value, drop them, repeat) is left once `s_andn2_wrexec` leaves no lane, so the
/// SCC it wrote is 0 after the loop and an `s_cselect` there picks its second source. Off, the
/// program is refused (a lane mask read as data). (Marvisak/VIctory PR #3016.)
#[test]
fn the_scc_a_waterfall_loop_leaves_is_false() {
    use lower::isa_fixes::Fix;
    let body = |key: u8| {
        [
            s_mov_b32(20, 126),                         // s20 = exec_lo
            s_mov_b32(21, 126),                         // s21 = exec_lo
            vop1(0x002, 22, vgpr(key)),                 // loop: v_readfirstlane_b32 s22, v<key>
            0x7C00_0000 | 0xD2 << 17 | (key as u32) << 9 | 22, // v_cmpx_eq_u32 s22, v<key>
            0xBE95_4715,                                // s_andn2_wrexec_b32 s21, s21
            0xBF89_FFFC,                                // s_cbranch_execnz -> loop
            s_mov_b32(126, 20),                         // exec_lo = s20
            sop2(0x0A, 23, 1, 2),                       // s_cselect_b32 s23, s1, s2
            vop1(0x001, 0, sgpr(23)),                   // v0 = s23
        ]
    };
    lower::isa_fixes::set_for_test(Fix::WrexecScc, Some(false));
    let off = std::panic::catch_unwind(|| build_cs(&body(1), 1, 0));
    lower::isa_fixes::set_for_test(Fix::WrexecScc, None);
    assert!(off.is_err(), "off: refused as a lane mask read as data");
    let shader = build_cs_with(Fix::WrexecScc, true, &body(1), 1);
    run_cases(&shader, &[[3, 1, 2, 0], [0, 7, 9, 0]], |backend, _, inputs, got| {
        assert_eq!(got, inputs[2], "{backend}");
    });
    // 32 lanes keyed `lane & s0` (1, 2, 8 or 32 distinct keys): that many passes first.
    let mut many = vop3(0x11B, 5, sgpr(0), vgpr(0), 0).to_vec(); // v_and_b32 v5, s0, v0
    many.extend(body(5));
    let shader = build_cs_with(Fix::WrexecScc, true, &many, 32);
    let cases = [0u32, 1, 7, 31].map(|m| [m, 5, 6, 0]);
    run_cases(&shader, &cases, |backend, i, inputs, got| {
        assert_eq!(got, inputs[2], "{backend}: case {i}");
    });
}

const U32_CLAMP_CASES: [[u32; 4]; 10] = [
    [u32::MAX, 1, 0, 0],
    [0, 1, 0, 0],
    [1, 0, 0, 0],
    [u32::MAX, 0, 1, 0],
    [u32::MAX - 1, 0, 1, 0],
    [u32::MAX, u32::MAX, 1, 0],
    [9, 9, 1, 0],
    [10, 9, 1, 0],
    [9, 10, 1, 0],
    [8, 5, 0, 0],
];

/// The exact integer result (RDNA 2 ISA 6.5: clamp it to its range; the carry or borrow
/// from before the saturation).
fn exact_u32_add_sub(name: &str, a: u32, b: u32, cin: u32) -> i64 {
    let (a, b, cin) = (i64::from(a), i64::from(b), i64::from(cin));
    if name.starts_with("v_add") {
        a + b + cin
    } else if name.starts_with("v_subrev") {
        b - a - cin
    } else {
        a - b - cin
    }
}

/// `VICTORY_U32_CLAMP=1`: clamped unsigned VOP3 add/sub saturate (off: refused as integer
/// output modifiers). (LooperSalty/AnyXboxX `ca0c86b9d2`, Marvisak/VIctory PR #1398.)
#[test]
fn clamped_u32_add_sub_saturates_and_keeps_the_carry() {
    use lower::isa_fixes::Fix;
    lower::isa_fixes::set_for_test(Fix::U32Clamp, Some(false));
    let off = std::panic::catch_unwind(|| {
        build_cs(&vop3_mod(0x125, 0, vgpr(1), vgpr(2), 0x80, 0, 0, 0, true), 1, 0)
    });
    lower::isa_fixes::set_for_test(Fix::U32Clamp, None);
    assert!(off.is_err(), "off: refused");
    for (op, name) in [(0x125, "v_add_nc_u32"), (0x126, "v_sub_nc_u32"), (0x127, "v_subrev_nc_u32")] {
        let body = vop3_mod(op, 0, vgpr(1), vgpr(2), 0x80, 0, 0, 0, true);
        let shader = build_cs_with(Fix::U32Clamp, true, &body, 1);
        run_cases(&shader, &U32_CLAMP_CASES, |backend, _, [a, b, _, _], got| {
            let want = exact_u32_add_sub(name, a, b, 0).clamp(0, i64::from(u32::MAX)) as u32;
            assert_eq!(got, want, "{backend}: {name} on {a:#x}, {b:#x}");
        });
    }
    for (op, name) in [
        (0x30f, "v_add_co_u32"),
        (0x310, "v_sub_co_u32"),
        (0x319, "v_subrev_co_u32"),
        (0x128, "v_add_co_ci_u32"),
        (0x129, "v_sub_co_ci_u32"),
        (0x12a, "v_subrev_co_ci_u32"),
    ] {
        let with_cin = name.contains("_ci_");
        let mut body = Vec::new();
        if with_cin {
            // v_cmp_eq_u32 vcc_lo, 1, v3 sets this lane's carry-in bit.
            body.extend(vop3(0x0c2, 106, 0x81, vgpr(3), 0x80));
        }
        let src2 = if with_cin { sgpr(106) } else { 0x80 };
        let [lo, hi] = vop3_mod(op, 0, vgpr(1), vgpr(2), src2, 0, 0, 0, true);
        body.extend([lo | (6 << 8), hi]); // VOP3B SDST = s6
        let result = build_cs_with(Fix::U32Clamp, true, &body, 1);
        // v_cndmask_b32 v0, 0, 1, s6 reads the carry or borrow bit.
        body.extend(vop3(0x101, 0, 0x80, 0x81, sgpr(6)));
        let carry = build_cs_with(Fix::U32Clamp, true, &body, 1);
        for (shader, read_carry) in [(&result, false), (&carry, true)] {
            run_cases(shader, &U32_CLAMP_CASES, |backend, _, [a, b, k, _], got| {
                let cin = if with_cin { k } else { 0 };
                let total = exact_u32_add_sub(name, a, b, cin);
                let sat = total.clamp(0, i64::from(u32::MAX));
                let want = if read_carry { u32::from(total != sat) } else { sat as u32 };
                assert_eq!(got, want, "{backend}: {name} on {a:#x}, {b:#x}, carry in {cin}, read carry {read_carry}");
            });
        }
    }
    let cases = [[u32::MAX, 1, 0, 0], [u32::MAX, 0, 1, 0], [u32::MAX; 4], [u32::MAX - 2, 1, 1, 0], [2, 3, 4, 0]];
    let body = vop3_mod(0x36d, 0, vgpr(1), vgpr(2), vgpr(3), 0, 0, 0, true);
    let shader = build_cs_with(Fix::U32Clamp, true, &body, 1);
    run_cases(&shader, &cases, |backend, _, [a, b, c, _], got| {
        let want = (u64::from(a) + u64::from(b) + u64::from(c)).min(u64::from(u32::MAX)) as u32;
        assert_eq!(got, want, "{backend}: v_add3_u32 on {a:#x}, {b:#x}, {c:#x}");
    });
}

/// `VICTORY_FP32_DENORM`: a denormal 32-bit result (2^-126 * 0.5 = 2^-127) is kept with
/// `preserve` and flushed to +0 with `ftz`, the console's mode (FLOAT_MODE 0xC0), on every
/// host; without the switch the entry has no attribute and the host picks.
#[test]
fn fp32_denormal_results_follow_the_switch() {
    // v_mul_f32 v0, v1, v2
    let mul = vop2(0x08, 0, vgpr(1), 2);
    let cases = [[0x0080_0000, 0.5f32.to_bits(), 0, 0]];
    let shader = |mode| {
        super::denorm::FORCED.set(mode);
        let s = build_valu_cs(&[mul]);
        super::denorm::FORCED.set(None);
        s
    };
    let (any, ftz, preserve) = (shader(None), shader(Some("ftz")), shader(Some("preserve")));
    assert_eq!(string_attributes(&any.dxil), Vec::<String>::new());
    assert_eq!(string_attributes(&ftz.dxil), ["fp32-denorm-mode=ftz"]);
    assert_eq!(string_attributes(&preserve.dxil), ["fp32-denorm-mode=preserve"]);
    run_cases(&any, &cases, |backend, _, _, got| {
        eprintln!("{backend}: without the attribute 2^-127 comes out {got:#010x}");
    });
    run_cases(&ftz, &cases, |backend, _, _, got| assert_eq!(got, 0, "{backend}: ftz"));
    run_cases(&preserve, &cases, |backend, _, _, got| {
        assert_eq!(got, 0x0040_0000, "{backend}: preserve");
    });
}

/// The string attributes (`key=value`) of the attribute groups of the bitcode in `dxil`. The
/// writer starts the module block with its version record and then the attribute group
/// block, all unabbreviated.
fn string_attributes(dxil: &[u8]) -> Vec<String> {
    fn bits(b: &[u8], pos: &mut usize, n: u32) -> u64 {
        let mut v = 0;
        for i in 0..n {
            v |= u64::from(b[*pos / 8] >> (*pos % 8) & 1) << i;
            *pos += 1;
        }
        v
    }
    fn vbr(b: &[u8], pos: &mut usize, n: u32) -> u64 {
        let (mut v, mut shift) = (0, 0);
        loop {
            let c = bits(b, pos, n);
            v |= (c & ((1 << (n - 1)) - 1)) << shift;
            shift += n - 1;
            if c >> (n - 1) == 0 {
                return v;
            }
        }
    }
    fn enter(b: &[u8], pos: &mut usize, width: u32, id: u64) {
        assert_eq!(bits(b, pos, width), 1, "ENTER_SUBBLOCK");
        assert_eq!(vbr(b, pos, 8), id);
        assert_eq!(vbr(b, pos, 4), 3, "abbreviation width");
        *pos = pos.next_multiple_of(32) + 32;
    }
    fn record(b: &[u8], pos: &mut usize) -> Option<Vec<u64>> {
        match bits(b, pos, 3) {
            0 => None,
            3 => {
                let _code = vbr(b, pos, 6);
                let n = vbr(b, pos, 6);
                Some((0..n).map(|_| vbr(b, pos, 6)).collect())
            }
            other => panic!("abbreviation {other} in the writer's output"),
        }
    }
    fn string(ops: &mut impl Iterator<Item = u8>) -> String {
        String::from_utf8(ops.take_while(|&c| c != 0).collect()).expect("utf-8")
    }
    let at = dxil.windows(4).position(|w| w == b"BC\xC0\xDE").expect("bitcode");
    let b = &dxil[at + 4..];
    let mut pos = 0;
    enter(b, &mut pos, 2, 8); // MODULE_BLOCK
    record(b, &mut pos).expect("version record");
    enter(b, &mut pos, 3, 10); // PARAMATTR_GROUP_BLOCK
    let mut out = Vec::new();
    while let Some(r) = record(b, &mut pos) {
        let mut ops = r[2..].iter().map(|&c| c as u8);
        while let Some(kind) = ops.next() {
            match kind {
                0 => _ = ops.next(),
                1 => _ = ops.nth(1),
                3 => out.push(string(&mut ops)),
                4 => {
                    let key = string(&mut ops);
                    let value = string(&mut ops);
                    out.push(format!("{key}={value}"));
                }
                other => panic!("attribute kind {other}"),
            }
        }
    }
    out
}

/// The exact value of an f16 (`bits`), times 2^24.
fn f16_scaled(bits: u16) -> i128 {
    let (exp, man) = (i32::from(bits >> 10 & 0x1F), i128::from(bits & 0x3FF));
    let m = if exp == 0 { man } else { man | 0x400 } << (exp.max(1) - 1);
    if bits >> 15 != 0 { -m } else { m }
}

/// `x` (times 2^48) rounded to an f16, to nearest even or toward zero; finite results only.
fn f16_round_scaled(x: i128, toward_zero: bool) -> u16 {
    let sign = if x < 0 { 0x8000 } else { 0 };
    let m = x.unsigned_abs();
    let top = 127 - m.leading_zeros() as i32;
    let e = (top - 48).max(-14);
    let shift = e + 38;
    let ulp = 1u128 << shift;
    let (mut q, rem) = (m >> shift, m & (ulp - 1));
    if !toward_zero && (rem > ulp / 2 || rem == ulp / 2 && q & 1 != 0) {
        q += 1;
    }
    let bits = (((e + 14) << 10) as u128 + q) as u16;
    assert!(bits < 0x7C00, "f16 overflow");
    sign | bits
}

/// `VICTORY_F16_FMA_ONCE=1`: `v_fma_f16` and `v_pk_fma_f16` round the exact `a * b + c` once,
/// to nearest (MODE at entry) and toward zero (after `hwreg(MODE, 2, 2) = 3`), where the f32
/// FMad rounds the sum twice. The cases are halves whose exact sum is just off an f16 halfway
/// point (or value), so the two roundings differ, and a set of plain ones.
#[test]
fn f16_fused_multiply_adds_round_once() {
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = |lo: u16, hi: u16| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let exp = lo + (seed >> 40) as u16 % (hi - lo);
        (seed >> 16 & 0x8000) as u16 | exp << 10 | (seed & 0x3FF) as u16
    };
    let exact = |a: u16, b: u16, c: u16| f16_scaled(a) * f16_scaled(b) + (f16_scaled(c) << 24);
    // The f32 FMad: the product is exact in f32, the sum rounds to f32.
    let twice = |a: u16, b: u16, c: u16| {
        let f = |h: u16| f16_scaled(h) as f32 / (1u32 << 24) as f32;
        let s = f(a) * f(b) + f(c);
        (s as f64 * 2f64.powi(48)) as i128
    };
    let (mut odd, mut plain) = (Vec::new(), Vec::new());
    while odd.len() < 24 || plain.len() < 8 {
        let (a, b, c) = (next(8, 20), next(8, 20), next(2, 24));
        let x = exact(a, b, c);
        if x == 0 || x.unsigned_abs() >> 48 > 30_000 {
            continue;
        }
        let differs = [false, true]
            .iter()
            .any(|&z| f16_round_scaled(x, z) != f16_round_scaled(twice(a, b, c), z));
        if differs && odd.len() < 24 {
            odd.push([a, b, c]);
        } else if !differs && plain.len() < 8 {
            plain.push([a, b, c]);
        }
    }
    let all: Vec<[u16; 3]> = odd.iter().chain(&plain).copied().collect();
    let cases: Vec<[u32; 4]> = all.iter().map(|&[a, b, c]| [a.into(), b.into(), c.into(), 0]).collect();
    // v_fma_f16 v0, v1, v2, v3 (v0 = 0 on entry: the high half stays 0).
    let fma = vop3(0x34B, 0, vgpr(1), vgpr(2), vgpr(3));
    let setreg = [0xBA80_0881u32, 3];
    let build = |once: bool, body: &[u32]| {
        super::lower::f16_round::FORCED.set(true);
        super::lower::fma16::FORCED.set(once);
        let s = build_valu_cs(body);
        super::lower::fma16::FORCED.set(false);
        super::lower::f16_round::FORCED.set(false);
        s
    };
    for (zero, body) in [(false, fma.to_vec()), (true, [&setreg[..], &fma[..]].concat())] {
        for once in [true, false] {
            let shader = build(once, &body);
            run_cases(&shader, &cases, |backend, i, _, got| {
                let [a, b, c] = all[i];
                let x = if once { exact(a, b, c) } else { twice(a, b, c) };
                let want = u32::from(f16_round_scaled(x, zero));
                assert_eq!(
                    got, want,
                    "{backend}: fma({a:#06x}, {b:#06x}, {c:#06x}) toward zero {zero}, once {once}"
                );
            });
        }
    }
    // v_pk_fma_f16 v0, v1, v2, v3 (op_sel_hi on every source): (a, b) * (b, a) + (c, c). Its f16 conversion is the host's, to nearest or toward zero:
    // every case must round one way, exactly.
    let pair = |lo: u16, hi: u16| u32::from(lo) | u32::from(hi) << 16;
    let mut pk = vop3p(0x0E, 0, vgpr(1), vgpr(2), vgpr(3));
    pk[0] |= 1 << 14;
    let pk_cases: Vec<[u32; 4]> =
        all.iter().map(|&[a, b, c]| [pair(a, b), pair(b, a), pair(c, c), 0]).collect();
    let shader = build(true, &pk);
    let mut ways: std::collections::HashMap<String, [bool; 2]> = Default::default();
    run_cases(&shader, &pk_cases, |backend, i, _, got| {
        let [a, b, c] = all[i];
        let way = ways.entry(backend.to_string()).or_insert([true; 2]);
        for (z, ok) in way.iter_mut().enumerate() {
            let r = f16_round_scaled(exact(a, b, c), z == 1);
            *ok &= got == u32::from(r) * 0x1_0001;
        }
    });
    for (backend, way) in ways {
        assert!(way[0] || way[1], "{backend}: v_pk_fma_f16 is not the exact sum rounded either way");
    }
}

/// `VICTORY_SELECT_ARMS=1`: selects on one lane condition read through arithmetic by an arm of
/// another select on it give that arm, and the program stores the same bits on WARP and the
/// hardware as without the pass, for ordinary values, zeros of both signs, infinities and NaNs.
#[test]
fn selects_read_by_an_arm_of_their_condition_store_the_same() {
    let body = [
        // v_cmp_lt_f32_e64 s20, v1, v2
        &vop3(0x001, 20, vgpr(1), vgpr(2), 0)[..],
        // v_cndmask_b32_e64 v5, v3, v4, s20: s20 ? v4 : v3
        &vop3(0x101, 5, vgpr(3), vgpr(4), sgpr(20)),
        // v_add_f32 v6, v5, v1; v_cndmask_b32_e64 v0, v2, v6, s20: s20 ? v4 + v1 : v2
        &[vop2(0x03, 6, vgpr(5), 1)],
        &vop3(0x101, 0, vgpr(2), vgpr(6), sgpr(20)),
        // v_mul_f32 v7, v5, v5; v_cndmask_b32_e64 v7, v7, v3, s20: s20 ? v3 : v3 * v3
        &[vop2(0x08, 7, vgpr(5), 5)],
        &vop3(0x101, 7, vgpr(7), vgpr(3), sgpr(20)),
        // v_add_f32 v0, v0, v7
        &[vop2(0x03, 0, vgpr(0), 7)],
    ]
    .concat();
    let build = |on: bool| {
        super::bitcode::opt::arms::FORCED.set(on);
        let s = build_valu_cs(&body);
        super::bitcode::opt::arms::FORCED.set(false);
        s
    };
    let (off, on) = (build(false), build(true));
    // (the inner select goes; its register read as a float is made again of each arm)
    assert_ne!(on.dxil, off.dxil, "the pass changed nothing");
    let f = f32::to_bits;
    let (nan, inf) = (f32::NAN.to_bits(), f32::INFINITY.to_bits());
    let mut cases = Vec::new();
    for a in [f(1.0), f(-2.5), f(0.0), f(-0.0), inf, nan] {
        for b in [f(2.0), f(-3.0), f(0.0), nan] {
            cases.push([a, b, f(1.5), f(-0.75)]);
            cases.push([a, b, f(-0.0), inf]);
        }
    }
    let mut want = std::collections::HashMap::new();
    run_cases(&off, &cases, |backend, i, _, got| {
        want.insert((backend.to_string(), i), got);
    });
    // A backend that gave no device to one of the two runs has nothing to compare.
    let mut on_ran = std::collections::BTreeSet::new();
    run_cases(&on, &cases, |backend, i, c, got| {
        on_ran.insert(backend.to_string());
        if !want.contains_key(&(backend.to_string(), 0)) {
            return;
        }
        assert_eq!(Some(&got), want.get(&(backend.to_string(), i)), "{backend}: case {c:08x?}");
    });
    let off_ran: std::collections::BTreeSet<String> = want.into_keys().map(|(b, _)| b).collect();
    for backend in off_ran.symmetric_difference(&on_ran) {
        eprintln!("{backend}: no device for one of the two runs; not compared");
    }
    assert!(
        off_ran.intersection(&on_ran).next().is_some(),
        "no backend ran both with and without the pass"
    );
}
