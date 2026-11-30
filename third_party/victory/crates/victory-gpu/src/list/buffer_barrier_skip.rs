//! (gpuwaste #512) `VICTORY_BUFFER_BARRIER_SKIP=1`: a title `ResourceBarrier` call whose
//! barriers on buffers only move them from reads to reads is not turned into a wait for every
//! shader write.
//!
//! Buffers have host copies, not resources a host barrier can name, so `crate::list::barrier`
//! stands a global UAV barrier in for any barrier on a buffer (840 a frame at the canal dock;
//! "title barrier" in `VICTORY_GPU_COST`). A transition from a read state to a read state
//! (vertex or shader resource to copy source or indirect argument) waits for no write of the
//! title's. The global barrier is still kept when the call has another barrier on a buffer
//! (an aliasing or UAV one, a split begin), when a state holds a write, a console bit or is
//! common, or when the list changed since its last global barrier went in (the list's
//! `changes` count: host work deferred to submission, buffer copies, texture states, a reset),
//! in case that barrier also stood in for those.
//! `VICTORY_BUFFER_BARRIER_SKIP=count` keeps every barrier and counts what would be skipped.
//! Line (both modes, at powers of two of the calls with barriers on buffers): `title buffer
//! barriers`, with how many were skipped and why the others were kept.

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// `D3D12_RESOURCE_STATES` that only read: vertex and constant buffer, index buffer, depth
/// read, non-pixel and pixel shader resource, indirect argument, copy source, resolve source,
/// shading rate source.
const READS: u32 = 0x1 | 0x2 | 0x20 | 0x40 | 0x80 | 0x200 | 0x800 | 0x2000 | 0x0100_0000;
const TRANSITION: u32 = 0;
/// `D3D12_RESOURCE_BARRIER_FLAG_BEGIN_ONLY`.
const BEGIN_ONLY: u32 = 1;

/// 0 off (default), 1 skip, 2 count only.
pub(super) fn mode() -> u8 {
    static MODE: OnceLock<u8> = OnceLock::new();
    *MODE.get_or_init(
        || match std::env::var("VICTORY_BUFFER_BARRIER_SKIP").as_deref() {
            Ok("1") => 1,
            Ok("count") => 2,
            _ => 0,
        },
    )
}

fn reads_only(state: u32) -> bool {
    state != 0 && state & !READS == 0
}

/// Whether a title barrier on a buffer (`kind`, `flags`, and its `second` and `last` words as
/// the title passed them) only moves it from reads to reads.
pub(super) fn read_to_read(kind: u32, flags: u32, second: u64, last: u64) -> bool {
    kind == TRANSITION
        && flags & BEGIN_ONLY == 0
        && reads_only((second >> 32) as u32)
        && reads_only(last as u32)
}

thread_local! {
    /// The list and its `changes` count when this thread last put a global barrier in it.
    static LAST: Cell<(usize, u64)> = const { Cell::new((0, 0)) };
}

/// A global UAV barrier went into `list` with its count at `changes`.
pub(super) fn global_at(list: usize, changes: u64) {
    LAST.set((list, changes));
}

/// Whether `list` has not changed since this thread's last global barrier in it.
pub(super) fn quiet_since_global(list: usize, changes: u64) -> bool {
    list != 0 && LAST.get() == (list, changes)
}

static SKIPPED: AtomicU64 = AtomicU64::new(0);
static CHANGED: AtomicU64 = AtomicU64::new(0);
static WRITES: AtomicU64 = AtomicU64::new(0);
static SEEN: AtomicU64 = AtomicU64::new(0);

/// What [`decide`] found for a call with barriers on buffers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Seen {
    /// Every one reads to reads, the list unchanged since its last global barrier.
    Skip,
    /// Reads to reads, but the list changed.
    Changed,
    /// Some barrier holds a write or another kind.
    Writes,
}

/// Whether the call's global barrier can go: `buffers` its barriers on buffers as
/// [`read_to_read`] reads them, `quiet` from [`quiet_since_global`].
pub(super) fn decide(mut buffers: impl Iterator<Item = bool>, quiet: bool) -> Seen {
    if !buffers.all(|r| r) {
        Seen::Writes
    } else if quiet {
        Seen::Skip
    } else {
        Seen::Changed
    }
}

/// Counts `seen`; whether the barrier is skipped.
pub(super) fn note(seen: Seen) -> bool {
    let counter = match seen {
        Seen::Skip => &SKIPPED,
        Seen::Changed => &CHANGED,
        Seen::Writes => &WRITES,
    };
    counter.fetch_add(1, Relaxed);
    // At powers of two of all the calls seen, so the line comes when none is skipped too.
    let seen_all = SEEN.fetch_add(1, Relaxed) + 1;
    if seen_all.is_power_of_two() && seen_all >= 64 {
        tracing::info!(
            mode = mode(),
            seen = seen_all,
            skipped = SKIPPED.load(Relaxed),
            kept_list_changed = CHANGED.load(Relaxed),
            kept_writes = WRITES.load(Relaxed),
            "title buffer barriers: global waits for read-to-read buffer transitions skipped (VICTORY_BUFFER_BARRIER_SKIP; 2 counts only)"
        );
    }
    seen == Seen::Skip && mode() == 1
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRV: u64 = 0x40 | 0x80;
    const VB: u64 = 0x1;
    const COPY_SOURCE: u64 = 0x800;
    const INDIRECT: u64 = 0x200;
    const UAV: u64 = 0x8;
    const COPY_DEST: u64 = 0x400;

    fn transition(before: u64, after: u64) -> bool {
        read_to_read(0, 0, 0xffff_ffff | before << 32, after)
    }

    #[test]
    fn only_reads_to_reads_go() {
        assert!(transition(VB, COPY_SOURCE));
        assert!(transition(SRV, INDIRECT));
        assert!(!transition(UAV, SRV), "a write before");
        assert!(!transition(COPY_DEST, VB), "a copy's write before");
        assert!(
            !transition(SRV, UAV),
            "a write after waits for the reads before"
        );
        assert!(!transition(0, SRV), "common");
        assert!(!transition(SRV, 0), "common");
        assert!(!transition(SRV | 0x0200_0000, VB), "a console bit");
        assert!(!read_to_read(0, BEGIN_ONLY, SRV << 32, VB), "a split begin");
        assert!(!read_to_read(2, 0, 0, 0), "an unordered access barrier");
        assert!(!read_to_read(1, 0, 0, 0), "an aliasing barrier");
    }

    #[test]
    fn a_list_changed_since_its_last_global_barrier_keeps_it() {
        assert!(!quiet_since_global(0x1000, 5), "no global barrier seen");
        global_at(0x1000, 5);
        assert!(quiet_since_global(0x1000, 5));
        assert!(!quiet_since_global(0x1000, 6), "changed since");
        assert!(!quiet_since_global(0x2000, 5), "another list");
        assert_eq!(decide([true, true].into_iter(), true), Seen::Skip);
        assert_eq!(decide([true, false].into_iter(), true), Seen::Writes);
        assert_eq!(decide([true].into_iter(), false), Seen::Changed);
    }
}
