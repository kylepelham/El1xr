//! (cardbatch #449, perfaudit lever 7) The alias copy R32_UINT ->
//! R9G9B9E5_SHAREDEXP at the game's sizes: the old path (texture -> buffer
//! -> texture, `super::super::alias`) against the direct copy
//! (`VICTORY_ALIAS_DIRECT`, [`super::record`]), bit for bit against the
//! words written, and timed with timestamps. A copy one row off must fail
//! the same check. And whether the card stores `R9G9B9E5_SHAREDEXP` from a
//! shader at all: a compute pass packing it would need that, and would still
//! not keep the bits (a typed store encodes floats, and the title's words
//! hold encodings the encoder never makes, such as a zero with an exponent).
//!
//! On WARP always (small sizes); on the hardware adapter only with
//! `VICTORY_TEST_HW=1` and `--ignored` (a microbenchmark, under the `gpu`
//! lock).

use super::*;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::Interface;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Path {
    /// Texture -> buffer -> texture, as `alias` records it without the switch.
    Buffer,
    /// One `CopyTextureRegion` texture to texture (`VICTORY_ALIAS_DIRECT=1`).
    Direct,
    /// Broken on purpose: the direct copy from one row down.
    RowOff,
}

fn device(hardware: bool) -> Option<ID3D12Device> {
    // SAFETY: plain DXGI and D3D12 queries.
    unsafe {
        crate::test_d3d12_debug::enable();
        let factory: IDXGIFactory6 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
        let adapter: IDXGIAdapter = if hardware {
            factory
                .EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE)
                .ok()?
        } else {
            factory.EnumWarpAdapter().ok()?
        };
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).ok()?;
        device
    }
}

fn committed(
    device: &ID3D12Device,
    heap: D3D12_HEAP_TYPE,
    desc: &D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
) -> ID3D12Resource {
    let mut out: Option<ID3D12Resource> = None;
    // SAFETY: plain resource creation.
    unsafe {
        device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: heap,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                desc,
                state,
                None,
                &mut out,
            )
            .unwrap();
    }
    out.unwrap()
}

fn texture(format: DXGI_FORMAT, width: u32, height: u32) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(width),
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        ..Default::default()
    }
}

fn buffer(bytes: u64) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    }
}

fn at_index(r: &ID3D12Resource) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed pointer the location never releases.
        pResource: unsafe { std::mem::transmute_copy(r) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: 0,
        },
    }
}

fn at_rows(
    r: &ID3D12Resource,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: as above.
        pResource: unsafe { std::mem::transmute_copy(r) },
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: footprint,
        },
    }
}

/// The words of a `width` x `height` texture: every bit pattern class
/// (mantissas, the shared exponent's 31, the top bits), from `seed`.
fn words(width: u32, height: u32, seed: u32) -> Vec<u32> {
    let mut x = seed | 1;
    (0..width * height)
        .map(|i| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            match i % 7 {
                0 => 0xF800_0000 | (x & 0x07FF_FFFF),
                1 => 0xFFFF_FFFF,
                2 => 0,
                _ => x,
            }
        })
        .collect()
}

