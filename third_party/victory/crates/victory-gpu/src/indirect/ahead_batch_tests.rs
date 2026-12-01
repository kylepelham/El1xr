//! `VICTORY_AHEAD_BATCH` on the software adapter: records clamped ahead in runs come out of
//! their slots as clamped one dispatch each, and charge the budget the same.
//!
//! Within the budget the two agree word for word, every round. Where the list's budget runs
//! out, which records it empties follows the order the card runs them in, and that is not
//! fixed either way: the one-record dispatches have no barrier between them and overlap too
//! (on WARP under load, a later record charges first). So the over-budget case checks only
//! what holds in any order: the budget ends full, and a slot that differs is one record
//! emptied on one side and clamped alike on the other.

use super::*;

const KIND_MESH: u32 = 10;
const KIND_DISPATCH: u32 = 2;
/// The clamp's budget as the tests compile it (no `VICTORY_INDIRECT_BUDGET_LOG2`).
const BUDGET: u32 = 1 << 27;
const ROUNDS: usize = 16;

/// The jobs: a run of mesh records, a dispatch run 16 bytes apart, one record three times, an
/// irregular one, a record of another host copy, then mesh records again.
fn jobs(src: &ID3D12Resource, other: &ID3D12Resource) -> Vec<Ahead> {
    let mut jobs: Vec<Ahead> = (0..70u64)
        .map(|n| (src.clone(), n * 32, KIND_MESH, 32))
        .collect();
    jobs.extend((0..5u64).map(|n| (src.clone(), 4096 + n * 16, KIND_DISPATCH, 12)));
    jobs.extend((0..3).map(|_| (src.clone(), 64, KIND_MESH, 32)));
    jobs.push((src.clone(), 1000, KIND_MESH, 32));
    jobs.push((other.clone(), 0, KIND_MESH, 32));
    jobs.extend((0..4u64).map(|n| (src.clone(), 2048 + n * 64, KIND_MESH, 32)));
    jobs
}

/// Fills the host copies: group counts, some empty, some all over what a mesh dispatch runs
/// (`heavy`: every seventh word 70,000, with one large dispatch record about 1.4 budgets in
/// all; else only word 8's, and small dispatch records at words 1024 + 4n).
fn fill(src: *mut u8, other: *mut u8, heavy: bool) {
    // SAFETY: the tests' mapped buffers of 8192 and 256 bytes.
    unsafe {
        for n in 0..2048usize {
            let v: u32 = match n % 7 {
                0 => 0,
                1 if heavy || n == 8 => 70_000,
                1 => 1,
                _ => (n as u32 * 37) % 900,
            };
            src.cast::<u32>().add(n).write(v);
        }
        // Light: small dispatch records. Heavy: the x of the first three 5, 2 and 3, the third
        // then 3 x 421 x 458 groups (37M threads).
        for n in 0..5usize {
            let record: &[u32] = match (heavy, n) {
                (true, 0..=2) => &[[5, 2, 3][n]],
                (true, _) => &[],
                (false, _) => &[n as u32 + 1, 2, 3],
            };
            for (k, v) in record.iter().enumerate() {
                src.cast::<u32>().add(1024 + 4 * n + k).write(*v);
            }
        }
        std::ptr::write_bytes(other, 0, 256);
        other.cast::<u32>().write(17);
    }
}

