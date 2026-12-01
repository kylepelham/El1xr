//! (cpuhot, #469) `VICTORY_TABLE_CBV_APART=1`: the constant buffers of
//! tables a shader reads through heap slots of their own
//! (`victory_shader::emit::table_cbvs_apart`, `TablePlan::cbvs`). Each gets
//! one dynamic slot made at bind, its bytes copied at submission as a table
//! made afresh copies them; the rest of its table is read where the title
//! has it (`TablePlan` leaves those constant buffers out, so the table is
//! not made afresh for them). Within a list the same constant buffer (heap,
//! address, bytes) keeps its slot while the list changes nothing
//! (`HostList::changes`).
//!
//! Ported from ReZOnGithub/VIctory-lap `e7d820f7` (`State::table_cbvs`).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::{Root, State, TablePlan, readable};
use crate::descriptor::View;
use crate::host::HostList;
use victory_shader::ResourceType;

/// Since the last line: slots made, slots found made in the list, binds
/// asking, tables left out of the made afresh for their constant buffers.
pub(super) static STATS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Kept per list: (title heap, address, bytes) -> (slot, list, its changes).
pub(super) type Slots = crate::bind_hash::Map<(usize, u64, u32), (u32, usize, u64)>;

impl State {
    /// By user-data dword, the dynamic slot made for each constant buffer of
    /// `plan` read apart; `None` when one could not be had (the draw must not run).
    pub(super) fn table_cbvs(
        &mut self,
        list: &HostList,
        plan: &TablePlan,
        compute: bool,
    ) -> Option<Vec<(u32, u32)>> {
        let mut out = Vec::with_capacity(plan.cbvs.len());
        STATS[2].fetch_add(1, Relaxed);
        for &(slot, dword, user) in &plan.cbvs {
            out.push((user, self.table_cbv(list, compute, slot, dword)?));
        }
        Some(out)
    }

    /// One of [`State::table_cbvs`]: the slot for the constant buffer at
    /// dword `dword` of the table in root parameter `slot`. A record that
    /// names no constant buffer is made as a table made afresh makes it (any
    /// other view in place, a null view for none); without a table or a view
    /// heap the shader reads slot 0.
    fn table_cbv(&mut self, list: &HostList, compute: bool, slot: u8, dword: u32) -> Option<u32> {
        let handle = match self.roots_ref(compute).get(usize::from(slot)) {
            Some(&Root::Table(table)) => Some(table + u64::from(dword / 8) * 32),
            _ => None,
        };
        let heap = handle
            .and_then(|h| self.heap_of(h))
            .filter(|h| !h.samplers())
            .or_else(|| {
                (self.heaps[0] != 0)
                    .then(|| crate::descriptor::heap(self.heaps[0] as crate::object::This))
            });
        let Some((heap, host)) = heap.and_then(|h| Some((h, h.host()?))) else {
            return Some(0);
        };
        let at = std::ptr::from_ref(heap) as usize;
        let view = handle.and_then(crate::descriptor::view);
        let here = (std::ptr::from_ref(list) as usize, valid_while(list));
        if let Some(View::Constant(address, size)) = view {
            let key = (at, address, size);
            if let Some(&(index, l, changes)) = self.table_cbv_slots.get(&key)
                && (l, changes) == here
            {
                STATS[1].fetch_add(1, Relaxed);
                return Some(index);
            }
            let index = self.alloc_dynamic(at, host, 1)?;
            if let Some((buffer, gpu)) =
                crate::card_constants::snapshot(list, address, u64::from(size))
                && host.constant_raw_at(index, &buffer, gpu, size)
            {
                // (Never kept: a later card copy may write it again.)
            } else {
                match list.constant_scratch(address, size) {
                    Some(gpu) => host.constant_at(index, gpu, size),
                    None => host.make_null(index),
                }
                self.table_cbv_slots.insert(key, (index, here.0, here.1));
            }
            STATS[0].fetch_add(1, Relaxed);
            return Some(index);
        }
        let index = self.alloc_dynamic(at, host, 1)?;
        match view {
            Some(view) => {
                host.make_at(index, &view);
                readable(list, ResourceType::Cbv, &view);
            }
            None => host.make_null(index),
        }
        STATS[0].fetch_add(1, Relaxed);
        Some(index)
    }
}

