//! (`VICTORY_HEAP_TYPED_BUFFERS=1`) Typed buffer loads by title address against the descriptor
//! path, on WARP.

use super::host::{Host, Stride, View};
use super::{HostShader, RootType};
use crate::native::{NativeProgram, ResourceType};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;

const S_ENDPGM: u32 = 0xBF81_0000;

fn translate_with(native: &NativeProgram, hba: bool, typed: bool) -> HostShader {
    let was_hba = super::lower::buffer_address::FORCED.replace(Some(hba));
    let was_typed = super::lower::typed_address::FORCED.replace(Some(typed));
    let shader = super::descriptor_tests::translate(native);
    super::lower::buffer_address::FORCED.set(was_hba);
    super::lower::typed_address::FORCED.set(was_typed);
    shader
}

/// Element `s0` of the typed buffer SRV at dword 0 of the table (`buffer_load_format_xyzw ...
/// idxen`), its four channels stored to the raw UAV at dword 8.
fn typed_program() -> NativeProgram {
    let mut program = super::descriptor_tests::native_of(&[], 4, 0);
    let words = [
        0xBE85_0380, // s_mov_b32 s5, 0
        0xF408_0202,
        0xFA00_0000, // s_load_dwordx4 s[8:11], s[4:5], 0
        0xF408_0402,
        0xFA00_0020, // s_load_dwordx4 s[16:19], s[4:5], 0x20
        0x7E00_0200, // v_mov_b32 v0, s0
        0xE00C_2000,
        0x8002_0100, // buffer_load_format_xyzw v[1:4], v0, s[8:11], 0 idxen
        0xE078_0000,
        0x8004_0100, // buffer_store_dwordx4 v[1:4], off, s[16:19], 0
        S_ENDPGM,
    ];
    program.code = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    program.used[0].kind = ResourceType::Srv;
    program
}

/// The four channels at byte `s1` of the buffer at dword 0 of the table in GFX10 format
/// `format` (`tbuffer_load_format_xyzw ... offen`), stored to the raw UAV at dword 8.
fn tbuffer_program(format: u32) -> NativeProgram {
    let mut program = super::descriptor_tests::native_of(&[], 4, 1);
    let words = [
        0xBE85_0380, // s_mov_b32 s5, 0
        0xF408_0202,
        0xFA00_0000, // s_load_dwordx4 s[8:11], s[4:5], 0
        0xF408_0402,
        0xFA00_0020, // s_load_dwordx4 s[16:19], s[4:5], 0x20
        0x7E00_0201, // v_mov_b32 v0, s1
        0xE800_0000 | format << 19 | 3 << 16 | 1 << 12,
        0x8002_0100, // tbuffer_load_format_xyzw v[1:4], v0, s[8:11], format, 0 offen
        0xE078_0000,
        0x8004_0100, // buffer_store_dwordx4 v[1:4], off, s[16:19], 0
        S_ENDPGM,
    ];
    program.code = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    program.used[0].kind = ResourceType::Srv;
    program
}

/// Sixteen dwords of edge values: unorm 0 / 0x7F / 0x80 / 0xFF bytes, halves 1 / -1 / max /
/// denormal, floats 1 / -0.5 / pi / 0, packed fields at their ends.
const DATA: [u32; 16] = [
    0x80FF_7F00,
    0x3C00_BC00,
    0x7BFF_0001,
    0xFFFF_8000,
    0x3F80_0000,
    0xBF00_0000,
    0x4049_0FDB,
    0x0000_0000,
    0x1234_5678,
    0x9ABC_DEF0,
    0xC000_03FF,
    0x7F7F_FFFF,
    0x0000_FFFF,
    0xC000_0000,
    0x55AA_55AA,
    0x0102_0304,
];

fn close(a: u32, b: u32, tol: f32) -> bool {
    let (x, y) = (f32::from_bits(a), f32::from_bits(b));
    a == b || (x.is_nan() && y.is_nan()) || (x - y).abs() <= tol * y.abs().max(1.0)
}

