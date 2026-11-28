//! (entryhitch, #16) What a fresh table's slot costs made and copied: the
//! driver's view calls against `CopyDescriptorsSimple`, and the view
//! cache's whole hit path against `make`. CPU-only descriptor writes on the
//! host device (nothing submitted). Run alone:
//! `cargo test -p victory-gpu --release --lib view_cache::bench -- --ignored --nocapture`.

use super::*;
use windows::Win32::Graphics::Dxgi::Common::*;

const SLOTS: u32 = 4096;
const ROUNDS: u32 = 200_000;

fn cpu_heap(device: &ID3D12Device) -> (ID3D12DescriptorHeap, usize, usize) {
    // SAFETY: plain object creation and queries; a heap the card does not see.
    unsafe {
        let heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: SLOTS,
                ..Default::default()
            })
            .unwrap();
        let cpu = heap.GetCPUDescriptorHandleForHeapStart().ptr;
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
            as usize;
        (heap, cpu, step)
    }
}

fn committed(device: &ID3D12Device, desc: &D3D12_RESOURCE_DESC) -> ID3D12Resource {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: a valid description and output.
    unsafe {
        device
            .CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut made,
            )
            .unwrap();
    }
    made.unwrap()
}

/// Median ns per call of `f(slot)` over 9 timed passes.
fn ns_per(mut f: impl FnMut(D3D12_CPU_DESCRIPTOR_HANDLE), cpu: usize, step: usize) -> f64 {
    let mut passes = Vec::new();
    for pass in 0..10 {
        let started = std::time::Instant::now();
        for i in 0..ROUNDS {
            f(D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: cpu + (i % SLOTS) as usize * step,
            });
        }
        if pass > 0 {
            passes.push(started.elapsed().as_nanos() as f64 / f64::from(ROUNDS));
        }
    }
    passes.sort_by(f64::total_cmp);
    passes[passes.len() / 2]
}

