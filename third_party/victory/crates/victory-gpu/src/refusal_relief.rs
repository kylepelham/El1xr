//! (lowmem #463) `VICTORY_REFUSAL_RELIEF=1` (Live, off by default): when the host refuses a
//! block or buffer with `E_OUTOFMEMORY` (0x8007000E), the system's commit is spent: the pools
//! give memory back at once instead of carrying on as before.
//!
//! The friend's run (4070 Ti SUPER, 31 GB RAM, 2026-11-30) ended so: system commit at 65043 of
//! 65086 MB (42 MB free), the card at 12024 of 14047 MB; an upload block was refused at
//! 00:16:19 and 00:16:22, and the device was removed 0.5 s later with no page fault and no
//! breadcrumbs (a driver short of memory of its own, not a fault of a list). The pools then
//! held 17 empty 64 MiB blocks (about 1.1 GB of commit) that nothing used.
//!
//! On a refusal (at most once per [`TRIM_EVERY_MS`]): every pool's rested pieces are freed and
//! its empty blocks past one are let go (`crate::texpool::trim_slack`, as `VICTORY_POOL_SLACK_MB`
//! does under its floor). For [`HOLD_MS`] after the last refusal the pools keep and make ahead
//! one empty block (`crate::poolslack::pressed`), and no new block of the PC's memory (shared,
//! upload) is made: a buffer that finds no piece is made on its own, its size only, where a
//! block was 64 MiB. (r28) The hold lasts only while the free commit is under [`LEAN_FREE`]
//! (a refusal of the card's memory with commit to spare holds nothing, and relief that worked
//! ends it), and at most [`HELD_PER_FRAME`] blocks a frame are held back: past that a block is
//! made as before, so buffers made one by one (`CreateCommittedResource` on the calling thread)
//! cannot pile up into a stutter. The half second `crate::alloc_backoff` holds uploads back is unchanged.
//! Line: `refusal relief:` (the refusal, blocks let go per pool, free commit before -> after).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use victory_core::settings::Live;

static ON: Live = Live::flag("VICTORY_REFUSAL_RELIEF");

/// How long after the last refusal the pools stay lean.
pub(crate) const HOLD_MS: u64 = 10_000;
/// The hold lasts while the free commit is under this.
pub(crate) const LEAN_FREE: u64 = 2 << 30;
/// Blocks held back a frame at most.
pub(crate) const HELD_PER_FRAME: u64 = 16;
static HELD_THIS_FRAME: crate::upload_survive::Waits = crate::upload_survive::Waits::new();

/// At most one trim in this long: a burst of refusals trims once.
pub(crate) const TRIM_EVERY_MS: u64 = 500;

/// The millisecond (since first use) up to which the pools stay lean; the last trim's.
static HOLD_UNTIL: AtomicU64 = AtomicU64::new(0);
static LAST_TRIM: AtomicU64 = AtomicU64::new(0);
/// Refusals seen while on, trims, blocks let go, blocks of the PC's memory not made.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

static START: OnceLock<Instant> = OnceLock::new();

fn now_ms() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Whether a refusal at `now` trims, given the last trim at `last` (0: none yet).
fn trims(last: u64, now: u64) -> bool {
    last == 0 || now >= last.saturating_add(TRIM_EVERY_MS)
}

/// Notes an out-of-memory refusal (`crate::alloc_backoff::note`): holds the pools lean and,
/// once per [`TRIM_EVERY_MS`], lets their empty blocks go. Called outside every pool's lock.
pub(crate) fn refused(error: &windows::core::Error) {
    if !on() {
        return;
    }
    let now = now_ms();
    COUNTS[0].fetch_add(1, Relaxed);
    HOLD_UNTIL.fetch_max(now.saturating_add(HOLD_MS), Relaxed);
    trim_now(error.code());
}

