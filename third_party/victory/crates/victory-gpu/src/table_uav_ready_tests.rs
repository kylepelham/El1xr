//! (`VICTORY_UAV_TABLE_READY_BUFFERS`) What a ready hit notes for a table's written slots is
//! what a make records for them, from the same list state: write steps and ranges, texture
//! states, transitions (barriers), twins, copy-backs and the list's count of changes.

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::core::Interface;

use victory_shader::ResourceType;

use super::*;
use crate::descriptor::host::view_cache::tests::TitleBuffer;
use crate::draw::readable_with;
use crate::object::{S_OK, This, guid};

/// The title buffer's bytes: one write-watch granule.
const LEN: u64 = 1 << 16;
/// A resource description's flag: unordered access allowed.
const ALLOW_UNORDERED_ACCESS: u32 = 4;

/// Title memory of [`LEN`] bytes, 64 KiB aligned; leaked, as title memory outlives a test.
pub(crate) fn title_memory() -> u64 {
    let layout = std::alloc::Layout::from_size_align(LEN as usize, 1 << 16).unwrap();
    // SAFETY: a non-zero size.
    unsafe { std::alloc::alloc_zeroed(layout) as u64 }
}

/// A title buffer resource over [`LEN`] bytes at `address` (a buffer made at an address
/// registers its own copy table entry).
pub(crate) fn buffer_at(address: u64) -> This {
    // Buffer; alignment; width; height 1; depth 1 and one mip; no format; one sample; row
    // major; unordered access.
    let words: [u32; 14] = [
        1,
        0,
        0,
        0,
        LEN as u32,
        0,
        1,
        1 | 1 << 16,
        0,
        1,
        0,
        1,
        ALLOW_UNORDERED_ACCESS,
        0,
    ];
    let i = ID3D12Resource::IID;
    let iid = guid(i.data1, i.data2, i.data3, i.data4);
    let mut out = std::ptr::null();
    let made = crate::resource::create_at_address(
        std::ptr::null(),
        address,
        words.as_ptr().cast(),
        0,
        std::ptr::null(),
        &iid,
        &mut out,
    );
    assert_eq!(made, S_OK);
    out
}

/// An unordered buffer view's words: format, buffer, first element, elements, stride, raw.
pub(crate) fn uav(format: u32, first: u32, count: u32, stride: u32, raw: bool) -> [u32; 10] {
    [format, 1, first, 0, count, stride, 0, 0, u32::from(raw), 0]
}

/// What `list` recorded: write steps and ranges, states, twins, copy-backs, changes, and the
/// transitions recorded for it on this thread.
pub(crate) type Recorded = (
    (Vec<(u8, usize, usize)>, Vec<(usize, usize)>),
    (Vec<(usize, u32, u32)>, usize, usize, u64),
    Vec<(usize, u32, u32)>,
);

pub(crate) fn recorded(list: &HostList) -> Recorded {
    let at = std::ptr::from_ref(list) as usize;
    let barriers = crate::list::BARRIERS.with(|b| {
        b.borrow()
            .iter()
            .filter(|(l, ..)| *l == at)
            .map(|&(_, copy, from, to)| (copy, from, to))
            .collect()
    });
    (
        list.write_steps_for_test(),
        list.states_for_test(),
        barriers,
    )
}

