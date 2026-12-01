//! (El1xr) `VICTORY_BVH_WIDE` (off by default, part of the translation):
//! the box test of [`super`] laid out for fewer live registers and wider
//! node loads, with the same float operations in the same order, so every
//! result dword is the same as with the switch off.
//!
//! - `1`: the four child pointers and the node's first 48 bytes of bounds
//!   (all of a 16-bit node's, the first two boxes of a 32-bit node's) are
//!   read once before the branch on the node's width, and each box is
//!   tested as soon as its six bounds are there. Across the join only the
//!   four results (and the four distances when sorted) stay live, not the
//!   24 widened bounds of the plain test: the walk loops of the title's
//!   ray-traced passes keep fewer registers. The second half of a 128-byte
//!   node is looked up in the current block, after the first two boxes.
//! - `2`: as `1`, and node loads at fixed offsets from a node in title
//!   memory say they are on 16 bytes, so the host reads 16 bytes at a time.
//!   That holds only if every copy of title memory starts on 16 bytes
//!   (`crate::memory` in victory-gpu says so in the log when one does not).
//!
//!
//! With either, a triangle node's 64 bytes are read in four loads and its
//! three vertices picked from them in registers, not read in three loads
//! that wait on the node's vertex byte.
//!
//! The idea (test boxes as their bounds arrive, 16-byte node loads) is from
//! Zirex-alt/VIctory-LockInZRX d526cd14 (GPL-3.0), the triangle vertices
//! from registers from ReTerryDavis/ReVIctory 925ac0a3 (GPL-3.0); the code
//! is ours and keeps this tree's box growing and resident-page checks.

use super::super::Lower;
use super::Attr;
use super::{Bin, NodeAt, Ray, Term, V, bvh, pred, resident_boxes};

#[cfg(test)]
thread_local! {
    /// The tests' override for `VICTORY_BVH_WIDE` ([`wide`]).
    pub(in crate::emit) static TEST_WIDE: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) };
}

/// `VICTORY_BVH_WIDE`: 0 (off), 1 or 2 (see the module).
pub(in crate::emit) fn wide() -> u8 {
    #[cfg(test)]
    if let Some(v) = TEST_WIDE.get() {
        return v;
    }
    static ON: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("VICTORY_BVH_WIDE")
            .ok()
            .and_then(|v| v.trim().parse::<u8>().ok())
            .unwrap_or(0)
            .min(2)
    })
}

impl<'a> Lower<'a> {
    /// Four dwords at `byte` + `offset` of the raw view `handle`, in the
    /// current block; `aligned`: the load says 16 bytes.
    fn bvh_wide_load(&mut self, handle: V, byte: V, offset: u32, aligned: bool) -> [V; 4] {
        let c = self.cur;
        let undef = self.s.m.undef(self.s.t.i32);
        let align = self.s.m.i32(if aligned { 16 } else { 4 });
        let byte = if offset == 0 {
            byte
        } else {
            let k = self.s.m.i32(offset);
            self.s.m.bin(c, Bin::Add, byte, k)
        };
        let mask = self.s.m.i8(0xf);
        let r = self.s.op(
            c,
            "rawBufferLoad.f32",
            Attr::ReadOnly,
            self.s.t.res_ret,
            139,
            &[handle, byte, undef, mask, align],
        );
        std::array::from_fn(|k| {
            let f = self.s.m.extract(c, r, k as u32);
            self.as_int(f)
        })
    }

    /// `count` dwords (a multiple of 4) from `offset`.
    fn bvh_wide_words(
        &mut self,
        handle: V,
        byte: V,
        offset: u32,
        count: u32,
        aligned: bool,
    ) -> Vec<V> {
        (0..count / 4)
            .flat_map(|n| self.bvh_wide_load(handle, byte, offset + 16 * n, aligned))
            .collect()
    }

