//! (submitpipe, #480) `VICTORY_REFRESH_RUNS=<KiB>` (Live; 0 or unset: off): a flush refreshes
//! the ranges a copy's lists asked for, joined only where they lie within that many KiB of each
//! other, instead of the one range that covers them all.
//!
//! Off, each refresh of a copy is joined into the refresh step before it whatever lies between
//! them (`push_refresh_step`): two lists reading 1 MiB at each end of the 174 MB world heap make
//! one refresh of all of it, which the wide flush walks in 1 MiB pieces (about 6,500 pieces a
//! frame across 27 flushes, perfaudit r3), copying every page the title wrote in between and
//! re-arming its guards, though no list of that flush reads those pages. With the switch, the
//! copy's consecutive refreshes (those with no shader write or barrier of the copy between them,
//! which commute) are sorted and joined where their gap is at most the setting, when the batch
//! is taken for its flush ([`normalize`]).
//!
//! Correctness: every range a list asked for is still brought up to date before the lists run.
//! A page in a gap is left as it was; a later flush whose lists read it asks for it and
//! refreshes it then (the write watch and the guards keep its write until a refresh takes it).
//! A gap page the card writes is compared after the submission against what the copy held when
//! it was uploaded, so the title's newer bytes there are not written back over. The write-watch
//! asking ahead still covers the whole span (`refresh_span`, unchanged). Risk: a list that reads
//! more of a copy than it asked for (a range bound shorter than the shader reads) read fresh
//! bytes by luck when a neighbour's refresh covered them; with the switch it reads old bytes
//! there: stale textures, flickering geometry or a wrong HUD in the PNGs. Not in any key.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::ShadowStep;

static RUNS: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_REFRESH_RUNS", |v| {
        v.and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(0)
    });

/// The largest gap joined, in bytes, with the switch on.
pub(super) fn gap() -> Option<usize> {
    match RUNS.get() {
        0 => None,
        kib => Some((kib as usize).saturating_mul(1024)),
    }
}

/// Whether `[address, end)` joins the refresh `[from, to)` before it: always with the switch
/// off (`gap` none), else when they overlap or lie within `gap` of each other.
pub(super) fn joins(
    gap: Option<usize>,
    from: usize,
    to: usize,
    address: usize,
    end: usize,
) -> bool {
    gap.is_none_or(|g| address <= to.saturating_add(g) && from <= end.saturating_add(g))
}

/// Ranges asked for, the bytes the runs of them cover, and the bytes the ranges that cover each
/// run of a copy's consecutive refreshes would have, since the last line.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Sorts each run of consecutive refreshes in `steps` and joins those within `gap` bytes.
pub(super) fn normalize(steps: &mut Vec<ShadowStep>, gap: usize) {
    let mut out: Vec<ShadowStep> = Vec::with_capacity(steps.len());
    let mut run: Vec<(usize, usize)> = Vec::new();
    for &s in steps.iter() {
        match s {
            ShadowStep::Refresh(a, e) => run.push((a, e)),
            other => {
                join_run(&mut run, &mut out, gap);
                out.push(other);
            }
        }
    }
    join_run(&mut run, &mut out, gap);
    *steps = out;
}

/// Appends `run` (consecutive refreshes) to `out` sorted and joined within `gap`, and empties it.
fn join_run(run: &mut Vec<(usize, usize)>, out: &mut Vec<ShadowStep>, gap: usize) {
    if run.is_empty() {
        return;
    }
    run.sort_unstable();
    let hull = run.iter().map(|r| r.1).max().unwrap_or(0) - run[0].0;
    let first = out.len();
    for &(a, e) in run.iter() {
        let open = out.len() > first;
        match out.last_mut() {
            Some(ShadowStep::Refresh(_, to)) if open && a <= to.saturating_add(gap) => {
                *to = (*to).max(e)
            }
            _ => out.push(ShadowStep::Refresh(a, e)),
        }
    }
    let covered: usize = out[first..]
        .iter()
        .map(|s| match *s {
            ShadowStep::Refresh(a, e) => e - a,
            _ => 0,
        })
        .sum();
    COUNTS[0].fetch_add(run.len() as u64, Relaxed);
    COUNTS[1].fetch_add((out.len() - first) as u64, Relaxed);
    COUNTS[2].fetch_add(covered as u64, Relaxed);
    COUNTS[3].fetch_add(hull as u64, Relaxed);
    run.clear();
}

