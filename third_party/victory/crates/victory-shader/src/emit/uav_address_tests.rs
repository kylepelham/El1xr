//! (`VICTORY_HEAP_UAV_BUFFERS=1`) Stores and atomics through a table buffer UAV by title address
//! against the descriptor path, on WARP.

use super::host::{Host, View};
use super::{HostShader, RootType};
use crate::native::{NativeProgram, ResourceType};

const S_ENDPGM: u32 = 0xBF81_0000;

fn translate_with(native: &NativeProgram, on: bool) -> HostShader {
    let was_hba = super::lower::buffer_address::FORCED.replace(Some(on));
    let was_uav = super::lower::uav_address::FORCED.replace(Some(on));
    let shader = super::descriptor_tests::translate(native);
    super::lower::buffer_address::FORCED.set(was_hba);
    super::lower::uav_address::FORCED.set(was_uav);
    shader
}

/// v0 = s1 (the byte), v1 = s0, v2 = s2, v3 = s3, v4 = s0 ^ ... then `body`, through the raw
/// UAV at dword 0 of the table (s[8:11]) and the output UAV at dword 8 (s[16:19]).
fn uav_program(body: &[u32]) -> NativeProgram {
    let mut program = super::descriptor_tests::native_of(&[], 4, 1);
    let mut words = vec![
        0xBE85_0380, // s_mov_b32 s5, 0
        0xF408_0202,
        0xFA00_0000, // s_load_dwordx4 s[8:11], s[4:5], 0
        0xF408_0402,
        0xFA00_0020, // s_load_dwordx4 s[16:19], s[4:5], 0x20
        0x7E00_0201, // v_mov_b32 v0, s1
        0x7E02_0200, // v_mov_b32 v1, s0
        0x7E04_0202, // v_mov_b32 v2, s2
        0x7E06_0203, // v_mov_b32 v3, s3
        0x7E08_0200, // v_mov_b32 v4, s0
    ];
    words.extend_from_slice(body);
    words.push(S_ENDPGM);
    program.code = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    program.used[0].kind = ResourceType::Uav;
    program
}

/// `op` on the UAV at byte v0 from v[1..], `offen`, `glc` when `back`.
fn mubuf(op: u32, back: bool) -> [u32; 2] {
    [
        0xE000_1000 | op << 18 | u32::from(back) << 14,
        0x8002_0100, // soffset 0, s[8:11], vdata v1, vaddr v0
    ]
}

/// buffer_store_dword v1, off, s[16:19], 0: the atomic's value from before to the output.
const STORE_BACK: [u32; 2] = [0xE070_0000, 0x8004_0100];

const START: [u32; 8] = [
    0x0000_0010,
    0xFFFF_FFF0,
    0x7FFF_FFFF,
    0x8000_0000,
    0x1234_5678,
    0x0F0F_0F0F,
    0,
    0xFFFF_FFFF,
];

struct Run {
    /// The buffer's 8 dwords after the dispatch.
    buffer: Vec<u32>,
    /// The output's first dword.
    back: u32,
}

fn run(host: &Host, shader: &HostShader, by_address: bool, s: [u32; 4]) -> Run {
    use super::shader::{BUFFER_RANGE_DIRECT, USER_TABLE_SLOT};
    // the descriptor path's buffer at heap slot 0, the copy (window 1) at slot 2 with the
    // buffer's bytes at 0x20
    // the output (table dword 8, title slot 5) at 0x40 by address
    let mut copy = vec![0xDEAD_BEEFu32; 32];
    copy[8..16].copy_from_slice(&START);
    copy[16..24].fill(0);
    let views = [
        View::RawUavData(&START),
        View::RawUav(8),
        View::RawUavData(&copy),
    ];
    let mut ranges = vec![0u32; 4 * 8];
    ranges[16..20].copy_from_slice(&[0x20, BUFFER_RANGE_DIRECT | 1, 32, 1]);
    ranges[20..24].copy_from_slice(&[0x40, BUFFER_RANGE_DIRECT | 1, 32, 1]);
    let words = move |root: RootType, dword: u32| match (root, dword) {
        (RootType::Constants, k) if k < 4 => Some(s[k as usize]),
        (RootType::Other(USER_TABLE_SLOT), 0) => Some(4),
        _ => None,
    };
    let out = super::descriptor_tests::run_by_address_all(
        host,
        "warp",
        shader,
        &views,
        &ranges,
        &vec![0u32; 16],
        &words,
    );
    if by_address {
        // the descriptor's buffer untouched, the copy's bytes around the buffer untouched
        assert_eq!(
            out[0], START,
            "the descriptor's buffer is not written by address"
        );
        assert!(
            out[2][..8].iter().chain(&out[2][24..])
                .all(|&w| w == 0xDEAD_BEEF),
            "outside the range"
        );
        Run {
            buffer: out[2][8..16].to_vec(),
            back: out[2][16],
        }
    } else {
        Run {
            buffer: out[0].clone(),
            back: out[1][0],
        }
    }
}

