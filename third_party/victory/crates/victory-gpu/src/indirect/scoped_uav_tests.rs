//! (trustno1-coder/VIctory-NVIDIA #2360) `VICTORY_CLAMP_SCOPED_UAV`: the
//! wait before an in-place clamp names the buffers it reads and charges.

use super::*;

/// The resource a barrier names (`None`: a null UAV barrier).
fn named(b: &D3D12_RESOURCE_BARRIER) -> Option<*mut std::ffi::c_void> {
    // SAFETY: reading the union member the barrier's type says it holds.
    unsafe {
        if b.Type == D3D12_RESOURCE_BARRIER_TYPE_UAV {
            b.Anonymous.UAV.pResource.as_ref().map(Interface::as_raw)
        } else {
            b.Anonymous
                .Transition
                .pResource
                .as_ref()
                .map(Interface::as_raw)
        }
    }
}

/// A default-heap buffer shaders cannot write as unordered access.
fn read_only_buffer(device: &ID3D12Device) -> ID3D12Resource {
    let mut out: Option<ID3D12Resource> = None;
    // SAFETY: a valid buffer description.
    unsafe {
        device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &crate::texpool::buffer_desc(256, D3D12_RESOURCE_FLAG_NONE),
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut out,
            )
            .unwrap();
    }
    out.unwrap()
}

/// Scoped: one UAV barrier on each distinct buffer, then the scratch
/// buffer's move; unscoped: the null barrier as before; no wait: the move.
#[test]
fn entry_scopes_dedups_and_keeps_the_move() {
    let Some(warp) = WarpHarness::new() else {
        return;
    };
    let src = warp.default_uav(256);
    let count = warp.default_uav(256);
    let (budget, _, _) = warp.shared_buffer(256);
    let dst = warp.default_uav(256);
    let common = D3D12_RESOURCE_STATE_COMMON;

    let (b, len) = scoped_uav::entry(true, Some(&[&src, &src, &budget]), &dst, common);
    assert_eq!(len, 3, "the source named twice is waited on once");
    assert_eq!(b[0].Type, D3D12_RESOURCE_BARRIER_TYPE_UAV);
    assert_eq!(named(&b[0]), Some(src.as_raw()));
    assert_eq!(b[1].Type, D3D12_RESOURCE_BARRIER_TYPE_UAV);
    assert_eq!(named(&b[1]), Some(budget.as_raw()));
    assert_eq!(b[2].Type, D3D12_RESOURCE_BARRIER_TYPE_TRANSITION);
    assert_eq!(named(&b[2]), Some(dst.as_raw()));
    // SAFETY: a transition barrier.
    unsafe {
        assert_eq!(b[2].Anonymous.Transition.StateBefore, common);
        assert_eq!(
            b[2].Anonymous.Transition.StateAfter,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS
        );
    }

    let argument = D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT;
    let (b, len) = scoped_uav::entry(true, Some(&[&src, &count, &budget]), &dst, argument);
    assert_eq!(len, 4);
    for (barrier, res) in b[..3].iter().zip([&src, &count, &budget]) {
        assert_eq!(barrier.Type, D3D12_RESOURCE_BARRIER_TYPE_UAV);
        assert_eq!(
            named(barrier),
            Some(res.as_raw()),
            "no null barrier when scoped"
        );
    }
    assert_eq!(b[3].Type, D3D12_RESOURCE_BARRIER_TYPE_TRANSITION);

    let (b, len) = scoped_uav::entry(true, None, &dst, common);
    assert_eq!(len, 2, "unscoped: the null barrier and the move, as before");
    assert_eq!(b[0].Type, D3D12_RESOURCE_BARRIER_TYPE_UAV);
    assert_eq!(named(&b[0]), None);
    assert_eq!(b[1].Type, D3D12_RESOURCE_BARRIER_TYPE_TRANSITION);

    let (b, len) = scoped_uav::entry(false, Some(&[&src, &count, &budget]), &dst, common);
    assert_eq!(len, 1, "without waits only the move");
    assert_eq!(b[0].Type, D3D12_RESOURCE_BARRIER_TYPE_TRANSITION);
}

