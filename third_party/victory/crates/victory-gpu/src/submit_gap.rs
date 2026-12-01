//! (submitgap #493) `VICTORY_SUBMIT_GAP=1` (Live, diagnostics; with
//! `VICTORY_GPU_COST=1`): what the card waits on in the gaps between our
//! timed list runs, on the card's own clock.
//!
//! Every `ExecuteCommandLists` on the host queue notes its lists and the CPU
//! time of the call ([`sent`]); other work put on the host queue (tile
//! mappings, presents) is noted as it goes ([`op`]). When `crate::gpucost`
//! reads a list run's first and last timestamp it takes that run's call
//! ([`taken`]); its gap line hands the runs in order of start to
//! [`account`], which moves each call's CPU time onto the card's clock
//! (`GetClockCalibration`) and cuts every gap before a run into:
//! - `nothing sent`: from the card reaching the end of the work before to
//!   the call that sent the run (the card had nothing of ours);
//! - `sent, not started`: from the later of the two to the run's start: the
//!   run was on the queue and the card stood idle. These are sorted by what
//!   lay between the two runs on the queue: the same call (the card between
//!   lists of one call), tile mappings, a present, or only the next call.
//!
//! One line a second per frame beside gpucost's lines, plus the longest
//! `sent, not started` gaps with the runs around them.
//!
//! Without `VICTORY_GPU_COST` (so as a Live switch in a running game), each
//! call made through [`execute`] is stamped on its own (`calls`), and
//! [`frame_line`] gives the same cut call by call ([`split_calls`]): the gaps
//! between calls only, not between the lists of one call.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::ID3D12CommandList;
use windows::core::Interface;

mod calls;

pub(crate) use calls::execute;

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_SUBMIT_GAP");

/// Live: read at every call.
pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Untimed work put on the host queue, noted between calls.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Op {
    Tiles,
    Present,
}

/// A run's call: its CPU time (QPC ticks) and the call's number.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Sent {
    pub qpc: u64,
    pub call: u64,
}

/// Lists by interface pointer: their last call.
static SENT: Mutex<Option<HashMap<usize, Sent>>> = Mutex::new(None);

/// Untimed queue work, by CPU time; kept for two seconds.
static OPS: Mutex<VecDeque<(u64, Op)>> = Mutex::new(VecDeque::new());

/// Untimed work since the last call: bit 0 tile mappings, bit 1 a present.
static OPS_SINCE: AtomicU64 = AtomicU64::new(0);

/// What went to the queue since the last call (and none since now).
fn between_now() -> Between {
    let bits = OPS_SINCE.swap(0, Ordering::Relaxed);
    if bits & 1 != 0 {
        Between::Tiles
    } else if bits & 2 != 0 {
        Between::Present
    } else {
        Between::NextCall
    }
}

/// Calls so far (numbers them), and calls since the last line.
static CALLS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Since the last line: list runs not run that were sent (their stamps
/// should have been there).
static SENT_NOT_READ: AtomicU64 = AtomicU64::new(0);

fn qpc() -> u64 {
    let mut count = 0i64;
    // SAFETY: a plain query into a local.
    unsafe { windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut count) };
    count as u64
}

fn qpc_frequency() -> u64 {
    static F: OnceLock<u64> = OnceLock::new();
    *F.get_or_init(|| {
        let mut f = 0i64;
        // SAFETY: a plain query into a local.
        unsafe { windows_sys::Win32::System::Performance::QueryPerformanceFrequency(&mut f) };
        (f as u64).max(1)
    })
}

/// `lists` go to the host queue in one `ExecuteCommandLists` now.
pub(crate) fn sent(lists: &[Option<ID3D12CommandList>]) {
    if !on() {
        return;
    }
    let s = Sent {
        qpc: qpc(),
        call: CALLS[0].fetch_add(1, Ordering::Relaxed) + 1,
    };
    CALLS[1].fetch_add(1, Ordering::Relaxed);
    let mut map = SENT.lock().unwrap_or_else(|e| e.into_inner());
    let map = map.get_or_insert_with(HashMap::new);
    for l in lists.iter().flatten() {
        map.insert(l.as_raw() as usize, s);
    }
}

/// Untimed work `op` goes to the host queue now.
pub(crate) fn op(op: Op) {
    if !on() {
        return;
    }
    OPS_SINCE.fetch_or(
        match op {
            Op::Tiles => 1,
            Op::Present => 2,
        },
        Ordering::Relaxed,
    );
    let t = qpc();
    let keep = qpc_frequency() * 2;
    let mut ops = OPS.lock().unwrap_or_else(|e| e.into_inner());
    ops.push_back((t, op));
    while ops.front().is_some_and(|&(f, _)| f + keep < t) {
        ops.pop_front();
    }
}