const BYTES: [u32; 8] = [0, 4, 12, 20, 28, 32, 36, 1 << 20];

#[test]
fn table_uav_stores_write_the_same_dwords_by_address_and_drop_out_of_bounds_on_warp() {
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let host = Host::new(true);
    // buffer_store_dword, x2, x3, x4
    for (op, n) in [(28u32, 1), (29, 2), (30, 3), (31, 4)] {
        let program = uav_program(&mubuf(op, false));
        let plain = translate_with(&program, false);
        let by_address = translate_with(&program, true);
        assert!(plain.table_address_srvs.is_empty());
        assert_eq!(
            by_address.table_address_srvs,
            vec![(1, 0)],
            "store x{n} leaves the plan"
        );
        assert_eq!(by_address.table_address_places, vec![(1, 0)]);
        let Ok(host) = host.as_ref() else {
            eprintln!("no SM 6.6 warp device; skipped");
            return;
        };
        for byte in BYTES {
            let s = [0xA1A1_0001, byte, 0xB2B2_0002, 0xC3C3_0003];
            let want = run(host, &plain, false, s);
            let got = run(host, &by_address, true, s);
            assert_eq!(got.buffer, want.buffer, "store x{n} at byte {byte}");
        }
    }
}

#[test]
fn table_uav_atomics_change_and_return_the_same_by_address_on_warp() {
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let host = Host::new(true);
    // the atomics the translator takes: swap, cmpswap, add, smin, umin, smax, umax, and, or, xor
    for (op, name) in [
        (48u32, "swap"),
        (49, "cmpswap"),
        (50, "add"),
        (53, "smin"),
        (54, "umin"),
        (55, "smax"),
        (56, "umax"),
        (57, "and"),
        (58, "or"),
        (59, "xor"),
    ] {
        for back in [true, false] {
            let mut body = mubuf(op, back).to_vec();
            body.extend(STORE_BACK);
            let program = uav_program(&body);
            let plain = translate_with(&program, false);
            let by_address = translate_with(&program, true);
            assert_eq!(by_address.table_address_srvs, vec![(1, 0), (1, 8)], "{name}");
            let Ok(host) = host.as_ref() else {
                eprintln!("no SM 6.6 warp device; skipped");
                return;
            };
            for byte in BYTES {
                for value in [0x8000_0001u32, 0x7FFF_FFFF, 3] {
                    // cmpswap: new = s0, compare = s2 (equal to the dword at byte 4 for one case)
                    let s = [value, byte, 0xFFFF_FFF0, 0];
                    let want = run(host, &plain, false, s);
                    let got = run(host, &by_address, true, s);
                    assert_eq!(
                        got.buffer, want.buffer,
                        "{name} glc={back} byte {byte} value {value:#x}"
                    );
                    assert_eq!(
                        got.back, want.back,
                        "{name} glc={back} byte {byte} value {value:#x}: returned"
                    );
                }
            }
        }
    }
}

#[test]
fn a_table_uav_also_read_through_its_descriptor_stays_in_the_plan() {
    // a byte store keeps the descriptor: the entry stays, the dword store's place is still made
    let mut body = mubuf(28, false).to_vec();
    body.extend(mubuf(24, false)); // buffer_store_byte
    let program = uav_program(&body);
    let shader = translate_with(&program, true);
    assert!(shader.table_address_srvs.is_empty());
    assert_eq!(shader.table_address_places, vec![(1, 0)]);
}
