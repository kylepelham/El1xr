//! (El1xr) `VICTORY_BVH_REFRESH_ONCE=1` (off by default): a list that draws
//! with title memory by address (`crate::memory`: the ray-tracing structure
//! builder and traces) brings each numbered copy up to date only if no list
//! did so earlier in the frame, instead of at every such list's first draw.
//!
//! With `VICTORY_RAY_TRACING=on` about a thousand copies (3.7 GB, most of
//! them the builder's windows) are numbered, and each of the ~6 such lists a
//! frame refreshed all of them (5,923 refreshes a frame, #396 r18; every
//! one of those lists also writes): each refresh puts the copy's span into
//! its submission's write-watch asking. #396 r14 (RT on) vs r13 (off): the
//! asking walked 2.75 M pages a frame instead of 0.47 M (21.6 ms against
//! 5.0). `VICTORY_HEAP_BUFFER_ADDRESS=1` already refreshes such copies once
//! a frame (`Memory::refresh_for_list`); this does the same without it. A
//! writing list's compare after its submission still sees only the card's
//! writes: a copy not refreshed again holds what an earlier list of the
//! frame saw, and a title write since then is in neither the copy nor the
//! card's result, so it is not written back over.
//!
//! Risk: a title write between two submissions of one frame into memory a
//! later list reads reaches it one frame late (a trace or a build of moved
//! geometry one frame behind).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Whether lists refresh each copy once a frame.
pub(crate) fn on() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::new("VICTORY_BVH_REFRESH_ONCE", |v| u64::from(v.is_some_and(|v| v.trim() == "1")));
    let on = ON.get_bool();
    if on {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::info!(
                "title memory by address: lists that only read it refresh each copy once a frame (VICTORY_BVH_REFRESH_ONCE=1)"
            )
        });
    }
    on
}

/// Whether copy `n`, last refreshed in frame `last`, is refreshed for a
/// list's first draw in `frame`: always for a copy numbered since the
/// list's last draw (`fresh`) or with the switch off; else once a frame.
pub(crate) fn refresh(on: bool, fresh: bool, last: u64, frame: u64) -> bool {
    !on || fresh || last != frame
}

/// Since the last line: by-address lists' first draws (reading, writing),
/// copies refreshed and copies passed over.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

pub(crate) fn list(writes: bool) {
    COUNTS[usize::from(writes)].fetch_add(1, Relaxed);
}

pub(crate) fn copies(refreshed: u64, passed: u64) {
    COUNTS[2].fetch_add(refreshed, Relaxed);
    COUNTS[3].fetch_add(passed, Relaxed);
}

/// One line over `frames` frames.
pub(crate) fn say(frames: u64) {
    let [reads, writes, refreshed, passed] =
        [0, 1, 2, 3].map(|i| COUNTS[i].swap(0, Relaxed) as f64 / frames.max(1) as f64);
    tracing::info!(
        "title memory by address per frame: {reads:.1} reading and {writes:.1} writing lists' first draws, {refreshed:.0} copies refreshed, {passed:.0} passed over as refreshed this frame (VICTORY_BVH_REFRESH_ONCE)"
    );
}

#[cfg(test)]
mod tests {
    use super::refresh;

    #[test]
    fn a_copy_refreshed_this_frame_is_passed_over() {
        assert!(!refresh(true, false, 7, 7));
        assert!(refresh(true, false, 6, 7), "not yet this frame");
        assert!(refresh(true, true, 7, 7), "numbered since");
        assert!(refresh(false, false, 7, 7), "switch off");
    }
}
