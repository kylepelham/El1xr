//! [`super::ARMS`] (`VICTORY_SELECT_ARMS=1`): a value only a select's arm reads takes the
//! condition as that arm's. A guarded console instruction lowers as a select between its new
//! value and the register's old one; a run of guarded instructions under one guard reads each
//! other's guarded results, so each select's chosen arm is made of selects on the same
//! condition, which there can only give their own arm of that side. The pass gives the arm's
//! value directly and the inner select is left unread (then [`super::DEAD`]).
//!
//! What each instruction is read under: the side of a select's condition its arm is, or that of
//! the instructions that read it, where all of them agree and each is arithmetic that cannot
//! fault (no division, no memory, no handle, no wave operation). Joins, branches and every other
//! instruction read a value under no condition. In an instruction read under `c == side` alone,
//! an operand `select(c, x, y)` is that side's arm: the instruction's value only changes where
//! `c` is the other side, where nothing reads it. The arm put in its place was read by that
//! select under the same condition, so whatever this pass assumed of it holds there too.
//!
//! Exact: every effect and every value an effect or a join reads is unchanged for every input.

use std::collections::HashMap;

use super::super::{Bin, Inst, Module, Op, Term, Ty, V, for_each_operand};
use super::{Effect, map_operands};

/// Under what the reads of an instruction happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ctx {
    /// Nothing reads it (yet).
    Unread,
    /// Every read is where the condition (a value with no `xor true` around it) is this bit.
    When(V, bool),
    /// Read under no single condition.
    Any,
}