/// (`VICTORY_TABLE_CBV_APART_KEEP=1`, live; off by default) A slot made for a
/// table's constant buffer serves the list's later draws until the list next
/// writes title memory (`HostList::cbv_epoch`, as the list's own constant
/// snapshots `HostList::constant_scratch` and `VICTORY_TABLE_CBV_FAST`'s
/// cache are kept), not only until anything changes in the list
/// (`HostList::changes`, which every copy and state change moves). Not while
/// a card copy of the list may have written constants (those are found per
/// draw, `card_constants::snapshot`).
pub(crate) fn keep_on() -> bool {
    static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_TABLE_CBV_APART_KEEP");
    ON.get_bool()
}

/// What a kept slot stays good for: by epoch (top bit set) or by changes.
fn valid_while(list: &HostList) -> u64 {
    if keep_on() && !list.card_constants.any() {
        validity(true, list.reset_gen(), list.cbv_epoch())
    } else {
        validity(false, 0, list.changes.load(Relaxed))
    }
}

fn validity(by_epoch: bool, reset_gen: u64, n: u64) -> u64 {
    const TOP: u64 = 1 << 63;
    if by_epoch {
        TOP | (reset_gen.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ n) & !TOP
    } else {
        n & !TOP
    }
}

pub(crate) fn log(frames: f64) {
    if !victory_shader::emit::table_cbvs_apart() {
        static SAID: std::sync::Once = std::sync::Once::new();
        let asked = std::env::var_os("VICTORY_TABLE_CBV_APART").is_some_and(|v| v == "1");
        if let Some(why) = shadowed(
            asked,
            victory_shader::emit::constants_raw(),
            victory_shader::emit::heap_buffer_address(),
        ) {
            SAID.call_once(|| tracing::warn!("{why}"));
        }
        return;
    }
    if frames <= 0.0 {
        return;
    }
    let [made, found, binds, left] = STATS.each_ref().map(|n| n.swap(0, Relaxed) as f64 / frames);
    tracing::info!(
        "table constant buffers apart per frame (VICTORY_TABLE_CBV_APART=1): {binds:.0} binds asking, \
         {made:.0} slots made, {found:.0} found made in the list; {left:.0} table groups not made afresh for them; \
         {} pipelines' user data in a root constant buffer for room (since the start)",
        crate::pipeline::fit_user_data::USER_DATA_BY_VIEW.load(Relaxed)
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two kinds of validity never stand for each other, and a reset or
    /// a new epoch ends one kept by epoch.
    #[test]
    fn validity_by_epoch_and_by_changes_differ() {
        assert_ne!(validity(true, 0, 5), validity(false, 0, 5));
        assert_ne!(validity(true, 1, 5), validity(true, 2, 5));
        assert_ne!(validity(true, 1, 5), validity(true, 1, 6));
        assert_eq!(validity(true, 1, 5), validity(true, 1, 5));
        assert!(validity(false, 0, u64::MAX) >> 63 == 0);
        assert!(validity(true, 0, 0) >> 63 == 1);
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_TABLE_CBV_APART_KEEP", "1", keep_on, false, true);
    }
}

/// Why `VICTORY_TABLE_CBV_APART=1`, asked for, does nothing: the switches
/// that read table constant buffers their own way turn it off (the
/// launcher sets `VICTORY_PORT_CBV=1`).
fn shadowed(asked: bool, port_cbv: bool, buffer_address: bool) -> Option<&'static str> {
    if !asked {
        return None;
    }
    if port_cbv {
        return Some(
            "VICTORY_TABLE_CBV_APART=1 does nothing: VICTORY_PORT_CBV=1 reads table constant buffers in place; \
             set VICTORY_PORT_CBV=0 to use it",
        );
    }
    buffer_address.then_some(
        "VICTORY_TABLE_CBV_APART=1 does nothing: VICTORY_HEAP_BUFFER_ADDRESS=1 reads table constant buffers by address",
    )
}

#[cfg(test)]
mod shadowed_tests {
    use super::shadowed;

    #[test]
    fn apart_asked_for_under_port_cbv_or_hba_says_so() {
        assert_eq!(shadowed(false, true, true), None);
        assert_eq!(shadowed(true, false, false), None);
        assert!(shadowed(true, true, false).is_some_and(|w| w.contains("VICTORY_PORT_CBV=0")));
        assert!(shadowed(true, false, true).is_some_and(|w| w.contains("HEAP_BUFFER_ADDRESS")));
    }
}
