//! Finds the title's structure walks in a console program by their shape, the first step of a
//! splice made without a hand-written table per program ([`super::shadow_patch`] has one row
//! per walk, found offline).
//!
//! Two shapes of inline ray-query walks appear in the title's programs:
//!
//! 1. **Skip-test walk** (32-bit `image_bvh_intersect_ray` wave-wide loops, as in the
//!    hand-found shadow traces and GPURT `RayQuery1_1.hlsl`):
//!
//! ```text
//!   s_cmp_eq_u32 s<lanes>, 0          ; no lane takes the walk (with optional non-SCC insns)
//!   s_cbranch_scc1 past               ; the skip
//!   <straight set-up>                 ; copies of the ray, inverse direction, the stack
//! head:
//!   ... image_bvh_intersect_ray ...   ; one node test per iteration, nested loops for the
//!   ... s_cbranch_* head              ; bottom levels, a backward branch to the head
//! past:
//! ```
//!
//! 2. **No-skip-test walk** (64-bit `image_bvh64_intersect_ray` per-lane loops, as in
//!    `CS_RaytraceShadows_Mixed` and `CS_IrradianceCache_ShadowTrace_WithFar`):
//!
//! ```text
//!   <straight set-up>                 ; copies of the ray, base SGPR -> base VGPR, hit = 0
//!   s_branch body                     ; unique entry jumping over head into the loop body
//! head:
//!   s_and_b32 exec_lo, s_, s_         ; back-edge target only (no fallthrough into head)
//!   [s_nop]
//! body:
//!   ... image_bvh64_intersect_ray ...
//!   ... s_cbranch_* head
//! ```
//!
//! For each walk this gives its entry ([`Entry`]), its branch offset (`skip`), the loop's head
//! and last back-edge, the node tests, and the ray registers live at the splice point. Where
//! the walk's results are read after it (a splice's `resume`, outputs, base, mask and tmin) is
//! found by [`super::walk_splice`].

use std::collections::HashSet;

use crate::gfx10::{self, Encoding, Fields, Instruction, Operand};

/// How a walk is entered (and what the splice replaces at [`Found::skip`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Entry {
    /// A wave-wide skip test (`s_cmp_eq_u32 s<lanes>, 0` then `s_cbranch_scc1 past`) before
    /// straight set-up into `head`.
    Skip { cmp: u32, past: usize, lanes: u32 },
    /// No skip test: a unique `s_branch body` outside the loop jumping over `head` (`s_and_b32
    /// exec_lo, ...`) into `body`; set-up ran in the straight block `setup_start..skip`.
    Branch { body: usize, setup_start: usize },
}

/// One walk found in a program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Found {
    /// How the walk is entered.
    pub entry: Entry,
    /// Offset of the branch the splice replaces (`s_cbranch_scc1` or `s_branch body`).
    pub skip: usize,
    /// The loop's head: the target of its backward branches; the last of them.
    pub head: usize,
    pub end: usize,
    /// The node tests in the loop, by offset.
    pub tests: Vec<usize>,
    /// 64-bit node pointers (`image_bvh64_intersect_ray`).
    pub wide: bool,
    /// The ray at the splice point: origin, direction and extent VGPRs.
    pub origin: [u8; 3],
    pub direction: [u8; 3],
    pub extent: u8,
}

pub(super) fn is_test(i: &Instruction) -> bool {
    i.encoding == Encoding::Mimg
        && matches!(
            i.name(),
            Some("image_bvh_intersect_ray" | "image_bvh64_intersect_ray")
        )
}

pub(super) fn is_branch(i: &Instruction) -> bool {
    i.encoding == Encoding::Sopp
        && i.name()
            .is_some_and(|n| n == "s_branch" || n.starts_with("s_cbranch_"))
}

/// A SOPP branch's target.
pub(super) fn target(i: &Instruction) -> usize {
    let next = i.offset as i64 + 4;
    (next + 4 * i64::from(i.words[0] as u16 as i16)) as usize
}

/// A VGPR operand's first register.
fn vgpr(o: &Operand) -> Option<u8> {
    match *o {
        Operand::Vector { reg, .. } => Some(reg),
        _ => None,
    }
}

