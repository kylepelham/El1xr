//! (`VICTORY_HEAP_TYPED_BUFFERS=1`, builds on `VICTORY_HEAP_BUFFER_ADDRESS=1`) Typed buffer loads
//! read by title address, with the format's decode in the shader:
//! - `tbuffer_load_format_*` (the format is in the instruction): the GFX10 decode of
//!   [`Lower::format_fields`] on the dwords read by address;
//! - `buffer_load_format_*` (the format is the view's): the host writes the view's format into
//!   the range entry ([`code`], bits 16.. of dword 3 over the element stride) and the shader
//!   decodes by it. A view whose format has no code reads 0 (the host counts and names it).
//!
//! Through views the program picks from the view heap and through descriptor-table SRVs (those
//! leave `TablePlan` as `VICTORY_HEAP_TABLE_BUFFERS` does). Halves views, d16 loads, stores and
//! UAV views keep their descriptor. Out of bounds (the whole element past the size, or no
//! code) every channel reads 0, as a typed view out of bounds does.

use super::buffer_address::on;
use super::{Bin, Cast, Lower, RootType, V, Why, pred};
use crate::resource::Source;

#[cfg(test)]
thread_local! {
    /// Tests: the switch for this thread.
    pub(in crate::emit) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether typed buffer loads are read by title address (`VICTORY_HEAP_TYPED_BUFFERS=1` with
/// `VICTORY_HEAP_BUFFER_ADDRESS=1`).
pub fn on_typed() -> bool {
    if !on() {
        return false;
    }
    #[cfg(test)]
    if let Some(flag) = FORCED.get() {
        return flag;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HEAP_TYPED_BUFFERS").is_some_and(|v| v == "1"))
}

/// The element stride's bits in dword 3 of a range entry when the format code shares it.
pub const STRIDE_MASK: u32 = 0xFFFF;

/// Code bits (dword 3 of a range entry, over the stride) for a typed buffer view of DXGI format
/// `dxgi`; 0 for one the shader does not decode.
/// Layout: bits 16-17 channel width (0: 32, 1: 16, 2: 8, 3: packed), 18-19 channels - 1, 20-22
/// numeric (0 float, 1 unorm, 2 snorm, 3 uint, 4 sint), 23 sRGB, 24 BGRA order, 25 packed kind
/// (0: 10_10_10_2, 1: 11_11_10 float), 26 alpha only (A8), 31 valid. Every DXGI format D3D12
/// allows for a typed buffer view has a code (and sRGB, which the console has); a view of
/// another format is null on the host's descriptor path too.
pub fn code(dxgi: u32) -> u32 {
    const F: u32 = 0;
    const UN: u32 = 1;
    const SN: u32 = 2;
    const UI: u32 = 3;
    const SI: u32 = 4;
    let (width, channels, numeric, srgb, bgra, packed, alpha) = match dxgi {
        2 => (0, 4, F, 0, 0, 0, 0),
        3 => (0, 4, UI, 0, 0, 0, 0),
        4 => (0, 4, SI, 0, 0, 0, 0),
        6 => (0, 3, F, 0, 0, 0, 0),
        7 => (0, 3, UI, 0, 0, 0, 0),
        8 => (0, 3, SI, 0, 0, 0, 0),
        10 => (1, 4, F, 0, 0, 0, 0),
        11 => (1, 4, UN, 0, 0, 0, 0),
        12 => (1, 4, UI, 0, 0, 0, 0),
        13 => (1, 4, SN, 0, 0, 0, 0),
        14 => (1, 4, SI, 0, 0, 0, 0),
        16 => (0, 2, F, 0, 0, 0, 0),
        17 => (0, 2, UI, 0, 0, 0, 0),
        18 => (0, 2, SI, 0, 0, 0, 0),
        24 => (3, 4, UN, 0, 0, 0, 0),
        25 => (3, 4, UI, 0, 0, 0, 0),
        26 => (3, 3, F, 0, 0, 1, 0),
        28 => (2, 4, UN, 0, 0, 0, 0),
        29 => (2, 4, UN, 1, 0, 0, 0),
        30 => (2, 4, UI, 0, 0, 0, 0),
        31 => (2, 4, SN, 0, 0, 0, 0),
        32 => (2, 4, SI, 0, 0, 0, 0),
        34 => (1, 2, F, 0, 0, 0, 0),
        35 => (1, 2, UN, 0, 0, 0, 0),
        36 => (1, 2, UI, 0, 0, 0, 0),
        37 => (1, 2, SN, 0, 0, 0, 0),
        38 => (1, 2, SI, 0, 0, 0, 0),
        41 => (0, 1, F, 0, 0, 0, 0),
        42 => (0, 1, UI, 0, 0, 0, 0),
        43 => (0, 1, SI, 0, 0, 0, 0),
        49 => (2, 2, UN, 0, 0, 0, 0),
        50 => (2, 2, UI, 0, 0, 0, 0),
        51 => (2, 2, SN, 0, 0, 0, 0),
        52 => (2, 2, SI, 0, 0, 0, 0),
        54 => (1, 1, F, 0, 0, 0, 0),
        56 => (1, 1, UN, 0, 0, 0, 0),
        57 => (1, 1, UI, 0, 0, 0, 0),
        58 => (1, 1, SN, 0, 0, 0, 0),
        59 => (1, 1, SI, 0, 0, 0, 0),
        61 => (2, 1, UN, 0, 0, 0, 0),
        62 => (2, 1, UI, 0, 0, 0, 0),
        63 => (2, 1, SN, 0, 0, 0, 0),
        64 => (2, 1, SI, 0, 0, 0, 0),
        65 => (2, 1, UN, 0, 0, 0, 1),
        87 => (2, 4, UN, 0, 1, 0, 0),
        91 => (2, 4, UN, 1, 1, 0, 0),
        _ => return 0,
    };
    1 << 31
        | alpha << 26
        | packed << 25
        | bgra << 24
        | srgb << 23
        | numeric << 20
        | (channels - 1) << 18
        | width << 16
}

impl Lower<'_> {
    /// The title slot of the buffer view `src` names, for a typed load by address: a view the
    /// program picks from the heap, or a descriptor-table SRV (noted for `TablePlan`).
    fn typed_slot(&mut self, src: &Source) -> Result<Option<V>, Why> {
        if let Some(slot) = self.heap_buffer_slot(src)? {
            return Ok(Some(slot));
        }
        if self
            .used_kind(src)
            .is_some_and(|u| u.root != RootType::Table || u.kind != super::ResourceType::Srv)
        {
            return Ok(None);
        }
        let Some(slot) = self.table_slot(src)? else {
            return Ok(None);
        };
        self.note_table_address(src);
        Ok(Some(slot))
    }

    /// (`VICTORY_HEAP_TYPED_BUFFERS=1`) `tbuffer_load_format_*` of GFX10 format `format`, `count`
    /// channels at byte `off`, by title address; `None` when `src` is no view by address.
    pub(super) fn tbuffer_by_address(
        &mut self,
        src: &Source,
        off: V,
        format: u8,
        count: u32,
        guard: Option<V>,
    ) -> Result<Option<Vec<V>>, Why> {
        if !on_typed() {
            return Ok(None);
        }
        let Some((bits, _)) = super::buffer_format(format) else {
            return Ok(None);
        };
        let Some(slot) = self.typed_slot(src)? else {
            return Ok(None);
        };
        let c = self.cur;
        let total: u32 = bits.iter().sum();
        let words = if total < 32 {
            let (not3, three) = (self.s.m.i32(!3), self.s.m.i32(3));
            let at = self.s.m.bin(c, Bin::And, off, not3);
            let w = self.load_by_slot(slot, None, at, 1, guard)[0];
            let c = self.cur;
            let byte = self.s.m.bin(c, Bin::And, off, three);
            let sh = self.s.m.bin(c, Bin::Shl, byte, three);
            vec![self.s.m.bin(c, Bin::LShr, w, sh)]
        } else {
            self.load_by_slot(slot, None, off, total / 32, guard)
        };
        self.format_fields(&words, format, count).map(Some)
    }

    /// (`VICTORY_HEAP_TYPED_BUFFERS=1`) `buffer_load_format_*`: `count` channels of element
    /// `index` (0 if none) at byte `off`, decoded by the format code the host keeps in the range
    /// entry; `None` when `src` is no view by address.
    pub(super) fn typed_by_address(
        &mut self,
        src: &Source,
        index: Option<V>,
        off: V,
        count: u32,
        guard: Option<V>,
    ) -> Result<Option<Vec<V>>, Why> {
        if !on_typed() {
            return Ok(None);
        }
        let Some(slot) = self.typed_slot(src)? else {
            return Ok(None);
        };
        let index = index.unwrap_or(self.s.m.i32(0));
        let c = self.cur;
        // The element's byte, from the stride the entry gives (read again with the words).
        let parts = self.range_entry(slot);
        let k_mask = self.s.m.i32(STRIDE_MASK);
        let stride = self.s.m.bin(c, Bin::And, parts[3], k_mask);
        let at = self.s.m.bin(c, Bin::Mul, index, stride);
        let byte = self.s.m.bin(c, Bin::Add, at, off);
        let (not3, three) = (self.s.m.i32(!3), self.s.m.i32(3));
        let aligned = self.s.m.bin(c, Bin::And, byte, not3);
        let mut words = self.load_by_slot(slot, None, aligned, 4, guard);
        let c = self.cur;
        let within = self.s.m.bin(c, Bin::And, byte, three);
        let sh = self.s.m.bin(c, Bin::Shl, within, three);
        words[0] = self.s.m.bin(c, Bin::LShr, words[0], sh);
        // Whole element inside: byte + stride <= size, without wrapping, and a code.
        let end = self.s.m.bin(c, Bin::Add, byte, stride);
        let fits = self.s.m.cmp(c, pred::IULE, end, parts[2]);
        let no_wrap = self.s.m.cmp(c, pred::IUGE, end, byte);
        let zero = self.s.m.i32(0);
        let valid = self.s.m.cmp(c, pred::SLT, parts[3], zero);
        let ok = self.s.m.bin(c, Bin::And, fits, no_wrap);
        let ok = self.s.m.bin(c, Bin::And, ok, valid);
        let xs = self.decode_typed(&words, parts[3], count);
        let c = self.cur;
        Ok(Some(
            xs.into_iter()
                .map(|x| self.s.m.select(c, ok, x, zero))
                .collect(),
        ))
    }

    /// The four dwords of slot `slot`'s range entry.
    fn range_entry(&mut self, slot: V) -> Vec<V> {
        use super::super::shader::{BUFFER_RANGES_COUNT, SLOT_BUFFER_RANGES};
        use super::{Attr, Tag};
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
        (0..4)
            .map(|k| {
                let x = self.s.m.extract(c, r, k);
                self.as_int(x)
            })
            .collect()
    }

    /// `count` channels decoded from an element's dwords `w` (the first shifted down to the
    /// element) by format code `code` ([`code`]); channels past the format read 0, 0, 0, 1.
    fn decode_typed(&mut self, w: &[V], code: V, count: u32) -> Vec<V> {
        let c = self.cur;
        let f32t = self.s.t.f32;
        let field_of = |l: &mut Self, at: u32, n: u32| -> V {
            let k = l.s.m.i32(at);
            let x = l.s.m.bin(c, Bin::LShr, code, k);
            let m = l.s.m.i32((1 << n) - 1);
            l.s.m.bin(c, Bin::And, x, m)
        };
        let width_code = field_of(self, 16, 2);
        let channels = field_of(self, 18, 2);
        let numeric = field_of(self, 20, 3);
        let srgb = field_of(self, 23, 1);
        let bgra = field_of(self, 24, 1);
        let packed_kind = field_of(self, 25, 1);
        let alpha = field_of(self, 26, 1);
        let eq = |l: &mut Self, a: V, n: u32| {
            let k = l.s.m.i32(n);
            l.s.m.cmp(c, pred::EQ, a, k)
        };
        let is_packed = eq(self, width_code, 3);
        let is_float = eq(self, numeric, 0);
        let is_unorm = eq(self, numeric, 1);
        let is_snorm = eq(self, numeric, 2);
        let is_sint = eq(self, numeric, 4);
        let is_int = {
            let k = self.s.m.i32(3);
            self.s.m.cmp(c, pred::IUGE, numeric, k)
        };
        let is_srgb = eq(self, srgb, 1);
        let is_bgra = eq(self, bgra, 1);
        let is_r11 = eq(self, packed_kind, 1);
        let is_alpha = eq(self, alpha, 1);
        // Plain formats: width 32 >> width_code (8, 16 or 32 bits a channel).
        let k32 = self.s.m.i32(32);
        let width = self.s.m.bin(c, Bin::LShr, k32, width_code);
        let zero = self.s.m.i32(0);
        let one_f = self.s.m.i32(1.0f32.to_bits());
        let one_i = self.s.m.i32(1);
        let one = self.s.m.select(c, is_int, one_i, one_f);
        let ones = self.s.m.i32(u32::MAX);
        let is32 = eq(self, width_code, 0);
        let is16 = eq(self, width_code, 1);
        let k1 = self.s.m.i32(1);
        let low_mask = {
            let s = self.s.m.bin(c, Bin::Shl, k1, width);
            let m = self.s.m.bin(c, Bin::Sub, s, k1);
            self.s.m.select(c, is32, ones, m)
        };
        let up = self.s.m.bin(c, Bin::Sub, k32, width);
        let max_u = {
            let f255 = self.s.m.f32(255.0f32.to_bits());
            let f65535 = self.s.m.f32(65535.0f32.to_bits());
            self.s.m.select(c, is16, f65535, f255)
        };
        let max_s = {
            let f127 = self.s.m.f32(127.0f32.to_bits());
            let f32767 = self.s.m.f32(32767.0f32.to_bits());
            self.s.m.select(c, is16, f32767, f127)
        };
        let word_at = |l: &mut Self, i: V| -> V {
            let mut x = w[0];
            for (j, &wj) in w.iter().enumerate().skip(1) {
                let k = l.s.m.i32(j as u32);
                let is = l.s.m.cmp(c, pred::EQ, i, k);
                x = l.s.m.select(c, is, wj, x);
            }
            x
        };
        let mut plain = Vec::new();
        for k in 0..4u32 {
            let kk = self.s.m.i32(k);
            // dword k >> width_code, bit (k << (5 - width_code)) & 31
            let wi = self.s.m.bin(c, Bin::LShr, kk, width_code);
            let k5 = self.s.m.i32(5);
            let shl = self.s.m.bin(c, Bin::Sub, k5, width_code);
            let bit = self.s.m.bin(c, Bin::Shl, kk, shl);
            let k31 = self.s.m.i32(31);
            let bit = self.s.m.bin(c, Bin::And, bit, k31);
            let word = word_at(self, wi);
            let x = self.s.m.bin(c, Bin::LShr, word, bit);
            let field = self.s.m.bin(c, Bin::And, x, low_mask);
            let t = self.s.m.bin(c, Bin::Shl, field, up);
            let signed = self.s.m.bin(c, Bin::AShr, t, up);
            let uf = self.s.m.cast(c, Cast::UiToFp, field, f32t);
            let unorm = self.s.m.bin(c, Bin::SDiv, uf, max_u);
            let sf = self.s.m.cast(c, Cast::SiToFp, signed, f32t);
            let snorm = self.s.m.bin(c, Bin::SDiv, sf, max_s);
            let lo = self.s.m.f32((-1.0f32).to_bits());
            let snorm = self.binary(35, snorm, lo);
            let half = self
                .s
                .op(c, "legacyF16ToF32", Attr::ReadNone, f32t, 131, &[field]);
            let half = self.as_int(half);
            let float = self.s.m.select(c, is32, field, half);
            let unorm_i = self.as_int(unorm);
            let unorm_i = if k < 3 {
                let s = self.srgb_to_linear(unorm);
                self.s.m.select(c, is_srgb, s, unorm_i)
            } else {
                unorm_i
            };
            let snorm_i = self.as_int(snorm);
            let int = self.s.m.select(c, is_sint, signed, field);
            let mut v = self.s.m.select(c, is_int, int, zero);
            v = self.s.m.select(c, is_snorm, snorm_i, v);
            v = self.s.m.select(c, is_unorm, unorm_i, v);
            v = self.s.m.select(c, is_float, float, v);
            // channels past the format's
            let present = self.s.m.cmp(c, pred::IULE, kk, channels);
            let fill = if k == 3 { one } else { zero };
            plain.push(self.s.m.select(c, present, v, fill));
        }
        // A8: the one channel is alpha.
        let a = plain[0];
        for k in 0..3 {
            plain[k] = self.s.m.select(c, is_alpha, zero, plain[k]);
        }
        plain[3] = self.s.m.select(c, is_alpha, a, plain[3]);
        // BGRA: channels 0 and 2 change places.
        let (b0, b2) = (plain[0], plain[2]);
        plain[0] = self.s.m.select(c, is_bgra, b2, b0);
        plain[2] = self.s.m.select(c, is_bgra, b0, b2);
        // Packed formats from the first dword.
        let w0 = w[0];
        let packed_field = |l: &mut Self, at: u32, n: u32| -> V {
            let k = l.s.m.i32(at);
            let x = l.s.m.bin(c, Bin::LShr, w0, k);
            let m = l.s.m.i32((1 << n) - 1);
            l.s.m.bin(c, Bin::And, x, m)
        };
        let mut packed = Vec::new();
        for (k, (at, n)) in [(0u32, 10u32), (10, 10), (20, 10), (30, 2)]
            .into_iter()
            .enumerate()
        {
            let field = packed_field(self, at, n);
            let uf = self.s.m.cast(c, Cast::UiToFp, field, f32t);
            let max = self.s.m.f32((((1u64 << n) - 1) as f32).to_bits());
            let q = self.s.m.bin(c, Bin::SDiv, uf, max);
            let q = self.as_int(q);
            let v1010102 = self.s.m.select(c, is_unorm, q, field);
            let v111110 = match k {
                3 => one_f,
                _ => {
                    let (at, n) = [(0u32, 11u32), (11, 11), (22, 10)][k];
                    let f = packed_field(self, at, n);
                    let sh = self.s.m.i32(15 - n);
                    let h = self.s.m.bin(c, Bin::Shl, f, sh);
                    let x = self
                        .s
                        .op(c, "legacyF16ToF32", Attr::ReadNone, f32t, 131, &[h]);
                    self.as_int(x)
                }
            };
            packed.push(self.s.m.select(c, is_r11, v111110, v1010102));
        }
        (0..count as usize)
            .map(|k| self.s.m.select(c, is_packed, packed[k], plain[k]))
            .collect()
    }

    /// sRGB to linear of float `x` (as an integer's bits out): x / 12.92 to 0.04045, then
    /// ((x + 0.055) / 1.055) ^ 2.4.
    fn srgb_to_linear(&mut self, x: V) -> V {
        let c = self.cur;
        let k = |l: &mut Self, f: f32| l.s.m.f32(f.to_bits());
        let a = k(self, 0.055);
        let b = k(self, 1.055);
        let t = self.s.m.bin(c, Bin::Add, x, a);
        let t = self.s.m.bin(c, Bin::SDiv, t, b);
        let lg = self.unary(23, t);
        let e = k(self, 2.4);
        let p = self.s.m.bin(c, Bin::Mul, lg, e);
        let pw = self.unary(21, p);
        let d = k(self, 12.92);
        let lin = self.s.m.bin(c, Bin::SDiv, x, d);
        let edge = k(self, 0.04045);
        let small = self.s.m.cmp(c, pred::OLE, x, edge);
        let r = self.s.m.select(c, small, lin, pw);
        self.as_int(r)
    }
}

use super::Attr;
