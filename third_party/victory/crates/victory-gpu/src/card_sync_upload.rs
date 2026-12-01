//! (critpath, #88) `VICTORY_CARD_SYNC_UPLOAD=1` (Live for copies, startup-aware
//! for masked `CARD_PATCH`; off by default): stages permanent card copies'
//! dirty ranges (and, when enabled at launch, masked `CARD_PATCH` blocks) out
//! of snooped `shared_buffer` (`CUSTOM WRITE_BACK L0`) into pooled
//! `D3D12_HEAP_TYPE_UPLOAD` chunks (`crate::windowup`) inside `SyncRec::record`
//! (which runs on `send_thread` under `VICTORY_CARD_RECORD_SEND=1`).
//!
//! Why: permanent card copies keep their CPU mirror in `shared_buffer`
//! (`WRITE_BACK L0`, CPU-cached) because CPU refresh/merge reads it. On RTX
//! 5090, GPU `CopyBufferRegion` from cold CPU-written `shared_buffer` runs over
//! snooped PCIe at ~28 GB/s (1.100 ms for 30.25 MiB), whereas GPU
//! `CopyBufferRegion` from cold CPU-written `D3D12_HEAP_TYPE_UPLOAD` runs at
//! 0.029 ms on the Direct Queue (38x faster; 0.356 ms vs 1.248 ms on the Copy
//! Queue). Staging inside `SyncRec::record` keeps the CPU memcpy off the
//! submitting thread (zero prep cost when `VICTORY_CARD_RECORD_SEND=1` +
//! `VICTORY_SEND_THREAD=1` are on) and takes each shadow's stripe locks via
//! [`crate::shadow::Shadow::card_side_take`].
//!
//! Composes cleanly with `VICTORY_SEND_OWN=1`: items already staged by
//! `take_own` (`item.own.is_some()`) are skipped. Chunks are held by
//! `CardPlan::_staged` until `Host::card_done` after the GPU fence completes.
//!
//! Not in the translated-shader/pipeline cache key: only host `CARD_PATCH`
//! (compiled via `D3DCompile` at startup, never cached) enables `OWN_BIT` when
//! launched with `VICTORY_CARD_SYNC_UPLOAD=1`.

use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use crate::send_own::{BLOCK, layout};

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_CARD_SYNC_UPLOAD");

/// Alignment between items packed into one `windowup::Chunk`.
const ITEM_ALIGN: u64 = 256;
/// Maximum batch size packed into a single chunk (matches `windowup::SLAB`).
const MAX_BATCH: u64 = 16 << 20;

/// Bytes staged, items staged, masked blocks staged, fallback items, submissions.
static STATS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// Whether `VICTORY_CARD_SYNC_UPLOAD=1` is active right now.
pub(crate) fn on() -> bool {
    launched_on();
    ON.get_bool()
}

/// Whether `VICTORY_CARD_SYNC_UPLOAD=1` was set at process launch (controls
/// whether host `CARD_PATCH` compiles with `OWN_BIT` support).
pub(crate) fn launched_on() -> bool {
    static LAUNCHED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LAUNCHED.get_or_init(|| {
        let on = std::env::var("VICTORY_CARD_SYNC_UPLOAD").is_ok_and(|v| v.trim() == "1");
        if on {
            tracing::info!(
                "card sync copies stage into upload heap during list recording (VICTORY_CARD_SYNC_UPLOAD=1)"
            );
        }
        on
    })
}

/// Staged upload-heap locations for one `SyncItem` during `SyncRec::record`.
pub(crate) struct StagedItem {
    pub(crate) buffer: ID3D12Resource,
    pub(crate) base: u64,
    pub(crate) range_offsets: Vec<u64>,
    pub(crate) masked_run_offsets: Vec<usize>,
    pub(crate) has_masked: bool,
}

