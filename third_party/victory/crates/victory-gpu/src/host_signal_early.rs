//! (submitpipe, #480; CPU audit round 6 #21) `VICTORY_SIGNAL_EARLY=1` (Live, off by default):
//! the thread that lands flights (`VICTORY_RELAY`) lands what the card has run in segments, each
//! ending with the title's signals and writes behind a flight, so those signals are set once
//! the flights ahead of them have landed and not after the copy-backs of every later flight
//! taken in the same landing (`Host::relay_land` does all copy-backs before any signal).
//!
//! A segment is a prefix of what [`super::super::landable`] gives that ends just before a
//! flight: the very prefix it gives when the card has reached the value signalled just before
//! that flight. So each landing is one the thread already makes when the card finishes the
//! flights one by one; the rest is landed at once on the next turn of the loop (the card has
//! run it). Nothing is reordered. The cost is more, smaller landings (each fetches and copies
//! back its own flights' pieces).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_SIGNAL_EARLY");

/// Landings cut, and the things left for the next landing, since the last line.
static STATS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Of the first `n` things of the line (`line` as for `landable`: a flight's fence value, or
/// `None` for a write or signal behind a flight), how many to land now: up to the first flight
/// that follows a write or signal that follows a flight.
fn cut(line: &[Option<u64>], n: usize) -> usize {
    let mut flight_seen = false;
    let mut told = false;
    for (i, item) in line.iter().take(n).enumerate() {
        match item {
            Some(_) if told => return i,
            Some(_) => flight_seen = true,
            None if flight_seen => told = true,
            None => {}
        }
    }
    n
}

/// For the land thread: `n` (from `landable`), cut with the switch on.
pub(super) fn landing(line: &[Option<u64>], n: usize) -> usize {
    if !ON.get_bool() {
        return n;
    }
    let now = cut(line, n);
    if now < n {
        STATS[0].fetch_add(1, Relaxed);
        STATS[1].fetch_add((n - now) as u64, Relaxed);
    }
    now
}

/// Once per frame line.
pub(crate) fn line(frames: f64) {
    let [cuts, left] = [0, 1].map(|i| STATS[i].swap(0, Relaxed) as f64 / frames);
    if ON.get_bool() {
        tracing::info!(
            "signal early per frame (VICTORY_SIGNAL_EARLY=1): {cuts:.1} landings cut at a signal, {left:.1} things landed on the next turn"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_landing_ends_before_a_flight_behind_a_signal() {
        // flight, signal, flight, write, signal, flight
        let line = [Some(1), None, Some(2), None, None, Some(3)];
        assert_eq!(cut(&line, 6), 2);
        assert_eq!(cut(&line[2..], 4), 3);
        assert_eq!(cut(&line[5..], 1), 1);
        // Flights back to back stay together; signals at the head go with the first flight.
        assert_eq!(cut(&[None, Some(1), Some(2), None], 4), 4);
        assert_eq!(cut(&[None, Some(1), None, Some(2)], 4), 3);
        // Never past what `landable` gave.
        assert_eq!(cut(&line, 1), 1);
        assert_eq!(cut(&[], 0), 0);
    }

    /// Each cut is a prefix `landable` itself gives for some value the card reached.
    #[test]
    fn every_cut_is_a_landing_the_card_could_have_given() {
        let line = [
            None,
            Some(4),
            None,
            Some(5),
            Some(6),
            None,
            None,
            Some(7),
            None,
        ];
        let mut at = 0;
        while at < line.len() {
            let n = super::super::super::landable(&line[at..], u64::MAX);
            let now = cut(&line[at..], n);
            assert!(now > 0, "a landing always takes something");
            let reached = line[at..at + now]
                .iter()
                .flatten()
                .max()
                .copied()
                .unwrap_or(0);
            assert_eq!(
                super::super::super::landable(&line[at..], reached),
                now,
                "at {at}"
            );
            at += now;
        }
    }
}
