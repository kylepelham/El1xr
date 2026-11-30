//! (racefix, #57) `VICTORY_DSTORAGE_HOLD_BARRIER=1` (Live; off by default):
//! when a half-full DirectStorage queue submits itself (`Lanes::submit_as`
//! with `explicit == false`), once a `Status` entry has been held behind a
//! `PAGE_DESTINATION` read, every command enqueued after that `Status`
//! (including plain-address reads) is also held until the title's explicit
//! `Submit()` (or a full-queue flush).
//!
//! Without it, a plain read enqueued after a held `Status` bypassed
//! `lane.held`, took a lower `seq` than the earlier `Status`, and ran ahead
//! of it:
//! 1. If that later plain read failed, `Lane::flush`'s
//!    `self.failures.split_off(&seq)` reported its error on the *earlier*
//!    status entry while the later status entry wrongly reported `S_OK`.
//! 2. The later plain read wrote its destination before the earlier status
//!    barrier completed (and before `Submit()`).
//! 3. While that later read ran, the earlier status stalled waiting for it.
//!
//! Not in any shader or pipeline cache key.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use victory_core::settings::Live;

static ON: Live = Live::flag("VICTORY_DSTORAGE_HOLD_BARRIER");
static SAID: AtomicBool = AtomicBool::new(false);
static HELD_READS: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
thread_local! {
    static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether `VICTORY_DSTORAGE_HOLD_BARRIER=1` is active.
pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED.with(std::cell::Cell::get) {
        return forced;
    }
    let on = ON.get_bool();
    if on && !SAID.swap(true, Relaxed) {
        tracing::info!(
            "dstorage hold barrier (VICTORY_DSTORAGE_HOLD_BARRIER=1): auto-submits keep plain reads behind a held status in order"
        );
    }
    on
}

#[cfg(test)]
pub(super) fn with_forced<R>(value: bool, f: impl FnOnce() -> R) -> R {
    struct Reset(Option<bool>);
    impl Drop for Reset {
        fn drop(&mut self) {
            FORCED.with(|c| c.set(self.0));
        }
    }
    let prev = FORCED.with(|c| c.replace(Some(value)));
    let _reset = Reset(prev);
    f()
}

