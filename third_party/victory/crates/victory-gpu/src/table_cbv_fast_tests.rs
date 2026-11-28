use super::*;
use crate::descriptor::host::HostHeap;

#[test]
fn table_cbv_fast_switch_is_live() {
    victory_core::settings::check_live("VICTORY_TABLE_CBV_FAST", "1", on, false, true);
}

#[test]
fn table_cbv_fast_snapshots_byte_exact_and_reuses_within_epoch() {
    let Some(h) = host() else { return };
    let Some(heap) = HostHeap::new(false, 16) else {
        return;
    };
    let list = h.new_list().unwrap();
    let d0 = heap.dynamic(8).unwrap();

    // Two distinct title constant buffers in readable host memory.
    let mut cb0 = [0u8; 512];
    for (i, b) in cb0.iter_mut().enumerate() {
        *b = (i.wrapping_mul(29) ^ 0x5a) as u8;
    }
    let mut cb1 = [0u8; 256];
    for (i, b) in cb1.iter_mut().enumerate() {
        *b = (i.wrapping_mul(13) ^ 0xc3) as u8;
    }

    let rec = 0x7cb0_0001u64;
    let mut slab = TableCbvSlab::default();
    let mut fills = PendingCbvFills::new();
    let mut epoch = None;

    // Bind (cb0, 256) three times, (cb0, 512) once (different size -> must NOT alias),
    // and (cb1, 256) twice under port_on = true.
    let cb0_addr = cb0.as_ptr() as u64;
    let cb1_addr = cb1.as_ptr() as u64;
    let cbv_ep = list.cbv_epoch();
    bind_scratch_cbv(
        rec, &list, &heap, d0, cb0_addr, 256, cbv_ep, true, &mut epoch, &mut slab, &mut fills,
    );
    bind_scratch_cbv(
        rec,
        &list,
        &heap,
        d0 + 1,
        cb0_addr,
        256,
        cbv_ep,
        true,
        &mut epoch,
        &mut slab,
        &mut fills,
    );
    bind_scratch_cbv(
        rec,
        &list,
        &heap,
        d0 + 2,
        cb0_addr,
        256,
        cbv_ep,
        true,
        &mut epoch,
        &mut slab,
        &mut fills,
    );
    bind_scratch_cbv(
        rec,
        &list,
        &heap,
        d0 + 3,
        cb0_addr,
        512,
        cbv_ep,
        true,
        &mut epoch,
        &mut slab,
        &mut fills,
    );
    bind_scratch_cbv(
        rec,
        &list,
        &heap,
        d0 + 4,
        cb1_addr,
        256,
        cbv_ep,
        true,
        &mut epoch,
        &mut slab,
        &mut fills,
    );
    bind_scratch_cbv(
        rec,
        &list,
        &heap,
        d0 + 5,
        cb1_addr,
        256,
        cbv_ep,
        true,
        &mut epoch,
        &mut slab,
        &mut fills,
    );
    fills.flush(&list);

    assert_eq!(epoch, Some(cbv_ep));
    // 6 CBV binds, only 3 unique (address, size) keys -> 3 fills total (256 + 512 + 256 = 1024 bytes).
    let (fill_count, fill_bytes, _) = list.constant_bench_allocations();
    assert_eq!(
        fill_count, 3,
        "repeated (address, size) must reuse cached CBV"
    );
    assert_eq!(fill_bytes, 256 + 512 + 256);

    // Execute the list and verify the upload slab actually received the exact bytes!
    let slab_buf = slab.buffer.as_ref().expect("active slab").clone();
    let (readback, rb_ptr) = h.shared_buffer(1024).unwrap();
    // SAFETY: open list, `slab_buf` holds our 3 allocations at offsets 0, 256, 768.
    unsafe {
        list.list.CopyBufferRegion(&readback, 0, &slab_buf, 0, 1024);
    }
    list.close();
    h.execute(&[&list]);
    // SAFETY: `rb_ptr` maps `readback` (1024 bytes), list has completed.
    let got = unsafe { std::slice::from_raw_parts(rb_ptr, 1024) };
    assert_eq!(&got[0..256], &cb0[0..256]);
    assert_eq!(&got[256..768], &cb0[0..512]);
    assert_eq!(&got[768..1024], &cb1[0..256]);

    forget(rec);
    slab.clear();
    heap.release_many(heap.id(), &[(d0, 8)]);
    list.reset();
}

