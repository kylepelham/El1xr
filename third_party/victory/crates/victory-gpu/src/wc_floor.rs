//! (cpuhot, #469) `VICTORY_SKIP_WC_FLOOR=<bytes>` (live; unset or 0: off):
//! with `VICTORY_SKIP_WC_BACK=1`, shader writes to write-combining title
//! memory of at least this many bytes are left on the card. Smaller ones
//! still come back. This replaces `VICTORY_SKIP_WC_KEEP` (restart-only,
//! default 1 MiB, which keeps ranges *up to* that size) while it is set.
//!
//! What the title reads back from write-combined memory (the exposure) sits
//! in copies of 64-256 bytes; everything between that and 1 MiB is fetched
//! today for nothing. x86 measured on an RTX 5090: a floor of 256 or 1024
//! bytes ran the opening at 27.8-28.4 ms against 31.75 with a clean picture,
//! and 64 overexposed it.
//!
//! The 10 s line `write-combined copy-back per frame` counts the declared
//! ranges `skip_back` is asked about, by size, as left on the card or
//! fetched. It is printed with the floor unset too, so the OFF arm shows
//! where the sizes sit.
//!
//! Idea from x86/VIctory-NVIDIA `f6ec6ba5` (`VICTORY_WC_NO_BACK_MIN_BYTES`,
//! on its unified-memory rule, which we do not have); here on our
//! `wc_skip`'s keep threshold.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use victory_core::settings::Live;

fn parse(v: Option<&str>) -> u64 {
    v.and_then(|v| v.trim().parse().ok()).unwrap_or(0)
}

static FLOOR: Live = Live::new("VICTORY_SKIP_WC_FLOOR", parse);

/// The keep threshold (`wc_skip::keep_bytes`: ranges up to it come back) the
/// floor stands for, if one is set.
pub(crate) fn keep() -> Option<usize> {
    keep_of(FLOOR.get())
}

pub(crate) fn keep_of(floor: u64) -> Option<usize> {
    (floor > 0).then(|| usize::try_from(floor - 1).unwrap_or(usize::MAX))
}

/// Size classes of the line.
const SIZES: [(&str, usize); 6] = [
    ("<256", 256),
    ("<1K", 1 << 10),
    ("<4K", 4 << 10),
    ("<64K", 64 << 10),
    ("<1M", 1 << 20),
    (">=1M", usize::MAX),
];

/// Since the last line: [left on the card?][size class].
static SEEN: [[AtomicU64; 6]; 2] = [const { [const { AtomicU64::new(0) }; 6] }; 2];

fn class(len: usize) -> usize {
    SIZES
        .iter()
        .position(|&(_, below)| len < below)
        .unwrap_or(SIZES.len() - 1)
}

/// `skip_back` decided `left` for the declared range `declared`.
pub(crate) fn note(declared: (usize, usize), left: bool) {
    SEEN[usize::from(left)][class(declared.1.saturating_sub(declared.0))].fetch_add(1, Relaxed);
}

pub(crate) fn log(frames: f64) {
    let counts = SEEN
        .each_ref()
        .map(|row| row.each_ref().map(|n| n.swap(0, Relaxed)));
    if frames <= 0.0 || counts.iter().flatten().all(|&n| n == 0) {
        return;
    }
    let cells = |row: &[u64; 6]| {
        SIZES
            .iter()
            .zip(row)
            .filter(|&(_, &n)| n != 0)
            .map(|((name, _), &n)| format!("{name} {:.1}", n as f64 / frames))
            .collect::<Vec<_>>()
            .join(", ")
    };
    tracing::info!(
        "write-combined copy-back per frame (VICTORY_SKIP_WC_FLOOR={}, keep up to {} bytes): pieces fetched by declared size: {}; left on the card: {}",
        FLOOR.get(),
        crate::wc_skip::keep_bytes(),
        cells(&counts[0]),
        cells(&counts[1]),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_floor_keeps_what_is_smaller_than_it() {
        assert_eq!(keep_of(0), None);
        assert_eq!(keep_of(1024), Some(1023));
        assert_eq!(keep_of(1), Some(0));
        assert_eq!(parse(Some(" 256 ")), 256);
        assert_eq!(parse(Some("x")), 0);
        assert_eq!(parse(None), 0);
    }

    #[test]
    fn sizes_fall_in_their_classes() {
        assert_eq!(class(0), 0);
        assert_eq!(class(255), 0);
        assert_eq!(class(256), 1);
        assert_eq!(class(4095), 2);
        assert_eq!(class(65_536), 4);
        assert_eq!(class(1 << 20), 5);
        assert_eq!(class(usize::MAX), 5);
    }

    #[test]
    fn the_floor_is_live() {
        victory_core::settings::check_live(
            "VICTORY_SKIP_WC_FLOOR",
            "1024",
            || keep() == Some(1023),
            false,
            true,
        );
    }
}
