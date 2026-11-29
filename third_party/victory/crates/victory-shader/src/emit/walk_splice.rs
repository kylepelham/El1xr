//! The shadow splice made without a hand-written table (`VICTORY_NATIVE_SHADOW_AUTO=1`, with
//! `VICTORY_NATIVE_SHADOW=1`): for a program [`super::shadow_patch`] does not know, each walk
//! [`super::walk_find`] finds gets the same second arm as a hand-found one, when its resume, its
//! results, its ray bounds/mask and its top level can all be read from the program:
//!
//! - **resume:** where the loop goes when it is done (the code after its last backward branch,
//!   or that code's `s_branch`). Every branch in the loop stays in the loop or goes there, and
//!   for a skip-test walk the skip's target reaches it through plain copies only (what the skip
//!   path sets, the arm sets itself);
//! - **results:** the registers live at the resume that the loop writes. Each must be one the
//!   arm can give: the extent ([`Out::HitT`]), the hit leaf's node pointer (read after the walk
//!   only by a test of bit 2 or against 0: [`Out::Hit`] 1, a triangle), the iteration count
//!   (only incremented in the loop and compared with 0xfffe or 0xffff after it:
//!   [`Out::Always`] 0). Any other register (the hit's barycentrics, instance or node addresses
//!   read from console memory after the walk), any scalar but exec, or SCC refuses the walk;
//! - **ray:** the registers the first node test's origin and direction are copied from at the
//!   skip are not written in the loop (a walk that makes its ray in the loop is refused; the
//!   copies themselves may be: a bottom level's transformed ray, put back for the top level);
//!   if the triangle hit-distance check compares against a non-zero minimum distance (`tmin`),
//!   that VGPR must be unwritten in the loop and is forwarded into the ray query;
//! - **instance mask:** the constant 8-bit instance mask tested on the instance node's high
//!   byte (defaulting to `0xff` when no mask test is present; dynamic per-wave masks are
//!   refused);
//! - **top level:** where the walk's top-level address (`VA >> 8`) comes from a scalar the
//!   walk does not write (for 32-bit walks, the descriptor's first dword; for 64-bit walks, the
//!   VGPR shifted left by 5 into the node address), the arm compares that scalar with the host's
//!   two candidates as for the per-wave variants ([`Walk::choose`]): a walk whose structure is
//!   neither takes the title's walk, so no binding can be wrong. Otherwise the arm runs on the
//!   first host top level, and the host binds the program only when it has one structure
//!   ([`ShadowBinding::any`]).
//!
//! Hand-found programs keep their table rows; walks that are refused keep the title's walk.
//!
//! `VICTORY_NATIVE_VBUFFER=1` (with `VICTORY_NATIVE_BVH=1`) splices the same way the walks of the
//! programs the shadow derivation leaves alone (the VBuffer and GI traces: screen probes,
//! primary, irradiance cache, alpha), with two more results the arm can give: the walk's
//! exhaustion flag (set to -1 when the iteration budget runs out, read after the walk only
//! against -1: [`Out::Always`] 0) and the nearest non-opaque candidate's distance (only lowered in
//! the loop as `cndmask r, r, min(r, t)`: kept, as the arm reports opaque hits only). Walks whose
//! hit is read back from console memory after the walk (instance, geometry, primitive: the near
//! walks) are still refused, so only walks that report a hit and its distance are spliced.

use super::glass_patch::{ONE, ZERO};
use super::shadow_patch::{self, Out, ShadowBinding, Walk};
use super::walk_find::{self, Entry, Found};
use crate::gfx10::{self, Encoding, Fields, Instruction, Operand};
use crate::ir::{self, Reg};
use crate::native::{HwStage, NativeProgram};

/// Whether walks found in programs without a table row are spliced too.
pub fn native_shadow_auto() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("VICTORY_NATIVE_SHADOW_AUTO").is_some_and(|v| v == "1")
            && super::shadow_splice::native_shadow()
    })
}

/// Whether the VBuffer and GI traces' walks are spliced too (see the module notes).
pub fn native_vbuffer() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = |name: &str| std::env::var_os(name).is_some_and(|v| v == "1");
        on("VICTORY_NATIVE_VBUFFER") && on("VICTORY_NATIVE_BVH")
    })
}

/// A walk the splice can take: what [`Walk`] needs beyond [`Found`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Derived {
    pub found: Found,
    pub resume: usize,
    pub choose: Option<u32>,
    pub mask: u32,
    pub tmin: Option<u8>,
    pub outs: Vec<Out>,
}

/// Why a found walk is not spliced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refused {
    /// The program has no SSA form here.
    Program,
    /// A branch in the loop leaves it elsewhere than the resume.
    Exit(usize),
    /// The skip's target reaches the resume through more than copies.
    SkipPath(usize),
    /// The loop writes the ray's origin, direction, or minimum distance.
    Ray(u8),
    /// The instance mask is dynamic (not a compile-time constant).
    Mask,
    /// A VGPR live at the resume, written in the loop, that the arm cannot give.
    Output(u8),
    /// A scalar (or SCC, 255) live at the resume and written in the loop.
    Scalar(u8),
}

