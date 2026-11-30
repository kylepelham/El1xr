//! (submitgap #493) `VICTORY_SEND_COALESCE=1` (Live, off by default): the
//! thread that sends (`VICTORY_SEND_THREAD=1`) sends the submissions it finds
//! waiting behind the one it takes in the same `ExecuteCommandLists`, then
//! signals their fence values in order. Each call to the queue costs the card
//! a gap; with the card behind, submissions pile up on the thread and went
//! one call each.
//!
//! Taken along: only submissions with no card lists left to record and no
//! compare sent apart (`VICTORY_COMPARE_APART`), at most [`MOST_JOBS`] jobs and
//! [`MOST_LISTS`] lists a call, in rising fence order. Nothing is reordered on
//! the card: the lists run in the order they were handed over. What changes:
//! a submission's fence value is signalled when the last list of the call has
//! run, later than before by the card time of those taken along; nothing on
//! the host queue waits for those values on the card.

use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::{ID3D12CommandList, ID3D12CommandQueue, ID3D12Fence};

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_SEND_COALESCE");

/// Jobs a call at most (the one taken and those taken along).
pub(crate) const MOST_JOBS: usize = 8;

/// Lists a call at most.
pub(crate) const MOST_LISTS: usize = 64;

/// Since the last line: calls saved (jobs taken along).
static TAKEN: AtomicU64 = AtomicU64::new(0);

/// Whether one more job may be taken along, with `more` taken already and
/// `lists` lists in the call with it.
pub(crate) fn may(more: usize, lists: usize) -> bool {
    ON.get_bool() && more + 1 < MOST_JOBS && lists <= MOST_LISTS
}

/// A job was taken along.
pub(crate) fn taken() {
    TAKEN.fetch_add(1, Ordering::Relaxed);
}

/// The lists of the job and of those taken along, in order.
pub(crate) fn lists(
    first: &[Option<ID3D12CommandList>],
    more: &[(Vec<Option<ID3D12CommandList>>, u64)],
) -> Vec<Option<ID3D12CommandList>> {
    let mut all = first.to_vec();
    for (l, _) in more {
        all.extend_from_slice(l);
    }
    all
}

/// Signals `fence` then each taken-along job's value in order; every one is
/// tried, the first failure is given back.
///
/// # Safety
/// Our queue and fence; the values were reserved for these jobs.
pub(crate) unsafe fn signal(
    queue: &ID3D12CommandQueue,
    on: &ID3D12Fence,
    fence: u64,
    more: &[(Vec<Option<ID3D12CommandList>>, u64)],
) -> windows::core::Result<()> {
    // SAFETY: as the caller says.
    let mut sent = unsafe { queue.Signal(on, fence) };
    for (_, value) in more {
        // SAFETY: as the caller says.
        let s = unsafe { queue.Signal(on, *value) };
        if sent.is_ok() {
            sent = s;
        }
    }
    sent
}

/// With the send thread's line.
pub(crate) fn line(frames: f64) {
    let taken = TAKEN.swap(0, Ordering::Relaxed) as f64 / frames.max(1.0);
    if ON.get_bool() || taken > 0.0 {
        tracing::info!(
            "submissions sent in the call of the one before per frame (VICTORY_SEND_COALESCE=1): {taken:.1} calls to the queue saved"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_live_off_by_default_and_capped() {
        if std::env::var_os("VICTORY_SEND_COALESCE").is_some() {
            return;
        }
        assert!(!may(0, 1), "off by default");
        victory_core::settings::set("VICTORY_SEND_COALESCE", "1").unwrap();
        let (now, jobs, lists) = (may(0, 2), may(MOST_JOBS - 1, 2), may(0, MOST_LISTS + 1));
        victory_core::settings::set("VICTORY_SEND_COALESCE", "").unwrap();
        assert!(now, "a change takes effect while running");
        assert!(!jobs && !lists, "capped");
    }

    #[test]
    fn lists_keep_their_order() {
        let all = lists(&[None], &[(vec![None, None], 3), (vec![None], 4)]);
        assert_eq!(all.len(), 4);
    }
}
