//! (mapfast, #500) `VICTORY_MAP_JOIN=1` (live; off by default; with
//! `VICTORY_MAP_ONCE=1`): ranges of one page-mapping copy that follow one
//! another at the destination are mapped as one: the destination is unmapped
//! once, and one view is made for each run of pages that follow one another in
//! their section, across the ranges' ends too. Range by range, each range was
//! unmapped and mapped on its own (about 23 us a range, 77 ranges a call while
//! streaming), and a run of pages going on into the next range was cut there.
//!
//! A range joins only when it maps pool pages (not a constant page, not an
//! unmap), its source lies outside the whole joined destination (so no range
//! reads what an earlier one of the run maps), and every source page is
//! mapped; otherwise the ranges are mapped one by one as without the switch.

use std::sync::Arc;

use victory_core::settings::Live;
use victory_gpu::alias_later::AliasOp;

use super::{PAGE, Physical, Slice};

pub(super) fn on() -> bool {
    static ON: Live = Live::flag("VICTORY_MAP_JOIN");
    ON.get_bool()
}

/// How many of `ops`, from the first, can be mapped as one (at least 1).
pub(super) fn run_len(ops: &[AliasOp]) -> usize {
    let joins = |op: &AliasOp| !op.constant && op.from != 0 && op.len != 0;
    if ops.is_empty() || !joins(&ops[0]) {
        return 1;
    }
    let start = ops[0].to;
    let mut end = start + ops[0].len;
    let mut n = 1;
    while let Some(op) = ops.get(n) {
        if !joins(op) || op.to != end {
            break;
        }
        end += op.len;
        n += 1;
    }
    // Every source outside the whole destination, else the run stops before
    // the first range whose source it meets.
    let apart = |op: &AliasOp, end: u64| op.from.saturating_add(op.len) <= start || end <= op.from;
    while n > 1 {
        let end = start + ops[..n].iter().map(|op| op.len).sum::<u64>();
        if ops[..n].iter().all(|op| apart(op, end)) {
            break;
        }
        n -= 1;
    }
    n
}

/// The slice of every page of `ops`' sources, in order; `None` if a page is
/// not mapped physical memory.
fn sources(physical: &Physical, ops: &[AliasOp]) -> Option<Vec<Slice>> {
    let slice_at = |at: usize| {
        physical
            .views
            .range(..=at)
            .next_back()
            .filter(|(base, (size, _))| at < *base + size)
            .map(|(base, (_, s))| Slice {
                index: s.index + (at - base) / PAGE,
                section: s.section.clone(),
            })
    };
    ops.iter()
        .flat_map(|op| (0..op.len as usize / PAGE).map(move |k| op.from as usize + k * PAGE))
        .map(slice_at)
        .collect()
}

/// Whether `op` maps at its destination what it shows there already (the
/// pages of its source, each one), which [`super::alias_in`] leaves alone
/// (`VICTORY_REMAP_SAME`, 1 by default).
fn shown_already(physical: &Physical, op: &AliasOp, sources: &[Slice]) -> bool {
    (0..op.len as usize / PAGE).all(|k| {
        let at = op.to as usize + k * PAGE;
        physical
            .views
            .range(..=at)
            .next_back()
            .filter(|(base, (size, _))| at < *base + size)
            .is_some_and(|(base, (_, s))| {
                Arc::ptr_eq(&s.section, &sources[k].section) && s.index + (at - base) / PAGE == sources[k].index
            })
    })
}

/// The first ranges of `ops` (a run [`run_len`] gave) mapped as one: whether
/// every page was mapped, and how many ranges were. `None` when fewer than two
/// can be (a source page not mapped, a range that shows its pages already, or
/// the ranges would not be mapped run by run alone), and nothing was changed.
pub(super) fn map(physical: &mut Physical, ops: &[AliasOp]) -> Option<(bool, usize)> {
    if !super::alias_runs()
        || super::lock_runs::on()
        || ops.iter().any(|op| {
            super::low_private::alias_touches(op.to as usize, op.from as usize, op.len as usize)
        })
    {
        return None;
    }
    let all = sources(physical, ops)?;
    // A range showing its pages already is left to `alias_in`, as alone: the run stops before it.
    let mut n = 0;
    let mut pages = 0;
    for op in ops {
        let own = op.len as usize / PAGE;
        if super::remap_same() != 0 && shown_already(physical, op, &all[pages..pages + own]) {
            break;
        }
        n += 1;
        pages += own;
    }
    if n < 2 {
        return None;
    }
    let slices = &all[..pages];
    let (to, len) = (ops[0].to as usize, pages * PAGE);
    super::WORK[4].fetch_add(pages as u64, std::sync::atomic::Ordering::Relaxed);
    let _changing = super::changing(physical, to, len);
    super::unmap(physical, to, len);
    let mut ok = true;
    let mut k = 0;
    let mut views = 0u64;
    while k < slices.len() {
        let first = &slices[k];
        let mut run = 1;
        while slices.get(k + run).is_some_and(|s| {
            Arc::ptr_eq(&s.section, &first.section) && s.index == first.index + run
        }) {
            run += 1;
        }
        ok &= super::map_run(physical, to + k * PAGE, run, first.clone());
        views += 1;
        k += run;
    }
    victory_gpu::map_once::joined(n as u64, views);
    Some((ok, n))
}

#[cfg(test)]
#[path = "map_join_tests.rs"]
mod tests;
