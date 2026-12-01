//! `VICTORY_AMBIENT_TILED`: on the software adapter, the tiled mean and gather give what the
//! plain ones give (to float rounding) over the same depth and cells; and
//! `VICTORY_AMBIENT_GEO_TILED`: the tiled geometric mean gives what the plain one gives.

use super::*;
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

const W: u32 = 64;
const H: u32 = 36;
const CELLS: usize = 64 * 36;
/// Up to the geometric mean (`GEOMEAN` in the source), which follows the 25 shares of each cell.
const GEOMEAN: usize = 2 * CELLS + 1 + 25 * CELLS;
const CELL_COUNT: usize = GEOMEAN + 1;
/// The geometric mean left from a frame before, and how fast it follows.
const GEO_WAS: f32 = 0.3;
const FOLLOW: f32 = 0.25;
const POINT_COUNT: usize = 160 * 90 * 3;

/// A pseudo-random float in [0, 1) from `i` (xorshift of a Weyl sequence).
fn noise(i: u32) -> f32 {
    let mut x = i.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    (x >> 8) as f32 / (1u32 << 24) as f32
}

fn heap(kind: D3D12_HEAP_TYPE) -> D3D12_HEAP_PROPERTIES {
    D3D12_HEAP_PROPERTIES {
        Type: kind,
        ..Default::default()
    }
}

fn buffer_desc(bytes: u64, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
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
        Flags: flags,
        ..Default::default()
    }
}

/// # Safety
/// A plain creation on `device`.
unsafe fn committed(
    device: &ID3D12Device,
    kind: D3D12_HEAP_TYPE,
    desc: &D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
) -> ID3D12Resource {
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: as the caller promises.
    unsafe {
        device
            .CreateCommittedResource(
                &heap(kind),
                D3D12_HEAP_FLAG_NONE,
                desc,
                state,
                None,
                &mut made,
            )
            .unwrap();
    }
    made.unwrap()
}

/// # Safety
/// `r` is an upload or read-back buffer of at least `bytes.len()` bytes.
unsafe fn write(r: &ID3D12Resource, bytes: &[u8]) {
    let mut at = std::ptr::null_mut();
    // SAFETY: as the caller promises.
    unsafe {
        r.Map(0, None, Some(&mut at)).unwrap();
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), at.cast::<u8>(), bytes.len());
        r.Unmap(0, None);
    }
}

fn barrier(
    r: &ID3D12Resource,
    from: D3D12_RESOURCE_STATES,
    to: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: unsafe { std::mem::transmute_copy(r) },
                StateBefore: from,
                StateAfter: to,
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
            }),
        },
    }
}

