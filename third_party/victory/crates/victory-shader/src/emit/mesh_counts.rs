//! (El1xr) `VICTORY_MESH_ALLOC_COUNTS=1`: a mesh program declares the output counts its
//! console allocation request (`s_sendmsg` GS_ALLOC_REQ, `m0` = vertices | primitives << 12)
//! asks for, not the declared maxima. Off, every group promises the host its maxima and culls
//! the primitives it does not write (`Lower::mesh_prologue`), which the host still processes.
//! The count is traced back from `m0` to group-uniform values; where the trace fails, the
//! program keeps the maxima. Writes past the counts are skipped.
//!
//! Ported by hand from monte-alt/vesper (`lower_opts.rs`, GPL-3.0), by way of El1xr's unmerged
//! exp/perfgpu (`find_mesh_alloc_plan` / `emit_dynamic_mesh_counts`).

use std::collections::{HashMap, HashSet};

use super::*;

/// `VICTORY_MESH_ALLOC_COUNTS=1` (off by default).
pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_ON.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_MESH_ALLOC_COUNTS").is_some_and(|v| v == "1"))
}

#[cfg(test)]
#[path = "mesh_counts_tests.rs"]
mod tests;

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_ON: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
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
    pub(super) fn idom_dominates(&self, a: usize, mut b: usize) -> bool {
        while b != a {
            let d = *self.idom.get(b).unwrap_or(&usize::MAX);
            if d == b || d == usize::MAX {
                return false;
            }
            b = d;
        }
        true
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
                && exp_blocks.iter().all(|&eb| self.idom_dominates(cand, eb))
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
                    self.idom_dominates(db, place)
                }
            } else if let Some(&(db, _)) = self.phi_at.get(&v) {
                self.idom_dominates(db, place)
            } else {
                true
            }
        };
        let is_group_uniform = |root: Value| -> bool {
            let mut visited = HashSet::new();
            let mut stack = vec![root];
            while let Some(v) = stack.pop() {
                if !visited.insert(v) {
                    continue;
                }
                if visited.len() > 64 {
                    return false;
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
}