#[test]
fn table_cbv_fast_invalidates_on_defer_copy_and_preserves_order() {
    let Some(h) = host() else { return };
    let Some(heap) = HostHeap::new(false, 16) else {
        return;
    };
    let list = h.new_list().unwrap();
    let d0 = heap.dynamic(4).unwrap();

    // Title CBV starts with pattern A; a deferred copy mid-list overwrites it with pattern B.
    let mut cb = [0x11u8; 256];
    let src_b = [0x99u8; 256];
    let cb_addr = cb.as_mut_ptr() as u64;

    let rec = 0x7cb0_0002u64;
    let mut slab = TableCbvSlab::default();
    let mut fills = PendingCbvFills::new();
    let mut epoch = None;

    // Draw 1 before defer_copy: snapshots pattern A.
    let ep0 = list.cbv_epoch();
    bind_scratch_cbv(
        rec, &list, &heap, d0, cb_addr, 256, ep0, true, &mut epoch, &mut slab, &mut fills,
    );
    fills.flush(&list);

    // Mid-list CPU copy overwrites `cb` with `src_b` (increments `list.cbv_epoch`).
    list.defer_copy(cb.as_mut_ptr(), src_b.as_ptr(), 256);
    let ep1 = list.cbv_epoch();
    assert_ne!(ep0, ep1);

    // Draw 2 after defer_copy: cache MUST miss on new epoch and snapshot pattern B!
    bind_scratch_cbv(
        rec,
        &list,
        &heap,
        d0 + 1,
        cb_addr,
        256,
        ep1,
        true,
        &mut epoch,
        &mut slab,
        &mut fills,
    );
    fills.flush(&list);

    let (fill_count, fill_bytes, _) = list.constant_bench_allocations();
    assert_eq!(fill_count, 2, "defer_copy must invalidate CBV cache");
    assert_eq!(fill_bytes, 512);

    let slab_buf = slab.buffer.as_ref().expect("active slab").clone();
    let (readback, rb_ptr) = h.shared_buffer(512).unwrap();
    // SAFETY: open list; draw 1 landed at offset 0, draw 2 at offset 256.
    unsafe {
        list.list.CopyBufferRegion(&readback, 0, &slab_buf, 0, 512);
    }
    list.close();
    h.execute(&[&list]);
    // SAFETY: list finished, `rb_ptr` is 512 bytes.
    let got = unsafe { std::slice::from_raw_parts(rb_ptr, 512) };
    assert_eq!(
        &got[0..256],
        &[0x11u8; 256],
        "draw 1 must see pre-copy bytes"
    );
    assert_eq!(
        &got[256..512],
        &[0x99u8; 256],
        "draw 2 must see post-copy bytes"
    );

    forget(rec);
    slab.clear();
    heap.release_many(heap.id(), &[(d0, 4)]);
    list.reset();
}

#[test]
fn table_cbv_fast_crosses_slab_boundary_and_invalidates_on_list_reset() {
    let Some(h) = host() else { return };
    let Some(heap) = HostHeap::new(false, 16) else {
        return;
    };
    let list = h.new_list().unwrap();
    let d0 = heap.dynamic(2).unwrap();

    // Allocate > 32 KiB (SLAB_WANT) of distinct 1024-byte CBVs to force a slab refill.
    let data = vec![0x42u8; 40 * 1024];
    let rec = 0x7cb0_0003u64;
    let mut slab = TableCbvSlab::default();
    let mut fills = PendingCbvFills::new();
    let mut epoch = None;
    let ep = list.cbv_epoch();
    for i in 0..40u64 {
        let addr = data.as_ptr() as u64 + i * 1024;
        bind_scratch_cbv(
            rec, &list, &heap, d0, addr, 1024, ep, true, &mut epoch, &mut slab, &mut fills,
        );
    }
    fills.flush(&list);
    let (fill_count, fill_bytes, _) = list.constant_bench_allocations();
    assert_eq!(fill_count, 40);
    assert_eq!(fill_bytes, 40 * 1024);

    // Resetting the host list increments `reset_gen`: binding the same address again
    // must re-acquire a fresh slab and emit a fresh fill even without calling `forget`.
    let gen_before = list.reset_gen();
    list.close();
    list.reset();
    assert!(list.reset_gen() > gen_before);

    bind_scratch_cbv(
        rec,
        &list,
        &heap,
        d0 + 1,
        data.as_ptr() as u64,
        1024,
        list.cbv_epoch(),
        true,
        &mut epoch,
        &mut slab,
        &mut fills,
    );
    fills.flush(&list);
    let (fill_count_after, fill_bytes_after, _) = list.constant_bench_allocations();
    assert_eq!(
        fill_count_after, 1,
        "list reset must invalidate cached CBV and slab"
    );
    assert_eq!(fill_bytes_after, 1024);

    forget(rec);
    slab.clear();
    heap.release_many(heap.id(), &[(d0, 2)]);
    list.close();
    list.reset();
}

#[test]
fn shadow_small_written_counter_tracks_gpu_writes() {
    let Some(h) = host() else { return };
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
    };
    // SAFETY: fresh private 4 KiB allocation for a small title buffer.
    let at = unsafe {
        VirtualAlloc(
            std::ptr::null(),
            4096,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    } as usize;
    assert_ne!(at, 0);
    let key = 0x7cb0_5100usize;
    crate::shadow::register(key, at as u64, 4096);
    let list = h.new_list().unwrap();
    {
        let shadow = crate::shadow::find(at as u64, 256).expect("small shadow");
        shadow.gpu_writes(&list, at as u64, 256);
        assert!(crate::shadow::any_small_written());
    }
    list.close();
    list.reset();
    crate::shadow::unregister(key, at as u64);
    // SAFETY: allocation freed after unregistering.
    unsafe { VirtualFree(at as *mut _, 0, MEM_RELEASE) };
}
