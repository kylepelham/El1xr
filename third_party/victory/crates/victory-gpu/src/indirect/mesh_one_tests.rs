//! `VICTORY_MESH_DISPATCH_ONE` (after trustno1-coder/VIctory-NVIDIA #996):
//! a mesh record of x alone, as the console's terrain batches write them
//! (`(1593, 0, 0)`), comes out of the clamp and the sanitizer as `(x, 1, 1)`.

use super::*;

const KIND_MESH: u32 = 10;

/// Unset, the sources are the ones they always were.
#[test]
fn the_switch_leaves_the_default_sources_alone() {
    assert!(
        matches!(mesh_one::clamp_source(SOURCE, false), std::borrow::Cow::Borrowed(s) if s == SOURCE)
    );
    assert!(
        matches!(mesh_one::sanitize_source(SANITIZE, false), std::borrow::Cow::Borrowed(s) if s == SANITIZE)
    );
    let clamp = mesh_one::clamp_source(SOURCE, true);
    assert!(clamp.contains("uint3(min(g.x, 65535u), 1u, 1u) : uint3(0, 0, 0);"));
    assert!(!clamp.contains("min(g.y, 1u)"));
    let san = mesh_one::sanitize_source(SANITIZE, true);
    assert!(san.contains("args.Store3(e.x, uint3(g.x, 1u, 1u))"));
    // With the other switches' rewrites too.
    let all = wide::clamp_source(SOURCE, true);
    let all = budget::clamp_source(&all, Some(30));
    assert!(mesh_one::clamp_source(&all, true).contains("uint3(min(g.x, 65535u), 1u, 1u) : uint3(0, 0, 0);"));
}

#[test]
fn short_records_are_the_ones_of_x_alone() {
    assert!(mesh_one::short([1593, 0, 0]));
    assert!(mesh_one::short([0, 0, 0]));
    assert!(mesh_one::short([519, u32::MAX, 0]));
    assert!(!mesh_one::short([64, 1, 1]));
    assert!(!mesh_one::short([65_536, 0, 0]));
}

