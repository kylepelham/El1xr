//! (El1xr #425) `VICTORY_TWIN_CLOSE_COPY=1` (live, off by default): when a list closes, a depth
//! texture it wrote after its colour twin is also copied into that twin, so the twin is current
//! for the next list.
//!
//! Without it the list's close copies only the other way (a twin shaders wrote, into its depth:
//! `HostList::twins_to_depth`), and a twin left behind a depth write is brought up to date by the
//! prelude of a later list that names it through list state. A shader that picks the twin's
//! unordered view from the heap by a computed index names nothing, and reads the twin as an
//! earlier frame left it: a stale scene, sky or foliage depth, or stale shadows.
//!
//! After sub-north/Subsystem `50467849` (GPL-3.0, from Kemerd/VIctory-NVIDIA-RT): "every depth
//! side a list wrote copied into its twin at list close" (steady shadows, sky, trees and bushes).
//! Cost: one copy per depth texture a list wrote (shadow maps every frame); counted on the line.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_TWIN_CLOSE_COPY");
static COPIES: AtomicU64 = AtomicU64::new(0);

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Whether a list closing copies the depth side into the twin: the switch on and the twin
/// behind the depth where the list is (`behind`, the list's view of the twin side).
pub(crate) fn copies(on: bool, behind: Option<bool>) -> bool {
    on && behind == Some(true)
}

pub(crate) fn note() {
    COPIES.fetch_add(1, Relaxed);
}

/// Logs the copies on the frame-meter cadence while the switch is on, and starts them over.
pub(crate) fn log(frames: f64) {
    if !on() || frames <= 0.0 {
        return;
    }
    let n = COPIES.swap(0, Relaxed);
    tracing::info!(
        "depth twins copied from their depth at list close (VICTORY_TWIN_CLOSE_COPY), per frame: {:.1}",
        n as f64 / frames
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_twin_behind_its_depth_is_copied() {
        assert!(copies(true, Some(true)));
        assert!(!copies(true, Some(false)));
        assert!(!copies(true, None), "as the list found it: its prelude's");
        assert!(!copies(false, Some(true)));
    }
}
