//! The console's ray-tracing node test, `image_bvh_intersect_ray` and
//! `image_bvh64_intersect_ray`, as inline DXIL: the host has no instruction
//! that tests one ray against one node of the title's own structures.
//!
//! [`crate::bvh`] says what the instruction computes and is the reference:
//! the code made here does the same float operations in the same order
//! (DXIL float operations carry no fast-math flags, so the host may not
//! reorder or fuse them), and the tests in `intersect_tests.rs` run it on
//! the card against the reference.
//!
//! The title's nodes are in title memory, named by address: they are read
//! through the host's copies of title memory ([`Lower::memory`]), one look
//! in its directory per node (two for a 128-byte box node).
//!
//! Shape of the code, under the instruction's lane guard:
//!
//! ```text
//! kind = pointer & 7
//! box (4, 5):  4 child pointers; 24 box floats (kind 5) or 24 halves widened (kind 4);
//!              four slab tests; the sorting network
//! triangle (0-3): the id dword, three vertices at the bytes it names; the watertight test
//! other (6, 7): a triangle miss
//! ```
//!
//! Each lane reads only the dwords its node's kind needs: 28 for a 32-bit
//! box node, 16 for a 16-bit one, 10 for a triangle.

use super::{Attr, Bin, Fields, Inst, Lower, Operand, Reg, Term, V, Why, flags, pred};
use crate::bvh;
use crate::resource::BvhNodes;

#[path = "intersect_wide.rs"]
pub(in crate::emit) mod wide;

#[cfg(test)]
thread_local! {
    /// The tests' stand-in for title memory ([`Lower::bvh_memory`]): a
    /// heap slot holding a raw buffer, and the title address of its first
    /// byte. (The card tests have no host to keep copies of title memory
    /// and their directory.)
    pub(in crate::emit) static TEST_MEMORY: std::cell::Cell<Option<(u32, u64)>> =
        const { std::cell::Cell::new(None) };
    /// The tests' way to translate as with `VICTORY_BVH_NO_HIT=1`
    /// ([`no_hit`]).
    pub(in crate::emit) static TEST_NO_HIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The tests' override for `VICTORY_BVH_RESIDENT_BOXES=1`
    /// ([`resident_boxes`]).
    pub(in crate::emit) static TEST_RESIDENT_BOXES: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
    /// The tests' override for `VICTORY_BVH_NAN_INACTIVE=1` ([`nan_inactive`]).
    pub(in crate::emit) static TEST_NAN_INACTIVE: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
    /// The tests' override for `VICTORY_BVH_DESC_BOUNDS=1` ([`desc_bounds`]).
    pub(in crate::emit) static TEST_DESC_BOUNDS: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

/// Whether a node test answers "no hit" and reads nothing
/// (`VICTORY_BVH_NO_HIT=1`; off by default; never with
/// `VICTORY_BVH_BUILDER=1`, which has the structures built).
///
/// The title's structure builder does not run in the layer unless asked
/// for, and the title's ray-traced passes run all the same: each node test
/// then reads whatever bytes lie where a structure would be, in a walk the
/// title bounds at 65,535 steps a wave. What comes back is not the scene:
/// it differs from launch to launch, and how long a pass runs depends on
/// those bytes. With the switch a box node enters no child and any other
/// node is missed, as in a scene with nothing in it: every ray leaves at
/// its first test, shadow rays find no occluder, and the answer is the same
/// in every run. (The idea is fork pull request #994's, which asks a host
/// word at run time; here it is a translation, since the builder's state
/// does not change during a run of ours.)
pub(in crate::emit) fn no_hit() -> bool {
    #[cfg(test)]
    if TEST_NO_HIT.get() {
        return true;
    }
    std::env::var_os("VICTORY_BVH_NO_HIT").is_some_and(|v| v == "1")
        && std::env::var_os("VICTORY_BVH_BUILDER").is_none_or(|v| v != "1")
}

/// Whether raw-address BVH box tests require the title-memory pages holding
/// each child's pointer and bounds to be resident (`VICTORY_BVH_RESIDENT_BOXES=1`,
/// kelvaroq 0056 after XCL 0fb82c6): a missing directory entry reads as zeros,
/// which a ray through the origin would otherwise accept as a zero-sized box
/// pointing at child 0.
pub(in crate::emit) fn resident_boxes() -> bool {
    #[cfg(test)]
    if let Some(v) = TEST_RESIDENT_BOXES.get() {
        return v;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("VICTORY_BVH_RESIDENT_BOXES").is_some_and(|v| v == "1")
    })
}

/// Whether BVH node tests treat lanes with NaN extent/origin/direction/inverse
/// or infinite origin as inactive misses (`VICTORY_BVH_NAN_INACTIVE=1`, off by
/// default): without it, DXIL `FMax(NaN, -FLT_MAX)` turns a NaN-deactivated
/// lane's inverse direction into `-FLT_MAX`, letting it intersect garbage AABBs.
pub(in crate::emit) fn nan_inactive() -> bool {
    #[cfg(test)]
    if let Some(v) = TEST_NAN_INACTIVE.get() {
        return v;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("VICTORY_BVH_NAN_INACTIVE").is_some_and(|v| v == "1")
    })
}

