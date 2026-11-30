//! (lowmem #463) `VICTORY_UPLOAD_REFUSAL_SURVIVE=1` (Live, off by default): a refused upload or
//! fetch allocation on a per-frame path no longer ends the run.
//!
//! The friend's second run (4070 Ti SUPER, 31 GB RAM, el1xr a5d09632, 2026-11-30 18:04:19) ended
//! on dozens of `no upload memory for a window of title memory (<= 1,551,856 bytes)` in the same
//! millisecond: the PC's commit was spent. One refusal arms `crate::alloc_backoff` (no upload
//! buffer is asked for 500 ms), so every window copy of that frame found no new slab and each
//! called `crate::host::fail`.
//!
//! Switch on, an allocation that is refused:
//! 1. lets every pool's empty blocks go (`crate::refusal_relief::trim_now`, once per 500 ms);
//! 2. steps down: a window is cut in pieces of [`PIECE`] bytes (they fit what is left of the
//!    slabs there are); a fetch buffer asks for its bytes only instead of a 16 MiB multiple;
//! 3. retries every [`STEP_MS`] for up to [`WAIT_MS`] (past the backoff; the card finishes
//!    work and gives slabs back meanwhile);
//! 4. then gives up without ending the run: a window's pages are left uncopied, so the next
//!    walk sends them again; a fetch (`Host::card_back`) is skipped for that settle (the title
//!    reads its older bytes there). The relay's fetches (`VICTORY_RELAY=1`, `host_card.rs`)
//!    get steps 1-3 but still end the run if nothing came: skipping one would break their
//!    order with the sends.
//!
//! Line: `upload refusal survive:` (what, bytes, how it ended, counts).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use victory_core::settings::Live;

static ON: Live = Live::flag("VICTORY_UPLOAD_REFUSAL_SURVIVE");

/// How long a refused allocation is tried again, in milliseconds.
pub(crate) const WAIT_MS: u64 = 1500;
/// Between two tries.
pub(crate) const STEP_MS: u64 = 20;
/// A window's piece when it steps down.
pub(crate) const PIECE: usize = 64 << 10;

/// Refusals seen while on; got at once after relief or in pieces; got after waiting; given up.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// How a refused allocation ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    /// Got after relief or a step down, with no wait.
    AtOnce,
    /// Got after waiting this many milliseconds.
    Waited(u64),
    /// None came in [`WAIT_MS`].
    GaveUp,
}

/// After a refusal: `relieve` once, then `attempt` at once and every `step` ms (`sleep`) until
/// `budget` ms have passed.
pub(crate) fn retry_with<R>(
    mut attempt: impl FnMut() -> Option<R>,
    relieve: impl FnOnce(),
    mut sleep: impl FnMut(u64),
    budget: u64,
    step: u64,
) -> (Option<R>, End) {
    relieve();
    if let Some(r) = attempt() {
        return (Some(r), End::AtOnce);
    }
    let mut waited = 0;
    while waited < budget {
        sleep(step);
        waited += step;
        if let Some(r) = attempt() {
            return (Some(r), End::Waited(waited));
        }
    }
    (None, End::GaveUp)
}

/// `[from, to)` in pieces of at most `piece` bytes, each from `alloc`; all or none.
pub(crate) fn pieces_with<T>(
    from: usize,
    to: usize,
    piece: usize,
    mut alloc: impl FnMut(u64) -> Option<T>,
) -> Option<Vec<(usize, usize, T)>> {
    (from..to)
        .step_by(piece.max(1))
        .map(|a| {
            let b = (a + piece).min(to);
            alloc((b - a) as u64).map(|t| (a, b, t))
        })
        .collect()
}

/// A fetch buffer's step down: its own bytes, in 64 KiB, instead of a 16 MiB multiple.
pub(crate) fn fetch_size(bytes: u64) -> u64 {
    bytes.max(1).next_multiple_of(64 << 10)
}

fn note(what: &str, bytes: u64, end: End) {
    let seen = COUNTS[0].fetch_add(1, Relaxed) + 1;
    COUNTS[match end {
        End::AtOnce => 1,
        End::Waited(_) => 2,
        End::GaveUp => 3,
    }]
    .fetch_add(1, Relaxed);
    if seen <= 16 || seen.is_power_of_two() {
        tracing::warn!(
            "upload refusal survive: {what} ({bytes} bytes) refused: {end:?} (since the start: {seen} refused, {} at once, {} after a wait, {} given up)",
            COUNTS[1].load(Relaxed),
            COUNTS[2].load(Relaxed),
            COUNTS[3].load(Relaxed),
        );
    }
}

/// [`retry_with`] with relief, a real sleep and the line.
pub(crate) fn retry<R>(what: &str, bytes: u64, attempt: impl FnMut() -> Option<R>) -> Option<R> {
    let (got, end) = retry_with(
        attempt,
        || crate::refusal_relief::trim_now("E_OUTOFMEMORY, VICTORY_UPLOAD_REFUSAL_SURVIVE"),
        |ms| std::thread::sleep(std::time::Duration::from_millis(ms)),
        WAIT_MS,
        STEP_MS,
    );
    note(what, bytes, end);
    got
}