/// Copies `reps` times by `path` (timed), then reads the target back.
/// Returns the words read and the card's milliseconds per copy.
fn run(device: &ID3D12Device, width: u32, height: u32, path: Path, reps: u32) -> (Vec<u32>, f64) {
    let written = texture(DXGI_FORMAT_R32_UINT, width, height);
    let read = texture(DXGI_FORMAT_R9G9B9E5_SHAREDEXP, width, height);
    let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
    let mut bytes = 0u64;
    // SAFETY: outputs for one subresource.
    unsafe {
        device.GetCopyableFootprints(
            &written,
            0,
            1,
            0,
            Some(&mut footprint),
            None,
            None,
            Some(&mut bytes),
        )
    };
    let pitch = footprint.Footprint.RowPitch as usize;
    let input = words(width, height, width ^ (height << 16));
    let upload = committed(
        device,
        D3D12_HEAP_TYPE_UPLOAD,
        &buffer(bytes),
        D3D12_RESOURCE_STATE_GENERIC_READ,
    );
    let back = committed(
        device,
        D3D12_HEAP_TYPE_READBACK,
        &buffer(bytes),
        D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let between = committed(
        device,
        D3D12_HEAP_TYPE_DEFAULT,
        &buffer(bytes),
        D3D12_RESOURCE_STATE_COMMON,
    );
    let from = committed(
        device,
        D3D12_HEAP_TYPE_DEFAULT,
        &written,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let to = committed(
        device,
        D3D12_HEAP_TYPE_DEFAULT,
        &read,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let stamps = committed(
        device,
        D3D12_HEAP_TYPE_READBACK,
        &buffer(16),
        D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let (common, source, dest, shader) = (
        D3D12_RESOURCE_STATE_COMMON,
        D3D12_RESOURCE_STATE_COPY_SOURCE,
        D3D12_RESOURCE_STATE_COPY_DEST,
        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
    );
    // SAFETY: a test's own device, list and resources; everything is waited
    // for before the read-back buffers are read.
    unsafe {
        let mut data = std::ptr::null_mut();
        upload.Map(0, None, Some(&mut data)).unwrap();
        for row in 0..height as usize {
            let src = &input[row * width as usize..(row + 1) * width as usize];
            std::ptr::copy_nonoverlapping(
                src.as_ptr().cast::<u8>(),
                data.cast::<u8>().add(row * pitch),
                width as usize * 4,
            );
        }
        upload.Unmap(0, None);
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
            .unwrap();
        let allocator: ID3D12CommandAllocator = device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            .unwrap();
        let list: ID3D12GraphicsCommandList = device
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
            .unwrap();
        let query: ID3D12QueryHeap = {
            let mut q: Option<ID3D12QueryHeap> = None;
            device
                .CreateQueryHeap(
                    &D3D12_QUERY_HEAP_DESC {
                        Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                        Count: 2,
                        NodeMask: 0,
                    },
                    &mut q,
                )
                .unwrap();
            q.unwrap()
        };
        list.CopyTextureRegion(
            &at_index(&from),
            0,
            0,
            0,
            &at_rows(&upload, footprint),
            None,
        );
        list.ResourceBarrier(&[crate::host::transition(&from, dest, source)]);
        list.EndQuery(&query, D3D12_QUERY_TYPE_TIMESTAMP, 0);
        for _ in 0..reps {
            match path {
                Path::Buffer => {
                    list.ResourceBarrier(&[crate::host::transition(&between, common, dest)]);
                    list.CopyTextureRegion(
                        &at_rows(&between, footprint),
                        0,
                        0,
                        0,
                        &at_index(&from),
                        None,
                    );
                    list.ResourceBarrier(&[crate::host::transition(&between, dest, source)]);
                    list.CopyTextureRegion(
                        &at_index(&to),
                        0,
                        0,
                        0,
                        &at_rows(&between, footprint),
                        None,
                    );
                    list.ResourceBarrier(&[crate::host::transition(&between, source, common)]);
                }
                Path::Direct => record(&list, &from, &to, 1),
                Path::RowOff => {
                    let rows = D3D12_BOX {
                        left: 0,
                        top: 1,
                        front: 0,
                        right: width,
                        bottom: height,
                        back: 1,
                    };
                    list.CopyTextureRegion(&at_index(&to), 0, 0, 0, &at_index(&from), Some(&rows));
                }
            }
            // The target is read between copies, as in a frame.
            list.ResourceBarrier(&[crate::host::transition(&to, dest, shader)]);
            list.ResourceBarrier(&[crate::host::transition(&to, shader, dest)]);
        }
        list.EndQuery(&query, D3D12_QUERY_TYPE_TIMESTAMP, 1);
        list.ResolveQueryData(&query, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &stamps, 0);
        list.ResourceBarrier(&[crate::host::transition(&to, dest, source)]);
        list.CopyTextureRegion(&at_rows(&back, footprint), 0, 0, 0, &at_index(&to), None);
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let event: HANDLE = CreateEventW(None, false, false, None).unwrap();
        queue.Signal(&fence, 1).unwrap();
        fence.SetEventOnCompletion(1, event).unwrap();
        WaitForSingleObject(event, INFINITE);
        let frequency = queue.GetTimestampFrequency().unwrap() as f64;
        let mut data = std::ptr::null_mut();
        stamps.Map(0, None, Some(&mut data)).unwrap();
        let t = std::slice::from_raw_parts(data.cast::<u64>(), 2);
        let ms = (t[1].saturating_sub(t[0])) as f64 * 1000.0 / frequency / f64::from(reps.max(1));
        stamps.Unmap(0, None);
        let mut out = Vec::with_capacity(input.len());
        back.Map(0, None, Some(&mut data)).unwrap();
        for row in 0..height as usize {
            out.extend_from_slice(std::slice::from_raw_parts(
                data.cast::<u8>().add(row * pitch).cast::<u32>(),
                width as usize,
            ));
        }
        back.Unmap(0, None);
        crate::test_d3d12_debug::assert_clean(device, "texture::reinterpret_hw_tests");
        (out, ms)
    }
}

/// Runs both paths and the broken one at each size; asserts the old and
/// direct paths give the words written, bit for bit, and the broken one
/// does not. Returns (size, old ms, direct ms) per size.
fn check(device: &ID3D12Device, sizes: &[(u32, u32)], reps: u32) -> Vec<((u32, u32), f64, f64)> {
    sizes
        .iter()
        .map(|&(w, h)| {
            let want = words(w, h, w ^ (h << 16));
            let (old, old_ms) = run(device, w, h, Path::Buffer, reps);
            let (direct, direct_ms) = run(device, w, h, Path::Direct, reps);
            let (off, _) = run(device, w, h, Path::RowOff, 1);
            assert!(old == want, "{w}x{h}: the buffer path changed bits");
            assert!(direct == want, "{w}x{h}: the direct copy changed bits");
            assert!(off != want, "{w}x{h}: a copy one row off passed the check");
            ((w, h), old_ms, direct_ms)
        })
        .collect()
}

/// Whether `format` takes typed UAV stores on `device`.
fn stores(device: &ID3D12Device, format: DXGI_FORMAT) -> bool {
    let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT {
        Format: format,
        ..Default::default()
    };
    // SAFETY: the struct is the feature's own.
    unsafe {
        device
            .CheckFeatureSupport(
                D3D12_FEATURE_FORMAT_SUPPORT,
                std::ptr::from_mut(&mut support).cast(),
                std::mem::size_of_val(&support) as u32,
            )
            .unwrap()
    };
    (support.Support2.0 & D3D12_FORMAT_SUPPORT2_UAV_TYPED_STORE.0) != 0
}

#[test]
fn the_direct_copy_is_the_buffer_path_bit_for_bit_on_warp() {
    let Some(device) = device(false) else {
        eprintln!("no WARP device: skipped");
        return;
    };
    let out = check(&device, &[(80, 45), (128, 128), (320, 180)], 1);
    assert_eq!(out.len(), 3);
    eprintln!(
        "RGB9E5 typed UAV store on WARP: {}",
        stores(&device, DXGI_FORMAT_R9G9B9E5_SHAREDEXP)
    );
    assert!(stores(&device, DXGI_FORMAT_R32_UINT));
}

/// The microbenchmark on the card: `VICTORY_TEST_HW=1 cargo test ...
/// reinterpret_hw -- --ignored --nocapture`, under the `gpu` lock.
#[test]
#[ignore = "the hardware adapter: run by hand under the gpu lock"]
fn the_direct_copy_on_the_card() {
    if std::env::var_os("VICTORY_TEST_HW").is_none_or(|v| v != "1") {
        eprintln!("VICTORY_TEST_HW=1 not set: skipped");
        return;
    }
    let Some(device) = device(true) else {
        eprintln!("no hardware adapter: skipped");
        return;
    };
    eprintln!(
        "RGB9E5 typed UAV store on the card: {}",
        stores(&device, DXGI_FORMAT_R9G9B9E5_SHAREDEXP)
    );
    // The game's alias copy sizes (perfaudit logs), each timed over 64 copies.
    let sizes = [
        (2560, 1440),
        (1280, 720),
        (960, 540),
        (2304, 576),
        (2048, 512),
        (640, 360),
        (128, 128),
        (80, 45),
    ];
    for _ in 0..2 {
        for ((w, h), old, direct) in check(&device, &sizes, 64) {
            eprintln!(
                "{w}x{h}: buffer path {:.4} ms, direct {:.4} ms a copy ({:.0}% saved)",
                old,
                direct,
                (1.0 - direct / old) * 100.0
            );
        }
    }
}