/// Whether BVH node tests honor the RDNA2 descriptor's 8-bit ULP box growing
/// amount (bits 62:55) and 42-bit node-count-minus-1 size bound (bits 105:64)
/// (`VICTORY_BVH_DESC_BOUNDS=1`, off by default).
pub(in crate::emit) fn desc_bounds() -> bool {
    #[cfg(test)]
    if let Some(v) = TEST_DESC_BOUNDS.get() {
        return v;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("VICTORY_BVH_DESC_BOUNDS").is_some_and(|v| v == "1")
    })
}

/// Where the instruction's node is.
#[derive(Clone, Copy)]
enum NodeAt {
    /// At this byte of a raw buffer of the host.
    Buffer { handle: V, byte: V },
    /// In title memory: the raw view of the host copy holding the node's
    /// first 64 bytes and the node's byte in it ([`Lower::bvh_memory`]),
    /// and the node's address, for the second half of a 128-byte node.
    Memory {
        handle: V,
        byte: V,
        low: V,
        high: V,
        copy: V,
    },
}

/// The ray operands, as floats.
struct Ray {
    extent: V,
    origin: [V; 3],
    direction: [V; 3],
    inverse: [V; 3],
}

impl<'a> Lower<'a> {
    /// `image_bvh_intersect_ray` and `image_bvh64_intersect_ray`.
    pub(super) fn bvh(&mut self, inst: &Inst, b: usize, i: usize) -> Result<(), Why> {
        let Fields::Image {
            data,
            addr,
            rsrc,
            dmask,
            a16,
            d16,
            tfe,
            lwe,
            ..
        } = &inst.fields
        else {
            unreachable!()
        };
        if *a16 || *d16 || *tfe || *lwe || *dmask != 0xf {
            return Err("a ray-tracing node test with 16-bit operands or a partial result");
        }
        let wide = inst.name() == "image_bvh64_intersect_ray";
        // Operand VGPRs in order: the node pointer (two dwords in the
        // 64-bit form), the ray's extent, origin, direction and inverse
        // direction.
        let mut regs = Vec::new();
        for a in addr {
            if let Operand::Vector { reg, dwords } = *a {
                regs.extend((0..dwords).map(|k| reg + k));
            }
        }
        if regs.len() != if wide { 12 } else { 11 } {
            return Err("a ray-tracing node test's operands");
        }
        let Operand::Vector { reg: dst, .. } = *data else {
            return Err("a ray-tracing node test's result");
        };
        let site = (b, i);
        let nodes = self
            .x
            .res
            .bvh
            .iter()
            .find(|n| n.0 == site)
            .map(|n| n.1)
            .ok_or("an untracked ray-tracing structure")?;
        if let BvhNodes::Native(marker) = nodes {
            // A splice's ray query: the ray's origin, direction and extent,
            // and the instance mask and minimum distance where the node
            // pointer goes; the inverse direction is not read.
            let guard = self.guard(b, i)?;
            let mask = inst.read(Reg::V(regs[0])).ok_or("an unread operand")?;
            let mask = self.i32_of(mask)?;
            let tmin = inst.read(Reg::V(regs[1])).ok_or("an unread operand")?;
            let tmin = self.i32_of(tmin)?;
            let mut raw = [mask; 9];
            raw[1] = tmin;
            let tmin = self.as_float(tmin);
            let mut x = Vec::with_capacity(7);
            for (k, &r) in regs[1 + usize::from(wide)..8 + usize::from(wide)].iter().enumerate() {
                let v = inst.read(Reg::V(r)).ok_or("an unread operand")?;
                let v = self.i32_of(v)?;
                raw[2 + k] = v;
                x.push(self.as_float(v));
            }
            let key = super::glass_query::RayKey {
                near: marker.near,
                ray: raw,
                lanes: self.x.st.guards[b][i],
            };
            self.glass_query(
                inst,
                dst,
                guard,
                marker,
                mask,
                tmin,
                [x[1], x[2], x[3]],
                [x[4], x[5], x[6]],
                x[0],
                key,
            );
            return Ok(());
        }
        let (sort, barycentrics, grow) = match nodes {
            BvhNodes::Native(_) => unreachable!("the marker returned above"),
            BvhNodes::Resource => (true, true, 0),
            BvhNodes::Memory { word1, word3 } => (
                word1 & bvh::BOX_SORT != 0,
                word3 & bvh::RETURN_BARYCENTRICS != 0,
                if desc_bounds() { bvh::box_grow(word1) } else { 0 },
            ),
        };
        if !barycentrics {
            // Mode 0 returns a triangle id and a hit status in the last two
            // dwords; no program of the title asks for it.
            return Err("a ray-tracing structure that returns triangle ids");
        }
        let guard = self.guard(b, i)?;
        let mut x = Vec::with_capacity(regs.len());
        for &r in &regs {
            let v = inst.read(Reg::V(r)).ok_or("an unread operand")?;
            x.push(self.i32_of(v)?);
        }
        let pointer = x[0];
        let pointer_high = wide.then(|| x[1]);
        let f: Vec<V> = x[1 + usize::from(wide)..]
            .iter()
            .map(|&v| self.as_float(v))
            .collect();
        let ray = Ray {
            extent: f[0],
            origin: [f[1], f[2], f[3]],
            direction: [f[4], f[5], f[6]],
            inverse: [f[7], f[8], f[9]],
        };
        let c = self.cur;
        if no_hit() || crate::emit::hit_only::missed() {
            // No structures: a box enters no child, anything else is
            // missed ([`no_hit`]). Nothing is read, and nothing asked of
            // the directory of title memory.
            let (k4, k6) = (self.s.m.i32(4), self.s.m.i32(6));
            let pair = self.s.m.bin(c, Bin::And, pointer, k6);
            let is_box = self.s.m.cmp(c, pred::EQ, pair, k4);
            let none = self.s.m.i32(bvh::NONE);
            if no_hit() && super::super::shadow_blocked::active() {
                // `VICTORY_SHADOW_RAYS_BLOCKED=1`: a shadow ray program's rays are occluded, as
                // the title's own structures would have them in shade. A box enters one child,
                // a triangle that every triangle test hits just short of the ray's end;
                // instances and procedural nodes are missed. Nothing is read.
                use super::super::shadow_blocked::{OCCLUDER, OCCLUDER_AT};
                let k7 = self.s.m.i32(7);
                let kind = self.s.m.bin(c, Bin::And, pointer, k7);
                let is_triangle = self.s.m.cmp(c, pred::IULT, kind, k4);
                let at = self.s.m.f32(OCCLUDER_AT.to_bits());
                let t = self.s.m.bin(c, Bin::Mul, ray.extent, at);
                let far = self.s.m.f32(1e38f32.to_bits());
                let near = self.s.m.cmp(c, pred::OLT, t, far);
                let t = self.s.m.select(c, near, t, far);
                let t = self.as_int(t);
                let hit = [1.0f32, 0.25, 0.25].map(|f| self.s.m.i32(f.to_bits()));
                let child = self.s.m.i32(OCCLUDER);
                let boxes = [child, none, none, none];
                let triangle = [t, hit[0], hit[1], hit[2]];
                for k in 0..4 {
                    let miss = self.s.m.i32(bvh::MISS[k].to_bits());
                    let leaf = self.s.m.select(c, is_triangle, triangle[k], miss);
                    let r = self.s.m.select(c, is_box, boxes[k], leaf);
                    self.write(inst, Reg::V(dst + k as u8), r, guard);
                }
                return Ok(());
            }
            let _ = &ray;
            for (k, miss) in bvh::MISS.into_iter().enumerate() {
                let miss = self.s.m.i32(miss.to_bits());
                let r = self.s.m.select(c, is_box, none, miss);
                self.write(inst, Reg::V(dst + k as u8), r, guard);
            }
            return Ok(());
        }
        let mut force_miss = nan_inactive().then(|| self.bvh_ray_inactive(&ray));
        let mut mem_addr = None;
        let mut at_direct = None;
        match nodes {
            BvhNodes::Resource => {
                let src = self
                    .descriptors
                    .get(&(site, false))
                    .copied()
                    .ok_or("an untracked ray-tracing structure")?;
                let handle = self.handle(site, src, false, (11, 0))?;
                // (pointer >> 3) << 6 from the buffer's start.
                let (kind_bits, k3) = (self.s.m.i32(!7), self.s.m.i32(3));
                let byte = self.s.m.bin(c, Bin::And, pointer, kind_bits);
                let byte = self.s.m.bin(c, Bin::Shl, byte, k3);
                at_direct = Some(NodeAt::Buffer { handle, byte });
            }
            BvhNodes::Native(_) => unreachable!("the marker returned above"),
            BvhNodes::Memory { .. } => {
                let Operand::Scalar { code, .. } = *rsrc else {
                    return Err("a ray-tracing structure descriptor not in SGPRs");
                };
                let nwords = if desc_bounds() { 4 } else { 2 };
                let mut words = [pointer; 4];
                for (k, w) in words[..nwords].iter_mut().enumerate() {
                    let v = inst
                        .read(Reg::S(code + k as u8))
                        .ok_or("an unread operand")?;
                    *w = self.i32_of(v)?;
                }
                if desc_bounds() {
                    let oob = self.bvh_out_of_bounds(words[2], words[3], pointer, pointer_high);
                    force_miss = Some(match force_miss {
                        Some(prev) => self.s.m.bin(c, Bin::Or, prev, oob),
                        None => oob,
                    });
                }
                let (low, high) = self.bvh_address(words[0], words[1], pointer, pointer_high);
                if force_miss.is_some() {
                    // Defer the directory lookup into the active branch so
                    // inactive or out-of-bounds lanes never read or fault.
                    mem_addr = Some((low, high));
                } else {
                    // One look for the node's copy, before the branches: a
                    // node is 64 bytes on 64, so its first half lies in one
                    // 64 KiB page whatever its kind.
                    let (handle, byte, copy) = self.bvh_memory(low, high, guard);
                    at_direct = Some(NodeAt::Memory {
                        handle,
                        byte,
                        low,
                        high,
                        copy,
                    });
                }
            }
        }
        let zero = self.s.m.i32(0);
        let gate = self.begin_guarded(guard);
        let head = self.cur;
        let (k4, k6, k7) = (self.s.m.i32(4), self.s.m.i32(6), self.s.m.i32(7));
        let kind = self.s.m.bin(head, Bin::And, pointer, k7);
        let pair = self.s.m.bin(head, Bin::And, pointer, k6);
        let is_box = self.s.m.cmp(head, pred::EQ, pair, k4);
        let is_triangle = self.s.m.cmp(head, pred::IULT, kind, k4);
        let (box_block, leaf_block) = (self.s.m.new_block(), self.s.m.new_block());
        let (triangle_block, join) = (self.s.m.new_block(), self.s.m.new_block());
        let (at, miss_edge) = if let Some(miss_cond) = force_miss {
            let (miss_block, active_block) = (self.s.m.new_block(), self.s.m.new_block());
            self.s
                .m
                .terminate(head, Term::CondBr(miss_cond, miss_block, active_block));
            self.cur = miss_block;
            let none = self.s.m.i32(bvh::NONE);
            let forced: [V; 4] = bvh::MISS.map(|f| {
                let miss = self.s.m.i32(f.to_bits());
                self.s.m.select(miss_block, is_box, none, miss)
            });
            self.s.m.terminate(miss_block, Term::Br(join));
            self.cur = active_block;
            let at = match (at_direct, mem_addr) {
                (Some(at), _) => at,
                (None, Some((low, high))) => {
                    let (handle, byte, copy) = self.bvh_memory(low, high, None);
                    NodeAt::Memory {
                        handle,
                        byte,
                        low,
                        high,
                        copy,
                    }
                }
                (None, None) => unreachable!(),
            };
            let active_end = self.cur;
            self.s
                .m
                .terminate(active_end, Term::CondBr(is_box, box_block, leaf_block));
            (at, Some((forced, miss_block)))
        } else {
            self.s
                .m
                .terminate(head, Term::CondBr(is_box, box_block, leaf_block));
            (at_direct.expect("NodeAt"), None)
        };
        self.s
            .m
            .terminate(leaf_block, Term::CondBr(is_triangle, triangle_block, join));
        self.cur = box_block;
        let boxes = self.bvh_boxes(at, kind, &ray, sort, grow);
        let box_end = self.cur;
        self.s.m.terminate(box_end, Term::Br(join));
        self.cur = triangle_block;
        let triangle = self.bvh_triangle(at, kind, &ray);
        let triangle_end = self.cur;
        self.s.m.terminate(triangle_end, Term::Br(join));
        self.cur = join;
        // Kinds 6 and 7 (an instance, a procedural primitive): not known
        // what the console returns; the title's programs do not read it.
        let other = bvh::MISS.map(|f| self.s.m.i32(f.to_bits()));
        let i32t = self.s.t.i32;
        let mut results = Vec::with_capacity(4);
        for k in 0..4 {
            let phi = self.s.m.phi(join, i32t);
            let mut incoming = vec![
                (boxes[k], box_end),
                (triangle[k], triangle_end),
                (other[k], leaf_block),
            ];
            if let Some((forced, miss_block)) = miss_edge {
                incoming.push((forced[k], miss_block));
            }
            self.s.m.set_phi(phi, incoming);
            results.push((phi, zero));
        }
        let results = self.end_guarded(gate, &results);
        for (k, &r) in results.iter().enumerate() {
            self.write(inst, Reg::V(dst + k as u8), r, guard);
        }
        Ok(())
    }

