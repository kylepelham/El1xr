//! (El1xr #425, scout r23 #11 after trustno1 #3931) `VICTORY_HEAP_PASS_UNSENT=1` (live, off by
//! default): while the list that ran this frame's heap buffer pass (`draw.rs` `heap_buffers`) has
//! not been submitted, a list that reads the heap runs the pass too.
//!
//! The pass runs once a frame, in whichever list reads the heap first as it is recorded. Lists
//! are not always submitted in the order they were recorded (lists recorded on other threads,
//! late flights): a list submitted before the pass's own list reads the slots as the last pass
//! left them, one frame stale (pop-in, texture flicker). The pass looks only at slots written
//! since its last run, so a second run in a frame costs what changed in between.
//!
//! The line counts, per frame, lists submitted before that frame's pass list (whether the switch
//! is on or not: the case in play) and extra passes the switch ran.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_HEAP_PASS_UNSENT");

#[derive(Default)]
struct Order {
    /// The frame of the last pass, the list that ran it first, and whether it was submitted.
    frame: u64,
    owner: usize,
    sent: bool,
    /// The frame each list last read the heap in.
    uses: HashMap<usize, u64>,
}

static ORDER: Mutex<Option<Order>> = Mutex::new(None);
/// Lists submitted before their frame's pass list; extra passes run.
static COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Whether a list reading the heap in `frame`, after the pass already ran in it, runs it again.
fn again(on: bool, order: &Order, frame: u64) -> bool {
    on && order.frame == frame && !order.sent
}

fn with<R>(f: impl FnOnce(&mut Order) -> R) -> R {
    let mut order = ORDER.lock().unwrap_or_else(|e| e.into_inner());
    f(order.get_or_insert_with(Order::default))
}

/// List `list` reads the heap in `frame`; whether it runs the pass although it ran this frame.
pub(crate) fn reads(list: usize, frame: u64, ran_this_frame: bool) -> bool {
    let on = on();
    with(|o| {
        if o.uses.len() > 4096 {
            o.uses.clear();
        }
        o.uses.insert(list, frame);
        ran_this_frame && again(on, o, frame)
    })
}

/// List `list` ran the pass in `frame`.
pub(crate) fn ran(list: usize, frame: u64) {
    with(|o| {
        if o.frame != frame {
            *o = Order { frame, owner: list, sent: false, uses: std::mem::take(&mut o.uses) };
        } else {
            COUNTS[1].fetch_add(1, Relaxed);
        }
    });
}

/// Lists `lists` are submitted, in this order.
pub(crate) fn submitted(lists: impl Iterator<Item = usize>) {
    let mut order = ORDER.lock().unwrap_or_else(|e| e.into_inner());
    let Some(o) = order.as_mut() else {
        return;
    };
    for list in lists {
        if list == o.owner {
            o.sent = true;
        } else if !o.sent && o.uses.get(&list) == Some(&o.frame) {
            COUNTS[0].fetch_add(1, Relaxed);
        }
    }
}

/// Logs the counts on the frame-meter cadence, and starts them over.
pub(crate) fn log(frames: f64) {
    if frames <= 0.0 {
        return;
    }
    let [early, again] = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    if early + again > 0 {
        tracing::info!(
            "heap buffer pass order (VICTORY_HEAP_PASS_UNSENT={}), per frame: lists submitted before their frame's pass list {:.2}, extra passes {:.2}",
            u8::from(on()),
            early as f64 / frames,
            again as f64 / frames
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lists A (ran the pass) and B (read the heap after it, same frame): B submitted before A
    /// is counted; with the switch on B runs the pass again while A is unsent, and not once A
    /// was submitted or in another frame.
    #[test]
    fn a_list_sent_before_the_pass_list_runs_the_pass() {
        let mut o = Order { frame: 9, owner: 0xA, sent: false, uses: HashMap::new() };
        assert!(again(true, &o, 9));
        assert!(!again(false, &o, 9), "off: once a frame, as before");
        assert!(!again(true, &o, 10), "another frame: the pass runs anyway");
        o.sent = true;
        assert!(!again(true, &o, 9), "the pass list was submitted");
    }

    #[test]
    fn early_submissions_are_counted() {
        let before = COUNTS[0].load(Relaxed);
        ran(0xA1, 77);
        assert!(!reads(0xA1, 77, false));
        reads(0xB1, 77, true);
        submitted([0xB1usize, 0xA1].into_iter());
        assert!(COUNTS[0].load(Relaxed) > before, "B went first");
    }
}
