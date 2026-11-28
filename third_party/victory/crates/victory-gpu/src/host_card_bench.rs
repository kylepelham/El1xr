//! RTX 5090 microbenchmark for `CARD_COMPARE`, `card sync copies`, and
//! `CARD_PATCH` (`critpath`, #88). Run with:
//! `cargo test --manifest-path third_party/victory/Cargo.toml -p victory-gpu --lib bench_card_check_and_sync_on_card -- --ignored --nocapture`

use super::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

fn create_uav_buf(device: &ID3D12Device, size: u64) -> ID3D12Resource {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut r: Option<ID3D12Resource> = None;
    unsafe {
        device
            .CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut r,
            )
            .expect("create_uav_buf")
    };
    r.unwrap()
}

fn create_readback_buf(device: &ID3D12Device, size: u64) -> (ID3D12Resource, *mut u8) {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_READBACK,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut r: Option<ID3D12Resource> = None;
    let mut p = std::ptr::null_mut();
    unsafe {
        device
            .CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut r,
            )
            .expect("create_readback_buf");
        let r = r.unwrap();
        r.Map(0, None, Some(&mut p)).expect("map readback");
        (r, p as *mut u8)
    }
}

fn uav_barrier(res: Option<&ID3D12Resource>) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                pResource: std::mem::ManuallyDrop::new(res.cloned()),
            }),
        },
    }
}

fn tr_barrier(
    res: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: std::mem::ManuallyDrop::new(Some(res.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

fn build_pso(
    device: &ID3D12Device,
    hlsl: &str,
    _params: &[D3D12_ROOT_PARAMETER],
) -> (ID3D12RootSignature, ID3D12PipelineState) {
    use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
    use windows::Win32::Graphics::Direct3D::ID3DBlob;
    let mut code: Option<ID3DBlob> = None;
    unsafe {
        D3DCompile(
            hlsl.as_ptr().cast(),
            hlsl.len(),
            windows::core::s!("bench"),
            None,
            None,
            windows::core::s!("main"),
            windows::core::s!("cs_5_1"),
            0,
            0,
            &mut code,
            None,
        )
        .expect("D3DCompile");
        let code = code.unwrap();
        let bytes = std::slice::from_raw_parts(
            code.GetBufferPointer().cast::<u8>(),
            code.GetBufferSize(),
        );
        let rs: ID3D12RootSignature = device.CreateRootSignature(0, bytes).expect("create rs");
        let pso: ID3D12PipelineState = device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::ManuallyDrop::new(Some(rs.clone())),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: bytes.as_ptr().cast(),
                    BytecodeLength: bytes.len(),
                },
                ..Default::default()
            })
            .expect("create pso");
        (rs, pso)
    }
}