    /// Title memory at `low`/`high` for a node's bytes: the raw view of the
    /// host copy holding the address and the byte in that view
    /// ([`Lower::memory`]: a page the host has no copy of reads zeros and
    /// is left for the host to fetch, for lanes that run).
    fn bvh_memory(&mut self, low: V, high: V, guard: Option<V>) -> (V, V, V) {
        #[cfg(test)]
        if let Some((slot, base)) = TEST_MEMORY.get() {
            // The buffer at heap slot `slot` holds the bytes from title
            // address `base` on; any other address reads past its end,
            // which is zeros.
            let c = self.cur;
            let slot = self.s.m.i32(slot);
            let handle = self.s.heap_handle(c, slot, false, false, (11, 0));
            let (base_low, base_high) =
                (self.s.m.i32(base as u32), self.s.m.i32((base >> 32) as u32));
            let at = self.s.m.bin(c, Bin::Sub, low, base_low);
            let in_low = self.s.m.cmp(c, pred::IUGE, low, base_low);
            let in_high = self.s.m.cmp(c, pred::EQ, high, base_high);
            let inside = self.s.m.bin(c, Bin::And, in_low, in_high);
            let outside = self.s.m.i32(0xffff_ff00);
            let at = self.s.m.select(c, inside, at, outside);
            let (one, zero) = (self.s.m.i32(1), self.s.m.i32(0));
            let copy = self.s.m.select(c, inside, one, zero);
            return (handle, at, copy);
        }
        self.memory_entry(low, high, guard)
    }

