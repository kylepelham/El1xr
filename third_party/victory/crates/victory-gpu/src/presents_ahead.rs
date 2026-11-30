//! (submitgap #493) `VICTORY_PRESENTS_AHEAD=N` (Live, 1 to 4, default 1): with the
//! async present (`VICTORY_ASYNC_SUBMIT=1`), how many of the title's presents may wait
//! for the thread that runs the queues' lines before the title's next present waits.
//! With 1 (as before) the title stands in its present while the frame before is still
//! being sent; with more it records further frames meanwhile. Presents still run in
//! order, each after the work the title gave before it and before what it gave after
//! (that is kept aside per present), so nothing reaches the card in another order; the
//! title's frames only get further ahead of the screen. Idea from
//! real69xaros/victory-lowend-guide 8d4c7600 (+7-12% frames with 3).

use std::sync::atomic::{AtomicU64, Ordering};

static AHEAD: victory_core::settings::Live = victory_core::settings::Live::new("VICTORY_PRESENTS_AHEAD", parse);

fn parse(value: Option<&str>) -> u64 {
    value.and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(1).clamp(1, 4)
}

/// Presents that may wait at once.
pub(crate) fn most() -> u64 {
    AHEAD.get()
}

/// Whether one more present may wait, with one pending and `behind` behind it.
pub(crate) fn room(behind: usize) -> bool {
    room_of(most(), behind)
}

fn room_of(most: u64, behind: usize) -> bool {
    behind as u64 + 1 < most
}

/// Since the last line: presents, presents that stood waiting their turn, and the
/// microseconds they stood; presents that found others waiting and went behind them.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// A title present got its turn after `began` (`behind`: it went behind one waiting).
pub(crate) fn waited(began: std::time::Instant, behind: bool) {
    let us = began.elapsed().as_micros() as u64;
    COUNTS[0].fetch_add(1, Ordering::Relaxed);
    if us > 50 {
        COUNTS[1].fetch_add(1, Ordering::Relaxed);
        COUNTS[2].fetch_add(us, Ordering::Relaxed);
    }
    if behind {
        COUNTS[3].fetch_add(1, Ordering::Relaxed);
    }
}

/// Once a second with the frame lines.
pub(crate) fn line(frames: f64) {
    let [n, stood, us, behind] = COUNTS.each_ref().map(|c| c.swap(0, Ordering::Relaxed));
    if n == 0 {
        return;
    }
    let f = frames.max(1.0);
    tracing::info!(
        "title presents per frame (VICTORY_PRESENTS_AHEAD={}): {:.2}, {:.2} stood waiting their turn {:.2} ms, {:.2} went behind one still waiting",
        most(),
        n as f64 / f,
        stood as f64 / f,
        us as f64 / 1000.0 / f,
        behind as f64 / f,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_parse_and_clamp() {
        assert_eq!(parse(None), 1);
        assert_eq!(parse(Some("")), 1);
        assert_eq!(parse(Some("0")), 1);
        assert_eq!(parse(Some(" 3 ")), 3);
        assert_eq!(parse(Some("9")), 4);
    }

    #[test]
    fn one_ahead_never_has_room_three_has_two_behind() {
        assert!(!room_of(1, 0));
        assert!(room_of(3, 0));
        assert!(room_of(3, 1));
        assert!(!room_of(3, 2));
    }
}
