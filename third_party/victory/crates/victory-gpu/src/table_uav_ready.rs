//! (cpuhot, #469; perfaudit round 7 item 3) `VICTORY_UAV_TABLE_READY=1` (live; off by
//! default): a table with a slot shaders write is remembered as ready like any other, when
//! every such slot is a buffer view placed in title memory; a bind that finds it ready notes
//! those writes again (`draw::buffer_ready`: the range's refresh, which the list's
//! `refreshed` set already holds, the live-watch note, and `Shadow::gpu_writes`), without the
//! view look-ups and makes. At the dock about 1.6-1.9k tables a frame were left unready for
//! "a slot shaders write", each next bind a full make.
//!
//! What a make notes for such a slot comes from the view (fixed while the table's contents
//! are, which its key holds) and the copy `buffer_copy` gives for it, which stands while the
//! copies' tables were not taken to write (`shadow::shape`) and no copy of a view's own bytes
//! changed (`shadow::view_epoch`): the note keeps both counts, and the copies weakly.
//!
//! (round 15) `VICTORY_UAV_TABLE_READY_BUFFERS=1` (live; off by default; turns the above on
//! too): slots written through a buffer resource's own view (`View::Unordered` of a resource
//! with buffer dimension) qualify as well: with textures' unordered views, what left the ~1.5k
//! tables a frame at the canal pier unready after round 14. A make does two things for such a slot
//! (`draw::readable_with`): the buffer part above, on the copy of the view's range if there is
//! one, and the resource part: `texture_written`, `twin_use` and `ensure_state(UNORDERED_ACCESS)`.
//! For a buffer the resource part records nothing: a buffer has no host copy (`hosted` gives
//! none), so no state, transition or barrier; no texture kind, so no copy-back; and no twin. A
//! hit therefore redoes the buffer part and only the resource part's diagnostics note, without
//! touching the resource (which, unlike a copy, the note cannot hold weakly). The tests compare
//! what a make and a hit record: write steps and ranges, states, transitions, twins, copy-backs
//! and the list's count of changes. A texture's unordered view still leaves a table unready.

use std::sync::{Arc, Weak};

use victory_core::settings::Live;

use crate::descriptor::View;
use crate::descriptor::host::BufferCopy;
use crate::host::HostList;
use crate::shadow::Shadow;

pub(crate) fn on() -> bool {
    ready_on() || buffers_on()
}

fn ready_on() -> bool {
    static ON: Live = Live::flag("VICTORY_UAV_TABLE_READY");
    ON.get_bool()
}

/// (`VICTORY_UAV_TABLE_READY_BUFFERS`) Buffer resources' own written views qualify too.
pub(crate) fn buffers_on() -> bool {
    static ON: Live = Live::flag("VICTORY_UAV_TABLE_READY_BUFFERS");
    ON.get_bool()
}

/// A written slot a hit notes again: the copy of the range the view reads, if any, and the
/// buffer resource whose own view it is (0: a view placed in memory).
pub(crate) struct Slot {
    copy: Option<BufferCopy>,
    resource: usize,
}

/// What a written slot's view `view` makes a hit note again, if the slot can be.
pub(crate) fn eligible(view: &View) -> Option<Slot> {
    eligible_with(view, buffers_on())
}

/// [`eligible`] with `VICTORY_UAV_TABLE_READY_BUFFERS` as `buffers` says.
fn eligible_with(view: &View, buffers: bool) -> Option<Slot> {
    match view {
        View::Placed(true, ..) => crate::descriptor::host::buffer_copy(view).map(|copy| Slot {
            copy: Some(copy),
            resource: 0,
        }),
        &View::Unordered(resource, _, _)
            if buffers && crate::resource::buffer_bytes(resource as crate::object::This).is_some() =>
        {
            Some(Slot {
                copy: crate::descriptor::host::buffer_copy(view),
                resource,
            })
        }
        _ => None,
    }
}

/// A slot's notes on a hit, in a make's order: what `draw::readable_with` records for it.
pub(crate) fn again(list: &HostList, slot: &Slot, memo: bool) {
    if let Some((shadow, address, len)) = &slot.copy {
        crate::draw::buffer_ready(list, victory_shader::ResourceType::Uav, shadow, *address, *len, memo);
    }
    // The resource part: for a buffer, the diagnostics note alone (see the module's notes).
    #[cfg(feature = "diagnostics")]
    if slot.resource != 0 {
        crate::capture::note_written(std::ptr::from_ref(list) as usize, slot.resource as crate::object::This);
    }
}

/// A table's written slots: the copies' counts they were found at, and each slot's copy
/// (range) and resource.
pub(crate) struct Notes {
    at: (u64, u64),
    writes: Vec<(Option<(Weak<Shadow>, u64, u64)>, usize)>,
}

impl Notes {
    pub(crate) fn new() -> Self {
        Notes {
            at: counts(),
            writes: Vec::new(),
        }
    }