#[cfg(test)]
thread_local! {
    /// Tests: the switch on for this thread.
    pub(in crate::emit) static FORCED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the pass runs (`VICTORY_SELECT_ARMS=1`). Retranslates (shader cache key).
pub fn on() -> bool {
    #[cfg(test)]
    if FORCED.get() {
        return true;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SELECT_ARMS").is_some_and(|v| v == "1"))
}

fn meet(a: Ctx, b: Ctx) -> Ctx {
    match (a, b) {
        (Ctx::Unread, x) | (x, Ctx::Unread) => x,
        (x, y) if x == y => x,
        _ => Ctx::Any,
    }
}

impl Module {
    /// `c` as a condition with its `xor true`s taken off: the value, and whether `c` is its
    /// opposite.
    fn polarity(&self, mut c: V) -> (V, bool) {
        let mut flipped = false;
        while let V::Inst(i) = c {
            match self.insts[i as usize].op {
                Op::Bin(Bin::Xor, a, k) | Op::Bin(Bin::Xor, k, a)
                    if self.int_k(k) == Some((1, 1)) =>
                {
                    c = a;
                    flipped = !flipped;
                }
                _ => break,
            }
        }
        (c, flipped)
    }

    /// Whether instruction `i` passes the condition it is read under on to its operands:
    /// arithmetic that gives some value for any operands and does nothing else.
    fn passes_on(&self, effects: &[Effect], i: u32) -> bool {
        match &self.insts[i as usize].op {
            Op::Bin(op, ..) => !matches!(op, Bin::UDiv | Bin::SDiv | Bin::URem),
            Op::Cast(..) | Op::Cmp(..) | Op::Select(..) | Op::Extract(..) => true,
            Op::Call(f, _) => {
                let func = &self.funcs[*f as usize];
                effects[*f as usize] == Effect::Pure
                    && [
                        "dx.op.unary",
                        "dx.op.binary",
                        "dx.op.tertiary",
                        "dx.op.quaternary",
                        "dx.op.legacyF",
                        "dx.op.dot",
                        "dx.op.bitcast",
                        "dx.op.makeDouble",
                    ]
                    .iter()
                    .any(|p| func.name.starts_with(p))
            }
            _ => false,
        }
    }

    /// `v` with the selects on `base` that give their arm for `base == value` passed through.
    fn arm_of(&self, mut v: V, base: V, value: bool) -> V {
        while let V::Inst(i) = v {
            let Op::Select(c, x, y) = self.insts[i as usize].op else {
                break;
            };
            let (b, flipped) = self.polarity(c);
            if b != base {
                break;
            }
            v = if value != flipped { x } else { y };
        }
        v
    }

    /// [`Self::arm_of`], and through a cast: a cast of a select on `base` (a register read as a
    /// float, which other instructions read too) is made again of the arm, before the
    /// instruction being rewritten (`kept` ends there).
    fn arm_through(
        &mut self,
        v: V,
        base: V,
        value: bool,
        made: &mut HashMap<(u8, Ty, V), V>,
        kept: &mut Vec<u32>,
    ) -> V {
        let arm = self.arm_of(v, base, value);
        if arm != v {
            return arm;
        }
        let V::Inst(j) = v else { return v };
        let (ty, Op::Cast(cast, from)) = (self.insts[j as usize].ty, &self.insts[j as usize].op) else {
            return v;
        };
        let (cast, from) = (*cast, *from);
        let arm = self.arm_of(from, base, value);
        if arm == from {
            return v;
        }
        *made.entry((cast as u8, ty, arm)).or_insert_with(|| {
            let n = self.insts.len() as u32;
            self.insts.push(Inst { ty, op: Op::Cast(cast, arm) });
            kept.push(n);
            V::Inst(n)
        })
    }

    /// The pass. Returns whether an operand changed.
    pub(super) fn arms(&mut self) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let effects = self.effects();
        let tree = self.dominator_tree();
        let mut ctx = vec![Ctx::Unread; self.insts.len()];
        let mut reached = vec![false; self.blocks.len()];
        for &b in &tree.order {
            reached[b] = true;
        }
        let any = |ctx: &mut [Ctx], v: V| {
            if let V::Inst(j) = v {
                ctx[j as usize] = Ctx::Any;
            }
        };
        // Joins, branches and blocks the walk below does not see read under no condition.
        for (b, blk) in self.blocks.iter().enumerate() {
            if let Some(Term::CondBr(c, ..)) = blk.term {
                any(&mut ctx, c);
            }
            for &p in &blk.phis {
                for_each_operand(&self.insts[p as usize].op, |v| any(&mut ctx, v));
            }
            if !reached[b] {
                for &i in &blk.body {
                    for_each_operand(&self.insts[i as usize].op, |v| any(&mut ctx, v));
                }
            }
        }
        // Every other read comes after what it reads in this order (a block's dominators before
        // it), so walked backwards each instruction's reads are all known when it is reached.
        for &b in tree.order.iter().rev() {
            for &i in self.blocks[b].body.iter().rev() {
                let mine = ctx[i as usize];
                let passes = self.passes_on(&effects, i);
                let give = |ctx: &mut [Ctx], v: V, c: Ctx| {
                    if let V::Inst(j) = v {
                        ctx[j as usize] = meet(ctx[j as usize], c);
                    }
                };
                let through = if passes { mine } else { Ctx::Any };
                match self.insts[i as usize].op {
                    Op::Select(c, t, f) => {
                        let (base, flipped) = self.polarity(c);
                        give(&mut ctx, c, through);
                        give(&mut ctx, t, Ctx::When(base, !flipped));
                        give(&mut ctx, f, Ctx::When(base, flipped));
                    }
                    ref op => for_each_operand(op, |v| give(&mut ctx, v, through)),
                }
            }
        }
        let mut changed = false;
        for &b in &tree.order {
            let body = std::mem::take(&mut self.blocks[b].body);
            let mut kept = Vec::with_capacity(body.len());
            // The casts this block made of a select's arm, for the next reads of the same.
            let mut made: HashMap<(u8, Ty, V), V> = HashMap::new();
            for i in body {
                let mut op = self.insts[i as usize].op.clone();
                if let Op::Select(c, t, f) = op {
                    let (base, flipped) = self.polarity(c);
                    let t = self.arm_through(t, base, !flipped, &mut made, &mut kept);
                    let f = self.arm_through(f, base, flipped, &mut made, &mut kept);
                    op = Op::Select(c, t, f);
                }
                if let Ctx::When(base, value) = ctx[i as usize]
                    && self.passes_on(&effects, i)
                {
                    map_operands(&mut op, |v| self.arm_through(v, base, value, &mut made, &mut kept));
                }
                let mut old = Vec::new();
                for_each_operand(&self.insts[i as usize].op, |v| old.push(v));
                let mut new = Vec::new();
                for_each_operand(&op, |v| new.push(v));
                if old != new {
                    self.insts[i as usize].op = op;
                    changed = true;
                }
                kept.push(i);
            }
            self.blocks[b].body = kept;
        }
        changed
    }
}
