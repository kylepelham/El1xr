//! (cpuhot, #469) `VICTORY_BATCH_KEEP=1` (live; off by default): the
//! submission's [`Batch`] is kept on its thread between submissions,
//! emptied, with the room its tables and lists grew to, instead of being
//! made anew and grown from nothing (its hash tables rehashed as they grow)
//! by each of some 28 submissions a frame.
//!
//! A batch is kept only if its flush left nothing in it ([`give_back`]); the
//! ranges declared and the textures seen in the submission are cleared, and
//! its early checks made new. Idea from louketa/foxhound `19720fe` (GPL-3.0,
//! seen through vilocity `560c7acb`): there, 2.4 % of the submitting
//! thread's samples were the batch's tables growing.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use victory_core::settings::Live;

use super::Batch;

fn on() -> bool {
    static ON: Live = Live::flag("VICTORY_BATCH_KEEP");
    ON.get_bool()
}

thread_local! {
    static SPARE: Cell<Option<Batch>> = const { Cell::new(None) };
}

/// Since the last line: batches kept and taken again, made new, not kept
/// (something left in them).
static STATS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// This thread's kept batch, or a new one.
pub(super) fn take() -> Batch {
    if on()
        && let Some(batch) = SPARE.take()
    {
        STATS[0].fetch_add(1, Relaxed);
        return batch;
    }
    STATS[1].fetch_add(1, Relaxed);
    Batch::default()
}

/// Keeps `batch` for this thread's next submission, emptied, if its flush
/// left nothing in it.
pub(super) fn give_back(mut batch: Batch) {
    if !on() {
        SPARE.take();
        return;
    }
    if !emptied(&mut batch) {
        STATS[2].fetch_add(1, Relaxed);
        return;
    }
    SPARE.set(Some(batch));
}

/// Empties what a flushed batch still holds; false if it holds work.
fn emptied(batch: &mut Batch) -> bool {
    if !batch.ops.copies.is_empty()
        || !batch.pending_textures.is_empty()
        || !batch.held.is_empty()
        || !batch.pending_fills.is_empty()
    {
        return false;
    }
    batch.ops.index.clear();
    batch.ops.last_ahead = (0, usize::MAX);
    batch.ops.declared.clear();
    batch.textures.clear();
    batch.early = Default::default();
    true
}

pub(crate) fn log(frames: f64) {
    let [kept, new, left] = STATS.each_ref().map(|n| n.swap(0, Relaxed) as f64);
    if frames <= 0.0 || kept + new == 0.0 || (kept == 0.0 && left == 0.0 && !on()) {
        return;
    }
    tracing::info!(
        "submission batches per frame (VICTORY_BATCH_KEEP={}): {:.1} kept from the last, {:.1} made new, {:.1} not kept (work left in them)",
        u8::from(on()),
        kept / frames,
        new / frames,
        left / frames,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flushed_batch_is_kept_empty_and_one_with_work_is_not() {
        let mut batch = Batch::default();
        batch.textures.insert(7);
        batch.ops.declared.insert((1, 2, 3));
        batch.ops.last_ahead = (5, 6);
        assert!(emptied(&mut batch));
        assert!(batch.textures.is_empty() && batch.ops.declared.is_empty());
        assert_eq!(batch.ops.last_ahead, (0, usize::MAX));
        batch.pending_fills.push((1, 2, 3));
        assert!(!emptied(&mut batch));
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_BATCH_KEEP", "1", on, false, true);
    }
}