/// The call that sent the list at `key` last (its run is over).
pub(crate) fn taken(key: usize) -> Option<Sent> {
    if !on() {
        return None;
    }
    SENT.lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
        .and_then(|m| m.remove(&key))
}

/// A run read with no stamps written, though it was sent.
pub(crate) fn not_read() {
    SENT_NOT_READ.fetch_add(1, Ordering::Relaxed);
}

/// What lay between two runs on the queue, for a gap the card stood with
/// the second already sent.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Between {
    SameCall,
    Tiles,
    Present,
    NextCall,
}

const BETWEEN: [Between; 4] = [
    Between::SameCall,
    Between::Tiles,
    Between::Present,
    Between::NextCall,
];

/// Card ticks since the last line.
#[derive(Default, Debug, PartialEq)]
pub(crate) struct Sums {
    /// Gaps with the next run's call seen: count; ticks before its call
    /// (nothing sent); ticks after (sent, not started) by [`Between`];
    /// count of those by [`Between`].
    pub gaps: u64,
    pub nothing_sent: u64,
    pub queued: [u64; 4],
    pub queued_n: [u64; 4],
    /// Gaps whose next run's call was not seen (ticks), and runs whose call
    /// came after their start on the card's clock (clock skew; counted as
    /// nothing sent).
    pub unseen: u64,
    pub skewed: u64,
    /// Queued gaps of 0.5 ms and more, and of 2 ms and more.
    pub long: [u64; 2],
    /// The longest queued gaps: ticks, kind before, kind after, between.
    pub top: Vec<(u64, String, String, Between)>,
}

const TOP: usize = 6;

/// A run as `crate::gpucost` keeps it: first and last stamp, first label,
/// its call.
pub(crate) type Run<'a> = (u64, u64, &'a str, Option<Sent>);

