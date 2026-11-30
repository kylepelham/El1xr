use super::*;
use victory_formats::texture::{Dimension, Swizzle, Texture, TextureDesc};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

#[test]
fn the_switch_is_live() {
    victory_core::settings::check_live("VICTORY_STAGING_ZERO_SKIP", "1", on, false, true);
}

fn warp() -> Option<ID3D12Device> {
    let adapter = crate::host::warp_adapter().ok()?;
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: plain device creation.
    unsafe { crate::no_card::D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).ok()? };
    device
}

/// A staged texture as `build_staging_untimed` lays it out.
struct Staged {
    layout: victory_formats::texture::Layout,
    footprints: Vec<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>,
    rows: Vec<u32>,
    row_bytes: Vec<u64>,
    total: u64,
    mips: u32,
    tiled: Vec<u8>,
}

impl Staged {
    fn part(&self, i: usize) -> (u32, u32) {
        (i as u32 % self.mips, i as u32 / self.mips)
    }

    fn covered(&self) -> bool {
        covered(
            &self.layout,
            &self.footprints,
            &self.rows,
            &self.row_bytes,
            |i| self.part(i),
        )
    }

    /// Detiles every part into `buffer` as `Staging::detile` does (levels
    /// not in `held` as zeros).
    fn detile(&self, buffer: &mut [u8], held: u32) {
        for (i, (footprint, &rows)) in self.footprints.iter().zip(&self.rows).enumerate() {
            let (mip, slice) = self.part(i);
            let f = footprint.Footprint;
            let pitch = f.RowPitch as usize;
            // As `Staging::detile`: up to the buffer's end.
            let len = super::super::slice_len::subresource_len(
                footprint.Offset as usize,
                pitch,
                rows as usize,
                f.Depth as usize,
                buffer.len(),
            );
            let linear = &mut buffer[footprint.Offset as usize..][..len];
            if held & (1 << mip) == 0 {
                linear.fill(0);
                continue;
            }
            self.layout
                .detile(
                    &self.tiled,
                    mip,
                    slice,
                    linear,
                    pitch,
                    pitch * rows as usize,
                )
                .unwrap_or_else(|e| panic!("{e:?} {:?} mip {mip} slice {slice}", self.layout.desc));
        }
    }

    /// The bytes a `CopyTextureRegion` of every part reads from `buffer`
    /// (row bytes of every row of every depth slice).
    fn copied(&self, buffer: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for (i, footprint) in self.footprints.iter().enumerate() {
            let f = footprint.Footprint;
            let pitch = f.RowPitch as usize;
            for z in 0..f.Depth as usize {
                for y in 0..self.rows[i] as usize {
                    let at = footprint.Offset as usize + (z * self.rows[i] as usize + y) * pitch;
                    out.extend_from_slice(&buffer[at..at + self.row_bytes[i] as usize]);
                }
            }
        }
        out
    }
}

fn staged(
    device: &ID3D12Device,
    dimension: Dimension,
    size: [u32; 3],
    mips: u32,
    format: DXGI_FORMAT,
    swizzle: Swizzle,
) -> Staged {
    let texture = Texture::new(&TextureDesc {
        dimension,
        width: size[0],
        height: size[1],
        depth_or_array: size[2],
        mips,
        format: format.0 as u32,
        samples: 1,
        swizzle,
    })
    .unwrap();
    let layout = texture.planes[0].layout.clone();
    let three_d = dimension == Dimension::Tex3d;
    let desc = D3D12_RESOURCE_DESC {
        Dimension: if three_d {
            D3D12_RESOURCE_DIMENSION_TEXTURE3D
        } else {
            D3D12_RESOURCE_DIMENSION_TEXTURE2D
        },
        Width: u64::from(size[0]),
        Height: size[1],
        DepthOrArraySize: size[2] as u16,
        MipLevels: mips as u16,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        ..Default::default()
    };
    let count = if three_d { mips } else { mips * size[2] } as usize;
    let mut footprints = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); count];
    let mut rows = vec![0u32; count];
    let mut row_bytes = vec![0u64; count];
    let mut total = 0u64;
    // SAFETY: outputs for `count` subresources.
    unsafe {
        device.GetCopyableFootprints(
            &desc,
            0,
            count as u32,
            0,
            Some(footprints.as_mut_ptr()),
            Some(rows.as_mut_ptr()),
            Some(row_bytes.as_mut_ptr()),
            Some(&mut total),
        );
    }
    let mut seed = 0x9E37_79B9_7F4A_7C15u64 ^ u64::from(size[0] * 31 + size[1]);
    let tiled = (0..layout.size)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 24) as u8
        })
        .collect();
    Staged {
        layout,
        footprints,
        rows,
        row_bytes,
        total,
        mips,
        tiled,
    }
}

