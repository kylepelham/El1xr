//! Vendor-neutral DXIL lowering optimisations split out of `lower.rs` to keep
//! `lower.rs` well under the `xtask policy` file size limit.
//!
//! Ported by hand from monte-alt/vesper (`lower_opts.rs`, GPL-3.0), each behind
//! its own default-off `VICTORY_*` switch (automatically included in
//! `VICTORY_SHADER_SWITCHES`):
//! - `VICTORY_MESH_ALLOC_COUNTS=1`: dynamic `setMeshOutputCounts` from `GS_ALLOC_REQ`.
//! - `VICTORY_NARROW_BARRIER=1`: `s_waitcnt`-driven narrow `dx.op.barrier` fences.
//! - `VICTORY_BOUNDED_LOOP_ELIDE=1`: elide the safety loop counter on provably bounded loops.
//! - `VICTORY_LDS_INIT_HOIST=1`: hoist constant identity LDS accumulator inits to entry.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::*;

/// Wait-counter flags decoded directly from console machine code.
mod wait {
    pub const VM: u8 = 1;
    pub const VS: u8 = 2;
    pub const LGKM: u8 = 4;
    pub const EXP: u8 = 8;
}

/// Scans machine instructions to recover preceding `s_waitcnt*` flags by byte offset.
fn wait_flags_by_offset(code: &[u8], wave64: bool) -> (bool, HashMap<usize, u8>) {
    let mut has_any = false;
    let mut out = HashMap::new();
    let Ok(list) = crate::gfx10::decode(code) else {
        return (false, out);
    };
    let mut pending = 0u8;
    for machine in list {
        let Some(name) = machine.name() else {
            pending = 0;
            continue;
        };
        let fields = machine.fields(wave64);
        let bits = match name {
            "s_waitcnt" => match fields {
                Fields::Sopp { imm } => {
                    let vm = (imm & 0xF) | ((imm >> 14) << 4);
                    let exp = (imm >> 4) & 7;
                    let lgkm = (imm >> 8) & 0x3F;
                    let mut w = 0u8;
                    if vm != 0x3F {
                        w |= wait::VM;
                    }
                    if exp != 7 {
                        w |= wait::EXP;
                    }
                    if lgkm != 0x3F {
                        w |= wait::LGKM;
                    }
                    w
                }
                _ => 0,
            },
            "s_waitcnt_vscnt" => match fields {
                Fields::Sop { imm: Some(imm), .. } if (imm & 0x3F) != 0x3F => wait::VS,
                _ => 0,
            },
            "s_waitcnt_vmcnt" => match fields {
                Fields::Sop { imm: Some(imm), .. } if (imm & 0x3F) != 0x3F => wait::VM,
                _ => 0,
            },
            "s_waitcnt_lgkmcnt" => match fields {
                Fields::Sop { imm: Some(imm), .. } if (imm & 0x3F) != 0x3F => wait::LGKM,
                _ => 0,
            },
            "s_waitcnt_expcnt" => match fields {
                Fields::Sop { imm: Some(imm), .. } if (imm & 7) != 7 => wait::EXP,
                _ => 0,
            },
            "s_wait_idle" => wait::VM | wait::VS | wait::LGKM | wait::EXP,
            _ => 0,
        };
        if bits != 0 {
            has_any = true;
            pending |= bits;
        } else if pending != 0 {
            out.insert(machine.offset, pending);
            pending = 0;
        }
    }
    (has_any, out)
}

#[cfg(test)]
thread_local! {
    pub(super) static TEST_MESH_ALLOC_COUNTS: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
    pub(super) static TEST_NARROW_BARRIER: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
    pub(super) static TEST_BOUNDED_LOOP_ELIDE: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
    pub(super) static TEST_LDS_INIT_HOIST: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

/// `VICTORY_MESH_ALLOC_COUNTS=1` (off by default): symbolically traces
/// `s_sendmsg(GS_ALLOC_REQ)` (`m0`) to emit dynamic `setMeshOutputCounts(verts, prims)`
/// instead of always reserving the worst-case declared maxima.
pub(super) fn mesh_alloc_counts_on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_MESH_ALLOC_COUNTS.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_MESH_ALLOC_COUNTS").is_some_and(|v| v == "1"))
}

/// `VICTORY_NARROW_BARRIER=1` (off by default): decodes console `s_waitcnt*`
/// flags and runs CFG UAV-write reachability to narrow `dx.op.barrier` memory
/// fence bits (TGSM-only `9`, TGSM+UAV-group `13`, or full `11`) while keeping
/// the host group-sync bit from `lds_bounds::barrier_mode`.
pub(super) fn narrow_barrier_on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_NARROW_BARRIER.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_NARROW_BARRIER").is_some_and(|v| v == "1"))
}

/// `VICTORY_BOUNDED_LOOP_ELIDE=1` (off by default): omits the per-loop safety
/// trip counter on loops provably bounded by a constant below the stage limit.
pub(super) fn bounded_loop_elide_on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_BOUNDED_LOOP_ELIDE.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_BOUNDED_LOOP_ELIDE").is_some_and(|v| v == "1"))
}

/// `VICTORY_LDS_INIT_HOIST=1` (off by default): hoists constant identity LDS
/// accumulator initialisations to the compute entry block behind a barrier.
pub(super) fn lds_init_hoist_on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_LDS_INIT_HOIST.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_LDS_INIT_HOIST").is_some_and(|v| v == "1"))
}

fn accumulator_identity(name: &str) -> Option<u32> {
    Some(match name.replace("_rtn", "").as_str() {
        "ds_min_u32" | "ds_and_b32" => u32::MAX,
        "ds_max_u32" | "ds_add_u32" | "ds_or_b32" | "ds_xor_b32" => 0,
        "ds_min_i32" => 0x7FFF_FFFF,
        "ds_max_i32" => 0x8000_0000,
        _ => return None,
    })
}

/// LDS dwords every write to which stores one constant at a constant address
/// and every atomic on which accumulates with that constant as identity.
pub(super) fn lds_init_hoists(p: &Program, dwords: u32) -> Vec<(u32, u32)> {
    let constant = |insts: &[Inst], i: usize, x: Value| -> Option<u32> {
        let d = insts[..i]
            .iter()
            .rposition(|j| j.writes.iter().any(|w| w.1 == x))?;
        let Fields::Valu(f) = &insts[d].fields else {
            return None;
        };
        let plain = insts[d].name() == "v_mov_b32"
            && f.abs == 0
            && f.neg == 0
            && !f.clamp
            && f.omod == 0
            && f.opsel == 0
            && f.sdwa.is_none()
            && f.dpp.is_none()
            && insts[d + 1..i]
                .iter()
                .all(|j| j.write(Reg::S(EXEC)).is_none() && j.write(Reg::S(EXEC + 1)).is_none());
        if !plain {
            return None;
        }
        match f.src.first()? {
            Operand::Const(c) => crate::resource::inline(*c),
            Operand::Literal(k) => Some(*k),
            _ => None,
        }
    };
    let operand = |insts: &[Inst], i: usize, o: Option<&Operand>| -> Option<u32> {
        let &Operand::Vector { reg, .. } = o? else {
            return None;
        };
        constant(insts, i, insts[i].read(Reg::V(reg))?)
    };
    let mut stores: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let mut atomics: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for block in &p.blocks {
        let insts = &block.insts;
        for (i, inst) in insts.iter().enumerate() {
            let Fields::Ds {
                addr,
                data,
                offset0,
                offset1,
                gds,
                ..
            } = &inst.fields
            else {
                continue;
            };
            let name = inst.name();
            let is_lds = !(name.starts_with("ds_swizzle") || name.contains("permute"));
            if *gds || !is_lds || name.starts_with("ds_read") {
                continue;
            }
            let Some(base) = operand(insts, i, addr.as_ref()) else {
                return Vec::new();
            };
            let single = u32::from(*offset0) | (u32::from(*offset1) << 8);
            let dword = |bytes: u32| base.wrapping_add(bytes) / 4;
            match name {
                "ds_write_b32" | "ds_write2_b32" => {
                    let at: &[u32] = if name == "ds_write_b32" {
                        &[single]
                    } else {
                        &[u32::from(*offset0) * 4, u32::from(*offset1) * 4]
                    };
                    for (n, &bytes) in at.iter().enumerate() {
                        let Some(k) = operand(insts, i, data.get(n)) else {
                            return Vec::new();
                        };
                        stores.entry(dword(bytes)).or_default().push(k);
                    }
                }
                _ => {
                    let Some(identity) = accumulator_identity(name) else {
                        return Vec::new();
                    };
                    atomics.entry(dword(single)).or_default().push(identity);
                }
            }
        }
    }
    stores
        .into_iter()
        .filter_map(|(dword, values)| {
            let k = values[0];
            let ids = atomics.get(&dword)?;
            (dword < dwords && values.iter().all(|&v| v == k) && ids.iter().all(|&v| v == k))
                .then_some((dword, k))
        })
        .collect()
}

