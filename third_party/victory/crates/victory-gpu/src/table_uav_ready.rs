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
//! changed (`shadow::view_epoch`): the note keeps both counts, and the copies weakly. A slot
//! written through a resource's view (`View::Unordered`) also sets the resource's state, and
//! one of a texture is no buffer: a table with either stays unready, as before.

use std::sync::{Arc, Weak};

use victory_core::settings::Live;

use crate::descriptor::View;
use crate::descriptor::host::BufferCopy;
use crate::shadow::Shadow;

pub(crate) fn on() -> bool {
    static ON: Live = Live::flag("VICTORY_UAV_TABLE_READY");
    ON.get_bool()
}

/// The copy a written slot's view `view` reads, if the slot can be noted again on a hit.
pub(crate) fn eligible(view: &View) -> Option<BufferCopy> {
    if !matches!(view, View::Placed(true, ..)) {
        return None;
    }
    crate::descriptor::host::buffer_copy(view)
}

/// A table's written slots: the copies' counts they were found at, and each copy and range.
pub(crate) struct Notes {
    at: (u64, u64),
    writes: Vec<(Weak<Shadow>, u64, u64)>,
}

impl Notes {
    pub(crate) fn new() -> Self {
        Notes {
            at: counts(),
            writes: Vec::new(),
        }
    }

    pub(crate) fn push(&mut self, (shadow, address, len): &BufferCopy) {
        self.writes.push((Arc::downgrade(shadow), *address, *len));
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.writes.is_empty()
    }

    /// The copies to note written again, while what found them stands.
    pub(crate) fn stands(&self) -> Option<Vec<BufferCopy>> {
        if self.at != counts() {
            return None;
        }
        self.writes
            .iter()
            .map(|(w, a, n)| Some((w.upgrade()?, *a, *n)))
            .collect()
    }
}

fn counts() -> (u64, u64) {
    (crate::shadow::shape(), crate::shadow::view_epoch())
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
        let copy = eligible(&written).expect("a written buffer view");
        let mut notes = Notes::new();
        notes.push(&copy);
        let again = notes.stands().expect("nothing moved");
        assert!(Arc::ptr_eq(&again[0].0, &copy.0) && (again[0].1, again[0].2) == (copy.1, copy.2));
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
        let mut notes = Notes::new();
        notes.push(&eligible(&written).unwrap());
        for (shadow, address, len) in notes.stands().unwrap() {
            crate::draw::buffer_ready(&hit, ResourceType::Uav, &shadow, address, len, false);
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
        victory_core::settings::check_live("VICTORY_UAV_TABLE_READY", "1", on, false, true);
    }
}
