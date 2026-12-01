//! (cpuhot, #469, round 20) `VICTORY_THREAD_TOP=1` (Live, diagnostics, off by default): every
//! thread of the process by CPU time a frame, to say which one sets the frame.
//!
//! `VICTORY_TITLE_PATH` names the title thread that hands over the frame's last submission, and
//! the card's clock says how long the card had nothing of ours; neither says what the title's
//! threads that do not call us (its game and streaming threads) are doing, nor how the binding
//! summed over its recording threads is spread over them. One line per frame-rate line: the
//! busiest threads (`GetThreadTimes`, time run, not waited), each with its name, its set (ours,
//! the title's placed threads, other), and, for a title thread `VICTORY_TITLE_PATH` knows, the
//! part of it in our binding and write faults; and the sums by set. A thread near the frame's
//! time runs all frame: the frame waits on it. Not in the cache key.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::boot_cpu::{Set, Used};

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_THREAD_TOP");

pub(crate) fn on() -> bool {
    ON.get_bool()
}

static LAST: Mutex<Option<HashMap<u32, u64>>> = Mutex::new(None);

/// The line's text from the threads' use over `frames` frames of `frame_ms` each, and the title
/// threads' binding and fault microseconds by id.
pub(crate) fn text(used: &[Used], ours: &[(u32, u64, u64)], frames: f64, frame_ms: f64) -> String {
    let ms = |us: u64| us as f64 / 1000.0 / frames;
    let mut sums = [0u64; 3];
    for (_, _, set, us) in used {
        sums[*set as usize] += us;
    }
    let mut top: Vec<&Used> = used.iter().filter(|u| ms(u.3) >= 1.0).collect();
    top.sort_by(|a, b| b.3.cmp(&a.3).then(a.0.cmp(&b.0)));
    let top: Vec<String> = top
        .iter()
        .take(12)
        .map(|(id, name, set, us)| {
            let who = match set {
                Set::Ours => "ours",
                Set::Title => "title",
                Set::Other => "other",
            };
            let name = if name.is_empty() { "-" } else { name.as_str() };
            let mut s = format!(
                "{id} {name} ({who}) {:.1} ms ({:.0}%)",
                ms(*us),
                100.0 * ms(*us) / frame_ms.max(0.001)
            );
            if let Some(&(_, b, f)) = ours.iter().find(|o| o.0 == *id)
                && b + f > 0
            {
                s += &format!(" [binding {:.1}, write faults {:.1}]", ms(b), ms(f));
            }
            s
        })
        .collect();
    format!(
        "threads by CPU per frame (VICTORY_THREAD_TOP=1): frame {frame_ms:.1} ms; ours {:.1} ms, title's placed {:.1} ms, other {:.1} ms; busiest: {}",
        ms(sums[0]),
        ms(sums[1]),
        ms(sums[2]),
        top.join("; ")
    )
}

/// The line, per frame over `frames` frames of `frame_ms` each (with the frame-rate line).
#[cfg(windows)]
pub(crate) fn line(frames: f64, frame_ms: f64) {
    if !on() || frames <= 0.0 {
        return;
    }
    let used = crate::boot_cpu::take_from(&LAST);
    if used.is_empty() {
        return;
    }
    let ours = crate::title_path::ours_by_thread();
    tracing::info!("{}", text(&used, &ours, frames, frame_ms));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_busiest_come_first_with_our_part() {
        let used: Vec<Used> = vec![
            (1, "victory-send".into(), Set::Ours, 20_000),
            (2, String::new(), Set::Title, 300_000),
            (3, "Main".into(), Set::Other, 900_000),
            (4, String::new(), Set::Title, 500),
        ];
        let t = text(&used, &[(2, 250_000, 10_000)], 10.0, 95.0);
        assert!(t.contains("ours 2.0 ms, title's placed 30.1 ms, other 90.0 ms"), "{t}");
        let main = t.find("3 Main (other) 90.0 ms (95%)").unwrap();
        let rec = t.find("2 - (title) 30.0 ms (32%) [binding 25.0, write faults 1.0]").unwrap();
        assert!(main < rec, "{t}");
        assert!(!t.contains("4 -"), "under 1 ms a frame is left out: {t}");
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_THREAD_TOP", "1", on, false, true);
    }
}