/// The cells after `mean` and `geo_mean` and the points after `gather`, all made with
/// `defines` (`geo_mean` with `geo` too), over the same depth and cells, on `device`.
fn run(device: &ID3D12Device, defines: &str, geo: &str, groups: (u32, u32)) -> (Vec<f32>, Vec<f32>) {
    let pipeline = |part: &str, more: &str, entry| {
        let code = crate::host::compile(
            &format!("#define {part}\n{defines}{more}{SOURCE}"),
            entry,
            s!("cs_5_1"),
        )
        .unwrap_or_else(|e| panic!("{part} {defines:?}: {e}"));
        // SAFETY: the root signature is inside the shader; plain creations.
        unsafe {
            let root: ID3D12RootSignature = device.CreateRootSignature(0, &code).unwrap();
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: code.as_ptr().cast(),
                    BytecodeLength: code.len(),
                },
                ..Default::default()
            };
            let pso: ID3D12PipelineState = device.CreateComputePipelineState(&desc).unwrap();
            (root, pso)
        }
    };
    let (root, mean) = pipeline("KEEP", "", s!("mean"));
    let (_, gather) = pipeline("GATHER", "", s!("gather"));
    let (_, geo_mean) = pipeline("SKY", geo, s!("geo_mean"));
    // Depths 0.05..1 (z = near / d: 0.1..2 metres), cells: light 0..4, places spread around
    // the eye with weights z^2, a slow mean left from a frame before.
    let depth: Vec<f32> = (0..W * H).map(|i| 0.05 + 0.95 * noise(i)).collect();
    let mut cells = vec![0f32; CELL_COUNT * 4];
    for i in 0..CELLS {
        let n = |k: u32| noise((i as u32) * 8 + k + 1000);
        // Every seventh cell sends out nothing: the geometric mean leaves it out.
        let light = if i % 7 == 3 { 0.0 } else { 4.0 };
        cells[i * 4..i * 4 + 4].copy_from_slice(&[light * n(0), light * n(1), light * n(2), 1.0]);
        let z = 0.1 + 20.0 * n(3);
        let place = [(n(4) - 0.5) * 2.0 * z, (n(5) - 0.5) * z, z, z * z];
        cells[(CELLS + 1 + i) * 4..(CELLS + 2 + i) * 4].copy_from_slice(&place);
    }
    cells[CELLS * 4..CELLS * 4 + 4].copy_from_slice(&[0.5, 0.6, 0.7, 1.0]);
    cells[GEOMEAN * 4..GEOMEAN * 4 + 4].copy_from_slice(&[GEO_WAS, 0.0, 0.0, 1.0]);
    let set: [u32; 12] = [
        1f32.to_bits(),
        0f32.to_bits(),
        0f32.to_bits(),
        1f32.to_bits(),
        0.1f32.to_bits(),
        0.7f32.to_bits(),
        W,
        H,
        FOLLOW.to_bits(),
        4f32.to_bits(),
        1f32.to_bits(),
        0f32.to_bits(),
    ];
    let cell_bytes = (CELL_COUNT * 16) as u64;
    let point_bytes = (POINT_COUNT * 16) as u64;
    // SAFETY: plain object creation and use on a device of our own; every submission is
    // waited for before what it wrote is read.
    unsafe {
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
        let tex_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(W),
            Height: H,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R32_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..Default::default()
        };
        let tex = committed(
            device,
            D3D12_HEAP_TYPE_DEFAULT,
            &tex_desc,
            D3D12_RESOURCE_STATE_COPY_DEST,
        );
        // A row of 64 floats is 256 bytes: already the pitch a copy wants.
        let depth_up = committed(
            device,
            D3D12_HEAP_TYPE_UPLOAD,
            &buffer_desc(u64::from(W * H) * 4, D3D12_RESOURCE_FLAG_NONE),
            D3D12_RESOURCE_STATE_GENERIC_READ,
        );
        write(&depth_up, bytemuck_f32(&depth));
        let cells_up = committed(
            device,
            D3D12_HEAP_TYPE_UPLOAD,
            &buffer_desc(cell_bytes, D3D12_RESOURCE_FLAG_NONE),
            D3D12_RESOURCE_STATE_GENERIC_READ,
        );
        write(&cells_up, bytemuck_f32(&cells));
        let uav = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        let cells_buf = committed(
            device,
            D3D12_HEAP_TYPE_DEFAULT,
            &buffer_desc(cell_bytes, uav),
            D3D12_RESOURCE_STATE_COPY_DEST,
        );
        let points_buf = committed(
            device,
            D3D12_HEAP_TYPE_DEFAULT,
            &buffer_desc(point_bytes, uav),
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        );
        let back = committed(
            device,
            D3D12_HEAP_TYPE_READBACK,
            &buffer_desc(cell_bytes + point_bytes, D3D12_RESOURCE_FLAG_NONE),
            D3D12_RESOURCE_STATE_COPY_DEST,
        );
        let src = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&depth_up),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: DXGI_FORMAT_R32_FLOAT,
                        Width: W,
                        Height: H,
                        Depth: 1,
                        RowPitch: W * 4,
                    },
                },
            },
        };
        let dst = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&tex),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: 0,
            },
        };
        list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
        list.CopyBufferRegion(&cells_buf, 0, &cells_up, 0, cell_bytes);
        list.ResourceBarrier(&[
            barrier(
                &tex,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
            ),
            barrier(
                &cells_buf,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            ),
        ]);
        let views: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 2,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .unwrap();
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
            as usize;
        let cpu = views.GetCPUDescriptorHandleForHeapStart();
        device.CreateShaderResourceView(&tex, None, cpu);
        let null_uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
            ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        device.CreateUnorderedAccessView(
            None,
            None,
            Some(&null_uav),
            D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: cpu.ptr + step,
            },
        );
        list.SetDescriptorHeaps(&[Some(views.clone())]);
        list.SetComputeRootSignature(&root);
        list.SetComputeRoot32BitConstants(0, 12, set.as_ptr().cast(), 0);
        let gpu = views.GetGPUDescriptorHandleForHeapStart();
        list.SetComputeRootDescriptorTable(1, gpu);
        list.SetComputeRootDescriptorTable(
            2,
            D3D12_GPU_DESCRIPTOR_HANDLE {
                ptr: gpu.ptr + step as u64,
            },
        );
        list.SetComputeRootUnorderedAccessView(3, cells_buf.GetGPUVirtualAddress());
        list.SetComputeRootUnorderedAccessView(4, points_buf.GetGPUVirtualAddress());
        let uav_barrier = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            ..Default::default()
        };
        list.SetPipelineState(&gather);
        list.Dispatch(groups.0, groups.1, 1);
        list.ResourceBarrier(std::slice::from_ref(&uav_barrier));
        list.SetPipelineState(&mean);
        list.Dispatch(1, 1, 1);
        list.ResourceBarrier(std::slice::from_ref(&uav_barrier));
        list.SetPipelineState(&geo_mean);
        list.Dispatch(1, 1, 1);
        list.ResourceBarrier(&[
            barrier(
                &cells_buf,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            ),
            barrier(
                &points_buf,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            ),
        ]);
        list.CopyBufferRegion(&back, 0, &cells_buf, 0, cell_bytes);
        list.CopyBufferRegion(&back, cell_bytes, &points_buf, 0, point_bytes);
        list.Close().unwrap();
        let run: ID3D12CommandList = windows::core::Interface::cast(&list).unwrap();
        queue.ExecuteCommandLists(&[Some(run)]);
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let event = CreateEventW(None, false, false, None).unwrap();
        queue.Signal(&fence, 1).unwrap();
        fence.SetEventOnCompletion(1, event).unwrap();
        assert_eq!(WaitForSingleObject(event, 120_000), WAIT_OBJECT_0);
        let _ = CloseHandle(event);
        assert!(device.GetDeviceRemovedReason().is_ok());
        let mut at = std::ptr::null_mut();
        back.Map(0, None, Some(&mut at)).unwrap();
        let all =
            std::slice::from_raw_parts(at.cast::<f32>(), (CELL_COUNT + POINT_COUNT) * 4).to_vec();
        back.Unmap(0, None);
        let (c, p) = all.split_at(CELL_COUNT * 4);
        (c.to_vec(), p.to_vec())
    }
}