    /// `count` dwords of the node from its byte `base` + `offset` (`base`
    /// computed, `offset` fixed; none of the node's bytes past 127), read
    /// four at a time.
    fn bvh_node_words(&mut self, at: NodeAt, base: Option<V>, offset: u32, count: u32) -> Vec<V> {
        self.bvh_words_and_tail(at, base, offset, count).0
    }

    /// Also returns the directory's copy number when the read crosses
    /// byte 64 of a node in title memory. Box32 keeps its last two child
    /// bounds there. The first two bounds end exactly at byte 64.
    fn bvh_words_and_tail(
        &mut self,
        at: NodeAt,
        base: Option<V>,
        offset: u32,
        count: u32,
    ) -> (Vec<V>, Option<V>) {
        let c = self.cur;
        let (undef, align) = (self.s.m.undef(self.s.t.i32), self.s.m.i32(4));
        // The second half of a 128-byte node may lie in the next 64 KiB
        // page, which may be in another copy: its own look, made once.
        let mut second = None;
        let mut out = Vec::with_capacity(count as usize);
        for start in (0..count).step_by(4) {
            let n = (count - start).min(4);
            let node_byte = offset + 4 * start;
            let (handle, mut byte) = match at {
                NodeAt::Buffer { handle, byte } => (handle, byte),
                NodeAt::Memory { handle, byte, .. } if node_byte < 64 => (handle, byte),
                NodeAt::Memory { low, high, .. } => {
                    let (handle, byte, _) = *second.get_or_insert_with(|| {
                        let (low, high) = self.address_plus(low, high, 64);
                        // Every lane in this block runs the instruction.
                        let (handle, byte, copy) = self.bvh_memory(low, high, None);
                        let k64 = self.s.m.i32(64);
                        (handle, self.s.m.bin(c, Bin::Sub, byte, k64), copy)
                    });
                    (handle, byte)
                }
            };
            if let Some(b) = base {
                byte = self.s.m.bin(c, Bin::Add, byte, b);
            }
            let k = self.s.m.i32(node_byte);
            let byte = self.s.m.bin(c, Bin::Add, byte, k);
            let mask = self.s.m.i8((1u8 << n) - 1);
            let r = self.s.op(
                c,
                "rawBufferLoad.f32",
                Attr::ReadOnly,
                self.s.t.res_ret,
                139,
                &[handle, byte, undef, mask, align],
            );
            for k in 0..n {
                let f = self.s.m.extract(c, r, k);
                out.push(self.as_int(f));
            }
        }
        (out, second.map(|(_, _, copy)| copy))
    }

