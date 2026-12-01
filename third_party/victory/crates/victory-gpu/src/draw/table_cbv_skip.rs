//! (cpuhot, #469) `VICTORY_TABLE_CBV_SKIP=1` (live; off by default; with
//! `VICTORY_TABLE_CBV_APART=1`): a table made afresh leaves its constant
//! buffers' slots null when the shader reads those constant buffers through
//! slots of their own (`table_cbv_apart`), instead of copying their bytes at
//! submission and making a constant buffer view for each.
//!
//! With the constant buffers apart, a table holding one is still made afresh
//! when it holds unordered views (`table_plan::cbvs_apart` keeps those
//! tables whole) or for other reasons (a slot past the host heap, half
//! views). The shader reads its constant buffers through the slots `bind`
//! makes for them and nothing through the table's base but what its entries
//! name (`USER_TABLE_KEPT` marks one that may, and then its table is not
//! [`TableGroup::cbv_read_apart`]), so their slots in the table are never
//! read.
//!
//! A slot is left null only if every entry naming it is a constant buffer,
//! and only while its view is one. Tables our own code reads views out of
//! (the ambient and HDR stand-ins, `State::ambient_tables`) are made whole.
//!
//! Ported from ReZOnGithub/VIctory-lap `474373b0` (`VICTORY_TABLE_CBV_SKIP`,
//! default on there from `eb8c24ae`; measured at the boat: frame -0.4 ms, the
//! submitting thread 1.1 ms a frame less).

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::table_plan::TableGroup;
use victory_core::settings::Live;
use victory_shader::emit::UserData;
use victory_shader::{ResourceType, RootType};

pub(crate) fn on() -> bool {
    static ON: Live = Live::flag("VICTORY_TABLE_CBV_SKIP");
    ON.get_bool()
}

thread_local! {
    /// The stage being bound has its tables made whole (our code reads views in them).
    static WHOLE: Cell<bool> = const { Cell::new(false) };
}

/// Before a stage's tables are made: whether they must be made whole.
pub(super) fn set_whole(whole: bool) {
    WHOLE.set(whole);
}

/// Whether `group`'s constant buffer slots are left out of a table made afresh now.
pub(super) fn skips(group: &TableGroup) -> bool {
    group.cbv_read_apart && !WHOLE.get() && on()
}

/// Since the last line: tables made afresh with slots left out, those slots.
pub(super) static STATS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The table root parameters whose constant buffers the shader reads only
/// through slots of their own: it asks a `USER_TABLE_CBV` dword for one, does
/// not mark the table kept, and picks none of its views by a root constant.
pub(crate) fn read_apart(
    user_data: &[UserData],
    indexed: &[victory_shader::resource::RootIndexedView],
) -> Vec<u8> {
    use victory_shader::emit::{USER_TABLE_CBV, USER_TABLE_KEPT};
    let mut slots: Vec<u8> = user_data
        .iter()
        .filter(|u| u.root == RootType::Other(USER_TABLE_CBV))
        .map(|u| u.slot)
        .filter(|&slot| {
            !user_data
                .iter()
                .any(|u| u.root == RootType::Other(USER_TABLE_KEPT) && u.slot == slot)
                && !indexed.iter().any(|v| v.table_slot == slot)
        })
        .collect();
    slots.sort_unstable();
    slots.dedup();
    slots
}

impl TableGroup {
    /// Whether every entry naming descriptor `k` (if any) is a constant buffer.
    pub(super) fn only_constants_at(&self, k: u32) -> bool {
        self.entries
            .iter()
            .filter(|u| u.table_offset_dwords / 8 == k)
            .all(|u| u.kind == ResourceType::Cbv)
    }
}

pub(crate) fn log(frames: f64) {
    let [tables, slots] = STATS.each_ref().map(|n| n.swap(0, Relaxed) as f64);
    if frames <= 0.0 || (tables == 0.0 && !on()) {
        return;
    }
    tracing::info!(
        "table constant buffer slots left out of tables made afresh per frame (VICTORY_TABLE_CBV_SKIP={}): {:.1} slots in {:.1} tables",
        u8::from(on()),
        slots / frames,
        tables / frames,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_shader::UsedResource;

    fn ask(kind: u32, slot: u8) -> UserData {
        UserData {
            index: 0,
            slot,
            root: RootType::Other(kind),
            dword: 0,
        }
    }

    #[test]
    fn tables_read_apart_unless_kept_or_indexed() {
        use victory_shader::emit::{USER_TABLE_CBV, USER_TABLE_KEPT};
        let words = [
            ask(USER_TABLE_CBV, 1),
            ask(USER_TABLE_CBV, 1),
            ask(USER_TABLE_CBV, 2),
            ask(USER_TABLE_KEPT, 2),
            ask(USER_TABLE_CBV, 3),
        ];
        let indexed = [victory_shader::resource::RootIndexedView { table_slot: 3, constant_slot: 0, constant_dword: 0, byte_offset: 0, shift: 0 }];
        assert_eq!(read_apart(&words, &[]), vec![1, 3]);
        assert_eq!(read_apart(&words, &indexed), vec![1]);
    }

    #[test]
    fn a_slot_another_view_shares_is_made() {
        let entry = |kind, at| UsedResource {
            kind,
            root: RootType::Table,
            table_offset_dwords: at,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 0,
            slot: 1,
        };
        let mut group = TableGroup::for_test(1);
        group.entries = vec![
            entry(ResourceType::Cbv, 0),
            entry(ResourceType::Cbv, 8),
            entry(ResourceType::Srv, 8),
            entry(ResourceType::Uav, 16),
        ];
        assert!(group.only_constants_at(0));
        assert!(!group.only_constants_at(1));
        assert!(!group.only_constants_at(2));
        assert!(group.only_constants_at(3), "named by nothing");
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_TABLE_CBV_SKIP", "1", on, false, true);
    }
}