fn bytemuck_f32(v: &[f32]) -> &[u8] {
    // SAFETY: f32 has no padding; the bytes live as long as `v`.
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast::<u8>(), std::mem::size_of_val(v)) }
}

#[test]
fn the_tiled_mean_and_gather_give_what_the_plain_ones_give() {
    let _serial = crate::indirect::tests::WARP_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Ok(adapter) = crate::host::warp_adapter() else {
        eprintln!("no WARP adapter: skipped");
        return;
    };
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: a plain creation.
    if unsafe { crate::no_card::D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device) }.is_err() {
        eprintln!("no WARP device: skipped");
        return;
    }
    let device = device.unwrap();
    let (plain_cells, plain_points) = run(&device, "", "", gather_groups(false));
    let (tiled_cells, tiled_points) = run(&device, "#define TILED\n", "", gather_groups(true));
    let close = |a: f32, b: f32| (a - b).abs() <= 1e-4 * a.abs().max(b.abs()).max(1.0);
    // The slow mean.
    for k in 0..4 {
        let (a, b) = (plain_cells[CELLS * 4 + k], tiled_cells[CELLS * 4 + k]);
        assert!(close(a, b), "mean {k}: {a} {b}");
    }
    assert_ne!(plain_cells[CELLS * 4], 0.5, "the mean ran");
    let mut worst = 0f32;
    for (i, (&a, &b)) in plain_points.iter().zip(&tiled_points).enumerate() {
        assert!(a.is_finite() && b.is_finite(), "point float {i}: {a} {b}");
        assert!(close(a, b), "point float {i}: {a} {b}");
        worst = worst.max((a - b).abs());
    }
    assert!(plain_points.iter().any(|&v| v != 0.0), "the gather ran");
    // Every point was written, the last row (89, past the 88 of 11 whole groups of 8) too.
    let last = POINT_COUNT * 4 - 1;
    assert_ne!(tiled_points[last], 0.0, "the last point");
    eprintln!("worst point difference {worst}");
}

