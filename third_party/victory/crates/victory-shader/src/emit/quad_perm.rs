//! `VICTORY_QUAD_PERM_FAST=1` (off by default; shader cache key): a quad read whose pattern is a
//! constant (`quad_perm` of a DPP16 move, a `ds_swizzle_b32` in quad mode) reads only the lanes
//! the pattern names. Before, every such read took all four quad lanes (`quadReadLaneAt` 0..3)
//! and chose among them with four compares and selects, and `VICTORY_QUAD_GUARD` did it again
//! for the active mask. Now `[1,0,3,2]`, `[2,3,0,1]` and `[3,2,1,0]` (0xB1, 0x4E, 0x1B, the
//! derivatives taken by hand) are one `QuadReadAcrossX`, `QuadReadAcrossY` or
//! `QuadReadAcrossDiagonal`; a broadcast is one `quadReadLaneAt`; the identity reads nothing;
//! any other pattern reads each lane it names once. Quad reads reach helper lanes either way.

use super::{Attr, Bin, Lower, V, pred};

/// Whether `VICTORY_QUAD_PERM_FAST=1`.
pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_ON.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_QUAD_PERM_FAST").is_ok_and(|v| v.trim() == "1"))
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

/// The quad lane each quad lane reads under `perm` (two bits per lane, lane 0 lowest).
pub(crate) fn lanes(perm: u8) -> [u8; 4] {
    [0, 1, 2, 3].map(|n| perm >> (2 * n) & 3)
}

/// The `QuadOp` kind that is `perm`, if one is.
fn across(perm: u8) -> Option<u8> {
    match perm {
        0xB1 => Some(0),
        0x4E => Some(1),
        0x1B => Some(2),
        _ => None,
    }
}

impl Lower<'_> {
    /// `x` of the quad lane `perm` names for this lane, through quad reads.
    pub(super) fn quad_pick_perm(&mut self, x: V, perm: u8) -> V {
        let picks = lanes(perm);
        if picks == [0, 1, 2, 3] {
            return x;
        }
        self.s.flags |= super::flags::WAVE_OPS;
        let c = self.cur;
        let i32t = self.s.t.i32;
        if let Some(kind) = across(perm) {
            let kind = self.s.m.i8(kind);
            return self
                .s
                .op(c, "quadOp.i32", Attr::NoUnwind, i32t, 123, &[x, kind]);
        }
        let mut read = [None; 4];
        for &p in &picks {
            if read[usize::from(p)].is_none() {
                let k = self.s.m.i32(u32::from(p));
                read[usize::from(p)] =
                    Some(
                        self.s
                            .op(c, "quadReadLaneAt.i32", Attr::NoUnwind, i32t, 122, &[x, k]),
                    );
            }
        }
        let of = |n: usize| read[usize::from(picks[n])].unwrap();
        if picks.iter().all(|&p| p == picks[0]) {
            return of(0);
        }
        let lane = self.lane_index();
        let three = self.s.m.i32(3);
        let q = self.s.m.bin(c, Bin::And, lane, three);
        let mut r = of(3);
        for n in (0..3).rev() {
            if picks[n] == picks[3] {
                continue;
            }
            let kn = self.s.m.i32(n as u32);
            let is = self.s.m.cmp(c, pred::EQ, q, kn);
            r = self.s.m.select(c, is, of(n), r);
        }
        r
    }

    /// [`Self::quad_pick_perm`] when the switch is on and the pattern is known, else the
    /// read of every quad lane by `src`.
    pub(super) fn quad_pick_by(&mut self, x: V, src: V, perm: Option<u8>) -> V {
        match perm {
            Some(perm) if on() => self.quad_pick_perm(x, perm),
            _ => self.quad_pick(x, src),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn lanes_reads_two_bits_per_lane() {
        assert_eq!(super::lanes(0xE4), [0, 1, 2, 3]);
        assert_eq!(super::lanes(0xB1), [1, 0, 3, 2]);
        assert_eq!(super::lanes(0x4E), [2, 3, 0, 1]);
        assert_eq!(super::lanes(0x1B), [3, 2, 1, 0]);
        assert_eq!(super::lanes(0xAA), [2, 2, 2, 2]);
    }
}