impl Derived {
    fn walk(&self) -> Walk<'_> {
        let f = &self.found;
        let (cmp, past, lanes, body) = match f.entry {
            Entry::Skip { cmp, past, lanes } => (cmp, past, lanes, None),
            Entry::Branch { body, .. } => (0, 0, 0, Some(body)),
        };
        Walk {
            cmp,
            skip: f.skip,
            past,
            head: f.head,
            resume: self.resume,
            lanes,
            body,
            structure: 0,
            choose: self.choose,
            origin: f.origin,
            direction: f.direction,
            extent: f.extent,
            tmin: self.tmin,
            mask: self.mask,
            outs: &self.outs,
        }
    }
}

const EXEC: [u8; 2] = [ir::EXEC, ir::EXEC + 1];

/// The program's instructions in code order, each once (the IR copies some blocks).
type Ordered<'p> = Vec<&'p ir::Inst>;

fn ordered(p: &ir::Program) -> Ordered<'_> {
    let mut seen = std::collections::BTreeMap::new();
    for b in &p.blocks {
        for i in &b.insts {
            seen.entry(i.machine.offset).or_insert(i);
        }
    }
    seen.into_values().collect()
}

/// The instructions of `code` with offsets in `lo..=hi`.
fn within<'a, 'p>(code: &'a Ordered<'p>, lo: usize, hi: usize) -> impl Iterator<Item = &'p ir::Inst> + 'a {
    code.iter().copied().filter(move |i| lo <= i.machine.offset && i.machine.offset <= hi)
}

/// Every walk of `native`'s program, derived or refused.
pub(super) fn derive(native: &NativeProgram) -> Vec<Result<Derived, (usize, Refused)>> {
    derive_with(native, false)
}

/// [`derive`], with the VBuffer results when `vbuffer` (see the module notes).
pub(super) fn derive_with(native: &NativeProgram, vbuffer: bool) -> Vec<Result<Derived, (usize, Refused)>> {
    let found = walk_find::walks(&native.code);
    if found.is_empty() {
        return Vec::new();
    }
    let Ok(insts) = gfx10::decode(&native.code) else {
        return Vec::new();
    };
    let program = ir::build(&native.code, native.wave64, native.vgprs).ok();
    let code = program.as_ref().map(ordered);
    let all = found.clone();
    found
        .into_iter()
        .enumerate()
        .map(|(idx, f)| {
            let skip = f.skip;
            let (Some(p), Some(code)) = (program.as_ref(), code.as_ref()) else {
                return Err((skip, Refused::Program));
            };
            derive_one(&insts, p, code, &all, idx, f, vbuffer).map_err(|r| (skip, r))
        })
        .collect()
}

fn derive_one(
    insts: &[Instruction],
    p: &ir::Program,
    code: &Ordered<'_>,
    all: &[Found],
    self_idx: usize,
    f: Found,
    vbuffer: bool,
) -> Result<Derived, Refused> {
    let resume = resume(insts, &f)?;
    let written: std::collections::BTreeSet<Reg> =
        within(code, f.head, f.end).flat_map(|i| i.writes.iter().map(|w| w.0)).collect();
    let first = insts.iter().find(|i| i.offset == f.tests[0]).ok_or(Refused::Program)?;
    for &r in f.origin.iter().chain(&f.direction) {
        if written.contains(&Reg::V(r)) {
            return Err(Refused::Ray(r));
        }
    }
    let tmin = find_tmin(insts, &f, &written)?;
    let mask = instance_mask(insts, &f).ok_or(Refused::Mask)?;
    let live = live_at(p, resume).ok_or(Refused::Program)?;
    let mut outs = Vec::new();
    for reg in live.iter().filter(|r| written.contains(r)) {
        match *reg {
            Reg::V(r) if r == f.extent => outs.push(Out::HitT(r)),
            Reg::V(r) if is_leaf(p, code, resume, r) => outs.push(Out::Hit(r, ONE)),
            Reg::V(r) if is_count(p, code, &f, resume, r) => outs.push(Out::Always(r, ZERO)),
            Reg::V(r) if is_spurious_in_other_walk(p, code, all, self_idx, resume, r) => {}
            Reg::V(r) if vbuffer && is_exhausted(p, code, &f, resume, r) => outs.push(Out::Always(r, ZERO)),
            Reg::V(r) if vbuffer && is_candidate(code, &f, r) => {}
            Reg::V(r) => return Err(Refused::Output(r)),
            Reg::S(c) if EXEC.contains(&c) => {}
            Reg::S(c) => return Err(Refused::Scalar(c)),
            Reg::Scc => return Err(Refused::Scalar(255)),
        }
    }
    let choose = base(insts, code, &f, first);
    Ok(Derived { found: f, resume, choose, mask, tmin, outs })
}

