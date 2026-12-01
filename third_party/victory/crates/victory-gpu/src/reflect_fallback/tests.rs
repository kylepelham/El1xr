use super::*;
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use crate::host::transition;

#[test]
fn settings() {
    assert_eq!(parse(""), Set::default());
    assert_eq!(parse("0"), Set::default());
    assert_eq!(parse("off"), Set::default());
    assert_eq!(parse("nonsense"), Set::default());
    let set = |log, alpha, water| Set { log, alpha, water };
    assert_eq!(parse("log"), set(true, false, false));
    assert_eq!(parse("1"), set(true, true, true));
    assert_eq!(parse(" Both "), set(true, true, true));
    assert_eq!(parse("alpha"), set(true, true, false));
    assert_eq!(parse("water"), set(true, false, true));
    for s in ["", "log", "1", "alpha", "water"] {
        assert_eq!(Set::from_bits(parse(s).bits()), parse(s));
    }
}

/// The made word passes the title's own test of that layer, keeps the normal and the flags
/// the program reads, and is left as it was where there is no surface or it is a fallback
/// texel already.
#[test]
fn traced_texels_become_the_programs_fallback_texels() {
    for layer in [Layer::Alpha, Layer::Water] {
        for word in [0x0123_4567u32, 0x8ABC_DEF0, 0x2000_0001, 0x1000_0FFF, 0xC000_0000, 0x6FFF_FFFF] {
            let made = reclass(word, layer);
            assert!(is_fallback(made, layer), "{layer:?} {word:#x} -> {made:#x}");
            assert_eq!(made & 0x00FF_FFFF, word & 0x00FF_FFFF, "the normal stays");
            assert_eq!(made >> 30, 1, "CS_RayMiss leaves it");
            assert_eq!(reclass(made, layer), made, "once is enough");
        }
        assert_eq!(reclass(NONE, layer), NONE);
        assert_eq!(reclass(0, layer), 0);
        assert!(!is_fallback(NONE, layer));
    }
    // The alpha program keeps flag 28; the water program tests it.
    assert_eq!(reclass(0x1000_0001, Layer::Alpha), 0x5000_0001);
    assert_eq!(reclass(0x1000_0001, Layer::Water), 0x4000_0001);
    assert!(is_fallback(0x5000_0001, Layer::Alpha));
    assert!(!is_fallback(0x5000_0001, Layer::Water));
}

#[test]
fn the_programs_are_known_by_hash_or_name() {
    let none = |_: &[u8]| false;
    assert_eq!(layer_by(FALLBACK_ALPHA, none), Some(Layer::Alpha));
    assert_eq!(layer_by(FALLBACK_WATER, none), Some(Layer::Water));
    assert_eq!(layer_by("0123456789abcdef", none), None);
    let water = |name: &[u8]| name == b"CS_DeferredFallbacksWater_SkyProbe";
    assert_eq!(layer_by("0123456789abcdef", water), Some(Layer::Water));
}

#[test]
fn the_source_compiles() {
    crate::host::compile(SOURCE, s!("to_fallback"), s!("cs_5_1")).expect("to_fallback");
}

#[test]
fn the_pass_builds() {
    let Some(host) = host() else {
        return;
    };
    make(&host.device).expect("the pass");
}

const W: u32 = 20;
const H: u32 = 12;

/// A class word for texel (x, y): traced words of every kind, fallback ones, no surface, empty.
fn word(x: u32, y: u32) -> u32 {
    match (x + y * W) % 6 {
        0 => NONE,
        1 => 0,
        2 => 0x0123_4567 ^ (x << 8) ^ y,
        3 => 0x9000_0000 | (x * 977 + y),
        4 => FALLBACK | 0x1000_0000 | x,
        _ => 0xE000_0000 | (y << 4),
    }
}

