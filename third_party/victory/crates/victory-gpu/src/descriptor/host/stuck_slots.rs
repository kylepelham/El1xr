//! (popin, #55) `VICTORY_STUCK_SLOT_LOG=1` (live): a texture slot picked by
//! index that is due more than [`STUCK_FRAMES`] frames after its write is
//! named once per write, with what the queue did with it: line
//! `stuck texture slot:` (its view: format, size, levels, the memory mapped
//! of it now; how often it was looked at; the last [`HISTORY`] events).
//!
//! Part AB: the queue line's "oldest written" was 1082 frames once in
//! `06_b0` and 618 once in `09_b0b`, 1-12 frames in the lines around them.
//! That figure is the oldest *due* slot: a slot looked at with nothing to
//! upload (its memory unmapped, or no more of it mapped than at its last
//! upload) is put off 1, 2, 4, ... frames up to about four seconds, so it
//! shows only in the lines it happens to be due in. The log cannot say
//! which slot it was or which of the two it waited for.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Frames after its write past which a due slot is named.
pub(crate) const STUCK_FRAMES: u64 = 120;
/// Events kept per slot.
const HISTORY: usize = 8;
/// Slots named per pass at most.
const PER_PASS: usize = 4;
/// Slots named per run at most.
const MOST: u64 = 256;
/// Slots whose events are kept at most (past it they start over).
const MOST_SLOTS: usize = 1 << 15;

pub(crate) fn on() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_STUCK_SLOT_LOG");
    ON.get_bool()
}

/// What the queue did with a slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    /// A view was written into it.
    Written,
    /// Memory under its texture was mapped, unmapped or written.
    Changed,
    /// Looked at, nothing to upload: its memory not mapped (`looks` in a
    /// row), put off until `due`.
    Away { looks: u8, due: u64 },
    /// Looked at, no more of its memory mapped than the `mapped` bytes of
    /// its last upload, put off until `due`.
    NoMore { mapped: u64, due: u64 },
    /// Uploaded with `mapped` bytes of its memory there, not all of it.
    Partly { mapped: u64 },
    /// The card had no room for its host copy: held until `due`.
    Held { due: u64 },
}

/// Per queue: each slot's last events, with their frames, and the writes
/// already named.
#[derive(Default)]
pub(crate) struct History {
    events: HashMap<u32, VecDeque<(u64, Event)>>,
    named: HashMap<u32, u64>,
}

impl History {
    /// Keeps `event` of slot `index` (callers ask [`on`] first).
    pub(crate) fn note(&mut self, index: u32, frame: u64, event: Event) {
        if self.events.len() >= MOST_SLOTS && !self.events.contains_key(&index) {
            self.events.clear();
        }
        let list = self.events.entry(index).or_default();
        if list.len() == HISTORY {
            list.pop_front();
        }
        list.push_back((frame, event));
    }

    /// Slot `index` left the queue (uploaded, or its view went).
    pub(crate) fn out(&mut self, index: u32) {
        if !self.events.is_empty() {
            self.events.remove(&index);
        }
        if !self.named.is_empty() {
            self.named.remove(&index);
        }
    }

    /// Of `due` (slot, its write, the frame it was written in, its looks and
    /// mapped bytes), the ones to name at `frame`, each once per write.
    pub(crate) fn stuck(
        &mut self,
        frame: u64,
        due: impl Iterator<Item = (u32, u64, u64, u8, u64)>,
    ) -> Vec<Stuck> {
        let mut out = Vec::new();
        for (index, write, written, looks, mapped) in due {
            if out.len() == PER_PASS || NAMED.load(Relaxed) >= MOST {
                break;
            }
            let age = frame.saturating_sub(written);
            if age <= STUCK_FRAMES || self.named.get(&index) == Some(&write) {
                continue;
            }
            self.named.insert(index, write);
            NAMED.fetch_add(1, Relaxed);
            out.push(Stuck {
                index,
                age,
                looks,
                mapped,
                events: self
                    .events
                    .get(&index)
                    .map(|l| l.iter().copied().collect())
                    .unwrap_or_default(),
            });
        }
        out
    }
}

