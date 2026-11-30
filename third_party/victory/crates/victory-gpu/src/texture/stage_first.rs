//! (El1xr #425, audit 2026-11-30 #7) `VICTORY_STAGE_FIRST_FIX=1` (live, off by default): the
//! footprints of a staging buffer that starts at mip `first > 0` are those of the subresources
//! its parts are (`Staging::part`: mips `first..mips` of every slice).
//!
//! Without it the footprints were asked for as one run from subresource `first`:
//! - an array texture: `mips * slices - first` subresources in a row, which takes mips
//!   `0..first` of every slice after the first; part `i` (mip `first + i % (mips - first)`,
//!   slice `i / (mips - first)`) then reads another subresource's footprint from slice 1 on
//!   (every slice after 0 detiled into the wrong place: garbled);
//! - a 3D texture: `mips` subresources from `first`, `first` past the texture's last.
//!
//! The staging path asks `staged_part` first, which with this tree's layouts falls back to
//! mip 0 for arrays and 3D textures (a slice holds its whole chain), so the case is not known
//! to happen: the line counts stagings that would take it.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_STAGE_FIRST_FIX");
/// Stagings from mip first > 0 of a 3D texture, of an array texture.
static SEEN: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

pub(super) fn on() -> bool {
    ON.get_bool()
}

/// The runs of subresources `(first subresource, count)` whose footprints a staging from mip
/// `first` of a texture of `mips` levels and `layers` slices (1 for 3D) lays out in order;
/// `fixed`: one run per slice from `first` (the parts' order), else the one run as before.
pub(super) fn runs(three_d: bool, mips: u32, layers: u32, first: u32, fixed: bool) -> Vec<(u32, u32)> {
    let layers = if three_d { 1 } else { layers.max(1) };
    if first == 0 || !fixed {
        let count = if three_d { mips } else { mips * layers - first };
        return vec![(first, count)];
    }
    (0..layers).map(|slice| (slice * mips + first, mips - first)).collect()
}

/// Counts a staging from mip `first` of a 3D or array texture.
pub(super) fn note(three_d: bool, layers: u32, first: u32) {
    if first == 0 {
        return;
    }
    if three_d {
        SEEN[0].fetch_add(1, Relaxed);
    } else if layers > 1 {
        SEEN[1].fetch_add(1, Relaxed);
    }
}

/// The line: stagings that take the case since the last line.
pub(crate) fn log() {
    let [three_d, array] = SEEN.each_ref().map(|c| c.swap(0, Relaxed));
    if three_d + array > 0 {
        tracing::info!(
            three_d,
            array,
            fixed = on(),
            "stagings from a first mip past 0 of 3D or array textures (VICTORY_STAGE_FIRST_FIX)"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The subresource each part is, as `Staging::part` and `subresource` place it.
    fn parts(mips: u32, layers: u32, first: u32) -> Vec<u32> {
        let per = mips - first;
        (0..per * layers)
            .map(|i| {
                let (mip, slice) = (first + i % per, i / per);
                slice * mips + mip
            })
            .collect()
    }

    fn covered(runs: &[(u32, u32)]) -> Vec<u32> {
        runs.iter().flat_map(|&(at, n)| at..at + n).collect()
    }

    /// The footprints name, in order, the subresources the parts are: for an array staged
    /// from mip 2 and a 3D texture from mip 1, and as before from mip 0.
    #[test]
    fn footprints_follow_the_parts() {
        assert_eq!(covered(&runs(false, 5, 3, 2, true)), parts(5, 3, 2));
        assert_eq!(covered(&runs(true, 5, 1, 1, true)), parts(5, 1, 1));
        assert_eq!(covered(&runs(false, 5, 3, 0, true)), parts(5, 3, 0));
        assert_eq!(runs(false, 5, 3, 0, true), runs(false, 5, 3, 0, false), "mip 0 unchanged");
        assert_eq!(runs(false, 5, 1, 2, true), runs(false, 5, 1, 2, false), "one slice unchanged");
    }

    /// What the footprints were without the switch: wrong subresources from slice 1 on, and a
    /// 3D run past the last subresource.
    #[test]
    fn as_before_the_runs_miss_the_parts() {
        assert_ne!(covered(&runs(false, 5, 3, 2, false)), parts(5, 3, 2));
        let old = covered(&runs(true, 5, 1, 1, false));
        assert!(old.iter().any(|&s| s >= 5), "past the 3D texture's last subresource");
    }
}