#[test]
fn the_tiled_passes_compile_and_differ() {
    let made = |defines: &str, part: &str, entry| {
        crate::host::compile(
            &format!("#define {part}\n{defines}{SOURCE}"),
            entry,
            s!("cs_5_1"),
        )
        .unwrap_or_else(|e| panic!("{part} {defines:?}: {e}"))
    };
    for (part, entry) in [("KEEP", s!("mean")), ("GATHER", s!("gather"))] {
        assert_ne!(
            made("", part, entry),
            made("#define TILED\n", part, entry),
            "{part}"
        );
    }
    // Every other pass ignores the define.
    for (part, entry) in [
        ("KEEP", s!("keep")),
        ("PLACE", s!("place")),
        ("RAISE", s!("raise")),
        ("AIR", s!("clear_air")),
    ] {
        assert_eq!(
            made("", part, entry),
            made("#define TILED\n", part, entry),
            "{part}"
        );
    }
    assert_eq!(gather_groups(false), (20, 45));
    assert_eq!(gather_groups(true), (10, 12));
}

/// The geometric mean of the lit cells' luminance, followed from `GEO_WAS` (in f64).
fn geo_oracle(cells: &[f32]) -> f64 {
    let luma = [0.2126f64, 0.7152, 0.0722];
    let (mut logs, mut lit) = (0f64, 0f64);
    for c in cells[..CELLS * 4].chunks_exact(4) {
        let l: f64 = (0..3).map(|k| f64::from(c[k]) * luma[k]).sum();
        if l > 1e-5 {
            logs += l.ln();
            lit += 1.0;
        }
    }
    let g = (logs / lit).exp();
    f64::from(GEO_WAS) + (g - f64::from(GEO_WAS)) * f64::from(FOLLOW)
}

#[test]
fn the_tiled_geo_mean_gives_what_the_plain_one_gives() {
    let _serial = crate::indirect::tests::WARP_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Ok(adapter) = crate::host::warp_adapter() else {
        eprintln!("no WARP adapter: skipped");
        return;
    };
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: a plain creation.
    if unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device) }.is_err() {
        eprintln!("no WARP device: skipped");
        return;
    }
    let device = device.unwrap();
    let groups = gather_groups(true);
    let (plain, _) = run(&device, "#define TILED\n", "", groups);
    let (tiled, _) = run(&device, "#define TILED\n", "#define GEO_TILED\n", groups);
    let at = GEOMEAN * 4;
    let want = geo_oracle(&plain);
    let close = |a: f64, b: f64, by: f64| (a - b).abs() <= by * a.abs().max(b.abs());
    eprintln!("geometric mean: plain {} tiled {} f64 {want}", plain[at], tiled[at]);
    assert_ne!(plain[at], GEO_WAS, "the plain geometric mean ran");
    assert_ne!(tiled[at], GEO_WAS, "the tiled geometric mean ran");
    assert!(close(f64::from(plain[at]), want, 1e-4), "plain {} f64 {want}", plain[at]);
    assert!(close(f64::from(tiled[at]), want, 1e-4), "tiled {} f64 {want}", tiled[at]);
    assert!(
        close(f64::from(plain[at]), f64::from(tiled[at]), 1e-5),
        "plain {} tiled {}",
        plain[at],
        tiled[at]
    );
    assert_eq!(&plain[at + 1..at + 4], &[0.0, 0.0, 1.0]);
    assert_eq!(&tiled[at + 1..at + 4], &[0.0, 0.0, 1.0]);
    // Everything before the geometric mean is the same in both runs.
    assert_eq!(&plain[..at], &tiled[..at]);
}

#[test]
fn the_tiled_geo_mean_compiles_and_differs() {
    let made = |defines: &str, entry| {
        crate::host::compile(&format!("{defines}{SOURCE}"), entry, s!("cs_5_1"))
            .unwrap_or_else(|e| panic!("{defines:?}: {e}"))
    };
    assert_eq!(geo_defines(false), "#define SKY\n");
    assert_ne!(made(geo_defines(false), s!("geo_mean")), made(geo_defines(true), s!("geo_mean")));
    // The bound and every other pass ignore the define.
    assert_eq!(
        made("#define SKY\n", s!("bound_sky")),
        made("#define SKY\n#define GEO_TILED\n", s!("bound_sky"))
    );
    for (part, entry) in [("#define KEEP\n", s!("mean")), ("#define GATHER\n", s!("gather"))] {
        assert_eq!(made(part, entry), made(&format!("{part}#define GEO_TILED\n"), entry));
    }
}
