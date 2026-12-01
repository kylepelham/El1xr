//! The tiling from the mapping writes the bytes the old path wrote.

use victory_formats::texture::{Desc, Dimension, Layout, Pipes, Swizzle};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT, D3D12_SUBRESOURCE_FOOTPRINT,
};

use super::{Fail, Subs, covers, tile};

fn desc(
    width: u32,
    height: u32,
    mips: u32,
    element_bytes: u32,
    block: u32,
    swizzle: Swizzle,
) -> Desc {
    Desc {
        dimension: Dimension::Tex2d,
        width,
        height,
        depth: 1,
        mips,
        element_bytes,
        block,
        samples: 1,
        swizzle,
    }
}

/// Footprints as `GetCopyableFootprints` lays them out: rows of 256-byte pitch, subresources
/// 512 bytes apart.
fn footprints(layout: &Layout) -> (Vec<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>, Vec<u32>, usize) {
    let (mut fps, mut rows, mut at) = (Vec::new(), Vec::new(), 0u64);
    for _slice in 0..layout.slices {
        for m in &layout.mips {
            let pitch = (m.width * layout.desc.element_bytes).next_multiple_of(256);
            at = at.next_multiple_of(512);
            fps.push(D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: at,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                    Width: m.width,
                    Height: m.height,
                    Depth: 1,
                    RowPitch: pitch,
                    ..Default::default()
                },
            });
            rows.push(m.height);
            at += u64::from(pitch) * u64::from(m.height);
        }
    }
    (fps, rows, at as usize)
}

/// Bytes that look random: the same for the same seed.
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

/// The path before: a zeroed buffer, the allocation read into it, every subresource tiled.
fn old_path(subs: &Subs, data: &[u8], title: &[u8]) -> Option<Vec<u8>> {
    let mut tiled = vec![0u8; title.len()];
    tiled.copy_from_slice(title);
    for (i, (footprint, &rows)) in subs.footprints.iter().zip(subs.rows).enumerate() {
        let (mip, slice) = (i as u32 % subs.mips, i as u32 / subs.mips);
        let f = footprint.Footprint;
        let pitch = f.RowPitch as usize;
        let len = pitch * rows as usize * f.Depth as usize;
        let off = footprint.Offset as usize;
        let linear = data.get(off..off.saturating_add(len))?;
        subs.layout
            .tile(&mut tiled, mip, slice, linear, pitch, pitch * rows as usize)
            .ok()?;
    }
    Some(tiled)
}

/// Linear, XOR (64KB_R_X, the ocean's), standard and display modes, block-compressed, with
/// mips and tails, arrays, and allocations the texels cover whole or in part: the bytes are the
/// old path's, with the kept buffer holding stale bytes from before.
#[test]
fn tile_back_matches_the_old_path() {
    let layouts = [
        Layout::new(&desc(256, 256, 1, 4, 1, Swizzle::LINEAR)).unwrap(),
        Layout::new(&desc(100, 37, 1, 8, 1, Swizzle::LINEAR)).unwrap(),
        Layout::for_gpu(
            &desc(256, 256, 1, 4, 1, Swizzle::SW_64KB_R_X),
            Pipes::SERIES_X,
            0,
        )
        .unwrap(),
        Layout::for_gpu(
            &desc(256, 256, 1, 8, 1, Swizzle::SW_64KB_R_X),
            Pipes::SERIES_X,
            5,
        )
        .unwrap(),
        Layout::for_gpu(
            &desc(64, 64, 1, 8, 1, Swizzle::SW_64KB_R_X),
            Pipes::SERIES_X,
            0,
        )
        .unwrap(),
        Layout::new(&desc(128, 128, 8, 4, 1, Swizzle::SW_4KB_D)).unwrap(),
        Layout::new(&desc(128, 128, 1, 4, 1, Swizzle::SW_64KB_S)).unwrap(),
        Layout::new(&desc(256, 256, 9, 8, 4, Swizzle::SW_64KB_S)).unwrap(),
        Layout::new(&Desc {
            depth: 3,
            ..desc(64, 64, 4, 16, 1, Swizzle::SW_4KB_S)
        })
        .unwrap(),
    ];
    let (mut full, mut part) = (0, 0);
    let mut kept = noise(1 << 20, 99);
    for (n, layout) in layouts.iter().enumerate() {
        let (fps, rows, bytes) = footprints(layout);
        let subs = Subs {
            footprints: &fps,
            rows: &rows,
            mips: layout.mips.len() as u32,
            layout,
        };
        let data = noise(bytes, n as u64);
        for extra in [0usize, 4096] {
            let size = layout.size as usize + extra;
            let title = noise(size, 1000 + n as u64);
            let old = old_path(&subs, &data, &title).expect("the old path tiles it");
            let mut read = false;
            tile(&subs, &data, size, &mut kept, |t| {
                read = true;
                t.copy_from_slice(&title);
            })
            .unwrap_or_else(|_| panic!("layout {n} not tiled"));
            assert!(
                old == kept,
                "layout {n} (+{extra} bytes): bytes differ from the old path"
            );
            if extra == 0 && [0, 2, 3].contains(&n) {
                assert!(!read, "layout {n}: an ocean-sized map covers its allocation");
            }
            if read {
                part += 1;
            } else {
                full += 1;
            }
            assert_eq!(
                read,
                !covers(&subs, size),
                "layout {n}: read first exactly when not covered"
            );
            kept.resize(1 << 20, 0x5A);
        }
    }
    assert!(full >= 3, "some layouts are covered whole ({full})");
    assert!(
        part >= layouts.len(),
        "every allocation with bytes past the texels is read first ({part})"
    );
}

/// A read-back shorter than its footprints says is refused, as before.
#[test]
fn a_short_read_back_is_refused() {
    let layout = Layout::new(&desc(256, 256, 1, 4, 1, Swizzle::LINEAR)).unwrap();
    let (fps, rows, bytes) = footprints(&layout);
    let subs = Subs {
        footprints: &fps,
        rows: &rows,
        mips: 1,
        layout: &layout,
    };
    let data = vec![0u8; bytes - 1];
    let mut tiled = Vec::new();
    assert!(matches!(
        tile(&subs, &data, layout.size as usize, &mut tiled, |_| {}),
        Err(Fail::Short)
    ));
}
