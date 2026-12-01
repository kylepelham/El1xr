//! `VICTORY_ALIAS_CAST` end to end: a placed `R32_UINT` unordered texture and an
//! `R9G9B9E5_SHAREDEXP` shader view placed at the same memory, as the title's lighting
//! textures are. The texels go in as `R32_UINT`, `texture::alias` runs, and a compute
//! shader reads them back through the shader view the descriptor code made. With the
//! switch on and a device that casts, both views are one host texture and the alias
//! copies nothing; with the switch off, or a device that does not cast, they are two
//! textures and the alias copy fills the second. All give the same floats.

use super::*;
use crate::texture::alias_cast;

const W: u32 = 4;
const H: u32 = 4;

/// The packed R9G9B9E5 bits of texel `i`.
fn texel(i: u32) -> u32 {
    let r = (i * 37 + 11) & 0x1ff;
    let g = (i * 71 + 3) & 0x1ff;
    let b = (i * 13 + 200) & 0x1ff;
    let e = 8 + (i % 14);
    r | (g << 9) | (b << 18) | (e << 27)
}

fn decode(bits: u32) -> [f32; 4] {
    let scale = 2.0f32.powi(((bits >> 27) & 0x1f) as i32 - 24);
    [
        (bits & 0x1ff) as f32 * scale,
        ((bits >> 9) & 0x1ff) as f32 * scale,
        ((bits >> 18) & 0x1ff) as f32 * scale,
        1.0,
    ]
}

fn compile_cs(hlsl: &str) -> Vec<u8> {
    use windows::Win32::Graphics::Direct3D::{Fxc::D3DCompile, ID3DBlob};
    let (mut blob, mut err): (Option<ID3DBlob>, Option<ID3DBlob>) = (None, None);
    // SAFETY: valid source and entry point.
    let hr = unsafe {
        D3DCompile(
            hlsl.as_ptr().cast(),
            hlsl.len(),
            None,
            None,
            None,
            windows::core::s!("main"),
            windows::core::s!("cs_5_1"),
            0,
            0,
            &mut blob,
            Some(&mut err),
        )
    };
    // SAFETY: a live blob.
    let bytes = |b: &ID3DBlob| unsafe {
        std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize()).to_vec()
    };
    if let Err(e) = hr {
        panic!(
            "D3DCompile: {e}: {}",
            String::from_utf8_lossy(&err.map(|b| bytes(&b)).unwrap_or_default())
        );
    }
    bytes(&blob.unwrap())
}

fn buffer(
    host: &crate::host::Host,
    kind: D3D12_HEAP_TYPE,
    bytes: u64,
    flags: D3D12_RESOURCE_FLAGS,
    state: D3D12_RESOURCE_STATES,
) -> ID3D12Resource {
    let mut out: Option<ID3D12Resource> = None;
    // SAFETY: a valid buffer description.
    unsafe {
        host.device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: kind,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &crate::texpool::buffer_desc(bytes, flags),
                state,
                None,
                &mut out,
            )
            .unwrap();
    }
    out.unwrap()
}

/// What one pass saw: whether the two views were one host texture, whether the
/// source's host texture was made castable, the change of the alias-cast counts
/// (made castable, shared, left out, copied), and the floats the shader view read.
struct Seen {
    one_texture: bool,
    castable: bool,
    counts: [u64; 5],
    read: Vec<[f32; 4]>,
}

