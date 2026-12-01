//! (`VICTORY_TABLE_CBV_APART=1`) A table's constant buffer read through a slot of its own,
//! and a table the code may reach otherwise kept (made afresh by the host as before).

use super::shader::{USER_TABLE_CBV, USER_TABLE_KEPT};
use super::{HostShader, RootType};
use crate::native::ResourceType;

/// The table (root parameter 1) holds a constant buffer at dword 0 and a raw UAV at dword 8;
/// the program stores dword 0 of the constant buffer into the UAV, or with `stray` into a
/// descriptor it loads at dword 16, which no used-resource entry names.
fn translate(apart: bool, stray: bool) -> HostShader {
    let mut body = vec![
        0xF420_0504,
        0xFA00_0000, // s_buffer_load_dword s20, s[8:11], 0
        0x7E02_0214, // v_mov_b32 v1, s20
    ];
    if stray {
        body.extend([
            0xF408_0602,
            0xFA00_0040, // s_load_dwordx4 s[24:27], s[4:5], 0x40
            0xE070_0000,
            0x8006_0100, // buffer_store_dword v1, off, s[24:27], 0
        ]);
    } else {
        body.extend([
            0xE070_0000,
            0x8004_0100, // buffer_store_dword v1, off, s[16:19], 0
        ]);
    }
    let mut program = super::descriptor_tests::native_of(&body, 4, 0);
    program.used[0].kind = ResourceType::Cbv;
    let was = super::lower::table_cbv_apart::FORCED.replace(Some(apart));
    let shader = super::descriptor_tests::translate(&program);
    super::lower::table_cbv_apart::FORCED.set(was);
    shader
}

fn asks(s: &HostShader) -> Vec<(RootType, u8, u32)> {
    s.user_data
        .iter()
        .map(|u| (u.root, u.slot, u.dword))
        .collect()
}

#[test]
fn a_tables_constant_buffer_is_read_through_a_slot_of_its_own() {
    let off = translate(false, false);
    assert!(
        !asks(&off)
            .iter()
            .any(|a| matches!(a.0, RootType::Other(USER_TABLE_CBV | USER_TABLE_KEPT)))
    );
    let on = translate(true, false);
    assert!(
        asks(&on).contains(&(RootType::Other(USER_TABLE_CBV), 1, 0)),
        "{:?}",
        asks(&on)
    );
    assert!(
        !asks(&on)
            .iter()
            .any(|a| a.0 == RootType::Other(USER_TABLE_KEPT)),
        "{:?}",
        asks(&on)
    );
    assert_ne!(on.dxil, off.dxil);
}

#[test]
fn a_table_the_code_reaches_where_no_entry_names_is_kept() {
    let kept = translate(true, true);
    assert!(
        asks(&kept).contains(&(RootType::Other(USER_TABLE_KEPT), 1, 0)),
        "{:?}",
        asks(&kept)
    );
    assert!(
        asks(&kept).contains(&(RootType::Other(USER_TABLE_CBV), 1, 0)),
        "{:?}",
        asks(&kept)
    );
}
