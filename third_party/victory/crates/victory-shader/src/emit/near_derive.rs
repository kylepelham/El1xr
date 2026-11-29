//! `VICTORY_NATIVE_VBUFFER_NEAR=2`: the near (closest-hit) walks found by their shape instead
//! of [`super::super::vbuffer_near`]'s hand-found rows. A walk is taken when the code after it
//! has the VBuffer record's shape, as in `CS_Primary_GatherVBuffer_WithFar`'s first walk:
//!
//! - at the walk's resume `s_mov_b32 exec_lo, sE`, then straight code (the title's tests of the
//!   leaf `L`: `v_and_b32 _, 4, L`, `v_cmp_ne_u32 _, 0, L`, and of the exhaustion flag `X`:
//!   `v_cmp_eq_u32 _, -1, X`) up to `s_and_saveexec_b32 sA, _` and `s_cbranch_execz T`;
//! - the hit path up to `T`: the instance index (`v_and_b32 R, 0xffff, _`), the geometry
//!   (`v_cndmask_b32 G, 0, 0x3ff, _`), the material (`v_add_nc_u32 M, _, _`), the primitive
//!   (its last `global_load_dword P`), the hit kind (`v_cmp_eq_u32 vcc, 0xfe, K` and
//!   `v_cndmask_b32 F, 0, 1, vcc`), the non-opaque candidate's material
//!   (`v_cmp_le_f32 vcc, _, t`, `v_cndmask_b32 A, 0, _, vcc`), and after its last
//!   `s_mov_b32 exec_lo, _` only copies: the two barycentrics from the loop's and zeros;
//! - at `T` `s_andn2_b32 exec_lo, sA, exec_lo`, `s_cbranch_execz M`, then the miss path
//!   (straight code) up to the merge `M` (`s_mov_b32 exec_lo, _`), writing no VGPR the hit
//!   record above does not.
//!
//! Which loop register holds barycentric x and which y follows from the node test: the loop's
//! copies of its third and fourth result dwords times the reciprocal of the second. The arm's
//! results are then those of [`super::super::vbuffer_near`]'s rows, plus 0 for the candidate's
//! material.

use super::*;

/// The instance masks of the walks taken: the reflection and GI gathers' 0x58. The alpha
/// gather's walks (0x48: alpha-tested instances) are left, as the arm skips non-opaque
/// geometry.
const NEAR_MASKS: [u32; 1] = [0x58];

/// The near walks of `native` that have the record's shape.
pub(super) fn near_derived(native: &NativeProgram) -> Vec<Derived> {
    let Ok(insts) = gfx10::decode(&native.code) else {
        return Vec::new();
    };
    let Ok(p) = ir::build(&native.code, native.wave64, native.vgprs) else {
        return Vec::new();
    };
    let code = ordered(&p);
    walk_find::walks(&native.code)
        .into_iter()
        .filter_map(|f| near_one(&insts, &p, &code, f).ok())
        .collect()
}