    /// The node's title address, [`bvh::node_address`]: the descriptor's
    /// base (dword 0 and the low byte of dword 1, in 256-byte units) plus
    /// `(pointer >> 3) << 6`.
    fn bvh_address(&mut self, word0: V, word1: V, pointer: V, pointer_high: Option<V>) -> (V, V) {
        let c = self.cur;
        let i64t = self.s.m.int(64);
        let (zero, byte) = (self.s.m.i32(0), self.s.m.i32(0xff));
        let base_high = self.s.m.bin(c, Bin::And, word1, byte);
        let base = self.join64(word0, base_high);
        let k8 = self.s.m.int_const(i64t, 8);
        let base = self.s.m.bin(c, Bin::Shl, base, k8);
        let p = self.join64(pointer, pointer_high.unwrap_or(zero));
        let (k3, k6) = (self.s.m.int_const(i64t, 3), self.s.m.int_const(i64t, 6));
        let p = self.s.m.bin(c, Bin::LShr, p, k3);
        let p = self.s.m.bin(c, Bin::Shl, p, k6);
        let a = self.s.m.bin(c, Bin::Add, base, p);
        self.s.flags |= flags::INT64;
        self.split64(a)
    }

    /// Per RDNA2 BVH spec: true when any ray extent/origin/direction/inverse
    /// component is NaN or any origin component is infinite (`VICTORY_BVH_NAN_INACTIVE=1`).
    fn bvh_ray_inactive(&mut self, ray: &Ray) -> V {
        let c = self.cur;
        let exp_mask = self.s.m.i32(0x7f80_0000);
        let mut bad = self.is_nan_f32(ray.extent);
        for &o in &ray.origin {
            let bits = self.as_int(o);
            let exp = self.s.m.bin(c, Bin::And, bits, exp_mask);
            let nonfinite = self.s.m.cmp(c, pred::EQ, exp, exp_mask);
            bad = self.s.m.bin(c, Bin::Or, bad, nonfinite);
        }
        for &d in &ray.direction {
            let nan = self.is_nan_f32(d);
            bad = self.s.m.bin(c, Bin::Or, bad, nan);
        }
        for &inv in &ray.inverse {
            let nan = self.is_nan_f32(inv);
            bad = self.s.m.bin(c, Bin::Or, bad, nan);
        }
        bad
    }

    /// True when the node pointer lies past the BVH descriptor's 42-bit size
    /// field (`VICTORY_BVH_DESC_BOUNDS=1`): 128-byte box32 needs `idx < size`,
    /// 64-byte nodes need `idx <= size`.
    fn bvh_out_of_bounds(&mut self, word2: V, word3: V, pointer: V, pointer_high: Option<V>) -> V {
        let c = self.cur;
        let i64t = self.s.m.int(64);
        let zero = self.s.m.i32(0);
        let p = self.join64(pointer, pointer_high.unwrap_or(zero));
        let k3 = self.s.m.int_const(i64t, 3);
        let idx = self.s.m.bin(c, Bin::LShr, p, k3);
        let mask = self.s.m.i32(bvh::SIZE_HIGH_MASK);
        let size_hi = self.s.m.bin(c, Bin::And, word3, mask);
        let size = self.join64(word2, size_hi);
        let (k7, k5) = (self.s.m.i32(7), self.s.m.i32(5));
        let kind = self.s.m.bin(c, Bin::And, pointer, k7);
        let is_box32 = self.s.m.cmp(c, pred::EQ, kind, k5);
        let oob_64 = self.s.m.cmp(c, pred::IUGT, idx, size);
        let oob_128 = self.s.m.cmp(c, pred::IUGE, idx, size);
        self.s.flags |= flags::INT64;
        self.s.m.select(c, is_box32, oob_128, oob_64)
    }

