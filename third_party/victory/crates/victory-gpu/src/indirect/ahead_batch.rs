//! (gpuwaste #512) `VICTORY_AHEAD_BATCH=1` (restart, off by default): the records a list's
//! prelude clamps ahead ([`super::record_ahead`]) go in one dispatch per run of them, not one
//! `Dispatch(1, 1, 1)` each, whose 64-lane group did one record with one lane (some 5,000 a
//! frame at the dock, "prelude clamps ahead" 0.51 ms in `VICTORY_GPU_COST`).
//!
//! A run is records next to each other in the list's ahead slots (so in one buffer of them,
//! 64 bytes apart) read from one host copy, of one kind and stride, whose offsets there step
//! by one amount: lane `n` of the dispatch clamps the run's record `n` from
//! `offset + n * step` into slot `first + n`. The clamp's constants say so with bit 3 of its
//! flags word, the step in the count-offset word (a record clamped ahead has no count).
//! A record alone is dispatched as before, with the same constants.
//!
//! Not the same where the list's budget runs out within a run: the lanes of one dispatch
//! charge it in an order of the card's, where the dispatches one after the other did (with no
//! wait between them, they could already overlap).

use std::borrow::Cow;

/// The clamp's flag word bit: the records are a run clamped ahead.
pub(super) const RUN: u32 = 8;

/// The switch, read once.
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("VICTORY_AHEAD_BATCH").is_ok_and(|v| v.trim() == "1");
        if on {
            tracing::info!(
                "records clamped ahead go in one dispatch per run (VICTORY_AHEAD_BATCH)"
            );
        }
        on
    })
}

const AT_LINES: &str = "    uint src_at = args_offset + id.x * stride;
    uint dst_at = id.x * stride;
";
const RUN_LINES: &str =
    "    // (VICTORY_AHEAD_BATCH) A run clamped ahead: the step between its records in the
    // count-offset word, one 64-byte slot each.
    bool run = (has_count & 8u) != 0;
    uint src_at = args_offset + id.x * (run ? count_offset : stride);
    uint dst_at = id.x * (run ? 64u : stride);
";

/// The clamp's source that reads runs when `on`.
pub(super) fn clamp_source(source: &str, on: bool) -> Cow<'_, str> {
    if !on {
        return Cow::Borrowed(source);
    }
    debug_assert!(source.contains(AT_LINES));
    Cow::Owned(source.replace(AT_LINES, RUN_LINES))
}

/// What [`runs`] needs of a record clamped ahead.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Job {
    /// The host copy it is read from (its address as an object).
    pub src: usize,
    /// Its byte offset there, when it is read at it (a host copy at a 4-byte-aligned
    /// address, the record ending within 4 GiB); else `None`, and it goes alone.
    pub offset: Option<u32>,
    pub kind: u32,
    pub stride: u32,
}

/// A run: its first slot, its records, the step between their offsets.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Run {
    pub first: usize,
    pub len: usize,
    pub step: u32,
}

/// `jobs`, in their slots, cut into runs; `slots`: the slots of one buffer of them.
pub(super) fn runs(jobs: &[Job], slots: usize) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    for (index, job) in jobs.iter().enumerate() {
        if let Some(run) = out.last_mut()
            && let Some(more) = joins(&jobs[run.first], &jobs[index - 1], run, job)
            && index / slots == run.first / slots
        {
            run.step = more;
            run.len += 1;
            continue;
        }
        out.push(Run {
            first: index,
            len: 1,
            step: 0,
        });
    }
    out
}

/// The step with which `job` follows `last` in `run` (whose first is `first`), if it does.
fn joins(first: &Job, last: &Job, run: &Run, job: &Job) -> Option<u32> {
    let (Some(at), Some(last_at), Some(_)) = (job.offset, last.offset, first.offset) else {
        return None;
    };
    if job.src != first.src || job.kind != first.kind || job.stride != first.stride {
        return None;
    }
    let step = at.checked_sub(last_at)?;
    (run.len == 1 || step == run.step).then_some(step)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(src: usize, offset: u32) -> Job {
        Job {
            src,
            offset: Some(offset),
            kind: 10,
            stride: 32,
        }
    }

    #[test]
    fn records_one_step_apart_in_one_host_copy_make_one_run() {
        let jobs: Vec<Job> = (0..5).map(|n| job(1, 64 + 32 * n)).collect();
        assert_eq!(
            runs(&jobs, 1024),
            [Run {
                first: 0,
                len: 5,
                step: 32
            }]
        );
        let same: Vec<Job> = (0..3).map(|_| job(1, 64)).collect();
        assert_eq!(
            runs(&same, 1024),
            [Run {
                first: 0,
                len: 3,
                step: 0
            }],
            "one record thrice"
        );
    }

    #[test]
    fn a_run_ends_where_anything_changes() {
        let mut jobs = vec![
            job(1, 0),
            job(1, 32),
            job(1, 64),
            job(1, 160),
            job(2, 192),
            job(2, 224),
        ];
        jobs.push(Job {
            stride: 16,
            ..job(2, 256)
        });
        jobs.push(Job {
            kind: 2,
            ..job(2, 288)
        });
        jobs.push(Job {
            offset: None,
            ..job(2, 320)
        });
        jobs.push(job(2, 0));
        let got = runs(&jobs, 1024);
        assert_eq!(
            got,
            [
                Run {
                    first: 0,
                    len: 3,
                    step: 32
                },
                Run {
                    first: 3,
                    len: 1,
                    step: 0
                },
                Run {
                    first: 4,
                    len: 2,
                    step: 32
                },
                Run {
                    first: 6,
                    len: 1,
                    step: 0
                },
                Run {
                    first: 7,
                    len: 1,
                    step: 0
                },
                Run {
                    first: 8,
                    len: 1,
                    step: 0
                },
                Run {
                    first: 9,
                    len: 1,
                    step: 0
                },
            ]
        );
        let jobs: Vec<Job> = (0..6).map(|n| job(1, 32 * n)).collect();
        assert_eq!(
            runs(&jobs, 4),
            [
                Run {
                    first: 0,
                    len: 4,
                    step: 32
                },
                Run {
                    first: 4,
                    len: 2,
                    step: 32
                }
            ],
            "not across two buffers of slots"
        );
    }

    #[test]
    fn the_source_reads_runs_only_when_on() {
        let base = super::super::SOURCE;
        assert_eq!(clamp_source(base, false), base);
        let on = clamp_source(base, true);
        assert!(on.contains("bool run = (has_count & 8u) != 0;"));
        assert!(!on.contains(AT_LINES));
    }
}
