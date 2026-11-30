//! Diagnostics (`VICTORY_GPU_PASS_TIMES=1`, or `=N`): the card's time per pipeline, from the
//! timestamps of `crate::gpucost` written only in one frame of every 8 (or N), so the card
//! runs nearly as without them. Every five seconds the top 25 pipelines by card ms per
//! sampled frame are logged with their draws and dispatches per frame, summed over the
//! command kinds (draw, indirect, mesh, dispatch) a pipeline ran under.
//!
//! A title list is timed when it is begun in a sampled frame (frames counted at present).
//! Stamps are written at the end of the pipe: overlapping commands share their time with
//! their neighbours, so a row is approximate; the sum is the card's time in the timed lists.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use super::gpucost::Label;

/// Lines of the top table.
const TOP: usize = 25;

/// The sampling period without a number: one frame in 8.
const EVERY: u64 = 8;

/// `VICTORY_GPU_PASS_TIMES`: 0 (or unset) off; 1 one frame in [`EVERY`]; N >= 2 one frame
/// in N.
fn parse(value: Option<&str>) -> u64 {
    match value.and_then(|v| v.trim().parse::<u64>().ok()) {
        None | Some(0) => 0,
        Some(1) => EVERY,
        Some(n) => n,
    }
}

/// The sampling period, 0 off.
fn every() -> u64 {
    static EVERY_N: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *EVERY_N.get_or_init(|| parse(std::env::var("VICTORY_GPU_PASS_TIMES").ok().as_deref()))
}

/// Whether the table is on.
pub(crate) fn on() -> bool {
    every() > 0
}

/// Frames presented, and those of them sampled since the last line.
static FRAME: AtomicU64 = AtomicU64::new(0);
static SAMPLED: AtomicU64 = AtomicU64::new(0);
/// Frames presented since the last line, and whether lists were timed in every frame
/// (`VICTORY_GPU_COST` on): then every frame is a sampled one.
static PRESENTED: AtomicU64 = AtomicU64::new(0);
static ALL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A frame was presented.
pub(crate) fn presented() {
    if !on() {
        return;
    }
    let next = FRAME.fetch_add(1, Ordering::Relaxed) + 1;
    PRESENTED.fetch_add(1, Ordering::Relaxed);
    if next % every() == 0 {
        SAMPLED.fetch_add(1, Ordering::Relaxed);
    }
}

/// Whether lists begun now are timed: in a sampled frame, or always with `VICTORY_GPU_COST`
/// (`all`).
pub(crate) fn sampling(all: bool) -> bool {
    if all && on() {
        ALL.store(true, Ordering::Relaxed);
    }
    all || !on() || FRAME.load(Ordering::Relaxed) % every() == 0
}

/// The frames a line's times are over, and one in how many frames was timed: the sampled
/// frames, or every frame presented when every frame was timed.
fn frames_timed(sampled: u64, presented: u64, all: bool) -> (u64, u64) {
    if all {
        (presented, 1)
    } else {
        (sampled, every())
    }
}

/// Since the last line, by pipeline: commands, ticks, and the command kinds seen.
#[derive(Default)]
struct Row {
    calls: u64,
    ticks: u64,
    kinds: Vec<&'static str>,
}

static ROWS: Mutex<Option<HashMap<String, Row>>> = Mutex::new(None);

/// The kind and the pipeline of a label (`"indirect [compute 1f1f... name]"`): title commands
/// without a pipeline and our own work are their own pipeline.
fn split(label: &str) -> (&'static str, &str) {
    for kind in ["dispatch", "indirect", "draw", "mesh"] {
        if let Some(rest) = label.strip_prefix(kind)
            && let Some(p) = rest.strip_prefix(' ')
            && p.starts_with('[')
        {
            return (kind, p);
        }
    }
    ("", label)
}

/// A list run's stretches: each label with the commands it covered and its ticks.
pub(crate) fn add(stretches: impl Iterator<Item = (Label, u32, u64)>) {
    if !on() {
        return;
    }
    let mut rows = ROWS.lock().unwrap_or_else(|e| e.into_inner());
    let rows = rows.get_or_insert_with(HashMap::new);
    for (label, calls, ticks) in stretches {
        let (kind, pipeline) = split(&label);
        let row = match rows.get_mut(pipeline) {
            Some(r) => r,
            None => rows.entry(pipeline.to_owned()).or_default(),
        };
        row.calls += u64::from(calls);
        row.ticks += ticks;
        if !kind.is_empty() && !row.kinds.contains(&kind) {
            row.kinds.push(kind);
        }
    }
}

