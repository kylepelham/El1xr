//! (cpuhot, #469) `VICTORY_TABLE_CBV_APART=1` (off by default; part of the
//! translation, so the shader cache keys on it): a constant buffer a shader
//! reads from a descriptor table at a fixed place its used-resource entry
//! names is read through a heap slot of its own, whose index the host puts
//! in a user-data dword ([`USER_TABLE_CBV`]); the rest of the table is read
//! where the title has it.
//!
//! The console takes constant buffers on 16 bytes and the host on 256, so the
//! host copies their bytes at submission and makes every table holding one
//! afresh for each draw, all of its slots. With this on it makes one slot per
//! constant buffer instead. A table whose constant buffer the code may reach
//! otherwise (an index it computes, a descriptor chosen per lane, an SGPR
//! offset, a slot no used-resource entry names) is marked
//! ([`USER_TABLE_KEPT`]) and made afresh as before.
//!
//! Off while `VICTORY_HEAP_BUFFER_ADDRESS=1` (which reads table constant
//! buffers by title address instead) and with renderer port 5.
//!
//! Ported from ReZOnGithub/VIctory-lap `e7d820f7` (GPL-3.0).

use super::super::shader::{USER_TABLE_CBV, USER_TABLE_KEPT};
use super::{Fields, Inst, Lower, NULL, Operand, ResourceType, RootType, V};
use crate::resource::{Address, Site};

#[cfg(test)]
thread_local! {
    /// Tests: the switch for this thread.
    pub(in crate::emit) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether table constant buffers are read through slots of their own.
pub fn on() -> bool {
    #[cfg(test)]
    let set = FORCED.get().unwrap_or_else(env);
    #[cfg(not(test))]
    let set = env();
    set && !super::super::shader::constants_raw() && !super::buffer_address::on()
}

fn env() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TABLE_CBV_APART").is_some_and(|v| v == "1"))
}

impl Lower<'_> {
    /// The user-data dword holding the heap slot the host makes for the
    /// constant buffer the scalar load at `load` reads (dwords `first..`), if
    /// a table holds it at a fixed place its used-resource entry names.
    /// `None` for everything else, which goes through the table's base.
    pub(super) fn table_cbv(
        &mut self,
        load: Site,
        first: u8,
        sampler: bool,
        props: (u32, u32),
    ) -> Option<V> {
        const CONSTANT: u32 = 13;
        if sampler || props.0 & 0xFF != CONSTANT || !on() {
            return None;
        }
        // The structure builder's programs keep their root signature as it is.
        if crate::spill::is_spilled(self.x.native) || self.x.res.waterfall.loads.contains(&load) {
            return None;
        }
        let a = *self.scalar.get(&load)?;
        if a.dynamic.is_some() || a.dynamic2.is_some() || a.offset % 4 != 0 {
            return None;
        }
        let rp = *self.x.native.layout.get(a.param)?;
        if rp.root != RootType::Table {
            return None;
        }
        let li: &Inst = &self.x.p.blocks[load.0].insts[load.1];
        if !matches!(
            &li.fields,
            Fields::Smem {
                soffset: Operand::Scalar { code: NULL, .. },
                ..
            }
        ) {
            return None;
        }
        let dword = a.offset / 4 + u32::from(first);
        let cbv = self.x.native.used.iter().any(|u| {
            u.root == RootType::Table
                && u.user_data == rp.user_data
                && u.table_offset_dwords == dword
                && u.kind == ResourceType::Cbv
        });
        if !cbv {
            return None;
        }
        Some(self.host_word(RootType::Other(USER_TABLE_CBV), rp.slot, dword))
    }

    /// A view heap index computed from a table's base at `a` (dwords
    /// `first..`; `fixed`: the same place in every lane, nothing added at run
    /// time). A table holding a constant buffer is kept (made afresh by the
    /// host) when the code may reach through its base a constant buffer or a
    /// slot no used-resource entry names.
    pub(super) fn note_table_read(&mut self, a: Address, first: u8, fixed: bool) {
        if !on() || crate::spill::is_spilled(self.x.native) {
            return;
        }
        let Some(&rp) = self.x.native.layout.get(a.param) else {
            return;
        };
        if rp.root != RootType::Table {
            return;
        }
        let entries = || {
            self.x
                .native
                .used
                .iter()
                .filter(move |u| u.root == RootType::Table && u.user_data == rp.user_data)
        };
        if !entries().any(|u| u.kind == ResourceType::Cbv) {
            return;
        }
        let dword = (a.offset / 4).wrapping_add(u32::from(first));
        let named = fixed
            && a.dynamic.is_none()
            && a.dynamic2.is_none()
            && a.offset % 4 == 0
            && entries()
                .filter(|u| u.table_offset_dwords <= dword)
                .max_by_key(|u| u.table_offset_dwords)
                .is_some_and(|u| {
                    u.kind != ResourceType::Cbv && u.table_offset_dwords / 8 == dword / 8
                });
        if !named {
            self.kept_tables.insert(rp.slot);
        }
    }

    /// Asks a dword (read by nothing) for each kept table, after every other.
    pub(super) fn ask_kept_tables(&mut self) {
        for slot in std::mem::take(&mut self.kept_tables) {
            self.host_index(RootType::Other(USER_TABLE_KEPT), slot, 0);
        }
    }
}
