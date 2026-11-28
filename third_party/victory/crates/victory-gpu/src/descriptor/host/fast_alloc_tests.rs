use super::*;
use crate::descriptor::host::HostHeap;

#[test]
fn fast_alloc_switch_is_live() {
    victory_core::settings::check_live("VICTORY_TABLE_FAST_ALLOC", "1", on, false, true);
}

#[test]
fn dynamic_chunk_bumps_locally_trims_and_releases_cleanly() {
    let Some(heap) = HostHeap::new(false, 8) else {
        return;
    };
    let heap_addr = std::ptr::from_ref(&heap) as usize;
    let initial_free = heap.free.load(std::sync::atomic::Ordering::Relaxed);
    let mut chunk = DynamicChunk::default();
    let mut dynamic: Vec<(usize, u64, u32, u32)> = Vec::new();
    let mut seen = std::collections::HashSet::new();

    // Allocate 60 tables totaling ~420 slots -> only 2 chunks grabbed from HostHeap.
    let sizes = [1u32, 4, 8, 12, 16, 3, 7, 5, 9, 2];
    let mut total_slots = 0u32;
    for round in 0..6 {
        for &n in &sizes {
            let first = chunk
                .alloc_fast(heap_addr, &heap, n, &mut dynamic)
                .expect("chunk alloc");
            assert!(first >= heap.count());
            assert!(first + n <= heap.count() + heap.dynamic);
            for k in 0..n {
                assert!(
                    seen.insert(first + k),
                    "duplicate dynamic slot {} on round {}",
                    first + k,
                    round
                );
            }
            total_slots += n;
        }
    }
    assert_eq!(total_slots, 402);
    // 402 slots fit in at most 2 chunks of 256 (vs 60 individual entries without chunking).
    assert!(
        dynamic.len() <= 2,
        "expected <= 2 chunks for 402 slots, got {}",
        dynamic.len()
    );

    // Unused tail is returned cleanly on trim (list close).
    let rem_before = chunk.remaining();
    assert!(rem_before > 0);
    let free_before_trim = heap.free.load(std::sync::atomic::Ordering::Relaxed);
    // Direct heap trim test (since this HostHeap isn't registered in SHADER_HEAPS):
    let tail = (chunk.next, chunk.rem);
    if let Some(entry) = dynamic.get_mut(chunk.dynamic_entry) {
        entry.3 = entry.3.saturating_sub(chunk.rem);
    }
    chunk.rem = 0;
    heap.release_many(heap.id(), &[tail]);
    assert_eq!(
        heap.free.load(std::sync::atomic::Ordering::Relaxed),
        free_before_trim + rem_before
    );
    let recorded_total: u32 = dynamic.iter().map(|e| e.3).sum();
    assert_eq!(recorded_total, total_slots);

    // Releasing all recorded ranges restores exact initial free count.
    let ranges: Vec<(u32, u32)> = dynamic.iter().map(|e| (e.2, e.3)).collect();
    heap.release_many(heap.id(), &ranges);
    chunk.clear();
    assert_eq!(
        heap.free.load(std::sync::atomic::Ordering::Relaxed),
        initial_free
    );
}

#[test]
fn dynamic_chunk_handles_wrap_fragmentation_and_exhaustion() {
    let Some(heap) = HostHeap::new(false, 8) else {
        return;
    };
    let heap_addr = std::ptr::from_ref(&heap) as usize;
    let initial_free = heap.free.load(std::sync::atomic::Ordering::Relaxed);
    assert!(initial_free > CHUNK_SLOTS + 64);

    // Pin almost the entire dynamic pool, leaving only 40 contiguous slots (< CHUNK_SLOTS = 256).
    let leave = 40u32;
    let pin = initial_free - leave;
    let pinned = heap.dynamic(pin).expect("pin most dynamic slots");

    // `alloc_fast` for small tables MUST succeed by falling back from 256 to `min_n`
    // rather than failing or waiting for 256 slots.
    let mut chunk = DynamicChunk::default();
    let mut dynamic: Vec<(usize, u64, u32, u32)> = Vec::new();
    let a = chunk
        .alloc_fast(heap_addr, &heap, 8, &mut dynamic)
        .expect("8 slots fit in 40 left");
    let b = chunk
        .alloc_fast(heap_addr, &heap, 16, &mut dynamic)
        .expect("16 slots fit in 32 left");
    let c = chunk
        .alloc_fast(heap_addr, &heap, 16, &mut dynamic)
        .expect("16 slots fit in 16 left");
    assert_eq!(b, a + 8);
    assert_eq!(c, b + 16);
    assert_eq!(heap.free.load(std::sync::atomic::Ordering::Relaxed), 0);

    // Oversized request (> CHUNK_SLOTS) after freeing pinned slots succeeds via fallback and wraps.
    heap.release_many(heap.id(), &[(pinned, pin)]);
    let big = chunk
        .alloc_fast(heap_addr, &heap, CHUNK_SLOTS + 32, &mut dynamic)
        .expect("oversized table falls back cleanly");
    assert!(big >= heap.count());

    // Release everything and verify zero slot leak.
    let ranges: Vec<(u32, u32)> = dynamic.iter().map(|e| (e.2, e.3)).collect();
    heap.release_many(heap.id(), &ranges);
    chunk.clear();
    assert_eq!(
        heap.free.load(std::sync::atomic::Ordering::Relaxed),
        initial_free
    );
}