/// Lets every pool's empty blocks past one go now, at most once per [`TRIM_EVERY_MS`] (also
/// `crate::upload_survive`, with or without this switch). Called outside every pool's lock.
pub(crate) fn trim_now(why: impl std::fmt::Display) {
    let now = now_ms();
    let last = LAST_TRIM.load(Relaxed);
    if !trims(last, now)
        || LAST_TRIM
            .compare_exchange(last, now, Relaxed, Relaxed)
            .is_err()
    {
        return;
    }
    let mb = |v: u64| v >> 20;
    let before = crate::commitline::memory_status().ullAvailPageFile;
    let gone = crate::texpool::trim_slack(crate::poolslack::KEEP);
    let blocks: u64 = gone.iter().sum();
    let after = crate::commitline::memory_status().ullAvailPageFile;
    COUNTS[1].fetch_add(1, Relaxed);
    COUNTS[2].fetch_add(blocks, Relaxed);
    let each = ["texture", "staging", "card", "shared", "upload"]
        .iter()
        .zip(gone)
        .map(|(name, n)| format!("{name} {n}"))
        .collect::<Vec<_>>()
        .join(", ");
    tracing::warn!(
        "refusal relief: the host refused memory ({why}): let go {blocks} empty blocks ({} MB): {each}; free commit {} -> {} MB; new blocks of the PC's memory held back {} s (since the start: {} refusals, {} trims, {} blocks let go, {} blocks not made)",
        mb(blocks * crate::texpool::BLOCK_BYTES),
        mb(before),
        mb(after),
        HOLD_MS / 1000,
        COUNTS[0].load(Relaxed),
        COUNTS[1].load(Relaxed),
        COUNTS[2].load(Relaxed),
        COUNTS[3].load(Relaxed),
    );
}

/// Whether the pools stay lean now (a refusal in the last [`HOLD_MS`], switch on).
pub(crate) fn held() -> bool {
    on() && holds(now_ms(), HOLD_UNTIL.load(Relaxed), || crate::commitline::free_commit())
}

/// Whether the hold up to `until` still holds at `now` with `free` commit.
fn holds(now: u64, until: u64, free: impl FnOnce() -> u64) -> bool {
    now < until && free() < LEAN_FREE
}

/// Whether a new block of the PC's memory waits now ([`HELD_PER_FRAME`] a frame at most);
/// counts the ones that do.
pub(crate) fn holds_block() -> bool {
    let held = held()
        && HELD_THIS_FRAME.take(crate::host::now_ms(), crate::queue::frame_count(), 1, HELD_PER_FRAME);
    if held {
        COUNTS[3].fetch_add(1, Relaxed);
    }
    held
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hold_ends_with_its_time_or_when_commit_is_free_again() {
        assert!(holds(1, 2, || LEAN_FREE - 1));
        assert!(!holds(2, 2, || 0), "time is up");
        assert!(!holds(1, 2, || LEAN_FREE), "commit to spare: a refusal of the card's memory");
    }

    /// Past [`HELD_PER_FRAME`] in a frame, blocks are made again: at most that many buffers a
    /// frame are made one by one.
    #[test]
    fn at_most_so_many_blocks_a_frame_are_held_back() {
        let counter = crate::upload_survive::Waits::new();
        let held = (0..100).filter(|_| counter.take(5, 9, 1, HELD_PER_FRAME)).count() as u64;
        assert_eq!(held, HELD_PER_FRAME);
        assert!(counter.take(5, 10, 1, HELD_PER_FRAME), "the next frame holds again");
    }

    #[test]
    fn a_burst_of_refusals_trims_once_per_interval() {
        assert!(trims(0, 1));
        assert!(!trims(1_000, 1_000 + TRIM_EVERY_MS - 1));
        assert!(trims(1_000, 1_000 + TRIM_EVERY_MS));
    }

    /// Live and off by default. Off, a refusal changes nothing; on, it holds the pools lean
    /// and lets their empty blocks go once for a burst of refusals.
    #[test]
    fn a_refusal_holds_the_pools_lean_only_with_the_switch_on() {
        if !victory_core::settings::check_live("VICTORY_REFUSAL_RELIEF", "1", on, false, true) {
            return;
        }
        let oom = windows::core::Error::from_hresult(windows::core::HRESULT(0x8007_000E_u32 as i32));
        refused(&oom);
        assert!(!held(), "off: nothing held");
        assert!(!holds_block());
        let trims_before = COUNTS[1].load(Relaxed);
        victory_core::settings::set("VICTORY_REFUSAL_RELIEF", "1").unwrap();
        refused(&oom);
        refused(&oom);
        assert!(HOLD_UNTIL.load(Relaxed) > now_ms(), "the hold is armed");
        assert_eq!(held(), crate::commitline::free_commit() < LEAN_FREE, "and holds while commit is short");
        assert_eq!(COUNTS[1].load(Relaxed), trims_before + 1, "one trim for the burst");
        HOLD_UNTIL.store(0, Relaxed);
        assert!(!held(), "the hold ends");
        victory_core::settings::set("VICTORY_REFUSAL_RELIEF", "").unwrap();
    }
}