#[derive(Debug, Clone)]
pub(super) enum MeshAllocExpr {
    Val(Value),
    Const(u32),
    Bin(Bin, Box<MeshAllocExpr>, Box<MeshAllocExpr>),
    BfeU32(Box<MeshAllocExpr>, Box<MeshAllocExpr>),
}

#[derive(Debug, Clone)]
pub(super) struct MeshAllocPlan {
    pub block: usize,
    pub after_inst: Option<usize>,
    pub expr: MeshAllocExpr,
}

impl<'a> Lower<'a> {
    pub(super) fn dominates(&self, a: usize, mut b: usize) -> bool {
        while b != a {
            let d = *self.idom.get(b).unwrap_or(&usize::MAX);
            if d == b || d == usize::MAX {
                return false;
            }
            b = d;
        }
        true
    }

    /// Hoists constant identity LDS accumulator initialisations (e.g. water-tile
    /// min/max written by thread 0 after early returns) to the entry block behind
    /// a group barrier (`VICTORY_LDS_INIT_HOIST=1`).
    pub(super) fn hoist_lds_inits(&mut self) {
        let StageIo::Cs(cs) = self.x.native.io else {
            return;
        };
        if self.s.mesh.is_some()
            || !lds_init_hoist_on()
            || !self.x.p.blocks[0].preds.is_empty()
        {
            return;
        }
        let dwords = (cs.lds_bytes() / 4).min(self.lds_dwords);
        let inits = lds_init_hoists(self.x.p, dwords);
        if inits.is_empty() {
            return;
        }
        let e = self.s.entry;
        let lds = self.s.lds();
        for (dword, value) in inits {
            let (at, k) = (self.s.m.i32(dword), self.s.m.i32(value));
            let ptr = self.s.m.element(e, lds, at);
            self.s.m.store(e, ptr, k);
        }
        let mode = self.s.m.i32(meeting_mode());
        let void = self.s.t.void;
        self.s.op(e, "barrier", Attr::NoDuplicate, void, 80, &[mode]);
        #[cfg(test)]
        {
            self.lds_hoisted = true;
        }
    }

    /// Computes the minimal sound `dx.op.barrier` mode for each `s_barrier` site
    /// via CFG UAV-write reachability and console `s_waitcnt*` flags
    /// (`VICTORY_NARROW_BARRIER=1`).
    pub(super) fn compute_barrier_modes(&mut self) {
        let p = self.x.p;
        if !p
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .any(|i| i.name() == "s_barrier")
        {
            return;
        }
        let (has_waitcnt, wait_map) =
            wait_flags_by_offset(&self.x.native.code, self.x.native.wave64);
        let inst_wait = |i: &Inst| wait_map.get(&i.machine.offset).copied().unwrap_or(0);
        let is_uav_write = |i: &Inst| match &i.fields {
            Fields::Image { .. } | Fields::Buffer { .. } => {
                i.name().contains("store") || i.name().contains("atomic")
            }
            Fields::Flat { .. } => {
                i.name().starts_with("global_")
                    && (i.name().contains("store") || i.name().contains("atomic"))
            }
            Fields::Smem { .. } => i.name().contains("_store_"),
            _ => false,
        };
        let is_cache_op = |i: &Inst| {
            matches!(
                i.name(),
                "buffer_wbl2"
                    | "buffer_gl0_inv"
                    | "buffer_gl1_inv"
                    | "s_gl1_inv"
                    | "s_dcache_wb"
                    | "s_dcache_inv"
            )
        };
        let is_uav_global_write = |i: &Inst| {
            if is_cache_op(i) || i.name().contains("atomic") {
                return true;
            }
            match &i.fields {
                Fields::Image { cache, .. }
                | Fields::Buffer { cache, .. }
                | Fields::Flat { cache, .. }
                | Fields::Smem { cache, .. } => cache.glc || cache.slc,
                _ => false,
            }
        };
        let is_uav_op = |i: &Inst| {
            is_uav_write(i)
                || is_cache_op(i)
                || match &i.fields {
                    Fields::Image { .. } => {
                        !matches!(i.name(), "image_get_resinfo" | "image_get_lod")
                    }
                    Fields::Buffer { .. } => true,
                    Fields::Flat { .. } => i.name().starts_with("global_"),
                    Fields::Smem { .. } => {
                        i.name().contains("_load_") || i.name().contains("_store_")
                    }
                    _ => false,
                }
        };
        let is_vmem_wait =
            |i: &Inst| (inst_wait(i) & (wait::VM | wait::VS)) != 0 || is_cache_op(i);

        let n = p.blocks.len();
        let has_any_atomic = p
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .any(|i| is_uav_write(i) && i.name().contains("atomic"));
        let allow_tg_only = !has_any_atomic
            && !crate::spill::is_spilled(self.x.native)
            && (self.window_properties & (1 << 14)) == 0;
        let group_sync = super::super::group_sync();

        let block_uav_op: Vec<bool> = p
            .blocks
            .iter()
            .map(|blk| blk.insts.iter().any(is_uav_op))
            .collect();
        let mut uav_after_out = vec![false; n];
        let mut changed = true;
        while changed {
            changed = false;
            for b in (0..n).rev() {
                let mut out = false;
                for s in p.blocks[b].exit.successors() {
                    if block_uav_op[s] || uav_after_out[s] {
                        out = true;
                        break;
                    }
                }
                if out && !uav_after_out[b] {
                    uav_after_out[b] = true;
                    changed = true;
                }
            }
        }

        let is_smem_store =
            |i: &Inst| matches!(&i.fields, Fields::Smem { .. }) && i.name().contains("_store_");
        const BIT_WRITTEN: u8 = 1;
        const BIT_WAITED: u8 = 2;
        const BIT_GLOBAL: u8 = 4;
        const BIT_SMEM_WRITTEN: u8 = 8;
        const BIT_SMEM_WAITED: u8 = 16;
        let mut state_in = vec![0u8; n];
        let mut state_out = vec![0u8; n];
        let step = |b: usize, mut st: u8, mut record: Option<&mut HashMap<Site, u8>>| -> u8 {
            let full_sync_block = !self.no_barrier.contains(&b)
                && match group_sync {
                    0 => false,
                    1 => !self.fence_only.contains(&b),
                    _ => true,
                };
            for (i, inst) in p.blocks[b].insts.iter().enumerate() {
                if (st & BIT_WRITTEN) != 0 && is_vmem_wait(inst) {
                    st |= BIT_WAITED;
                    if is_cache_op(inst) {
                        st |= BIT_GLOBAL;
                    }
                }
                if (st & BIT_SMEM_WRITTEN) != 0
                    && ((inst_wait(inst) & wait::LGKM) != 0 || is_cache_op(inst))
                {
                    st |= BIT_SMEM_WAITED;
                }
                if inst.name() == "s_barrier" {
                    if let Some(rec) = record.as_deref_mut() {
                        rec.insert((b, i), st);
                    }
                    if full_sync_block {
                        if has_waitcnt && inst_wait(inst) == wait::LGKM {
                            st &= !(BIT_SMEM_WRITTEN | BIT_SMEM_WAITED);
                        } else {
                            st = 0;
                        }
                    }
                }
                if is_uav_write(inst) {
                    if is_smem_store(inst) {
                        st |= BIT_SMEM_WRITTEN;
                    } else {
                        st |= BIT_WRITTEN;
                    }
                    if is_uav_global_write(inst) {
                        st |= BIT_GLOBAL;
                    }
                }
            }
            st
        };

        let mut changed = true;
        while changed {
            changed = false;
            for b in 0..n {
                let mut inn = 0u8;
                for &pred in &p.blocks[b].preds {
                    inn |= state_out[pred];
                }
                let out = step(b, inn, None);
                if inn != state_in[b] || out != state_out[b] {
                    state_in[b] = inn;
                    state_out[b] = out;
                    changed = true;
                }
            }
        }

        let mut at_barrier = HashMap::new();
        for b in 0..n {
            step(b, state_in[b], Some(&mut at_barrier));
        }

        for ((b, i), st) in at_barrier {
            let uav_after =
                uav_after_out[b] || p.blocks[b].insts[i + 1..].iter().any(is_uav_op);
            let inst = &p.blocks[b].insts[i];
            let vmem_needs_fence = (st & BIT_WRITTEN) != 0
                && (!has_waitcnt || (st & BIT_WAITED) != 0 || inst_wait(inst) != wait::LGKM);
            let smem_needs_fence = (st & BIT_SMEM_WRITTEN) != 0
                && (!has_waitcnt
                    || (st & BIT_SMEM_WAITED) != 0
                    || (inst_wait(inst) & wait::LGKM) != 0);
            let needs_uav_fence = uav_after && (vmem_needs_fence || smem_needs_fence);
            let mode = if !needs_uav_fence {
                1 | 8
            } else if allow_tg_only && (st & BIT_GLOBAL) == 0 {
                1 | 4 | 8
            } else {
                1 | 2 | 8
            };
            self.narrow_barrier_modes.insert((b, i), mode);
        }
    }