/// Decides whether an auto-submitted command (`explicit == false`) must be
/// held in `lane.held` until the title's explicit `Submit()`.
///
/// - `is_page_read`: `Command::Read` with `PAGE_DESTINATION` set.
/// - `is_status`: `Command::Status`.
/// - `has_held`: `!lane.held.is_empty()`.
/// - `has_held_status`: `lane.held` already holds at least one `Command::Status`.
/// - `barrier_on`: `VICTORY_DSTORAGE_HOLD_BARRIER=1`.
pub(super) fn should_hold(
    is_page_read: bool,
    is_status: bool,
    has_held: bool,
    has_held_status: bool,
    barrier_on: bool,
) -> bool {
    if is_page_read {
        return true;
    }
    if is_status {
        return has_held;
    }
    // Plain-address read: only held when the switch is on and a status barrier
    // is already held ahead of it.
    if barrier_on && has_held_status {
        let n = HELD_READS.fetch_add(1, Relaxed) + 1;
        if n <= 8 || n.is_power_of_two() {
            tracing::info!(
                held_plain_reads = n,
                "dstorage hold barrier (VICTORY_DSTORAGE_HOLD_BARRIER=1): plain read held behind a held status"
            );
        }
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::dstorage::{
        Command, INVALID_DATA, Instance, Lane, Lanes, PAGE_DESTINATION, Request, Status,
        StatusArray, add_ref_instance,
    };
    use crate::modules::xasync::E_PENDING;
    use crate::modules::xgameruntime::{HRESULT, S_OK};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicI32, Ordering};

    fn test_lanes() -> Lanes {
        Lanes {
            lanes: HashMap::from([(0, Lane::new(0, 64))]),
            next_id: 1,
            next_seq: 0,
            staged: 0,
            staging: 256 << 20,
            starved: false,
            bcpack_running: 0,
            bcpack_cap: usize::MAX,
            bcpack_waits: 0,
            clock: [0; 3],
            now: 0,
            lane_now: [0; 3],
            done: Default::default(),
            refused: 0,
            bcpack: Default::default(),
            since: None,
        }
    }

    fn make_status_array(n: usize) -> *mut Instance<StatusArray> {
        let entries = (0..n).map(|_| AtomicI32::new(E_PENDING)).collect();
        Instance::create(
            crate::modules::xgameruntime::Object::new("test status", &super::super::STATUS_VTABLE),
            StatusArray { entries },
        )
        .cast()
    }

    fn read_cmd(options: u64, tag: u64) -> Command {
        Command::Read(
            Request {
                options,
                destination: std::ptr::null_mut(),
                page_offset: 0,
                destination_size: 4096,
                source: std::ptr::null(),
                offset: 0,
                source_size: 4096,
                intermediate_size: 0,
                tag,
                name: std::ptr::null(),
            },
            super::super::file_hold::FileHold::default(),
        )
    }

    fn status_cmd(array: *mut Instance<StatusArray>, index: u32) -> Command {
        add_ref_instance(array);
        Command::Status(Status { array, index })
    }

    fn entry_val(array: *mut Instance<StatusArray>, index: usize) -> HRESULT {
        // SAFETY: live test status array.
        unsafe { &*array }.state.entries[index].load(Ordering::Acquire)
    }

    /// Deterministic repro: `[PAGE_DESTINATION Read1, Status1, Plain Read2 (fails), Status2]`
    /// followed by half-full auto-submit (`submit_as(0, false)`) and explicit `submit(0)`.
    ///
    /// Off: Plain Read2 jumps ahead of Status1, runs early, and misattributes its
    /// failure to Status1 while Status2 wrongly completes S_OK.
    /// On: Plain Read2 stays held behind Status1; Status1 gets S_OK and Status2
    /// gets Read2's failure.
    #[test]
    fn auto_submit_reorders_plain_read_past_held_status_when_off_and_preserves_order_when_on() {
        for (on, expect_early_plain, expect_s0, expect_s1) in [
            (false, true, INVALID_DATA, S_OK),
            (true, false, S_OK, INVALID_DATA),
        ] {
            with_forced(on, || {
                let mut l = test_lanes();
                let array = make_status_array(2);
                {
                    let lane = l.lanes.get_mut(&0).unwrap();
                    lane.unsubmitted.push(read_cmd(PAGE_DESTINATION, 1));
                    lane.unsubmitted.push(status_cmd(array, 0));
                    lane.unsubmitted.push(read_cmd(0, 2)); // plain read after Status 0
                    lane.unsubmitted.push(status_cmd(array, 1));
                }
                // Half-full auto-submit before the title's explicit Submit().
                l.submit_as(0, false);

                if expect_early_plain {
                    // Bug reproduced when OFF: Read 2 started BEFORE Status 0 & Submit!
                    let premature = l.start().expect("off: plain read jumped past held status");
                    assert_eq!(premature.request.tag, 2);
                    l.finish(&premature, Err(INVALID_DATA));
                    // Explicit Submit drains Read 1, Status 0, Status 1.
                    l.submit(0);
                    let r1 = l.start().expect("Read 1");
                    assert_eq!(r1.request.tag, 1);
                    l.finish(&r1, Ok(()));
                } else {
                    // Fixed when ON: nothing jumps ahead of Status 0.
                    assert!(l.start().is_none(), "on: plain read held behind Status 0");
                    l.submit(0);
                    let r1 = l.start().expect("Read 1");
                    let r2 = l.start().expect("Read 2");
                    assert_eq!((r1.request.tag, r2.request.tag), (1, 2));
                    // Even while Read 2 is still running, finishing Read 1 completes Status 0 cleanly!
                    l.finish(&r1, Ok(()));
                    assert_eq!(entry_val(array, 0), S_OK);
                    assert_eq!(entry_val(array, 1), E_PENDING);
                    l.finish(&r2, Err(INVALID_DATA));
                }
                assert_eq!(entry_val(array, 0), expect_s0, "on={on} status 0");
                assert_eq!(entry_val(array, 1), expect_s1, "on={on} status 1");
                super::super::release(array);
            });
        }
    }

    /// Randomized model (500 rounds): mixes PAGE_DESTINATION reads, plain reads,
    /// multiple status barriers, random half-full auto-submits, random out-of-order
    /// completions, and random per-read failures.
    ///
    /// Proves that with the switch OFF cross-segment failure misattribution and
    /// premature post-barrier starts occur repeatedly, and with the switch ON
    /// both counts are strictly 0 across all 500 rounds.
    #[test]
    fn randomized_auto_submit_segments_never_cross_status_barrier_when_on() {
        let run = |on: bool| -> (usize, usize) {
            let mut wrong_status = 0usize;
            let mut premature_starts = 0usize;
            let mut rng = 0x5EED_CAFE_1234_5678u64;
            let mut next = || {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                rng
            };

            with_forced(on, || {
                for _round in 0..500 {
                    let mut l = test_lanes();
                    let segments = 2 + (next() % 4) as usize;
                    let array = make_status_array(segments);
                    let mut expected_hr = vec![S_OK; segments];
                    let mut read_fail: HashMap<u64, Result<(), HRESULT>> = HashMap::new();
                    let mut read_seg: HashMap<u64, usize> = HashMap::new();
                    let mut next_tag = 1u64;
                    let mut in_flight = Vec::new();
                    let mut saw_held_status_before_submit = false;
                    let mut first_held_status_seg = usize::MAX;

                    for seg in 0..segments {
                        let reads_in_seg = 1 + (next() % 4) as usize;
                        for _ in 0..reads_in_seg {
                            let is_paged = (next() % 2) == 0;
                            let fails = (next() % 4) == 0;
                            let hr = if fails {
                                let code = INVALID_DATA - (seg as i32);
                                if expected_hr[seg] == S_OK {
                                    expected_hr[seg] = code;
                                }
                                Err(code)
                            } else {
                                Ok(())
                            };
                            let tag = next_tag;
                            next_tag += 1;
                            read_fail.insert(tag, hr);
                            read_seg.insert(tag, seg);
                            l.lanes
                                .get_mut(&0)
                                .unwrap()
                                .unsubmitted
                                .push(read_cmd(if is_paged { PAGE_DESTINATION } else { 0 }, tag));
                        }
                        l.lanes
                            .get_mut(&0)
                            .unwrap()
                            .unsubmitted
                            .push(status_cmd(array, seg as u32));

                        // Randomly trigger a half-full auto-submit mid-batch.
                        if (next() % 2) == 0 {
                            l.submit_as(0, false);
                            let has_status = l.lanes[&0]
                                .held
                                .iter()
                                .any(|c| matches!(c, Command::Status(_)));
                            if has_status && !saw_held_status_before_submit {
                                saw_held_status_before_submit = true;
                                first_held_status_seg = l.lanes[&0]
                                    .held
                                    .iter()
                                    .find_map(|c| match c {
                                        Command::Status(s) => Some(s.index as usize),
                                        _ => None,
                                    })
                                    .unwrap();
                            }
                            while let Some(job) = l.start() {
                                if saw_held_status_before_submit
                                    && read_seg[&job.request.tag] > first_held_status_seg
                                {
                                    premature_starts += 1;
                                }
                                in_flight.push(job);
                            }
                            // Randomly complete some in-flight jobs before explicit Submit.
                            while !in_flight.is_empty() && (next() % 2) == 0 {
                                let idx = (next() as usize) % in_flight.len();
                                let job = in_flight.swap_remove(idx);
                                let res = read_fail[&job.request.tag];
                                l.finish(&job, res);
                            }
                        }
                    }

                    // Explicit Submit drains everything remaining.
                    l.submit(0);
                    while let Some(job) = l.start() {
                        in_flight.push(job);
                    }
                    // Complete remaining jobs in random order.
                    while !in_flight.is_empty() {
                        let idx = (next() as usize) % in_flight.len();
                        let job = in_flight.swap_remove(idx);
                        let res = read_fail[&job.request.tag];
                        l.finish(&job, res);
                    }

                    for seg in 0..segments {
                        if entry_val(array, seg) != expected_hr[seg] {
                            wrong_status += 1;
                        }
                    }
                    super::super::release(array);
                }
            });
            (premature_starts, wrong_status)
        };

        let (off_premature, off_wrong) = run(false);
        assert!(
            off_premature > 0 && off_wrong > 0,
            "off must reproduce both premature starts ({off_premature}) and wrong status attribution ({off_wrong})"
        );
        let (on_premature, on_wrong) = run(true);
        assert_eq!(
            on_premature, 0,
            "on: zero reads may cross a held status barrier"
        );
        assert_eq!(
            on_wrong, 0,
            "on: zero cross-segment failure misattributions"
        );
    }
}
