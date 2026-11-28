//! Tests of [`super::dir`] (`VICTORY_MEMORY_DIR_VRAM`), and the microbenchmark of a
//! raw-address lookup's memory traffic on the card: the directory read from a shared
//! (write-back, system memory) buffer or a GPU upload heap, with the fault store every
//! lane makes today or none (`VICTORY_MEMORY_FAULT_ON_MISS=1`, every page mapped).

use windows::Win32::Graphics::Direct3D::{Fxc::D3DCompile, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;

use super::dir::Directory;
use crate::host::host;

#[test]
fn a_directory_reads_back_what_it_was_filled_with_in_either_memory() {
    let Some(h) = host() else {
        return;
    };
    for vram in [false, true] {
        let Some(mut d) = Directory::new(h, 1 << 12, vram) else {
            panic!("no directory (vram {vram})");
        };
        assert_eq!(d.get(10), 0);
        d.fill(10, 0x1234, 7);
        d.fill(4094, 0xFFFF_0000, 0x3FFF);
        assert_eq!((d.get(10), d.get(11)), (7, 0x1234), "vram {vram}");
        assert_eq!(
            (d.get(4094), d.get(4095)),
            (0x3FFF, 0xFFFF_0000),
            "vram {vram}"
        );
        assert_eq!(d.get(12), 0);
        // The mapping holds the same dwords (a slow read on a write-combined heap).
        // SAFETY: inside the mapping, written above and fenced.
        let mapped = |i: usize| unsafe { d.data.add(i).read_volatile() };
        assert_eq!((mapped(10), mapped(11), mapped(4094)), (7, 0x1234, 0x3FFF));
    }
}

fn compile(hlsl: &str, defines: &[(&str, &str)]) -> Vec<u8> {
    let names: Vec<std::ffi::CString> = defines
        .iter()
        .flat_map(|(n, v)| {
            [
                std::ffi::CString::new(*n).unwrap(),
                std::ffi::CString::new(*v).unwrap(),
            ]
        })
        .collect();
    let mut macros: Vec<windows::Win32::Graphics::Direct3D::D3D_SHADER_MACRO> = names
        .chunks(2)
        .map(|p| windows::Win32::Graphics::Direct3D::D3D_SHADER_MACRO {
            Name: windows::core::PCSTR(p[0].as_ptr().cast()),
            Definition: windows::core::PCSTR(p[1].as_ptr().cast()),
        })
        .collect();
    macros.push(Default::default());
    let (mut blob, mut err): (Option<ID3DBlob>, Option<ID3DBlob>) = (None, None);
    // SAFETY: valid source, macros (null-terminated list) and entry point.
    let hr = unsafe {
        D3DCompile(
            hlsl.as_ptr().cast(),
            hlsl.len(),
            None,
            Some(macros.as_ptr()),
            None,
            windows::core::s!("main"),
            windows::core::s!("cs_5_1"),
            0,
            0,
            &mut blob,
            Some(&mut err),
        )
    };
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

const LOOKUP: &str = r#"
ByteAddressBuffer dir : register(t0);
RWByteAddressBuffer faults : register(u0);
RWByteAddressBuffer out_buf : register(u1);
[numthreads(256, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint h = id.x * 2654435761u + 12345u;
    uint acc = 0;
    [loop] for (uint i = 0; i < 16; i++) {
        h ^= h << 13; h ^= h >> 17; h ^= h << 5;
        uint page = h & PAGE_MASK;
        uint2 e = dir.Load2(page * 8);
        uint missing = e.x == 0 ? 1u : 0u;
#if STORE_ALWAYS
        faults.Store(missing != 0 ? ((page % 4095u) + 1u) * 4u : 0u, page);
#else
        [branch] if (missing != 0) { faults.Store(((page % 4095u) + 1u) * 4u, page); }
#endif
        acc += e.x + e.y;
    }
    if (acc == 0x7fffffffu) { out_buf.Store(id.x * 4, acc); }
}
"#;

/// `cargo test -p victory-gpu --release --lib memory::dir_tests::bench_raw_address_lookup -- --ignored --nocapture`
/// (the card; take the `gpu` lock).
#[test]
#[ignore = "benchmark"]
fn bench_raw_address_lookup() {
    let Some(h) = host() else {
        return;
    };
    let dev = &h.device;
    const DWORDS: u64 = (1 << 21) * 2;
    let dirs: Vec<(&str, Directory)> = [("shared (WB L0)", false), ("GPU upload (ReBAR)", true)]
        .into_iter()
        .filter_map(|(n, v)| {
            let mut d = Directory::new(h, DWORDS, v)?;
            if v && d.mirror.is_none() {
                return None;
            }
            for p in 0..(DWORDS as usize / 2 - 1) {
                d.fill(p * 2, (p as u32 & 0xF) << 12, 1 + (p as u32 % 1000));
            }
            Some((n, d))
        })
        .collect();
    let (faults, _) = h.shared_buffer(4096 * 4).unwrap();
    // SAFETY: plain D3D12 creation, dispatch and readback below; everything is kept
    // alive until the fence is reached.
    unsafe {
        let mut out: Option<ID3D12Resource> = None;
        dev.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                ..Default::default()
            },
            D3D12_HEAP_FLAG_NONE,
            &crate::texpool::buffer_desc(4 << 20, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
            D3D12_RESOURCE_STATE_COMMON,
            None,
            &mut out,
        )
        .unwrap();
        let out = out.unwrap();
        let params = [
            (D3D12_ROOT_PARAMETER_TYPE_SRV, 0),
            (D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
            (D3D12_ROOT_PARAMETER_TYPE_UAV, 1),
        ]
        .map(|(t, r)| D3D12_ROOT_PARAMETER {
            ParameterType: t,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR {
                    ShaderRegister: r,
                    RegisterSpace: 0,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        });
        let mut sig = None;
        D3D12SerializeRootSignature(
            &D3D12_ROOT_SIGNATURE_DESC {
                NumParameters: 3,
                pParameters: params.as_ptr(),
                ..Default::default()
            },
            D3D_ROOT_SIGNATURE_VERSION_1,
            &mut sig,
            None,
        )
        .unwrap();
        let sig = sig.unwrap();
        let root: ID3D12RootSignature = dev
            .CreateRootSignature(
                0,
                std::slice::from_raw_parts(
                    sig.GetBufferPointer().cast::<u8>(),
                    sig.GetBufferSize(),
                ),
            )
            .unwrap();
        let pso = |always: bool| -> ID3D12PipelineState {
            let code = compile(
                LOOKUP,
                &[
                    ("STORE_ALWAYS", if always { "1" } else { "0" }),
                    ("PAGE_MASK", "0x1FFFFEu"),
                ],
            );
            dev.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: code.as_ptr().cast(),
                    BytecodeLength: code.len(),
                },
                ..Default::default()
            })
            .unwrap()
        };
        let psos = [
            ("store every lane (today)", pso(true)),
            ("store on miss only", pso(false)),
        ];
        let queue: ID3D12CommandQueue = dev
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
            .unwrap();
        let freq = queue.GetTimestampFrequency().unwrap() as f64;
        const REPS: u32 = 20;
        let mut qh: Option<ID3D12QueryHeap> = None;
        dev.CreateQueryHeap(
            &D3D12_QUERY_HEAP_DESC {
                Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                Count: 2 * REPS,
                NodeMask: 0,
            },
            &mut qh,
        )
        .unwrap();
        let qh = qh.unwrap();
        let mut rb: Option<ID3D12Resource> = None;
        dev.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_READBACK,
                ..Default::default()
            },
            D3D12_HEAP_FLAG_NONE,
            &crate::texpool::buffer_desc(u64::from(2 * REPS) * 8, D3D12_RESOURCE_FLAG_NONE),
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
            &mut rb,
        )
        .unwrap();
        let rb = rb.unwrap();
        let fence: ID3D12Fence = dev.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let mut value = 0u64;
        eprintln!(
            "\n=== raw-address lookup: 1M threads x 16 lookups (16.8M directory reads) per dispatch ==="
        );
        for (dname, d) in &dirs {
            for (pname, p) in &psos {
                let alloc: ID3D12CommandAllocator = dev
                    .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                    .unwrap();
                let list: ID3D12GraphicsCommandList = dev
                    .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
                    .unwrap();
                list.SetComputeRootSignature(&root);
                list.SetPipelineState(p);
                list.SetComputeRootShaderResourceView(0, d.gpu);
                list.SetComputeRootUnorderedAccessView(1, faults.GetGPUVirtualAddress());
                list.SetComputeRootUnorderedAccessView(2, out.GetGPUVirtualAddress());
                for r in 0..REPS {
                    list.EndQuery(&qh, D3D12_QUERY_TYPE_TIMESTAMP, 2 * r);
                    list.Dispatch(4096, 1, 1);
                    list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                        ..Default::default()
                    }]);
                    list.EndQuery(&qh, D3D12_QUERY_TYPE_TIMESTAMP, 2 * r + 1);
                }
                list.ResolveQueryData(&qh, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2 * REPS, &rb, 0);
                list.Close().unwrap();
                queue.ExecuteCommandLists(&[Some(windows::core::Interface::cast(&list).unwrap())]);
                value += 1;
                queue.Signal(&fence, value).unwrap();
                while fence.GetCompletedValue() < value {
                    std::thread::yield_now();
                }
                let mut ptr = std::ptr::null_mut();
                rb.Map(0, None, Some(&mut ptr)).unwrap();
                let ts = std::slice::from_raw_parts(ptr.cast::<u64>(), 2 * REPS as usize);
                let mut ms: Vec<f64> = (2..REPS as usize)
                    .map(|r| (ts[2 * r + 1] - ts[2 * r]) as f64 / freq * 1e3)
                    .collect();
                rb.Unmap(0, None);
                ms.sort_by(f64::total_cmp);
                eprintln!(
                    "{dname:<20} {pname:<26} median {:7.3} ms  min {:7.3} ms",
                    ms[ms.len() / 2],
                    ms[0]
                );
            }
        }
    }
}