fn cases(device: &ID3D12Device) -> Vec<Staged> {
    use Dimension::{Tex2d, Tex3d};
    vec![
        staged(
            device,
            Tex2d,
            [1024, 1024, 1],
            11,
            DXGI_FORMAT_BC7_UNORM,
            Swizzle::SW_64KB_S,
        ),
        staged(
            device,
            Tex2d,
            [512, 256, 1],
            10,
            DXGI_FORMAT_BC1_UNORM,
            Swizzle::SW_64KB_S,
        ),
        staged(
            device,
            Tex2d,
            [100, 60, 1],
            7,
            DXGI_FORMAT_BC5_UNORM,
            Swizzle::SW_4KB_S,
        ),
        staged(
            device,
            Tex2d,
            [129, 65, 1],
            8,
            DXGI_FORMAT_R8G8B8A8_UNORM,
            Swizzle::SW_4KB_S,
        ),
        staged(
            device,
            Tex2d,
            [77, 33, 1],
            7,
            DXGI_FORMAT_R16_UNORM,
            Swizzle::SW_4KB_D,
        ),
        staged(
            device,
            Tex2d,
            [61, 3, 1],
            6,
            DXGI_FORMAT_R8_UNORM,
            Swizzle::LINEAR,
        ),
        staged(
            device,
            Tex2d,
            [128, 128, 6],
            8,
            DXGI_FORMAT_BC1_UNORM,
            Swizzle::SW_4KB_S,
        ),
        staged(
            device,
            Tex3d,
            [64, 32, 16],
            7,
            DXGI_FORMAT_R8G8B8A8_UNORM,
            Swizzle::SW_4KB_S,
        ),
        staged(
            device,
            Tex3d,
            [33, 20, 40],
            6,
            DXGI_FORMAT_R16_UNORM,
            Swizzle::SW_64KB_S,
        ),
    ]
}

/// The promise: a buffer full of another texture's bytes, detiled whole,
/// gives every copy the bytes a zeroed one does, for every case `covered`
/// passes, with all levels held and with some left to zeros.
#[test]
fn warp_a_dirty_buffer_detiled_whole_copies_as_a_zeroed_one() {
    let Some(device) = warp() else { return };
    for s in cases(&device) {
        assert!(s.covered(), "{:?}", s.layout.desc);
        for held in [u32::MAX, u32::MAX << 2] {
            let mut zeroed = vec![0u8; s.total as usize];
            let mut dirty = vec![0xA5u8; s.total as usize];
            s.detile(&mut zeroed, held);
            s.detile(&mut dirty, held);
            assert!(
                s.copied(&zeroed) == s.copied(&dirty),
                "{:?} held {held:#x}",
                s.layout.desc
            );
        }
    }
}

/// Broken on purpose: a copy that reads past what the detiling writes (one
/// row more, or one byte more of a row, than the level has) is refused by
/// `covered`, and the byte check above sees the old bytes come through.
#[test]
fn warp_a_copy_reading_past_the_detiling_is_caught() {
    let Some(device) = warp() else { return };
    let mut cases = cases(&device);
    let s = &mut cases[3];
    let mut zeroed = vec![0u8; s.total as usize];
    let mut dirty = vec![0xA5u8; s.total as usize];
    s.detile(&mut zeroed, u32::MAX);
    s.detile(&mut dirty, u32::MAX);
    // The level-0 copy reads one row more than the level has.
    s.rows[0] += 1;
    assert!(!s.covered());
    assert!(
        s.copied(&zeroed) != s.copied(&dirty),
        "the byte check must see the dirty row"
    );
    s.rows[0] -= 1;
    // One byte more of every row.
    s.row_bytes[0] += 1;
    assert!(!s.covered());
    assert!(s.copied(&zeroed) != s.copied(&dirty));
    s.row_bytes[0] -= 1;
    assert!(s.covered());
    // Mismatched lists are never covered.
    s.rows.pop();
    assert!(!s.covered());
}

