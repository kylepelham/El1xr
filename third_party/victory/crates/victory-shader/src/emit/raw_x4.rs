//! (gpuwaste #512) `VICTORY_RAW_LOAD_X4=1` (off by default; shader cache key): a read of
//! several dwords of a raw buffer (a scalar `s_buffer_load_dwordx4`..`x16` of a constant buffer
//! seen as raw bytes, `VICTORY_PORT_CBV`, or of a table buffer; a vector constant buffer read)
//! is one `rawBufferLoad` of four dwords per four, not one load of one dword each: an
//! `s_buffer_load_dwordx16` is four loads, not sixteen. A tail of fewer than four dwords is
//! read as before.
//!
//! Not the same at the end of a view: a four-dword read that runs past it reads all four as 0
//! where the dword reads would still have read the ones inside it (D3D's bounds check is per
//! access). The title's constant buffers are whole rows of 16 bytes.

use super::{Attr, Bin, Lower, V};

/// Whether `VICTORY_RAW_LOAD_X4=1`.
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_ON.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_RAW_LOAD_X4").is_ok_and(|v| v.trim() == "1"))
}

#[cfg(test)]
thread_local! {
    static TEST_ON: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` with the switch `on` on this thread.
#[cfg(test)]
pub(crate) fn with<T>(on: bool, f: impl FnOnce() -> T) -> T {
    let before = TEST_ON.replace(Some(on));
    let result = f();
    TEST_ON.set(before);
    result
}

impl Lower<'_> {
    /// `count` dwords of raw buffer `h` from byte `addr`, `width` (1 or 4) to a load.
    pub(super) fn raw_dwords_by(&mut self, h: V, addr: V, count: u32, width: u32) -> Vec<V> {
        let c = self.cur;
        let mut out = Vec::with_capacity(count as usize);
        let mut k = 0;
        while k < count {
            let n = if count - k >= width { width } else { 1 };
            let off = self.s.m.i32(4 * k);
            let a = self.s.m.bin(c, Bin::Add, addr, off);
            let mask = self.s.m.i8((1u8 << n) - 1);
            let (u, al) = (self.s.m.undef(self.s.t.i32), self.s.m.i32(4));
            let r = self.s.op(
                c,
                "rawBufferLoad.f32",
                Attr::ReadOnly,
                self.s.t.res_ret,
                139,
                &[h, a, u, mask, al],
            );
            for j in 0..n {
                let x = self.s.m.extract(c, r, j);
                out.push(self.as_int(x));
            }
            k += n;
        }
        out
    }
}