/// Where the loop of `f` goes when it is done (past its last backward branch and any `s_nop`,
/// or where an `s_branch` there goes), if every way out of it goes there and (for a skip-test
/// walk) the skip path reaches it through copies only.
fn resume(insts: &[Instruction], f: &Found) -> Result<usize, Refused> {
    let mut after = insts.iter().position(|i| i.offset == f.end).ok_or(Refused::Program)? + 1;
    while insts.get(after).is_some_and(|i| i.name() == Some("s_nop")) {
        after += 1;
    }
    let next = insts.get(after).ok_or(Refused::Program)?;
    let exit = if next.name() == Some("s_branch") { walk_find::target(next) } else { next.offset };
    for i in insts.iter().filter(|i| f.head <= i.offset && i.offset <= f.end) {
        if walk_find::is_branch(i) {
            let t = walk_find::target(i);
            if !(f.head <= t && t <= next.offset) && t != exit {
                return Err(Refused::Exit(i.offset));
            }
        }
    }
    if let Entry::Skip { past, .. } = f.entry {
        if past > exit {
            return Err(Refused::SkipPath(past));
        }
        for i in insts.iter().filter(|i| past <= i.offset && i.offset < exit) {
            let copy = i.encoding == Encoding::Vop1 && i.name() == Some("v_mov_b32");
            if !copy && i.name() != Some("s_nop") {
                return Err(Refused::SkipPath(i.offset));
            }
        }
    }
    Ok(exit)
}

/// One bit per register: scalar codes 0-255, VGPRs, SCC.
type Set = [u64; 9];

fn index(r: Reg) -> usize {
    match r {
        Reg::S(c) => usize::from(c),
        Reg::V(v) => 256 + usize::from(v),
        Reg::Scc => 512,
    }
}

fn reg_at(i: usize) -> Reg {
    match i {
        0..256 => Reg::S(i as u8),
        256..512 => Reg::V((i - 256) as u8),
        _ => Reg::Scc,
    }
}

fn has(s: &Set, r: Reg) -> bool {
    s[index(r) / 64] >> (index(r) % 64) & 1 != 0
}

fn put(s: &mut Set, r: Reg) {
    s[index(r) / 64] |= 1 << (index(r) % 64);
}

/// The registers live at the start of the block at byte `at` (its copies' together), reads
/// counted as operands only (a VALU write's old value is not a use here).
fn live_at(p: &ir::Program, at: usize) -> Option<Vec<Reg>> {
    let n = p.blocks.len();
    let mut uses = vec![[0u64; 9]; n];
    let mut defs = vec![[0u64; 9]; n];
    for (b, block) in p.blocks.iter().enumerate() {
        for inst in &block.insts {
            for r in ir::operand_reads(p, inst) {
                if !has(&defs[b], r) {
                    put(&mut uses[b], r);
                }
            }
            for &(r, _) in &inst.writes {
                put(&mut defs[b], r);
            }
        }
    }
    let order = ir::reverse_postorder(&p.blocks);
    let mut live_in = vec![[0u64; 9]; n];
    let mut changed = true;
    while changed {
        changed = false;
        for &b in order.iter().rev() {
            let mut out = [0u64; 9];
            for s in p.blocks[b].exit.successors() {
                for (o, i) in out.iter_mut().zip(&live_in[s]) {
                    *o |= i;
                }
            }
            let mut inn = [0u64; 9];
            for w in 0..9 {
                inn[w] = uses[b][w] | out[w] & !defs[b][w];
            }
            if inn != live_in[b] {
                live_in[b] = inn;
                changed = true;
            }
        }
    }
    let mut set = [0u64; 9];
    let mut any = false;
    for (b, block) in p.blocks.iter().enumerate() {
        if block.offset == at {
            any = true;
            for (s, l) in set.iter_mut().zip(&live_in[b]) {
                *s |= l;
            }
        }
    }
    any.then(|| (0..9 * 64).filter(|&i| set[i / 64] >> (i % 64) & 1 != 0).map(reg_at).collect())
}

fn is_v(o: &Operand, r: u8) -> bool {
    matches!(*o, Operand::Vector { reg, .. } if reg == r)
}

fn is_const(o: &Operand, value: u32) -> bool {
    match *o {
        Operand::Const(c) => (128..=192).contains(&c) && u32::from(c) - 128 == value,
        Operand::Literal(l) => l == value,
        _ => false,
    }
}

/// The instructions from `at` on, in code order, that read VGPR `r`, up to the first that
/// writes it (looking at most 64 instructions on, stopping at the program's end); `None` if
/// none reads it there.
fn reads_after<'p>(p: &ir::Program, code: &Ordered<'p>, at: usize, r: u8) -> Option<Vec<&'p ir::Inst>> {
    let start = code.iter().position(|i| i.machine.offset == at)?;
    let mut found = Vec::new();
    for &i in code[start..].iter().take(64) {
        if i.name() == "s_endpgm" {
            break;
        }
        if ir::operand_reads(p, i).contains(&Reg::V(r)) {
            found.push(i);
        }
        if i.writes.iter().any(|w| w.0 == Reg::V(r)) {
            break;
        }
    }
    (!found.is_empty()).then_some(found)
}

