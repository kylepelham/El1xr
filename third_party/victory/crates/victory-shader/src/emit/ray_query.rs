//! Inline ray queries on a host top level (`VICTORY_NATIVE_BVH`):
//! `AllocateRayQuery`, `RayQuery_TraceRayInline`, `RayQuery_Proceed` and the
//! committed hit, on an `RTAccelerationStructure` bound as root SRV
//! [`SLOT_TLAS`] or [`SLOT_TLAS_NEAR`] in [`ROOT_CBV_SPACE`] (ray tracing
//! tier 1.1).
//!
//! The title walks its own console-format structures in its own compute
//! programs and asks the hardware only for one node test at a time
//! (`image_bvh*_intersect_ray`), so a host top level takes a rewrite of that
//! walk: the glass splice's markers (`glass_patch`, `lower::glass_query`)
//! are the one lowering that calls these.
//!
//! Source: Linox-IDK/LNX-victory 44280ad213 (GPL-3.0-or-later).
#![allow(dead_code)] // not every committed-hit op is lowered yet

use super::bitcode::{Attr, Bin, Md, V, pred};
use super::shader::{ROOT_CBV_SPACE, SLOT_TLAS, SLOT_TLAS_NEAR, Shader, flags};

/// DXIL resource kind of a ray-tracing acceleration structure.
const KIND_RTAS: u32 = 16;
/// DXIL resource kind of a raw buffer.
const KIND_RAW: u32 = 11;

/// The metadata of root SRV `slot`: its variable (`raw` for a raw buffer),
/// shape, and extra properties (a ray-tracing structure's element type).
pub(super) fn srv_md(s: &mut Shader, slot: u8, raw: V) -> (V, u32, Option<Md>) {
    if slot != SLOT_TLAS && slot != SLOT_TLAS_NEAR {
        return (raw, KIND_RAW, None);
    }
    let i32t = s.t.i32;
    let ty =
        s.m.named_struct("struct.RaytracingAccelerationStructure", vec![i32t]);
    let p = s.m.ptr(ty);
    let var = s.m.undef(p);
    // Element type (tag 0): u32 (5).
    let tag = s.m.i32(0);
    let tag = s.m.md_value(tag);
    let u32k = s.m.i32(5);
    let u32k = s.m.md_value(u32k);
    let extra = s.m.md_node(vec![Some(tag), Some(u32k)]);
    (var, KIND_RTAS, Some(extra))
}

impl Shader {
    /// The handle of the host ray-tracing structure at root SRV `slot`
    /// ([`SLOT_TLAS`] or [`SLOT_TLAS_NEAR`]).
    pub fn tlas_handle(&mut self, slot: u8) -> V {
        debug_assert!(slot == SLOT_TLAS || slot == SLOT_TLAS_NEAR);
        if let Some(&(_, h)) = self.root_srvs.iter().find(|r| r.0 == slot) {
            return h;
        }
        let r = self.m.i32(u32::from(slot));
        let bind = [r, r, self.m.i32(ROOT_CBV_SPACE), self.m.i8(0)];
        let bind = self.m.aggregate(self.t.bind, &bind);
        let f = self.m.bool(false);
        let block = self.entry;
        let h = self.op(
            block,
            "createHandleFromBinding",
            Attr::ReadNone,
            self.t.handle,
            217,
            &[bind, r, f],
        );
        let h = self.annotate(block, h, KIND_RTAS, 0);
        self.flags |= flags::RAYTRACING_1_1;
        self.root_srvs.push((slot, h));
        h
    }

    /// A ray DXR may trace (`VICTORY_NATIVE_RAY_GUARD`, [`ray_guard`]):
    /// `(mask, origin, tmin, direction, tmax)` as given when every
    /// component is a number, the origin finite and `0 <= tmin <= tmax`;
    /// else mask 0 (nothing is hit: the console's hardware makes such a
    /// lane inactive, so it never hits) and a plain ray in place, since
    /// DXR leaves a trace of any other undefined.
    #[allow(clippy::type_complexity)]
    pub fn guarded_ray(
        &mut self,
        block: usize,
        mask: V,
        origin: [V; 3],
        tmin: V,
        dir: [V; 3],
        tmax: V,
    ) -> (V, [V; 3], V, [V; 3], V) {
        let inf = self.m.f32(f32::INFINITY.to_bits());
        let minus_inf = self.m.f32(f32::NEG_INFINITY.to_bits());
        let zero = self.m.f32(0);
        let one = self.m.f32(1.0f32.to_bits());
        let mut ok = self.m.cmp(block, pred::OGE, tmin, zero);
        let le = self.m.cmp(block, pred::OLE, tmin, tmax);
        ok = self.m.bin(block, Bin::And, ok, le);
        for &o in &origin {
            let below = self.m.cmp(block, pred::OLT, o, inf);
            let above = self.m.cmp(block, pred::OGT, o, minus_inf);
            ok = self.m.bin(block, Bin::And, ok, below);
            ok = self.m.bin(block, Bin::And, ok, above);
        }
        for &d in &dir {
            let num = self.m.cmp(block, pred::ORD, d, d);
            ok = self.m.bin(block, Bin::And, ok, num);
        }
        let none = self.m.i32(0);
        let mask = self.m.select(block, ok, mask, none);
        let origin = origin.map(|o| self.m.select(block, ok, o, zero));
        let plain = [zero, zero, one];
        let dir = [0, 1, 2].map(|k| self.m.select(block, ok, dir[k], plain[k]));
        let tmin = self.m.select(block, ok, tmin, zero);
        let tmax = self.m.select(block, ok, tmax, one);
        (mask, origin, tmin, dir, tmax)
    }

