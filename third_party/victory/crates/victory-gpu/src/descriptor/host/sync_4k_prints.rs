//! (watchcut, #448) For `VICTORY_HEAP_SYNC_4K=1` (`crate::descriptor::sync_4k`): which slots
//! the heap-sync pass looked at and did not compare may hold a record other than the one
//! last compared (their print), so that their 4 KiB page is looked at again whenever its
//! 64 KiB page is, as the whole-page pass did.

use super::{HostHeap, record_is_zero, record_print};

/// For the slots `slots` of the heap at `start` (records of `step` bytes) whose bytes are
/// `bytes` from address `from`, after the pass compared those of `asked` (ascending): sets
/// the bit of a slot in `pending` when it was not compared and its record is not the one its
/// print says (`prints`, as `HostHeap::mirror_copied_page` keeps them), or its record was
/// not read; clears it otherwise.
#[allow(clippy::too_many_arguments)]
pub(crate) fn note_looked(
    prints: &[u64],
    pending: &mut [u64],
    start: usize,
    step: usize,
    from: usize,
    bytes: &[u8],
    slots: std::ops::Range<usize>,
    asked: &[u32],
) {
    let mut asked = asked.iter().peekable();
    for slot in slots {
        while asked.next_if(|&&i| (i as usize) < slot).is_some() {}
        let compared = asked.peek().is_some_and(|&&i| i as usize == slot);
        let record = (start + slot * step)
            .checked_sub(from)
            .and_then(|at| bytes.get(at..at + step));
        let stale = match record {
            None => true,
            Some(_) if compared => false,
            Some(record) => {
                let last = prints.get(slot).copied().unwrap_or(0);
                !(last == 0 && record_is_zero(record)) && (record_print(record) | 1) != last
            }
        };
        if let Some(word) = pending.get_mut(slot / 64) {
            let bit = 1u64 << (slot % 64);
            if stale {
                *word |= bit;
            } else {
                *word &= !bit;
            }
        }
    }
}

/// The print `HostHeap::mirror_copied_page` keeps of a record it compared (tests).
#[cfg(test)]
pub(crate) fn print_of(record: &[u8]) -> u64 {
    record_print(record) | 1
}

/// Whether `HostHeap::mirror_copied_page` takes a record with print `last` for new (tests).
#[cfg(test)]
pub(crate) fn is_new(last: u64, record: &[u8]) -> bool {
    !(last == 0 && record_is_zero(record)) && print_of(record) != last
}

impl HostHeap {
    /// [`note_looked`] with this heap's prints.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn note_looked_4k(
        &self,
        pending: &mut [u64],
        start: usize,
        step: usize,
        from: usize,
        bytes: &[u8],
        slots: std::ops::Range<usize>,
        asked: &[u32],
    ) {
        let prints = self.copied.lock().unwrap_or_else(|e| e.into_inner());
        note_looked(&prints, pending, start, step, from, bytes, slots, asked);
    }
}