/// The VALU sources of `i` if it is a VALU instruction with two, exactly one of them `r`: the
/// other one.
fn other_source(i: &ir::Inst, r: u8) -> Option<Operand> {
    let Fields::Valu(v) = &i.fields else {
        return None;
    };
    (v.src.len() == 2 && v.src.iter().filter(|o| is_v(o, r)).count() == 1)
        .then(|| v.src.iter().find(|o| !is_v(o, r)).copied())
        .flatten()
}

/// Whether the code after the walk reads `r` only as a leaf node pointer: its bit 2
/// (`v_and_b32 _, 4, r`) or against 0 (`v_cmp*_{eq,ne}_u32 _, 0, r`).
fn is_leaf(p: &ir::Program, code: &Ordered<'_>, at: usize, r: u8) -> bool {
    let Some(reads) = reads_after(p, code, at, r) else {
        return false;
    };
    reads.iter().all(|i| {
        let name = i.name();
        let Some(other) = other_source(i, r) else {
            return false;
        };
        match name {
            "v_and_b32" => is_const(&other, 4),
            n if n.starts_with("v_cmp") && (n.ends_with("_eq_u32") || n.ends_with("_ne_u32")) => {
                is_const(&other, 0)
            }
            _ => false,
        }
    })
}

/// Whether `r` is the walk's iteration count: the loop only adds 1 to it, the code after the
/// walk only compares it with 0xfffe or 0xffff.
fn is_count(p: &ir::Program, code: &Ordered<'_>, f: &Found, at: usize, r: u8) -> bool {
    let mut steps = within(code, f.head, f.end).filter(|i| i.writes.iter().any(|w| w.0 == Reg::V(r))).peekable();
    if steps.peek().is_none() {
        return false;
    }
    let adds = steps.all(|i| i.name() == "v_add_nc_u32" && other_source(i, r).is_some_and(|o| is_const(&o, 1)));
    let Some(reads) = reads_after(p, code, at, r) else {
        return false;
    };
    adds && reads.iter().all(|i| {
        i.name().starts_with("v_cmp")
            && i.name().ends_with("_u32")
            && other_source(i, r).is_some_and(|o| is_const(&o, 0xfffe) || is_const(&o, 0xffff))
    })
}

/// Whether `r` is the walk's exhaustion flag: the loop sets it with `v_cndmask_b32 r, 0, -1, _`
/// (the iteration budget ran out), the code after the walk only compares it with -1.
fn is_exhausted(p: &ir::Program, code: &Ordered<'_>, f: &Found, at: usize, r: u8) -> bool {
    const MINUS_ONE: u8 = 0xc1;
    let set = within(code, f.head, f.end).any(|i| {
        i.name() == "v_cndmask_b32"
            && i.writes.iter().any(|w| w.0 == Reg::V(r))
            && matches!(&i.fields, Fields::Valu(v) if v.src.first() == Some(&Operand::Const(128)) && v.src.get(1) == Some(&Operand::Const(MINUS_ONE)))
    });
    let Some(reads) = reads_after(p, code, at, r) else {
        return false;
    };
    set && reads.iter().all(|i| {
        let n = i.name();
        n.starts_with("v_cmp")
            && (n.ends_with("_eq_u32") || n.ends_with("_ne_u32"))
            && other_source(i, r) == Some(Operand::Const(MINUS_ONE))
    })
}

/// Whether `r` is the nearest non-opaque candidate's distance: every write of it in the loop is
/// `v_cndmask_b32 r, r, x, _` with `x` made in the loop by `v_min_f32 x, r, _` (either order).
/// The arm reports opaque hits only, so it leaves `r` as the walk's set-up made it.
fn is_candidate(code: &Ordered<'_>, f: &Found, r: u8) -> bool {
    if r == f.extent {
        return false;
    }
    let loop_code = || within(code, f.head, f.end);
    let mut writes = loop_code().filter(|i| i.writes.iter().any(|w| w.0 == Reg::V(r))).peekable();
    if writes.peek().is_none() {
        return false;
    }
    writes.all(|i| {
        let Fields::Valu(v) = &i.fields else {
            return false;
        };
        let (Some(a), Some(&Operand::Vector { reg: x, .. })) = (v.src.first(), v.src.get(1)) else {
            return false;
        };
        i.name() == "v_cndmask_b32"
            && is_v(a, r)
            && loop_code().any(|m| {
                m.name() == "v_min_f32"
                    && m.writes.iter().any(|w| w.0 == Reg::V(x))
                    && other_source(m, r).is_some()
            })
    })
}

