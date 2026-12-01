//! (heappass, #481) `VICTORY_HEAP_PASS_TABLED=1` (Live, off by default): the heap-buffers
//! pass (`draw::State::heap_buffers`) leaves out the slots of tables a draw bound lately.
//!
//! The pass is for shaders that pick buffer views from the heap by an index they compute. A
//! slot goes to it when its view changes ([`HostHeap::buffer_changes`]), and a draw that reads
//! a table mirrors each of the table's slots with that note. The title makes its per-draw
//! tables afresh every frame in a ring of the heap's slots, so 8-30k buffer views of tables
//! came to the pass every frame (37-58 ms on one recording thread at the dock, perfaudit r3),
//! each looked at, its host copy found, and its range refreshed again. A draw that reads such
//! a slot through its table brings the view's memory up to date itself (`draw::readable`).
//!
//! With the switch, a written slot that is a table's lately (the rule the pass over records
//! copied in as bytes already leaves to draws: [`HostHeap::left_to_draws`], or a table a draw
//! bound within `VICTORY_TABLED_ALL_FRAMES`) is not looked at, and what the pass kept of it is
//! let go; its safety net leaves such slots out too. A slot a shader picks by index only is
//! never a table's, and goes on as before. The line counts both settings.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::HostHeap;

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_HEAP_PASS_TABLED");

/// Whether the pass leaves out the slots of tables a draw bound lately.
pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Since the last line: passes; slots written; of them a table's lately; of them left out
/// (switch on); slots of the safety net's looks; of them left out.
static COUNTS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

impl HostHeap {
    /// Whether title slot `index` is a table's lately in frame `frame`: as the pass over
    /// records copied in as bytes leaves it to its draws (`not_left_to_draws_in`).
    fn table_lately(&self, index: u32, frame: u64, any_frames: u64) -> bool {
        self.left_to_draws(index, frame)
            || self.table_any.get(index as usize).is_some_and(|s| {
                super::super::tabled_all::until(s.load(Relaxed), frame, any_frames).is_some()
            })
    }

    /// [`HostHeap::table_lately`] in this frame, for the pass's slots.
    pub(crate) fn table_lately_now(&self) -> impl Fn(u32) -> bool + '_ {
        let frame = crate::frame::current();
        let any_frames = super::super::tabled_all::frames();
        move |index| self.table_lately(index, frame, any_frames)
    }
}

/// The slots written since the last pass, `changed`, as the pass is to look at them: with the
/// switch (`on`), those `tabled` says are a table's are taken out, and `forget` is called for
/// each. Counted either way.
pub(crate) fn changed(
    on: bool,
    mut changed: Vec<u32>,
    tabled: impl Fn(u32) -> bool,
    mut forget: impl FnMut(u32),
) -> Vec<u32> {
    let written = changed.len() as u64;
    let mut lately = 0u64;
    changed.retain(|&slot| {
        if !tabled(slot) {
            return true;
        }
        lately += 1;
        if on {
            forget(slot);
        }
        !on
    });
    COUNTS[0].fetch_add(1, Relaxed);
    COUNTS[1].fetch_add(written, Relaxed);
    COUNTS[2].fetch_add(lately, Relaxed);
    if on {
        COUNTS[3].fetch_add(lately, Relaxed);
    }
    changed
}

/// Every slot holding a buffer view, `all`, for the pass's safety net: with the switch, those
/// `tabled` says are a table's are left out (and so let go of by the net).
pub(crate) fn all(on: bool, mut all: Vec<u32>, tabled: impl Fn(u32) -> bool) -> Vec<u32> {
    COUNTS[4].fetch_add(all.len() as u64, Relaxed);
    if on {
        let before = all.len();
        all.retain(|&slot| !tabled(slot));
        COUNTS[5].fetch_add((before - all.len()) as u64, Relaxed);
    }
    all
}

