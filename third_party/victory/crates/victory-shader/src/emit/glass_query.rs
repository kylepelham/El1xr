//! The splices' ray query (`VICTORY_NATIVE_GLASS`, [`super::super::glass_splice`];
//! `VICTORY_NATIVE_SHADOW`, [`super::super::shadow_patch`]): an `image_bvh64_intersect_ray`
//! whose descriptor operand is a trap temporary is not a node test but a marker the splice put
//! in the console program. It traces the instruction's ray (origin, direction, extent as the
//! maximum distance; the instance mask in the node pointer's place, 0xff for glass, the
//! title's shadow-caster mask for shadows) with an inline ray query on the host top level at
//! root SRV [`SLOT_TLAS`] or [`SLOT_TLAS_NEAR`], opaque geometry only, and
//! writes four dwords of the committed hit:
//!
//! - the hit part: 1 for a triangle hit (else 0; with the marker's `front`, the DXR hit kind:
//!   0xfe front face, 0xff back face), the distance, barycentric x and y (DXR's: the weights
//!   of the triangle's second and third vertex);
//! - the indices part: the instance's index in the top level (the title's
//!   walk returns the instance node's index), the primitive index, the
//!   geometry index, the instance's contribution to the hit group index.
//!
//! With `VICTORY_NATIVE_RAY_GUARD=1` a ray DXR leaves undefined (a NaN, an
//! infinite origin, `tmin` outside `[0, extent]`) is traced with mask 0: a
//! miss, as the console's hardware gives for such a lane.
//!
//! With `VICTORY_NATIVE_RAY_SHARE=1` (El1xr rtport #476, in the shader key) a hit marker
//! keeps its query's indices part, and the indices marker that follows it in the same block on
//! the same ray, top level and lanes takes them instead of tracing the ray again: the glass
//! splice's four markers trace two rays instead of four, a shadow splice's two one.
//!
//! A miss writes what the title's walk leaves for one: 0, -1.0 and zeros for
//! the hit part, -1 for each index. A null top level (none matched for the
//! dispatch) misses.

use super::super::glass_splice::Marker;
use super::super::ray_query::Committed;
use super::super::shader::{SLOT_TLAS, SLOT_TLAS_NEAR};
use super::{Inst, Lower, Reg, V, pred};

/// `RAY_FLAG_CULL_NON_OPAQUE`: alpha-tested geometry is skipped (it needs
/// the title's own test per candidate, not yet spliced), so no candidate
/// ever comes back to the shader and one `Proceed` ends the walk.
pub(in crate::emit) const CULL_NON_OPAQUE: u32 = 0x80;
/// The distance a miss reports (the title's own miss value in `v36`).
const MISS_T: f32 = -1.0;