    pub(super) fn emit_mesh_zero_prims(
        &mut self,
        mesh: super::super::shader::Mesh,
        dyn_prims: Option<V>,
    ) {
        let threads = self.s.threads.expect("mesh")[0];
        let void = self.s.t.void;
        let flat = self.mesh_thread();
        let z = self.s.m.i32(0);
        let p_limit = dyn_prims.unwrap_or_else(|| self.s.m.i32(mesh.max_primitives));
        let passes = mesh.max_primitives.div_ceil(threads.max(1));
        for pass in 0..passes {
            let index = if pass == 0 {
                flat
            } else {
                let past = self.s.m.i32(pass * threads);
                self.s.m.bin(self.cur, Bin::Add, flat, past)
            };
            let guard = (dyn_prims.is_some() || (pass + 1) * threads > mesh.max_primitives)
                .then(|| self.s.m.cmp(self.cur, pred::IULT, index, p_limit));
            let at = self.begin_guarded(guard);
            self.s.op(
                self.cur,
                "emitIndices",
                Attr::NoUnwind,
                void,
                169,
                &[index, z, z, z],
            );
            self.end_guarded(at, &[]);
        }
    }

    pub(super) fn find_mesh_alloc_plan(&self) -> Option<MeshAllocPlan> {
        let p = self.x.p;
        let n = p.blocks.len();
        if n == 0 {
            return None;
        }
        let mut allocs = Vec::new();
        let mut exp_blocks = Vec::new();
        for (b, blk) in p.blocks.iter().enumerate() {
            if self.rpo[b] == usize::MAX {
                continue;
            }
            for (i, inst) in blk.insts.iter().enumerate() {
                if inst.name() == "s_sendmsg"
                    && matches!(inst.fields, Fields::Sopp { imm } if imm & 0xF == GS_ALLOC_REQ)
                {
                    allocs.push((b, i));
                }
                if matches!(inst.fields, Fields::Exp { .. }) && !exp_blocks.contains(&b) {
                    exp_blocks.push(b);
                }
            }
        }
        if allocs.len() != 1 || exp_blocks.is_empty() {
            return None;
        }
        let (alloc_b, alloc_i) = allocs[0];
        let all = all_lane_blocks(self.x.st)?;
        let in_loop = |target: usize| -> bool {
            let mut seen = vec![false; n];
            let mut stack = p.blocks[target].exit.successors();
            while let Some(cur) = stack.pop() {
                if cur == target {
                    return true;
                }
                if !std::mem::replace(&mut seen[cur], true) {
                    stack.extend(p.blocks[cur].exit.successors());
                }
            }
            false
        };
        let post_dominates_entry = |cand: usize| -> bool {
            if cand == 0 {
                return true;
            }
            let mut seen = vec![false; n];
            let mut stack = vec![0usize];
            while let Some(cur) = stack.pop() {
                if cur == cand || std::mem::replace(&mut seen[cur], true) {
                    continue;
                }
                match p.blocks[cur].exit {
                    Exit::End | Exit::Indirect => return false,
                    Exit::Jump(s) => stack.push(s),
                    Exit::Branch { taken, not_taken } => {
                        stack.push(taken);
                        stack.push(not_taken);
                    }
                }
            }
            true
        };

        let mut cand = alloc_b;
        let place = loop {
            let ok = all.get(cand).copied().unwrap_or(false)
                && !in_loop(cand)
                && post_dominates_entry(cand)
                && exp_blocks.iter().all(|&eb| self.dominates(cand, eb))
                && if cand == alloc_b {
                    !p.blocks[cand].insts[..alloc_i]
                        .iter()
                        .any(|inst| matches!(inst.fields, Fields::Exp { .. }))
                } else {
                    !p.blocks[cand]
                        .insts
                        .iter()
                        .any(|inst| matches!(inst.fields, Fields::Exp { .. }))
                };
            if ok {
                break cand;
            }
            let parent = self.idom[cand];
            if parent == cand || parent == usize::MAX {
                return None;
            }
            cand = parent;
        };

        let after_inst = (place == alloc_b).then_some(alloc_i);
        let m0 = p.blocks[alloc_b].insts[alloc_i].read(Reg::S(crate::ir::M0))?;

        let mut def_inst: HashMap<Value, (usize, usize)> = HashMap::new();
        for (b, blk) in p.blocks.iter().enumerate() {
            for (i, inst) in blk.insts.iter().enumerate() {
                for &(_, w) in &inst.writes {
                    def_inst.insert(w, (b, i));
                }
            }
        }
        let available_at_place = |v: Value| -> bool {
            if let Some(&(db, di)) = def_inst.get(&v) {
                if db == place {
                    after_inst.is_none_or(|ai| di < ai)
                } else {
                    self.dominates(db, place)
                }
            } else if let Some(&(db, _)) = self.phi_at.get(&v) {
                self.dominates(db, place)
            } else {
                true
            }
        };
        let is_group_uniform = |root: Value| -> bool {
            let mut visited = HashSet::new();
            let mut stack = vec![root];
            while let Some(v) = stack.pop() {
                if !visited.insert(v) || visited.len() > 64 {
                    continue;
                }
                if self.bad.contains_key(&v) {
                    return false;
                }
                if self.x.io.inputs.iter().any(|&(iv, kind)| {
                    iv == v && matches!(kind, Input::ThreadIdInGroup(_) | Input::MergedWaveInfo)
                }) {
                    return false;
                }
                if let Some(&(db, di)) = def_inst.get(&v) {
                    let inst = &p.blocks[db].insts[di];
                    let nm = inst.name();
                    if nm.starts_with("v_mbcnt") || nm == "s_get_waveid_in_workgroup" {
                        return false;
                    }
                    if matches!(
                        inst.fields,
                        Fields::Smem { .. } | Fields::Buffer { .. } | Fields::Image { .. }
                    ) {
                        continue;
                    }
                    for &(reg, rv) in &inst.reads {
                        if matches!(reg, Reg::S(c) if c == EXEC || c == EXEC + 1) {
                            continue;
                        }
                        stack.push(rv);
                    }
                }
            }
            true
        };

        fn trace_op(
            op: &Operand,
            inst: &Inst,
            def_inst: &HashMap<Value, (usize, usize)>,
            p: &Program,
            available: &dyn Fn(Value) -> bool,
            depth: u8,
        ) -> Option<MeshAllocExpr> {
            match *op {
                Operand::Const(c) if (128..=192).contains(&c) => {
                    Some(MeshAllocExpr::Const(u32::from(c - 128)))
                }
                Operand::Const(c) if (193..=208).contains(&c) => {
                    Some(MeshAllocExpr::Const((192i32 - i32::from(c)) as u32))
                }
                Operand::Literal(k) => Some(MeshAllocExpr::Const(k)),
                Operand::Scalar { code: NULL, .. } => Some(MeshAllocExpr::Const(0)),
                Operand::Scalar { code, .. } => {
                    let v = inst.read(Reg::S(code))?;
                    trace_val(v, def_inst, p, available, depth)
                }
                _ => None,
            }
        }

        fn trace_val(
            v: Value,
            def_inst: &HashMap<Value, (usize, usize)>,
            p: &Program,
            available: &dyn Fn(Value) -> bool,
            depth: u8,
        ) -> Option<MeshAllocExpr> {
            if available(v) {
                return Some(MeshAllocExpr::Val(v));
            }
            if depth == 0 {
                return None;
            }
            let &(db, di) = def_inst.get(&v)?;
            let inst = &p.blocks[db].insts[di];
            let Fields::Sop { src, imm, .. } = &inst.fields else {
                return None;
            };
            match inst.name() {
                "s_mov_b32" => trace_op(src.first()?, inst, def_inst, p, available, depth - 1),
                "s_movk_i32" => Some(MeshAllocExpr::Const(i32::from((*imm)? as i16) as u32)),
                "s_or_b32" | "s_and_b32" | "s_xor_b32" | "s_add_u32" | "s_add_i32"
                | "s_sub_u32" | "s_sub_i32" | "s_lshl_b32" | "s_lshr_b32" | "s_ashr_i32"
                | "s_mul_i32" => {
                    let bin = match inst.name() {
                        "s_or_b32" => Bin::Or,
                        "s_and_b32" => Bin::And,
                        "s_xor_b32" => Bin::Xor,
                        "s_add_u32" | "s_add_i32" => Bin::Add,
                        "s_sub_u32" | "s_sub_i32" => Bin::Sub,
                        "s_lshl_b32" => Bin::Shl,
                        "s_lshr_b32" => Bin::LShr,
                        "s_ashr_i32" => Bin::AShr,
                        _ => Bin::Mul,
                    };
                    let a = trace_op(src.first()?, inst, def_inst, p, available, depth - 1)?;
                    let b = trace_op(src.get(1)?, inst, def_inst, p, available, depth - 1)?;
                    Some(MeshAllocExpr::Bin(bin, Box::new(a), Box::new(b)))
                }
                "s_bfe_u32" => {
                    let a = trace_op(src.first()?, inst, def_inst, p, available, depth - 1)?;
                    let b = trace_op(src.get(1)?, inst, def_inst, p, available, depth - 1)?;
                    Some(MeshAllocExpr::BfeU32(Box::new(a), Box::new(b)))
                }
                _ => None,
            }
        }

        fn check_leaves(expr: &MeshAllocExpr, ok: &dyn Fn(Value) -> bool) -> bool {
            match expr {
                MeshAllocExpr::Val(v) => ok(*v),
                MeshAllocExpr::Const(_) => true,
                MeshAllocExpr::Bin(_, a, b) => check_leaves(a, ok) && check_leaves(b, ok),
                MeshAllocExpr::BfeU32(a, b) => check_leaves(a, ok) && check_leaves(b, ok),
            }
        }

        let expr = trace_val(m0, &def_inst, p, &available_at_place, 16)?;
        if !check_leaves(&expr, &is_group_uniform) {
            return None;
        }
        Some(MeshAllocPlan {
            block: place,
            after_inst,
            expr,
        })
    }