#[test]
fn fast_null_descriptors_cover_all_view_kinds_and_batched_runs() {
    let Some(heap) = HostHeap::new(false, 32) else {
        return;
    };
    assert!(
        nulls().is_some(),
        "NullDescriptors CPU heap must initialize"
    );

    // Verify every view kind maps to a valid pre-made null slot (when magenta is off).
    let tex_2d = View::Shader(0, Some([0, 4, 0, 0, 0, 1, 0, 0, 0, 0]));
    let tex_3d = View::Shader(0, Some([0, 8, 0, 0, 0, 1, 0, 0, 0, 0]));
    let tex_cube = View::Shader(0, Some([0, 9, 0, 0, 0, 1, 0, 0, 0, 0]));
    let buf_srv = View::Shader(0, Some([0, 1, 0, 0, 0, 0, 0, 0, 0, 0]));
    let mut placed_res = [0u32; 14];
    placed_res[0] = 1;
    let placed_buf_srv = View::Placed(false, placed_res, [0; 16]);
    let buf_uav = View::Unordered(0, 0, Some([0, 1, 0, 0, 0, 0, 0, 0, 0, 0]));
    let tex_uav_3d = View::Unordered(0, 0, Some([0, 8, 0, 0, 0, 0, 0, 0, 0, 0]));
    let cbv = View::Constant(0x1000, 256);

    assert_eq!(null_slot_for(&tex_2d), Some(SLOT_TEX_SRV_DIM_BASE + 2));
    assert_eq!(null_slot_for(&tex_3d), Some(SLOT_TEX_SRV_DIM_BASE + 6));
    assert_eq!(null_slot_for(&tex_cube), Some(SLOT_TEX_SRV_DIM_BASE + 7));
    assert_eq!(null_slot_for(&buf_srv), Some(SLOT_BUFFER_SRV));
    assert_eq!(null_slot_for(&placed_buf_srv), Some(SLOT_BUFFER_SRV));
    assert_eq!(null_slot_for(&buf_uav), Some(SLOT_BUFFER_UAV));
    assert_eq!(null_slot_for(&tex_uav_3d), Some(SLOT_TEX_UAV_DIM_BASE + 4));
    assert!(null_slot_for(&cbv).is_some());

    // Copy every null slot into dynamic slots and exercise batched 13-slot run (> NULL_TEX2D_RUN=8).
    let base = heap.dynamic(24).expect("24 dynamic slots");
    assert!(copy_null_tex2d(heap.cpu(base)));
    assert!(copy_null_buffer_srv(heap.cpu(base + 1)));
    assert!(copy_null_raw_buffer_uav(heap.cpu(base + 2)));
    for (i, v) in [
        &tex_2d,
        &tex_3d,
        &tex_cube,
        &buf_srv,
        &buf_uav,
        &tex_uav_3d,
        &cbv,
    ]
    .iter()
    .enumerate()
    {
        let slot = null_slot_for(v).expect("null slot");
        assert!(copy_null_slot(heap.cpu(base + 3 + i as u32), slot));
    }
    // 13 consecutive null 2D views (splits into 8 + 5 CopyDescriptorsSimple calls).
    heap.make_null_dynamic_run(base + 11, 13);
    heap.release_many(heap.id(), &[(base, 24)]);
}

#[test]
fn fast_table_content_hash_distinguishes_words_half_and_cbv_by_address() {
    let mut table = [[0u32; 8]; 4];
    for (k, slot) in table.iter_mut().enumerate() {
        slot[0] = crate::descriptor::VIEW_TAG;
        slot[1] = 100 + k as u32;
        slot[2] = 7 + k as u32;
    }
    let addr = table.as_ptr() as u64;
    // SAFETY: `table` has 4 * 32 bytes readable.
    let h_base = unsafe { table_content_hash(addr, 4, &[], false) };
    let h_cbv = unsafe { table_content_hash(addr, 4, &[], true) };
    let h_half = unsafe { table_content_hash(addr, 4, &[16], false) };
    let h_half_other = unsafe { table_content_hash(addr, 4, &[24], false) };
    let h_half_past = unsafe { table_content_hash(addr, 4, &[32], false) };
    let h_short = unsafe { table_content_hash(addr, 3, &[], false) };

    assert_ne!(h_base, h_cbv);
    assert_ne!(h_base, h_half);
    assert_ne!(h_half, h_half_other);
    assert_eq!(
        h_base, h_half_past,
        "half offset >= n*8 does not affect slots 0..n"
    );
    assert_ne!(h_base, h_short);

    // Changing any of the 3 record words changes the hash.
    table[2][2] += 1;
    // SAFETY: `table` has 4 * 32 bytes readable.
    let h_gen = unsafe { table_content_hash(table.as_ptr() as u64, 4, &[], false) };
    assert_ne!(h_base, h_gen);
    table[2][1] += 1;
    // SAFETY: `table` has 4 * 32 bytes readable.
    let h_idx = unsafe { table_content_hash(table.as_ptr() as u64, 4, &[], false) };
    assert_ne!(h_gen, h_idx);
}