/// Upload chunks for title memory `[from, to)` after `windowup::alloc` refused it whole: the
/// whole, or in pieces of [`PIECE`]; `None` when none came in [`WAIT_MS`].
pub(crate) fn window_chunks(
    from: usize,
    to: usize,
) -> Option<Vec<(usize, usize, crate::windowup::Chunk)>> {
    retry("a window of title memory", (to - from) as u64, || {
        crate::windowup::alloc((to - from) as u64)
            .map(|c| vec![(from, to, c)])
            .or_else(|| pieces_with(from, to, PIECE, crate::windowup::alloc))
    })
}

/// A buffer for a fetch of `bytes` after its 16 MiB multiple was refused: its own size
/// ([`fetch_size`]) after relief and a wait, with that size; `None` when none came.
pub(crate) fn fetch_buffer<T>(what: &str, bytes: u64, mut make: impl FnMut(u64) -> Option<T>) -> Option<(T, u64)> {
    let n = fetch_size(bytes);
    retry(what, bytes, || make(n).map(|t| (t, n)))
}

/// A fetch given up (`Host::card_back`): what shaders wrote there is not brought back this time.
pub(crate) fn fetch_skipped(bytes: u64) {
    tracing::error!(
        bytes,
        "upload refusal survive: no memory to fetch what shaders wrote to the card's memory: skipped for this settle (the title reads its older bytes there)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn the_switch_is_live_and_defaults_off() {
        victory_core::settings::check_live("VICTORY_UPLOAD_REFUSAL_SURVIVE", "1", on, false, true);
    }

    /// An allocator that refuses its first `refusals` calls, then gives the size asked.
    fn refusing(refusals: usize) -> (Cell<usize>, impl Fn(&Cell<usize>, u64) -> Option<u64>) {
        (Cell::new(0), move |calls: &Cell<usize>, n| {
            calls.set(calls.get() + 1);
            (calls.get() > refusals).then_some(n)
        })
    }

    #[test]
    fn relief_comes_first_and_a_late_allocation_is_waited_for() {
        let (calls, alloc) = refusing(3);
        let relieved = Cell::new(false);
        let slept = Cell::new(0);
        let (got, end) = retry_with(
            || {
                assert!(relieved.get(), "relief before the first retry");
                alloc(&calls, 4096)
            },
            || relieved.set(true),
            |ms| slept.set(slept.get() + ms),
            WAIT_MS,
            STEP_MS,
        );
        assert_eq!(got, Some(4096));
        assert_eq!(end, End::Waited(3 * STEP_MS));
        assert_eq!(slept.get(), 3 * STEP_MS);
    }

    #[test]
    fn an_allocation_given_after_relief_needs_no_wait() {
        let (calls, alloc) = refusing(0);
        let (got, end) = retry_with(
            || alloc(&calls, 1),
            || {},
            |_| panic!("no sleep"),
            WAIT_MS,
            STEP_MS,
        );
        assert_eq!((got, end), (Some(1), End::AtOnce));
    }

    #[test]
    fn an_allocator_that_always_refuses_gives_up_within_the_budget() {
        let slept = Cell::new(0);
        let tries = Cell::new(0);
        let (got, end) = retry_with(
            || {
                tries.set(tries.get() + 1);
                None::<u64>
            },
            || {},
            |ms| slept.set(slept.get() + ms),
            WAIT_MS,
            STEP_MS,
        );
        assert_eq!((got, end), (None, End::GaveUp));
        assert_eq!(slept.get(), WAIT_MS);
        assert_eq!(tries.get() as u64, 1 + WAIT_MS / STEP_MS);
    }

    /// A window refused whole steps down to pieces that cover it exactly, none larger than
    /// [`PIECE`]; one refused piece gives none (the window stays to be sent whole).
    #[test]
    fn a_window_steps_down_to_pieces_that_cover_it_or_to_none() {
        let (from, to) = (0x1000, 0x1000 + 3 * PIECE + 100);
        let whole_refused = |n: u64| (n <= PIECE as u64).then_some(n);
        let pieces = pieces_with(from, to, PIECE, whole_refused).unwrap();
        assert_eq!(pieces.len(), 4);
        assert_eq!(pieces.first().unwrap().0, from);
        assert_eq!(pieces.last().unwrap().1, to);
        assert!(pieces.windows(2).all(|w| w[0].1 == w[1].0));
        assert!(
            pieces
                .iter()
                .all(|&(a, b, n)| b - a <= PIECE && n == (b - a) as u64)
        );
        let (calls, alloc) = refusing(0);
        let third_refused = |n: u64| {
            let got = alloc(&calls, n);
            (calls.get() != 3).then_some(got).flatten()
        };
        assert!(pieces_with(from, to, PIECE, third_refused).is_none());
    }

    #[test]
    fn a_fetch_buffer_steps_down_to_its_own_bytes() {
        assert_eq!(fetch_size(70_000), 128 << 10);
        assert_eq!(fetch_size(0), 64 << 10);
        let total = (16u64 << 20) + 1;
        assert!(fetch_size(total) >= total && fetch_size(total) < total.next_multiple_of(16 << 20));
    }
}