/// A marked buffer through its life: what a copy reads is what it read
/// with the buffer zeroed when taken, whatever came first.
#[test]
fn the_mark_gives_copies_the_bytes_of_a_zeroed_buffer() {
    // (a) An upload before anything was detiled: zeros.
    let mut dirty = vec![0xA5u8; 4096];
    let mark = Mark::new(true);
    // SAFETY: a buffer of our own.
    unsafe { mark.before_upload(dirty.as_mut_ptr(), dirty.len()) };
    assert!(dirty.iter().all(|&b| b == 0) && !mark.is_set());
    // (b) A refused detiling at 1024 (it wrote parts before 1024): the rest is zeros.
    let mut dirty = vec![0xA5u8; 4096];
    dirty[..1024].fill(7);
    let mark = Mark::new(true);
    // SAFETY: as above.
    unsafe { mark.detiled(dirty.as_mut_ptr(), dirty.len(), Some(1024)) };
    assert!(dirty[..1024].iter().all(|&b| b == 7));
    assert!(dirty[1024..].iter().all(|&b| b == 0));
    assert!(!mark.is_set());
    // (c) A whole detiling: nothing zeroed, the mark goes; a later upload leaves it.
    let mut whole = vec![3u8; 4096];
    let mark = Mark::new(true);
    // SAFETY: as above.
    unsafe {
        mark.detiled(whole.as_mut_ptr(), whole.len(), None);
        mark.before_upload(whole.as_mut_ptr(), whole.len());
    }
    assert!(whole.iter().all(|&b| b == 3));
    // (d) Unmarked (zeroed when taken, or the switch off): never touched.
    let mark = Mark::new(false);
    // SAFETY: as above.
    unsafe {
        mark.detiled(whole.as_mut_ptr(), whole.len(), Some(0));
        mark.before_upload(whole.as_mut_ptr(), whole.len());
    }
    assert!(whole.iter().all(|&b| b == 3));
}

#[test]
fn line_is_per_frame_and_silent_without_takes() {
    assert_eq!(line([0; SLOTS], 10.0, true), None);
    let text = line(
        [100 << 20, 50_000_000, 10 << 20, 1_000_000, 300 << 20, 4],
        10.0,
        true,
    )
    .unwrap();
    assert!(
        text.contains("ZERO_SKIP=1): 10.00 MB zeroed when taken in 5.000 ms"),
        "{text}"
    );
    assert!(text.contains("30.00 MB not zeroed"), "{text}");
    assert!(
        text.contains("1.00 MB zeroed later in 0.100 ms (4 buffers"),
        "{text}"
    );
}

/// Microbenchmark (`--ignored --nocapture`): the CPU time to take and fill
/// staging buffers of a streaming burst, zeroed when taken (switch off)
/// against left as they are (on), into upload memory on WARP (write
/// combined as on the card's upload heap).
#[test]
#[ignore]
fn bench_staging_take_and_detile() {
    let Some(device) = warp() else { return };
    let s = staged(
        &device,
        Dimension::Tex2d,
        [1024, 1024, 1],
        11,
        DXGI_FORMAT_BC7_UNORM,
        Swizzle::SW_64KB_S,
    );
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_UPLOAD,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: s.total,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut buffer: Option<ID3D12Resource> = None;
    // SAFETY: plain buffer creation and mapping.
    let data = unsafe {
        device
            .CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_GENERIC_READ,
                None,
                &mut buffer,
            )
            .unwrap();
        let mut data = std::ptr::null_mut();
        buffer
            .as_ref()
            .unwrap()
            .Map(0, None, Some(&mut data))
            .unwrap();
        data.cast::<u8>()
    };
    // SAFETY: the mapping of `total` bytes, ours alone.
    let mapped = unsafe { std::slice::from_raw_parts_mut(data, s.total as usize) };
    const ROUNDS: usize = 400;
    // The detiling is the same work in both arms (and slow in a test
    // build): timed apart from the take, which is what the switch changes.
    for lazy in [false, true, false, true, false, true] {
        let (mut take, mut fill) = (0f64, 0f64);
        for _ in 0..ROUNDS {
            let began = std::time::Instant::now();
            let mark = Mark::new(lazy);
            if lazy {
                skipped(s.total);
            } else {
                // SAFETY: as above.
                unsafe { zero(data, s.total as usize, false) };
            }
            take += began.elapsed().as_secs_f64();
            let began = std::time::Instant::now();
            s.detile(mapped, u32::MAX);
            // SAFETY: as above.
            unsafe { mark.detiled(data, s.total as usize, None) };
            fill += began.elapsed().as_secs_f64();
        }
        println!(
            "staging take, 1024x1024 BC7 11 levels ({:.2} MB): {} take {:.1} us, detile {:.0} us per texture",
            s.total as f64 / (1024.0 * 1024.0),
            if lazy { "VICTORY_STAGING_ZERO_SKIP=1" } else { "zeroed when taken (off)" },
            take * 1e6 / ROUNDS as f64,
            fill * 1e6 / ROUNDS as f64,
        );
    }
}