/// Whether a hit marker's indices part is kept for the indices marker on the same ray
/// (`VICTORY_NATIVE_RAY_SHARE=1`).
pub fn ray_share() -> bool {
    if let Some(forced) = SHARE_FORCED.with(std::cell::Cell::get) {
        return forced;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_NATIVE_RAY_SHARE").is_some_and(|v| v == "1"))
}

thread_local! {
    /// Tests: [`ray_share`] as set here rather than from the environment.
    static SHARE_FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    /// Tests: indices markers served from a kept query on this thread.
    static SHARED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Runs `f` with [`ray_share`] set to `on` on this thread (tests).
#[cfg(test)]
pub(in crate::emit) fn with_ray_share<R>(on: bool, f: impl FnOnce() -> R) -> R {
    SHARE_FORCED.with(|c| c.set(Some(on)));
    let out = f();
    SHARE_FORCED.with(|c| c.set(None));
    out
}

/// Indices markers served from a kept query on this thread so far (tests).
#[cfg(test)]
pub(in crate::emit) fn shared_so_far() -> u32 {
    SHARED.with(std::cell::Cell::get)
}

/// What makes two markers one ray query: the top level, the ray (the marker's operand dwords
/// as read, before any conversion) and the lanes (the instruction's guard).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::emit) struct RayKey {
    pub(in crate::emit) near: bool,
    pub(in crate::emit) ray: [V; 9],
    pub(in crate::emit) lanes: Option<crate::structure::Bool>,
}

impl<'a> Lower<'a> {
    /// The marker `marker` at instruction `inst`: the ray query, its four
    /// result dwords written from VGPR `dst` on, under `guard`.
    pub(super) fn glass_query(
        &mut self,
        inst: &Inst,
        dst: u8,
        guard: Option<V>,
        marker: Marker,
        mask: V,
        tmin: V,
        origin: [V; 3],
        direction: [V; 3],
        extent: V,
        key: RayKey,
    ) {
        let slot = if marker.near {
            SLOT_TLAS_NEAR
        } else {
            SLOT_TLAS
        };
        let share = ray_share();
        let kept = self.kept_ray.take();
        if share
            && marker.indices
            && let Some((k, words)) = kept
            && k == key
        {
            SHARED.with(|c| c.set(c.get() + 1));
            for (n, &r) in words.iter().enumerate() {
                self.write(inst, Reg::V(dst + n as u8), r, guard);
            }
            return;
        }
        let zero = self.s.m.i32(0);
        let gate = self.begin_guarded(guard);
        let c = self.cur;
        let rq = self.s.ray_query(c, CULL_NON_OPAQUE);
        // `RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH` for a splice that reads only hit or miss.
        let flags = self.s.m.i32(if marker.any { 0x4 } else { 0 });
        let (mask, origin, tmin, direction, extent) = if super::super::ray_query::ray_guard() {
            self.s.guarded_ray(c, mask, origin, tmin, direction, extent)
        } else {
            (mask, origin, tmin, direction, extent)
        };
        self.s
            .trace_ray_inline(c, rq, slot, flags, mask, origin, tmin, direction, extent);
        let _ = self.s.ray_query_proceed(c, rq);
        let status = self.s.ray_query_committed_status(c, rq);
        let one = self.s.m.i32(1);
        let hit = self.s.m.cmp(c, pred::EQ, status, one);
        let none = self.s.m.i32(u32::MAX);
        let indices = |this: &mut Self| {
            [
                Committed::InstanceIndex,
                Committed::PrimitiveIndex,
                Committed::GeometryIndex,
                Committed::Contribution,
            ]
            .map(|what| {
                let v = this.s.ray_query_committed(c, rq, what);
                this.s.m.select(c, hit, v, none)
            })
        };
        let keep = share && !marker.indices && !marker.any;
        let kept_words = keep.then(|| indices(self));
        let words: [V; 4] = if marker.indices {
            indices(self)
        } else {
            let t = self.s.ray_query_committed_t(c, rq);
            let miss_t = self.s.m.f32(MISS_T.to_bits());
            let t = self.s.m.select(c, hit, t, miss_t);
            let fzero = self.s.m.f32(0);
            let b0 = self.s.ray_query_committed_barycentric(c, rq, 0);
            let b1 = self.s.ray_query_committed_barycentric(c, rq, 1);
            let b0 = self.s.m.select(c, hit, b0, fzero);
            let b1 = self.s.m.select(c, hit, b1, fzero);
            let kind = if marker.front {
                let front = self.s.ray_query_committed_front_face(c, rq);
                let (fe, ff) = (self.s.m.i32(0xfe), self.s.m.i32(0xff));
                self.s.m.select(c, front, fe, ff)
            } else {
                one
            };
            [
                self.s.m.select(c, hit, kind, zero),
                self.as_int(t),
                self.as_int(b0),
                self.as_int(b1),
            ]
        };
        let mut inside: Vec<(V, V)> = words.iter().map(|&w| (w, zero)).collect();
        if let Some(k) = kept_words {
            inside.extend(k.iter().map(|&w| (w, zero)));
        }
        let out = self.end_guarded(gate, &inside);
        for (k, &r) in out.iter().take(4).enumerate() {
            self.write(inst, Reg::V(dst + k as u8), r, guard);
        }
        if keep {
            self.kept_ray = Some((key, [out[4], out[5], out[6], out[7]]));
        }
    }
}
