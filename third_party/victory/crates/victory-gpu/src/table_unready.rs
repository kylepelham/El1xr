//! (cpuhot, #469; CPU audit round 6 #1, #11, #12) Counters, no switch:
//! - why a table made afresh was not remembered as ready
//!   (`draw::TABLES[5]`, "not noted ready", is the next bind of such a
//!   table): a slot shaders write (UAV), a texture with another texture's
//!   memory behind it (alias), a slot the draw's shader does not name, the
//!   draw's tested depth target among its textures, a slot left to the
//!   deferred texture pass, or ready tables off (`VICTORY_READY_TABLES=0`);
//! - root UAV binds and `SLOT_STRIDES` binds;
//! - (`VICTORY_UAV_TABLE_READY`) ready tables made again because what found their written
//!   slots' copies moved (`table_uav_ready::Notes::stands`), and ready hits that noted written
//!   slots again.
//!
//! Summed per thread (`local_counts`), written with the binding split.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Why a table was left unready; the first cause met.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Why {
    Uav = 0,
    Alias = 1,
    Unnamed = 2,
    Tested = 3,
    Deferred = 4,
    Off = 5,
}

const ROOT_UAV: usize = 6;
const STRIDES: usize = 7;
const UAV_MOVED: usize = 8;
const UAV_HIT: usize = 9;

static COUNTS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];

thread_local! {
    static HERE: crate::local_counts::Local<10> = const { crate::local_counts::Local::new(&COUNTS) };
}

/// A table was made (or made ready again) and not remembered, for `why`.
pub(crate) fn left(why: Why) {
    HERE.with(|h| h.add(why as usize, 1));
}

/// A root UAV was bound.
pub(crate) fn root_uav() {
    HERE.with(|h| h.add(ROOT_UAV, 1));
}

/// A ready table's written slots' notes no longer stood (`moved`), or were noted again on a hit.
pub(crate) fn uav_notes(moved: bool) {
    HERE.with(|h| h.add(if moved { UAV_MOVED } else { UAV_HIT }, 1));
}

/// The `SLOT_STRIDES` view heap was bound.
pub(crate) fn strides() {
    HERE.with(|h| h.add(STRIDES, 1));
}

/// This thread's counts to the shared ones (a list closes).
pub(crate) fn flush() {
    HERE.with(|h| h.flush());
}

/// `first`, or `why` when nothing was met before.
pub(crate) fn first(first: Option<Why>, why: Why) -> Option<Why> {
    first.or(Some(why))
}

pub(crate) fn line(frames: f64) {
    if frames <= 0.0 {
        return;
    }
    let c = COUNTS.each_ref().map(|n| n.swap(0, Relaxed) as f64 / frames);
    if c.iter().all(|&n| n == 0.0) {
        return;
    }
    tracing::info!(
        "tables left unready per frame by cause (the next bind of each is `not noted ready`): {:.0} a slot shaders write, \
         {:.0} a texture with another's memory, {:.0} a slot the shader does not name, {:.0} the tested depth among its \
         textures, {:.0} a slot left to the texture pass, {:.0} VICTORY_READY_TABLES=0; binds per frame: {:.0} root UAV, \
         {:.0} SLOT_STRIDES; notes of written slots asked by a bind of a ready table: {:.0} stood, {:.0} moved (made again)",
        c[0],
        c[1],
        c[2],
        c[3],
        c[4],
        c[5],
        c[ROOT_UAV],
        c[STRIDES],
        c[UAV_HIT],
        c[UAV_MOVED]
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_cause_met_is_kept() {
        let why = first(None, Why::Alias);
        assert_eq!(first(why, Why::Uav), Some(Why::Alias));
        assert_eq!(first(None, Why::Unnamed), Some(Why::Unnamed));
    }

    #[test]
    fn counts_reach_the_line_once_flushed() {
        left(Why::Unnamed);
        root_uav();
        strides();
        flush();
        assert!(COUNTS[Why::Unnamed as usize].load(Relaxed) >= 1);
        assert!(COUNTS[ROOT_UAV].load(Relaxed) >= 1 && COUNTS[STRIDES].load(Relaxed) >= 1);
    }
}
