//! The frame line's drop counts without the work left out on purpose
//! (`VICTORY_DROP_SPLIT=1`). With ray tracing off, the structure builder's
//! dispatches ("ray-tracing structure builder off") and the indirect
//! dispatches of passes that only serve rays ("ray-only pass left out") are
//! not run by design: nothing on screen reads what they would write. They
//! made up all of the settled "dropped ~290 without a host pipeline and
//! ~850 indirect" a frame, which hid the real losses (draws whose pipeline
//! is missing or cannot be bound). With the switch on, the frame line's two
//! counts are the real losses alone and the left-out work is named after
//! them; the line's format up to "indirect" is unchanged.

use std::sync::atomic::{AtomicU64, Ordering};

/// Dispatches and indirect executions left out on purpose since the last
/// frame line.
static LEFT_OUT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Whether the frame line separates the work left out on purpose
/// (`VICTORY_DROP_SPLIT=1`). Live (log only).
pub(crate) fn on() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_DROP_SPLIT");
    ON.get_bool()
}

/// A dispatch counted as dropped that was left out on purpose.
pub(crate) fn dispatch_left_out() {
    LEFT_OUT[0].fetch_add(1, Ordering::Relaxed);
}

/// An indirect execution counted as dropped that was left out on purpose.
pub(crate) fn indirect_left_out() {
    LEFT_OUT[1].fetch_add(1, Ordering::Relaxed);
}

/// The frame line's (dropped, indirect) per frame and the text after
/// "indirect": unchanged and empty while the switch is off.
pub(crate) fn split(dropped: f64, indirect: f64, frames: f64) -> (f64, f64, String) {
    let left = LEFT_OUT
        .each_ref()
        .map(|n| n.swap(0, Ordering::Relaxed) as f64 / frames.max(1.0));
    if on() {
        apply(dropped, indirect, left)
    } else {
        (dropped, indirect, String::new())
    }
}

fn apply(dropped: f64, indirect: f64, [d, i]: [f64; 2]) -> (f64, f64, String) {
    (
        (dropped - d).max(0.0),
        (indirect - i).max(0.0),
        format!(
            " (left out on purpose, ray-tracing work with ray tracing off: {d:.0} dispatches and {i:.0} indirect)"
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_DROP_SPLIT", "1", on, false, true);
    }

    #[test]
    fn left_out_work_is_taken_from_the_counts() {
        let (d, i, text) = apply(197.0, 840.0, [190.0, 840.0]);
        assert_eq!((d, i), (7.0, 0.0));
        assert_eq!(
            text,
            " (left out on purpose, ray-tracing work with ray tracing off: 190 dispatches and 840 indirect)"
        );
    }

    #[test]
    fn counts_never_go_below_zero() {
        // A line can see a left-out count land after its drop count was taken.
        let (d, i, _) = apply(3.0, 0.0, [5.0, 1.0]);
        assert_eq!((d, i), (0.0, 0.0));
    }
}