/// A buffer shaders cannot write as unordered access keeps the null
/// barrier (only an alias could have written its memory).
#[test]
fn buffers_refuse_what_shaders_cannot_write() {
    let Some(warp) = WarpHarness::new() else {
        return;
    };
    let src = warp.default_uav(256);
    let count = warp.default_uav(256);
    let (budget, _, _) = warp.shared_buffer(256);
    let plain = read_only_buffer(&warp.device);

    let (b, len) = scoped_uav::buffers(&src, None, &budget).expect("both writable");
    assert_eq!(len, 2);
    assert_eq!(b[0].as_raw(), src.as_raw());
    assert_eq!(b[1].as_raw(), budget.as_raw());
    let (b, len) = scoped_uav::buffers(&src, Some(&count), &budget).expect("all writable");
    assert_eq!(len, 3);
    assert_eq!(b[1].as_raw(), count.as_raw());
    assert!(scoped_uav::buffers(&plain, None, &budget).is_none());
    assert!(scoped_uav::buffers(&src, Some(&plain), &budget).is_none());
}

/// A shader of the list writes two dispatch records; two clamps right
/// after it, one per record, charging one budget, with the scoped wait
/// before each: both records run and the budget is charged as with the
/// null barrier.
#[test]
fn warp_scoped_clamps_run_shader_written_records_like_the_null_wait() {
    let Some(mut warp) = WarpHarness::new() else {
        return;
    };
    const WRITER_CS: &str = r#"
#define RS "UAV(u0)"
RWByteAddressBuffer args : register(u0);
[RootSignature(RS)]
[numthreads(1, 1, 1)]
void main() {
    args.Store3(0, uint3(3u, 1u, 1u));
    args.Store3(32, uint3(4u, 1u, 1u));
}
"#;
    let writer = compile_cs(&warp.device, WRITER_CS).expect("writer shader must compile");
    let sig = warp.signature(2, 12);
    let mut results = Vec::new();
    for scoped in [false, true] {
        let (src, src_ptr, src_gpu) = warp.shared_buffer(256);
        let (budget, budget_ptr, budget_gpu) = warp.shared_buffer(256);
        let (_hits, hits_ptr, hits_gpu) = warp.shared_buffer(256);
        let dst = [warp.default_uav(64), warp.default_uav(64)];
        // SAFETY: mapped buffers of these sizes; nothing runs yet.
        unsafe {
            std::ptr::write_bytes(src_ptr, 0, 256);
            std::ptr::write_bytes(budget_ptr, 0, 256);
            std::ptr::write_bytes(hits_ptr, 0, 256);
        }
        let budget_buf = scoped.then_some(&budget);
        // SAFETY: an open list, live buffers and pipelines.
        unsafe {
            warp.list.SetComputeRootSignature(&writer.root);
            warp.list.SetPipelineState(&writer.pso);
            warp.list.SetComputeRootUnorderedAccessView(0, src_gpu);
            warp.list.Dispatch(1, 1, 1);
        }
        for (i, dst) in dst.iter().enumerate() {
            assert!(record_clamp_with(
                &warp.clamp,
                &warp.list,
                (dst, D3D12_RESOURCE_STATE_COMMON),
                (budget_buf, budget_gpu),
                (&src, i as u64 * 32),
                None,
                (2, 12, 1),
                0,
            ));
        }
        // SAFETY: as above; the scratch buffers are readable as arguments.
        unsafe {
            warp.list.SetComputeRootSignature(&warp.worker.root);
            warp.list.SetPipelineState(&warp.worker.pso);
            warp.list.SetComputeRootUnorderedAccessView(0, hits_gpu);
            for dst in &dst {
                warp.list.ExecuteIndirect(&sig, 1, dst, 0, None, 0);
            }
        }
        for dst in &dst {
            done_on(&warp.list, dst);
        }
        warp.submit_and_wait();
        // SAFETY: the list has finished; mapped buffers.
        let (hits, spent) = unsafe {
            (
                hits_ptr.cast::<u32>().read_volatile(),
                budget_ptr.cast::<u32>().read_volatile(),
            )
        };
        assert_eq!(
            hits, 7,
            "both shader-written records (3 + 4 groups) run, scoped={scoped}"
        );
        assert_ne!(spent, 0, "the clamps charge the budget, scoped={scoped}");
        results.push((hits, spent));
    }
    assert_eq!(
        results[0], results[1],
        "scoped and null waits give the same"
    );
    assert!(warp.messages.is_empty(), "{:?}", warp.messages);
}
