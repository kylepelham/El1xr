//! (hangsafe, #78) `VICTORY_REMAP_GPU_SPLIT=1` (live, off by default): the
//! "telling the GPU side" share of the title's memory remap calls (xmem's
//! `title memory remap calls split` line), split by the step of
//! [`crate::title_memory_remapped`] and [`crate::title_memory_view`] it went
//! to: time summed and the longest single step over the line's window.
//! Off, each step costs one cached load.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

/// A step of telling the GPU side of a remap.
#[derive(Clone, Copy)]
pub(crate) enum Part {
    Quiet,
    BakeReuse,
    Holes,
    Texback,
    AskEnd,
    LazyFlush,
    Slots,
    ViewsGone,
    Freeing,
    Subpages,
    GuardsWait,
    GuardsHeld,
    ViewTold,
}

const PARTS: usize = Part::ViewTold as usize + 1;
const NAMES: [&str; PARTS] = [
    "quiet ranges",
    "bake reuse",
    "holes",
    "copy-back tickets",
    "write-watch asking end (journal lock)",
    "lazy pages flushed",
    "texture slots noted",
    "in-place views forgotten",
    "in-place and port let go",
    "4 KiB subpages",
    "guards' lock waited",
    "guards cleared (protection lifted)",
    "views told",
];

/// Per part: nanoseconds summed, the longest single step.
static NS: [AtomicU64; PARTS] = [const { AtomicU64::new(0) }; PARTS];
static MAX_NS: [AtomicU64; PARTS] = [const { AtomicU64::new(0) }; PARTS];
/// Notices: remapped ranges told, views told.
static NOTICES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

pub(crate) fn on() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_REMAP_GPU_SPLIT");
    ON.get_bool()
}

/// The clock of a notice's steps, `None` with the switch off.
pub(crate) fn start(view: bool) -> Option<Instant> {
    if !on() {
        return None;
    }
    NOTICES[usize::from(view)].fetch_add(1, Relaxed);
    Some(Instant::now())
}

/// The step since the last lap (or the start) went to `part`.
#[inline]
pub(crate) fn lap(part: Part, clock: &mut Option<Instant>) {
    if let Some(began) = clock {
        let now = Instant::now();
        add(part, now.duration_since(*began).as_nanos() as u64);
        *began = now;
    }
}

fn add(part: Part, ns: u64) {
    NS[part as usize].fetch_add(ns, Relaxed);
    MAX_NS[part as usize].fetch_max(ns, Relaxed);
}

/// The line for a window of `secs` seconds, the counts taken (and reset);
/// `None` with nothing counted.
pub fn line(secs: f64) -> Option<String> {
    let ns: [u64; PARTS] = std::array::from_fn(|i| NS[i].swap(0, Relaxed));
    let max: [u64; PARTS] = std::array::from_fn(|i| MAX_NS[i].swap(0, Relaxed));
    let notices = NOTICES.each_ref().map(|n| n.swap(0, Relaxed));
    text(secs, &ns, &max, notices)
}

fn text(secs: f64, ns: &[u64; PARTS], max: &[u64; PARTS], notices: [u64; 2]) -> Option<String> {
    if secs <= 0.0 || notices == [0, 0] {
        return None;
    }
    let mut order: Vec<usize> = (0..PARTS).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(ns[i]));
    let parts: Vec<String> = order
        .into_iter()
        .filter(|&i| ns[i] > 0)
        .map(|i| {
            format!(
                "{} {:.2} ms (longest {:.2} ms)",
                NAMES[i],
                ns[i] as f64 / 1e6 / secs,
                max[i] as f64 / 1e6
            )
        })
        .collect();
    Some(format!(
        "title memory remaps told to the GPU side, a second over {secs:.0} s (VICTORY_REMAP_GPU_SPLIT=1): {:.0} ranges, {:.0} views; {}",
        notices[0] as f64 / secs,
        notices[1] as f64 / secs,
        parts.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parts come largest first in ms a second, with their longest step; an
    /// empty window says nothing.
    #[test]
    fn parts_are_told_largest_first() {
        let mut ns = [0u64; PARTS];
        let mut max = [0u64; PARTS];
        ns[Part::GuardsWait as usize] = 30_000_000;
        max[Part::GuardsWait as usize] = 12_000_000;
        ns[Part::AskEnd as usize] = 10_000_000;
        max[Part::AskEnd as usize] = 1_500_000;
        let line = text(5.0, &ns, &max, [5000, 2500]).expect("a line");
        assert!(line.contains("1000 ranges, 500 views"), "{line}");
        let wait = line
            .find("guards' lock waited 6.00 ms (longest 12.00 ms)")
            .expect("wait");
        let ask = line
            .find("write-watch asking end (journal lock) 2.00 ms (longest 1.50 ms)")
            .expect("ask");
        assert!(wait < ask, "{line}");
        assert!(!line.contains("holes"), "{line}");
        assert_eq!(text(5.0, &ns, &max, [0, 0]), None);
    }

    /// Microbench (`cargo test -p victory-gpu --lib remap_told_bench -- --ignored --nocapture`):
    /// the notices one remap call of `n` adjacent 64 KiB views gives, per view (as now) or
    /// joined (`VICTORY_REMAP_TELL_JOINED=1`: one range, then the views), while another thread
    /// holds the guards' lock shared for 20 us at a time as guard walks and write faults do.
    #[test]
    #[ignore]
    fn remap_told_bench() {
        use std::sync::atomic::AtomicBool;
        use std::time::Duration;
        const VIEW: usize = 64 << 10;
        let mem = vec![0u8; 257 * VIEW];
        let at = (mem.as_ptr() as usize).next_multiple_of(VIEW);
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let walker = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                while !stop.load(Relaxed) {
                    let held = super::super::guards_read();
                    let t = Instant::now();
                    while t.elapsed() < Duration::from_micros(20) {
                        std::hint::spin_loop();
                    }
                    drop(held);
                    std::thread::yield_now();
                }
            })
        };
        let view = |i: usize| crate::title_memory_view(at + i * VIEW, VIEW, 0x1234, (i * VIEW) as u64);
        let time = |f: &dyn Fn()| {
            let mut runs: Vec<f64> = (0..31)
                .map(|_| {
                    let t = Instant::now();
                    f();
                    t.elapsed().as_secs_f64() * 1e3
                })
                .collect();
            runs.sort_by(f64::total_cmp);
            (runs[runs.len() / 2], runs[runs.len() * 9 / 10])
        };
        for n in [4usize, 16, 64, 256] {
            let per_view = || {
                for i in 0..n {
                    crate::title_memory_remapped(at + i * VIEW, VIEW);
                    view(i);
                }
            };
            let joined = || {
                crate::title_memory_remapped(at, n * VIEW);
                (0..n).for_each(view);
            };
            per_view();
            joined();
            line(1.0);
            let (a, a90) = time(&per_view);
            let split_a = line(31.0);
            let (b, b90) = time(&joined);
            let split_b = line(31.0);
            eprintln!(
                "remap_told_bench: {n} views of 64 KiB, guards contended: per view {a:.3} ms (p90 {a90:.3}), joined {b:.3} ms (p90 {b90:.3}), {:.1}x",
                a / b.max(1e-9)
            );
            eprintln!("  per view: {}\n  joined: {}", split_a.unwrap_or_default(), split_b.unwrap_or_default());
            if n >= 16 {
                assert!(b < a, "{n}: joined {b:.3} ms not under per view {a:.3} ms");
            }
        }
        stop.store(true, Relaxed);
        walker.join().unwrap();
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_REMAP_GPU_SPLIT", "1", on, false, true);
    }
}