/// The table's lines: per sampled frame, from `rows` over `sampled` frames at `frequency`
/// ticks a second.
fn lines(rows: HashMap<String, Row>, sampled: u64, period: u64, frequency: u64) -> Vec<String> {
    let frames = sampled.max(1) as f64;
    let ms = |t: u64| t as f64 * 1e3 / frequency.max(1) as f64 / frames;
    let mut rows: Vec<(String, Row)> = rows.into_iter().collect();
    rows.sort_by(|a, b| b.1.ticks.cmp(&a.1.ticks).then_with(|| a.0.cmp(&b.0)));
    let all: u64 = rows.iter().map(|r| r.1.ticks).sum();
    let title: u64 = rows
        .iter()
        .filter(|r| !r.0.starts_with("ours"))
        .map(|r| r.1.ticks)
        .sum();
    let mut out = vec![format!(
        "gpu pass times (VICTORY_GPU_PASS_TIMES, 1 frame in {}): {:.2} ms timed per sampled frame, \
         the title's {:.2} ms, ours {:.2} ms; {} sampled frames, {} pipelines",
        period,
        ms(all),
        ms(title),
        ms(all - title),
        sampled,
        rows.len()
    )];
    let mut sum = 0;
    for (i, (pipeline, row)) in rows.iter().take(TOP).enumerate() {
        sum += row.ticks;
        out.push(format!(
            "gpu pass top {:>2}: {:6.3} ms/frame {:5.1}% (cum {:5.1}%) calls {:8.1}/frame {}: {}",
            i + 1,
            ms(row.ticks),
            100.0 * row.ticks as f64 / all.max(1) as f64,
            100.0 * sum as f64 / all.max(1) as f64,
            row.calls as f64 / frames,
            if row.kinds.is_empty() {
                "-".to_owned()
            } else {
                row.kinds.join("+")
            },
            pipeline.chars().take(300).collect::<String>()
        ));
    }
    out
}

/// Logs the table since the last line (the cost line's five seconds).
pub(crate) fn log(frequency: u64) {
    if !on() {
        return;
    }
    let rows = ROWS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .unwrap_or_default();
    let (sampled, period) = frames_timed(
        SAMPLED.swap(0, Ordering::Relaxed),
        PRESENTED.swap(0, Ordering::Relaxed),
        ALL.swap(false, Ordering::Relaxed),
    );
    if rows.is_empty() {
        return;
    }
    for line in lines(rows, sampled, period, frequency) {
        tracing::info!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_is_one_frame_in_eight_and_a_number_its_period() {
        assert_eq!(parse(None), 0);
        assert_eq!(parse(Some("0")), 0);
        assert_eq!(parse(Some("1")), 8);
        assert_eq!(parse(Some("4")), 4);
        assert_eq!(parse(Some("x")), 0);
    }

    #[test]
    fn a_label_splits_into_its_kind_and_pipeline() {
        assert_eq!(
            split("indirect [compute 1f1f CS_X]"),
            ("indirect", "[compute 1f1f CS_X]")
        );
        assert_eq!(
            split("mesh [mesh f0c7, pixel 7d85]"),
            ("mesh", "[mesh f0c7, pixel 7d85]")
        );
        assert_eq!(split("title barrier"), ("", "title barrier"));
        assert_eq!(
            split("ours: draw setup (bind)"),
            ("", "ours: draw setup (bind)")
        );
        assert_eq!(split("draw"), ("", "draw"));
    }

    /// With `VICTORY_GPU_COST` every frame is timed: the times are per frame presented, not per
    /// one-in-N sampled frame (a pipeline run once a frame read 5.5-12 calls a frame).
    #[test]
    fn every_frame_timed_divides_by_the_frames_presented() {
        assert_eq!(frames_timed(5, 40, true), (40, 1));
        assert_eq!(frames_timed(5, 40, false), (5, every()));
    }

    #[test]
    fn rows_sum_a_pipeline_over_its_kinds_and_rank_by_time() {
        let mut rows: HashMap<String, Row> = HashMap::new();
        let mut put = |label: &'static str, calls: u32, ticks: u64| {
            let (kind, p) = split(label);
            let r = rows.entry(p.to_owned()).or_default();
            r.calls += u64::from(calls);
            r.ticks += ticks;
            if !kind.is_empty() && !r.kinds.contains(&kind) {
                r.kinds.push(kind);
            }
        };
        put("draw [vertex a, pixel b]", 10, 3_000);
        put("indirect [vertex a, pixel b]", 2, 1_000);
        put("dispatch [compute c]", 1, 6_000);
        put("ours: draw setup", 12, 500);
        // 1,000,000 ticks a second over 2 frames: 1,000 ticks are 0.5 ms a frame.
        let out = lines(rows, 2, 8, 1_000_000);
        assert!(out[0].contains("5.25 ms timed"), "{}", out[0]);
        assert!(
            out[0].contains("the title's 5.00 ms, ours 0.25 ms"),
            "{}",
            out[0]
        );
        assert!(
            out[1].contains("3.000 ms/frame") && out[1].ends_with("dispatch: [compute c]"),
            "{}",
            out[1]
        );
        assert!(
            out[2].contains("2.000 ms/frame")
                && out[2].contains("calls      6.0/frame draw+indirect"),
            "{}",
            out[2]
        );
        assert!(
            out[3].contains("cum 100.0%") && out[3].ends_with("-: ours: draw setup"),
            "{}",
            out[3]
        );
    }
}