    /// One box of [`bvh::boxes`] in the current block: its child (or
    /// [`bvh::NONE`]) and its entry distance (or infinity). The operations
    /// and their order are the plain test's ([`super`] `bvh_boxes`).
    fn bvh_wide_box(
        &mut self,
        child: V,
        bx: [V; 6],
        ray: &Ray,
        inverse: [V; 3],
        grow: u32,
        there: Option<V>,
    ) -> (V, V) {
        let c = self.cur;
        let (none, infinity, fzero) = (
            self.s.m.i32(bvh::NONE),
            self.s.m.f32(f32::INFINITY.to_bits()),
            self.s.m.f32(0),
        );
        let (mut near, mut far) = ([fzero; 3], [fzero; 3]);
        for a in 0..3 {
            let bmin = self.bvh_grow_bound(bx[a], grow, false);
            let bmax = self.bvh_grow_bound(bx[3 + a], grow, true);
            let low = self.s.m.bin(c, Bin::Sub, bmin, ray.origin[a]);
            let low = self.s.m.bin(c, Bin::Mul, low, inverse[a]);
            let high = self.s.m.bin(c, Bin::Sub, bmax, ray.origin[a]);
            let high = self.s.m.bin(c, Bin::Mul, high, inverse[a]);
            near[a] = self.binary(36, low, high);
            far[a] = self.binary(35, low, high);
        }
        let enter = self.binary(35, near[0], near[1]);
        let enter = self.binary(35, enter, near[2]);
        let leave = self.binary(36, far[0], far[1]);
        let leave = self.binary(36, leave, far[2]);
        let from = self.binary(35, enter, fzero);
        // Ordered compares: a NaN anywhere is a miss.
        let through = self.s.m.cmp(c, pred::OGE, leave, from);
        let before = self.s.m.cmp(c, pred::OLT, enter, ray.extent);
        let off = self.is_nan_f32(bx[0]);
        let on = self.s.m.bool(true);
        let on = self.s.m.bin(c, Bin::Xor, off, on);
        let hit = self.s.m.bin(c, Bin::And, through, before);
        let hit = self.s.m.bin(c, Bin::And, hit, on);
        let hit = match there {
            Some(t) => self.s.m.bin(c, Bin::And, hit, t),
            None => hit,
        };
        (
            self.s.m.select(c, hit, child, none),
            self.s.m.select(c, hit, enter, infinity),
        )
    }

    /// A triangle node's 16 dwords (five vertices of three, then the
    /// triangles' vertex bytes), in four loads in the current block.
    pub(super) fn bvh_wide_node(&mut self, at: NodeAt) -> Vec<V> {
        let (handle, byte) = match at {
            NodeAt::Buffer { handle, byte } | NodeAt::Memory { handle, byte, .. } => (handle, byte),
        };
        let aligned = wide() >= 2 && matches!(at, NodeAt::Memory { .. });
        self.bvh_wide_words(handle, byte, 0, 16, aligned)
    }

    /// Vertex `vertex` (0 to 4: the vertex maps of `bvh::vertex_map` name
    /// no other) of a triangle node [`Self::bvh_wide_node`] read: its three
    /// dwords, picked in registers.
    pub(super) fn bvh_wide_vertex(&mut self, node: &[V], vertex: V) -> Vec<V> {
        let c = self.cur;
        (0..3)
            .map(|a| {
                let mut v = node[12 + a];
                for n in (0..4).rev() {
                    let k = self.s.m.i32(n);
                    let is = self.s.m.cmp(c, pred::EQ, vertex, k);
                    v = self.s.m.select(c, is, node[3 * n as usize + a], v);
                }
                v
            })
            .collect()
    }