/// Runs the pass on WARP over a W x H R32_UINT image of [`word`]s: the image after.
fn on_warp(layer: Layer) -> Option<Vec<u32>> {
    let _serial = crate::indirect::tests::WARP_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // SAFETY: plain object creation and use on a device of our own; the submission is waited
    // for before what it wrote is read.
    unsafe {
        crate::test_d3d12_debug::enable();
        let Ok(adapter) = crate::host::warp_adapter() else {
            eprintln!("no WARP adapter: skipped");
            return None;
        };
        let mut device: Option<ID3D12Device> = None;
        if D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).is_err() {
            eprintln!("no WARP device: skipped");
            return None;
        }
        let device = device.unwrap();
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
            .unwrap();
        let allocator: ID3D12CommandAllocator =
            device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
        let list: ID3D12GraphicsCommandList = device
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
            .unwrap();
        let committed = |heap: D3D12_HEAP_TYPE, desc: &D3D12_RESOURCE_DESC, state| {
            let mut made: Option<ID3D12Resource> = None;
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
                    &mut made,
                )
                .unwrap();
            made.unwrap()
        };
        let sample = DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        };
        let pitch = (W * 4).next_multiple_of(256);
        let bytes = u64::from(pitch * H);
        let buffer = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: sample,
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let image = committed(
            D3D12_HEAP_TYPE_DEFAULT,
            &D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: u64::from(W),
                Height: H,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R32_UINT,
                SampleDesc: sample,
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            },
            D3D12_RESOURCE_STATE_COPY_DEST,
        );
        let upload = committed(D3D12_HEAP_TYPE_UPLOAD, &buffer, D3D12_RESOURCE_STATE_GENERIC_READ);
        let mut at = std::ptr::null_mut();
        upload.Map(0, None, Some(&mut at)).unwrap();
        for y in 0..H {
            for x in 0..W {
                at.cast::<u8>()
                    .add((y * pitch + x * 4) as usize)
                    .cast::<u32>()
                    .write(word(x, y));
            }
        }
        upload.Unmap(0, None);
        let footprint = |resource: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(resource),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: DXGI_FORMAT_R32_UINT,
                        Width: W,
                        Height: H,
                        Depth: 1,
                        RowPitch: pitch,
                    },
                },
            },
        };
        let whole = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&image),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: 0,
            },
        };
        list.CopyTextureRegion(&whole, 0, 0, 0, &footprint(&upload), None);
        list.ResourceBarrier(&[transition(
            &image,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )]);
        let views: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 1,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .unwrap();
        device.CreateUnorderedAccessView(&image, None, None, views.GetCPUDescriptorHandleForHeapStart());
        let pass = make(&device).expect("the pass");
        list.SetDescriptorHeaps(&[Some(views.clone())]);
        record(&list, &pass, layer, views.GetGPUDescriptorHandleForHeapStart(), [W, H]);
        let back = committed(D3D12_HEAP_TYPE_READBACK, &buffer, D3D12_RESOURCE_STATE_COPY_DEST);
        list.ResourceBarrier(&[transition(
            &image,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
        list.CopyTextureRegion(&footprint(&back), 0, 0, 0, &whole, None);
        list.Close().unwrap();
        let run: ID3D12CommandList = windows::core::Interface::cast(&list).unwrap();
        queue.ExecuteCommandLists(&[Some(run)]);
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let event = CreateEventW(None, false, false, None).unwrap();
        queue.Signal(&fence, 1).unwrap();
        fence.SetEventOnCompletion(1, event).unwrap();
        assert_eq!(WaitForSingleObject(event, 60_000), WAIT_OBJECT_0);
        let _ = CloseHandle(event);
        assert!(device.GetDeviceRemovedReason().is_ok());
        crate::test_d3d12_debug::assert_clean(&device, "reflect_fallback");
        let mut read = std::ptr::null_mut();
        back.Map(0, None, Some(&mut read)).unwrap();
        let mut words = Vec::new();
        for y in 0..H {
            let row = read.cast::<u8>().add((y * pitch) as usize).cast::<u32>();
            words.extend_from_slice(std::slice::from_raw_parts(row, W as usize));
        }
        back.Unmap(0, None);
        Some(words)
    }
}

/// On the card the pass makes every word what [`reclass`] makes it: traced texels the
/// program's fallback texels, no surface and empty words left.
#[test]
fn the_pass_reclasses_on_warp() {
    for layer in [Layer::Alpha, Layer::Water] {
        let Some(words) = on_warp(layer) else {
            return;
        };
        for y in 0..H {
            for x in 0..W {
                let (was, now) = (word(x, y), words[(y * W + x) as usize]);
                assert_eq!(now, reclass(was, layer), "{layer:?} ({x}, {y}) {was:#x}");
            }
        }
    }
}
