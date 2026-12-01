use super::*;
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

const COPY_DEST: u32 = 0x400;

#[test]
fn only_another_subresource_of_the_same_texture_is_moved() {
    assert!(between(true, 0, 1, COPY_DEST));
    assert!(between(true, 3, 0, COPY_DEST));
    assert!(!between(true, 1, 1, COPY_DEST), "the same subresource: the copy is left out");
    assert!(!between(false, 0, 1, COPY_DEST), "two textures: each has its own state");
    assert!(!between(true, u32::MAX, 1, COPY_DEST));
    assert!(!between(true, 0, 1, 0), "a texture used in any state");
}

const SIDE: u32 = 8;
const HALF: u32 = SIDE / 2;
const PITCH: u32 = 256;

fn texel(x: u32, y: u32) -> u32 {
    0xFF00_0000 | (y << 8) | x
}

/// On a WARP device of its own: mip 0 of an 8x8 RGBA texture filled, then as
/// `copy_texture_region` records a copy of mip 0's texels (2,1)..(6,5) into mip 1: the source
/// moved to COPY_SOURCE and the destination to COPY_DEST for the whole texture, and the copy with
/// `fixed` through [`around`], else as it was. Mip 1 read back, and the debug layer's messages.
fn run(fixed: bool) -> Option<(Vec<u32>, Vec<String>)> {
    let _serial = crate::indirect::tests::WARP_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: plain object creation and use on a device of our own; the submission is waited
    // for before what it wrote is read.
    unsafe {
        crate::test_d3d12_debug::enable();
        let adapter = crate::host::warp_adapter().ok()?;
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).ok()?;
        let device = device?;
        let messages = crate::test_d3d12_debug::messages(&device);
        let mut out = Vec::new();
        crate::test_d3d12_debug::drain(messages.as_ref(), &mut out);
        out.clear();
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
            .unwrap();
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
        let sample = DXGI_SAMPLE_DESC { Count: 1, Quality: 0 };
        let committed = |heap, desc: &D3D12_RESOURCE_DESC, state| {
            let mut made: Option<ID3D12Resource> = None;
            device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    desc,
                    state,
                    None,
                    &mut made,
                )
                .unwrap();
            made.unwrap()
        };
        let buffer = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: u64::from(PITCH * SIDE),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: sample,
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let texture = committed(
            D3D12_HEAP_TYPE_DEFAULT,
            &D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: u64::from(SIDE),
                Height: SIDE,
                DepthOrArraySize: 1,
                MipLevels: 2,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: sample,
                ..Default::default()
            },
            D3D12_RESOURCE_STATE_COPY_DEST,
        );
        let upload = committed(D3D12_HEAP_TYPE_UPLOAD, &buffer, D3D12_RESOURCE_STATE_GENERIC_READ);
        let back = committed(D3D12_HEAP_TYPE_READBACK, &buffer, D3D12_RESOURCE_STATE_COPY_DEST);
        let mut at = std::ptr::null_mut();
        upload.Map(0, None, Some(&mut at)).unwrap();
        for y in 0..SIDE {
            for x in 0..SIDE {
                at.cast::<u8>().add((y * PITCH + x * 4) as usize).cast::<u32>().write(texel(x, y));
            }
        }
        upload.Unmap(0, None);
        let placed = |resource: &ID3D12Resource, side| D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(resource),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                        Width: side,
                        Height: side,
                        Depth: 1,
                        RowPitch: PITCH,
                    },
                },
            },
        };
        let mip = |sub| D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&texture),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: sub },
        };
        list.CopyTextureRegion(&mip(0), 0, 0, 0, &placed(&upload, SIDE), None);
        // As `copy_texture_region`: the source to COPY_SOURCE, then the destination (the same
        // texture) to COPY_DEST, whole.
        list.ResourceBarrier(&[crate::host::transition(
            &texture,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
        list.ResourceBarrier(&[crate::host::transition(
            &texture,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
            D3D12_RESOURCE_STATE_COPY_DEST,
        )]);
        let area = D3D12_BOX { left: 2, top: 1, front: 0, right: 2 + HALF, bottom: 1 + HALF, back: 1 };
        let copy = || list.CopyTextureRegion(&mip(1), 0, 0, 0, &mip(0), Some(&area));
        if fixed {
            around(&list, &texture, 0, copy);
        } else {
            copy();
        }
        list.ResourceBarrier(&[barrier(&texture, 1, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        list.CopyTextureRegion(&placed(&back, HALF), 0, 0, 0, &mip(1), None);
        list.ResourceBarrier(&[barrier(&texture, 1, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST)]);
        list.Close().unwrap();
        let run: ID3D12CommandList = windows::core::Interface::cast(&list).unwrap();
        queue.ExecuteCommandLists(&[Some(run)]);
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let event = CreateEventW(None, false, false, None).unwrap();
        queue.Signal(&fence, 1).unwrap();
        fence.SetEventOnCompletion(1, event).unwrap();
        assert_eq!(WaitForSingleObject(event, 60_000), WAIT_OBJECT_0);
        let _ = CloseHandle(event);
        crate::test_d3d12_debug::drain(messages.as_ref(), &mut out);
        let mut read = std::ptr::null_mut();
        back.Map(0, None, Some(&mut read)).unwrap();
        let mut texels = Vec::new();
        for y in 0..HALF {
            let row = read.cast::<u8>().add((y * PITCH) as usize).cast::<u32>();
            texels.extend_from_slice(std::slice::from_raw_parts(row, HALF as usize));
        }
        back.Unmap(0, None);
        Some((texels, out))
    }
}

fn expected() -> Vec<u32> {
    (0..HALF).flat_map(|y| (0..HALF).map(move |x| texel(2 + x, 1 + y))).collect()
}

/// With the source subresource moved, mip 1 holds mip 0's texels, and the debug layer (in a
/// child process with `VICTORY_TEST_D3D12_DEBUG=1`) reports nothing; as it was, the debug layer
/// reports the copy's source in COPY_DEST.
#[test]
fn a_copy_between_mips_reads_its_source_in_copy_source() {
    if !crate::test_d3d12_debug::wanted() {
        // The debug layer is enabled once per process before any device: in a child that runs
        // this test alone.
        let exe = std::env::current_exe().unwrap();
        let status = std::process::Command::new(exe)
            .args(["--exact", "mip_copy::tests::a_copy_between_mips_reads_its_source_in_copy_source", "--test-threads=1"])
            .env("VICTORY_TEST_D3D12_DEBUG", "1")
            .status()
            .unwrap();
        assert!(status.success(), "the debug-layer run failed");
        return;
    }
    let Some((texels, clean)) = run(true) else {
        eprintln!("no WARP device: skipped");
        return;
    };
    assert_eq!(texels, expected());
    assert!(clean.is_empty(), "debug layer with the fix: {clean:#?}");
    let (_, errors) = run(false).unwrap();
    assert!(
        errors.iter().any(|e| e.contains("COPY_DEST") || e.contains("0x400")),
        "the debug layer saw nothing wrong without the fix: {errors:#?}"
    );
}