static NAMED: AtomicU64 = AtomicU64::new(0);

/// A slot to name.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Stuck {
    pub(crate) index: u32,
    pub(crate) age: u64,
    pub(crate) looks: u8,
    pub(crate) mapped: u64,
    pub(crate) events: Vec<(u64, Event)>,
}

impl Stuck {
    /// The line, with what the pass found of its view (`view`).
    pub(crate) fn log(&self, frame: u64, view: &str) {
        let events: Vec<String> = self
            .events
            .iter()
            .map(|(f, e)| format!("{f}:{e:?}"))
            .collect();
        tracing::info!(
            frame,
            slot = self.index,
            frames_since_write = self.age,
            looks = self.looks,
            mapped_at_last_upload = self.mapped,
            view,
            events = %events.join(" "),
            "stuck texture slot: due long after its write (VICTORY_STUCK_SLOT_LOG)"
        );
    }
}

/// What the pass finds of slot `index`'s view in `heap` now
/// ([`super::view_ages::text`]) and, for a placed view, how much of the
/// memory its levels take is mapped.
pub(crate) fn describe(heap: &crate::descriptor::Heap, index: u32) -> String {
    let view = heap.handle(index).and_then(crate::descriptor::view);
    let text = super::view_ages::text(view.as_ref());
    match view {
        Some(crate::descriptor::View::Placed(_, resource, desc)) => {
            let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
            let len = crate::resource::placed_bytes_from(&resource, crate::resource::first_mip(&desc))
                .unwrap_or(1);
            let mapped = crate::texture::mapped_bytes(address as *const u8, len as usize);
            format!("{text}, {mapped} of {len} bytes mapped")
        }
        _ => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_live_and_off_by_default() {
        victory_core::settings::check_live("VICTORY_STUCK_SLOT_LOG", "1", on, false, true);
    }

    /// A slot whose memory never maps, as the queue sees it: written, looked
    /// at with nothing there, put off 1, 2, 4, ... frames. Named once its
    /// write is 120 frames old, with its events, and once per write.
    #[test]
    fn a_slot_put_off_past_120_frames_is_named_once_with_its_events() {
        let mut h = History::default();
        h.note(7, 100, Event::Written);
        let mut frame = 101;
        for looks in 0..10u8 {
            let due = frame + (1u64 << looks).min(64);
            h.note(
                7,
                frame,
                Event::Away {
                    looks: looks + 1,
                    due,
                },
            );
            frame = due;
        }
        assert!(
            h.stuck(200, [(7, 1, 100, 10, 0)].into_iter()).is_empty(),
            "100 frames: not yet"
        );
        let named = h.stuck(frame, [(7, 1, 100, 10, 0)].into_iter());
        assert_eq!(named.len(), 1);
        assert_eq!(named[0].index, 7);
        assert_eq!(named[0].age, frame - 100);
        assert_eq!(named[0].events.len(), HISTORY);
        assert!(matches!(
            named[0].events.last(),
            Some((_, Event::Away { looks: 10, .. }))
        ));
        assert!(
            h.stuck(frame + 50, [(7, 1, 100, 10, 0)].into_iter())
                .is_empty(),
            "named once"
        );
        // Written again and stuck again: named again.
        assert_eq!(
            h.stuck(frame + 300, [(7, 2, frame, 0, 0)].into_iter())
                .len(),
            1
        );
        // Out of the queue: its events go.
        h.out(7);
        assert!(h.events.is_empty() && h.named.is_empty());
    }

    #[test]
    fn a_pass_names_a_few_and_events_are_bounded() {
        let mut h = History::default();
        for i in 0..20 {
            h.note(i, 1, Event::Written);
            h.note(i, 2, Event::Partly { mapped: 4096 });
            h.note(
                i,
                3,
                Event::NoMore {
                    mapped: 4096,
                    due: 9,
                },
            );
        }
        let named = h.stuck(1000, (0..20).map(|i| (i, 1, 1, 3, 4096)));
        assert_eq!(named.len(), PER_PASS);
        assert_eq!(named[0].events[1], (2, Event::Partly { mapped: 4096 }));
    }
}