/// Cuts the gaps between `runs` (sorted by start; card ticks at `freq` a
/// second); `to_card` moves a QPC time onto the card's clock.
pub(crate) fn split(
    runs: &[Run<'_>],
    freq: u64,
    to_card: impl Fn(u64) -> i128,
    ops: &[(u64, Op)],
) -> Sums {
    let mut s = Sums::default();
    let most = freq / 10;
    let mut end: Option<(u64, &str, Option<Sent>)> = None;
    for &(from, to, label, sent) in runs {
        if let Some((last, before, before_sent)) = end
            && from > last
            && from - last <= most
        {
            let gap = from - last;
            match sent {
                None => s.unseen += gap,
                Some(sent) => {
                    s.gaps += 1;
                    let at = to_card(sent.qpc);
                    if at >= i128::from(from) {
                        s.skewed += 1;
                        s.nothing_sent += gap;
                    } else {
                        let nothing = (at - i128::from(last)).clamp(0, i128::from(gap)) as u64;
                        s.nothing_sent += nothing;
                        let queued = gap - nothing;
                        if queued > 0 {
                            let kind = between(before_sent, sent, ops);
                            let i = BETWEEN.iter().position(|&b| b == kind).unwrap_or(3);
                            s.queued[i] += queued;
                            s.queued_n[i] += 1;
                            if queued * 2000 >= freq {
                                s.long[0] += 1;
                            }
                            if queued * 500 >= freq {
                                s.long[1] += 1;
                            }
                            keep_top(&mut s.top, (queued, kind_of(before), kind_of(label), kind));
                        }
                    }
                }
            }
        }
        if end.is_none_or(|(last, _, _)| to > last) {
            end = Some((to, label, sent));
        }
    }
    s
}

fn kind_of(label: &str) -> String {
    label.split(" (").next().unwrap_or(label).to_owned()
}

fn keep_top(top: &mut Vec<(u64, String, String, Between)>, item: (u64, String, String, Between)) {
    let at = top.partition_point(|t| t.0 >= item.0);
    if at < TOP {
        top.insert(at, item);
        top.truncate(TOP);
    }
}

/// What lay on the queue between the call `before` and the call `after`.
fn between(before: Option<Sent>, after: Sent, ops: &[(u64, Op)]) -> Between {
    let Some(before) = before else {
        return Between::NextCall;
    };
    if before.call == after.call {
        return Between::SameCall;
    }
    let (lo, hi) = (before.qpc.min(after.qpc), before.qpc.max(after.qpc));
    let found: Vec<Op> = ops
        .iter()
        .filter(|&&(t, _)| t > lo && t <= hi)
        .map(|&(_, o)| o)
        .collect();
    if found.contains(&Op::Tiles) {
        Between::Tiles
    } else if found.contains(&Op::Present) {
        Between::Present
    } else {
        Between::NextCall
    }
}

/// [`split`] on the host queue's clock now.
pub(crate) fn account(runs: &[Run<'_>], freq: u64) -> Option<Sums> {
    if !on() {
        return None;
    }
    let host = crate::host::host()?;
    let (mut gpu, mut cpu) = (0u64, 0u64);
    // SAFETY: a plain query on our queue.
    unsafe { host.queue().GetClockCalibration(&mut gpu, &mut cpu) }.ok()?;
    let qf = qpc_frequency();
    let to_card = |q: u64| {
        let d = i128::from(q) - i128::from(cpu);
        i128::from(gpu) + d * i128::from(freq) / i128::from(qf)
    };
    let ops: Vec<(u64, Op)> = OPS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .copied()
        .collect();
    Some(split(runs, freq, to_card, &ops))
}

/// The line, `ms` giving per-frame milliseconds of card ticks over the gaps'
/// span, `frames` the frames since the last line.
pub(crate) fn line(s: &Sums, ms: &dyn Fn(u64) -> f64, frames: f64) {
    let calls = CALLS[1].swap(0, Ordering::Relaxed) as f64 / frames.max(1.0);
    let not_read = SENT_NOT_READ.swap(0, Ordering::Relaxed) as f64 / frames.max(1.0);
    let queued: u64 = s.queued.iter().sum();
    let names = [
        "inside one call",
        "behind tile mappings",
        "behind a present",
        "between calls",
    ];
    tracing::info!(
        "submit gap per frame (VICTORY_SUBMIT_GAP): {:.1} calls to the host queue; gaps between timed runs {:.2} ms = \
         nothing sent {:.2} ms + sent, not started {:.2} ms ({}) + next run's call not seen {:.2} ms; {:.1} gaps of \
         0.5 ms and more queued, {:.1} of 2 ms; calls after their run started (clock skew) {}; runs sent but not read {:.1}",
        calls,
        ms(s.nothing_sent + queued + s.unseen),
        ms(s.nothing_sent),
        ms(queued),
        names
            .iter()
            .zip(s.queued.iter().zip(s.queued_n))
            .map(|(n, (t, c))| format!("{n} {:.2} ms in {:.1}", ms(*t), c as f64 / frames.max(1.0)))
            .collect::<Vec<_>>()
            .join(", "),
        ms(s.unseen),
        s.long[0] as f64 / frames.max(1.0),
        s.long[1] as f64 / frames.max(1.0),
        s.skewed,
        not_read,
    );
    for (t, before, after, kind) in &s.top {
        tracing::info!(
            "submit gap long queued: {:.2} ms after {before} before {after} ({kind:?}) (VICTORY_SUBMIT_GAP)",
            ms(*t) * frames
        );
    }
}

/// Cuts the gaps between stamped calls (`calls`, in queue order; card ticks
/// at `freq` a second): as [`split`], with the calls' own begin and end.
pub(crate) fn split_calls(calls: &[calls::Done], freq: u64, to_card: impl Fn(u64) -> i128) -> (Sums, u64) {
    let mut s = Sums::default();
    let most = freq / 10;
    let mut busy = 0u64;
    let mut last: Option<u64> = None;
    for c in calls {
        let start = last.map_or(c.begin, |l| c.begin.max(l));
        busy += c.end.saturating_sub(start);
        if let Some(l) = last
            && c.begin > l
            && c.begin - l <= most
        {
            let gap = c.begin - l;
            s.gaps += 1;
            let at = to_card(c.qpc);
            if at >= i128::from(c.begin) {
                s.skewed += 1;
                s.nothing_sent += gap;
            } else {
                let nothing = (at - i128::from(l)).clamp(0, i128::from(gap)) as u64;
                s.nothing_sent += nothing;
                let queued = gap - nothing;
                if queued > 0 {
                    let i = BETWEEN.iter().position(|&b| b == c.between).unwrap_or(3);
                    s.queued[i] += queued;
                    s.queued_n[i] += 1;
                    if queued * 2000 >= freq {
                        s.long[0] += 1;
                    }
                    if queued * 500 >= freq {
                        s.long[1] += 1;
                    }
                    keep_top(&mut s.top, (queued, "call".into(), "call".into(), c.between));
                }
            }
        }
        if last.is_none_or(|l| c.end > l) {
            last = Some(c.end);
        }
    }
    (s, busy)
}

/// The per-call line, once a second with the frame-rate lines (`frames`
/// frames since the last one).
pub(crate) fn frame_line(frames: f64) {
    if !on() {
        return;
    }
    let (done, unstamped) = calls::take();
    let Some((gpu, cpu, freq, qf)) = calls::calibration() else {
        return;
    };
    let to_card = |q: u64| {
        let d = i128::from(q) - i128::from(cpu);
        i128::from(gpu) + d * i128::from(freq) / i128::from(qf)
    };
    let (s, busy) = split_calls(&done, freq, to_card);
    let f = frames.max(1.0);
    let ms = |t: u64| t as f64 * 1e3 / freq as f64 / f;
    let queued: u64 = s.queued.iter().sum();
    let names = ["inside one call", "behind tile mappings", "behind a present", "between calls"];
    tracing::info!(
        "submit gap calls per frame (VICTORY_SUBMIT_GAP): {:.1} stamped calls, {:.1} not; card busy in them {:.2} ms; \
         gaps between calls {:.2} ms in {:.1} = nothing sent {:.2} ms + sent, not started {:.2} ms ({}); {:.1} queued gaps \
         of 0.5 ms and more, {:.1} of 2 ms; calls after their start (clock skew) {}",
        done.len() as f64 / f,
        unstamped as f64 / f,
        ms(busy),
        ms(s.nothing_sent + queued),
        s.gaps as f64 / f,
        ms(s.nothing_sent),
        ms(queued),
        names
            .iter()
            .zip(s.queued.iter().zip(s.queued_n))
            .skip(1)
            .map(|(n, (t, c))| format!("{n} {:.2} ms in {:.1}", ms(*t), c as f64 / f))
            .collect::<Vec<_>>()
            .join(", "),
        s.long[0] as f64 / f,
        s.long[1] as f64 / f,
        s.skewed,
    );
    if let Some((t, _, _, kind)) = s.top.first() {
        tracing::info!(
            "submit gap calls: longest queued gap {:.2} ms ({kind:?}) (VICTORY_SUBMIT_GAP)",
            *t as f64 * 1e3 / freq as f64
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(qpc: u64, call: u64) -> Option<Sent> {
        Some(Sent { qpc, call })
    }

    fn done(qpc: u64, begin: u64, end: u64, between: Between) -> calls::Done {
        calls::Done {
            qpc,
            begin,
            end,
            between,
        }
    }

    #[test]
    fn calls_are_cut_at_their_send() {
        let calls = [
            done(0, 10, 100, Between::NextCall),
            // Sent at 80 (queued), began at 130: 30 queued behind tiles.
            done(80, 130, 200, Between::Tiles),
            // Sent at 250 after the card went idle at 200, began at 260.
            done(250, 260, 300, Between::NextCall),
        ];
        let (s, busy) = split_calls(&calls, 1_000_000, |q| i128::from(q));
        assert_eq!(busy, 90 + 70 + 40);
        assert_eq!(s.gaps, 2);
        assert_eq!(s.nothing_sent, 50);
        assert_eq!(s.queued, [0, 30, 0, 10]);
    }

    #[test]
    fn a_gap_is_cut_at_the_call() {
        // Run A 0-100; B sent at 150, starts at 200: 50 nothing sent, 50 queued.
        let runs = [
            (0, 100, "title passes", at(10, 1)),
            (200, 300, "title passes", at(150, 2)),
        ];
        let s = split(&runs, 1_000_000, |q| i128::from(q), &[]);
        assert_eq!(s.gaps, 1);
        assert_eq!(s.nothing_sent, 50);
        assert_eq!(s.queued, [0, 0, 0, 50]);
    }

    #[test]
    fn sent_before_the_card_went_idle_is_all_queued_and_sorted() {
        let runs = [
            (0, 100, "a", at(10, 1)),
            (120, 200, "b", at(10, 1)),
            (230, 300, "c", at(50, 2)),
            (330, 400, "d", at(90, 3)),
        ];
        let ops = [(60, Op::Tiles)];
        let s = split(&runs, 1_000_000, |q| i128::from(q), &ops);
        assert_eq!(s.nothing_sent, 0);
        assert_eq!(s.queued, [20, 30, 0, 30]);
        let runs = [(0, 100, "a", at(10, 1)), (130, 200, "b", at(50, 2))];
        let s = split(&runs, 1_000_000, |q| i128::from(q), &[(20, Op::Tiles)]);
        assert_eq!(s.queued, [0, 30, 0, 0]);
    }

    #[test]
    fn unseen_and_skewed_calls_are_not_queued() {
        let runs = [
            (0, 100, "a", at(10, 1)),
            (150, 200, "b", None),
            (260, 300, "c", at(280, 3)),
        ];
        let s = split(&runs, 1_000_000, |q| i128::from(q), &[]);
        assert_eq!(s.unseen, 50);
        assert_eq!(s.skewed, 1);
        assert_eq!(s.nothing_sent, 60);
        assert_eq!(s.queued, [0; 4]);
    }

    #[test]
    fn overlapping_runs_leave_no_gap_and_long_gaps_are_left_out() {
        let runs = [
            (0, 100, "a", at(0, 1)),
            (50, 120, "b", at(0, 1)),
            (500_000, 500_100, "c", at(0, 2)),
        ];
        let s = split(&runs, 1_000_000, |q| i128::from(q), &[]);
        assert_eq!(s.gaps, 0);
    }
}