fn in_range(o: &Operand, reg: u8) -> bool {
    matches!(*o, Operand::Vector { reg: r, dwords } if r <= reg && reg < r + dwords)
}

/// Whether `i` writes VGPR `reg` (including multi-dword loads).
pub(super) fn writes_vgpr(i: &Instruction, reg: u8) -> bool {
    match i.fields(false) {
        Fields::Valu(v) => v.dst.as_ref().is_some_and(|o| in_range(o, reg)),
        Fields::Vintrp { dst, .. } => in_range(&dst, reg),
        Fields::Ds { dst, .. } | Fields::Flat { dst, .. } => {
            dst.as_ref().is_some_and(|o| in_range(o, reg))
        }
        Fields::Buffer { data, .. } => {
            !i.name().is_some_and(|n| n.contains("_store"))
                && data.as_ref().is_some_and(|o| in_range(o, reg))
        }
        Fields::Image { data, .. } => {
            !i.name().is_some_and(|n| n.contains("_store")) && in_range(&data, reg)
        }
        Fields::Sop { .. } | Fields::Sopp { .. } | Fields::Smem { .. } | Fields::Exp { .. } => {
            false
        }
    }
}

/// The node test's address VGPRs, one per dword (a range is split).
pub(super) fn addresses(i: &Instruction) -> Option<(Vec<u8>, bool)> {
    let Fields::Image { addr, a16, .. } = i.fields(false) else {
        return None;
    };
    let mut regs = Vec::new();
    for a in &addr {
        let Operand::Vector { reg, dwords } = *a else {
            return None;
        };
        regs.extend((0..dwords).map(|k| reg + k));
    }
    Some((regs, a16))
}

/// Every walk of `code`'s shape, in program order.
pub(super) fn walks(code: &[u8]) -> Vec<Found> {
    let Ok(insts) = gfx10::decode(code) else {
        return Vec::new();
    };
    // Backward branches: (from, head); all branch targets for basic-block boundaries.
    let mut back: Vec<(usize, usize)> = Vec::new();
    let mut targets: HashSet<usize> = HashSet::new();
    for i in &insts {
        if is_branch(i) {
            let t = target(i);
            targets.insert(t);
            if t <= i.offset {
                back.push((i.offset, t));
            }
        }
    }
    let mut found: Vec<Found> = Vec::new();
    for t in insts.iter().filter(|i| is_test(i)) {
        if found
            .iter()
            .any(|f| f.head <= t.offset && t.offset < f.end)
        {
            continue;
        }
        // The loops around the test, innermost first.
        let mut loops: Vec<(usize, usize)> = back
            .iter()
            .filter(|(from, head)| *head <= t.offset && t.offset < *from)
            .copied()
            .collect();
        loops.sort_by_key(|(_, head)| std::cmp::Reverse(*head));
        loops.dedup_by_key(|(_, head)| *head);
        for (_, head) in loops {
            if let Some(f) = walk_at_skip(&insts, head, &back)
                .or_else(|| walk_at_branch(&insts, head, &back, &targets))
            {
                found.push(f);
                break;
            }
        }
    }
    found.sort_by_key(|f| f.skip);
    found
}

/// Whether `i` may sit between `s_cmp_eq_u32 s<lanes>, 0` and `s_cbranch_scc1` without
/// changing SCC or any SGPR (so replaying `cmp` at `skip` preserves SCC).
fn scc_and_sgpr_clean(i: &Instruction) -> bool {
    matches!(i.name(), Some("s_waitcnt" | "s_nop"))
        || (i.encoding == Encoding::Vop1
            && matches!(
                i.fields(false),
                Fields::Valu(v) if v.dst.as_ref().is_some_and(|d| matches!(d, Operand::Vector { .. }))
            ))
}