/// `shader_first`: the placed shader view (and its texture) is made before
/// the target's unordered view, the order batch 10 saw in game.
fn pass(host: &crate::host::Host, cast: bool, supported: bool, at: u64, shader_first: bool) -> Seen {
    let was = (
        alias_cast::TEST_ON.replace(Some(cast)),
        alias_cast::TEST_SUPPORTED.replace(Some(supported)),
    );
    let before = alias_cast::stats();
    let heap = HostHeap::new(false, 4).unwrap();
    // 2D, W x H, one level and layer, R9G9B9E5 (67), unordered access allowed.
    let res = [3, 0, 0, 0, W, 0, H, 0x1_0001, 67, 1, 0, 0, 0x4, 0];
    let mut uav = [0u32; 16];
    (uav[0], uav[1]) = (42, 4);
    (uav[10], uav[11]) = (at as u32, (at >> 32) as u32);
    let uav = View::Placed(true, res, uav);
    let Some(View::Unordered(target, _, _)) = placed_texture(&uav) else {
        panic!("a placed unordered texture");
    };
    let mut srv = [0u32; 16];
    (srv[0], srv[1], srv[2], srv[5]) = (67, 4, D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING, 1);
    (srv[10], srv[11]) = (at as u32, (at >> 32) as u32);
    let srv = View::Placed(false, res, srv);
    let Some(View::Shader(placed, _)) = placed_texture(&srv) else {
        panic!("a placed shader texture");
    };
    let make_uav = || assert!(make(&uav, heap.cpu(1)).and_then(|k| k.0).is_some());
    if !shader_first {
        make_uav();
    }
    assert!(
        make(&srv, heap.cpu(2)).and_then(|k| k.0).is_some(),
        "the shader view is made"
    );
    if shader_first {
        make_uav();
    }
    let (target, placed) = (target as crate::object::This, placed as crate::object::This);
    assert_eq!(
        crate::resource::alias_of(placed).map(|h| h.get()),
        Some(target)
    );
    let from = crate::resource::host_resource(target).unwrap().clone();
    let to = crate::resource::host_resource(placed).unwrap().clone();
    let one_texture = from == to;
    let castable = alias_cast::castable(&from);

    let bytes = u64::from(H) * 256;
    let upload = buffer(
        host,
        D3D12_HEAP_TYPE_UPLOAD,
        bytes,
        D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_GENERIC_READ,
    );
    // SAFETY: a mapped upload buffer of `bytes` bytes.
    unsafe {
        let mut ptr = std::ptr::null_mut();
        upload.Map(0, None, Some(&mut ptr)).unwrap();
        let rows = std::slice::from_raw_parts_mut(ptr.cast::<u32>(), (bytes / 4) as usize);
        for y in 0..H {
            for x in 0..W {
                rows[(y * 64 + x) as usize] = texel(y * W + x);
            }
        }
        upload.Unmap(0, None);
    }
    let out_bytes = u64::from(W * H) * 16;
    let out = buffer(
        host,
        D3D12_HEAP_TYPE_DEFAULT,
        out_bytes,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        D3D12_RESOURCE_STATE_COMMON,
    );
    let readback = buffer(
        host,
        D3D12_HEAP_TYPE_READBACK,
        out_bytes,
        D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );

    let code = compile_cs(
        r"
        Texture2D<float4> src : register(t0);
        RWByteAddressBuffer dst : register(u0);
        [numthreads(4, 4, 1)]
        void main(uint3 id : SV_DispatchThreadID) {
            dst.Store4((id.y * 4 + id.x) * 16, asuint(src.Load(int3(id.xy, 0))));
        }",
    );
    // SAFETY: test-owned D3D12 objects; the list runs to completion before the readback.
    let read = unsafe {
        let range = D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 1,
            ..Default::default()
        };
        let params = [
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: 1,
                        pDescriptorRanges: &range,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    Descriptor: D3D12_ROOT_DESCRIPTOR::default(),
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        let mut sig = None;
        D3D12SerializeRootSignature(
            &D3D12_ROOT_SIGNATURE_DESC {
                NumParameters: 2,
                pParameters: params.as_ptr(),
                ..Default::default()
            },
            D3D_ROOT_SIGNATURE_VERSION_1,
            &mut sig,
            None,
        )
        .unwrap();
        let sig = sig.unwrap();
        let root: ID3D12RootSignature = host
            .device
            .CreateRootSignature(
                0,
                std::slice::from_raw_parts(
                    sig.GetBufferPointer().cast::<u8>(),
                    sig.GetBufferSize(),
                ),
            )
            .unwrap();
        let pso: ID3D12PipelineState = host
            .device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: code.as_ptr().cast(),
                    BytecodeLength: code.len(),
                },
                ..Default::default()
            })
            .unwrap();
        // The descriptor code's own shader view, in its shader-visible heap.
        let view = D3D12_GPU_DESCRIPTOR_HANDLE {
            ptr: heap.heap.GetGPUDescriptorHandleForHeapStart().ptr + 2 * u64::from(heap.step),
        };

        let list = host.new_list().unwrap();
        crate::list::ensure_state(&list, target, 0x400); // COPY_DEST
        let footprint = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&upload),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: DXGI_FORMAT_R32_UINT,
                        Width: W,
                        Height: H,
                        Depth: 1,
                        RowPitch: 256,
                    },
                },
            },
        };
        let texture = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&from),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: 0,
            },
        };
        list.list
            .CopyTextureRegion(&texture, 0, 0, 0, &footprint, None);
        crate::list::ensure_state(&list, target, 0x8); // UNORDERED_ACCESS: the title's writes
        // The writes in one submission, the read in the next, as in a frame.
        list.close();
        host.execute(&[&list]);
        list.reset();
        let list = host.new_list().unwrap();
        assert!(
            crate::texture::alias(&list, placed, target),
            "the alias is handled"
        );
        crate::list::ensure_state(&list, placed, 0x40); // NON_PIXEL_SHADER_RESOURCE
        list.list.SetDescriptorHeaps(&[Some(heap.heap.clone())]);
        list.list.SetComputeRootSignature(&root);
        list.list.SetPipelineState(&pso);
        list.list
            .SetComputeRootDescriptorTable(0, view);
        list.list
            .SetComputeRootUnorderedAccessView(1, out.GetGPUVirtualAddress());
        list.list.ResourceBarrier(&[crate::host::transition(
            &out,
            D3D12_RESOURCE_STATE_COMMON,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )]);
        list.list.Dispatch(1, 1, 1);
        list.list.ResourceBarrier(&[crate::host::transition(
            &out,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
        list.list.CopyBufferRegion(&readback, 0, &out, 0, out_bytes);
        list.close();
        host.execute(&[&list]);
        let mut ptr = std::ptr::null_mut();
        readback.Map(0, None, Some(&mut ptr)).unwrap();
        let read = std::slice::from_raw_parts(ptr.cast::<[f32; 4]>(), (W * H) as usize).to_vec();
        readback.Unmap(0, None);
        list.reset();
        read
    };
    // SAFETY: plain device query.
    assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
    let after = alias_cast::stats();
    alias_cast::TEST_ON.set(was.0);
    alias_cast::TEST_SUPPORTED.set(was.1);
    Seen {
        one_texture,
        castable,
        counts: std::array::from_fn(|i| after[i] - before[i]),
        read,
    }
}

#[test]
fn a_castable_target_and_its_rgb9e5_view_are_one_texture_and_read_the_same_as_the_copy() {
    let Some(host) = crate::host::host() else {
        return; // no host GPU
    };
    if !alias_cast::device_supported(&host.device) {
        eprintln!("the host device has no relaxed format casting; skipped");
        return;
    }
    let want: Vec<[f32; 4]> = (0..W * H).map(|i| decode(texel(i))).collect();
    let bits = |v: &[[f32; 4]]| {
        v.iter()
            .flat_map(|p| p.map(f32::to_bits))
            .collect::<Vec<_>>()
    };

    let off = pass(host, false, true, 0x7fed_6100_0000, false);
    assert!(
        !off.one_texture && !off.castable,
        "switch off: two textures, as before"
    );
    assert_eq!(off.counts, [0; 5], "switch off: nothing counted");
    assert_eq!(bits(&off.read), bits(&want), "switch off: the alias copy");

    let on = pass(host, true, true, 0x7fed_6200_0000, false);
    assert!(on.castable, "the target is made castable");
    assert!(on.one_texture, "the placed view's texture is the target's");
    assert_eq!(
        on.counts,
        [1, 1, 1, 0, 0],
        "made castable, shared, copy left out, nothing copied"
    );
    assert_eq!(
        bits(&on.read),
        bits(&want),
        "switch on: read with no copy, the same floats"
    );

    let refused = pass(host, true, false, 0x7fed_6300_0000, false);
    assert!(
        !refused.one_texture && !refused.castable,
        "no relaxed casting: two textures"
    );
    assert_eq!(
        refused.counts,
        [0, 0, 0, 1, 0],
        "no relaxed casting: the copy, counted"
    );
    assert_eq!(
        bits(&refused.read),
        bits(&want),
        "no relaxed casting: the alias copy"
    );
    // The placed view's texture before the target's: the target is made
    // first, castable, and shared (batch 10: 59 of 59 kept apart without).
    let late = pass(host, true, true, 0x7fed_6400_0000, true);
    assert!(late.castable && late.one_texture, "shader view first: still one texture");
    assert_eq!(late.counts, [1, 1, 1, 0, 0], "shader view first: shared, copy left out");
    assert_eq!(bits(&late.read), bits(&want), "shader view first: the same floats");
    // Switch off in that order: two textures and the copy, as before.
    let late_off = pass(host, false, true, 0x7fed_6500_0000, true);
    assert!(!late_off.one_texture, "switch off, shader view first: two textures");
    assert_eq!(bits(&late_off.read), bits(&want), "switch off, shader view first: the alias copy");
    if crate::host::on_warp() {
        crate::test_d3d12_debug::assert_clean(&host.device, "descriptor::host::alias_cast_tests");
    }
}