    fn eval_mesh_alloc_expr(&mut self, expr: &MeshAllocExpr) -> Option<V> {
        let c = self.cur;
        match expr {
            MeshAllocExpr::Val(v) => self.i32_of(*v).ok(),
            MeshAllocExpr::Const(k) => Some(self.s.m.i32(*k)),
            MeshAllocExpr::Bin(bin, a, b) => {
                let a = self.eval_mesh_alloc_expr(a)?;
                let b = self.eval_mesh_alloc_expr(b)?;
                let b = match bin {
                    Bin::Shl | Bin::LShr | Bin::AShr => {
                        let mask31 = self.s.m.i32(31);
                        self.s.m.bin(c, Bin::And, b, mask31)
                    }
                    _ => b,
                };
                Some(self.s.m.bin(c, *bin, a, b))
            }
            MeshAllocExpr::BfeU32(src, ctrl) => {
                let src = self.eval_mesh_alloc_expr(src)?;
                let ctrl = self.eval_mesh_alloc_expr(ctrl)?;
                let k31 = self.s.m.i32(31);
                let k16 = self.s.m.i32(16);
                let k7f = self.s.m.i32(0x7F);
                let k32 = self.s.m.i32(32);
                let k1 = self.s.m.i32(1);
                let k0 = self.s.m.i32(0);
                let off = self.s.m.bin(c, Bin::And, ctrl, k31);
                let w_raw = self.s.m.bin(c, Bin::LShr, ctrl, k16);
                let width = self.s.m.bin(c, Bin::And, w_raw, k7f);
                let shifted = self.s.m.bin(c, Bin::LShr, src, off);
                let lt32 = self.s.m.cmp(c, pred::IULT, width, k32);
                let w_safe = self.s.m.bin(c, Bin::And, width, k31);
                let bit = self.s.m.bin(c, Bin::Shl, k1, w_safe);
                let mask_lt = self.s.m.bin(c, Bin::Sub, bit, k1);
                let all_ones = self.s.m.i32(u32::MAX);
                let mask = self.s.m.select(c, lt32, mask_lt, all_ones);
                let zero_w = self.s.m.cmp(c, pred::EQ, width, k0);
                let res = self.s.m.bin(c, Bin::And, shifted, mask);
                Some(self.s.m.select(c, zero_w, k0, res))
            }
        }
    }