/// Pattern 1: the walk whose loop starts at `head`, if the code before it has the skip's shape.
fn walk_at_skip(insts: &[Instruction], head: usize, back: &[(usize, usize)]) -> Option<Found> {
    let at = insts.iter().position(|i| i.offset == head)?;
    let last_back = back
        .iter()
        .filter(|(_, h)| *h == head)
        .map(|(from, _)| *from)
        .max()?;
    // Straight set-up back to the skip.
    let mut k = at;
    let skip = loop {
        k = k.checked_sub(1)?;
        let i = &insts[k];
        if i.offset + 4 * i.words.len() != insts[k + 1].offset {
            return None;
        }
        if is_branch(i) {
            break i;
        }
    };
    let past = target(skip);
    if skip.name() != Some("s_cbranch_scc1") || past <= last_back {
        return None;
    }
    // Find `s_cmp_eq_u32 s<lanes>, 0` right before `skip`, allowing a few non-SCC/non-SGPR
    // instructions scheduled between them (e.g. `s_waitcnt` + `v_cvt_f32_f16`).
    let mut c = k;
    let cmp = loop {
        c = c.checked_sub(1)?;
        let i = &insts[c];
        if i.offset + 4 * i.words.len() != insts[c + 1].offset || k - c > 8 {
            return None;
        }
        if i.encoding == Encoding::Sopc && i.name() == Some("s_cmp_eq_u32") && i.words.len() == 1 {
            break i;
        }
        if !scc_and_sgpr_clean(i) {
            return None;
        }
    };
    let Fields::Sop { src, .. } = cmp.fields(false) else {
        return None;
    };
    let (Some(Operand::Scalar { code, .. }), Some(Operand::Const(128))) = (src.first(), src.get(1))
    else {
        return None;
    };
    let tests: Vec<usize> = insts
        .iter()
        .filter(|i| head <= i.offset && i.offset < last_back && is_test(i))
        .map(|i| i.offset)
        .collect();
    let first_at = *tests.first()?;
    let first = insts.iter().find(|i| i.offset == first_at)?;
    let (regs, a16) = addresses(first)?;
    let wide = first.name() == Some("image_bvh64_intersect_ray");
    let ray = if wide { 2 } else { 1 };
    if a16 || regs.len() != ray + 10 {
        return None;
    }
    let setup = &insts[k + 1..at];
    let back_to_skip = |reg: u8| resolve(setup, reg);
    Some(Found {
        entry: Entry::Skip {
            cmp: cmp.words[0],
            past,
            lanes: u32::from(*code),
        },
        skip: skip.offset,
        head,
        end: last_back,
        tests,
        wide,
        origin: std::array::from_fn(|c| back_to_skip(regs[ray + 1 + c])),
        direction: std::array::from_fn(|c| back_to_skip(regs[ray + 4 + c])),
        extent: back_to_skip(regs[ray]),
    })
}

