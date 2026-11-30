//! (heappass, #481) `VICTORY_HEAP_PASS_THREADS=N` (Live, 0 by default: off): the heap-buffers
//! pass (`draw::State::heap_buffers`) makes its slots' buffer views on N threads (the pass's
//! own among them) before it takes them in, in slot order, as before.
//!
//! At the dock the pass makes 14-15k views a pass on one title thread, 37-58 ms (heappass
//! r1: `taken in` 25-30 ms of it). lowend-guide `e0babd9a` made them on 4 threads (41 -> 29 ms
//! a pass, with the host heap's `made` lock striped, `b7dd95f0`).
//!
//! A slot's make touches only that slot (its `made` entry, host slot, kept copy and set
//! membership) unless the view is a placed texture view: only that kind makes other slots'
//! views stale (`note_buffer_into` returns them and the make nulls them), so its order against
//! other slots matters. Such a slot, and a texture view of an object (it queues the texture),
//! is not made on a thread ([`HostHeap::heap_buffer_alone`]): the pass makes it on its own
//! thread at its place in the order, after every slot made beside it. That order is the
//! serial one for every pair that does not commute, so the end state is the serial pass's
//! (test below). The title writing a slot while the pass runs is the same race as before.
//!
//! What the made slots' looks found (kept copies, orphans, forgets, the stride table) is then
//! taken in on the pass's thread in slot order, as the serial pass does.
//! `VICTORY_HEAP_SLOT_SAME` and `VICTORY_HEAP_PASS_SPLIT` keep the serial makes.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::{HostHeap, View};

static THREADS: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_HEAP_PASS_THREADS", |v| {
        v.and_then(|v| v.trim().parse().ok()).unwrap_or(0)
    });

/// Passes over fewer slots make their views on the pass's thread.
const LEAST: usize = 1024;
/// The most threads used.
const MOST: usize = 16;

/// Threads (the pass's among them) a pass over `slots` slots makes its views on; 1: serial.
pub(crate) fn threads_for(slots: usize) -> usize {
    threads(THREADS.get(), slots)
}

fn threads(setting: u64, slots: usize) -> usize {
    if slots < LEAST || setting < 2 {
        return 1;
    }
    (setting as usize).min(MOST)
}

/// A view a pass's slot may make beside the others: no view, or a buffer view that is not a
/// placed texture's (those make other slots stale).
fn alone(view: Option<&View>) -> bool {
    match view {
        None => true,
        Some(View::Placed(false, resource, _)) => resource[0] == 1,
        Some(view) => view.is_buffer(),
    }
}

impl HostHeap {
    /// Whether title slot `index`, holding the record at `handle`, may be made beside the
    /// pass's other slots ([`alone`]).
    pub(crate) fn heap_buffer_alone(&self, handle: u64) -> bool {
        let [tag, i, generation] = super::super::record_at(handle);
        tag != super::super::VIEW_TAG || alone(super::super::view_at(i, generation).as_ref())
    }
}

/// The pass's makes, `make(slot)` for each of `slots` that `alone(slot)` says may be made on a
/// thread, on `threads` threads; the results in slot order (`None`: left to the pass's thread).
pub(crate) fn make<T: Send>(
    slots: &[u32],
    threads: usize,
    alone: impl Fn(u32) -> bool + Sync,
    make: impl Fn(u32) -> T + Sync,
) -> Vec<Option<T>> {
    let began = std::time::Instant::now();
    let made = crate::heap_pass_split::pre_look(slots, threads, |slot| alone(slot).then(|| make(slot)));
    let beside = made.iter().filter(|m| m.is_some()).count() as u64;
    COUNTS[0].fetch_add(1, Relaxed);
    COUNTS[1].fetch_add(beside, Relaxed);
    COUNTS[2].fetch_add(slots.len() as u64 - beside, Relaxed);
    COUNTS[3].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
    made
}

