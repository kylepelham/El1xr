//! (watchcut, #448) `VICTORY_HEAP_SYNC_4K=1` (read at start; off by default): the pass over
//! records the title copies into its placed descriptor heaps as bytes ([`super::sync_heaps`])
//! reads, of each changed 64 KiB heap page, only the 4 KiB pages written since its last look
//! (`crate::watch::heap_4k`), where the journal knows them; other pages whole, as before.
//!
//! The whole-page pass also compared, on every changed page, the records it had left to their
//! draws earlier and that changed meanwhile (a record's print is only updated when it is
//! compared). To mirror the same records, a slot looked at and not compared whose record is
//! not the one of its print stays pending ([`super::host::sync_4k_prints`]), and its 4 KiB
//! page is read again whenever its 64 KiB page is ([`widen`]). Retries of pages left by
//! `VICTORY_TABLED_ALL` keep the earliest frame when only part of a page was read.
//!
//! Only for heaps whose records do not straddle 4 KiB pages (`start` and 4096 multiples of the
//! record size), and not with `VICTORY_SYNC_IN_PLACE=1` (that path keeps its own bytes).

use super::host::HostHeap;
use super::{Heap, changed_slots};
use crate::watch::{PAGE, Tracked};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const KERNEL_PAGE: usize = 4096;
/// The most read in one `read_into` (as the whole-page pass).
const MAX_BATCH: usize = 256 << 10;

pub(super) fn on() -> bool {
    crate::watch::heap_4k::on()
}

/// Whether the heap at `start` with records of `step` bytes is read by 4 KiB pages.
pub(super) fn fits(start: u64, step: u64) -> bool {
    on() && step > 0 && KERNEL_PAGE as u64 % step == 0 && start % step == 0
}

/// Per host heap (its id): a bit per slot, the slot pending ([`widen`]).
static PENDING: std::sync::Mutex<Option<std::collections::HashMap<u64, Vec<u64>>>> =
    std::sync::Mutex::new(None);

/// Since the last line: pages read in part, bytes read, 4 KiB pages added for pending slots,
/// microseconds of the pass's heaps.
static TOLD: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Adds to `ranges` (sorted, of the heap `[start, end)` with `step`-byte records) the 4 KiB
/// pages holding a pending slot of every 64 KiB page they touch that the pass would compare
/// now (`asked`: of a run of slots, those not left to their draws, as
/// `HostHeap::not_left_to_draws` gives them), and merges them. A pending slot left to its
/// draws is not compared by either pass. Returns how many 4 KiB pages it added.
pub(super) fn widen(
    ranges: &mut Vec<(usize, usize)>,
    pending: &[u64],
    start: usize,
    end: usize,
    step: usize,
    asked: &mut dyn FnMut(std::ops::Range<usize>, &mut Vec<u32>),
) -> u64 {
    let mut now: Vec<u32> = Vec::new();
    let mut pages: Vec<usize> = Vec::new();
    for &(a, b) in ranges.iter() {
        for page in a / PAGE..b.div_ceil(PAGE) {
            if pages.last() != Some(&page) {
                pages.push(page);
            }
        }
    }
    pages.sort_unstable();
    pages.dedup();
    let mut added = 0;
    for page in pages {
        let (lo, hi) = ((page * PAGE).max(start), ((page + 1) * PAGE).min(end));
        if lo >= hi {
            continue;
        }
        let (first, last) = ((lo - start) / step, (hi - start).div_ceil(step));
        let mut mask = 0u16;
        let mut slot = first;
        while slot < last {
            let word = pending.get(slot / 64).copied().unwrap_or(0) >> (slot % 64);
            if word == 0 {
                slot = (slot / 64 + 1) * 64;
                continue;
            }
            let s = slot + word.trailing_zeros() as usize;
            if s >= last {
                break;
            }
            // The run of pending slots from `s`, within this word.
            let run = (word >> (s - slot)).trailing_ones() as usize;
            let run_end = (s + run).min(last).min((s / 64 + 1) * 64);
            asked(s..run_end, &mut now);
            for &slot in &now {
                mask |= 1 << ((start + slot as usize * step) % PAGE / KERNEL_PAGE);
            }
            slot = run_end;
        }
        if mask != 0 {
            added += u64::from(mask.count_ones());
            crate::watch::heap_4k::push_mask(ranges, page, mask, lo, hi);
        }
    }
    merge(ranges);
    added
}

/// Sorts `ranges` and merges those that touch or overlap.
pub(super) fn merge(ranges: &mut Vec<(usize, usize)>) {
    ranges.sort_unstable();
    let mut kept = 0;
    for i in 0..ranges.len() {
        let (a, b) = ranges[i];
        if kept > 0 && a <= ranges[kept - 1].1 {
            ranges[kept - 1].1 = ranges[kept - 1].1.max(b);
        } else {
            ranges[kept] = (a, b);
            kept += 1;
        }
    }
    ranges.truncate(kept);
}

/// The 64 KiB pages `ranges` touch, cut to `[start, end)`, merged.
fn page_cover(ranges: &[(usize, usize)], start: usize, end: usize) -> Vec<(usize, usize)> {
    let mut cover: Vec<(usize, usize)> = ranges
        .iter()
        .map(|&(a, b)| {
            (
                (a / PAGE * PAGE).max(start),
                (b.div_ceil(PAGE) * PAGE).min(end),
            )
        })
        .filter(|&(a, b)| a < b)
        .collect();
    merge(&mut cover);
    cover
}

