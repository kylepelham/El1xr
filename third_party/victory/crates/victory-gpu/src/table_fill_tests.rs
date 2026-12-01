//! (`VICTORY_TABLE_FILL_BESIDE`) Slots made on the pool hold what slots made at once hold.

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::core::Interface;

use super::*;
use crate::object::{S_OK, guid};

/// A 64x64 title texture of format `format` at `address`.
fn texture_at(address: u64, format: u32) -> This {
    let words: [u32; 14] = [3, 0, 0, 0, 64, 0, 64, 1 | 1 << 16, format, 1, 0, 0, 0, 0];
    let i = ID3D12Resource::IID;
    let iid = guid(i.data1, i.data2, i.data3, i.data4);
    let mut out = std::ptr::null();
    let made = crate::resource::create_at_address(
        std::ptr::null(),
        address,
        words.as_ptr().cast(),
        0,
        std::ptr::null(),
        &iid,
        &mut out,
    );
    assert_eq!(made, S_OK);
    out
}

fn bytes(host: &HostHeap, index: u32) -> Vec<u8> {
    let step = crate::host::host()
        .map(|h| unsafe {
            h.device.GetDescriptorHandleIncrementSize(
                windows::Win32::Graphics::Direct3D12::D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            )
        })
        .unwrap() as usize;
    // SAFETY: a slot of the heap, `step` bytes.
    unsafe { std::slice::from_raw_parts(host.cpu(index).ptr as *const u8, step) }.to_vec()
}

/// Representative slots (formats, a texture shown twice, memo on and off) made at once in one
/// heap and on the pool in another hold the same bytes; the list's submission wait leaves no job.
#[test]
fn slots_made_beside_hold_what_slots_made_at_once_hold() {
    FORCED.set(true);
    let Some(host) = crate::host::host() else {
        return;
    };
    let heap = |n| -> Option<&'static HostHeap> { HostHeap::new(false, n).map(|h| &*Box::leak(Box::new(h))) };
    let (Some(inline), Some(beside)) = (heap(64), heap(64)) else {
        return;
    };
    let memory = |n: usize| {
        let layout = std::alloc::Layout::from_size_align(n, 1 << 16).unwrap();
        // SAFETY: a non-zero size.
        unsafe { std::alloc::alloc_zeroed(layout) as u64 }
    };
    let textures: Vec<This> = [28, 87, 10, 41].iter().map(|&f| texture_at(memory(1 << 16), f)).collect();
    let mut views: Vec<View> = textures.iter().map(|&t| View::Shader(t as usize, None)).collect();
    views.push(View::Shader(textures[0] as usize, None));
    for memo in [false, true] {
        let list = host.new_list().unwrap();
        let mut fill = None;
        let mut copies = CopyBatch::new();
        let mut jobs = Vec::new();
        for (k, v) in views.iter().enumerate() {
            let record = [0, 0, k as u32];
            make_slot(inline, 0, record, v, k as u32, &mut copies, memo);
            let View::Shader(r, _) = v else { unreachable!() };
            jobs.push(Job::new(k as u32, record, v.clone(), Held::new(*r).unwrap()));
        }
        if !copies.is_empty() {
            copies.flush(inline);
        }
        // The list's readiness (made on the recording thread, before) is what the jobs leave.
        crate::draw::readable_with(&list, victory_shader::ResourceType::Srv, &views[0], None);
        let before = crate::table_uav_ready::buffer_tests::recorded(&list);
        send(beside, &list, 0, memo, jobs, &mut fill);
        wait_all(&[&list]);
        let after = crate::table_uav_ready::buffer_tests::recorded(&list);
        assert_eq!(before.0, after.0, "write steps and ranges, memo {memo}");
        assert_eq!(before.1, after.1, "states, twins, copy-backs, changes, memo {memo}");
        assert_eq!(before.2, after.2, "transitions, memo {memo}");
        assert_eq!(*list.fill.pending.lock().unwrap(), 0, "no job left after the submission wait");
        for k in 0..views.len() as u32 {
            assert_eq!(bytes(inline, k), bytes(beside, k), "slot {k}, memo {memo}");
        }
        list.close();
        list.reset();
    }
    FORCED.set(false);
    for t in textures {
        crate::resource::test_release_texture(t);
    }
}

/// A resource the title lets go of between the bind and the make is made all the same (held by
/// its job) and counted; one on its last release is not handed over.
#[test]
fn a_resource_let_go_before_its_make_is_held_and_counted() {
    let Some(host) = crate::host::host() else {
        return;
    };
    let Some(heap) = HostHeap::new(false, 8).map(|h| &*Box::leak(Box::new(h))) else {
        return;
    };
    let layout = std::alloc::Layout::from_size_align(1 << 16, 1 << 16).unwrap();
    // SAFETY: a non-zero size.
    let t = texture_at(unsafe { std::alloc::alloc_zeroed(layout) as u64 }, 28);
    let held = Held::new(t as usize).expect("alive");
    let before = COUNTS[C::LetGo as usize].load(Relaxed);
    // The title lets go of it: only the job's reference is left.
    crate::resource::test_release_texture(t);
    assert!(held.last());
    let list = host.new_list().unwrap();
    let mut fill = None;
    send(heap, &list, 0, false, vec![Job::new(0, [0, 0, 1], View::Shader(t as usize, None), held)], &mut fill);
    wait_kept(&fill);
    assert!(COUNTS[C::LetGo as usize].load(Relaxed) > before, "counted");
    list.close();
    list.reset();
    assert!(Held::new(0).is_none(), "nothing to hold: made at once");
}

/// A submission whose jobs are not taken yet runs them itself, and is counted.
#[test]
fn the_submission_wait_runs_jobs_and_is_counted() {
    let Some(host) = crate::host::host() else {
        return;
    };
    let Some(heap) = HostHeap::new(false, 8).map(|h| &*Box::leak(Box::new(h))) else {
        return;
    };
    let layout = std::alloc::Layout::from_size_align(1 << 16, 1 << 16).unwrap();
    // SAFETY: a non-zero size.
    let t = texture_at(unsafe { std::alloc::alloc_zeroed(layout) as u64 }, 28);
    let list = host.new_list().unwrap();
    let waits = COUNTS[C::Waits as usize].load(Relaxed);
    let mut fill = None;
    let jobs: Vec<Job> = (0..8)
        .map(|k| Job::new(k, [0, 0, k], View::Shader(t as usize, None), Held::new(t as usize).unwrap()))
        .collect();
    send(heap, &list, 0, false, jobs, &mut fill);
    wait_all(&[&list]);
    assert_eq!(*list.fill.pending.lock().unwrap(), 0);
    assert!(COUNTS[C::Waits as usize].load(Relaxed) >= waits);
    list.close();
    list.reset();
    crate::resource::test_release_texture(t);
}

#[test]
fn the_switch_is_live() {
    victory_core::settings::check_live("VICTORY_TABLE_FILL_BESIDE", "1", || ON.get_bool(), false, true);
}
