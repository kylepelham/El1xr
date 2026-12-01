//! (`VICTORY_INTERP_F16_OPSEL=1`, #465) `v_interp_p2_f16` honours its VOP3 destination select,
//! omod and clamp. Without it the 16-bit result always went to the low half of the destination
//! and omod and clamp were dropped, so a program packing two 16-bit inputs into one register
//! (op_sel[3] writing the high half) had the second overwrite the first: on the title's
//! characters, skin and eye inputs shaded with each other's values. With the switch the result
//! is scaled (omod) and clamped in f32, rounded to f16 once, and written to the half op_sel[3]
//! picks, the other half kept (GFX10). Retranslates (shader cache key).
//!
//! The idea of Marvisak/VIctory #1696 (Calvix2k), as hand-ported in
//! real69xaros/victory-lowend-guide `b56cf00e`; written here against our lowering.

use super::{Attr, Bin, Fields, Inst, Lower, Reg, V};

#[cfg(test)]
thread_local! {
    /// Tests: the switch for this thread.
    pub(in crate::emit) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether `v_interp_p2_f16` honours op_sel[3], omod and clamp (`VICTORY_INTERP_F16_OPSEL=1`).
pub fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = FORCED.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_INTERP_F16_OPSEL").is_some_and(|v| v == "1"))
}

/// The VOP3 fields that matter here: (destination high half, omod, clamp).
pub(super) fn fields(inst: &Inst) -> (bool, u8, bool) {
    match &inst.fields {
        Fields::Valu(v) => (v.opsel >> 3 & 1 != 0, v.omod, v.clamp),
        _ => (false, 0, false),
    }
}

impl Lower<'_> {
    /// The dword VGPR `reg` holds after `inst` interpolated the f32 value `f` as a 16-bit
    /// result: omod and clamp applied in f32, rounded to f16, put in the half op_sel[3] picks,
    /// the other half as it was.
    pub(super) fn interp_half(&mut self, inst: &Inst, reg: u8, f: V) -> V {
        let (high, omod, clamp) = fields(inst);
        let c = self.cur;
        let mut f = f;
        if omod != 0 {
            let factor = [1.0f32, 2.0, 4.0, 0.5][usize::from(omod)];
            let k = self.s.m.f32(factor.to_bits());
            f = self.s.m.bin(c, Bin::Mul, f, k);
        }
        if clamp {
            f = self.unary(7, f);
        }
        let i32t = self.s.t.i32;
        let h = self
            .s
            .op(c, "legacyF32ToF16", Attr::ReadNone, i32t, 130, &[f]);
        if !high {
            return self.low_half(inst, reg, h);
        }
        let old = match inst.read(Reg::V(reg)).map(|o| self.i32_of(o)) {
            Some(Ok(o)) => o,
            _ => self.s.m.i32(0),
        };
        let (low, k16) = (self.s.m.i32(0xFFFF), self.s.m.i32(16));
        let old = self.s.m.bin(c, Bin::And, old, low);
        let h = self.s.m.bin(c, Bin::And, h, low);
        let h = self.s.m.bin(c, Bin::Shl, h, k16);
        self.s.m.bin(c, Bin::Or, old, h)
    }
}