/// Pattern 2: a 64-bit (`image_bvh64_intersect_ray`) walk with no skip test. Its loop head is
/// `s_and_b32 exec_lo, ...` (no fallthrough from outside), and a unique external `s_branch body`
/// jumps over `head` into the loop body after straight set-up.
fn walk_at_branch(
    insts: &[Instruction],
    head: usize,
    back: &[(usize, usize)],
    targets: &HashSet<usize>,
) -> Option<Found> {
    let at = insts.iter().position(|i| i.offset == head)?;
    let last_back = back
        .iter()
        .filter(|(_, h)| *h == head)
        .map(|(from, _)| *from)
        .max()?;
    // Head must narrow exec_lo for the loop's back-edge.
    if insts[at].name() != Some("s_and_b32")
        || !matches!(
            insts[at].fields(false),
            Fields::Sop { dst: Some(Operand::Scalar { code: 126, .. }), .. }
        )
    {
        return None;
    }
    // No fallthrough from outside into head.
    if at > 0 {
        let prev = &insts[at - 1];
        let contiguous = prev.offset + 4 * prev.words.len() == head;
        let terminates = matches!(prev.name(), Some("s_branch" | "s_endpgm"));
        if contiguous && !terminates {
            return None;
        }
    }
    // Body starts right after head (past any `s_nop`).
    let mut body_idx = at + 1;
    while insts.get(body_idx).is_some_and(|i| i.name() == Some("s_nop")) {
        body_idx += 1;
    }
    let body = insts.get(body_idx)?.offset;
    if !(head < body && body <= last_back) {
        return None;
    }
    let tests: Vec<usize> = insts
        .iter()
        .filter(|i| head <= i.offset && i.offset < last_back && is_test(i))
        .map(|i| i.offset)
        .collect();
    let first_at = *tests.first()?;
    let first = insts.iter().find(|i| i.offset == first_at)?;
    if first.name() != Some("image_bvh64_intersect_ray") {
        return None;
    }
    let (regs, a16) = addresses(first)?;
    if a16 || regs.len() != 12 {
        return None;
    }
    // Unique external entry: an unconditional `s_branch body`, and no other external branch
    // targeting anywhere in `head..=last_back`.
    let mut entry_idx: Option<usize> = None;
    for (idx, i) in insts.iter().enumerate() {
        if head <= i.offset && i.offset <= last_back {
            continue;
        }
        if is_branch(i) {
            let t = target(i);
            if head <= t && t <= last_back {
                if t == body && i.name() == Some("s_branch") && entry_idx.is_none() {
                    entry_idx = Some(idx);
                } else {
                    return None;
                }
            }
        }
    }
    let entry_idx = entry_idx?;
    // Straight basic block ending at `entry_idx`.
    let mut setup_start = entry_idx;
    while setup_start > 0 && !targets.contains(&insts[setup_start].offset) {
        let prev = &insts[setup_start - 1];
        if is_branch(prev) || prev.offset + 4 * prev.words.len() != insts[setup_start].offset {
            break;
        }
        setup_start -= 1;
    }
    let pre_entry = &insts[setup_start..entry_idx];
    let back_to_entry = |reg: u8| resolve_live(pre_entry, reg);
    Some(Found {
        entry: Entry::Branch {
            body,
            setup_start: insts[setup_start].offset,
        },
        skip: insts[entry_idx].offset,
        head,
        end: last_back,
        tests,
        wide: true,
        origin: std::array::from_fn(|c| back_to_entry(regs[3 + c])),
        direction: std::array::from_fn(|c| back_to_entry(regs[6 + c])),
        // Keep the loop's working extent VGPR (already initialized before `skip`), so an
        // `Out::HitT` updates it without clobbering any caller-saved tmax register.
        extent: regs[2],
    })
}

/// `reg` at the end of `setup`, taken back through its plain copies (`v_mov_b32 vX, vY`, the
/// last write of vX) to the register it holds at the start; a register the set-up writes any
/// other way is kept.
fn resolve(setup: &[Instruction], mut reg: u8) -> u8 {
    let mut end = setup.len();
    while let Some(w) = setup[..end].iter().rposition(|i| writes_vgpr(i, reg)) {
        let i = &setup[w];
        let Fields::Valu(v) = i.fields(false) else {
            break;
        };
        let plain = i.encoding == Encoding::Vop1
            && i.name() == Some("v_mov_b32")
            && v.sdwa.is_none()
            && v.dpp.is_none();
        match (plain, v.src.first().and_then(vgpr)) {
            (true, Some(from)) => {
                reg = from;
                end = w;
            }
            _ => break,
        }
    }
    reg
}

/// Like [`resolve`], but only follows `v_mov_b32 dst, src` when `src` is not overwritten
/// later in `setup`, so the returned register still holds the same value at the end of `setup`.
fn resolve_live(setup: &[Instruction], mut reg: u8) -> u8 {
    let mut end = setup.len();
    while let Some(w) = setup[..end].iter().rposition(|i| writes_vgpr(i, reg)) {
        let i = &setup[w];
        let Fields::Valu(v) = i.fields(false) else {
            break;
        };
        let plain = i.encoding == Encoding::Vop1
            && i.name() == Some("v_mov_b32")
            && v.sdwa.is_none()
            && v.dpp.is_none();
        match (plain, v.src.first().and_then(vgpr)) {
            (true, Some(from))
                if !setup[w + 1..].iter().any(|j| writes_vgpr(j, from)) =>
            {
                reg = from;
                end = w;
            }
            _ => break,
        }
    }
    reg
}

#[cfg(test)]
#[path = "walk_find_tests.rs"]
mod tests;
