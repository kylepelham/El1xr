//! (heappass, #481) `VICTORY_HEAP_SPAN_COUNTS=1` (Live, off by default): a heap buffer copy's
//! span (`heap_pass::Picked`) is worked out again only when the last view at one of its ends
//! goes, not whenever a view at an end goes.
//!
//! Adapted from ProjectLeonida/mandy `d367675c` (ubiquitarianism; measured there in `ec1d8584`:
//! median frame -1.64/-1.61 ms on an RTX 4060 Ti), whose indexed sweep keeps, per host copy,
//! how many of its views start at its span's start and end at its end. Our `Picked` already
//! keeps each copy's slots and its span as slots change; it marked the span stale whenever a
//! view at an end went or shrank, and the next pass walked all the copy's slots again. Many
//! views of one copy start at its start (per-draw constants read from offset 0), so most
//! changes walked the copy. The counts are kept whatever the switch says (a stale span is
//! counted afresh when worked out), so the switch can change while running; the spans are
//! the same either way (tests in `heap_pass`).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_HEAP_SPAN_COUNTS");

#[cfg(test)]
thread_local! {
    static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether a span goes stale only when the last view at one of its ends goes.
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED.with(std::cell::Cell::get) {
        return forced;
    }
    ON.get_bool()
}

/// Runs `f` with the switch forced to `on` on this thread.
#[cfg(test)]
pub(crate) fn with(on: bool, f: impl FnOnce()) {
    FORCED.with(|c| c.set(Some(on)));
    f();
    FORCED.with(|c| c.set(None));
}

/// Since the last line: spans worked out again; slots walked doing it.
static COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// A stale span worked out again over `slots` slots.
pub(crate) fn note_rebuild(slots: usize) {
    COUNTS[0].fetch_add(1, Relaxed);
    COUNTS[1].fetch_add(slots as u64, Relaxed);
}

/// Every 5 s from the heap-buffers pass.
pub(crate) fn line() {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    match *last {
        Some(at) if now.duration_since(at) < std::time::Duration::from_secs(5) => return,
        _ => *last = Some(now),
    }
    drop(last);
    let [rebuilds, walked] = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    tracing::info!(
        "heap buffer spans (VICTORY_HEAP_SPAN_COUNTS={}): {rebuilds} worked out again over {walked} slots in 5 s",
        u8::from(on()),
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_HEAP_SPAN_COUNTS", "1", super::on, false, true);
    }
}
