//! (hangsafe, #78) `VICTORY_REMAP_TELL_JOINED=1` (live, off by default): the
//! views a title call maps are told to the GPU side once per run of
//! addresses that follow one another, at the end of the call's change (still
//! under the remapping lock and the page table), instead of one notice per
//! view as it is made.
//!
//! "Telling the GPU side" was most of a remap call's time in the hitch
//! census (34-67 ms a second against 2.6-6.4 ms for the page table): every
//! notice ([`victory_gpu::title_memory_remapped`]) takes the guards' lock
//! alone (waiting for every guard walk and write fault holding it shared:
//! 1,079 holds and 2.1 ms waiting a frame in `train_b5aa/03_ff`), the
//! write-watch journal's write lock, the copy-back tickets' and texture
//! slots' mutexes, and the in-place views' mutex. A page-mapping copy makes
//! one view per run of section pages, so a call of scattered pages told
//! hundreds of notices for one span of addresses.
//!
//! Order kept: a notice of something taken away (an unmap) first tells the
//! views made before it ([`flush`]); within a run the range is told
//! remapped first, then each view in the order made (a view told is only
//! forgotten by a later remap that overlaps it, and the views of a run do
//! not overlap one another). Only the thread that took the remapping lock
//! defers: views made by helper threads are told at once, as before.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// A view made: address, bytes, section handle, offset in the section.
type View = (usize, usize, usize, u64);

#[derive(Default)]
struct Scope {
    depth: u32,
    pending: Vec<View>,
}

thread_local! {
    static SCOPE: RefCell<Scope> = RefCell::new(Scope::default());
}

/// [views deferred, ranges told for them].
static STATS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

pub(super) fn on() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_REMAP_TELL_JOINED");
    ON.get_bool()
}

/// Held with the remapping lock (`changing`, dropped before it): the views
/// made meanwhile on this thread are told when the outermost one drops.
pub(super) struct Joined(bool);

pub(super) fn begin() -> Joined {
    if !on() {
        return Joined(false);
    }
    SCOPE.with(|s| s.borrow_mut().depth += 1);
    Joined(true)
}

impl Drop for Joined {
    fn drop(&mut self) {
        if !self.0 {
            return;
        }
        let views = SCOPE.with(|s| {
            let mut s = s.borrow_mut();
            s.depth -= 1;
            if s.depth == 0 {
                std::mem::take(&mut s.pending)
            } else {
                Vec::new()
            }
        });
        tell(&views);
    }
}

/// A view this thread just made: `true` if it is told later (a scope is
/// open), `false` to tell it now.
pub(super) fn view_made(at: usize, len: usize, section: usize, offset: u64) -> bool {
    SCOPE.with(|s| {
        let mut s = s.borrow_mut();
        if s.depth == 0 {
            return false;
        }
        s.pending.push((at, len, section, offset));
        true
    })
}

/// Tells the views this thread deferred, before a notice that must follow
/// them (something taken away).
pub(super) fn flush() {
    let views = SCOPE.with(|s| std::mem::take(&mut s.borrow_mut().pending));
    tell(&views);
}

fn tell(views: &[View]) {
    if views.is_empty() {
        return;
    }
    let runs = runs(views);
    STATS[0].fetch_add(views.len() as u64, Relaxed);
    STATS[1].fetch_add(runs.len() as u64, Relaxed);
    super::told_gpu(|| {
        for (at, len, members) in runs {
            victory_gpu::title_memory_remapped(at, len);
            for &(base, bytes, section, offset) in &views[members] {
                victory_gpu::title_memory_view(base, bytes, section, offset);
            }
        }
    });
}

/// The runs of `views` (in order made) whose addresses follow one another:
/// each its start, bytes and the views in it.
fn runs(views: &[View]) -> Vec<(usize, usize, std::ops::Range<usize>)> {
    let mut out: Vec<(usize, usize, std::ops::Range<usize>)> = Vec::new();
    for (i, &(at, len, _, _)) in views.iter().enumerate() {
        match out.last_mut() {
            Some((start, bytes, members)) if *start + *bytes == at => {
                *bytes += len;
                members.end = i + 1;
            }
            _ => out.push((at, len, i..i + 1)),
        }
    }
    out
}

/// The part of the remap line for this switch, the counts taken.
pub(super) fn line(secs: f64) -> String {
    let [views, ranges] = STATS.each_ref().map(|n| n.swap(0, Relaxed));
    format!(
        "views told joined (VICTORY_REMAP_TELL_JOINED): {:.0} in {:.0} notices",
        views as f64 / secs,
        ranges as f64 / secs
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: usize = 64 << 10;

    /// Views that follow one another join; a gap, or a view made before an
    /// earlier address, starts a run of its own.
    #[test]
    fn views_that_follow_one_another_join() {
        let v = [
            (10 * P, P, 1, 0),
            (11 * P, 2 * P, 2, 0),
            (13 * P, P, 1, 7),
            (20 * P, P, 1, 1),
            (5 * P, P, 3, 0),
            (6 * P, P, 3, 1),
        ];
        assert_eq!(
            runs(&v),
            vec![
                (10 * P, 4 * P, 0..3),
                (20 * P, P, 3..4),
                (5 * P, 2 * P, 4..6)
            ]
        );
        assert!(runs(&[]).is_empty());
    }

    /// Outside a scope a view is told at once; inside it waits for the
    /// outermost scope's end; nested scopes tell nothing early.
    #[test]
    fn views_wait_for_the_outermost_scope() {
        assert!(!view_made(P, P, 1, 0));
        SCOPE.with(|s| s.borrow_mut().depth += 2);
        assert!(view_made(P, P, 1, 0));
        assert!(view_made(2 * P, P, 1, 1));
        SCOPE.with(|s| {
            let mut s = s.borrow_mut();
            assert_eq!(s.pending.len(), 2);
            s.depth -= 2;
            s.pending.clear();
        });
        assert!(!view_made(P, P, 1, 0));
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_REMAP_TELL_JOINED", "1", on, false, true);
    }
}
