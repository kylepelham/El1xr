//! `VICTORY_HITCH_BIND=1` (#26, diag, live): each hitch line ends with that frame's binding
//! split (the binds, their time on all threads, the early texture pass, descriptor tables, title
//! memory by address, the rest) and the pipelines bound for the first time in it.
//!
//! Why: in part AB (`train_b5ab/06_b0`, `07_bw`, `09_b0b`) the binding spikes (3-20x the median
//! frame's binding) fall on the first world frame (1.6-2.9 s of binding, about 1,860 pipeline
//! stages bound for the first time), frames with a title remap call of 60-265 ms, and frames with
//! 100-400 pipelines new to the frame. The binding split (`draw::bind_split_line`) and table split
//! (`VICTORY_TABLE_PROF`) are one-second averages, which dilute a single frame; this names the
//! part of binding that spikes in that frame.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Live: read at each bind lap and present.
static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_HITCH_BIND");

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Since the last present: nanoseconds of binding (whole, early texture pass, descriptor tables,
/// title memory by address), binds, pipelines bound for the first time.
static FRAME: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
const BINDS: usize = 4;
const FIRST: usize = 5;

/// A bind lap of `part` (as `draw::BIND_NS`) took `ns`.
pub(crate) fn lap(part: usize, ns: u64) {
    if part < BINDS && on() {
        FRAME[part].fetch_add(ns, Relaxed);
        if part == 0 {
            FRAME[BINDS].fetch_add(1, Relaxed);
        }
    }
}

/// A pipeline was bound for the first time.
pub(crate) fn first_bound() {
    if on() {
        FRAME[FIRST].fetch_add(1, Relaxed);
    }
}

/// At a present: the frame's counts, taken.
pub(crate) fn take() -> [u64; 6] {
    std::array::from_fn(|i| FRAME[i].swap(0, Relaxed))
}

/// The end of a hitch line.
pub(crate) fn suffix(f: &[u64; 6]) -> String {
    let ms = |ns: u64| ns as f64 / 1e6;
    format!(
        "; binding in the frame (VICTORY_HITCH_BIND=1): {} binds {:.1} ms, early texture pass {:.1} ms, descriptor tables {:.1} ms, title memory by address {:.1} ms, the rest {:.1} ms; {} pipelines bound for the first time",
        f[BINDS],
        ms(f[0]),
        ms(f[1]),
        ms(f[2]),
        ms(f[3]),
        ms(f[0].saturating_sub(f[1] + f[2] + f[3])),
        f[FIRST]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_suffix_splits_the_frame() {
        let f = [1_583_000_000, 22_000_000, 700_000_000, 500_000, 17_679, 925];
        assert_eq!(
            suffix(&f),
            "; binding in the frame (VICTORY_HITCH_BIND=1): 17679 binds 1583.0 ms, early texture pass 22.0 ms, \
             descriptor tables 700.0 ms, title memory by address 0.5 ms, the rest 860.5 ms; 925 pipelines bound for the first time"
        );
    }

    #[test]
    fn the_switch_is_live_and_off_by_default() {
        use victory_core::settings::check_live;
        check_live("VICTORY_HITCH_BIND", "1", on, false, true);
    }
}