/// Since the last line: passes made on threads; slots made beside; slots left to the pass's
/// thread; microseconds of the makes beside.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Every 5 s from a pass that made its views on threads.
pub(crate) fn line(threads: usize) {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    match *last {
        Some(at) if now.duration_since(at) < std::time::Duration::from_secs(5) => return,
        _ => *last = Some(now),
    }
    drop(last);
    let [passes, beside, left, us] = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    let per = |n: u64| n as f64 / passes.max(1) as f64;
    tracing::info!(
        "heap buffers pass on threads (VICTORY_HEAP_PASS_THREADS={threads}): per pass {:.0} slots made beside \
         in {:.1} ms, {:.0} left to the pass's thread; {passes} passes",
        per(beside),
        per(us) / 1000.0,
        per(left),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    #[test]
    fn the_switch_is_live_and_off_by_default() {
        victory_core::settings::check_live(
            "VICTORY_HEAP_PASS_THREADS",
            "4",
            threads_for_many,
            1,
            4,
        );
        assert_eq!(threads(0, 100_000), 1);
        assert_eq!(threads(1, 100_000), 1);
        assert_eq!(threads(4, LEAST - 1), 1);
        assert_eq!(threads(64, LEAST), MOST);
    }

    fn threads_for_many() -> usize {
        threads_for(100_000)
    }

    #[test]
    fn placed_texture_and_texture_object_views_are_not_made_beside() {
        let buffer = [1, 0, 0, 0, 256, 0, 1, 0x1_0001, 0, 1, 0, 1, 0, 0];
        let mut texture = buffer;
        texture[0] = 3;
        assert!(alone(None));
        assert!(alone(Some(&View::Placed(false, buffer, [0; 16]))));
        assert!(!alone(Some(&View::Placed(false, texture, [0; 16]))));
    }

    #[test]
    fn a_record_of_no_view_is_made_beside() {
        let Some(heap) = HostHeap::new(false, 4) else {
            return; // no host GPU
        };
        let record = [0u32; 4];
        assert!(heap.heap_buffer_alone(record.as_ptr() as u64));
    }

    /// A model heap: per slot what it shows and whether that is a placed texture view. A
    /// placed texture slot's make (`stales`) nulls the slots it names that show a placed
    /// texture view (`placed.note` finds only those; a slot's own make takes it out of the
    /// spans, `placed.forget`), as `note_buffer_into` and `unmake` do. Every make is under
    /// one lock, as `made` is.
    struct Model {
        shows: Mutex<BTreeMap<u32, (u32, bool)>>,
        log: Mutex<Vec<u32>>,
    }

    impl Model {
        /// Before the pass: every fifth slot shows a placed texture view (written since
        /// with a buffer view), every fifth from 2 a buffer view.
        fn new() -> Self {
            let shows = (0..5100u32)
                .filter_map(|s| match s % 5 {
                    0 => Some((s, (1, true))),
                    2 => Some((s, (2, false))),
                    _ => None,
                })
                .collect();
            Self { shows: Mutex::new(shows), log: Mutex::default() }
        }

        fn stales(slot: u32) -> Option<Vec<u32>> {
            (slot % 7 == 3).then(|| vec![slot + 1, slot + 5, slot + 8, slot.wrapping_sub(5)])
        }

        fn make(&self, slot: u32) -> u32 {
            let mut shows = self.shows.lock().unwrap();
            let stales = Self::stales(slot);
            for &stale in stales.iter().flatten() {
                if shows.get(&stale).is_some_and(|&(_, placed)| placed) {
                    shows.remove(&stale);
                }
            }
            shows.insert(slot, (slot * 10 + 1, stales.is_some()));
            self.log.lock().unwrap().push(slot);
            slot * 10 + 1
        }
    }

    /// The pass as `heap_buffers` runs it: the makes beside first, then in slot order each
    /// slot taken in, those left made at their place.
    fn pass(model: &Model, slots: &[u32], threads: usize) -> Vec<(u32, u32)> {
        let made = if threads > 1 {
            make(slots, threads, |s| Model::stales(s).is_none(), |s| model.make(s))
        } else {
            Vec::new()
        };
        let mut made = made.into_iter();
        let mut taken = Vec::new();
        for &slot in slots {
            let look = match made.next().flatten() {
                Some(look) => look,
                None => model.make(slot),
            };
            taken.push((slot, look));
        }
        taken
    }

    /// Made beside or not, a pass leaves every slot showing what the serial pass leaves, and
    /// takes the same looks in the same order; the slots that make others stale are made in
    /// the serial order.
    #[test]
    fn the_end_state_is_the_serial_passs() {
        let slots: Vec<u32> = (0..2500u32).map(|n| n * 3 % 5003).collect();
        let serial = Model::new();
        let taken = pass(&serial, &slots, 1);
        let stale_order = |m: &Model| -> Vec<u32> {
            let log = m.log.lock().unwrap();
            log.iter().copied().filter(|&s| Model::stales(s).is_some()).collect()
        };
        for threads in [2, 4, 8] {
            let model = Model::new();
            assert_eq!(pass(&model, &slots, threads), taken, "{threads}");
            assert_eq!(*model.shows.lock().unwrap(), *serial.shows.lock().unwrap(), "{threads}");
            assert_eq!(stale_order(&model), stale_order(&serial), "{threads}");
        }
        // Placed texture views were nulled by the stale-making slots.
        let shows = serial.shows.lock().unwrap();
        assert!((0..5100u32).any(|s| s % 5 == 0 && !shows.contains_key(&s)));
    }
}