/// With the batch flush's lines.
pub(super) fn line(frames: f64) {
    super::ask::runs_line(frames);
    crate::refresh_skip::line(frames);
    crate::shadow::partial_clean::line(frames);
    crate::host::ask_share::line(frames);
    super::late::signal_early::line(frames);
    let [asked, runs, covered, hull] =
        [0, 1, 2, 3].map(|i| COUNTS[i].swap(0, Relaxed) as f64 / frames);
    if let Some(g) = gap() {
        tracing::info!(
            "refresh runs per frame (VICTORY_REFRESH_RUNS={}): {asked:.0} ranges asked for refreshed as {runs:.0} runs over {:.1} MB, \
             where the ranges covering them would have been {:.1} MB",
            g / 1024,
            covered / 1e6,
            hull / 1e6,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{ShadowStep, joins, normalize};

    const R: fn(usize, usize) -> ShadowStep = ShadowStep::Refresh;

    #[test]
    fn off_joins_everything_and_on_only_near_ranges() {
        assert!(joins(None, 0, 10, 1000, 1010));
        assert!(joins(Some(16), 0, 10, 20, 30));
        assert!(
            joins(Some(16), 100, 110, 80, 90),
            "before it, within the gap"
        );
        assert!(!joins(Some(16), 0, 10, 40, 50));
        assert!(!joins(Some(16), 100, 110, 0, 50));
    }

    #[test]
    fn runs_are_sorted_and_joined_within_the_gap_only() {
        let mut steps = vec![
            R(1000, 1100),
            R(0, 10),
            R(1105, 1200),
            R(5, 20),
            ShadowStep::Write(50, 4),
            R(0, 10),
            ShadowStep::Barrier,
            R(900, 950),
            R(10, 20),
        ];
        normalize(&mut steps, 8);
        assert_eq!(
            steps,
            vec![
                R(0, 20),
                R(1000, 1200),
                ShadowStep::Write(50, 4),
                R(0, 10),
                ShadowStep::Barrier,
                R(10, 20),
                R(900, 950),
            ]
        );
    }

    /// Over random steps: every byte each run asked for is refreshed by the run's steps, nothing
    /// outside the asked ranges and the joined gaps is, and the writes and barriers keep their
    /// places between the runs.
    #[test]
    fn every_asked_byte_is_still_refreshed_in_its_run() {
        let mut seed = 0x480_u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize
        };
        for _ in 0..2000 {
            let gap = next() % 64;
            let steps: Vec<ShadowStep> = (0..next() % 24)
                .map(|_| match next() % 6 {
                    0 => ShadowStep::Write(next() % 500, 1 + next() % 8),
                    1 => ShadowStep::Barrier,
                    _ => {
                        let a = next() % 500;
                        R(a, a + 1 + next() % 40)
                    }
                })
                .collect();
            let mut out = steps.clone();
            normalize(&mut out, gap);
            let runs = |s: &[ShadowStep]| -> Vec<(Vec<(usize, usize)>, Option<ShadowStep>)> {
                let mut v = vec![(Vec::new(), None)];
                for &x in s {
                    match x {
                        ShadowStep::Refresh(a, e) => v.last_mut().unwrap().0.push((a, e)),
                        other => {
                            v.last_mut().unwrap().1 = Some(other);
                            v.push((Vec::new(), None));
                        }
                    }
                }
                v
            };
            let (before, after) = (runs(&steps), runs(&out));
            assert_eq!(before.len(), after.len());
            for ((asked, end_a), (done, end_b)) in before.iter().zip(&after) {
                assert_eq!(end_a, end_b, "writes and barriers in place");
                for &(a, e) in asked {
                    for b in a..e {
                        assert!(
                            done.iter().any(|&(x, y)| x <= b && b < y),
                            "byte {b} refreshed"
                        );
                    }
                }
                for &(x, y) in done {
                    assert!(
                        asked.iter().any(|&(a, _)| a == x),
                        "a run starts where a range does"
                    );
                    for b in x..y {
                        let near = asked
                            .iter()
                            .any(|&(a, e)| a.saturating_sub(gap) <= b && b < e + gap);
                        assert!(near, "byte {b} only within a gap of an asked range");
                    }
                }
                for w in done.windows(2) {
                    assert!(w[0].1 + gap < w[1].0, "runs apart by more than the gap");
                }
            }
        }
    }
}