/// The pass's scratch.
#[derive(Default)]
pub(super) struct Scratch {
    bytes: Vec<u8>,
    asked: Vec<u32>,
    changed: Vec<(u32, u64)>,
    /// Per page read: the earliest retry, and the bytes of it read.
    pages: std::collections::BTreeMap<usize, (u64, usize)>,
}

/// [`super::sync_heaps`] for one heap with the switch: `(pages, slots looked at, mirrored)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn heap(
    heap: &Heap,
    host: &HostHeap,
    written: &Tracked,
    start: u64,
    end: u64,
    step: u64,
    count: u32,
    scratch: &mut Scratch,
) -> (u64, u64, u64) {
    let began = std::time::Instant::now();
    let (s, e, st) = (start as usize, end as usize, step as usize);
    let mut ranges = written.take_4k(s, e);
    let mut retries = heap
        .table_retries
        .as_ref()
        .map(|r| r.lock().unwrap_or_else(|e| e.into_inner()));
    if let Some(retries) = &mut retries {
        retries.include_due(crate::frame::current(), s, e, &mut ranges);
    }
    let mut all = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    let pending = all
        .get_or_insert_with(Default::default)
        .entry(host.id())
        .or_default();
    let words = (count as usize).div_ceil(64);
    if pending.len() < words {
        pending.resize(words, 0);
    }
    let added = widen(&mut ranges, pending, s, e, st, &mut |run, out| {
        host.not_left_to_draws(run.start as u64..run.end as u64, out, None)
    });
    let cover = page_cover(&ranges, s, e);
    super::host::heap_cap::note_writes(&cover, start, step, host.count(), heap.desc.count);
    crate::heap_mirror::note_writes(&cover, heap, host);
    super::host::buffer_ranges::note_writes(host, &cover, start, step, heap.desc.count);
    super::host::buffer_ranges::refresh(start, step, host, heap.desc.count);
    let (mut looked, mut mirrored, mut read) = (0u64, 0u64, 0u64);
    scratch.pages.clear();
    for &(from, to) in &ranges {
        let mut a = from;
        while a < to {
            let b = to.min(a + MAX_BATCH);
            let len = b - a;
            if scratch.bytes.len() < len {
                scratch.bytes.resize(len, 0);
            }
            let ok = crate::host::read_into(a as *const u8, &mut scratch.bytes[..len]);
            read += len as u64;
            let mut p = a;
            while p < b {
                let page = p / PAGE;
                let q = b.min((page + 1) * PAGE);
                let slots = changed_slots(p, q, s, step, count);
                looked += slots.end - slots.start;
                let mut retry_at = u64::MAX;
                host.not_left_to_draws(
                    slots.clone(),
                    &mut scratch.asked,
                    retries.is_some().then_some(&mut retry_at),
                );
                let seen = scratch.pages.entry(page).or_insert((u64::MAX, 0));
                seen.0 = seen.0.min(retry_at);
                seen.1 += q - p;
                let slots = slots.start as usize..slots.end as usize;
                if ok {
                    let bytes = &scratch.bytes[..len];
                    if !scratch.asked.is_empty() {
                        mirrored += host.mirror_copied_page(
                            start,
                            step,
                            a,
                            bytes,
                            &scratch.asked,
                            &mut scratch.changed,
                        );
                    }
                    host.note_looked_4k(pending, s, st, a, bytes, slots, &scratch.asked);
                } else {
                    // Not read: looked at again with its page, as the whole-page pass would.
                    for slot in slots {
                        if let Some(w) = pending.get_mut(slot / 64) {
                            *w |= 1 << (slot % 64);
                        }
                    }
                }
                p = q;
            }
            a = b;
        }
    }
    drop(all);
    let mut part = 0u64;
    for (&page, &(retry_at, bytes)) in &scratch.pages {
        let whole = ((page + 1) * PAGE).min(e) - (page * PAGE).max(s);
        if bytes < whole {
            part += 1;
        }
        if let Some(retries) = &mut retries {
            if bytes >= whole {
                retries.after_read(page * PAGE, retry_at);
            } else {
                retries.after_read_part(page * PAGE, retry_at);
            }
        }
    }
    for (cell, n) in TOLD
        .iter()
        .zip([part, read, added, began.elapsed().as_micros() as u64])
    {
        cell.fetch_add(n, Relaxed);
    }
    (scratch.pages.len() as u64, looked, mirrored)
}

/// Lets go of the pending slots of heaps that are gone (ids not in `live`).
pub(super) fn keep_only(live: &[u64]) {
    if let Some(all) = PENDING.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        all.retain(|id, _| live.contains(id));
    }
}

/// With the frame line, while the switch is on.
pub(super) fn line(frames: f64) {
    if !on() || frames <= 0.0 {
        return;
    }
    crate::watch::heap_4k::line(frames);
    let [part, read, added, us] = TOLD.each_ref().map(|n| n.swap(0, Relaxed) as f64 / frames);
    tracing::info!(
        "heap-sync pass by 4 KiB pages per frame (VICTORY_HEAP_SYNC_4K=1): {part:.1} pages read in part, \
         {:.2} MB read, {added:.1} 4 KiB pages added for slots pending, {:.2} ms",
        read / 1e6,
        us / 1000.0
    );
}

#[cfg(test)]
#[path = "sync_4k_tests.rs"]
mod tests;