    /// `AllocateRayQuery` with constant ray `flags`: a ray query's handle.
    pub fn ray_query(&mut self, block: usize, flags: u32) -> V {
        let f = self.m.i32(flags);
        let i32t = self.t.i32;
        self.op(block, "allocateRayQuery", Attr::NoUnwind, i32t, 178, &[f])
    }

    /// `RayQuery_TraceRayInline`: starts `rq` on the host structure at root
    /// SRV `slot` ([`Shader::tlas_handle`]).
    #[allow(clippy::too_many_arguments)]
    pub fn trace_ray_inline(
        &mut self,
        block: usize,
        rq: V,
        slot: u8,
        flags: V,
        mask: V,
        origin: [V; 3],
        tmin: V,
        dir: [V; 3],
        tmax: V,
    ) {
        let h = self.tlas_handle(slot);
        let args = [
            rq, h, flags, mask, origin[0], origin[1], origin[2], tmin, dir[0], dir[1], dir[2], tmax,
        ];
        let void = self.t.void;
        self.op(
            block,
            "rayQuery_TraceRayInline",
            Attr::NoUnwind,
            void,
            179,
            &args,
        );
    }

    /// `RayQuery_Proceed`: whether a candidate needs the shader (never, for
    /// opaque geometry and the flags we pass).
    pub fn ray_query_proceed(&mut self, block: usize, rq: V) -> V {
        let i1 = self.t.i1;
        self.op(block, "rayQuery_Proceed.i1", Attr::NoUnwind, i1, 180, &[rq])
    }

    /// `RayQuery_CommittedStatus` (0 nothing, 1 triangle, 2 procedural).
    pub fn ray_query_committed_status(&mut self, block: usize, rq: V) -> V {
        let i32t = self.t.i32;
        self.op(
            block,
            "rayQuery_StateScalar.i32",
            Attr::ReadOnly,
            i32t,
            184,
            &[rq],
        )
    }

    /// `RayQuery_CommittedRayT`.
    pub fn ray_query_committed_t(&mut self, block: usize, rq: V) -> V {
        let f32t = self.t.f32;
        self.op(
            block,
            "rayQuery_StateScalar.f32",
            Attr::ReadOnly,
            f32t,
            200,
            &[rq],
        )
    }

    /// `RayQuery_CommittedTriangleFrontFace`.
    pub fn ray_query_committed_front_face(&mut self, block: usize, rq: V) -> V {
        let i1 = self.t.i1;
        self.op(
            block,
            "rayQuery_StateScalar.i1",
            Attr::ReadOnly,
            i1,
            192,
            &[rq],
        )
    }

    /// One of the committed hit's indices ([`Committed`]).
    pub fn ray_query_committed(&mut self, block: usize, rq: V, what: Committed) -> V {
        let i32t = self.t.i32;
        self.op(
            block,
            "rayQuery_StateScalar.i32",
            Attr::ReadOnly,
            i32t,
            what as u32,
            &[rq],
        )
    }

    /// `RayQuery_CommittedTriangleBarycentrics`: component 0 (DXR's
    /// `barycentrics.x`, the weight of the triangle's second vertex) or 1
    /// (`.y`, the third's).
    pub fn ray_query_committed_barycentric(&mut self, block: usize, rq: V, component: u8) -> V {
        let f32t = self.t.f32;
        let c = self.m.i8(component);
        self.op(
            block,
            "rayQuery_StateVector.f32",
            Attr::ReadOnly,
            f32t,
            194,
            &[rq, c],
        )
    }
}

/// Whether the splices' rays are made safe for DXR before they are traced
/// (`VICTORY_NATIVE_RAY_GUARD=1`, El1xr rtport #476; in the shader key):
/// a ray with a NaN, an infinite origin or `tmin` outside `[0, tmax]` is
/// traced with mask 0 instead ([`Shader::guarded_ray`]).
pub fn ray_guard() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_NATIVE_RAY_GUARD").is_some_and(|v| v == "1"))
}

