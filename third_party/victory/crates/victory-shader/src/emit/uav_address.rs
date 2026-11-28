//! (`VICTORY_HEAP_UAV_BUFFERS=1`, builds on `VICTORY_HEAP_BUFFER_ADDRESS=1`) Raw and structured
//! buffer UAVs in descriptor tables written and read by title address: dword stores
//! (`buffer_store_dword*`), dword atomics (`buffer_atomic_*`, compare-exchange too) and dword
//! loads through such a view go to the host's copy of the view's bytes through
//! `shader::SLOT_BUFFER_RANGES` and the memory windows, as by-address reads do. A UAV whose every
//! access goes this way leaves `TablePlan`; the host makes its range entry before each draw and
//! tells the copy the card writes it (`buffer_ranges::ensure_slot`).
//!
//! Bounds as a raw view: a store writes each dword inside the buffer and drops the rest, an
//! atomic past the end changes nothing and returns 0. Typed, byte and short stores and views the
//! program picks from the heap keep their descriptor.

use super::buffer_address::on;
use super::{Attr, Bin, Lower, RootType, V, Why};
use crate::resource::Source;

#[cfg(test)]
thread_local! {
    /// Tests: the switch for this thread.
    pub(in crate::emit) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether table buffer UAVs are written by title address (`VICTORY_HEAP_UAV_BUFFERS=1` with
/// `VICTORY_HEAP_BUFFER_ADDRESS=1`).
pub fn on_uav() -> bool {
    if !on() {
        return false;
    }
    #[cfg(test)]
    if let Some(flag) = FORCED.get() {
        return flag;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HEAP_UAV_BUFFERS").is_some_and(|v| v == "1"))
}

impl Lower<'_> {
    /// The title slot of the table buffer UAV `src` names, noted for `TablePlan`; `None` when the
    /// switch is off or `src` is no UAV loaded from a table.
    fn uav_slot(&mut self, src: &Source) -> Result<Option<V>, Why> {
        if !on_uav() {
            return Ok(None);
        }
        if !self
            .used_kind(src)
            .is_some_and(|u| u.root == RootType::Table && u.kind == super::ResourceType::Uav)
        {
            return Ok(None);
        }
        let Some(slot) = self.table_slot(src)? else {
            return Ok(None);
        };
        self.note_table_address(src);
        Ok(Some(slot))
    }

    /// `count` dwords loaded through the table buffer UAV `src`, by title address.
    pub(super) fn uav_load(
        &mut self,
        src: &Source,
        index: Option<V>,
        off: V,
        count: u32,
        guard: Option<V>,
    ) -> Result<Option<Vec<V>>, Why> {
        let Some(slot) = self.uav_slot(src)? else {
            return Ok(None);
        };
        Ok(Some(self.load_by_slot(slot, index, off, count, guard)))
    }

    /// Stores the dwords `vals` through the table buffer UAV `src`, by title address: all at
    /// once when the whole store is inside the buffer, else each dword that is.
    pub(super) fn uav_store(
        &mut self,
        src: &Source,
        index: Option<V>,
        off: V,
        vals: &[V],
        guard: Option<V>,
    ) -> Result<bool, Why> {
        let Some(slot) = self.uav_slot(src)? else {
            return Ok(false);
        };
        let (h, at, byte, size) = self.slot_place(slot, index, off, guard);
        let n = vals.len() as u32;
        let c = self.cur;
        let i32t = self.s.t.i32;
        let (iu, align, void) = (self.s.m.undef(i32t), self.s.m.i32(4), self.s.t.void);
        let whole = self.dword_inside(byte, size, n - 1);
        let and_guard = |l: &mut Self, x: V| match guard {
            Some(g) => l.s.m.bin(l.cur, Bin::And, g, x),
            None => x,
        };
        let all = and_guard(self, whole);
        let mut args = vec![h, at, iu];
        args.extend(vals);
        args.resize(3 + 4, iu);
        args.push(self.s.m.i8(((1u32 << n) - 1) as u8));
        args.push(align);
        let g = self.begin_guarded(Some(all));
        self.s.op(
            self.cur,
            "rawBufferStore.i32",
            Attr::NoUnwind,
            void,
            140,
            &args,
        );
        self.end_guarded(g, &[]);
        if n > 1 {
            // Partly past the end: the dwords inside, one at a time.
            let c = self.cur;
            let last = self.dword_inside(byte, size, n - 1);
            let first = self.dword_inside(byte, size, 0);
            // some dword inside (the first), not all (the last outside)
            let zero_ = self.s.m.i32(0);
            let one_ = self.s.m.i32(1);
            let last_i = self.s.m.select(c, last, one_, zero_);
            let partial = self.s.m.cmp(c, super::pred::EQ, last_i, zero_);
            let partial = self.s.m.bin(c, Bin::And, partial, first);
            for k in 0..n - 1 {
                let c = self.cur;
                let inside = self.dword_inside(byte, size, k);
                let ok = self.s.m.bin(c, Bin::And, partial, inside);
                let ok = and_guard(self, ok);
                let c = self.cur;
                let kat = self.s.m.i32(4 * k);
                let kat = self.s.m.bin(c, Bin::Add, at, kat);
                let mask = self.s.m.i8(1);
                let args = [h, kat, iu, vals[k as usize], iu, iu, iu, mask, align];
                let g = self.begin_guarded(Some(ok));
                self.s.op(
                    self.cur,
                    "rawBufferStore.i32",
                    Attr::NoUnwind,
                    void,
                    140,
                    &args,
                );
                self.end_guarded(g, &[]);
            }
        }
        let _ = c;
        Ok(true)
    }

    /// An atomic operation (`op`: DXIL's binary code, `u32::MAX` for compare-exchange with
    /// `vals` = (new, compare)) through the table buffer UAV `src`, by title address: the value
    /// from before, 0 past the end (where nothing changes) or for a lane that does not run.
    pub(super) fn uav_atomic(
        &mut self,
        src: &Source,
        index: Option<V>,
        off: V,
        op: u32,
        vals: &[V],
        guard: Option<V>,
        old: V,
    ) -> Result<Option<V>, Why> {
        let Some(slot) = self.uav_slot(src)? else {
            return Ok(None);
        };
        let (h, at, byte, size) = self.slot_place(slot, index, off, guard);
        let inside = self.dword_inside(byte, size, 0);
        let c = self.cur;
        let ok = match guard {
            Some(g) => self.s.m.bin(c, Bin::And, g, inside),
            None => inside,
        };
        let i32t = self.s.t.i32;
        let iu = self.s.m.undef(i32t);
        let zero = self.s.m.i32(0);
        // A lane that does not run keeps its register; one past the end gets 0.
        let missed = match guard {
            Some(g) => self.s.m.select(c, g, zero, old),
            None => zero,
        };
        let g = self.begin_guarded(Some(ok));
        let r = if op == u32::MAX {
            self.s.op(
                self.cur,
                "atomicCompareExchange.i32",
                Attr::NoUnwind,
                i32t,
                79,
                &[h, at, iu, iu, vals[1], vals[0]],
            )
        } else {
            let code = self.s.m.i32(op);
            self.s.op(
                self.cur,
                "atomicBinOp.i32",
                Attr::NoUnwind,
                i32t,
                78,
                &[h, code, at, iu, iu, vals[0]],
            )
        };
        Ok(Some(self.end_guarded(g, &[(r, missed)])[0]))
    }
}