#[test]
fn typed_buffer_loads_read_the_same_values_by_address_and_zero_out_of_bounds_on_warp() {
    use super::shader::{BUFFER_RANGE_DIRECT, SLOT_BUFFER_RANGES, USER_TABLE_SLOT};
    use windows::Win32::Graphics::Dxgi::Common::*;
    let program = typed_program();
    let plain = translate_with(&program, false, false);
    let by_address = translate_with(&program, true, true);
    assert!(!plain.root_srvs.contains(&SLOT_BUFFER_RANGES));
    assert!(by_address.root_srvs.contains(&SLOT_BUFFER_RANGES));
    assert_eq!(by_address.table_address_srvs, vec![(1, 0)]);
    assert_eq!(by_address.table_address_places, vec![(1, 0)]);
    // HBA alone keeps the descriptor
    let hba_only = translate_with(&program, true, false);
    assert!(hba_only.table_address_srvs.is_empty());

    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Ok(host) = Host::new(true) else {
        eprintln!("no SM 6.6 warp device; skipped");
        return;
    };
    let mut copy = vec![0xDEAD_BEEFu32; 64];
    copy[8..24].copy_from_slice(&DATA);
    // (format, bytes, tolerance; None: integers, checked against the host's own decode)
    let float_like: &[(DXGI_FORMAT, u32, f32)] = &[
        (DXGI_FORMAT_R32G32B32A32_FLOAT, 16, 0.0),
        (DXGI_FORMAT_R32G32B32_FLOAT, 12, 0.0),
        (DXGI_FORMAT_R32G32_FLOAT, 8, 0.0),
        (DXGI_FORMAT_R32_FLOAT, 4, 0.0),
        (DXGI_FORMAT_R16G16B16A16_FLOAT, 8, 0.0),
        (DXGI_FORMAT_R16G16B16A16_UNORM, 8, 1e-6),
        (DXGI_FORMAT_R16G16B16A16_SNORM, 8, 1e-6),
        (DXGI_FORMAT_R16G16_FLOAT, 4, 0.0),
        (DXGI_FORMAT_R16G16_UNORM, 4, 1e-6),
        (DXGI_FORMAT_R16G16_SNORM, 4, 1e-6),
        (DXGI_FORMAT_R16_FLOAT, 2, 0.0),
        (DXGI_FORMAT_R16_UNORM, 2, 1e-6),
        (DXGI_FORMAT_R8G8B8A8_UNORM, 4, 1e-6),
        (DXGI_FORMAT_R8G8B8A8_SNORM, 4, 1e-6),
        (DXGI_FORMAT_B8G8R8A8_UNORM, 4, 1e-6),
        (DXGI_FORMAT_R8G8_UNORM, 2, 1e-6),
        (DXGI_FORMAT_R8G8_SNORM, 2, 1e-6),
        (DXGI_FORMAT_R8_UNORM, 1, 1e-6),
        (DXGI_FORMAT_R8_SNORM, 1, 1e-6),
        (DXGI_FORMAT_R16_SNORM, 2, 1e-6),
        (DXGI_FORMAT_R16G16B16A16_UINT, 8, 0.0),
        (DXGI_FORMAT_R10G10B10A2_UNORM, 4, 1e-6),
        (DXGI_FORMAT_R11G11B10_FLOAT, 4, 0.0),
    ];
    let run = |shader: &HostShader, views: &[View], ranges: &[u32], s0: u32| {
        let words = move |root: RootType, dword: u32| match (root, dword) {
            (RootType::Constants, 0) => Some(s0),
            (RootType::Other(USER_TABLE_SLOT), 0) => Some(4),
            _ => None,
        };
        super::descriptor_tests::run_by_address_with(
            &host,
            "warp",
            shader,
            views,
            ranges,
            &vec![0u32; 16],
            &words,
            4,
        )
    };
    let entry = |format: DXGI_FORMAT, bytes: u32| {
        let mut ranges = vec![0u32; 4 * 8];
        let code = super::lower::typed_address::code(format.0 as u32);
        assert_ne!(code, 0, "{format:?} has a code");
        ranges[16..20].copy_from_slice(&[0x20, BUFFER_RANGE_DIRECT | 1, 64, bytes | code]);
        ranges
    };
    for &(format, bytes, tol) in float_like {
        let views = [
            View::Buffer {
                data: &DATA,
                stride: Stride::Format(format, bytes),
            },
            View::RawUav(8),
            View::RawUavData(&copy),
        ];
        let ranges = entry(format, bytes);
        let n = 64 / bytes;
        for e in 0..n {
            let want = run(&plain, &views, &ranges, e);
            let got = run(&by_address, &views, &ranges, e);
            for k in 0..4 {
                assert!(
                    close(got[k], want[k], tol),
                    "{format:?} element {e} channel {k}: by address {:#x} ({}), descriptor {:#x} ({})",
                    got[k],
                    f32::from_bits(got[k]),
                    want[k],
                    f32::from_bits(want[k])
                );
            }
        }
        for e in [n, n + 1, 1 << 20] {
            assert_eq!(
                run(&by_address, &views, &ranges, e),
                [0; 4],
                "{format:?} element {e} out of bounds"
            );
        }
    }
    // Integers: against the bits.
    let ints: &[(DXGI_FORMAT, u32, fn(&[u8], u32) -> [u32; 4])] = &[
        (DXGI_FORMAT_R32G32B32A32_UINT, 16, |b, e| {
            let w = |k: u32| {
                u32::from_le_bytes(b[(e * 16 + 4 * k) as usize..][..4].try_into().unwrap())
            };
            [w(0), w(1), w(2), w(3)]
        }),
        (DXGI_FORMAT_R32_SINT, 4, |b, e| {
            [
                u32::from_le_bytes(b[(e * 4) as usize..][..4].try_into().unwrap()),
                0,
                0,
                1,
            ]
        }),
        (DXGI_FORMAT_R16G16_SINT, 4, |b, e| {
            let h = |k: u32| {
                i16::from_le_bytes(b[(e * 4 + 2 * k) as usize..][..2].try_into().unwrap()) as i32
                    as u32
            };
            [h(0), h(1), 0, 1]
        }),
        (DXGI_FORMAT_R8G8B8A8_UINT, 4, |b, e| {
            let x = |k: u32| u32::from(b[(e * 4 + k) as usize]);
            [x(0), x(1), x(2), x(3)]
        }),
        (DXGI_FORMAT_R8_SINT, 1, |b, e| {
            [b[e as usize] as i8 as i32 as u32, 0, 0, 1]
        }),
        (DXGI_FORMAT_R10G10B10A2_UINT, 4, |b, e| {
            let w = u32::from_le_bytes(b[(e * 4) as usize..][..4].try_into().unwrap());
            [w & 0x3FF, w >> 10 & 0x3FF, w >> 20 & 0x3FF, w >> 30]
        }),
    ];
    let bytes_of: Vec<u8> = DATA.iter().flat_map(|w| w.to_le_bytes()).collect();
    for &(format, bytes, want) in ints {
        let views = [
            View::Buffer {
                data: &DATA,
                stride: Stride::Format(format, bytes),
            },
            View::RawUav(8),
            View::RawUavData(&copy),
        ];
        let ranges = entry(format, bytes);
        let n = 64 / bytes;
        for e in 0..n {
            assert_eq!(
                run(&by_address, &views, &ranges, e),
                want(&bytes_of, e),
                "{format:?} element {e}"
            );
        }
        assert_eq!(
            run(&by_address, &views, &ranges, n),
            [0; 4],
            "{format:?} out of bounds"
        );
    }
    // sRGB (the host refuses sRGB buffer views, WARP removes the device on one): against the
    // sRGB curve.
    let decode = |b: u8| {
        let x = f32::from(b) / 255.0;
        if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
    };
    for (format, bgra) in [(DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, false), (DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, true)] {
        let views = [
            View::Buffer {
                data: &DATA,
                stride: Stride::Format(DXGI_FORMAT_R8G8B8A8_UNORM, 4),
            },
            View::RawUav(8),
            View::RawUavData(&copy),
        ];
        let ranges = entry(format, 4);
        for e in 0..16u32 {
            let b = &bytes_of[(e * 4) as usize..][..4];
            let mut want = [decode(b[0]), decode(b[1]), decode(b[2]), f32::from(b[3]) / 255.0];
            if bgra {
                want.swap(0, 2);
            }
            let got = run(&by_address, &views, &ranges, e);
            for k in 0..4 {
                let g = f32::from_bits(got[k]);
                assert!((g - want[k]).abs() <= 1e-5 + 1e-3 * want[k], "{format:?} element {e} channel {k}: {g} vs {}", want[k]);
            }
        }
    }
    // A8 (no typed buffer view of it on WARP): alpha from the byte.
    let views = [
        View::Buffer {
            data: &DATA,
            stride: Stride::Format(DXGI_FORMAT_R8_UNORM, 1),
        },
        View::RawUav(8),
        View::RawUavData(&copy),
    ];
    let ranges = entry(DXGI_FORMAT_A8_UNORM, 1);
    for e in 0..64u32 {
        let want = f32::from(bytes_of[e as usize]) / 255.0;
        let got = run(&by_address, &views, &ranges, e);
        assert_eq!(got[..3], [0, 0, 0], "A8 element {e}");
        assert!((f32::from_bits(got[3]) - want).abs() <= 1e-6, "A8 element {e}");
    }
    assert_eq!(run(&by_address, &views, &ranges, 64), [0; 4], "A8 out of bounds");
    // A view whose format has no code reads 0.
    let mut ranges = vec![0u32; 4 * 8];
    ranges[16..20].copy_from_slice(&[0x20, BUFFER_RANGE_DIRECT | 1, 64, 4]);
    let views = [
        View::Buffer {
            data: &DATA,
            stride: Stride::Format(DXGI_FORMAT_R32_FLOAT, 4),
        },
        View::RawUav(8),
        View::RawUavData(&copy),
    ];
    assert_eq!(run(&by_address, &views, &ranges, 0), [0; 4], "no code");
}