    pub(super) fn emit_dynamic_mesh_counts(
        &mut self,
        mesh: super::super::shader::Mesh,
        expr: &MeshAllocExpr,
    ) {
        let void = self.s.t.void;
        let max_v = self.s.m.i32(mesh.max_vertices);
        let max_p = self.s.m.i32(mesh.max_primitives);
        let Some(packed) = self.eval_mesh_alloc_expr(expr) else {
            self.s
                .op(self.cur, "setMeshOutputCounts", Attr::NoUnwind, void, 168, &[max_v, max_p]);
            self.emit_mesh_zero_prims(mesh, None);
            return;
        };
        let c = self.cur;
        let mask12 = self.s.m.i32(0xFFF);
        let k12 = self.s.m.i32(12);
        let v_raw = self.s.m.bin(c, Bin::And, packed, mask12);
        let p_sh = self.s.m.bin(c, Bin::LShr, packed, k12);
        let p_raw = self.s.m.bin(c, Bin::And, p_sh, mask12);
        let v_ok = self.s.m.cmp(c, pred::IULT, v_raw, max_v);
        let verts = self.s.m.select(c, v_ok, v_raw, max_v);
        let p_ok = self.s.m.cmp(c, pred::IULT, p_raw, max_p);
        let prims = self.s.m.select(c, p_ok, p_raw, max_p);
        self.s
            .op(c, "setMeshOutputCounts", Attr::NoUnwind, void, 168, &[verts, prims]);
        self.mesh_counts = Some((verts, prims));
        self.emit_mesh_zero_prims(mesh, Some(prims));
    }

