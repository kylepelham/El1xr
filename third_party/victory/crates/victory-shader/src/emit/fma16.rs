//! (`VICTORY_F16_FMA_ONCE=1`) `v_fma_f16`, `v_fmac_f16` and `v_pk_fma_f16` round once, as the
//! console's fused multiply-add does. They are computed in f32: the product of two halves is
//! exact there (22 significant bits), but the sum rounds to f32 and then again to f16, so a sum
//! just off an f16 halfway point (or, toward zero, just under an f16 value) can land on it in f32
//! and then round the wrong way. With the switch the f32 sum is rounded to odd instead: the
//! rounding error is found exactly (TwoSum: every operand is a multiple of 2^-48, far from f32
//! denormals, and the sum stays below 2^33), and an inexact sum with an even last bit steps one
//! place toward the exact value. A value rounded to odd with two or more spare bits rounds to
//! f16 as the exact value would, in either rounding mode.
//!
//! DXIL has no 16-bit fused multiply-add: `dx.op.Fma` is double only and `FMad` may round its
//! product, so this is done in f32 with or without native 16-bit types. `v_mad_f16` and
//! `v_mac_f16` round the product on the console and are left as they were. Retranslates
//! (shader cache key).

use super::{Bin, Lower, V, pred};

#[cfg(test)]
thread_local! {
    /// Tests: the switch on for this thread.
    pub(in crate::emit) static FORCED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the 16-bit fused multiply-adds round once (`VICTORY_F16_FMA_ONCE=1`).
pub fn on() -> bool {
    #[cfg(test)]
    if FORCED.get() {
        return true;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_F16_FMA_ONCE").is_some_and(|v| v == "1"))
}

impl Lower<'_> {
    /// `a * b + acc` for three halves widened to f32, rounded to odd in f32 so the f16
    /// conversion after it rounds once.
    pub(super) fn fma16_once(&mut self, a: V, b: V, acc: V) -> V {
        let c = self.cur;
        let p = self.s.m.bin(c, Bin::Mul, a, b);
        let s = self.s.m.bin(c, Bin::Add, p, acc);
        // TwoSum: e = (p - (s - bb)) + (acc - bb), bb = s - p; s + e is p + acc exactly.
        let bb = self.s.m.bin(c, Bin::Sub, s, p);
        let pa = self.s.m.bin(c, Bin::Sub, s, bb);
        let pe = self.s.m.bin(c, Bin::Sub, p, pa);
        let ae = self.s.m.bin(c, Bin::Sub, acc, bb);
        let e = self.s.m.bin(c, Bin::Add, pe, ae);
        // Inexact (an infinite or NaN sum leaves e NaN: unordered, kept) with an even last bit.
        let zero = self.s.m.f32(0);
        let lt = self.s.m.cmp(c, pred::OLT, e, zero);
        let gt = self.s.m.cmp(c, pred::OGT, e, zero);
        let inexact = self.s.m.bin(c, Bin::Or, lt, gt);
        let si = self.as_int(s);
        let one = self.s.m.i32(1);
        let low = self.s.m.bin(c, Bin::And, si, one);
        let k0 = self.s.m.i32(0);
        let even = self.s.m.cmp(c, pred::EQ, low, k0);
        let step = self.s.m.bin(c, Bin::And, inexact, even);
        // One place away from zero when e has s's sign, toward zero otherwise (s is not zero:
        // a zero sum of multiples of 2^-48 is exact).
        let ei = self.as_int(e);
        let signs = self.s.m.bin(c, Bin::Xor, si, ei);
        let apart = self.s.m.cmp(c, pred::SLT, signs, k0);
        let minus = self.s.m.i32(-1i32 as u32);
        let d = self.s.m.select(c, apart, minus, one);
        let stepped = self.s.m.bin(c, Bin::Add, si, d);
        let r = self.s.m.select(c, step, stepped, si);
        self.as_float(r)
    }
}