/// Whether every upward-exposed read of VGPR `r` reachable from `at` lies inside another 64-bit
/// walk in `all` where `r` is purely a loop-internal scratch register (not a ray input of that
/// walk, and written before its first read in code order inside that walk, as happens when a
/// correlated `node_type == 6` branch reads a register loaded under `node_type != 4`).
fn is_spurious_in_other_walk(
    p: &ir::Program,
    code: &Ordered<'_>,
    all: &[Found],
    self_idx: usize,
    at: usize,
    r: u8,
) -> bool {
    let target = Reg::V(r);
    let mut stack: Vec<usize> = p
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| b.offset == at)
        .map(|(i, _)| i)
        .collect();
    let mut seen = vec![false; p.blocks.len()];
    let mut saw_any = false;
    while let Some(b) = stack.pop() {
        if seen[b] {
            continue;
        }
        seen[b] = true;
        let mut killed = false;
        for inst in &p.blocks[b].insts {
            if ir::operand_reads(p, inst).contains(&target) {
                saw_any = true;
                let off = inst.machine.offset;
                let ok = all.iter().enumerate().any(|(idx, o)| {
                    if idx == self_idx || !o.wide || !(o.head <= off && off <= o.end) {
                        return false;
                    }
                    if o.origin.contains(&r) || o.direction.contains(&r) || o.extent == r {
                        return false;
                    }
                    // First touch of `r` inside `o.head..=o.end` in code order must be a pure write.
                    let first = within(code, o.head, o.end).find(|i| {
                        ir::operand_reads(p, i).contains(&target)
                            || i.writes.iter().any(|w| w.0 == target)
                    });
                    first.is_some_and(|i| {
                        !ir::operand_reads(p, i).contains(&target)
                            && i.writes.iter().any(|w| w.0 == target)
                    })
                });
                if !ok {
                    return false;
                }
            }
            if inst.writes.iter().any(|w| w.0 == target) {
                killed = true;
                break;
            }
        }
        if !killed {
            for s in p.blocks[b].exit.successors() {
                if !seen[s] {
                    stack.push(s);
                }
            }
        }
    }
    saw_any
}

/// The scalar holding the walk's top-level address (`VA >> 8`), if it is unwritten in the walk.
fn base(insts: &[Instruction], code: &Ordered<'_>, f: &Found, first: &Instruction) -> Option<u32> {
    if f.wide {
        return base_wide(insts, code, f, first);
    }
    let Fields::Image { rsrc: Operand::Scalar { code: d, .. }, .. } = first.fields(false) else {
        return None;
    };
    let walk = || within(code, f.skip + 4, f.end);
    let mut from = None;
    for i in walk().filter(|i| i.writes.iter().any(|w| w.0 == Reg::S(d))) {
        let Fields::Sop { src, .. } = &i.fields else {
            return None;
        };
        match (i.name(), src.first()) {
            ("s_mov_b32", Some(&Operand::Scalar { code: x, dwords: 1 })) if x < 106 && from.is_none_or(|y| y == x) => {
                from = Some(x);
            }
            _ => return None,
        }
    }
    let x = from?;
    let writes_x = walk().any(|i| i.writes.iter().any(|w| w.0 == Reg::S(x)));
    (!writes_x).then_some(u32::from(x))
}

/// 64-bit walk (`image_bvh64_intersect_ray`) top-level base: the node address `addr[0]` is
/// built by `v_lshlrev_b64 v[sh:sh+1], 5, v[base_v:base_v+1]` then `v_add_{co,nc}_u32 addr0, sh, node`,
/// with `v_mov_b32 base_v, sX` in the walk's straight set-up before entry.
fn base_wide(insts: &[Instruction], code: &Ordered<'_>, f: &Found, first: &Instruction) -> Option<u32> {
    let (regs, _) = walk_find::addresses(first)?;
    let addr0 = *regs.first()?;
    let head_idx = insts.iter().position(|i| i.offset == f.head)?;
    let test_idx = insts.iter().position(|i| i.offset == first.offset)?;
    let pre = &insts[head_idx..test_idx];
    let add_pos = pre.iter().rposition(|i| walk_find::writes_vgpr(i, addr0))?;
    let add = &pre[add_pos];
    if !matches!(add.name(), Some("v_add_co_u32" | "v_add_nc_u32")) {
        return None;
    }
    let Fields::Valu(add_v) = add.fields(false) else {
        return None;
    };
    let mut base_v = None;
    for src in &add_v.src {
        let Operand::Vector { reg: sh, .. } = *src else {
            continue;
        };
        let Some(sh_pos) = pre[..add_pos].iter().rposition(|i| walk_find::writes_vgpr(i, sh)) else {
            continue;
        };
        let sh_inst = &pre[sh_pos];
        if sh_inst.name() == Some("v_lshlrev_b64") {
            if let Fields::Valu(v) = sh_inst.fields(false) {
                if v.src.first() == Some(&Operand::Const(128 + 5)) {
                    if let Some(&Operand::Vector { reg, .. }) = v.src.get(1) {
                        base_v = Some(reg);
                        break;
                    }
                }
            }
        }
    }
    let base_v = base_v?;
    let (setup_lo, setup_hi) = match f.entry {
        Entry::Branch { setup_start, .. } => (setup_start, f.skip),
        Entry::Skip { .. } => (f.skip + 4, f.head),
    };
    let mov = insts
        .iter()
        .filter(|i| setup_lo <= i.offset && i.offset < setup_hi)
        .rfind(|i| walk_find::writes_vgpr(i, base_v))?;
    if mov.name() != Some("v_mov_b32") {
        return None;
    }
    let Fields::Valu(v) = mov.fields(false) else {
        return None;
    };
    let Some(&Operand::Scalar { code: x, dwords: 1 }) = v.src.first() else {
        return None;
    };
    if x >= 106 {
        return None;
    }
    let clobbered_setup = within(code, mov.offset + 4, setup_hi)
        .any(|i| i.writes.iter().any(|w| w.0 == Reg::S(x)));
    let clobbered_loop = within(code, f.head, f.end)
        .any(|i| i.writes.iter().any(|w| w.0 == Reg::S(x)));
    (!clobbered_setup && !clobbered_loop).then_some(u32::from(x))
}