/// Why a walk is not taken (for the tests).
#[derive(Debug, PartialEq, Eq)]
pub(super) enum NearRefused {
    Walk(Refused),
    Shape(&'static str, usize),
}

impl From<Refused> for NearRefused {
    fn from(r: Refused) -> Self {
        NearRefused::Walk(r)
    }
}

fn valu(i: &Instruction) -> Option<gfx10::Valu> {
    match i.fields(false) {
        Fields::Valu(v) => Some(v),
        _ => None,
    }
}

fn vdst(i: &Instruction) -> Option<u8> {
    match valu(i)?.dst {
        Some(Operand::Vector { reg, .. }) => Some(reg),
        _ => None,
    }
}

fn sop(i: &Instruction) -> Option<(Option<Operand>, Vec<Operand>)> {
    match i.fields(false) {
        Fields::Sop { dst, src, .. } => Some((dst, src)),
        _ => None,
    }
}

const EXEC_LO: u8 = 126;

fn writes_exec(i: &Instruction) -> bool {
    let n = i.name().unwrap_or("");
    n.contains("saveexec")
        || n.starts_with("v_cmpx")
        || sop(i).is_some_and(|(d, _)| {
            matches!(
                d,
                Some(Operand::Scalar {
                    code: EXEC_LO | 127,
                    ..
                })
            )
        })
}

/// `s_mov_b32 exec_lo, sX`.
fn is_exec_restore(i: &Instruction) -> bool {
    i.name() == Some("s_mov_b32")
        && sop(i).is_some_and(|(d, s)| {
            matches!(d, Some(Operand::Scalar { code: EXEC_LO, .. }))
                && matches!(s.first(), Some(Operand::Scalar { code, .. }) if *code < 106)
        })
}

fn is_memory(i: &Instruction) -> bool {
    matches!(
        i.fields(false),
        Fields::Flat { .. }
            | Fields::Buffer { .. }
            | Fields::Smem { .. }
            | Fields::Ds { .. }
            | Fields::Image { .. }
    )
}

/// Straight code: no branch, no exec write, no memory access.
fn straight(range: &[Instruction]) -> bool {
    range
        .iter()
        .all(|i| !walk_find::is_branch(i) && !writes_exec(i) && !is_memory(i))
}

fn src(i: &Instruction, k: usize) -> Option<Operand> {
    valu(i)?.src.get(k).copied()
}

fn vsrc(i: &Instruction, k: usize) -> Option<u8> {
    match src(i, k)? {
        Operand::Vector { reg, .. } => Some(reg),
        _ => None,
    }
}

/// At most one: `None` for none.
fn one_or_none<T>(mut it: impl Iterator<Item = T>, what: &'static str, at: usize) -> Result<Option<T>, NearRefused> {
    let first = it.next();
    if first.is_some() && it.next().is_some() {
        return Err(NearRefused::Shape(what, at));
    }
    Ok(first)
}

fn one<T>(
    mut it: impl Iterator<Item = T>,
    what: &'static str,
    at: usize,
) -> Result<T, NearRefused> {
    let first = it.next().ok_or(NearRefused::Shape(what, at))?;
    if it.next().is_some() {
        return Err(NearRefused::Shape(what, at));
    }
    Ok(first)
}

pub(super) fn near_one(
    insts: &[Instruction],
    p: &ir::Program,
    code: &Ordered<'_>,
    f: Found,
) -> Result<Derived, NearRefused> {
    let shape = |what, at| NearRefused::Shape(what, at);
    let at = resume(insts, &f)?;
    let pos = |o: usize| insts.iter().position(|i| i.offset == o);
    let r0 = pos(at).ok_or(shape("resume", at))?;
    if !is_exec_restore(&insts[r0]) {
        return Err(shape("resume exec", at));
    }
    // The tests after the walk, up to the hit path's saveexec.
    let save = (r0 + 1..insts.len())
        .find(|&k| walk_find::is_branch(&insts[k]) || writes_exec(&insts[k]))
        .ok_or(shape("saveexec", at))?;
    let skip_hit = insts.get(save + 1).ok_or(shape("saveexec", at))?;
    if insts[save].name() != Some("s_and_saveexec_b32")
        || skip_hit.name() != Some("s_cbranch_execz")
    {
        return Err(shape("saveexec", insts[save].offset));
    }
    let prefix = &insts[r0 + 1..save];
    if !straight(prefix) {
        return Err(shape("prefix", at));
    }
    let saved = match sop(&insts[save]).and_then(|(d, _)| d) {
        Some(Operand::Scalar { code, .. }) => code,
        _ => return Err(shape("saveexec", insts[save].offset)),
    };
    let t = walk_find::target(skip_hit);
    let ti = pos(t).ok_or(shape("miss", t))?;
    let andn2 = &insts[ti];
    let andn2_ok = andn2.name() == Some("s_andn2_b32")
        && sop(andn2).is_some_and(|(d, s)| {
            matches!(d, Some(Operand::Scalar { code: EXEC_LO, .. }))
                && matches!(s[..], [Operand::Scalar { code: a, .. }, Operand::Scalar { code: EXEC_LO, .. }] if a == saved)
        });
    let skip_miss = insts.get(ti + 1).ok_or(shape("miss", t))?;
    if !andn2_ok || skip_miss.name() != Some("s_cbranch_execz") {
        return Err(shape("miss", t));
    }
    let merge = walk_find::target(skip_miss);
    let mi = pos(merge).ok_or(shape("merge", merge))?;
    if mi < ti + 2 || !is_exec_restore(&insts[mi]) {
        return Err(shape("merge", merge));
    }
    let restored = match sop(&insts[mi]).map(|(_, s)| s) {
        Some(s) => match s.first() {
            Some(&Operand::Scalar { code, .. }) => code,
            _ => return Err(shape("merge", merge)),
        },
        None => return Err(shape("merge", merge)),
    };
    // The merge restores the hit path's saved mask, or one the code from the walk's resume to the
    // merge leaves alone.
    let writes_restored = |i: &Instruction| match i.fields(false) {
        Fields::Sop { dst: Some(Operand::Scalar { code, dwords }), .. } => (code..code + dwords).contains(&restored),
        Fields::Valu(v) => matches!(v.dst, Some(Operand::Scalar { code, dwords }) if (code..code + dwords).contains(&restored)),
        _ => false,
    };
    if restored != saved && insts[r0..mi].iter().any(writes_restored) {
        return Err(shape("merge mask", merge));
    }
    let miss = &insts[ti + 2..mi];
    if !straight(miss) {
        return Err(shape("miss path", t));
    }
    let hit = &insts[save + 2..ti];
    // The tests' registers.
    let leaf = one(
        prefix
            .iter()
            .filter(|i| i.name() == Some("v_and_b32") && src(i, 0) == Some(Operand::Const(132)))
            .filter_map(|i| vsrc(i, 1)),
        "leaf",
        at,
    )?;
    let flag = one(
        prefix
            .iter()
            .filter(|i| i.name() == Some("v_cmp_eq_u32") && src(i, 0) == Some(Operand::Const(193)))
            .filter_map(|i| vsrc(i, 1)),
        "exhaustion flag",
        at,
    )?;
    // The record on the hit path.
    let lit = |i: &Instruction, k, value| src(i, k) == Some(Operand::Literal(value));
    let instance = one(
        hit.iter()
            .filter(|i| i.name() == Some("v_and_b32") && lit(i, 0, 0xffff))
            .filter_map(vdst),
        "instance",
        t,
    )?;
    let geometry = one(
        hit.iter()
            .filter(|i| {
                i.name() == Some("v_cndmask_b32")
                    && src(i, 0) == Some(Operand::Const(128))
                    && lit(i, 1, 0x3ff)
            })
            .filter_map(vdst),
        "geometry",
        t,
    )?;
    let material = one(
        hit.iter()
            .filter(|i| i.name() == Some("v_add_nc_u32"))
            .filter_map(vdst),
        "material",
        t,
    )?;
    let primitive = hit
        .iter()
        .rev()
        .find_map(|i| match i.fields(false) {
            Fields::Flat {
                dst: Some(Operand::Vector { reg, dwords: 1 }),
                ..
            } if i.name() == Some("global_load_dword") => Some(reg),
            _ => None,
        })
        .ok_or(shape("primitive", t))?;
    let kind_at = one(
        (0..hit.len()).filter(|&k| hit[k].name() == Some("v_cmp_eq_u32") && lit(&hit[k], 0, 0xfe)),
        "hit kind",
        t,
    )?;
    let kind = vsrc(&hit[kind_at], 1).ok_or(shape("hit kind", t))?;
    let front = hit
        .get(kind_at + 1)
        .filter(|i| {
            i.name() == Some("v_cndmask_b32")
                && src(i, 0) == Some(Operand::Const(128))
                && src(i, 1) == Some(Operand::Const(129))
        })
        .and_then(vdst)
        .ok_or(shape("front face", t))?;
    let candidate = one_or_none(
        (1..hit.len())
            .filter(|&k| {
                hit[k - 1].name() == Some("v_cmp_le_f32")
                    && vsrc(&hit[k - 1], 1) == Some(f.extent)
                    && hit[k].name() == Some("v_cndmask_b32")
                    && src(&hit[k], 0) == Some(Operand::Const(128))
            })
            .filter_map(|k| vdst(&hit[k])),
        "candidate",
        t,
    )?;
    let last = hit
        .iter()
        .rposition(is_exec_restore)
        .ok_or(shape("hit merge", t))?;
    let mut pair = Vec::new();
    let mut constants = Vec::new();
    for i in &hit[last + 1..] {
        let (Some(d), true) = (vdst(i), i.name() == Some("v_mov_b32")) else {
            return Err(shape("hit merge", i.offset));
        };
        match src(i, 0) {
            Some(Operand::Vector { reg, .. }) => pair.push((d, reg)),
            Some(Operand::Const(c)) if (128..=192).contains(&c) => constants.push((d, u32::from(c))),
            _ => return Err(shape("hit merge", i.offset)),
        }
    }
    // The loop's barycentric registers, and the hit path's copies of them.
    let bary = barycentrics(insts, &f).ok_or(shape("barycentrics", t))?;
    let mut bary_outs: Vec<Out> = bary.iter().map(|&(r, k)| Out::Barycentric(r, k)).collect();
    for &(d, from) in &pair {
        let &(_, k) = bary.iter().find(|b| b.0 == from).ok_or(shape("hit copy", t))?;
        bary_outs.push(Out::Barycentric(d, k));
    }
    // The ray, its minimum distance and mask, its top level, as for the other walks.
    let written: std::collections::BTreeSet<Reg> = within(code, f.head, f.end)
        .flat_map(|i| i.writes.iter().map(|w| w.0))
        .collect();
    for &r in f.origin.iter().chain(&f.direction) {
        if written.contains(&Reg::V(r)) {
            return Err(Refused::Ray(r).into());
        }
    }
    // A scalar the loop writes and the code after it reads would keep its value from before
    // the loop (the arm skips it).
    for r in live_at(p, at).ok_or(Refused::Program)? {
        match r {
            Reg::S(c) if written.contains(&r) && !EXEC.contains(&c) => return Err(Refused::Scalar(c).into()),
            Reg::Scc if written.contains(&r) => return Err(Refused::Scalar(255).into()),
            _ => {}
        }
    }
    let tmin = find_tmin(insts, &f, &written)?;
    let mask = instance_mask(insts, &f).ok_or(Refused::Mask)?;
    if !NEAR_MASKS.contains(&mask) {
        return Err(shape("instance mask", f.skip));
    }
    let first = insts
        .iter()
        .find(|i| i.offset == f.tests[0])
        .ok_or(Refused::Program)?;
    let choose = base(insts, code, &f, first);
    let mut outs = vec![
        Out::HitT(f.extent),
        // A miss leaves the leaf 0 (the title's tests: `v_cmp_ne_u32 _, 0, leaf`).
        Out::Always(leaf, ZERO),
        Out::Hit(leaf, ONE),
        Out::Always(flag, ZERO),
        Out::Copy {
            from: at + 4,
            to: insts[save].offset,
        },
        Out::Index(instance, 0),
        Out::Index(primitive, 1),
        Out::Index(geometry, 2),
        Out::Material(material),
        Out::HitKind(kind),
        Out::Front(front),
    ];
    outs.extend(bary_outs);
    outs.extend(candidate.map(|c| Out::Hit(c, ZERO)));
    outs.extend(constants.iter().map(|&(r, c)| Out::Hit(r, c)));
    // The miss path writes the record; the hit lanes must get every register of it.
    let record: Vec<u8> = outs
        .iter()
        .filter_map(|o| match *o {
            Out::HitT(r)
            | Out::Hit(r, _)
            | Out::Always(r, _)
            | Out::Index(r, _)
            | Out::Material(r)
            | Out::Front(r)
            | Out::Barycentric(r, _) => Some(r),
            _ => None,
        })
        .collect();
    for i in miss {
        if let Some(d) = vdst(i)
            && !record.contains(&d)
        {
            return Err(shape("miss writes", i.offset));
        }
    }
    outs.push(Out::Misses {
        from: t + 8,
        to: merge,
    });
    if restored == saved {
        outs.push(Out::SaveExec(saved));
    }
    Ok(Derived {
        found: f,
        resume: merge,
        choose,
        mask,
        tmin,
        outs,
    })
}

/// The loop's barycentric registers and their components (0 x, 1 y): registers whose every
/// write in the loop is a `v_mov_b32` or keeps it (`v_cndmask_b32 r, r, _`) and is, back through
/// its nearest earlier definitions (`v_mov_b32`, the new value of a `v_cndmask_b32`), the
/// product of the node test's third (x) or fourth (y) result dword with another value. At
/// least one of each.
fn barycentrics(insts: &[Instruction], f: &Found) -> Option<Vec<(u8, u8)>> {
    let test = insts.iter().find(|i| i.offset == f.tests[0])?;
    let Fields::Image {
        data: Operand::Vector { reg: d, .. },
        ..
    } = test.fields(false)
    else {
        return None;
    };
    let body: Vec<&Instruction> = insts.iter().filter(|i| f.head <= i.offset && i.offset <= f.end).collect();
    // The component of the value `r` holds just before `body[at]`.
    fn back(body: &[&Instruction], d: u8, r: u8, at: usize, depth: u8) -> Option<u8> {
        let k = (0..at).rev().find(|&k| vdst(body[k]) == Some(r))?;
        let i = body[k];
        match i.name()? {
            "v_mul_legacy_f32" | "v_mul_f32" => {
                let srcs: Vec<u8> = (0..2).filter_map(|s| vsrc(i, s)).collect();
                match (srcs.contains(&(d + 2)), srcs.contains(&(d + 3))) {
                    (true, false) => Some(0),
                    (false, true) => Some(1),
                    _ => None,
                }
            }
            "v_mov_b32" if depth > 0 => back(body, d, vsrc(i, 0)?, k, depth - 1),
            "v_cndmask_b32" if depth > 0 => back(body, d, vsrc(i, 1)?, k, depth - 1),
            _ => None,
        }
    }
    let comp = |r: u8| {
        let writes: Vec<usize> = (0..body.len()).filter(|&k| vdst(body[k]) == Some(r)).collect();
        let mut kinds = writes.iter().map(|&k| {
            let i = body[k];
            match i.name()? {
                "v_mov_b32" => back(&body, d, vsrc(i, 0)?, k, 4),
                "v_cndmask_b32" if vsrc(i, 0) == Some(r) => back(&body, d, vsrc(i, 1)?, k, 4),
                _ => None,
            }
        });
        let first = kinds.next()??;
        kinds.all(|c| c == Some(first)).then_some(first)
    };
    let mut regs: Vec<u8> = body
        .iter()
        .filter(|i| matches!(i.name(), Some("v_mov_b32" | "v_cndmask_b32")))
        .filter_map(|i| vdst(i))
        .collect();
    regs.sort_unstable();
    regs.dedup();
    let found: Vec<(u8, u8)> = regs.into_iter().filter_map(|r| comp(r).map(|k| (r, k))).collect();
    (found.iter().any(|b| b.1 == 0) && found.iter().any(|b| b.1 == 1)).then_some(found)
}