#[test]
fn tbuffer_loads_read_the_same_values_by_address_on_warp() {
    use super::shader::{BUFFER_RANGE_DIRECT, USER_TABLE_SLOT};
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Ok(host) = Host::new(true) else {
        eprintln!("no SM 6.6 warp device; skipped");
        return;
    };
    let mut copy = vec![0xDEAD_BEEFu32; 64];
    copy[8..24].copy_from_slice(&DATA);
    let mut ranges = vec![0u32; 4 * 8];
    ranges[16..20].copy_from_slice(&[0x20, BUFFER_RANGE_DIRECT | 1, 64, 1]);
    let views = [
        View::Buffer {
            data: &DATA,
            stride: Stride::Raw,
        },
        View::RawUav(8),
        View::RawUavData(&copy),
    ];
    // The corpus's tbuffer formats (16_16_SNORM, 2_10_10_10_UNORM, 8_8_8_8_UNORM, 8_8_8_8_UINT,
    // 16_16_16_16_UINT) and 32x4 float, 16x4 float, 8x4 snorm, 10_11_11 float.
    for format in [24u32, 50, 56, 60, 69, 77, 71, 57, 36] {
        let program = tbuffer_program(format);
        let plain = translate_with(&program, false, false);
        let by_address = translate_with(&program, true, true);
        assert_eq!(
            by_address.table_address_srvs,
            vec![(1, 0)],
            "format {format}"
        );
        let run = |shader: &HostShader, s1: u32| {
            let words = move |root: RootType, dword: u32| match (root, dword) {
                (RootType::Constants, 1) => Some(s1),
                (RootType::Other(USER_TABLE_SLOT), 0) => Some(4),
                _ => None,
            };
            super::descriptor_tests::run_by_address_with(
                &host,
                "warp",
                shader,
                &views,
                &ranges,
                &vec![0u32; 16],
                &words,
                4,
            )
        };
        for off in [0u32, 4, 16, 32, 48] {
            let (want, got) = (run(&plain, off), run(&by_address, off));
            for k in 0..4 {
                assert!(
                    close(got[k], want[k], 0.0),
                    "format {format} byte {off} channel {k}: {got:x?} vs {want:x?}"
                );
            }
        }
    }
}

#[test]
fn the_format_codes_cover_the_typed_buffer_formats() {
    use super::lower::typed_address::code;
    // every code is valid, distinct per meaning, and unknown formats have none
    for f in [2u32, 10, 11, 13, 24, 26, 28, 29, 41, 54, 61, 65, 87, 91] {
        assert!(code(f) >> 31 == 1, "format {f}");
        assert_eq!(
            code(f) & 0xFFFF,
            0,
            "format {f} leaves the stride bits alone"
        );
    }
    for f in [0u32, 1, 5, 9, 19, 20, 27, 39, 40, 45, 67, 88, 98, 255] {
        assert_eq!(code(f), 0, "format {f}");
    }
    let _ = DXGI_FORMAT(0);
}