/// Every 5 s from the pass: per pass, the slots written and those of tables lately.
pub(crate) fn line() {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    match *last {
        None => {
            *last = Some(now);
            return;
        }
        Some(at) if now.duration_since(at) < std::time::Duration::from_secs(5) => return,
        Some(_) => *last = Some(now),
    }
    drop(last);
    let [passes, written, lately, left, net, net_left] =
        COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    let per = |n: u64| n as f64 / passes.max(1) as f64;
    tracing::info!(
        "heap buffers pass, slots of tables (VICTORY_HEAP_PASS_TABLED={}): per pass {:.0} slots written, \
         {:.0} of them a table's lately, {:.0} left out; safety net {} slots looked for, {} left out; {passes} passes",
        u8::from(on()),
        per(written),
        per(lately),
        per(left),
        net,
        net_left,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heap_pass::Picked;

    fn tabled(slot: u32) -> bool {
        (100..200).contains(&slot)
    }

    /// One pass as the game's runs it: plan, then keep each due slot (copy `slot / 4`).
    fn pass(on: bool, p: &mut Picked<u32>, slots: &[u32], written: Vec<u32>) -> Vec<u32> {
        p.note_forgotten(Some(&[]));
        let written = changed(on, written, tabled, |s| p.forget(s));
        let due = p.plan(
            written,
            || all(on, slots.to_vec(), tabled),
            |s| Some([1, s, 1]),
            |r| Some(r[1]),
        );
        for &slot in &due {
            let from = u64::from(slot) * 16;
            p.keep(
                slot,
                (slot / 4) as usize,
                &(slot / 4),
                [from, from + 16],
                [1, slot, 1],
                Some(slot),
            );
        }
        due
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_HEAP_PASS_TABLED", "1", on, false, true);
    }

    /// Off: every written slot is looked at, as before. On: the slots of tables are not, what
    /// was kept of them is let go (their copies' spans no longer refreshed by the pass), and
    /// the safety net leaves them out; slots picked by index go on as before.
    #[test]
    fn slots_of_tables_are_left_to_their_draws_with_the_switch() {
        let slots: Vec<u32> = (0..300).collect();
        let written: Vec<u32> = vec![5, 120, 150, 250];
        let spans = |p: &mut Picked<u32>| {
            let mut s: Vec<u32> = p.spans().into_iter().map(|s| s.0).collect();
            s.sort_unstable();
            s
        };
        let mut p = Picked::new(false);
        assert_eq!(pass(false, &mut p, &slots, vec![]).len(), 300);
        assert_eq!(pass(false, &mut p, &slots, written.clone()), written);
        assert_eq!(p.views(), 300);
        assert!(spans(&mut p).contains(&30));
        // Switched on with slots of tables kept: a written one is let go.
        assert_eq!(pass(true, &mut p, &slots, vec![120]), Vec::<u32>::new());
        assert_eq!(p.views(), 299);
        let mut p = Picked::new(false);
        // The first pass is the net: slots of tables left out.
        assert_eq!(pass(true, &mut p, &slots, vec![]).len(), 200);
        assert_eq!(p.views(), 200);
        assert!(!spans(&mut p).contains(&30));
        assert_eq!(pass(true, &mut p, &slots, written.clone()), vec![5, 250]);
        assert!(pass(true, &mut p, &slots, vec![]).is_empty());
        // Kept from before the switch (here: kept by hand) and written: let go.
        p.keep(120, 30, &30, [1920, 1936], [1, 120, 1], Some(120));
        assert!(spans(&mut p).contains(&30));
        assert!(pass(true, &mut p, &slots, vec![120]).is_empty());
        assert!(!spans(&mut p).contains(&30));
        assert_eq!(p.views(), 200);
    }

    /// A buffer slot of a table a draw bound (`table_slot`, `VICTORY_TABLED_ALL`) is a
    /// table's lately for the switch's frames, and one no draw bound is not.
    #[test]
    fn a_bound_tables_slot_is_a_tables_lately() {
        let Some(mut heap) = HostHeap::new(false, 8) else {
            return; // no host GPU
        };
        heap.table_any = (0..8)
            .map(|_| std::sync::atomic::AtomicU32::new(0))
            .collect();
        let frame = 5_000;
        let frames = super::super::super::tabled_all::frames();
        heap.table_any[3].store(super::super::super::tabled_all::stamp(frame), Relaxed);
        assert!(heap.table_lately(3, frame, frames));
        assert!(heap.table_lately(3, frame + frames, frames));
        assert!(!heap.table_lately(3, frame + frames + 1, frames));
        assert!(!heap.table_lately(4, frame, frames));
    }
}