    pub(crate) fn push(&mut self, slot: Slot) {
        let copy = slot.copy.map(|(shadow, address, len)| (Arc::downgrade(&shadow), address, len));
        self.writes.push((copy, slot.resource));
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.writes.is_empty()
    }

    /// The slots to note written again, while what found their copies stands.
    pub(crate) fn stands(&self) -> Option<Vec<Slot>> {
        let slots = self.slots();
        crate::table_unready::uav_notes(slots.is_none());
        slots
    }

    fn slots(&self) -> Option<Vec<Slot>> {
        if self.at != counts() {
            return None;
        }
        self.writes
            .iter()
            .map(|(copy, resource)| {
                let copy = match copy {
                    Some((w, a, n)) => Some((w.upgrade()?, *a, *n)),
                    None => None,
                };
                Some(Slot {
                    copy,
                    resource: *resource,
                })
            })
            .collect()
    }
}

fn counts() -> (u64, u64) {
    (crate::shadow::shape(), crate::shadow::view_epoch())
}

/// Notes `take` gives and their slots, taken again while tests on other threads move the
/// copies' counts between the take and the look.
#[cfg(test)]
pub(crate) fn standing(take: impl Fn() -> Notes) -> (Notes, Vec<Slot>) {
    for _ in 0..1000 {
        let notes = take();
        if let Some(slots) = notes.stands() {
            return (notes, slots);
        }
        std::thread::yield_now();
    }
    panic!("the copies' counts never stood");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_stand_until_the_copies_move_or_go() {
        use crate::descriptor::host::view_cache::tests::TitleBuffer;
        if crate::host::host().is_none() {
            return;
        }
        let title = TitleBuffer::new(0x7cb0_6400);
        let (view, _) = title.view();
        let View::Placed(_, resource, read_desc) = view else {
            unreachable!()
        };
        // The same memory written through a raw unordered buffer view (R32_TYPELESS, buffer,
        // its elements, raw; then its address).
        let mut desc = [0u32; 16];
        (desc[0], desc[1], desc[4], desc[8]) = (39, 1, (1 << 16) / 4, 1);
        (desc[10], desc[11]) = (read_desc[10], read_desc[11]);
        let written = View::Placed(true, resource, desc);
        assert!(
            eligible(&View::Placed(false, resource, read_desc)).is_none(),
            "a read view"
        );
        let slot = eligible(&written).expect("a written buffer view");
        let copy = slot.copy.clone().unwrap();
        let (notes, again) = standing(|| {
            let mut notes = Notes::new();
            notes.push(eligible(&written).unwrap());
            notes
        });
        let found = again[0].copy.as_ref().unwrap();
        assert!(Arc::ptr_eq(&found.0, &copy.0) && (found.1, found.2) == (copy.1, copy.2));
        crate::shadow::bump_view_epoch_for_test();
        assert!(notes.stands().is_none(), "the copies' tables moved");
    }

    /// A ready hit's notes of a written slot leave the list what a make leaves.
    #[test]
    fn a_hit_notes_what_a_make_notes() {
        use crate::descriptor::host::view_cache::tests::TitleBuffer;
        use victory_shader::ResourceType;
        let Some(host) = crate::host::host() else {
            return;
        };
        let title = TitleBuffer::new(0x7cb0_6500);
        let (view, _) = title.view();
        let View::Placed(_, resource, read_desc) = view else {
            unreachable!()
        };
        let mut desc = [0u32; 16];
        (desc[0], desc[1], desc[4], desc[8]) = (39, 1, (1 << 16) / 4, 1);
        (desc[10], desc[11]) = (read_desc[10], read_desc[11]);
        let written = View::Placed(true, resource, desc);
        let made = host.new_list().unwrap();
        crate::draw::readable_with(&made, ResourceType::Uav, &written, None);
        crate::draw::readable_with(&made, ResourceType::Uav, &written, None);
        let hit = host.new_list().unwrap();
        crate::draw::readable_with(&hit, ResourceType::Uav, &written, None);
        let (_, slots) = standing(|| {
            let mut notes = Notes::new();
            notes.push(eligible(&written).unwrap());
            notes
        });
        for slot in slots {
            again(&hit, &slot, false);
        }
        let (a, b) = (made.write_steps_for_test(), hit.write_steps_for_test());
        assert_eq!(a, b);
        assert!(a.0.iter().any(|s| s.0 == 1), "written ranges were noted");
        for l in [made, hit] {
            l.close();
            l.reset();
        }
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_UAV_TABLE_READY", "1", ready_on, false, true);
    }

    #[test]
    fn the_buffers_switch_is_live() {
        victory_core::settings::check_live("VICTORY_UAV_TABLE_READY_BUFFERS", "1", buffers_on, false, true);
    }
}

#[cfg(test)]
#[path = "table_uav_ready_tests.rs"]
pub(crate) mod buffer_tests;