#[test]
#[ignore = "timing; run alone"]
fn table_slot_costs() {
    let Some(host) = crate::host::host() else {
        return;
    };
    let device = &host.device;
    let (_heap, cpu, step) = cpu_heap(device);
    let (_src_heap, src, _) = cpu_heap(device);
    let texture = committed(
        device,
        &D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 1024,
            Height: 1024,
            DepthOrArraySize: 1,
            MipLevels: 11,
            Format: DXGI_FORMAT_BC1_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..Default::default()
        },
    );
    let buffer = committed(
        device,
        &D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: 1 << 20,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        },
    );
    let tex_srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_BC1_UNORM,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV {
                MostDetailedMip: 2,
                MipLevels: u32::MAX,
                PlaneSlice: 0,
                ResourceMinLODClamp: 0.0,
            },
        },
    };
    let buf_srv = |format, flags, first| D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Buffer: D3D12_BUFFER_SRV {
                FirstElement: first,
                NumElements: 4096,
                StructureByteStride: 0,
                Flags: flags,
            },
        },
    };
    let raw = buf_srv(DXGI_FORMAT_R32_TYPELESS, D3D12_BUFFER_SRV_FLAG_RAW, 64);
    let typed = buf_srv(
        DXGI_FORMAT_R32G32B32A32_FLOAT,
        D3D12_BUFFER_SRV_FLAG_NONE,
        16,
    );
    let uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: DXGI_FORMAT_R32_TYPELESS,
        ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
            Buffer: D3D12_BUFFER_UAV {
                FirstElement: 0,
                NumElements: 4096,
                StructureByteStride: 0,
                CounterOffsetInBytes: 0,
                Flags: D3D12_BUFFER_UAV_FLAG_RAW,
            },
        },
    };
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    let null = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV {
                MipLevels: 1,
                ..Default::default()
            },
        },
    };
    let src0 = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: src };
    // SAFETY (every call below): live resources, slots of our CPU heaps.
    unsafe {
        device.CreateShaderResourceView(&texture, Some(&tex_srv), src0);
        let rows = [
            (
                "texture SRV (driver)",
                ns_per(
                    |at| device.CreateShaderResourceView(&texture, Some(&tex_srv), at),
                    cpu,
                    step,
                ),
            ),
            (
                "buffer SRV raw (driver)",
                ns_per(
                    |at| device.CreateShaderResourceView(&buffer, Some(&raw), at),
                    cpu,
                    step,
                ),
            ),
            (
                "buffer SRV typed (driver)",
                ns_per(
                    |at| device.CreateShaderResourceView(&buffer, Some(&typed), at),
                    cpu,
                    step,
                ),
            ),
            (
                "buffer UAV raw (driver)",
                ns_per(
                    |at| device.CreateUnorderedAccessView(&buffer, None, Some(&uav), at),
                    cpu,
                    step,
                ),
            ),
            (
                "CBV (driver)",
                ns_per(
                    |at| {
                        device.CreateConstantBufferView(
                            Some(&D3D12_CONSTANT_BUFFER_VIEW_DESC {
                                BufferLocation: gpu + 256,
                                SizeInBytes: 512,
                            }),
                            at,
                        )
                    },
                    cpu,
                    step,
                ),
            ),
            (
                "null SRV (driver)",
                ns_per(
                    |at| device.CreateShaderResourceView(None, Some(&null), at),
                    cpu,
                    step,
                ),
            ),
            (
                "CopyDescriptorsSimple(1)",
                ns_per(
                    |at| {
                        device.CopyDescriptorsSimple(
                            1,
                            at,
                            src0,
                            D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                        )
                    },
                    cpu,
                    step,
                ),
            ),
        ];
        for (name, ns) in rows {
            println!("TABLE_SLOT_BENCH,{name},{ns:.1}");
        }
        // Eight slots in one call, per slot.
        let eight = ns_per(
            |at| {
                let at = D3D12_CPU_DESCRIPTOR_HANDLE {
                    ptr: cpu + (at.ptr - cpu) / step / 8 * 8 * step,
                };
                device.CopyDescriptorsSimple(8, at, src0, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
            },
            cpu,
            step,
        ) / 8.0;
        println!("TABLE_SLOT_BENCH,CopyDescriptorsSimple(8) per slot,{eight:.1}");
        // Eight scattered source slots into one contiguous 8-slot destination run.
        let scattered_srcs = [
            D3D12_CPU_DESCRIPTOR_HANDLE { ptr: src + 0 * step },
            D3D12_CPU_DESCRIPTOR_HANDLE { ptr: src + 3 * step },
            D3D12_CPU_DESCRIPTOR_HANDLE { ptr: src + 7 * step },
            D3D12_CPU_DESCRIPTOR_HANDLE { ptr: src + 11 * step },
            D3D12_CPU_DESCRIPTOR_HANDLE { ptr: src + 2 * step },
            D3D12_CPU_DESCRIPTOR_HANDLE { ptr: src + 15 * step },
            D3D12_CPU_DESCRIPTOR_HANDLE { ptr: src + 5 * step },
            D3D12_CPU_DESCRIPTOR_HANDLE { ptr: src + 9 * step },
        ];
        let src_ones = [1u32; 8];
        let dst_size = [8u32; 1];
        let gathered = ns_per(
            |at| {
                let at = D3D12_CPU_DESCRIPTOR_HANDLE {
                    ptr: cpu + (at.ptr - cpu) / step / 8 * 8 * step,
                };
                device.CopyDescriptors(
                    1,
                    &at,
                    Some(dst_size.as_ptr()),
                    8,
                    scattered_srcs.as_ptr(),
                    Some(src_ones.as_ptr()),
                    D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                )
            },
            cpu,
            step,
        ) / 8.0;
        println!("TABLE_SLOT_BENCH,CopyDescriptors(1x8 scattered) per slot,{gathered:.1}");
    }
    // Our paths: `make` of a title texture's view against the cache's hit.
    let Some(cache) = cache() else {
        return;
    };
    let to = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: src };
    let image = crate::resource::test_lazy_texture();
    let view = View::Shader(image as usize, None);
    let key = [super::super::VIEW_TAG, 0x7c_0002, 78];
    cache.copy(&view, key, to).unwrap();
    let made = ns_per(|at| drop(make(&view, at)), cpu, step);
    let hit = ns_per(|at| drop(cache.copy(&view, key, at)), cpu, step);
    println!("TABLE_SLOT_BENCH,make texture view (ours),{made:.1}");
    println!("TABLE_SLOT_BENCH,view cache hit texture (ours),{hit:.1}");
    let title = super::tests::TitleBuffer::new(0x7e57_be01);
    let (view, key) = title.view();
    cache.copy_buffer(&view, key, to).unwrap();
    let made = ns_per(|at| drop(make(&view, at)), cpu, step);
    let hit = ns_per(|at| drop(cache.copy_buffer(&view, key, at)), cpu, step);
    println!("TABLE_SLOT_BENCH,make placed buffer view (ours),{made:.1}");
    println!("TABLE_SLOT_BENCH,view cache hit placed buffer (ours),{hit:.1}");
    // Per-list view memo (`VICTORY_TABLE_VIEW_MEMO=1`): 1-slot hit, 8-slot contiguous
    // batch, and 8-slot scattered batch, for both texture SRVs and placed buffer SRVs.
    let Some(mut memo) = super::super::view_memo::ViewMemo::new() else {
        drop(title);
        crate::resource::test_release_texture(image);
        return;
    };
    let mut batch = super::super::view_memo::CopyBatch::new();
    let tex_view = View::Shader(image as usize, None);
    let tex_keys: [[u32; 3]; 8] = std::array::from_fn(|i| [super::super::VIEW_TAG, 0x7c_1000 + i as u32, 91]);
    for (i, &k) in tex_keys.iter().enumerate() {
        memo.resolve_slot(
            1,
            k,
            &tex_view,
            i as u32,
            D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu + i * step },
            &mut batch,
            true,
            true,
            |b, sb, ss| b.flush_raw(device, cpu, step, sb, ss),
            |_| {},
        );
    }
    batch.flush_raw(device, cpu, step, memo.start, memo.step);
    let memo_tex_1 = ns_per(
        |at| {
            let idx = ((at.ptr - cpu) / step) as u32;
            memo.resolve_slot(
                1,
                tex_keys[0],
                &tex_view,
                idx,
                at,
                &mut batch,
                true,
                true,
                |b, sb, ss| b.flush_raw(device, cpu, step, sb, ss),
                |_| {},
            );
            batch.flush_raw(device, cpu, step, memo.start, memo.step);
        },
        cpu,
        step,
    );
    let memo_tex_8_contig = ns_per(
        |at| {
            let base_idx = (((at.ptr - cpu) / step) / 8 * 8) as u32;
            for k in 0..8u32 {
                let dst = base_idx + k;
                memo.resolve_slot(
                    1,
                    tex_keys[k as usize],
                    &tex_view,
                    dst,
                    D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu + dst as usize * step },
                    &mut batch,
                    true,
                    true,
                    |b, sb, ss| b.flush_raw(device, cpu, step, sb, ss),
                    |_| {},
                );
            }
            batch.flush_raw(device, cpu, step, memo.start, memo.step);
        },
        cpu,
        step,
    ) / 8.0;
    let scatter_order = [0usize, 3, 6, 1, 4, 7, 2, 5];
    let memo_tex_8_scat = ns_per(
        |at| {
            let base_idx = (((at.ptr - cpu) / step) / 8 * 8) as u32;
            for (k, &src_k) in scatter_order.iter().enumerate() {
                let dst = base_idx + k as u32;
                memo.resolve_slot(
                    1,
                    tex_keys[src_k],
                    &tex_view,
                    dst,
                    D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu + dst as usize * step },
                    &mut batch,
                    true,
                    true,
                    |b, sb, ss| b.flush_raw(device, cpu, step, sb, ss),
                    |_| {},
                );
            }
            batch.flush_raw(device, cpu, step, memo.start, memo.step);
        },
        cpu,
        step,
    ) / 8.0;
    println!("TABLE_SLOT_BENCH,view cache + memo hit texture 1-slot (ours),{memo_tex_1:.1}");
    println!("TABLE_SLOT_BENCH,view cache + memo hit texture 8-contig/slot (ours),{memo_tex_8_contig:.1}");
    println!("TABLE_SLOT_BENCH,view cache + memo hit texture 8-scattered/slot (ours),{memo_tex_8_scat:.1}");

    let buf_keys: [[u32; 3]; 8] = std::array::from_fn(|i| [super::super::VIEW_TAG, 0x7c_2000 + i as u32, 92]);
    for (i, &k) in buf_keys.iter().enumerate() {
        memo.resolve_slot(
            1,
            k,
            &view,
            i as u32,
            D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu + i * step },
            &mut batch,
            true,
            true,
            |b, sb, ss| b.flush_raw(device, cpu, step, sb, ss),
            |_| {},
        );
    }
    batch.flush_raw(device, cpu, step, memo.start, memo.step);
    let memo_buf_1 = ns_per(
        |at| {
            let idx = ((at.ptr - cpu) / step) as u32;
            memo.resolve_slot(
                1,
                buf_keys[0],
                &view,
                idx,
                at,
                &mut batch,
                true,
                true,
                |b, sb, ss| b.flush_raw(device, cpu, step, sb, ss),
                |_| {},
            );
            batch.flush_raw(device, cpu, step, memo.start, memo.step);
        },
        cpu,
        step,
    );
    let memo_buf_8_contig = ns_per(
        |at| {
            let base_idx = (((at.ptr - cpu) / step) / 8 * 8) as u32;
            for k in 0..8u32 {
                let dst = base_idx + k;
                memo.resolve_slot(
                    1,
                    buf_keys[k as usize],
                    &view,
                    dst,
                    D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu + dst as usize * step },
                    &mut batch,
                    true,
                    true,
                    |b, sb, ss| b.flush_raw(device, cpu, step, sb, ss),
                    |_| {},
                );
            }
            batch.flush_raw(device, cpu, step, memo.start, memo.step);
        },
        cpu,
        step,
    ) / 8.0;
    let memo_buf_8_scat = ns_per(
        |at| {
            let base_idx = (((at.ptr - cpu) / step) / 8 * 8) as u32;
            for (k, &src_k) in scatter_order.iter().enumerate() {
                let dst = base_idx + k as u32;
                memo.resolve_slot(
                    1,
                    buf_keys[src_k],
                    &view,
                    dst,
                    D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu + dst as usize * step },
                    &mut batch,
                    true,
                    true,
                    |b, sb, ss| b.flush_raw(device, cpu, step, sb, ss),
                    |_| {},
                );
            }
            batch.flush_raw(device, cpu, step, memo.start, memo.step);
        },
        cpu,
        step,
    ) / 8.0;
    println!("TABLE_SLOT_BENCH,view cache + memo hit placed buffer 1-slot (ours),{memo_buf_1:.1}");
    println!("TABLE_SLOT_BENCH,view cache + memo hit placed buffer 8-contig/slot (ours),{memo_buf_8_contig:.1}");
    println!("TABLE_SLOT_BENCH,view cache + memo hit placed buffer 8-scattered/slot (ours),{memo_buf_8_scat:.1}");
    drop(memo);
    drop(title);
    crate::resource::test_release_texture(image);
}