/// The committed hit's indices an inline ray query reports, by DXIL opcode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Committed {
    /// `RayQuery_CommittedInstanceIndex`: the instance's place in the top
    /// level's instance descriptions.
    InstanceIndex = 207,
    /// `RayQuery_CommittedInstanceID`: the description's 24-bit `InstanceID`.
    InstanceId = 208,
    /// `RayQuery_CommittedGeometryIndex`: the geometry's place in its bottom
    /// level.
    GeometryIndex = 209,
    /// `RayQuery_CommittedPrimitiveIndex`: the triangle's place in its
    /// geometry.
    PrimitiveIndex = 210,
    /// `RayQuery_CommittedInstanceContributionToHitGroupIndex`.
    Contribution = 215,
}

#[cfg(test)]
mod tests {
    use super::super::bitcode::Term;
    use super::*;

    /// A compute shader that traces one ray against the host structure
    /// ([`SLOT_TLAS`]) with an inline ray query.
    fn ray_query_shader() -> Vec<u8> {
        let mut s = Shader::new(false);
        s.threads = Some([64, 1, 1]);
        let b = s.entry;
        // FORCE_OPAQUE | ACCEPT_FIRST_HIT_AND_END_SEARCH.
        let rq = s.ray_query(b, 1 | 4);
        let ray_flags = s.m.i32(0);
        let mask = s.m.i32(0xff);
        let zero = s.m.f32(0.0f32.to_bits());
        let one = s.m.f32(1.0f32.to_bits());
        let far = s.m.f32(1000.0f32.to_bits());
        s.trace_ray_inline(
            b,
            rq,
            SLOT_TLAS,
            ray_flags,
            mask,
            [zero, zero, zero],
            zero,
            [zero, zero, one],
            far,
        );
        assert_ne!(s.flags & flags::RAYTRACING_1_1, 0);
        let (lp, done) = (s.m.new_block(), s.m.new_block());
        s.m.terminate(b, Term::Br(lp));
        let more = s.ray_query_proceed(lp, rq);
        s.m.terminate(lp, Term::CondBr(more, lp, done));
        // Every result is stored (u1, a raw buffer), so that none is
        // dropped as unused before the validator sees it.
        let status = s.ray_query_committed_status(done, rq);
        store(&mut s, done, 0, status, false);
        let t = s.ray_query_committed_t(done, rq);
        store(&mut s, done, 1, t, true);
        for (k, what) in [
            Committed::InstanceIndex,
            Committed::InstanceId,
            Committed::GeometryIndex,
            Committed::PrimitiveIndex,
            Committed::Contribution,
        ]
        .into_iter()
        .enumerate()
        {
            let v = s.ray_query_committed(done, rq, what);
            store(&mut s, done, 2 + k as u32, v, false);
        }
        for c in 0..2 {
            let b = s.ray_query_committed_barycentric(done, rq, c);
            store(&mut s, done, 7 + u32::from(c), b, true);
        }
        s.m.terminate(done, Term::Ret);
        s.finish()
    }

    /// Stores `v` (an f32 when `float`, else an i32) at dword `at` of the
    /// raw buffer `u1` in the root space.
    fn store(s: &mut Shader, block: usize, at: u32, v: V, float: bool) {
        let h = s.root_uav_handle(1);
        let ty = if float { s.t.f32 } else { s.t.i32 };
        let off = s.m.i32(at * 4);
        let i32t = s.t.i32;
        let iu = s.m.undef(i32t);
        let u = s.m.undef(ty);
        let mask = s.m.i8(1);
        let align = s.m.i32(4);
        let name = if float { "rawBufferStore.f32" } else { "rawBufferStore.i32" };
        let void = s.t.void;
        s.op(block, name, Attr::NoUnwind, void, 140, &[h, off, iu, v, u, u, u, mask, align]);
    }

    /// `SFI0`'s feature bits: the first part after the container header
    /// (`DXBC`, hash, version, size, part count, offsets).
    fn features(container: &[u8]) -> u64 {
        let first = u32::from_le_bytes(container[32..36].try_into().unwrap()) as usize;
        assert_eq!(&container[first..first + 4], b"SFI0");
        u64::from_le_bytes(container[first + 8..first + 16].try_into().unwrap())
    }

    #[test]
    fn ray_query_shader_validates() {
        let mut dxil = ray_query_shader();
        assert_ne!(features(&dxil) & 0x10_0000, 0, "RaytracingTier1_1");
        #[cfg(windows)]
        if let Ok(mut v) = super::super::validator::Validator::load(
            super::super::validator::Validator::default_path().as_deref(),
        ) {
            v.validate(&mut dxil).unwrap();
        }
        assert!(!dxil.is_empty());
    }

    /// A shader with only raw-buffer root SRVs keeps their metadata and
    /// does not ask for ray tracing.
    #[test]
    fn raw_root_srvs_are_unchanged() {
        let mut s = Shader::new(false);
        s.threads = Some([64, 1, 1]);
        let b = s.entry;
        let _ = s.root_srv_handle(7);
        s.m.terminate(b, Term::Ret);
        assert_eq!(s.flags & flags::RAYTRACING_1_1, 0);
        let dxil = s.finish();
        assert_eq!(features(&dxil) & 0x10_0000, 0);
    }
}