    pub(super) fn is_provably_bounded_loop(
        &self,
        header: usize,
        stage_limit: u32,
        def_site: &HashMap<Value, Site>,
    ) -> bool {
        #[derive(Clone, Copy)]
        enum LoopCmp {
            Eq,
            Ne,
            Lt,
            Le,
            Gt,
            Ge,
        }
        impl LoopCmp {
            fn invert(self) -> Self {
                match self {
                    Self::Eq => Self::Ne,
                    Self::Ne => Self::Eq,
                    Self::Lt => Self::Ge,
                    Self::Le => Self::Gt,
                    Self::Gt => Self::Le,
                    Self::Ge => Self::Lt,
                }
            }
            fn flip(self) -> Self {
                match self {
                    Self::Eq => Self::Eq,
                    Self::Ne => Self::Ne,
                    Self::Lt => Self::Gt,
                    Self::Le => Self::Ge,
                    Self::Gt => Self::Lt,
                    Self::Ge => Self::Le,
                }
            }
            fn eval(self, signed: bool, a: u32, b: u32) -> bool {
                if signed {
                    let (a, b) = (a as i32, b as i32);
                    match self {
                        Self::Eq => a == b,
                        Self::Ne => a != b,
                        Self::Lt => a < b,
                        Self::Le => a <= b,
                        Self::Gt => a > b,
                        Self::Ge => a >= b,
                    }
                } else {
                    match self {
                        Self::Eq => a == b,
                        Self::Ne => a != b,
                        Self::Lt => a < b,
                        Self::Le => a <= b,
                        Self::Gt => a > b,
                        Self::Ge => a >= b,
                    }
                }
            }
        }
        #[derive(Clone, Copy)]
        enum LoopArg {
            Val(Value),
            Const(u32),
        }
        fn eval_operand(inst: &Inst, op: &Operand) -> Option<LoopArg> {
            match *op {
                Operand::Scalar { code: NULL, .. } => Some(LoopArg::Const(0)),
                Operand::Scalar { code, .. } => inst.read(Reg::S(code)).map(LoopArg::Val),
                Operand::Vector { reg, .. } => inst.read(Reg::V(reg)).map(LoopArg::Val),
                Operand::Literal(k) => Some(LoopArg::Const(k)),
                Operand::Const(c) => crate::resource::inline(c).map(LoopArg::Const),
                _ => None,
            }
        }
        fn clean_valu(inst: &Inst) -> Option<&crate::gfx10::Valu> {
            let Fields::Valu(fv) = &inst.fields else {
                return None;
            };
            (fv.dpp.is_none()
                && fv.sdwa.is_none()
                && fv.abs == 0
                && fv.neg == 0
                && !fv.clamp
                && fv.omod == 0)
                .then_some(fv)
        }
        fn strip_copies(
            p: &Program,
            st: &Structured,
            def_site: &HashMap<Value, Site>,
            mut v: Value,
        ) -> Value {
            for _ in 0..4 {
                let Some(&(b, i)) = def_site.get(&v) else {
                    break;
                };
                if st.guards[b][i].is_some() {
                    break;
                }
                let inst = &p.blocks[b].insts[i];
                let src = match inst.name() {
                    "s_mov_b32" => match &inst.fields {
                        Fields::Sop { src, .. } if src.len() == 1 => src[0],
                        _ => break,
                    },
                    "v_mov_b32" => match clean_valu(inst) {
                        Some(fv) if fv.src.len() == 1 => fv.src[0],
                        _ => break,
                    },
                    _ => break,
                };
                match eval_operand(inst, &src) {
                    Some(LoopArg::Val(next)) => v = next,
                    _ => break,
                }
            }
            v
        }
        fn const_u32(
            p: &Program,
            st: &Structured,
            def_site: &HashMap<Value, Site>,
            v: Value,
        ) -> Option<u32> {
            let v = strip_copies(p, st, def_site, v);
            let &(b, i) = def_site.get(&v)?;
            if st.guards[b][i].is_some() {
                return None;
            }
            let inst = &p.blocks[b].insts[i];
            match inst.name() {
                "s_movk_i32" => match &inst.fields {
                    Fields::Sop { imm: Some(imm), .. } => Some(*imm as i16 as i32 as u32),
                    _ => None,
                },
                "s_mov_b32" => match &inst.fields {
                    Fields::Sop { src, .. } => match eval_operand(inst, src.first()?)? {
                        LoopArg::Const(k) => Some(k),
                        LoopArg::Val(_) => None,
                    },
                    _ => None,
                },
                "v_mov_b32" => {
                    let fv = clean_valu(inst)?;
                    match eval_operand(inst, fv.src.first()?)? {
                        LoopArg::Const(k) => Some(k),
                        LoopArg::Val(_) => None,
                    }
                }
                _ => None,
            }
        }
        fn resolve_arg(
            p: &Program,
            st: &Structured,
            def_site: &HashMap<Value, Site>,
            arg: LoopArg,
        ) -> LoopArg {
            match arg {
                LoopArg::Const(k) => LoopArg::Const(k),
                LoopArg::Val(v) => match const_u32(p, st, def_site, v) {
                    Some(k) => LoopArg::Const(k),
                    None => LoopArg::Val(strip_copies(p, st, def_site, v)),
                },
            }
        }
        fn parse_cmp(
            p: &Program,
            st: &Structured,
            site: Site,
        ) -> Option<(LoopArg, LoopArg, LoopCmp, bool)> {
            if st.guards[site.0][site.1].is_some() {
                return None;
            }
            let inst = &p.blocks[site.0].insts[site.1];
            let name = inst.name();
            if let Some(op) = name.strip_prefix("s_cmp_").or(name.strip_prefix("s_cmpk_")) {
                if !op.ends_with("_i32") && !op.ends_with("_u32") {
                    return None;
                }
                let signed = op.ends_with("_i32");
                let pred = match op.get(..2)? {
                    "eq" => LoopCmp::Eq,
                    "lg" => LoopCmp::Ne,
                    "lt" => LoopCmp::Lt,
                    "le" => LoopCmp::Le,
                    "gt" => LoopCmp::Gt,
                    "ge" => LoopCmp::Ge,
                    _ => return None,
                };
                let Fields::Sop { src, imm, .. } = &inst.fields else {
                    return None;
                };
                let a = eval_operand(inst, src.first()?)?;
                let b = if name.starts_with("s_cmpk_") {
                    let k = (*imm)?;
                    LoopArg::Const(if signed {
                        k as i16 as i32 as u32
                    } else {
                        u32::from(k)
                    })
                } else {
                    eval_operand(inst, src.get(1)?)?
                };
                return Some((a, b, pred, signed));
            }
            if let Some(rest) = name.strip_prefix("v_cmp_").or(name.strip_prefix("v_cmpx_")) {
                let fv = clean_valu(inst)?;
                let (op, ty) = rest.rsplit_once('_')?;
                if !matches!(ty, "i32" | "u32") {
                    return None;
                }
                let signed = ty == "i32";
                let pred = match op {
                    "eq" => LoopCmp::Eq,
                    "ne" | "lg" => LoopCmp::Ne,
                    "lt" => LoopCmp::Lt,
                    "le" => LoopCmp::Le,
                    "gt" => LoopCmp::Gt,
                    "ge" => LoopCmp::Ge,
                    _ => return None,
                };
                let a = eval_operand(inst, fv.src.first()?)?;
                let b = eval_operand(inst, fv.src.get(1)?)?;
                return Some((a, b, pred, signed));
            }
            None
        }
        fn parse_step(
            p: &Program,
            st: &Structured,
            def_site: &HashMap<Value, Site>,
            step_v: Value,
            phi_v: Value,
        ) -> Option<(usize, Value, i64)> {
            let v = strip_copies(p, st, def_site, step_v);
            let &(sb, si) = def_site.get(&v)?;
            if st.guards[sb][si].is_some() {
                return None;
            }
            let inst = &p.blocks[sb].insts[si];
            let name = inst.name();
            let delta = match name {
                "s_addk_i32" => {
                    let Fields::Sop {
                        dst: Some(d),
                        imm: Some(imm),
                        ..
                    } = &inst.fields
                    else {
                        return None;
                    };
                    match resolve_arg(p, st, def_site, eval_operand(inst, d)?) {
                        LoopArg::Val(x) if x == phi_v => i64::from(*imm as i16),
                        _ => return None,
                    }
                }
                "s_add_u32" | "s_add_i32" => {
                    let Fields::Sop { src, .. } = &inst.fields else {
                        return None;
                    };
                    let a = resolve_arg(p, st, def_site, eval_operand(inst, src.first()?)?);
                    let b = resolve_arg(p, st, def_site, eval_operand(inst, src.get(1)?)?);
                    match (a, b) {
                        (LoopArg::Val(x), LoopArg::Const(k))
                        | (LoopArg::Const(k), LoopArg::Val(x))
                            if x == phi_v =>
                        {
                            i64::from(k as i32)
                        }
                        _ => return None,
                    }
                }
                "s_sub_u32" | "s_sub_i32" => {
                    let Fields::Sop { src, .. } = &inst.fields else {
                        return None;
                    };
                    let a = resolve_arg(p, st, def_site, eval_operand(inst, src.first()?)?);
                    let b = resolve_arg(p, st, def_site, eval_operand(inst, src.get(1)?)?);
                    match (a, b) {
                        (LoopArg::Val(x), LoopArg::Const(k)) if x == phi_v => {
                            -i64::from(k as i32)
                        }
                        _ => return None,
                    }
                }
                "v_add_nc_u32" => {
                    let fv = clean_valu(inst)?;
                    let a = resolve_arg(p, st, def_site, eval_operand(inst, fv.src.first()?)?);
                    let b = resolve_arg(p, st, def_site, eval_operand(inst, fv.src.get(1)?)?);
                    match (a, b) {
                        (LoopArg::Val(x), LoopArg::Const(k))
                        | (LoopArg::Const(k), LoopArg::Val(x))
                            if x == phi_v =>
                        {
                            i64::from(k as i32)
                        }
                        _ => return None,
                    }
                }
                "v_sub_nc_u32" => {
                    let fv = clean_valu(inst)?;
                    let a = resolve_arg(p, st, def_site, eval_operand(inst, fv.src.first()?)?);
                    let b = resolve_arg(p, st, def_site, eval_operand(inst, fv.src.get(1)?)?);
                    match (a, b) {
                        (LoopArg::Val(x), LoopArg::Const(k)) if x == phi_v => {
                            -i64::from(k as i32)
                        }
                        _ => return None,
                    }
                }
                "v_subrev_nc_u32" => {
                    let fv = clean_valu(inst)?;
                    let a = resolve_arg(p, st, def_site, eval_operand(inst, fv.src.first()?)?);
                    let b = resolve_arg(p, st, def_site, eval_operand(inst, fv.src.get(1)?)?);
                    match (a, b) {
                        (LoopArg::Const(k), LoopArg::Val(x)) if x == phi_v => {
                            -i64::from(k as i32)
                        }
                        _ => return None,
                    }
                }
                _ => return None,
            };
            if delta == 0 || delta.unsigned_abs() > u64::from(i32::MAX as u32) {
                return None;
            }
            Some((sb, v, delta))
        }
        fn bounded_trips(
            init: u32,
            delta: i64,
            bound: u32,
            pred: LoopCmp,
            signed: bool,
            post_inc: bool,
            stage_limit: u32,
        ) -> bool {
            if stage_limit == 0 {
                return false;
            }
            let cap = (stage_limit - 1).min(1 << 16);
            let step_no_wrap = |cur: u32| -> Option<u32> {
                if signed {
                    let next = i64::from(cur as i32) + delta;
                    (i64::from(i32::MIN)..=i64::from(i32::MAX))
                        .contains(&next)
                        .then_some(next as i32 as u32)
                } else {
                    let next = i64::from(cur) + delta;
                    (0..=i64::from(u32::MAX))
                        .contains(&next)
                        .then_some(next as u32)
                }
            };
            let mut cur = init;
            for _ in 0..=cap {
                if post_inc {
                    let Some(next) = step_no_wrap(cur) else {
                        return false;
                    };
                    if !pred.eval(signed, next, bound) {
                        return true;
                    }
                    cur = next;
                } else {
                    if !pred.eval(signed, cur, bound) {
                        return true;
                    }
                    let Some(next) = step_no_wrap(cur) else {
                        return false;
                    };
                    cur = next;
                }
            }
            false
        }

        let p = self.x.p;
        let st = self.x.st;
        let mut back_preds = Vec::new();
        let mut entry_preds = Vec::new();
        for (idx, &q) in p.blocks[header].preds.iter().enumerate() {
            if self.block[q].is_none() {
                continue;
            }
            if self.rpo[header] <= self.rpo[q] {
                back_preds.push((idx, q));
            } else {
                entry_preds.push((idx, q));
            }
        }
        if back_preds.len() != 1 || entry_preds.is_empty() {
            return false;
        }
        let (latch_pred_idx, latch) = back_preds[0];
        if !self.dominates(header, latch) {
            return false;
        }
        let mut body = HashSet::new();
        body.insert(header);
        let mut work = Vec::new();
        if body.insert(latch) {
            work.push(latch);
        }
        while let Some(u) = work.pop() {
            if self.block[u].is_none() || !self.dominates(header, u) {
                return false;
            }
            for &pred in &p.blocks[u].preds {
                if self.block[pred].is_some() && body.insert(pred) {
                    work.push(pred);
                }
            }
        }
        let mut exit_candidates = vec![latch];
        if header != latch {
            exit_candidates.push(header);
        }
        for exit_blk in exit_candidates {
            if st.wide.contains(&exit_blk) {
                continue;
            }
            let LaneExit::Branch {
                when,
                taken,
                not_taken,
            } = st.exits[exit_blk]
            else {
                continue;
            };
            let stay_when_true = if exit_blk == latch {
                if taken == header && !body.contains(&not_taken) {
                    true
                } else if not_taken == header && !body.contains(&taken) {
                    false
                } else {
                    continue;
                }
            } else if body.contains(&taken) && !body.contains(&not_taken) {
                true
            } else if body.contains(&not_taken) && !body.contains(&taken) {
                false
            } else {
                continue;
            };
            let (atom, cmp_stay_true) = match st.bools.node(when) {
                Some((atom, Bool::FALSE, Bool::TRUE)) => (atom, stay_when_true),
                Some((atom, Bool::TRUE, Bool::FALSE)) => (atom, !stay_when_true),
                _ => continue,
            };
            let cmp_val = match atom {
                Atom::Uniform(v) | Atom::Lane(v) => v,
                _ => continue,
            };
            let Some(&cmp_site) = def_site.get(&cmp_val) else {
                continue;
            };
            if !body.contains(&cmp_site.0) || !self.dominates(cmp_site.0, exit_blk) {
                continue;
            }
            let Some((raw_a, raw_b, raw_pred, signed)) = parse_cmp(p, st, cmp_site) else {
                continue;
            };
            let mut cont_pred = if cmp_stay_true {
                raw_pred
            } else {
                raw_pred.invert()
            };
            let (tested_v, bound) = match (
                resolve_arg(p, st, def_site, raw_a),
                resolve_arg(p, st, def_site, raw_b),
            ) {
                (LoopArg::Val(v), LoopArg::Const(k)) => (v, k),
                (LoopArg::Const(k), LoopArg::Val(v)) => {
                    cont_pred = cont_pred.flip();
                    (v, k)
                }
                _ => continue,
            };
            for phi in &p.blocks[header].phis {
                if !matches!(phi.reg, Reg::S(c) if c != EXEC && c != EXEC + 1)
                    && !matches!(phi.reg, Reg::V(_))
                {
                    continue;
                }
                let Some((step_blk, step_v, delta)) =
                    parse_step(p, st, def_site, phi.args[latch_pred_idx], phi.value)
                else {
                    continue;
                };
                if !body.contains(&step_blk) || !self.dominates(step_blk, latch) {
                    continue;
                }
                let post_inc = if tested_v == phi.value {
                    false
                } else if tested_v == step_v {
                    true
                } else {
                    continue;
                };
                let mut inits = Vec::with_capacity(entry_preds.len());
                let mut all_const = true;
                for &(pred_idx, _) in &entry_preds {
                    if let Some(k) = const_u32(p, st, def_site, phi.args[pred_idx]) {
                        inits.push(k);
                    } else {
                        all_const = false;
                        break;
                    }
                }
                if !all_const {
                    continue;
                }
                if inits.into_iter().all(|init| {
                    bounded_trips(init, delta, bound, cont_pred, signed, post_inc, stage_limit)
                }) {
                    return true;
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::ComputeIo;
    use crate::{io, resource, structure};

    const S_ENDPGM: u32 = 0xBF81_0000;

    fn root(root: RootType, user_data: u8, slot: u8) -> crate::native::RootParam {
        crate::native::RootParam {
            root,
            table_offset_dwords: 0,
            sgprs: if root == RootType::Descriptor { 4 } else { 1 },
            base_register: 0,
            user_data,
            slot,
        }
    }

    fn lower_cs(
        words: &[u32],
        layout: Vec<crate::native::RootParam>,
        used: Vec<UsedResource>,
        wave64: bool,
        threads: [u32; 3],
        rsrc2: u32,
    ) -> Result<Lowered, ShaderError> {
        let native = NativeProgram {
            stage: HwStage::Cs,
            wave64,
            vgprs: 16,
            layout,
            used,
            io: StageIo::Cs(ComputeIo { rsrc2, threads }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let p = crate::spill::build(&native)?;
        let st = structure::structure(&p)?;
        let res = resource::track(&p, &native.layout, native.stage, Some(&st))?;
        let io = io::raise(&p, &native)?;
        super::super::lower(&Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &io,
            res: &res,
            inputs: vec![],
            outputs: vec![],
            prims: vec![],
            mesh_stride: 0,
        })
    }

    #[test]
    fn lds_accumulator_inits_are_hoisted() {
        let layout = vec![root(RootType::Constants, 0, 0)];
        let make = |max_start: u32, stray: bool, atomics: bool| {
            let mut body = vec![
                0xBE8C_047E, // s_mov_b64 s[12:13], exec
                0x7DD2_0080, // v_cmpx_eq_u32 exec, 0, v0
                0x7E06_02FF,
                max_start,
                0x7E08_02C1, // v_mov_b32 v4, -1
                0x7E0A_0280, // v_mov_b32 v5, 0
                0xD838_0100,
                0x0004_0305, // ds_write2_b32 v5, v3, v4 offset1:1
                0xBEFE_040C, // s_mov_b64 exec, s[12:13]
                0x7E0A_0280, // v_mov_b32 v5, 0
            ];
            if stray {
                body.extend([0xD834_0000, 0x0000_0000]);
            }
            if atomics {
                body.extend([
                    0xD81C_0004,
                    0x0000_0005, // ds_min_u32 v5, v0 offset:4
                    0xD820_0000,
                    0x0000_0005, // ds_max_u32 v5, v0
                ]);
            }
            body.push(S_ENDPGM);
            let native = NativeProgram {
                stage: HwStage::Cs,
                wave64: true,
                vgprs: 16,
                layout: layout.clone(),
                used: vec![],
                io: StageIo::Cs(ComputeIo {
                    rsrc2: (1 << 15) | (4 << 1),
                    threads: [64, 1, 1],
                }),
                code: body.iter().flat_map(|w| w.to_le_bytes()).collect(),
            };
            let p = crate::spill::build(&native).expect("spill");
            super::lds_init_hoists(&p, 128)
        };
        assert_eq!(make(0, false, true), [(0, 0), (1, u32::MAX)]);
        assert_eq!(make(5, false, true), [(1, u32::MAX)]);
        assert_eq!(make(0, false, false), []);
        assert_eq!(make(0, true, true), []);

        // Switch gating: off leaves lds_hoisted false; on hoists + emits barrier and validates.
        let body = [
            0xBE8C_037E, // s_mov_b32 s12, exec_lo
            0x7DD2_0080, // v_cmpx_eq_u32 exec, 0, v0
            0x7E06_02FF,
            0,
            0x7E08_02C1, // v_mov_b32 v4, -1
            0x7E0A_0280, // v_mov_b32 v5, 0
            0xD838_0100,
            0x0004_0305, // ds_write2_b32 v5, v3, v4 offset1:1
            0xBEFE_030C, // s_mov_b32 exec_lo, s12
            0x7E0A_0280,
            0xD81C_0004,
            0x0000_0005,
            0xD820_0000,
            0x0000_0005,
            S_ENDPGM,
        ];
        let prev = TEST_LDS_INIT_HOIST.replace(Some(false));
        let off = lower_cs(&body, layout.clone(), vec![], false, [32, 1, 1], (1 << 15) | (4 << 1))
            .unwrap();
        assert!(!off.lds_hoisted);
        TEST_LDS_INIT_HOIST.set(Some(true));
        let on = lower_cs(&body, layout, vec![], false, [32, 1, 1], (1 << 15) | (4 << 1)).unwrap();
        TEST_LDS_INIT_HOIST.set(prev);
        assert!(on.lds_hoisted);
        assert!(on.barrier_modes.len() > off.barrier_modes.len());
    }

    #[test]
    fn narrow_barrier_uses_waitcnt_to_drop_unneeded_uav_fences() {
        const S_BARRIER: u32 = 0xBF8A_0000;
        const S_WAITCNT_LGKM0: u32 = 0xBF8C_C07F;
        const S_WAITCNT_VM0: u32 = 0xBF8C_3F70;

        let layout = vec![root(RootType::Table, 0, 0)];
        let used = vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 4,
            dwords: 4,
            user_data: 0,
            slot: 0,
        }];
        let pre: [u32; 4] = [
            0xBE84_0300, // s_mov_b32 s4, s0
            0xBE85_0380, // s_mov_b32 s5, 0
            0xF408_0202,
            0xFA00_0000, // s_load_dwordx4 s[8:11], s[4:5], null
        ];
        let store_plain: [u32; 2] = [0xE070_0000, 0x8002_0100]; // buffer_store_dword v1, v0, s[8:11], 0
        let load_uav: [u32; 2] = [0xE030_0000, 0x8002_0100]; // buffer_load_dword v1, v0, s[8:11], 0
        let ds_write: [u32; 2] = [0xD834_0000, 0x0000_0100]; // ds_write_b32 v0, v1
        let ds_read: [u32; 2] = [0xD8D8_0000, 0x0200_0000]; // ds_read_b32 v2, v0

        // (a) lgkmcnt(0) only before s_barrier -> narrows to mode 9 (GROUP_SYNC | TGSM_FENCE).
        let mut lgkm_only = Vec::new();
        lgkm_only.extend_from_slice(&pre);
        lgkm_only.extend_from_slice(&store_plain);
        lgkm_only.extend_from_slice(&ds_write);
        lgkm_only.push(S_WAITCNT_LGKM0);
        lgkm_only.push(S_BARRIER);
        lgkm_only.extend_from_slice(&ds_read);
        lgkm_only.extend_from_slice(&load_uav);
        lgkm_only.push(S_ENDPGM);
        let lds_rsrc2 = (1 << 15) | (1 << 1);
        let prev_nb = TEST_NARROW_BARRIER.replace(Some(true));
        let l_narrow = lower_cs(
            &lgkm_only,
            layout.clone(),
            used.clone(),
            false,
            [64, 1, 1],
            lds_rsrc2,
        )
        .unwrap();
        assert_eq!(l_narrow.barrier_modes, vec![9]);

        // (b) Waited UAV store + UAV load after barrier -> mode 13 (TGSM + UAV_GROUP).
        let mut waited_uav = Vec::new();
        waited_uav.extend_from_slice(&pre);
        waited_uav.extend_from_slice(&store_plain);
        waited_uav.push(S_WAITCNT_VM0);
        waited_uav.push(S_BARRIER);
        waited_uav.extend_from_slice(&load_uav);
        waited_uav.push(S_ENDPGM);
        let l_waited = lower_cs(
            &waited_uav,
            layout.clone(),
            used.clone(),
            false,
            [64, 1, 1],
            lds_rsrc2,
        )
        .unwrap();
        assert_eq!(l_waited.barrier_modes, vec![13]);

        // (c) VICTORY_NARROW_BARRIER=0 -> default mode 11 (GROUP_SYNC | UAV_GLOBAL | TGSM_FENCE).
        TEST_NARROW_BARRIER.set(Some(false));
        let l_off = lower_cs(&lgkm_only, layout, used, false, [64, 1, 1], lds_rsrc2).unwrap();
        assert_eq!(l_off.barrier_modes, vec![11]);
        TEST_NARROW_BARRIER.set(prev_nb);
    }

    #[test]
    fn bounded_loop_elision_drops_safety_counter_only_when_provable() {
        let const_asc = [
            0xBE84_0380u32, // s_mov_b32 s4, 0
            0x8004_8104,    // loop: s_add_u32 s4, s4, 1
            0xBF0A_8804,    // s_cmp_lt_u32 s4, 8
            0xBF85_FFFD,    // s_cbranch_scc1 loop
            S_ENDPGM,
        ];
        let dyn_bound = [
            0xBE84_0380u32,
            0x8004_8104,
            0xBF0A_0004, // s_cmp_lt_u32 s4, s0
            0xBF85_FFFD,
            S_ENDPGM,
        ];
        let prev = TEST_BOUNDED_LOOP_ELIDE.replace(Some(true));
        let l_asc = lower_cs(
            &const_asc,
            vec![root(RootType::Constants, 0, 0)],
            vec![],
            false,
            [64, 1, 1],
            1 << 1,
        )
        .unwrap();
        let l_dyn = lower_cs(
            &dyn_bound,
            vec![root(RootType::Constants, 0, 0)],
            vec![],
            false,
            [64, 1, 1],
            1 << 1,
        )
        .unwrap();
        TEST_BOUNDED_LOOP_ELIDE.set(Some(false));
        let l_off = lower_cs(
            &const_asc,
            vec![root(RootType::Constants, 0, 0)],
            vec![],
            false,
            [64, 1, 1],
            1 << 1,
        )
        .unwrap();
        TEST_BOUNDED_LOOP_ELIDE.set(prev);
        assert_eq!(l_asc.loop_counters, 0);
        assert_eq!(l_dyn.loop_counters, 1);
        assert_eq!(l_off.loop_counters, 1);
    }

    #[test]
    fn dynamic_mesh_alloc_counts_traces_gs_alloc_req() {
        let ms = NativeProgram {
            stage: HwStage::Ms,
            wave64: false,
            vgprs: 10,
            layout: vec![root(RootType::Constants, 0, 0)],
            used: vec![],
            io: StageIo::Ms(crate::native::MeshIo {
                outputs: vec![],
                clip_cntl: 0,
                threads: 128,
                max_vertices: 128,
                max_primitives: 128,
                topology: 2,
                lds_bytes: 0,
            }),
            code: [
                0xBEFC_0308u32, // s_mov_b32 m0, s8 (wait: s0 in constants)
                0xBF90_0009,    // s_sendmsg GS_ALLOC_REQ
                0x7E00_02F2,    // v_mov_b32 v0, 1.0
                0x7E02_0280,    // v_mov_b32 v1, 0
                0xF800_0941,
                0x0000_0001,    // exp prim v1
                0xF800_08CF,
                0x0000_0000,    // exp pos0 v0, v0, v0, v0
                S_ENDPGM,
            ]
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect(),
        };
        let p_ms = crate::spill::build(&ms).unwrap();
        let st_ms = structure::structure(&p_ms).unwrap();
        let res_ms = resource::track(&p_ms, &ms.layout, ms.stage, Some(&st_ms)).unwrap();
        let io_ms = io::raise(&p_ms, &ms).unwrap();
        let pos = crate::emit::container::SigElement {
            name: "SV_Position".into(),
            index: 0,
            kind: 3,
            comp: 9,
            interp: 0,
            row: Some(0),
            col: 0,
            cols: 4,
            usage: 0xF,
            half: false,
        };
        let parts = Parts {
            native: &ms,
            p: &p_ms,
            st: &st_ms,
            io: &io_ms,
            res: &res_ms,
            inputs: vec![],
            outputs: vec![pos],
            prims: vec![],
            mesh_stride: 1,
        };
        let prev = TEST_MESH_ALLOC_COUNTS.replace(Some(false));
        let l_off = super::super::lower(&parts).unwrap();
        assert!(!l_off.dynamic_mesh_counts);
        TEST_MESH_ALLOC_COUNTS.set(Some(true));
        let l_on = super::super::lower(&parts).unwrap();
        TEST_MESH_ALLOC_COUNTS.set(prev);
        assert!(l_on.dynamic_mesh_counts);
    }
}