fn rp_consts(n: u32) -> D3D12_ROOT_PARAMETER {
    D3D12_ROOT_PARAMETER {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        Anonymous: D3D12_ROOT_PARAMETER_0 {
            Constants: D3D12_ROOT_CONSTANTS {
                ShaderRegister: 0,
                RegisterSpace: 0,
                Num32BitValues: n,
            },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    }
}

fn rp_srv(reg: u32) -> D3D12_ROOT_PARAMETER {
    D3D12_ROOT_PARAMETER {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
        Anonymous: D3D12_ROOT_PARAMETER_0 {
            Descriptor: D3D12_ROOT_DESCRIPTOR {
                ShaderRegister: reg,
                RegisterSpace: 0,
            },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    }
}

fn rp_uav(reg: u32) -> D3D12_ROOT_PARAMETER {
    D3D12_ROOT_PARAMETER {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
        Anonymous: D3D12_ROOT_PARAMETER_0 {
            Descriptor: D3D12_ROOT_DESCRIPTOR {
                ShaderRegister: reg,
                RegisterSpace: 0,
            },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    }
}

#[test]
#[ignore]
fn bench_card_check_and_sync_on_card() {
    let host = host().expect("host on real card");
    eprintln!("adapter: {:?}", adapter_summary());
    let device = &host.device;
    let queue = &host.queue;

    let freq = unsafe { queue.GetTimestampFrequency().expect("freq") } as f64;
    let qheap: ID3D12QueryHeap = unsafe {
        let mut q = None;
        device
            .CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC {
                    Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                    Count: 4,
                    NodeMask: 0,
                },
                &mut q,
            )
            .expect("qheap");
        q.unwrap()
    };
    let (qbuf, qptr) = create_readback_buf(device, 64);
    let fence: ID3D12Fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap() };
    let event = unsafe { CreateEventW(None, false, false, None).unwrap() };
    let alloc: ID3D12CommandAllocator = unsafe {
        device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            .unwrap()
    };
    let list: ID3D12GraphicsCommandList = unsafe {
        device
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
            .unwrap()
    };
    unsafe { list.Close().unwrap() };

    let mut fval = 0u64;
    let mut time_gpu = |runs: usize,
                        mut before_run: Box<dyn FnMut(usize)>,
                        mut record: Box<dyn FnMut(&ID3D12GraphicsCommandList)>|
     -> (f64, f64, f64) {
        let mut samples = Vec::with_capacity(runs);
        let mut cpu_samples = Vec::with_capacity(runs);
        for i in 0..runs + 2 {
            let t0 = std::time::Instant::now();
            before_run(i);
            let cpu_ms = t0.elapsed().as_secs_f64() * 1000.0;
            unsafe {
                alloc.Reset().unwrap();
                list.Reset(&alloc, None).unwrap();
                list.EndQuery(&qheap, D3D12_QUERY_TYPE_TIMESTAMP, 0);
                record(&list);
                list.EndQuery(&qheap, D3D12_QUERY_TYPE_TIMESTAMP, 1);
                list.ResolveQueryData(&qheap, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &qbuf, 0);
                list.Close().unwrap();
                let cl: ID3D12CommandList = list.cast().unwrap();
                queue.ExecuteCommandLists(&[Some(cl)]);
                fval += 1;
                queue.Signal(&fence, fval).unwrap();
                fence.SetEventOnCompletion(fval, event).unwrap();
                WaitForSingleObject(event, INFINITE);
                let ts = std::slice::from_raw_parts(qptr as *const u64, 2);
                let ms = (ts[1].wrapping_sub(ts[0])) as f64 / freq * 1000.0;
                if i >= 2 {
                    samples.push(ms);
                    cpu_samples.push(cpu_ms);
                }
            }
        }
        samples.sort_by(|a, b| a.total_cmp(b));
        cpu_samples.sort_by(|a, b| a.total_cmp(b));
        (
            samples[samples.len() / 2],
            samples[0],
            cpu_samples[cpu_samples.len() / 2],
        )
    };

    // =========================================================================
    // PART 1: CARD SYNC COPIES — COLD CPU-WRITTEN (31 MiB fresh every run!)
    // =========================================================================
    let copy_lists = 22usize;
    let copies_per_list = 22usize;
    let total_copies = copy_lists * copies_per_list; // 484
    let piece = 65_536u64;
    let sync_size = total_copies as u64 * piece; // 31.7 MiB

    // Use a 64 MiB source in regular CPU RAM to copy from (like title memory -> staging/upload)
    let title_ram = vec![0x5Au8; sync_size as usize];

    let (src_shared, src_shared_p) = host.shared_buffer(sync_size).expect("src_shared");
    let (src_upload, src_upload_p) = host.upload_buffer(sync_size).expect("src_upload");
    let src_rebar = host.gpu_upload_buffer(sync_size);
    let dst_vram = create_uav_buf(device, sync_size);

    eprintln!(
        "=== COLD CPU-WRITTEN CARD SYNC COPIES ({:.2} MiB, 484 x 64K) ===",
        sync_size as f64 / 1048576.0
    );
    eprintln!(
        "gpu_upload_buffer (ReBAR) available: {}",
        src_rebar.is_some()
    );

    // 1a. Warm shared_buffer vs warm upload_buffer (no CPU write between runs)
    let (m, b, _) = time_gpu(
        9,
        Box::new(|_| {}),
        Box::new(|l| unsafe {
            for c in 0..total_copies {
                let off = c as u64 * piece;
                l.CopyBufferRegion(&dst_vram, off, &src_shared, off, piece);
            }
        }),
    );
    eprintln!("S0w WARM shared_buffer (WB L0) DirectQ:      gpu med {m:.3} ms  best {b:.3} ms");

    let (m, b, _) = time_gpu(
        9,
        Box::new(|_| {}),
        Box::new(|l| unsafe {
            for c in 0..total_copies {
                let off = c as u64 * piece;
                l.CopyBufferRegion(&dst_vram, off, &src_upload, off, piece);
            }
        }),
    );
    eprintln!("S1w WARM upload_buffer (WC L0) DirectQ:      gpu med {m:.3} ms  best {b:.3} ms");

    // 1b. COLD CPU-written shared_buffer (CPU memcpy from title_ram -> src_shared before EVERY run!)
    let (m, b, cpu) = time_gpu(
        9,
        Box::new({
            let title = title_ram.as_ptr();
            let dst = src_shared_p;
            let len = sync_size as usize;
            move |iter| unsafe {
                std::ptr::copy_nonoverlapping(title, dst, len);
                *dst = iter as u8;
            }
        }),
        Box::new(|l| unsafe {
            for c in 0..total_copies {
                let off = c as u64 * piece;
                l.CopyBufferRegion(&dst_vram, off, &src_shared, off, piece);
            }
        }),
    );
    eprintln!(
        "S0c COLD shared_buffer (WB L0) DirectQ:      gpu med {m:.3} ms  best {b:.3} ms  (cpu memcpy {cpu:.3} ms)"
    );

    // 1c. COLD CPU-written upload_buffer (CPU memcpy from title_ram -> src_upload before EVERY run!)
    let (m, b, cpu) = time_gpu(
        9,
        Box::new({
            let title = title_ram.as_ptr();
            let dst = src_upload_p;
            let len = sync_size as usize;
            move |iter| unsafe {
                std::ptr::copy_nonoverlapping(title, dst, len);
                *dst = iter as u8;
            }
        }),
        Box::new(|l| unsafe {
            for c in 0..total_copies {
                let off = c as u64 * piece;
                l.CopyBufferRegion(&dst_vram, off, &src_upload, off, piece);
            }
        }),
    );
    eprintln!(
        "S1c COLD upload_buffer (WC L0) DirectQ:      gpu med {m:.3} ms  best {b:.3} ms  (cpu memcpy {cpu:.3} ms)"
    );

    // 1d. COLD CPU-written upload_buffer, 22 coalesced 1.4 MiB copies
    let (m, b, cpu) = time_gpu(
        9,
        Box::new({
            let title = title_ram.as_ptr();
            let dst = src_upload_p;
            let len = sync_size as usize;
            move |iter| unsafe {
                std::ptr::copy_nonoverlapping(title, dst, len);
                *dst = iter as u8;
            }
        }),
        Box::new(|l| unsafe {
            let chunk = copies_per_list as u64 * piece;
            for c in 0..copy_lists {
                let off = c as u64 * chunk;
                l.CopyBufferRegion(&dst_vram, off, &src_upload, off, chunk);
            }
        }),
    );
    eprintln!(
        "S2c COLD upload_buffer (WC L0) 22x1.4M:      gpu med {m:.3} ms  best {b:.3} ms  (cpu memcpy {cpu:.3} ms)"
    );

    // 1e. COLD CPU-written gpu_upload_buffer (ReBAR VRAM) if supported
    if let Some((src_rb, src_rb_p)) = &src_rebar {
        let (m, b, cpu) = time_gpu(
            9,
            Box::new({
                let title = title_ram.as_ptr();
                let dst = *src_rb_p;
                let len = sync_size as usize;
                move |iter| unsafe {
                    std::ptr::copy_nonoverlapping(title, dst, len);
                    *dst = iter as u8;
                }
            }),
            Box::new(|l| unsafe {
                for c in 0..total_copies {
                    let off = c as u64 * piece;
                    l.CopyBufferRegion(&dst_vram, off, src_rb, off, piece);
                }
            }),
        );
        eprintln!(
            "S3c COLD gpu_upload_buffer (ReBAR) DirectQ:  gpu med {m:.3} ms  best {b:.3} ms  (cpu memcpy {cpu:.3} ms)"
        );
    }

    // 1f. COLD CPU-written shared vs upload on Copy Queue (wall time)
    let copy_q: ID3D12CommandQueue = unsafe {
        device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_COPY,
                ..Default::default()
            })
            .unwrap()
    };
    let copy_alloc: ID3D12CommandAllocator = unsafe {
        device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)
            .unwrap()
    };
    let copy_list: ID3D12GraphicsCommandList = unsafe {
        device
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &copy_alloc, None)
            .unwrap()
    };
    unsafe { copy_list.Close().unwrap() };
    let copy_fence: ID3D12Fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap() };
    let copy_ev = unsafe { CreateEventW(None, false, false, None).unwrap() };
    let mut copy_val = 0u64;
    let mut time_copy_q = |src: &ID3D12Resource, dst_p: *mut u8| -> (f64, f64) {
        let mut s = Vec::new();
        for i in 0..11 {
            unsafe {
                std::ptr::copy_nonoverlapping(title_ram.as_ptr(), dst_p, sync_size as usize);
                *dst_p = i as u8;
                copy_alloc.Reset().unwrap();
                copy_list.Reset(&copy_alloc, None).unwrap();
                for c in 0..total_copies {
                    let off = c as u64 * piece;
                    copy_list.CopyBufferRegion(&dst_vram, off, src, off, piece);
                }
                copy_list.Close().unwrap();
                let cl: ID3D12CommandList = copy_list.cast().unwrap();
                let t0 = std::time::Instant::now();
                copy_q.ExecuteCommandLists(&[Some(cl)]);
                copy_val += 1;
                copy_q.Signal(&copy_fence, copy_val).unwrap();
                copy_fence.SetEventOnCompletion(copy_val, copy_ev).unwrap();
                WaitForSingleObject(copy_ev, INFINITE);
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                if i >= 2 {
                    s.push(ms);
                }
            }
        }
        s.sort_by(|a, b| a.total_cmp(b));
        (s[s.len() / 2], s[0])
    };
    let (m, b) = time_copy_q(&src_shared, src_shared_p);
    eprintln!("SC0 COLD shared_buffer (WB L0) CopyQueue:    wall med {m:.3} ms  best {b:.3} ms");
    let (m, b) = time_copy_q(&src_upload, src_upload_p);
    eprintln!("SC1 COLD upload_buffer (WC L0) CopyQueue:    wall med {m:.3} ms  best {b:.3} ms");

    // =========================================================================
    // PART 2: CARD_COMPARE — per-resource UAV barrier vs uav_all + piece-skip scaling
    // =========================================================================
    let num_pieces = 16_808u32;
    let buf_bytes = num_pieces as u64 * 65_536;
    let now_buf = create_uav_buf(device, buf_bytes);
    let hashes_buf = create_uav_buf(device, num_pieces as u64 * 8);
    let (differs_l0, _) = host
        .shared_buffer(num_pieces as u64 * 4)
        .expect("differs_l0");
    let snaps_buf = create_uav_buf(device, 64 + 4096 * 65_536);

    let (rs_old, pso_old) = build_pso(
        device,
        &format!("#define SNAP 1
{CARD_COMPARE}"),
        &[rp_consts(8), rp_srv(0), rp_uav(0), rp_uav(1), rp_uav(2)],
    );

    eprintln!("=== CARD_COMPARE BARRIER & SKIP SCALING ===");
    let lists = 22u32;
    let per_list = 764u32;
    let disps = 19u32;

    let mut run_cmp = |frac_num: u32, frac_den: u32, per_res_uav: Option<bool>| -> (f64, f64) {
        let time_fn = |l: &ID3D12GraphicsCommandList| unsafe {
            let active_per_list = (per_list * frac_num / frac_den).max(1);
            let active_disps = (disps * frac_num / frac_den).max(1);
            let chunk = (active_per_list / active_disps).max(1);
            for li in 0..lists {
                match per_res_uav {
                    Some(false) => l.ResourceBarrier(&[uav_barrier(None)]),
                    Some(true) => l.ResourceBarrier(&[uav_barrier(Some(&now_buf))]),
                    None => {}
                }
                l.SetComputeRootSignature(&rs_old);
                l.SetPipelineState(&pso_old);
                l.SetComputeRootShaderResourceView(1, now_buf.GetGPUVirtualAddress());
                l.SetComputeRootUnorderedAccessView(2, hashes_buf.GetGPUVirtualAddress());
                l.SetComputeRootUnorderedAccessView(3, differs_l0.GetGPUVirtualAddress());
                l.SetComputeRootUnorderedAccessView(4, snaps_buf.GetGPUVirtualAddress());
                let base = li * per_list;
                let mut done = 0u32;
                while done < active_per_list {
                    let n = chunk.min(active_per_list - done);
                    let c = [
                        base + done,
                        0u32,
                        buf_bytes as u32,
                        n,
                        (base + done) * 4,
                        2u32,
                        0u32,
                        4096u32,
                    ];
                    l.SetComputeRoot32BitConstants(0, 8, c.as_ptr().cast(), 0);
                    l.Dispatch(n, 1, 1);
                    done += n;
                }
            }
        };
        let mut s = Vec::new();
        for i in 0..11 {
            unsafe {
                alloc.Reset().unwrap();
                list.Reset(&alloc, None).unwrap();
                list.EndQuery(&qheap, D3D12_QUERY_TYPE_TIMESTAMP, 0);
                time_fn(&list);
                list.EndQuery(&qheap, D3D12_QUERY_TYPE_TIMESTAMP, 1);
                list.ResolveQueryData(&qheap, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &qbuf, 0);
                list.Close().unwrap();
                let cl: ID3D12CommandList = list.cast().unwrap();
                queue.ExecuteCommandLists(&[Some(cl)]);
                fval += 1;
                queue.Signal(&fence, fval).unwrap();
                fence.SetEventOnCompletion(fval, event).unwrap();
                WaitForSingleObject(event, INFINITE);
                let ts = std::slice::from_raw_parts(qptr as *const u64, 2);
                let ms = (ts[1].wrapping_sub(ts[0])) as f64 / freq * 1000.0;
                if i >= 2 {
                    s.push(ms);
                }
            }
        }
        s.sort_by(|a, b| a.total_cmp(b));
        (s[s.len() / 2], s[0])
    };

    let (m, b) = run_cmp(100, 100, Some(false));
    eprintln!("C100 100% pieces + uav_all():          med {m:.3} ms  best {b:.3} ms");
    let (m, b) = run_cmp(100, 100, Some(true));
    eprintln!("C100 100% pieces + uav(now_buf):       med {m:.3} ms  best {b:.3} ms");
    let (m, b) = run_cmp(50, 100, Some(false));
    eprintln!("C50   50% pieces (skip 50% WC):        med {m:.3} ms  best {b:.3} ms");
    let (m, b) = run_cmp(30, 100, Some(false));
    eprintln!("C30   30% pieces (skip 70% WC):        med {m:.3} ms  best {b:.3} ms");
    let (m, b) = run_cmp(20, 100, Some(false));
    eprintln!("C20   20% pieces (skip 80% WC):        med {m:.3} ms  best {b:.3} ms");
    let _ = tr_barrier;
}