/// Groups item byte sizes into contiguous batches whose aligned total fits in
/// `cap` (an item larger than `cap` gets a batch of its own). Returns
/// `(start_idx, end_idx, aligned_total_bytes)` for each batch and the aligned
/// offset of each item within its batch.
fn plan_batches(sizes: &[u64], cap: u64) -> (Vec<(usize, usize, u64)>, Vec<u64>) {
    let mut batches = Vec::new();
    let mut offsets = vec![0u64; sizes.len()];
    let mut i = 0usize;
    while i < sizes.len() {
        if sizes[i] == 0 {
            i += 1;
            continue;
        }
        let start = i;
        let mut total = 0u64;
        while i < sizes.len() {
            let sz = sizes[i];
            if sz == 0 {
                i += 1;
                continue;
            }
            let aligned = sz.next_multiple_of(ITEM_ALIGN);
            if total > 0 && total + aligned > cap {
                break;
            }
            offsets[i] = total;
            total += aligned;
            i += 1;
            if total >= cap {
                break;
            }
        }
        if total > 0 {
            batches.push((start, i, total));
        }
    }
    (batches, offsets)
}

/// One item's view for [`stage_items`].
pub(crate) struct StageView<'a> {
    pub(crate) shadow: &'a crate::shadow::Shadow,
    pub(crate) size: u64,
    pub(crate) copies: &'a [(usize, usize)],
    pub(crate) masked_runs: &'a [(usize, usize, usize)],
    pub(crate) masked_blocks: &'a [usize],
    pub(crate) already_owned: bool,
}