/// The constant 8-bit instance mask tested on instance nodes in `f`, or `None` if the walk
/// tests a dynamic mask; defaults to `0xff` when no mask test is present.
fn instance_mask(insts: &[Instruction], f: &Found) -> Option<u32> {
    let lo = insts.iter().position(|i| i.offset == f.head)?;
    let hi = insts.iter().position(|i| i.offset == f.end)?;
    let body = &insts[lo..=hi];
    if f.wide {
        for (idx, i) in body.iter().enumerate() {
            let is_inst_cmp = i
                .name()
                .is_some_and(|n| n.starts_with("v_cmp") && n.ends_with("_eq_u32"))
                && matches!(
                    i.fields(false),
                    Fields::Valu(v) if v.src.contains(&Operand::Const(128 + 6))
                );
            if !is_inst_cmp {
                continue;
            }
            for j in body[idx + 1..].iter().take(16) {
                match (j.name(), j.fields(false)) {
                    (Some("v_lshrrev_b32"), Fields::Valu(v)) => {
                        if let Some(&Operand::Const(c)) = v.src.first() {
                            if (128 + 24..=128 + 31).contains(&c) {
                                return Some(1u32 << (c - 128 - 24));
                            }
                        }
                    }
                    (Some("v_and_b32"), Fields::Valu(v)) => {
                        for src in &v.src {
                            if let Operand::Literal(m) = *src {
                                if m != 0 && (m & 0x00ff_ffff) == 0 {
                                    return Some(m >> 24);
                                }
                            }
                            if matches!(src, Operand::Scalar { code, .. } if *code < 106) {
                                return None;
                            }
                        }
                    }
                    (Some("v_cmp_lt_u32"), Fields::Valu(v)) => {
                        if v.src.contains(&Operand::Literal(0x00ff_ffff)) {
                            return Some(0xff);
                        }
                    }
                    (Some("s_lshl_b32"), Fields::Sop { src, .. }) => {
                        if src.get(1) == Some(&Operand::Const(128 + 24)) {
                            return None;
                        }
                    }
                    _ => {}
                }
            }
        }
        return Some(0xff);
    }
    // 32-bit BVH walk: instance node header fetched via `s_load_dwordx4 s[d:d+3], ...`, then
    // `s_waitcnt`, then high-byte mask test on `s[d]`.
    for (idx, i) in body.iter().enumerate() {
        if i.name() != Some("s_load_dwordx4") {
            continue;
        }
        let Fields::Smem { data: Some(Operand::Scalar { code: d, .. }), .. } = i.fields(false) else {
            continue;
        };
        let Some(wait) = body[idx + 1..].iter().position(|j| j.name() == Some("s_waitcnt")) else {
            continue;
        };
        // Stop if `s[d]` was overwritten before the wait.
        let clobbered = body[idx + 1..idx + 1 + wait].iter().any(|j| {
            matches!(j.fields(false), Fields::Sop { dst: Some(Operand::Scalar { code, dwords }), .. } if code <= d && d < code + dwords)
        });
        if clobbered {
            continue;
        }
        let after_wait = &body[idx + 1 + wait + 1..];
        for j in after_wait.iter().take(8) {
            let Fields::Sop { src, .. } = j.fields(false) else {
                continue;
            };
            let reads_d = src.iter().any(|o| matches!(*o, Operand::Scalar { code, .. } if code == d));
            if !reads_d {
                continue;
            }
            match j.name() {
                Some("s_cmp_lt_i32") if src.get(1) == Some(&Operand::Const(128)) => return Some(0x80),
                Some("s_lshr_b32") => {
                    if let Some(&Operand::Const(c)) = src.get(1) {
                        if (128 + 24..=128 + 31).contains(&c) {
                            return Some(1u32 << (c - 128 - 24));
                        }
                    }
                }
                Some("s_and_b32") => {
                    for s in &src {
                        if let Operand::Literal(m) = *s {
                            if m != 0 && (m & 0x00ff_ffff) == 0 {
                                return Some(m >> 24);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    Some(0xff)
}

/// Minimum hit distance VGPR tested against `hit_t = numer / denom` after a triangle test in
/// `f`: `Ok(None)` for `0.0`, `Ok(Some(v))` for an unwritten VGPR `v`, `Err(Refused::Ray)` if
/// non-zero and written in the loop or not a VGPR.
fn find_tmin(
    insts: &[Instruction],
    f: &Found,
    written: &std::collections::BTreeSet<Reg>,
) -> Result<Option<u8>, Refused> {
    let hi = insts.iter().position(|i| i.offset == f.end).ok_or(Refused::Program)?;
    for &test_off in &f.tests {
        let Some(test_idx) = insts.iter().position(|i| i.offset == test_off) else {
            continue;
        };
        let Fields::Image { data: Operand::Vector { reg: dst, .. }, .. } = insts[test_idx].fields(false) else {
            continue;
        };
        let numer = dst;
        let denom = dst + 1;
        let tail = &insts[test_idx + 1..=hi];
        for (ri, r) in tail.iter().enumerate() {
            if r.name() != Some("v_rcp_f32") {
                continue;
            }
            let Fields::Valu(rv) = r.fields(false) else {
                continue;
            };
            if rv.src.first() != Some(&Operand::Vector { reg: denom, dwords: 1 }) {
                continue;
            }
            let Some(Operand::Vector { reg: rcp_v, .. }) = rv.dst else {
                continue;
            };
            // Find `hit_t = numer * rcp_v`.
            let Some((mi, hit_t)) = tail[ri + 1..].iter().take(16).enumerate().find_map(|(k, m)| {
                if !matches!(m.name(), Some("v_mul_legacy_f32" | "v_mul_f32")) {
                    return None;
                }
                let Fields::Valu(mv) = m.fields(false) else {
                    return None;
                };
                let pair = (mv.src.first(), mv.src.get(1));
                let matches_pair = matches!(
                    pair,
                    (Some(a), Some(b))
                        if (is_v(a, numer) && is_v(b, rcp_v)) || (is_v(a, rcp_v) && is_v(b, numer))
                );
                if matches_pair {
                    if let Some(Operand::Vector { reg, .. }) = mv.dst {
                        return Some((ri + 1 + k, reg));
                    }
                }
                None
            }) else {
                continue;
            };
            // Find the lower-bound comparison against `hit_t` (not the `hit_t < extent` check).
            for c in tail[mi + 1..].iter().take(12) {
                let Some(name) = c.name() else {
                    continue;
                };
                if !matches!(
                    name,
                    "v_cmp_lt_f32" | "v_cmp_le_f32" | "v_cmp_gt_f32" | "v_cmp_ge_f32"
                ) {
                    continue;
                }
                let Fields::Valu(cv) = c.fields(false) else {
                    continue;
                };
                let (Some(a), Some(b)) = (cv.src.first(), cv.src.get(1)) else {
                    continue;
                };
                let other = if is_v(a, hit_t) {
                    *b
                } else if is_v(b, hit_t) {
                    *a
                } else {
                    continue;
                };
                if is_v(&other, f.extent) {
                    continue;
                }
                return match other {
                    Operand::Const(128) => Ok(None),
                    Operand::Vector { reg: t, .. } => {
                        if written.contains(&Reg::V(t)) {
                            Err(Refused::Ray(t))
                        } else {
                            Ok(Some(t))
                        }
                    }
                    _ => Err(Refused::Ray(255)),
                };
            }
        }
    }
    Ok(None)
}

/// The walks spliced in `native`, if it is a compute program without a table row.
fn derived(native: &NativeProgram) -> Vec<Derived> {
    if native.stage != HwStage::Cs {
        return Vec::new();
    }
    derive(native).into_iter().flatten().collect()
}

/// Splices every walk derived in `native` (a program [`shadow_patch`] does not know); returns
/// whether it changed the program.
pub(super) fn rewrite(native: &mut NativeProgram) -> bool {
    let walks = derived(native);
    if walks.is_empty() {
        return false;
    }
    let walks: Vec<Walk<'_>> = walks.iter().map(Derived::walk).collect();
    shadow_patch::apply_walks(&walks, native);
    true
}

/// The walks the VBuffer splice takes in `native` (see the module notes): only in a compute
/// program that is not the glass trace, has no shadow table row, and has no walk the shadow
/// derivation takes (so programs the shadow switches splice stay theirs).
fn vbuffer_derived(digest: &[u8; 16], native: &NativeProgram) -> Vec<Derived> {
    if !vbuffer_program(digest, native) {
        return Vec::new();
    }
    derive_with(native, true).into_iter().flatten().collect()
}

/// A program the VBuffer splices may change: a compute program that is not the glass trace,
/// has no shadow table row and no walk the shadow derivation takes.
fn vbuffer_program(digest: &[u8; 16], native: &NativeProgram) -> bool {
    native.stage == HwStage::Cs
        && *digest != super::glass_patch::CONTAINER
        && shadow_patch::known(digest, native).is_none()
        && derived(native).is_empty()
}

#[path = "near_derive.rs"]
mod near;

/// The VBuffer splices' walks in `native`: the far walks ([`vbuffer_derived`], with
/// `VICTORY_NATIVE_VBUFFER`) and the near walks of a [`super::vbuffer_near`] row (with
/// `VICTORY_NATIVE_VBUFFER_NEAR`), all from the program as the title made it.
/// `near`: 0 none, 1 the rows' walks, 2 every near walk of the record's shape
/// ([`near::near_derived`], in the programs [`vbuffer_derived`] would take).
fn vbuffer_walks(digest: &[u8; 16], native: &NativeProgram, far: bool, near: u8) -> (Vec<Derived>, &'static [Walk<'static>]) {
    let mut derived = if far { vbuffer_derived(digest, native) } else { Vec::new() };
    let rows = if near == 1 && native.stage == HwStage::Cs {
        super::vbuffer_near::row(digest, native).map_or(&[][..], |r| r.walks)
    } else {
        &[]
    };
    if near == 2 && vbuffer_program(digest, native) {
        let near = near::near_derived(native);
        derived.extend(near.into_iter().filter(|n| !derived.iter().any(|d| d.found.skip == n.found.skip)).collect::<Vec<_>>());
    }
    (derived, rows)
}

/// Splices every walk the VBuffer splices take in `native` ([`vbuffer_walks`]); returns whether
/// it changed the program.
pub(super) fn rewrite_vbuffer(digest: &[u8; 16], native: &mut NativeProgram) -> bool {
    rewrite_vbuffer_with(digest, native, native_vbuffer(), super::vbuffer_near::native_vbuffer_near_level())
}

/// [`rewrite_vbuffer`] with the far and near splices as given.
fn rewrite_vbuffer_with(digest: &[u8; 16], native: &mut NativeProgram, far: bool, near: u8) -> bool {
    let (derived, rows) = vbuffer_walks(digest, native, far, near);
    if derived.is_empty() && rows.is_empty() {
        return false;
    }
    let walks: Vec<Walk<'_>> = derived.iter().map(Derived::walk).chain(rows.iter().copied()).collect();
    shadow_patch::apply_walks(&walks, native);
    true
}

/// For the host: how a program the automatic splice changes is bound (with
/// `VICTORY_NATIVE_SHADOW_AUTO=1` or `VICTORY_NATIVE_VBUFFER=1`), from its container; `None`
/// for any other program.
pub fn shadow_auto_binding(container: &[u8]) -> Option<ShadowBinding> {
    let shadow = native_shadow_auto().then(|| binding_of(container)).flatten();
    let near = super::vbuffer_near::native_vbuffer_near_level();
    shadow.or_else(|| (native_vbuffer() || near > 0).then(|| vbuffer_binding_of(container, native_vbuffer(), near)).flatten())
}

/// The binding of a program the VBuffer splice changes ([`vbuffer_derived`]).
fn vbuffer_binding_of(container: &[u8], far: bool, near: u8) -> Option<ShadowBinding> {
    let c = crate::dxbc::Container::parse(container).ok()?;
    let part = super::program_part(&c)?;
    let native = crate::native_programs(part.data)
        .ok()?
        .into_iter()
        .find(|p| p.stage == HwStage::Cs)?;
    let (derived, rows) = vbuffer_walks(&c.digest, &native, far, near);
    let choices: Vec<bool> = derived.iter().map(|w| w.choose.is_some()).chain(rows.iter().map(|w| w.choose.is_some())).collect();
    (!choices.is_empty()).then(|| ShadowBinding {
        hash: if !rows.is_empty() || derived.iter().any(|d| d.outs.iter().any(|o| matches!(o, Out::Misses { .. }))) {
            "vbuffer_near"
        } else {
            "vbuffer"
        },
        registers: [None, None],
        per_wave: choices.iter().all(|&c| c),
        any: true,
    })
}

fn binding_of(container: &[u8]) -> Option<ShadowBinding> {
    let c = crate::dxbc::Container::parse(container).ok()?;
    let part = super::program_part(&c)?;
    let native = crate::native_programs(part.data)
        .ok()?
        .into_iter()
        .find(|p| p.stage == HwStage::Cs)?;
    if shadow_patch::known(&c.digest, &native).is_some() {
        return None;
    }
    let walks = derived(&native);
    (!walks.is_empty()).then(|| ShadowBinding {
        hash: "auto",
        registers: [None, None],
        per_wave: walks.iter().all(|w| w.choose.is_some()),
        any: true,
    })
}

#[cfg(test)]
#[path = "walk_splice_tests.rs"]
mod tests;
