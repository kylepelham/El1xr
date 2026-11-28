//! (El1xr) `VICTORY_FRAME_TIMES=1` (default off): every frame time in the log, for the long-run
//! report (`tools/dev.py report`, `tools/dev_longrun.py`), which needs the true slowest frames for
//! its 1% and 0.1% lows, not the 5 s windows' percentiles.
//!
//! Each window's `frame pacing:` line ([`crate::pacing`]) comes right after
//! `frame times: <n> frames, us: <interval> <interval> ...`, every present interval of the window
//! in present order (about 1 KB every 5 s at 30 fps). The first of these comes after
//! `frame times: switches: <NAME=value> ...`, once: every `VICTORY_*` in the environment at start
//! (what the launcher set, its tuned defaults included), sorted. Logging only: nothing is
//! drawn or paced differently.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_FRAME_TIMES").is_ok_and(|v| v.trim() == "1"))
}

/// Logs the window's intervals (and the switches before the first window) when the switch is
/// on. `us` must be in present order (before [`crate::pacing::summarize`] sorts it).
pub(crate) fn window(us: &[u32]) {
    if !on() || us.is_empty() {
        return;
    }
    static SWITCHES: AtomicBool = AtomicBool::new(false);
    if !SWITCHES.swap(true, Ordering::Relaxed) {
        tracing::info!("{}", switches_line(std::env::vars()));
    }
    tracing::info!("{}", times_line(us));
}

/// `frame times: <n> frames, us: <a> <b> ...` (`tools/dev_longrun.py` parses it).
pub(crate) fn times_line(us: &[u32]) -> String {
    let mut out = format!("frame times: {} frames, us:", us.len());
    for v in us {
        out.push(' ');
        out.push_str(&v.to_string());
    }
    out
}

/// `frame times: switches: A=1 B=2`: the `VICTORY_*` of `vars`, sorted; spaces in a value become
/// `_` so the line splits on spaces.
pub(crate) fn switches_line(vars: impl Iterator<Item = (String, String)>) -> String {
    let mut ours: Vec<String> = vars
        .filter(|(k, _)| k.starts_with("VICTORY_"))
        .map(|(k, v)| format!("{k}={}", v.trim().replace(char::is_whitespace, "_")))
        .collect();
    ours.sort();
    format!("frame times: switches: {}", ours.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_have_the_shape_dev_longrun_reads() {
        assert_eq!(
            times_line(&[33_333, 34_001, 120_500]),
            "frame times: 3 frames, us: 33333 34001 120500"
        );
        let vars = [
            ("VICTORY_RELAY", "2"),
            ("PATH", "C:\\x"),
            ("VICTORY_FRAME_TIMES", "1"),
            ("VICTORY_DATA_DIR", "C:\\a b"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()));
        assert_eq!(
            switches_line(vars),
            "frame times: switches: VICTORY_DATA_DIR=C:\\a_b VICTORY_FRAME_TIMES=1 VICTORY_RELAY=2"
        );
    }
}