/// Stages all eligible items (`!already_owned`) into pooled upload-heap chunks.
/// Returns `(per_item_staged, chunks_to_keep_alive)`. Any item that cannot be
/// staged gets `None` and falls back to reading `item.staging`.
pub(crate) fn stage_items(
    views: &[StageView<'_>],
    stage_masked: bool,
) -> (Vec<Option<StagedItem>>, Vec<crate::windowup::Chunk>) {
    let mut out: Vec<Option<StagedItem>> = (0..views.len()).map(|_| None).collect();
    let mut chunks = Vec::new();
    if views.is_empty() {
        return (out, chunks);
    }

    struct Plan {
        block_at: Vec<u64>,
        range_at: Vec<u64>,
        bytes: u64,
        blocks: usize,
    }
    let mut plans = Vec::with_capacity(views.len());
    let mut sizes = Vec::with_capacity(views.len());
    for v in views {
        if v.already_owned {
            plans.push(Plan {
                block_at: Vec::new(),
                range_at: Vec::new(),
                bytes: 0,
                blocks: 0,
            });
            sizes.push(0);
            continue;
        }
        let blocks = if stage_masked {
            v.masked_blocks.len()
        } else {
            0
        };
        let (block_at, range_at, bytes) = layout(blocks, v.copies);
        sizes.push(bytes);
        plans.push(Plan {
            block_at,
            range_at,
            bytes,
            blocks,
        });
    }

    let (batches, item_offsets) = plan_batches(&sizes, MAX_BATCH);
    let mut staged_bytes = 0u64;
    let mut staged_items = 0u64;
    let mut staged_blocks = 0u64;
    let mut missed = 0u64;

    for (start, end, batch_bytes) in batches {
        let Some(chunk) = crate::windowup::alloc(batch_bytes) else {
            for idx in start..end {
                if plans[idx].bytes > 0 {
                    missed += 1;
                }
            }
            continue;
        };
        let chunk_ptr = chunk.ptr();
        let mut used_chunk = false;
        for idx in start..end {
            let plan = &plans[idx];
            if plan.bytes == 0 {
                continue;
            }
            let v = &views[idx];
            let item_off = item_offsets[idx];
            // SAFETY: `plan_batches` placed `[item_off, item_off + plan.bytes)`
            // within `batch_bytes`, and `windowup::alloc` mapped `batch_bytes`.
            let dst_base = unsafe { chunk_ptr.add(item_off as usize) };
            let mut whole = true;
            if plan.blocks > 0 {
                for (&x, &at) in v.masked_blocks.iter().zip(&plan.block_at) {
                    let len = BLOCK.min((v.size as usize).saturating_sub(x));
                    // SAFETY: `layout` gave each masked block `BLOCK` bytes.
                    whole &= unsafe { v.shadow.card_side_take(x, len, dst_base.add(at as usize)) };
                }
            }
            for (&(a, b), &at) in v.copies.iter().zip(&plan.range_at) {
                // SAFETY: `layout` gave each range `b - a` bytes.
                whole &= unsafe { v.shadow.card_side_take(a, b - a, dst_base.add(at as usize)) };
            }
            if !whole {
                missed += 1;
                continue;
            }
            used_chunk = true;
            staged_bytes += plan.bytes;
            staged_items += 1;
            staged_blocks += plan.blocks as u64;
            let mut run_offsets = Vec::new();
            if plan.blocks > 0 {
                run_offsets.reserve(v.masked_runs.len());
                let mut first = 0usize;
                for &(_, count, _) in v.masked_runs {
                    run_offsets.push(plan.block_at.get(first).copied().unwrap_or(0) as usize);
                    first += count;
                }
            }
            let has_masked = plan.blocks > 0;
            out[idx] = Some(StagedItem {
                buffer: chunk.buffer().clone(),
                base: chunk.offset + item_off,
                range_offsets: std::mem::take(&mut plans[idx].range_at),
                masked_run_offsets: run_offsets,
                has_masked,
            });
        }
        if used_chunk {
            chunks.push(chunk);
        }
    }

    if staged_items > 0 || missed > 0 {
        let total_b = STATS[0].fetch_add(staged_bytes, Ordering::Relaxed) + staged_bytes;
        let total_i = STATS[1].fetch_add(staged_items, Ordering::Relaxed) + staged_items;
        let total_m = STATS[2].fetch_add(staged_blocks, Ordering::Relaxed) + staged_blocks;
        let total_miss = STATS[3].fetch_add(missed, Ordering::Relaxed) + missed;
        let subs = STATS[4].fetch_add(1, Ordering::Relaxed) + 1;
        if subs == 1 || subs % 2000 == 0 {
            tracing::info!(
                "VICTORY_CARD_SYNC_UPLOAD: {} MB staged across {subs} submissions ({total_i} items, {total_m} masked blocks, {total_miss} fallback)",
                total_b >> 20
            );
        }
    }
    (out, chunks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_batches_packs_small_items_and_splits_over_cap() {
        let sizes = [0, 100, 300, 0, 500, 1024, 200];
        let (batches, offsets) = plan_batches(&sizes, 1024);
        // 100 -> 256, 300 -> 512 (total 768 <= 1024); + 500 -> 512 would exceed 1024.
        // Next batch: 500 -> 512; + 1024 would exceed 1024.
        // Next batch: 1024 -> 1024 (hits cap).
        // Next batch: 200 -> 256.
        assert_eq!(
            batches,
            vec![(1, 4, 768), (4, 5, 512), (5, 6, 1024), (6, 7, 256)]
        );
        assert_eq!(offsets, vec![0, 0, 256, 0, 0, 0, 0]);
    }

    #[test]
    fn plan_batches_handles_item_larger_than_cap() {
        let sizes = [256, 4096, 128];
        let (batches, offsets) = plan_batches(&sizes, 1024);
        assert_eq!(batches, vec![(0, 1, 256), (1, 2, 4096), (2, 3, 256)]);
        assert_eq!(offsets, vec![0, 0, 0]);
    }

    #[test]
    fn warp_staged_upload_matches_shared_copy_and_patch() {
        use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
        use windows::Win32::Graphics::Direct3D::ID3DBlob;
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC};
        use windows::core::Interface;

        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};
        use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

        let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory4>() }) else {
            return;
        };
        let Ok(adapter) = (unsafe { factory.EnumWarpAdapter::<IDXGIAdapter>() }) else {
            return;
        };
        let mut device: Option<ID3D12Device> = None;
        if unsafe { crate::no_card::D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device) }.is_err() {
            return;
        }
        let device = device.unwrap();
        let queue: ID3D12CommandQueue = unsafe {
            device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .unwrap()
        };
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
        let make_mapped = |heap: D3D12_HEAP_PROPERTIES,
                           flags: D3D12_RESOURCE_FLAGS,
                           state: D3D12_RESOURCE_STATES,
                           size: u64|
         -> (ID3D12Resource, *mut u8) {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: size,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_UNKNOWN,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: flags,
                ..Default::default()
            };
            let mut r: Option<ID3D12Resource> = None;
            let mut p = std::ptr::null_mut();
            unsafe {
                device
                    .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut r)
                    .unwrap();
                let r = r.unwrap();
                r.Map(0, None, Some(&mut p)).unwrap();
                (r, p as *mut u8)
            }
        };
        let shared_buf = |size: u64| {
            make_mapped(
                D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_CUSTOM,
                    CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
                    MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
                    ..Default::default()
                },
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COMMON,
                size,
            )
        };
        let upload_buf = |size: u64| {
            make_mapped(
                D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_UPLOAD,
                    ..Default::default()
                },
                D3D12_RESOURCE_FLAG_NONE,
                D3D12_RESOURCE_STATE_GENERIC_READ,
                size,
            )
        };
        const SIZE: usize = 32 * 1024;

        let make_default_uav = |size: u64| -> ID3D12Resource {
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
                SampleDesc: DXGI_SAMPLE_DESC {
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
                    .unwrap();
            }
            r.unwrap()
        };

        let (staging, staging_ptr) = shared_buf(SIZE as u64);
        let (upload, upload_ptr) = upload_buf(SIZE as u64);
        let (masks_buf, masks_ptr) = shared_buf(4096);
        let (rb_ref, rb_ref_ptr) = shared_buf(SIZE as u64);
        let (rb_got, rb_got_ptr) = shared_buf(SIZE as u64);
        let dst_ref = make_default_uav(SIZE as u64);
        let dst_got = make_default_uav(SIZE as u64);

        // Fill staging with deterministic bytes.
        let src_bytes: Vec<u8> = (0..SIZE).map(|i| ((i * 31 + 17) & 0xff) as u8).collect();
        unsafe {
            std::ptr::copy_nonoverlapping(src_bytes.as_ptr(), staging_ptr, SIZE);
            std::ptr::write_bytes(rb_ref_ptr, 0, SIZE);
            std::ptr::write_bytes(rb_got_ptr, 0, SIZE);
            std::ptr::write_bytes(masks_ptr, 0, 4096);
        }

        // Copy ranges + 1 masked block (block 5 = 0x5000..0x6000) with partial mask.
        let copy_ranges: [(usize, usize); 3] =
            [(0x0100, 0x0900), (0x2000, 0x3400), (0x7000, 0x7ff0)];
        let masked_block = 5usize; // byte offset 0x5000
        let masked_x = masked_block * BLOCK;
        let (block_at, range_at, total) = layout(1, &copy_ranges);
        assert!(total <= SIZE as u64);
        unsafe {
            std::ptr::copy_nonoverlapping(
                staging_ptr.add(masked_x),
                upload_ptr.add(block_at[0] as usize),
                BLOCK,
            );
            for (&(a, b), &at) in copy_ranges.iter().zip(&range_at) {
                std::ptr::copy_nonoverlapping(
                    staging_ptr.add(a),
                    upload_ptr.add(at as usize),
                    b - a,
                );
            }
            // Write 512-byte mask for block 5 (alternating bytes) and 8-byte table entry at offset 512.
            let mask_slice = std::slice::from_raw_parts_mut(masks_ptr, 512);
            for (i, byte) in mask_slice.iter_mut().enumerate() {
                *byte = if i % 2 == 0 { 0xAA } else { 0x55 };
            }
            let entry = [masked_x as u32, 0u32];
            std::ptr::copy_nonoverlapping(entry.as_ptr().cast::<u8>(), masks_ptr.add(512), 8);
        }

        // Compile CARD_PATCH with OWN_BIT support (what VICTORY_CARD_SYNC_UPLOAD=1 uses).
        let source = crate::send_own::patch_source(crate::host::CARD_PATCH, true);
        let mut code: Option<ID3DBlob> = None;
        unsafe {
            D3DCompile(
                source.as_ptr().cast(),
                source.len(),
                windows::core::s!("card patch test"),
                None,
                None,
                windows::core::s!("main"),
                windows::core::s!("cs_5_1"),
                0,
                0,
                &mut code,
                None,
            )
            .unwrap();
        }
        let code = code.unwrap();
        let (rs, pso) = unsafe {
            let bytes = std::slice::from_raw_parts(
                code.GetBufferPointer().cast::<u8>(),
                code.GetBufferSize(),
            );
            let rs: ID3D12RootSignature = device.CreateRootSignature(0, bytes).unwrap();
            let pso: ID3D12PipelineState = device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::ManuallyDrop::new(Some(rs.clone())),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: bytes.as_ptr().cast(),
                        BytecodeLength: bytes.len(),
                    },
                    ..Default::default()
                })
                .unwrap();
            (rs, pso)
        };

        let tr = |r: &ID3D12Resource, before, after| D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(Some(r.clone())),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: before,
                    StateAfter: after,
                }),
            },
        };

        unsafe {
            alloc.Reset().unwrap();
            list.Reset(&alloc, None).unwrap();
            // Clear both dst_ref and dst_got to 0xCC from rb_ref (temporarily filled with 0xCC).
            std::ptr::write_bytes(rb_ref_ptr, 0xCC, SIZE);
            list.CopyBufferRegion(&dst_ref, 0, &rb_ref, 0, SIZE as u64);
            list.CopyBufferRegion(&dst_got, 0, &rb_ref, 0, SIZE as u64);

            // Reference path: direct CopyBufferRegion from shared_buffer `staging`.
            for &(a, b) in &copy_ranges {
                list.CopyBufferRegion(&dst_ref, a as u64, &staging, a as u64, (b - a) as u64);
            }
            // Staged path: CopyBufferRegion from upload_buffer `upload` at packed offsets.
            for (&(a, b), &at) in copy_ranges.iter().zip(&range_at) {
                list.CopyBufferRegion(&dst_got, a as u64, &upload, at, (b - a) as u64);
            }

            list.ResourceBarrier(&[
                tr(
                    &dst_ref,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                ),
                tr(
                    &dst_got,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                ),
            ]);

            list.SetComputeRootSignature(&rs);
            list.SetPipelineState(&pso);
            list.SetComputeRootShaderResourceView(2, masks_buf.GetGPUVirtualAddress());

            // Reference CARD_PATCH (from shared_buffer, OWN_BIT = 0).
            let c_ref = [512u32, 1u32];
            list.SetComputeRoot32BitConstants(0, 2, c_ref.as_ptr().cast(), 0);
            list.SetComputeRootShaderResourceView(1, staging.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(3, dst_ref.GetGPUVirtualAddress());
            list.Dispatch(16, 1, 1);

            // Staged CARD_PATCH (from upload_buffer at block_at[0], OWN_BIT = 1).
            let c_got = [512u32, 1u32 | crate::send_own::OWN_BIT];
            list.SetComputeRoot32BitConstants(0, 2, c_got.as_ptr().cast(), 0);
            list.SetComputeRootShaderResourceView(1, upload.GetGPUVirtualAddress() + block_at[0]);
            list.SetComputeRootUnorderedAccessView(3, dst_got.GetGPUVirtualAddress());
            list.Dispatch(16, 1, 1);

            list.ResourceBarrier(&[
                tr(
                    &dst_ref,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                ),
                tr(
                    &dst_got,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                ),
            ]);
            list.CopyBufferRegion(&rb_ref, 0, &dst_ref, 0, SIZE as u64);
            list.CopyBufferRegion(&rb_got, 0, &dst_got, 0, SIZE as u64);
            list.Close().unwrap();

            let cl: ID3D12CommandList = list.cast().unwrap();
            queue.ExecuteCommandLists(&[Some(cl)]);
            queue.Signal(&fence, 1).unwrap();
            fence.SetEventOnCompletion(1, event).unwrap();
            WaitForSingleObject(event, INFINITE);

            let ref_out = std::slice::from_raw_parts(rb_ref_ptr, SIZE);
            let got_out = std::slice::from_raw_parts(rb_got_ptr, SIZE);
            assert_eq!(
                ref_out, got_out,
                "staged upload_buffer path must match shared_buffer byte-for-byte"
            );
            // Sanity: verify both copy ranges and masked block actually mutated from 0xCC.
            assert_eq!(&got_out[0x0100..0x0900], &src_bytes[0x0100..0x0900]);
            assert_ne!(
                &got_out[masked_x..masked_x + BLOCK],
                &vec![0xCCu8; BLOCK][..]
            );
        }
    }
}