/// The slots' words and the budget buffer's words after `jobs` were clamped ahead, by `runs`
/// or else one dispatch a record.
fn clamped(warp: &mut WarpHarness, runs: Option<&Clamp>, jobs: &[Ahead]) -> (Vec<u32>, Vec<u32>) {
    let slots = jobs.len() as u64 * AHEAD_SLOT;
    let (_budget, budget_ptr, budget_gpu) = warp.shared_buffer(256);
    let (readback, readback_ptr, _) = warp.shared_buffer(slots);
    let chunk = warp.default_uav(AHEAD_SLOTS * AHEAD_SLOT);
    // SAFETY: mapped buffers of these sizes.
    unsafe {
        std::ptr::write_bytes(budget_ptr, 0, 256);
        std::ptr::write_bytes(readback_ptr, 0xCD, slots as usize);
    }
    let mut chunks = [(chunk.clone(), false)];
    let clamp = runs.unwrap_or(&warp.clamp);
    record_ahead_with(clamp, &warp.list, budget_gpu, &mut chunks, jobs);
    assert!(chunks[0].1);
    done_on(&warp.list, &chunk);
    // SAFETY: an open list and live buffers.
    unsafe { warp.list.CopyBufferRegion(&readback, 0, &chunk, 0, slots) };
    warp.submit_and_wait();
    // SAFETY: the mappings hold what the copy and the clamps wrote.
    unsafe {
        (
            std::slice::from_raw_parts(readback_ptr.cast::<u32>(), (slots / 4) as usize).to_vec(),
            std::slice::from_raw_parts(budget_ptr.cast::<u32>(), 64).to_vec(),
        )
    }
}

/// Slot `n`'s words of `words`.
fn slot<'a>(words: &'a [u32], n: usize, job: &Ahead) -> &'a [u32] {
    let at = n * (AHEAD_SLOT / 4) as usize;
    &words[at..at + (job.3 / 4) as usize]
}

/// The harness, the clamp that reads runs, and the host copies filled as `heavy` says.
fn setup(heavy: bool) -> Option<(WarpHarness, Clamp, Vec<Ahead>)> {
    let warp = WarpHarness::new()?;
    let runs =
        make_for_runs(&warp.device, rest::Rest::Unset, true).expect("the clamp with runs compiles");
    assert!(runs.runs && !warp.clamp.runs);
    let (src, src_ptr, _) = warp.shared_buffer(8192);
    let (other, other_ptr, _) = warp.shared_buffer(256);
    fill(src_ptr, other_ptr, heavy);
    let jobs = jobs(&src, &other);
    Some((warp, runs, jobs))
}

#[test]
fn warp_runs_clamped_ahead_match_records_clamped_alone() {
    let Some((mut warp, runs, jobs)) = setup(false) else {
        return;
    };
    let first = clamped(&mut warp, None, &jobs);
    assert!(
        first.1[0] != 0 && first.1[0] < BUDGET / 2,
        "within the budget, so its order cannot matter: {}",
        first.1[0]
    );
    for round in 0..ROUNDS {
        let alone = clamped(&mut warp, None, &jobs);
        let run = clamped(&mut warp, Some(&runs), &jobs);
        assert_eq!(
            alone, first,
            "round {round}: one dispatch a record, as the first time"
        );
        for (n, job) in jobs.iter().enumerate() {
            assert_eq!(
                slot(&run.0, n, job),
                slot(&alone.0, n, job),
                "round {round}, slot {n}: {job:?}"
            );
        }
        assert_eq!(
            run.1, alone.1,
            "round {round}: the budget and its diagnostic words"
        );
    }
}

#[test]
fn warp_runs_past_the_budget_empty_whole_records_only() {
    let Some((mut warp, runs, jobs)) = setup(true) else {
        return;
    };
    for round in 0..ROUNDS / 4 {
        let alone = clamped(&mut warp, None, &jobs);
        let run = clamped(&mut warp, Some(&runs), &jobs);
        assert_eq!(
            (alone.1[0], run.1[0]),
            (BUDGET, BUDGET),
            "round {round}: the budget ends full"
        );
        for (n, job) in jobs.iter().enumerate() {
            let (a, r) = (slot(&alone.0, n, job), slot(&run.0, n, job));
            let emptied = |s: &[u32]| s[..3] == [0, 0, 0];
            assert!(
                a == r || ((emptied(a) || emptied(r)) && a[3..] == r[3..]),
                "round {round}, slot {n}: {job:?}: alone {a:?}, in a run {r:?}"
            );
        }
    }
}