/// A window of mesh records through the clamp with the switch's source,
/// ahead of its draws and one by one: filled records of x alone run x
/// groups and are charged x * 128; unfilled slots (all ones) stay empty
/// ahead; the words after a record are copied as they are.
#[test]
fn warp_clamp_runs_x_alone_as_x_1_1() {
    let Some(mut warp) = WarpHarness::new() else {
        return;
    };
    let source = mesh_one::clamp_source(SOURCE, true);
    let clamp = make_from(&warp.device, &source, s!("clamp")).expect("the clamp must compile");
    const STRIDE: u32 = 32;
    const RECORDS: u32 = 16;
    let filled = [[1593u32, 0, 0], [0, 1, 1], [519, u32::MAX, 0], [7, 1, 1]];
    let total = (STRIDE * RECORDS) as usize;
    let mut src = vec![0xffu8; total];
    for (i, [x, y, z]) in filled.into_iter().enumerate() {
        let words = [x, y, z, 0xAB00 + i as u32];
        for (w, word) in words.into_iter().enumerate() {
            let at = i * STRIDE as usize + w * 4;
            src[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
    }
    for ahead in [true, false] {
        let (src_buf, src_ptr, _) = warp.shared_buffer(total as u64);
        let (_budget_buf, budget_ptr, budget_gpu) = warp.shared_buffer(256);
        let (readback_buf, readback_ptr, _) = warp.shared_buffer(total as u64);
        let dst_buf = warp.default_uav(total as u64);
        // SAFETY: mapped buffers of these sizes; nothing runs yet.
        unsafe {
            std::ptr::copy_nonoverlapping(src.as_ptr(), src_ptr, total);
            std::ptr::write_bytes(budget_ptr, 0, 256);
            std::ptr::write_bytes(readback_ptr, 0, total);
        }
        assert!(record_clamp_as(
            &clamp,
            &warp.list,
            (&dst_buf, D3D12_RESOURCE_STATE_COMMON),
            budget_gpu,
            (&src_buf, 0),
            None,
            (KIND_MESH, STRIDE, RECORDS),
            if ahead { AHEAD } else { 0 },
        ));
        done_on(&warp.list, &dst_buf);
        // SAFETY: an open list; the scratch buffer is copied for the check.
        unsafe {
            warp.list.ResourceBarrier(&[transition(
                &dst_buf,
                D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            warp.list
                .CopyBufferRegion(&readback_buf, 0, &dst_buf, 0, total as u64);
        }
        warp.submit_and_wait();
        // SAFETY: the work is done; mapped buffers.
        let (spent, out) = unsafe {
            (
                (budget_ptr as *const u32).read_volatile(),
                std::slice::from_raw_parts(readback_ptr.cast::<u32>().cast_const(), total / 4)
                    .to_vec(),
            )
        };
        for (i, [x, ..]) in filled.into_iter().enumerate() {
            let rec = &out[i * 8..i * 8 + 4];
            assert_eq!(
                rec,
                [x, u32::from(x > 0), u32::from(x > 0), 0xAB00 + i as u32],
                "filled record {i}, ahead {ahead}"
            );
        }
        let charged_filled = (1593 + 519 + 7) * 128;
        if ahead {
            for i in filled.len()..RECORDS as usize {
                assert_eq!(
                    out[i * 8..i * 8 + 3],
                    [0, 0, 0],
                    "unfilled slot {i} must come out empty"
                );
                assert_eq!(
                    out[i * 8 + 3],
                    u32::MAX,
                    "the words after the record are copied"
                );
            }
            assert_eq!(spent, charged_filled, "unfilled slots charge nothing");
            // SAFETY: the work is done; mapped words.
            let ran = unsafe { (budget_ptr as *const u32).add(mesh_one::ONE_WORD).read_volatile() };
            assert_eq!(ran, 2, "(1593, 0, 0) and (519, ~0, 0) ran as nothing before");
        } else {
            for i in filled.len()..RECORDS as usize {
                assert_eq!(out[i * 8..i * 8 + 3], [65_535, 1, 1], "slot {i} one by one");
            }
            assert_eq!(spent, charged_filled + 12 * 65_535 * 128);
        }
    }
}

/// The sanitizer with the switch's source rewrites a record of x alone as
/// `(x, 1, 1)` in place, empties one over 65,535 in x, and leaves `(x, 1, 1)`
/// and draws alone; without it `(x, 0, 0)` stays as it was.
#[test]
fn warp_sanitizer_makes_x_alone_x_1_1() {
    let Some(mut warp) = WarpHarness::new() else {
        return;
    };
    let records: [[u32; 4]; 5] = [
        [1593, 0, 0, 0xAB00],
        [519, u32::MAX, 0, 0xAB01],
        [65_536, 1, 1, 0xAB02],
        [64, 1, 1, 0xAB03],
        [6, 1, 0, 0xAB04],
    ];
    let kinds = [KIND_MESH, KIND_MESH, KIND_MESH, KIND_MESH, 0];
    for on in [true, false] {
        let source = mesh_one::sanitize_source(SANITIZE, on);
        let san =
            make_from(&warp.device, &source, s!("sanitize")).expect("the sanitizer must compile");
        let bytes = std::mem::size_of_val(&records);
        let (_args_buf, args_ptr, args_gpu) = warp.shared_buffer(bytes as u64);
        let (_table_buf, table_ptr, table_gpu) = warp.shared_buffer(records.len() as u64 * 8);
        let (_note_buf, note_ptr, note_gpu) = warp.shared_buffer(256);
        let table: Vec<[u32; 2]> = (0..records.len())
            .map(|i| [i as u32 * 16, kinds[i]])
            .collect();
        let n = records.len() as u32;
        // SAFETY: mapped buffers of these sizes; nothing runs yet; an open
        // list, our root signature and pipeline.
        unsafe {
            std::ptr::copy_nonoverlapping(records.as_ptr().cast::<u8>(), args_ptr, bytes);
            std::ptr::copy_nonoverlapping(table.as_ptr().cast::<u8>(), table_ptr, table.len() * 8);
            std::ptr::write_bytes(note_ptr, 0, 256);
            let l = &warp.list;
            l.SetComputeRootSignature(&san.root);
            l.SetPipelineState(&san.pso);
            l.SetComputeRoot32BitConstants(0, 1, (&raw const n).cast(), 0);
            l.SetComputeRootShaderResourceView(1, table_gpu);
            l.SetComputeRootUnorderedAccessView(2, args_gpu);
            l.SetComputeRootUnorderedAccessView(3, note_gpu);
            l.Dispatch(1, 1, 1);
        }
        warp.submit_and_wait();
        // SAFETY: the work is done; mapped words.
        let (out, emptied) = unsafe {
            (
                std::slice::from_raw_parts(args_ptr.cast::<[u32; 4]>().cast_const(), records.len())
                    .to_vec(),
                (note_ptr as *const u32).add(5).read_volatile(),
            )
        };
        if on {
            assert_eq!(
                out,
                [
                    [1593, 1, 1, 0xAB00],
                    [519, 1, 1, 0xAB01],
                    [0, 0, 0, 0xAB02],
                    [64, 1, 1, 0xAB03],
                    [6, 1, 0, 0xAB04],
                ]
            );
            assert_eq!(emptied, 1);
        } else {
            assert_eq!(out[0], [1593, 0, 0, 0xAB00], "off: x alone stays as it was");
            assert_eq!(out[1], [0, 0, 0, 0xAB01]);
            assert_eq!(out[2], [0, 0, 0, 0xAB02]);
            assert_eq!(emptied, 2);
        }
    }
}
