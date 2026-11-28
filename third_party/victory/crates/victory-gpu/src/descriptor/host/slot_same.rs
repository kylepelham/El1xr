//! (feedcard, #88) `VICTORY_HEAP_SLOT_SAME=1|2` (Live, 0 by default): the
//! heap-buffers pass (`draw::State::heap_buffers`) takes a due slot found as it
//! was at its last look without looking its host copy up again.
//!
//! A due slot whose look goes the old way (`mirror_heap_buffer`, then
//! `heap_buffer_look`) reads its record, finds the slot showing that view
//! already (`made_too`), and then asks [`super::buffer_copy`] which host copy
//! and range the view reads: the per-slot cost of the pass's ordinary
//! passes (about 2,500 slots a frame, 1.6-1.8 us a slot "taken in").
//! `buffer_copy` answers from the view alone (fixed while its record's entry
//! and generation are current) and the copy tables. Every change of those
//! tables bumps `shadow::view_epoch` (`VICTORY_TABLE_VIEW_MEMO` relies on the
//! same). So a slot whose record is the one of its last look, whose slot
//! still shows that view, and whose last look was answered by `buffer_copy`
//! with the epoch read at the start of that pass still standing, gets the
//! same answer again. It is taken from [`Slots`] here; any other slot goes the
//! old way, and its answer is kept for the next pass.
//!
//! Kept for placed views only: their range is in the view itself. A shader or
//! unordered view's range reads the resource table (`buffer_bytes`), which
//! `view_epoch` does not cover.
//!
//! Not kept: answers of the view's own-bytes copies (`shadow::exact`, whose
//! idle sweep reads lookups), answers the make resolved (the copy the make
//! found, which `buffer_copy` might not give), orphans and slots let go. The
//! copy is held weakly, so nothing is kept alive here; a reused copy is
//! marked in use as a lookup marks it.
//!
//! `2`: counts what `1` would reuse, without reusing (the line below).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, Weak};

use crate::heap_pass_split::Look;
use crate::shadow::Shadow;

static MODE: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_HEAP_SLOT_SAME", |v| {
        v.and_then(|v| v.trim().parse().ok()).unwrap_or(0)
    });

#[cfg(test)]
thread_local! {
    static FORCED: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// 0: off; 1: reuse; 2: count only.
pub(crate) fn mode() -> u64 {
    #[cfg(test)]
    if let Some(forced) = FORCED.with(std::cell::Cell::get) {
        return forced;
    }
    MODE.get()
}

/// A slot's last look, as [`super::buffer_copy`] answered it.
struct Entry<W> {
    record: [u32; 3],
    epoch: u64,
    copy: W,
    stride: u32,
    from: u64,
    to: u64,
    /// Answered by `buffer_copy`, and not with a copy of the view's own bytes.
    reusable: bool,
}

/// Per slot of one host heap: its last look.
pub(crate) struct Slots<W> {
    entries: Vec<Option<Entry<W>>>,
}

impl<W> Default for Slots<W> {
    fn default() -> Self {
        Slots {
            entries: Vec::new(),
        }
    }
}

/// What [`Slots::check`] found for a due slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Found {
    /// No last look kept, or another record.
    Changed,
    /// Same record, view shown: a slot marked with nothing changed in it,
    /// but its last answer may not stand (tables changed, or not reusable).
    Same,
    /// Same record, view shown, and its last answer stands.
    Stands,
}

impl<W> Slots<W> {
    /// The slot's last look as it stands for `record` with the tables at
    /// `epoch`; `shown`: the slot shows the record's view now.
    pub(crate) fn check(&self, slot: u32, record: [u32; 3], shown: bool, epoch: u64) -> Found {
        match self.entries.get(slot as usize).and_then(Option::as_ref) {
            Some(e) if e.record == record && shown => {
                if e.reusable && e.epoch == epoch {
                    Found::Stands
                } else {
                    Found::Same
                }
            }
            _ => Found::Changed,
        }
    }

