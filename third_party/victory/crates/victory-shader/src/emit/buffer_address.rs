//! (`VICTORY_HEAP_BUFFER_ADDRESS=1`) Buffers the code picks from the view heap by an index it
//! computes (root type `ResourceHeap`) are read by their title address, not through a host
//! descriptor: the host keeps each title slot's buffer range in a table
//! (`shader::SLOT_BUFFER_RANGES`: four dwords a slot, the address's low and high dwords, the
//! size in bytes and the element stride; all 0 for a slot with no buffer view), and the load
//! reads title memory there through the memory directory (`shader::SLOT_MEMORY`), as
//! raw-address code does. A buffer view then needs no slot in the host's view heap (capped at
//! 1,000,000 on the RTX 5090, under the title's 1,245,184), and a title slot past the host's
//! reads its own buffer instead of another view or null.
//!
//! Read-only raw and structured loads of whole dwords only (`buffer_load_dword*` with no
//! format, and scalar `s_buffer_load_dword*`, which also reach constant buffers this way):
//! typed loads need the format's decode, stores and atomics go through the host's copies of
//! title memory only once a write path there is proven, byte and short loads keep
//! their descriptor. Out of bounds as a raw view: each dword past the size reads 0.

use super::{Attr, Bin, Cast, Fields, Lower, NULL, Operand, Reg, RootType, Tag, V, Val, Why, pred};
use crate::resource::Source;

#[cfg(test)]
thread_local! {
    /// Tests: the switch for this thread.
    pub(in crate::emit) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    /// Tests: `VICTORY_HEAP_TABLE_BUFFERS` for this thread.
    pub(in crate::emit) static FORCED_TABLE_BUFFERS: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether heap-picked buffers are read by address (`VICTORY_HEAP_BUFFER_ADDRESS=1`).
pub fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = FORCED.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HEAP_BUFFER_ADDRESS").is_some_and(|v| v == "1"))
}