/// A slot of each kind a buffer is written through, in tables of one and of several slots; a
/// list that already read the buffer and wrote and read a texture before each.
#[test]
fn a_hit_records_what_a_make_records() {
    let Some(host) = crate::host::host() else {
        return; // no host GPU here
    };
    let placed = TitleBuffer::new(0x7cb0_6600);
    let View::Placed(_, placed_resource, read_desc) = placed.view().0 else {
        unreachable!()
    };
    let mut placed_desc = [0u32; 16];
    placed_desc[..10].copy_from_slice(&uav(39, 0, (LEN / 4) as u32, 0, true));
    (placed_desc[10], placed_desc[11]) = (read_desc[10], read_desc[11]);
    let placed_uav = View::Placed(true, placed_resource, placed_desc);

    let buffer = buffer_at(title_memory());
    let r = buffer as usize;
    // Whole, raw (R32_TYPELESS); part of it (its own bytes' copy); structured; the
    // resource's own view without a description.
    let whole = View::Unordered(r, 0, Some(uav(39, 0, (LEN / 4) as u32, 0, true)));
    let part = View::Unordered(r, 0, Some(uav(39, 1024, 256, 0, true)));
    let structured = View::Unordered(r, 0, Some(uav(0, 16, 64, 16, false)));
    let own = View::Unordered(r, 0, None);
    // Raw (R32_TYPELESS), buffer, default mapping, its elements, raw.
    let read = View::Shader(r, Some([39, 1, 0x1688, 0, 0, 0, (LEN / 4) as u32, 0, 1, 0]));

    let texture = crate::resource::test_lazy_texture();
    let t = texture as usize;
    let prefix = |list: &HostList| {
        readable_with(list, ResourceType::Srv, &read, None);
        readable_with(list, ResourceType::Uav, &View::Unordered(t, 0, None), None);
        readable_with(list, ResourceType::Srv, &View::Shader(t, None), None);
    };
    let memo = crate::buffer_view_memo::on();

    let tables: [&[&View]; 5] = [
        &[&whole],
        &[&part],
        &[&structured, &own],
        &[&placed_uav, &whole, &part],
        &[&part, &part],
    ];
    for (i, table) in tables.iter().enumerate() {
        // The make; then the note a make takes once its copies are there (one that made
        // them sees its counts move and is taken again at the next bind).
        let made = host.new_list().unwrap();
        prefix(&made);
        for view in table.iter() {
            readable_with(&made, ResourceType::Uav, view, None);
        }
        for view in table.iter() {
            assert!(
                eligible_with(view, false).is_none() || matches!(view, View::Placed(..)),
                "table {i}: off"
            );
        }
        let (_, slots) = standing(|| {
            let mut notes = Notes::new();
            for view in table.iter() {
                notes.push(eligible_with(view, true).unwrap_or_else(|| panic!("table {i}: eligible")));
            }
            notes
        });
        let hit = host.new_list().unwrap();
        prefix(&hit);
        for slot in slots {
            again(&hit, &slot, memo);
        }
        let (a, b) = (recorded(&made), recorded(&hit));
        assert!(
            a.0.0.iter().any(|s| s.0 == 1),
            "table {i}: written ranges were noted"
        );
        assert!(
            !a.2.is_empty(),
            "table {i}: the prefix's transition was recorded"
        );
        assert_eq!(a.0, b.0, "table {i}: write steps and ranges");
        assert_eq!(a.1, b.1, "table {i}: states, twins, copy-backs, changes");
        assert_eq!(a.2, b.2, "table {i}: transitions");
        for l in [made, hit] {
            l.close();
            l.reset();
        }
    }

    // A texture's unordered view records a state, which a note could not redo: never eligible.
    let tex_uav = View::Unordered(t, 0, None);
    assert!(eligible_with(&tex_uav, true).is_none());
    let (with, without) = (host.new_list().unwrap(), host.new_list().unwrap());
    readable_with(&with, ResourceType::Uav, &tex_uav, None);
    assert_ne!(
        recorded(&with).1.0,
        recorded(&without).1.0,
        "the comparison sees a state"
    );
    for l in [with, without] {
        l.close();
        l.reset();
    }
    crate::resource::test_release_texture(texture);
    crate::resource::test_release_texture(buffer);
}

/// Notes of a resource's view stand while the copies do, and not once the buffer's copy goes.
#[test]
fn a_resource_views_notes_go_with_its_copy() {
    if crate::host::host().is_none() {
        return;
    }
    let buffer = buffer_at(title_memory());
    let whole = View::Unordered(
        buffer as usize,
        0,
        Some(uav(39, 0, (LEN / 4) as u32, 0, true)),
    );
    // Its copy made by a first look-up.
    assert!(crate::descriptor::host::buffer_copy(&whole).is_some());
    let (notes, _) = standing(|| {
        let mut notes = Notes::new();
        notes.push(eligible_with(&whole, true).unwrap());
        notes
    });
    crate::resource::test_release_texture(buffer);
    assert!(notes.stands().is_none(), "the buffer and its copy are gone");
}