    /// The kept answer of a slot [`Slots::check`] found [`Found::Stands`]:
    /// (copy, stride, from, to).
    pub(crate) fn answer(&self, slot: u32) -> Option<(&W, u32, u64, u64)> {
        let e = self.entries.get(slot as usize)?.as_ref()?;
        Some((&e.copy, e.stride, e.from, e.to))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn put(
        &mut self,
        slot: u32,
        record: [u32; 3],
        epoch: u64,
        copy: W,
        stride: u32,
        [from, to]: [u64; 2],
        reusable: bool,
    ) {
        let i = slot as usize;
        if i >= self.entries.len() {
            self.entries.resize_with(i + 1, || None);
        }
        self.entries[i] = Some(Entry {
            record,
            epoch,
            copy,
            stride,
            from,
            to,
            reusable,
        });
    }

    pub(crate) fn clear(&mut self, slot: u32) {
        if let Some(e) = self.entries.get_mut(slot as usize) {
            *e = None;
        }
    }
}

/// Per host heap (by its id).
type Heaps = std::collections::HashMap<u64, Slots<Weak<Shadow>>>;

static HEAPS: Mutex<Option<Heaps>> = Mutex::new(None);

/// The heaps' kept looks, for one pass (the pass runs on one thread a frame).
pub(crate) fn lock() -> std::sync::MutexGuard<'static, Option<Heaps>> {
    HEAPS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The title heap went (`draw::forget_heap_ranges`).
pub(crate) fn forget_heap(id: u64) {
    let gone = lock().as_mut().and_then(|h| h.remove(&id));
    drop(gone);
}

/// Per pass of the line: [due slots, slots taken the old way, of them same
/// record and view shown, of those whose answer stands, reused, passes whose
/// tables had changed since the pass before, passes].
static COUNTS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
static LAST_EPOCH: AtomicU64 = AtomicU64::new(u64::MAX);

/// A pass begins: `due` slots, the tables at `epoch`.
pub(crate) fn pass(due: usize, epoch: u64) {
    COUNTS[0].fetch_add(due as u64, Relaxed);
    COUNTS[6].fetch_add(1, Relaxed);
    if LAST_EPOCH.swap(epoch, Relaxed) != epoch {
        COUNTS[5].fetch_add(1, Relaxed);
    }
}

/// A pass took `slow` slots the old way (or through the check).
pub(crate) fn taken(slow: usize) {
    COUNTS[1].fetch_add(slow as u64, Relaxed);
}

/// Before the old look of a due slot: its last answer when it stands and
/// `mode` is 1 (marked in use); otherwise `None`, the slot counted.
#[allow(clippy::too_many_arguments)]
pub(crate) fn reuse(
    slots: &Slots<Weak<Shadow>>,
    host: &super::HostHeap,
    index: u32,
    handle: u64,
    record: [u32; 3],
    epoch: u64,
    mode: u64,
) -> Option<Look<(Arc<Shadow>, u32)>> {
    // The kept record first: no lookup for a slot with none or another.
    if slots.check(index, record, true, epoch) == Found::Changed {
        return None;
    }
    let shown = host
        .shown_already(index, handle)
        .is_some_and(|(key, _)| key == u64::from(record[2]) << 32 | u64::from(record[1]));
    match slots.check(index, record, shown, epoch) {
        Found::Changed => return None,
        Found::Same => {
            COUNTS[2].fetch_add(1, Relaxed);
            return None;
        }
        Found::Stands => {
            COUNTS[2].fetch_add(1, Relaxed);
            COUNTS[3].fetch_add(1, Relaxed);
        }
    }
    if mode != 1 {
        return None;
    }
    let (copy, stride, from, to) = slots.answer(index)?;
    let copy = copy.upgrade()?;
    copy.touch();
    COUNTS[4].fetch_add(1, Relaxed);
    Some(Look::Keep {
        copy: (copy, stride),
        from,
        to,
        made: false,
    })
}

/// After the old look of a due slot: what it found, kept for the next pass.
/// `own`: not to be reused (a copy of the view's own bytes, or not a placed view).
pub(crate) fn note(
    slots: &mut Slots<Weak<Shadow>>,
    index: u32,
    record: [u32; 3],
    epoch: u64,
    look: &Look<(Arc<Shadow>, u32)>,
    own: bool,
) {
    match look {
        Look::Keep {
            copy: (copy, stride),
            from,
            to,
            made,
        } => slots.put(
            index,
            record,
            epoch,
            Arc::downgrade(copy),
            *stride,
            [*from, *to],
            !own && !made,
        ),
        _ => slots.clear(index),
    }
}

/// With the frame line, when the switch is on.
pub(crate) fn line(frames: f64) {
    let mode = mode();
    let c = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    if mode == 0 || frames <= 0.0 {
        return;
    }
    let per = |n: u64| n as f64 / frames;
    tracing::info!(
        "heap buffer slots per frame (VICTORY_HEAP_SLOT_SAME={mode}): {:.0} due, {:.0} taken the old way; \
         of those {:.0} with the record and view of their last look (marked with nothing changed), \
         {:.0} of them with the copy tables unchanged since, {:.0} reused; \
         tables changed before {} of {} passes",
        per(c[0]),
        per(c[1]),
        per(c[2]),
        per(c[3]),
        per(c[4]),
        c[5],
        c[6],
    );
}

#[cfg(test)]
#[path = "slot_same_tests.rs"]
mod tests;