    /// Expands a finite AABB coordinate outward by `grow` ULPs ([`bvh::grow_min`] /
    /// [`bvh::grow_max`]), leaving NaN/Inf untouched.
    fn bvh_grow_bound(&mut self, x: V, grow: u32, up: bool) -> V {
        if grow == 0 {
            return x;
        }
        let c = self.cur;
        let bits = self.as_int(x);
        let exp_mask = self.s.m.i32(0x7f80_0000);
        let exp = self.s.m.bin(c, Bin::And, bits, exp_mask);
        let finite = self.s.m.cmp(c, pred::NE, exp, exp_mask);
        let sign_bit = self.s.m.i32(0x8000_0000);
        let zero = self.s.m.i32(0);
        let mag_mask = self.s.m.i32(0x7fff_ffff);
        let is_neg_zero = self.s.m.cmp(c, pred::EQ, bits, sign_bit);
        let u = self.s.m.select(c, is_neg_zero, zero, bits);
        let neg = self.s.m.cmp(c, pred::IUGE, u, sign_bit);
        let mag = self.s.m.bin(c, Bin::And, u, mag_mask);
        let key_neg = self.s.m.bin(c, Bin::Sub, sign_bit, mag);
        let key_pos = self.s.m.bin(c, Bin::Add, sign_bit, u);
        let key = self.s.m.select(c, neg, key_neg, key_pos);
        let g = self.s.m.i32(grow);
        let key = if up {
            let moved = self.s.m.bin(c, Bin::Add, key, g);
            let hi = self.s.m.i32(0xff7f_ffff);
            let over = self.s.m.cmp(c, pred::IUGT, moved, hi);
            self.s.m.select(c, over, hi, moved)
        } else {
            let moved = self.s.m.bin(c, Bin::Sub, key, g);
            let lo = self.s.m.i32(0x0080_0001);
            let under = self.s.m.cmp(c, pred::IULT, moved, lo);
            self.s.m.select(c, under, lo, moved)
        };
        let nonneg = self.s.m.cmp(c, pred::IUGE, key, sign_bit);
        let out_pos = self.s.m.bin(c, Bin::Sub, key, sign_bit);
        let out_neg_mag = self.s.m.bin(c, Bin::Sub, sign_bit, key);
        let out_neg = self.s.m.bin(c, Bin::Or, sign_bit, out_neg_mag);
        let out_bits = self.s.m.select(c, nonneg, out_pos, out_neg);
        let out_bits = self.s.m.select(c, finite, out_bits, bits);
        self.as_float(out_bits)
    }

