//! (`VICTORY_TABLE_NAMED_READY`) A ready hit does nothing for the slots its note covers. That
//! is what a make records for them in the same list while its count of changes stands: a
//! second make of the same slots adds no write step or range, state, transition, twin,
//! copy-back or change.

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::core::Interface;

use victory_shader::ResourceType;

use crate::descriptor::View;
use crate::descriptor::host::view_cache::tests::TitleBuffer;
use crate::draw::readable_with;
use crate::host::HostList;
use crate::object::{S_OK, This, guid};
use crate::table_uav_ready::buffer_tests::{buffer_at, recorded, title_memory, uav};

/// A 64x64 title texture of format `format` with resource flags `flags` at `address`.
fn texture_at(address: u64, format: u32, flags: u32) -> This {
    let words: [u32; 14] = [
        3,
        0,
        0,
        0,
        64,
        0,
        64,
        1 | 1 << 16,
        format,
        1,
        0,
        0,
        flags,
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

/// Makes `slots` in `list` twice; whether the list's count stood between, and both records.
fn made_twice(
    list: &HostList,
    slots: &[(ResourceType, &View)],
) -> (
    bool,
    crate::table_uav_ready::buffer_tests::Recorded,
    crate::table_uav_ready::buffer_tests::Recorded,
) {
    for (kind, view) in slots {
        readable_with(list, *kind, view, None);
    }
    let first = recorded(list);
    for (kind, view) in slots {
        readable_with(list, *kind, view, None);
    }
    let again = recorded(list);
    (first.1.3 == again.1.3, first, again)
}

#[test]
fn a_covered_hit_records_what_a_make_records() {
    let Some(host) = crate::host::host() else {
        return; // no host GPU here
    };
    const RGBA8: u32 = 28;
    const D32: u32 = 40;
    const UNORDERED: u32 = 4;
    const DEPTH: u32 = 2;
    let plain = texture_at(title_memory(), RGBA8, 0);
    let written = texture_at(title_memory(), RGBA8, UNORDERED);
    let depth = texture_at(title_memory(), D32, DEPTH | UNORDERED);
    let buffer = buffer_at(title_memory());
    let placed = TitleBuffer::new(0x7cb0_6700);
    let placed_view = placed.view().0;
    let (p, w, d, b) = (
        plain as usize,
        written as usize,
        depth as usize,
        buffer as usize,
    );
    // Raw (R32_TYPELESS), buffer, default mapping, its elements, raw.
    let buffer_read = View::Shader(b, Some([39, 1, 0x1688, 0, 0, 0, (1 << 16) / 4, 0, 1, 0]));

    let (srv, uav_kind) = (ResourceType::Srv, ResourceType::Uav);
    let reads = [
        (srv, View::Shader(p, None)),
        (srv, View::Shader(w, None)),
        (srv, View::Shader(d, None)),
        (srv, buffer_read.clone()),
        (srv, placed_view.clone()),
    ];
    // Each case: what the list did before (shaders writing the textures and the buffer), then
    // the table's read slots.
    let cases: [(&str, Vec<(ResourceType, View)>, Vec<usize>); 4] = [
        ("reads only", vec![], vec![0, 3, 4]),
        (
            "a texture written before",
            vec![(uav_kind, View::Unordered(w, 0, None))],
            vec![0, 1],
        ),
        (
            "a depth texture written through its twin",
            vec![(uav_kind, View::Unordered(d, 0, None))],
            vec![2, 0],
        ),
        (
            "the buffer written before",
            vec![(
                uav_kind,
                View::Unordered(b, 0, Some(uav(39, 0, (1 << 16) / 4, 0, true))),
            )],
            vec![3, 4, 0, 1, 2],
        ),
    ];
    let mut stood = 0;
    for (name, before, table) in cases {
        let list = host.new_list().unwrap();
        for (kind, view) in &before {
            readable_with(&list, *kind, view, None);
        }
        let slots: Vec<(ResourceType, &View)> =
            table.iter().map(|&i| (reads[i].0, &reads[i].1)).collect();
        let (same, first, again) = made_twice(&list, &slots);
        assert!(!first.1.0.is_empty(), "{name}: the make recorded texture states");
        if same {
            stood += 1;
            assert_eq!(first.0, again.0, "{name}: write steps and ranges");
            assert_eq!(
                first.1, again.1,
                "{name}: states, twins, copy-backs, changes"
            );
            assert_eq!(first.2, again.2, "{name}: transitions");
        }
        list.close();
        list.reset();
    }
    assert_eq!(
        stood, 4,
        "every case's count stood, so a hit would be taken in each"
    );
    for t in [plain, written, depth, buffer] {
        crate::resource::test_release_texture(t);
    }
}