/// Median ns per op over 9 timed passes of `$iters` ops (`$setup` runs before
/// each pass, `$teardown` after, both outside the timer).
macro_rules! median_ns {
    ($iters:expr, $setup:expr, |$i:ident| $op:expr, $teardown:expr) => {{
        let iters: u32 = $iters;
        let mut passes = Vec::new();
        for pass in 0..10 {
            $setup;
            let started = std::time::Instant::now();
            for $i in 0..iters {
                $op;
            }
            let elapsed = started.elapsed().as_nanos() as f64;
            $teardown;
            if pass > 0 {
                passes.push(elapsed / f64::from(iters));
            }
        }
        passes.sort_by(f64::total_cmp);
        passes[passes.len() / 2]
    }};
}

#[test]
#[ignore = "timing; run alone"]
fn fresh_table_cut_costs() {
    use super::super::{fast_alloc, view_memo};
    use crate::table_cbv_fast::{self, PendingCbvFills, TableCbvSlab};

    let Some(h) = crate::host::host() else {
        return;
    };
    let Some(heap) = HostHeap::new(false, 64) else {
        return;
    };
    let heap_addr = std::ptr::from_ref(&heap) as usize;
    let list = h.new_list().unwrap();

    // 1. Null descriptors: old `host.make_null` vs `fast_alloc` 1-slot & 8-slot run.
    let null_base = heap.dynamic(8).unwrap();
    let null_old = median_ns!(50_000, {}, |i| heap.make_null(null_base + (i & 7)), {});
    let null_fast_1 = median_ns!(
        50_000,
        {},
        |i| {
            fast_alloc::copy_null_tex2d(heap.cpu(null_base + (i & 7)));
        },
        {}
    );
    let null_fast_8_per_slot = median_ns!(
        50_000,
        {},
        |_i| heap.make_null_dynamic_run(null_base, 8),
        {}
    ) / 8.0;
    heap.release_many(heap.id(), &[(null_base, 8)]);
    println!("CUT_BENCH,null 1-slot old (make_null),{null_old:.1}");
    println!("CUT_BENCH,null 1-slot fast (copy_null_tex2d),{null_fast_1:.1}");
    println!("CUT_BENCH,null 8-run fast per slot (make_null_dynamic_run),{null_fast_8_per_slot:.1}");

    // 2. Dynamic allocation (8-slot table): old `host.dynamic(8)` vs `DynamicChunk::alloc_fast(8)`.
    const DYN_ITERS: u32 = 4_000;
    let mut old_ranges: Vec<(u32, u32)> = Vec::with_capacity(DYN_ITERS as usize);
    let dyn_old = median_ns!(
        DYN_ITERS,
        old_ranges.clear(),
        |_i| {
            let first = heap.dynamic(8).unwrap();
            old_ranges.push((first, 8));
        },
        heap.release_many(heap.id(), &old_ranges)
    );
    let mut dyn_chunk = fast_alloc::DynamicChunk::default();
    let mut chunk_entries: Vec<(usize, u64, u32, u32)> = Vec::with_capacity(64);
    let dyn_fast = median_ns!(
        DYN_ITERS,
        {
            dyn_chunk.clear();
            chunk_entries.clear();
        },
        |_i| {
            let _ = dyn_chunk
                .alloc_fast(heap_addr, &heap, 8, &mut chunk_entries)
                .unwrap();
        },
        {
            let ranges: Vec<(u32, u32)> = chunk_entries.iter().map(|e| (e.2, e.3)).collect();
            heap.release_many(heap.id(), &ranges);
            dyn_chunk.clear();
            chunk_entries.clear();
        }
    );
    println!("CUT_BENCH,dynamic(8) old (host.dynamic + push),{dyn_old:.1}");
    println!("CUT_BENCH,dynamic(8) fast (DynamicChunk 256-slot),{dyn_fast:.1}");

    // 3. Table content hash (8 slots): old 3-mul loop vs `fast_alloc::table_content_hash`.
    let mut raw_table = [[0u32; 8]; 8];
    for (k, slot) in raw_table.iter_mut().enumerate() {
        slot[0] = super::super::VIEW_TAG;
        slot[1] = 1000 + k as u32;
        slot[2] = 42 + k as u32;
    }
    let table_addr = raw_table.as_ptr() as u64;
    let hash_old = median_ns!(
        100_000,
        {},
        |_i| {
            const K: u64 = 0x517c_c1b7_2722_0a95;
            let mut hash = 8u64.wrapping_mul(K);
            for k in 0..8u32 {
                let at = table_addr + u64::from(k) * 32;
                // SAFETY: `raw_table` has 8 * 32 bytes readable.
                let words = unsafe { (at as *const [u32; 3]).read_unaligned() };
                let w01 = u64::from(words[0]) | (u64::from(words[1]) << 32);
                hash = (hash.rotate_left(5) ^ w01).wrapping_mul(K);
                hash = (hash.rotate_left(5) ^ u64::from(words[2])).wrapping_mul(K);
                hash = (hash.rotate_left(5) ^ 0u64).wrapping_mul(K);
            }
            hash = (hash.rotate_left(5) ^ 0u64).wrapping_mul(K);
            std::hint::black_box(hash);
        },
        {}
    );
    let hash_fast = median_ns!(
        100_000,
        {},
        |_i| {
            // SAFETY: `raw_table` has 8 * 32 bytes readable.
            let hash = unsafe { fast_alloc::table_content_hash(table_addr, 8, &[], false) };
            std::hint::black_box(hash);
        },
        {}
    );
    println!("CUT_BENCH,table hash 8-slot old,{hash_old:.1}");
    println!("CUT_BENCH,table hash 8-slot fast,{hash_fast:.1}");

    // 4. Table CBV under VICTORY_PORT_CBV=1 (512 B):
    //    old (`shadow::find` + `scratch_held` + `defer_constants` + `constant_raw_at`)
    //    vs `table_cbv_fast` miss (skip shadow::find + slab + known-offset raw SRV + batched defer)
    //    vs `table_cbv_fast` hit (cached raw SRV copy, zero scratch/defer/SRV).
    const CBV_ITERS: u32 = 2_000;
    let title_cbv = super::tests::TitleBuffer::new(0x7e57_cb01);
    let cbv_base_addr = title_cbv.address();
    let cbv_slot = heap.dynamic(8).unwrap();

    let cbv_old = median_ns!(
        CBV_ITERS,
        {
            list.close();
            list.reset();
        },
        |i| {
            let addr = cbv_base_addr + u64::from(i & 63) * 512;
            let _shadow = crate::shadow::find(addr, 512);
            crate::port_cbv::copied(true);
            let (buf, gpu, to) = list.scratch_held(512).unwrap();
            list.defer_constants(to, addr as *const u8, 512);
            let ok = heap.constant_raw_at(cbv_slot + (i & 7), &buf, gpu, 512);
            debug_assert!(ok);
        },
        {}
    );

    let mut slab = TableCbvSlab::default();
    let mut fills = PendingCbvFills::new();
    let mut scratch_epoch: Option<u64>;
    let cbv_fast_miss = median_ns!(
        CBV_ITERS,
        {
            table_cbv_fast::forget(9001);
            slab.clear();
            list.close();
            list.reset();
            scratch_epoch = None;
        },
        |i| {
            let addr = cbv_base_addr + u64::from(i) * 16;
            let ep = list.cbv_epoch();
            table_cbv_fast::bind_scratch_cbv(
                9001,
                &list,
                &heap,
                cbv_slot + (i & 7),
                addr,
                512,
                ep,
                true,
                &mut scratch_epoch,
                &mut slab,
                &mut fills,
            );
            if (i & 1) == 1 {
                fills.flush(&list);
            }
        },
        fills.flush(&list)
    );

    let cbv_fast_hit = median_ns!(
        CBV_ITERS,
        {
            table_cbv_fast::forget(9002);
            slab.clear();
            list.close();
            list.reset();
            scratch_epoch = None;
            let ep = list.cbv_epoch();
            table_cbv_fast::bind_scratch_cbv(
                9002,
                &list,
                &heap,
                cbv_slot,
                cbv_base_addr,
                512,
                ep,
                true,
                &mut scratch_epoch,
                &mut slab,
                &mut fills,
            );
            fills.flush(&list);
        },
        |i| {
            let ep = list.cbv_epoch();
            table_cbv_fast::bind_scratch_cbv(
                9002,
                &list,
                &heap,
                cbv_slot + (i & 7),
                cbv_base_addr,
                512,
                ep,
                true,
                &mut scratch_epoch,
                &mut slab,
                &mut fills,
            );
        },
        {}
    );
    table_cbv_fast::forget(9001);
    table_cbv_fast::forget(9002);
    slab.clear();
    heap.release_many(heap.id(), &[(cbv_slot, 8)]);
    println!("CUT_BENCH,table CBV old (PORT_CBV=1: find+scratch+defer+raw_at),{cbv_old:.1}");
    println!("CUT_BENCH,table CBV fast miss (slab+known_raw+batch_defer),{cbv_fast_miss:.1}");
    println!("CUT_BENCH,table CBV fast hit (cached raw SRV copy),{cbv_fast_hit:.1}");

    // 5. Whole 8-slot fresh table (2 CBVs + 2 tex SRVs + 2 buf SRVs + 2 adjacent nulls).
    const TBL_ITERS: u32 = 2_000;
    let image = crate::resource::test_lazy_texture();
    let tex_view = View::Shader(image as usize, None);
    let title_buf = super::tests::TitleBuffer::new(0x7e57_be99);
    let (buf_view, _) = title_buf.view();
    let tex_keys = [
        [super::super::VIEW_TAG, 0x7c_5000, 1],
        [super::super::VIEW_TAG, 0x7c_5001, 1],
    ];
    let buf_keys = [
        [super::super::VIEW_TAG, 0x7c_5002, 1],
        [super::super::VIEW_TAG, 0x7c_5003, 1],
    ];
    let mut memo = view_memo::ViewMemo::new().unwrap();
    let mut copy_batch = view_memo::CopyBatch::new();
    let warm_slot = heap.dynamic(4).unwrap();
    for k in 0..2u32 {
        memo.resolve_slot(
            77,
            tex_keys[k as usize],
            &tex_view,
            warm_slot + k,
            heap.cpu(warm_slot + k),
            &mut copy_batch,
            true,
            true,
            |b, sb, ss| b.flush_raw(&h.device, heap.cpu, heap.step as usize, sb, ss),
            |res| heap.keep_ref(warm_slot + k, res),
        );
        memo.resolve_slot(
            77,
            buf_keys[k as usize],
            &buf_view,
            warm_slot + 2 + k,
            heap.cpu(warm_slot + 2 + k),
            &mut copy_batch,
            true,
            true,
            |b, sb, ss| b.flush_raw(&h.device, heap.cpu, heap.step as usize, sb, ss),
            |res| heap.keep_ref(warm_slot + 2 + k, res),
        );
    }
    copy_batch.flush_raw(&h.device, heap.cpu, heap.step as usize, memo.start, memo.step);
    heap.release_many(heap.id(), &[(warm_slot, 4)]);

    // 5a. Baseline (pre-#305: no VIEW_MEMO, no FAST_ALLOC, no CBV_FAST)
    let tbl_base = median_ns!(
        TBL_ITERS,
        {
            old_ranges.clear();
            list.close();
            list.reset();
        },
        |i| {
            const K: u64 = 0x517c_c1b7_2722_0a95;
            let mut hash = 8u64.wrapping_mul(K);
            for k in 0..8u32 {
                let at = table_addr + u64::from(k) * 32;
                // SAFETY: `raw_table` has 8 * 32 bytes readable.
                let words = unsafe { (at as *const [u32; 3]).read_unaligned() };
                let w01 = u64::from(words[0]) | (u64::from(words[1]) << 32);
                hash = (hash.rotate_left(5) ^ w01).wrapping_mul(K);
                hash = (hash.rotate_left(5) ^ u64::from(words[2])).wrapping_mul(K);
                hash = (hash.rotate_left(5) ^ 0u64).wrapping_mul(K);
            }
            std::hint::black_box(hash);
            let first = heap.dynamic(8).unwrap();
            old_ranges.push((first, 8));
            for c in 0..2u32 {
                let addr = cbv_base_addr + u64::from(c * 512 + (i & 31) * 16);
                let _s = crate::shadow::find(addr, 512);
                crate::port_cbv::copied(true);
                let (buf, gpu, to) = list.scratch_held(512).unwrap();
                list.defer_constants(to, addr as *const u8, 512);
                heap.constant_raw_at(first + c, &buf, gpu, 512);
            }
            heap.make_at(first + 2, &tex_view);
            heap.make_at(first + 3, &tex_view);
            heap.make_at(first + 4, &buf_view);
            heap.make_at(first + 5, &buf_view);
            heap.make_null(first + 6);
            heap.make_null(first + 7);
        },
        heap.release_many(heap.id(), &old_ranges)
    );

    // 5b. With VIEW_MEMO only (#305)
    let tbl_memo_only = median_ns!(
        TBL_ITERS,
        {
            old_ranges.clear();
            list.close();
            list.reset();
        },
        |i| {
            const K: u64 = 0x517c_c1b7_2722_0a95;
            let mut hash = 8u64.wrapping_mul(K);
            for k in 0..8u32 {
                let at = table_addr + u64::from(k) * 32;
                // SAFETY: `raw_table` has 8 * 32 bytes readable.
                let words = unsafe { (at as *const [u32; 3]).read_unaligned() };
                let w01 = u64::from(words[0]) | (u64::from(words[1]) << 32);
                hash = (hash.rotate_left(5) ^ w01).wrapping_mul(K);
                hash = (hash.rotate_left(5) ^ u64::from(words[2])).wrapping_mul(K);
                hash = (hash.rotate_left(5) ^ 0u64).wrapping_mul(K);
            }
            std::hint::black_box(hash);
            let first = heap.dynamic(8).unwrap();
            old_ranges.push((first, 8));
            for c in 0..2u32 {
                let addr = cbv_base_addr + u64::from(c * 512 + (i & 31) * 16);
                let _s = crate::shadow::find(addr, 512);
                crate::port_cbv::copied(true);
                let (buf, gpu, to) = list.scratch_held(512).unwrap();
                list.defer_constants(to, addr as *const u8, 512);
                heap.constant_raw_at(first + c, &buf, gpu, 512);
            }
            for k in 0..2u32 {
                memo.resolve_slot(
                    77,
                    tex_keys[k as usize],
                    &tex_view,
                    first + 2 + k,
                    heap.cpu(first + 2 + k),
                    &mut copy_batch,
                    true,
                    true,
                    |b, sb, ss| b.flush_raw(&h.device, heap.cpu, heap.step as usize, sb, ss),
                    |res| heap.keep_ref(first + 2 + k, res),
                );
                memo.resolve_slot(
                    77,
                    buf_keys[k as usize],
                    &buf_view,
                    first + 4 + k,
                    heap.cpu(first + 4 + k),
                    &mut copy_batch,
                    true,
                    true,
                    |b, sb, ss| b.flush_raw(&h.device, heap.cpu, heap.step as usize, sb, ss),
                    |res| heap.keep_ref(first + 4 + k, res),
                );
            }
            copy_batch.flush_raw(&h.device, heap.cpu, heap.step as usize, memo.start, memo.step);
            heap.make_null(first + 6);
            heap.make_null(first + 7);
        },
        heap.release_many(heap.id(), &old_ranges)
    );

    // 5c. With VIEW_MEMO + FAST_ALLOC + CBV_FAST (1 shared CBV hit + 1 unique CBV miss)
    let tbl_all_mixed = median_ns!(
        TBL_ITERS,
        {
            dyn_chunk.clear();
            chunk_entries.clear();
            table_cbv_fast::forget(9003);
            slab.clear();
            list.close();
            list.reset();
            scratch_epoch = None;
            let ep = list.cbv_epoch();
            let tmp = heap.dynamic(1).unwrap();
            table_cbv_fast::bind_scratch_cbv(
                9003,
                &list,
                &heap,
                tmp,
                cbv_base_addr,
                512,
                ep,
                true,
                &mut scratch_epoch,
                &mut slab,
                &mut fills,
            );
            fills.flush(&list);
            heap.release_many(heap.id(), &[(tmp, 1)]);
        },
        |i| {
            // SAFETY: `raw_table` has 8 * 32 bytes readable.
            let hash = unsafe { fast_alloc::table_content_hash(table_addr, 8, &[], false) };
            std::hint::black_box(hash);
            let first = dyn_chunk
                .alloc_fast(heap_addr, &heap, 8, &mut chunk_entries)
                .unwrap();
            let ep = list.cbv_epoch();
            table_cbv_fast::bind_scratch_cbv(
                9003,
                &list,
                &heap,
                first,
                cbv_base_addr,
                512,
                ep,
                true,
                &mut scratch_epoch,
                &mut slab,
                &mut fills,
            );
            let uniq_addr = cbv_base_addr + 512 + u64::from(i) * 16;
            table_cbv_fast::bind_scratch_cbv(
                9003,
                &list,
                &heap,
                first + 1,
                uniq_addr,
                512,
                ep,
                true,
                &mut scratch_epoch,
                &mut slab,
                &mut fills,
            );
            for k in 0..2u32 {
                memo.resolve_slot(
                    77,
                    tex_keys[k as usize],
                    &tex_view,
                    first + 2 + k,
                    heap.cpu(first + 2 + k),
                    &mut copy_batch,
                    true,
                    true,
                    |b, sb, ss| b.flush_raw(&h.device, heap.cpu, heap.step as usize, sb, ss),
                    |res| heap.keep_ref(first + 2 + k, res),
                );
                memo.resolve_slot(
                    77,
                    buf_keys[k as usize],
                    &buf_view,
                    first + 4 + k,
                    heap.cpu(first + 4 + k),
                    &mut copy_batch,
                    true,
                    true,
                    |b, sb, ss| b.flush_raw(&h.device, heap.cpu, heap.step as usize, sb, ss),
                    |res| heap.keep_ref(first + 4 + k, res),
                );
            }
            heap.make_null_dynamic_run(first + 6, 2);
            fills.flush(&list);
            crate::port_cbv::copied_many(2);
            copy_batch.flush_raw(&h.device, heap.cpu, heap.step as usize, memo.start, memo.step);
        },
        {
            let ranges: Vec<(u32, u32)> = chunk_entries.iter().map(|e| (e.2, e.3)).collect();
            heap.release_many(heap.id(), &ranges);
            dyn_chunk.clear();
            chunk_entries.clear();
        }
    );

    // 5d. With VIEW_MEMO + FAST_ALLOC + CBV_FAST (2 repeated CBVs: both hits)
    let tbl_all_hits = median_ns!(
        TBL_ITERS,
        {
            dyn_chunk.clear();
            chunk_entries.clear();
            table_cbv_fast::forget(9004);
            slab.clear();
            list.close();
            list.reset();
            scratch_epoch = None;
            let ep = list.cbv_epoch();
            let tmp = heap.dynamic(2).unwrap();
            for c in 0..2u32 {
                table_cbv_fast::bind_scratch_cbv(
                    9004,
                    &list,
                    &heap,
                    tmp + c,
                    cbv_base_addr + u64::from(c) * 512,
                    512,
                    ep,
                    true,
                    &mut scratch_epoch,
                    &mut slab,
                    &mut fills,
                );
            }
            fills.flush(&list);
            heap.release_many(heap.id(), &[(tmp, 2)]);
        },
        |_i| {
            // SAFETY: `raw_table` has 8 * 32 bytes readable.
            let hash = unsafe { fast_alloc::table_content_hash(table_addr, 8, &[], false) };
            std::hint::black_box(hash);
            let first = dyn_chunk
                .alloc_fast(heap_addr, &heap, 8, &mut chunk_entries)
                .unwrap();
            let ep = list.cbv_epoch();
            for c in 0..2u32 {
                table_cbv_fast::bind_scratch_cbv(
                    9004,
                    &list,
                    &heap,
                    first + c,
                    cbv_base_addr + u64::from(c) * 512,
                    512,
                    ep,
                    true,
                    &mut scratch_epoch,
                    &mut slab,
                    &mut fills,
                );
            }
            for k in 0..2u32 {
                memo.resolve_slot(
                    77,
                    tex_keys[k as usize],
                    &tex_view,
                    first + 2 + k,
                    heap.cpu(first + 2 + k),
                    &mut copy_batch,
                    true,
                    true,
                    |b, sb, ss| b.flush_raw(&h.device, heap.cpu, heap.step as usize, sb, ss),
                    |res| heap.keep_ref(first + 2 + k, res),
                );
                memo.resolve_slot(
                    77,
                    buf_keys[k as usize],
                    &buf_view,
                    first + 4 + k,
                    heap.cpu(first + 4 + k),
                    &mut copy_batch,
                    true,
                    true,
                    |b, sb, ss| b.flush_raw(&h.device, heap.cpu, heap.step as usize, sb, ss),
                    |res| heap.keep_ref(first + 4 + k, res),
                );
            }
            heap.make_null_dynamic_run(first + 6, 2);
            fills.flush(&list);
            crate::port_cbv::copied_many(2);
            copy_batch.flush_raw(&h.device, heap.cpu, heap.step as usize, memo.start, memo.step);
        },
        {
            let ranges: Vec<(u32, u32)> = chunk_entries.iter().map(|e| (e.2, e.3)).collect();
            heap.release_many(heap.id(), &ranges);
            dyn_chunk.clear();
            chunk_entries.clear();
        }
    );

    println!("CUT_BENCH,8-slot fresh table baseline (pre-#305),{tbl_base:.1}");
    println!("CUT_BENCH,8-slot fresh table VIEW_MEMO only (#305),{tbl_memo_only:.1}");
    println!("CUT_BENCH,8-slot fresh table +FAST_ALLOC+CBV_FAST (1 hit + 1 miss CBV),{tbl_all_mixed:.1}");
    println!("CUT_BENCH,8-slot fresh table +FAST_ALLOC+CBV_FAST (2 hit CBVs),{tbl_all_hits:.1}");

    table_cbv_fast::forget(9003);
    table_cbv_fast::forget(9004);
    slab.clear();
    drop(memo);
    drop(title_cbv);
    drop(title_buf);
    crate::resource::test_release_texture(image);
    list.close();
    list.reset();
}
