//! `VICTORY_AHEAD_BATCH` on the software adapter: records clamped ahead in runs come out of
//! their slots as clamped one dispatch each, and charge the budget the same.

use super::*;

const KIND_MESH: u32 = 10;
const KIND_DISPATCH: u32 = 2;

/// The jobs: a run of mesh records, a dispatch run 16 bytes apart, one record three times, an
/// irregular one, a record of another host copy, then mesh records again.
fn jobs(src: &ID3D12Resource, other: &ID3D12Resource) -> Vec<Ahead> {
    let mut jobs: Vec<Ahead> = (0..70u64).map(|n| (src.clone(), n * 32, KIND_MESH, 32)).collect();
    jobs.extend((0..5u64).map(|n| (src.clone(), 4096 + n * 16, KIND_DISPATCH, 12)));
    jobs.extend((0..3).map(|_| (src.clone(), 64, KIND_MESH, 32)));
    jobs.push((src.clone(), 1000, KIND_MESH, 32));
    jobs.push((other.clone(), 0, KIND_MESH, 32));
    jobs.extend((0..4u64).map(|n| (src.clone(), 2048 + n * 64, KIND_MESH, 32)));
    jobs
}

#[test]
fn warp_runs_clamped_ahead_match_records_clamped_alone() {
    let Some(mut warp) = WarpHarness::new() else {
        return;
    };
    let runs = make_for_runs(&warp.device, rest::Rest::Unset, true).expect("the clamp with runs compiles");
    assert!(runs.runs && !warp.clamp.runs);
    let (src, src_ptr, _) = warp.shared_buffer(8192);
    let (other, other_ptr, _) = warp.shared_buffer(256);
    // SAFETY: mapped buffers of these sizes.
    unsafe {
        for n in 0..2048usize {
            // Group counts, some empty, some over what a mesh dispatch runs (within the
            // budget: where it runs out, the lanes of a run charge it in another order).
            let v: u32 = match n % 7 {
                0 => 0,
                1 => 70_000,
                _ => (n as u32 * 37) % 900,
            };
            src_ptr.cast::<u32>().add(n).write(v);
        }
        for (n, v) in [5u32, 2, 3].iter().enumerate() {
            src_ptr.cast::<u32>().add(1024 + 4 * n).write(*v);
        }
        std::ptr::write_bytes(other_ptr, 0, 256);
        other_ptr.cast::<u32>().write(17);
    }
    let jobs = jobs(&src, &other);
    let slots = jobs.len() as u64 * AHEAD_SLOT;
    let mut out = Vec::new();
    for by_runs in [false, true] {
        let (_budget, budget_ptr, budget_gpu) = warp.shared_buffer(256);
        let (readback, readback_ptr, _) = warp.shared_buffer(slots);
        let chunk = warp.default_uav(AHEAD_SLOTS * AHEAD_SLOT);
        // SAFETY: mapped buffers of these sizes.
        unsafe {
            std::ptr::write_bytes(budget_ptr, 0, 256);
            std::ptr::write_bytes(readback_ptr, 0xCD, slots as usize);
        }
        let mut chunks = [(chunk.clone(), false)];
        let clamp = if by_runs { &runs } else { &warp.clamp };
        record_ahead_with(clamp, &warp.list, budget_gpu, &mut chunks, &jobs);
        assert!(chunks[0].1);
        done_on(&warp.list, &chunk);
        // SAFETY: an open list and live buffers.
        unsafe { warp.list.CopyBufferRegion(&readback, 0, &chunk, 0, slots) };
        warp.submit_and_wait();
        // SAFETY: the mappings hold what the copy and the clamps wrote.
        let (made, budget) = unsafe {
            (
                std::slice::from_raw_parts(readback_ptr.cast::<u32>(), (slots / 4) as usize).to_vec(),
                std::slice::from_raw_parts(budget_ptr.cast::<u32>(), 64).to_vec(),
            )
        };
        out.push((made, budget));
    }
    let (alone, run) = (&out[0], &out[1]);
    for (n, job) in jobs.iter().enumerate() {
        let words = (job.3 / 4) as usize;
        let at = n * (AHEAD_SLOT / 4) as usize;
        assert_eq!(run.0[at..at + words], alone.0[at..at + words], "slot {n}: {job:?}");
    }
    assert_ne!(alone.1[0], 0, "charged");
    assert_eq!(run.1, alone.1, "the budget and its diagnostic words");
}