    /// The box test ([`bvh::boxes`]): four result dwords. Starts in the
    /// current block and leaves `self.cur` at the block it ends in.
    fn bvh_boxes(&mut self, at: NodeAt, kind: V, ray: &Ray, sort: bool, grow: u32) -> [V; 4] {
        if wide::wide() > 0 {
            return self.bvh_boxes_wide(at, kind, ray, sort, grow);
        }
        let head = self.cur;
        let children = self.bvh_node_words(at, None, 0, 4);
        let k5 = self.s.m.i32(5);
        let wide = self.s.m.cmp(head, pred::EQ, kind, k5);
        let (wide_block, half_block) = (self.s.m.new_block(), self.s.m.new_block());
        let join = self.s.m.new_block();
        self.s
            .m
            .terminate(head, Term::CondBr(wide, wide_block, half_block));
        // 32-bit floats: 24 dwords from byte 16.
        self.cur = wide_block;
        let k16 = self.s.m.i32(16);
        let (words, tail_copy) = self.bvh_words_and_tail(at, None, 16, 24);
        let floats: Vec<V> = words.iter().map(|&w| self.as_float(w)).collect();
        self.s.m.terminate(wide_block, Term::Br(join));
        // 16-bit floats: 24 halves in 12 dwords from byte 16, the low half
        // of a dword first.
        self.cur = half_block;
        let words = self.bvh_node_words(at, None, 16, 12);
        let f32t = self.s.t.f32;
        let mut halves = Vec::with_capacity(24);
        for n in 0..24 {
            let mut h = words[n / 2];
            if n % 2 == 1 {
                h = self.s.m.bin(half_block, Bin::LShr, h, k16);
            }
            // The conversion reads the low 16 bits.
            halves.push(self.s.op(
                half_block,
                "legacyF16ToF32",
                Attr::ReadNone,
                f32t,
                131,
                &[h],
            ));
        }
        self.s.m.terminate(half_block, Term::Br(join));
        self.cur = join;
        // All pointers are in the head. Box16 keeps every bound there too.
        // Box32 can still visit children 0 and 1 if only its tail is missing.
        let resident = match (at, tail_copy) {
            (NodeAt::Memory { copy, .. }, Some(tail)) if resident_boxes() => {
                let bounds = self.s.m.phi(join, self.s.t.i32);
                self.s
                    .m
                    .set_phi(bounds, vec![(tail, wide_block), (copy, half_block)]);
                let zero = self.s.m.i32(0);
                let head = self.s.m.cmp(join, pred::NE, copy, zero);
                let bounds = self.s.m.cmp(join, pred::NE, bounds, zero);
                let both = self.s.m.bin(join, Bin::And, head, bounds);
                Some([head, head, both, both])
            }
            _ => None,
        };
        let mut coords = Vec::with_capacity(24);
        for n in 0..24 {
            let phi = self.s.m.phi(join, f32t);
            self.s
                .m
                .set_phi(phi, vec![(floats[n], wide_block), (halves[n], half_block)]);
            coords.push(phi);
        }
        // The inverse direction held finite ([`bvh::boxes`]).
        let (most, least) = (
            self.s.m.f32(f32::MAX.to_bits()),
            self.s.m.f32((-f32::MAX).to_bits()),
        );
        let inverse = ray.inverse.map(|x| {
            let x = self.binary(35, x, least);
            self.binary(36, x, most)
        });
        let c = join;
        let (none, infinity, fzero) = (
            self.s.m.i32(bvh::NONE),
            self.s.m.f32(f32::INFINITY.to_bits()),
            self.s.m.f32(0),
        );
        let mut ids = [none; 4];
        let mut distances = [infinity; 4];
        for n in 0..4 {
            let bx = &coords[6 * n..6 * n + 6];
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
            // An inverted box, missed when asked ([`bvh::inverted_miss`], #3067).
            let hit = if bvh::inverted_miss() {
                let mut inverted = self.s.m.cmp(c, pred::OGT, bx[0], bx[3]);
                for a in 1..3 {
                    let past = self.s.m.cmp(c, pred::OGT, bx[a], bx[3 + a]);
                    inverted = self.s.m.bin(c, Bin::Or, inverted, past);
                }
                let ordered = self.s.m.bin(c, Bin::Xor, inverted, on);
                self.s.m.bin(c, Bin::And, hit, ordered)
            } else {
                hit
            };
            let hit = match resident {
                Some(available) => self.s.m.bin(c, Bin::And, hit, available[n]),
                None => hit,
            };
            ids[n] = self.s.m.select(c, hit, children[n], none);
            distances[n] = self.s.m.select(c, hit, enter, infinity);
        }
        if sort {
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

    /// The triangle test ([`bvh::triangle`] of [`bvh::triangle_vertices`]):
    /// four result dwords, made in the current block.
    fn bvh_triangle(&mut self, at: NodeAt, kind: V, ray: &Ray) -> [V; 4] {
        let c = self.cur;
        let k = |l: &mut Self, v: u32| l.s.m.i32(v);
        // The triangle's byte of the dword at byte 60: which of its
        // vertices barycentric I and J weigh.
        // `VICTORY_BVH_WIDE`: the node's 64 bytes in four loads, the
        // vertices picked from them ([`wide`]).
        let node = (wide::wide() > 0).then(|| self.bvh_wide_node(at));
        let id = match &node {
            Some(words) => words[15],
            None => self.bvh_node_words(at, None, 60, 1)[0],
        };
        let (k2, k3, k12, k15) = (k(self, 2), k(self, 3), k(self, 12), k(self, 15));
        let shift = self.s.m.bin(c, Bin::Shl, kind, k3);
        let id = self.s.m.bin(c, Bin::LShr, id, shift);
        let i = self.s.m.bin(c, Bin::And, id, k3);
        let j = self.s.m.bin(c, Bin::LShr, id, k2);
        let j = self.s.m.bin(c, Bin::And, j, k3);
        let first = self.s.m.bin(c, Bin::Sub, k3, i);
        let first = self.s.m.bin(c, Bin::Sub, first, j);
        let first = self.s.m.bin(c, Bin::And, first, k3);
        // The node's vertices the triangle is made of, four bits each.
        let (k0, k1) = (k(self, 0), k(self, 1));
        let maps: [V; 4] = std::array::from_fn(|n| k(self, bvh::vertex_map(n as u32)));
        let (is0, is1, is2) = (
            self.s.m.cmp(c, pred::EQ, kind, k0),
            self.s.m.cmp(c, pred::EQ, kind, k1),
            self.s.m.cmp(c, pred::EQ, kind, k2),
        );
        let map = self.s.m.select(c, is2, maps[2], maps[3]);
        let map = self.s.m.select(c, is1, maps[1], map);
        let map = self.s.m.select(c, is0, maps[0], map);
        let mut p = Vec::with_capacity(3);
        for n in [first, i, j] {
            let nibble = self.s.m.bin(c, Bin::Shl, n, k2);
            let vertex = self.s.m.bin(c, Bin::LShr, map, nibble);
            let vertex = self.s.m.bin(c, Bin::And, vertex, k15);
            let words = match &node {
                Some(words) => self.bvh_wide_vertex(words, vertex),
                None => {
                    let byte = self.s.m.bin(c, Bin::Mul, vertex, k12);
                    self.bvh_node_words(at, Some(byte), 0, 3)
                }
            };
            // Relative to the ray's origin.
            let r: Vec<V> = (0..3)
                .map(|a| {
                    let f = self.as_float(words[a]);
                    self.s.m.bin(c, Bin::Sub, f, ray.origin[a])
                })
                .collect();
            p.push([r[0], r[1], r[2]]);
        }
        // The ray's largest axis z, and x and y after it in an order that
        // keeps the winding.
        let fzero = self.s.m.f32(0);
        let size = ray.direction.map(|d| self.unary(6, d));
        let xy = self.s.m.cmp(c, pred::OGE, size[0], size[1]);
        let xz = self.s.m.cmp(c, pred::OGE, size[0], size[2]);
        let yz = self.s.m.cmp(c, pred::OGE, size[1], size[2]);
        let z0 = self.s.m.bin(c, Bin::And, xy, xz);
        let on = self.s.m.bool(true);
        let not_xy = self.s.m.bin(c, Bin::Xor, xy, on);
        let z1 = self.s.m.bin(c, Bin::And, not_xy, yz);
        // Component (kz + n) % 3 of `q`.
        let pick = |l: &mut Self, q: [V; 3], n: usize| {
            let rest = l.s.m.select(c, z1, q[(1 + n) % 3], q[(2 + n) % 3]);
            l.s.m.select(c, z0, q[n % 3], rest)
        };
        let dz = pick(self, ray.direction, 0);
        let backwards = self.s.m.cmp(c, pred::OLT, dz, fzero);
        // (x, y, z) of `q`: the two after the largest axis, swapped for a
        // ray that runs backwards along it.
        let axes = |l: &mut Self, q: [V; 3]| {
            let (x, y) = (pick(l, q, 1), pick(l, q, 2));
            [
                l.s.m.select(c, backwards, y, x),
                l.s.m.select(c, backwards, x, y),
                pick(l, q, 0),
            ]
        };
        let d = axes(self, ray.direction);
        let sz = pick(self, ray.inverse, 0);
        let sx = self.s.m.bin(c, Bin::Mul, d[0], sz);
        let sy = self.s.m.bin(c, Bin::Mul, d[1], sz);
        let mut sheared = Vec::with_capacity(3);
        for r in p {
            let r = axes(self, r);
            let x = self.s.m.bin(c, Bin::Mul, sx, r[2]);
            let x = self.s.m.bin(c, Bin::Sub, r[0], x);
            let y = self.s.m.bin(c, Bin::Mul, sy, r[2]);
            let y = self.s.m.bin(c, Bin::Sub, r[1], y);
            let z = self.s.m.bin(c, Bin::Mul, sz, r[2]);
            sheared.push((x, y, z));
        }
        let [(ax, ay, az), (bx, by, bz), (cx, cy, cz)] = sheared[..] else {
            unreachable!()
        };
        // p * q - r * s.
        let cross = |l: &mut Self, p: V, q: V, r: V, s: V| {
            let a = l.s.m.bin(c, Bin::Mul, p, q);
            let b = l.s.m.bin(c, Bin::Mul, r, s);
            l.s.m.bin(c, Bin::Sub, a, b)
        };
        let u = cross(self, cx, by, cy, bx);
        let v = cross(self, ax, cy, ay, cx);
        let w = cross(self, bx, ay, by, ax);
        let any = |l: &mut Self, p: u8| {
            let a = l.s.m.cmp(c, p, u, fzero);
            let b = l.s.m.cmp(c, p, v, fzero);
            let d = l.s.m.cmp(c, p, w, fzero);
            let a = l.s.m.bin(c, Bin::Or, a, b);
            l.s.m.bin(c, Bin::Or, a, d)
        };
        let behind = any(self, pred::OLT);
        let before = any(self, pred::OGT);
        let outside = self.s.m.bin(c, Bin::And, behind, before);
        let inside = self.s.m.bin(c, Bin::Xor, outside, on);
        let det = self.s.m.bin(c, Bin::Add, v, w);
        let det = self.s.m.bin(c, Bin::Add, u, det);
        let t = self.s.m.bin(c, Bin::Mul, u, az);
        let t2 = self.s.m.bin(c, Bin::Mul, v, bz);
        let t = self.s.m.bin(c, Bin::Add, t, t2);
        let t2 = self.s.m.bin(c, Bin::Mul, w, cz);
        let t = self.s.m.bin(c, Bin::Add, t, t2);
        // The distance is not negative: the numerator has the
        // denominator's sign (or is 0). Ordered compares: a denominator
        // of 0 or a NaN is a miss.
        let front = self.s.m.cmp(c, pred::OGT, det, fzero);
        let front_ahead = self.s.m.cmp(c, pred::OGE, t, fzero);
        let front = self.s.m.bin(c, Bin::And, front, front_ahead);
        let back = self.s.m.cmp(c, pred::OLT, det, fzero);
        let back_ahead = self.s.m.cmp(c, pred::OLE, t, fzero);
        let back = self.s.m.bin(c, Bin::And, back, back_ahead);
        let ahead = self.s.m.bin(c, Bin::Or, front, back);
        let hit = self.s.m.bin(c, Bin::And, inside, ahead);
        let miss = bvh::MISS.map(|f| self.s.m.f32(f.to_bits()));
        let out = [t, det, v, w];
        std::array::from_fn(|n| {
            let f = self.s.m.select(c, hit, out[n], miss[n]);
            self.as_int(f)
        })
    }
}