/// Whether descriptor-table raw/structured buffer SRVs are read by title address
/// (`VICTORY_HEAP_TABLE_BUFFERS=1`, builds on `VICTORY_HEAP_BUFFER_ADDRESS=1`).
pub fn table_buffers() -> bool {
    if !on() {
        return false;
    }
    #[cfg(test)]
    if let Some(flag) = FORCED_TABLE_BUFFERS.get() {
        return flag;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HEAP_TABLE_BUFFERS").is_some_and(|v| v == "1"))
}

impl Lower<'_> {
    /// The title slot (not the host's: the table is by title slot) of the
    /// descriptor `src` loads from the view heap, if it does.
    pub(super) fn heap_buffer_slot(&mut self, src: &Source) -> Result<Option<V>, Why> {
        let Source::Loaded { load, first } = *src else {
            return Ok(None);
        };
        let Some(a) = self.scalar.get(&load).copied() else {
            return Ok(None);
        };
        if self.x.native.layout.get(a.param).map(|p| p.root) != Some(RootType::ResourceHeap) {
            return Ok(None);
        }
        let li = &self.x.p.blocks[load.0].insts[load.1];
        let Fields::Smem {
            base: Operand::Scalar { code, .. },
            offset,
            soffset,
            ..
        } = li.fields
        else {
            return Ok(None);
        };
        let c = self.cur;
        let base = li.read(Reg::S(code)).ok_or("a descriptor load")?;
        let mut addr = self.i32_of(base)?;
        let k = self
            .s
            .m
            .i32((offset as u32).wrapping_add(4 * u32::from(first)));
        addr = self.s.m.bin(c, Bin::Add, addr, k);
        if !matches!(soffset, Operand::Scalar { code: NULL, .. }) {
            let so = self.operand(li, &soffset)?;
            addr = self.s.m.bin(c, Bin::Add, addr, so);
        }
        let five = self.s.m.i32(5);
        Ok(Some(self.s.m.bin(c, Bin::LShr, addr, five)))
    }

    /// A read-only load of `count` dwords from the buffer `src` picks from
    /// the view heap, element `index` (if indexed) at byte `off`, by
    /// address; `None` when `src` is not such a buffer or the switch is off.
    pub(super) fn heap_buffer_load(
        &mut self,
        src: &Source,
        index: Option<V>,
        off: V,
        count: u32,
        guard: Option<V>,
    ) -> Result<Option<Vec<V>>, Why> {
        if !on() {
            return Ok(None);
        }
        let Some(slot) = self.heap_buffer_slot(src)? else {
            return Ok(None);
        };
        Ok(Some(self.load_by_slot(slot, index, off, count, guard)))
    }

    /// The title slot of the descriptor `src` loads from a descriptor table, if it does:
    /// `USER_TABLE_SLOT(rp.slot) + descriptor_index_within_table`. The root argument may name
    /// the host's fresh copy of the table, whose slots the ranges table does not know; the
    /// descriptor is the same distance past the table's start in both.
    pub(super) fn table_slot(&mut self, src: &Source) -> Result<Option<V>, Why> {
        use super::super::shader::USER_TABLE_SLOT;
        let Source::Loaded { load, first } = *src else {
            return Ok(None);
        };
        let Some(a) = self.scalar.get(&load).copied() else {
            return Ok(None);
        };
        let Some(rp) = self.x.native.layout.get(a.param).copied() else {
            return Ok(None);
        };
        if rp.root != RootType::Table {
            return Ok(None);
        }
        let c = self.cur;
        let title = self.host_word(RootType::Other(USER_TABLE_SLOT), rp.slot, 0);
        if a.dynamic.is_none() {
            let desc = a.offset.wrapping_add(4 * u32::from(first)) >> 5;
            let slot = if desc == 0 {
                title
            } else {
                let past = self.s.m.i32(desc);
                self.s.m.bin(c, Bin::Add, title, past)
            };
            return Ok(Some(slot));
        }
        // Dynamic table index: the slot the root argument names minus the table's start.
        let bound = self.heap_index(load, first, false)?;
        let Val::I32(start) = self.user(a.param, 0) else {
            return Ok(None);
        };
        let five = self.s.m.i32(5);
        let start = self.s.m.bin(c, Bin::LShr, start, five);
        let past = self.s.m.bin(c, Bin::Sub, bound, start);
        let slot = self.s.m.bin(c, Bin::Add, title, past);
        Ok(Some(slot))
    }

    /// (`VICTORY_HEAP_BUFFER_ADDRESS=1`) A scalar load of `count` dwords at byte `off` of the
    /// constant buffer `src` names in a descriptor table, by title address; `None` when `src` is
    /// not a table's constant buffer loaded from the table or the switch is off.
    pub(super) fn table_cbv_load(
        &mut self,
        src: &Source,
        off: V,
        count: u32,
    ) -> Result<Option<Vec<V>>, Why> {
        if !on() {
            return Ok(None);
        }
        let Some(slot) = self.table_slot(src)? else {
            return Ok(None);
        };
        Ok(Some(self.load_by_slot(slot, None, off, count, None)))
    }

    /// (`VICTORY_HEAP_TABLE_BUFFERS=1`, requires `VICTORY_HEAP_BUFFER_ADDRESS=1`) A read-only
    /// raw or structured load of `count` dwords from the buffer SRV `src` names in a descriptor
    /// table, by title address via [`super::super::shader::USER_TABLE_SLOT`] and
    /// [`super::super::shader::SLOT_BUFFER_RANGES`].
    pub(super) fn table_buffer_load(
        &mut self,
        src: &Source,
        index: Option<V>,
        off: V,
        count: u32,
        guard: Option<V>,
    ) -> Result<Option<Vec<V>>, Why> {
        if !table_buffers() {
            return Ok(None);
        }
        let Some(slot) = self.table_slot(src)? else {
            return Ok(None);
        };
        self.note_table_address(src);
        Ok(Some(self.load_by_slot(slot, index, off, count, guard)))
    }

    /// A table SRV read by title address: its `UsedResource` may leave `TablePlan`
    /// (`table_srv_by_address`) and its place is pre-populated (`table_address_places`).
    pub(super) fn note_table_address(&mut self, src: &Source) {
        let place = self.table_place(src);
        if let Some(u) = self.used_kind(src)
            && u.root == RootType::Table
            && matches!(u.kind, super::ResourceType::Srv | super::ResourceType::Uav)
        {
            self.table_srv_by_address
                .insert((u.slot, u.table_offset_dwords));
            if place.is_none() {
                self.table_address_places
                    .insert((u.slot, u.table_offset_dwords));
            }
        }
        if let Some(place) = place {
            self.table_address_places.insert(place);
        }
    }

    /// (`VICTORY_HEAP_TABLE_BUFFERS=1`) Reads dword 2 (record count) of a table raw/structured
    /// buffer SRV from `SLOT_BUFFER_RANGES` without touching a host descriptor handle.
    pub(super) fn table_buffer_record_count(
        &mut self,
        src: &Source,
        used: Option<&super::UsedResource>,
        props: (u32, u32),
    ) -> Result<Option<V>, Why> {
        use super::super::shader::{BUFFER_RANGES_COUNT, SLOT_BUFFER_RANGES};
        let typed = props.0 & 0xFF == 10;
        if !table_buffers() && !super::typed_address::on_typed() && !super::uav_address::on_uav() {
            return Ok(None);
        }
        let Some(slot) = self.table_slot(src)? else {
            return Ok(None);
        };
        let place = self.table_place(src);
        if let Some(u) = used
            && u.root == RootType::Table
            && matches!(u.kind, super::ResourceType::Srv | super::ResourceType::Uav)
        {
            self.table_srv_by_address
                .insert((u.slot, u.table_offset_dwords));
            if place.is_none() {
                self.table_address_places
                    .insert((u.slot, u.table_offset_dwords));
            }
        }
        if let Some(place) = place {
            self.table_address_places.insert(place);
        }
        let c = self.cur;
        let i32t = self.s.t.i32;
        let last = self.s.m.i32(BUFFER_RANGES_COUNT - 1);
        let slot = self
            .s
            .op(c, "binary.i32", Attr::ReadNone, i32t, 40, &[slot, last]);
        self.s.m.tag(slot, Tag::Clamp);
        let four = self.s.m.i32(4);
        let at = self.s.m.bin(c, Bin::Shl, slot, four);
        let h = self.s.root_srv_handle(SLOT_BUFFER_RANGES);
        let (iu, all, align) = (self.s.m.undef(i32t), self.s.m.i8(0xF), self.s.m.i32(4));
        let r = self.s.op(
            c,
            "rawBufferLoad.f32",
            Attr::ReadOnly,
            self.s.t.res_ret,
            139,
            &[h, at, iu, all, align],
        );
        let size = self.s.m.extract(c, r, 2);
        let size = self.as_int(size);
        let used_stride = used.map_or(0, |u| u.stride);
        let n = if used_stride > 1 {
            let k = self.s.m.i32(used_stride);
            self.s.m.bin(c, Bin::UDiv, size, k)
        } else if props.0 & 0xFF == 12 || typed {
            let stride = self.s.m.extract(c, r, 3);
            let mut stride = self.as_int(stride);
            if super::typed_address::on_typed() {
                let m = self.s.m.i32(super::typed_address::STRIDE_MASK);
                stride = self.s.m.bin(c, Bin::And, stride, m);
            }
            let zero = self.s.m.i32(0);
            let one = self.s.m.i32(1);
            let nonzero = self.s.m.cmp(c, pred::NE, stride, zero);
            let denom = self.s.m.select(c, nonzero, stride, one);
            let q = self.s.m.bin(c, Bin::UDiv, size, denom);
            self.s.m.select(c, nonzero, q, zero)
        } else {
            size
        };
        Ok(Some(n))
    }

    /// Whether SSA value `v` is read by any phi or any instruction in a non-descriptor operand
    /// (as data rather than purely as a buffer/image/smem resource descriptor).
    pub(super) fn value_read_as_data(&self, v: super::Value) -> bool {
        if self
            .x
            .p
            .blocks
            .iter()
            .flat_map(|b| &b.phis)
            .any(|phi| phi.args.contains(&v))
        {
            return true;
        }
        self.x.p.blocks.iter().flat_map(|b| &b.insts).any(|i| {
            if !i.reads.iter().any(|r| r.1 == v) {
                return false;
            }
            match &i.fields {
                Fields::Image { .. } => false,
                Fields::Buffer { soffset, .. } => {
                    matches!(*soffset, Operand::Scalar { code, .. } if i.read(Reg::S(code)) == Some(v))
                }
                Fields::Smem { soffset, .. } if i.name().starts_with("s_buffer_load_") => {
                    matches!(*soffset, Operand::Scalar { code, .. } if i.read(Reg::S(code)) == Some(v))
                }
                _ => true,
            }
        })
    }

    /// (`VICTORY_HEAP_BUFFER_ADDRESS=1`, `VICTORY_HEAP_TABLE_BUFFERS=1`) A table descriptor read
    /// through a host descriptor handle after all: keeps its table CBVs (`TABLE_SLOT_KEPT`) or
    /// its table SRV entry (`table_srv_kept`) in `TablePlan`.
    pub(super) fn table_view_kept(&mut self, src: &Source) {
        use super::super::shader::{TABLE_SLOT_KEPT, USER_TABLE_SLOT};
        if !on() {
            return;
        }
        match src {
            Source::Phi { args, .. }
            | Source::Select { args, .. }
            | Source::Lanes { args, .. } => {
                for a in args {
                    self.table_view_kept(a);
                }
                return;
            }
            Source::LanePhi { args, .. } => {
                for a in args.iter().flatten() {
                    self.table_view_kept(a);
                }
                return;
            }
            _ => {}
        }
        let Some(u) = self.used_kind(src) else {
            return;
        };
        if u.root != RootType::Table {
            return;
        }
        match u.kind {
            super::ResourceType::Cbv => {
                let _ = self.host_word(RootType::Other(USER_TABLE_SLOT), u.slot, TABLE_SLOT_KEPT);
            }
            super::ResourceType::Srv if table_buffers() || super::typed_address::on_typed() => {
                self.table_srv_kept.insert((u.slot, u.table_offset_dwords));
            }
            super::ResourceType::Uav if super::uav_address::on_uav() => {
                self.table_srv_kept.insert((u.slot, u.table_offset_dwords));
            }
            _ => {}
        }
    }

    /// A read-only load of `count` dwords at byte `off` (of element `index`, if indexed) of the
    /// buffer at title slot `slot`, by address.
    pub(super) fn load_by_slot(
        &mut self,
        slot: V,
        index: Option<V>,
        off: V,
        count: u32,
        guard: Option<V>,
    ) -> Vec<V> {
        let (h, at, byte, size) = self.slot_place(slot, index, off, guard);
        let c = self.cur;
        let (iu, align) = (self.s.m.undef(self.s.t.i32), self.s.m.i32(4));
        let zero = self.s.m.i32(0);
        let mut out = Vec::new();
        // four dwords a load, on in the same copy (a buffer's copy holds all of it)
        for first in (0..count).step_by(4) {
            let n = (count - first).min(4);
            let at = if first == 0 {
                at
            } else {
                let k = self.s.m.i32(4 * first);
                self.s.m.bin(c, Bin::Add, at, k)
            };
            let mask = self.s.m.i8(((1u32 << n) - 1) as u8);
            let r = self.s.op(
                c,
                "rawBufferLoad.f32",
                Attr::ReadOnly,
                self.s.t.res_ret,
                139,
                &[h, at, iu, mask, align],
            );
            for j in 0..n {
                let k = first + j;
                let x = self.s.m.extract(c, r, j);
                let x = self.as_int(x);
                let ok = self.dword_inside(byte, size, k);
                out.push(self.s.m.select(c, ok, x, zero));
            }
        }
        out
    }

    /// Whether dword `k` from byte `byte` is inside a buffer of `size` bytes: byte + 4k + 4 <=
    /// size, without wrapping.
    pub(super) fn dword_inside(&mut self, byte: V, size: V, k: u32) -> V {
        let c = self.cur;
        let end = self.s.m.i32(4 * k + 4);
        let end = self.s.m.bin(c, Bin::Add, byte, end);
        let fits = self.s.m.cmp(c, pred::IULE, end, size);
        let no_wrap = self.s.m.cmp(c, pred::IUGE, end, byte);
        self.s.m.bin(c, Bin::And, fits, no_wrap)
    }

    /// Where byte `off` (of element `index`, if indexed) of the buffer at title slot `slot` is:
    /// the handle of the memory window holding it, the byte in that window, the byte in the
    /// buffer and the buffer's size. A byte wholly past the end is at byte 0 of window 0 (the
    /// null copy), and its page is not asked for.
    pub(super) fn slot_place(
        &mut self,
        slot: V,
        index: Option<V>,
        off: V,
        guard: Option<V>,
    ) -> (V, V, V, V) {
        use super::super::shader::{
            BUFFER_RANGES_COUNT, BUFFER_RANGE_DIRECT, SLOT_BUFFER_RANGES, USER_MEMORY_BASE,
        };
        let c = self.cur;
        let i32t = self.s.t.i32;
        // Inside the table whatever the slot (a root view has no bounds).
        let last = self.s.m.i32(BUFFER_RANGES_COUNT - 1);
        let slot = self
            .s
            .op(c, "binary.i32", Attr::ReadNone, i32t, 40, &[slot, last]);
        self.s.m.tag(slot, Tag::Clamp);
        let four = self.s.m.i32(4);
        let at = self.s.m.bin(c, Bin::Shl, slot, four);
        let h = self.s.root_srv_handle(SLOT_BUFFER_RANGES);
        let (iu, all, align) = (self.s.m.undef(i32t), self.s.m.i8(0xF), self.s.m.i32(4));
        let r = self.s.op(
            c,
            "rawBufferLoad.f32",
            Attr::ReadOnly,
            self.s.t.res_ret,
            139,
            &[h, at, iu, all, align],
        );
        let words: Vec<V> = (0..4)
            .map(|k| {
                let x = self.s.m.extract(c, r, k);
                self.as_int(x)
            })
            .collect();
        let (lo, hi, size, mut stride) = (words[0], words[1], words[2], words[3]);
        // (`VICTORY_HEAP_TYPED_BUFFERS=1`) the host keeps a format code over the stride
        if super::typed_address::on_typed() {
            let m = self.s.m.i32(super::typed_address::STRIDE_MASK);
            stride = self.s.m.bin(c, Bin::And, stride, m);
        }
        let byte = match index {
            Some(element) => {
                let at = self.s.m.bin(c, Bin::Mul, element, stride);
                self.s.m.bin(c, Bin::Add, at, off)
            }
            None => off,
        };
        let zero = self.s.m.i32(0);
        // a load wholly past the end touches no memory (no fault for it, null copy 0)
        let inside = self.s.m.cmp(c, pred::IULT, byte, size);
        let active = match guard {
            Some(g) => self.s.m.bin(c, Bin::And, g, inside),
            None => inside,
        };
        // Direct entry (`BUFFER_RANGE_DIRECT`): `lo` is byte offset in copy `hi & !DIRECT`.
        // Skips the 64 KiB page directory and fault buffer (needed for small/unaligned buffers
        // and eliminates per-load fault-sink stores). Out-of-bounds reads also take copy 0.
        let direct_bit = self.s.m.i32(BUFFER_RANGE_DIRECT);
        let direct_mask = self.s.m.i32(!BUFFER_RANGE_DIRECT);
        let hi_flag = self.s.m.bin(c, Bin::And, hi, direct_bit);
        let not_direct = self.s.m.cmp(c, pred::EQ, hi_flag, zero);
        let direct_copy = self.s.m.bin(c, Bin::And, hi, direct_mask);
        let direct_copy = self.s.m.select(c, inside, direct_copy, zero);
        let direct_at = self.s.m.bin(c, Bin::Add, lo, byte);
        let direct_at = self.s.m.select(c, inside, direct_at, zero);
        let need_dir = self.s.m.bin(c, Bin::And, not_direct, active);
        let at_guard = self.begin_guarded(Some(need_dir));
        let (page_copy, page_at) = {
            let b = self.cur;
            // the address: the range's start plus the byte, with the carry
            let sum = self.s.m.bin(b, Bin::Add, lo, byte);
            let wrapped = self.s.m.cmp(b, pred::IULT, sum, lo);
            let one = self.s.m.cast(b, Cast::ZExt, wrapped, i32t);
            let high = self.s.m.bin(b, Bin::Add, hi, one);
            self.memory_lookup(sum, high, Some(active))
        };
        let pair = self.end_guarded(at_guard, &[(page_copy, direct_copy), (page_at, direct_at)]);
        let (copy, at) = (pair[0], pair[1]);
        let c = self.cur;
        let base = self.host_word(RootType::Other(USER_MEMORY_BASE), 0, 0);
        let mem_slot = self.s.m.bin(c, Bin::Add, base, copy);
        let h = self
            .s
            .heap_handle(c, mem_slot, false, true, (self.window_properties, 0));
        (h, at, byte, size)
    }
}