    /// [`super`] `bvh_boxes` under `VICTORY_BVH_WIDE` ([`wide`]): the same
    /// four result dwords. Starts in the current block and leaves
    /// `self.cur` at the block it ends in.
    pub(super) fn bvh_boxes_wide(
        &mut self,
        at: NodeAt,
        kind: V,
        ray: &Ray,
        sort: bool,
        grow: u32,
    ) -> [V; 4] {
        let head = self.cur;
        let (handle, byte) = match at {
            NodeAt::Buffer { handle, byte } | NodeAt::Memory { handle, byte, .. } => (handle, byte),
        };
        // 16-byte loads only from title memory, whose copies the host
        // places (a buffer view of the title's may start anywhere on 4).
        let aligned = wide() >= 2 && matches!(at, NodeAt::Memory { .. });
        let children = self.bvh_wide_words(handle, byte, 0, 4, aligned);
        let first = self.bvh_wide_words(handle, byte, 16, 12, aligned);
        // The inverse direction held finite ([`bvh::boxes`]).
        let (most, least) = (
            self.s.m.f32(f32::MAX.to_bits()),
            self.s.m.f32((-f32::MAX).to_bits()),
        );
        let inverse = ray.inverse.map(|x| {
            let x = self.binary(35, x, least);
            self.binary(36, x, most)
        });
        // A page that is not there reads zeros: with resident boxes no
        // child of it is entered (the last two boxes of a 32-bit node are
        // in its second half, which has its own page).
        let resident = match at {
            NodeAt::Memory { copy, .. } if resident_boxes() => {
                let zero = self.s.m.i32(0);
                Some(self.s.m.cmp(head, pred::NE, copy, zero))
            }
            _ => None,
        };
        let k5 = self.s.m.i32(5);
        let is_wide = self.s.m.cmp(head, pred::EQ, kind, k5);
        let (wide_block, half_block, join) = (
            self.s.m.new_block(),
            self.s.m.new_block(),
            self.s.m.new_block(),
        );
        self.s
            .m
            .terminate(head, Term::CondBr(is_wide, wide_block, half_block));
        // 32-bit floats: boxes 0 and 1 from the first half, then 2 and 3
        // from bytes 64 to 111.
        self.cur = wide_block;
        let mut wide_out = [(children[0], ray.extent); 4];
        for n in 0..2 {
            let bx = std::array::from_fn(|k| self.as_float(first[6 * n + k]));
            wide_out[n] = self.bvh_wide_box(children[n], bx, ray, inverse, grow, resident);
        }
        let (second, tail) = match at {
            NodeAt::Buffer { handle, byte } => {
                (self.bvh_wide_words(handle, byte, 64, 12, false), None)
            }
            NodeAt::Memory { low, high, .. } => {
                // The second half may lie in the next 64 KiB page, in
                // another copy: its own look. Every lane here runs.
                let (low, high) = self.address_plus(low, high, 64);
                let (h2, b2, copy2) = self.bvh_memory(low, high, None);
                (self.bvh_wide_words(h2, b2, 0, 12, aligned), Some(copy2))
            }
        };
        let both = match (resident, tail) {
            (Some(head_there), Some(copy2)) => {
                let c = self.cur;
                let zero = self.s.m.i32(0);
                let tail_there = self.s.m.cmp(c, pred::NE, copy2, zero);
                Some(self.s.m.bin(c, Bin::And, head_there, tail_there))
            }
            _ => None,
        };
        for n in 0..2 {
            let bx = std::array::from_fn(|k| self.as_float(second[6 * n + k]));
            wide_out[2 + n] = self.bvh_wide_box(children[2 + n], bx, ray, inverse, grow, both);
        }
        let wide_end = self.cur;
        self.s.m.terminate(wide_end, Term::Br(join));
        // 16-bit floats: 24 halves in the 12 dwords from byte 16, the low
        // half of a dword first; one box widened at a time.
        self.cur = half_block;
        let (k16, f32t) = (self.s.m.i32(16), self.s.t.f32);
        let mut half_out = [(children[0], ray.extent); 4];
        for n in 0..4 {
            let bx = std::array::from_fn(|k| {
                let index = 6 * n + k;
                let mut h = first[index / 2];
                if index % 2 == 1 {
                    h = self.s.m.bin(half_block, Bin::LShr, h, k16);
                }
                // The conversion reads the low 16 bits.
                self.s.op(
                    half_block,
                    "legacyF16ToF32",
                    Attr::ReadNone,
                    f32t,
                    131,
                    &[h],
                )
            });
            half_out[n] = self.bvh_wide_box(children[n], bx, ray, inverse, grow, resident);
        }
        let half_end = self.cur;
        self.s.m.terminate(half_end, Term::Br(join));
        self.cur = join;
        let i32t = self.s.t.i32;
        let mut ids: [V; 4] = std::array::from_fn(|n| {
            let phi = self.s.m.phi(join, i32t);
            self.s.m.set_phi(
                phi,
                vec![(wide_out[n].0, wide_end), (half_out[n].0, half_end)],
            );
            phi
        });
        if sort {
            let mut distances: [V; 4] = std::array::from_fn(|n| {
                let phi = self.s.m.phi(join, f32t);
                self.s.m.set_phi(
                    phi,
                    vec![(wide_out[n].1, wide_end), (half_out[n].1, half_end)],
                );
                phi
            });
            let c = join;
            for (a, b) in [(0, 1), (2, 3), (0, 2), (1, 3), (1, 2)] {
                let swap = self.s.m.cmp(c, pred::OLT, distances[b], distances[a]);
                let (da, db) = (distances[a], distances[b]);
                distances[a] = self.s.m.select(c, swap, db, da);
                distances[b] = self.s.m.select(c, swap, da, db);
                let (ia, ib) = (ids[a], ids[b]);
                ids[a] = self.s.m.select(c, swap, ib, ia);
                ids[b] = self.s.m.select(c, swap, ia, ib);
            }
        }
        ids
    }
}
