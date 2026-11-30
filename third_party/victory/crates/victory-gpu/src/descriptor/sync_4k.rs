//! (watchcut, #448) `VICTORY_HEAP_SYNC_4K=1` (live; off by default): the pass over
//! records the title copies into its placed descriptor heaps as bytes ([`super::sync_heaps`])
//! looks, of each changed 64 KiB heap page, only at the slots of the 4 KiB pages written since
//! its last look (`crate::watch::heap_4k`, where the journal knows them; other pages whole),
//! plus the slots still pending on that page ([`poll`]).
//!
//! The whole-page pass compared, on every changed page, every slot not left to its draws, so
//! a record that changed while its slot was left to its draws was compared at the first change
//! of its page after the slot stopped being left. Here such a slot stays pending (a bit per
//! slot, set whenever it is looked at and left, cleared when compared) and is looked at with
//! every change of its 64 KiB page until it is compared: the same records are mirrored.
//!
//! Round 2 (batch 10: 66-85% fewer slots looked at, no fall in `sync_heaps`): a page part
//! whose slots are all left to their draws is not read (as the whole-page pass), slots are
//! asked about once (candidates, then pending), no fingerprint of left slots, and reads are
//! batched up to 256 KiB with one compare call per batch, as the whole-page pass does.
//!
//! Only for heaps whose records do not straddle 4 KiB pages, and not with
//! `VICTORY_SYNC_IN_PLACE=1` (that path keeps its own bytes). A page that cannot be read is
//! skipped, as the whole-page pass skips it.

use super::host::HostHeap;
use super::{Heap, flush_sync_batch, sync_parts};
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

/// Per host heap (its id): a bit per slot, the slot pending.
static PENDING: std::sync::Mutex<Option<std::collections::HashMap<u64, Vec<u64>>>> =
    std::sync::Mutex::new(None);

/// Since the last line: pages looked at in part, bytes read, pending slots looked at,
/// microseconds of the pass's heaps.
static TOLD: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn set_range(bits: &mut [u64], a: usize, b: usize) {
    let mut i = a;
    while i < b {
        let w = i / 64;
        let lo = i % 64;
        let hi = (b - w * 64).min(64);
        let mask = if hi - lo == 64 {
            u64::MAX
        } else {
            ((1u64 << (hi - lo)) - 1) << lo
        };
        if let Some(word) = bits.get_mut(w) {
            *word |= mask;
        }
        i = w * 64 + hi;
    }
}

/// One 64 KiB page part of the heap `[start, end)` (`step`-byte records, slots below
/// `count`): the slots of the 4 KiB pages `mask` of `page` and the pending slots of the page,
/// asked about by runs (`asked`: of a run, the slots not left to their draws, ascending).
/// Appends the slots asked to `out` (ascending), sets the pending bit of every slot looked at
/// and left, clears it for those asked. Returns how many slots were looked at and how many of
/// them only for being pending.
#[allow(clippy::too_many_arguments)]
pub(super) fn poll(
    pending: &mut [u64],
    cand: &mut Vec<u64>,
    page: usize,
    mask: u16,
    start: usize,
    end: usize,
    step: usize,
    count: usize,
    asked: &mut dyn FnMut(std::ops::Range<usize>, &mut Vec<u32>),
    run_out: &mut Vec<u32>,
    out: &mut Vec<u32>,
) -> (u64, u64) {
    let (lo, hi) = ((page * PAGE).max(start), ((page + 1) * PAGE).min(end));
    if lo >= hi {
        return (0, 0);
    }
    let first = (lo - start) / step;
    let last = (hi - start).div_ceil(step).min(count);
    if first >= last {
        return (0, 0);
    }
    let (w0, w1) = (first / 64, last.div_ceil(64));
    cand.clear();
    cand.resize(w1 - w0, 0);
    // The written 4 KiB pages' slots, in words from `w0`.
    for k in 0..PAGE / KERNEL_PAGE {
        if mask & (1 << k) == 0 {
            continue;
        }
        let (a, b) = (
            (page * PAGE + k * KERNEL_PAGE).max(lo),
            (page * PAGE + (k + 1) * KERNEL_PAGE).min(hi),
        );
        if a < b {
            set_range(
                cand,
                (a - start) / step - w0 * 64,
                ((b - start).div_ceil(step)).min(last) - w0 * 64,
            );
        }
    }
    let (mut looked, mut for_pending) = (0u64, 0u64);
    for (i, word) in cand.iter_mut().enumerate() {
        let w = w0 + i;
        let mut range = u64::MAX;
        if w * 64 < first {
            range &= u64::MAX << (first - w * 64);
        }
        if (w + 1) * 64 > last {
            range &= u64::MAX >> ((w + 1) * 64 - last);
        }
        let p = pending.get(w).copied().unwrap_or(0) & range;
        *word &= range;
        for_pending += u64::from((p & !*word).count_ones());
        *word |= p;
    }
    for (i, &word) in cand.iter().enumerate() {
        let w = w0 + i;
        let mut rest = word;
        while rest != 0 {
            let s = rest.trailing_zeros() as usize;
            let run = (rest >> s).trailing_ones() as usize;
            rest &= if s + run >= 64 {
                0
            } else {
                u64::MAX << (s + run)
            };
            let (a, b) = (w * 64 + s, w * 64 + s + run);
            looked += run as u64;
            asked(a..b, run_out);
            if let Some(p) = pending.get_mut(w) {
                let bits = if run == 64 {
                    u64::MAX
                } else {
                    ((1u64 << run) - 1) << s
                };
                *p |= bits;
                for &slot in run_out.iter() {
                    *p &= !(1u64 << (slot as usize % 64));
                }
            }
            out.extend_from_slice(run_out);
        }
    }
    (looked, for_pending)
}

/// Batches the 4 KiB pages of `asked` (ascending, all in `page` cut to `[lo, hi)`) into
/// `batch` (page parts with their slots' span in `batch_asked`), touching parts joined.
#[allow(clippy::too_many_arguments)]
fn batch_reads(
    asked: &[u32],
    start: usize,
    step: usize,
    lo: usize,
    hi: usize,
    batch: &mut Vec<(usize, usize, usize, usize)>,
    batch_asked: &mut Vec<u32>,
    flush: &mut dyn FnMut(&mut Vec<(usize, usize, usize, usize)>, &mut Vec<u32>),
) {
    let mut i = 0;
    while i < asked.len() {
        let at = start + asked[i] as usize * step;
        let sub = at / KERNEL_PAGE;
        let from = (sub * KERNEL_PAGE).max(lo);
        let mut to = ((sub + 1) * KERNEL_PAGE).min(hi);
        let mut j = i + 1;
        loop {
            while j < asked.len() && start + (asked[j] as usize) * step < to {
                j += 1;
            }
            // The next 4 KiB page holds an asked slot too: one part.
            if j < asked.len()
                && (start + asked[j] as usize * step) / KERNEL_PAGE == to / KERNEL_PAGE
                && to < hi
            {
                to = (to + KERNEL_PAGE).min(hi);
                continue;
            }
            break;
        }
        if let Some(&(first_from, _, _, _)) = batch.first()
            && (batch.last().unwrap().1 != from || to - first_from > MAX_BATCH)
        {
            flush(batch, batch_asked);
        }
        let a = batch_asked.len();
        batch_asked.extend_from_slice(&asked[i..j]);
        batch.push((from, to, a, batch_asked.len()));
        i = j;
    }
}

/// The pass's scratch.
#[derive(Default)]
pub(super) struct Scratch {
    bytes: Vec<u8>,
    asked: Vec<u32>,
    run: Vec<u32>,
    cand: Vec<u64>,
    batch: Vec<(usize, usize, usize, usize)>,
    batch_asked: Vec<u32>,
    changed: Vec<(u32, u64)>,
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
    let mut pages = written.take_4k_pages(s, e);
    let mut retries = heap
        .table_retries
        .as_ref()
        .map(|r| r.lock().unwrap_or_else(|e| e.into_inner()));
    if let Some(retries) = &mut retries {
        let mut due = Vec::new();
        retries.include_due(crate::frame::current(), s, e, &mut due);
        for (a, b) in due {
            for page in a / PAGE..b.div_ceil(PAGE) {
                pages.push((page, crate::watch::heap_4k::ALL));
            }
        }
        pages.sort_unstable_by_key(|&(p, _)| p);
        let mut kept: Vec<(usize, u16)> = Vec::with_capacity(pages.len());
        for (p, m) in pages.drain(..) {
            match kept.last_mut() {
                Some(last) if last.0 == p => last.1 |= m,
                _ => kept.push((p, m)),
            }
        }
        pages = kept;
    }
    sync_parts::since(sync_parts::TAKE, began);
    if pages.is_empty() {
        return (0, 0, 0);
    }
    let noting = std::time::Instant::now();
    let mut cover: Vec<(usize, usize)> = Vec::with_capacity(pages.len());
    for &(page, _) in &pages {
        let (a, b) = ((page * PAGE).max(s), ((page + 1) * PAGE).min(e));
        match cover.last_mut() {
            Some(last) if last.1 == a => last.1 = b,
            _ if a < b => cover.push((a, b)),
            _ => {}
        }
    }
    super::host::heap_cap::note_writes(&cover, start, step, host.count(), heap.desc.count);
    crate::heap_mirror::note_writes(&cover, heap, host);
    super::host::buffer_ranges::note_writes(host, &cover, start, step, heap.desc.count);
    super::host::buffer_ranges::refresh(start, step, host, heap.desc.count);
    sync_parts::since(sync_parts::NOTES, noting);
    let mut all = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    let pending = all
        .get_or_insert_with(Default::default)
        .entry(host.id())
        .or_default();
    let words = (count as usize).div_ceil(64);
    if pending.len() < words {
        // Slots never looked at with the switch: pending, so each is compared at its page's
        // next change, as the whole-page pass would (the switch turned on live, or the heap
        // grew).
        pending.resize(words, u64::MAX);
    }
    let (mut looked, mut mirrored, mut read, mut part, mut for_pending) =
        (0u64, 0u64, 0u64, 0u64, 0u64);
    let Scratch {
        bytes,
        asked,
        run,
        cand,
        batch,
        batch_asked,
        changed,
    } = scratch;
    let mut flush = |batch: &mut Vec<(usize, usize, usize, usize)>, batch_asked: &mut Vec<u32>| {
        if let (Some(f), Some(l)) = (batch.first(), batch.last()) {
            read += (l.1 - f.0) as u64;
        }
        flush_sync_batch(host, start, step, batch, batch_asked, bytes, changed)
    };
    for &(page, mask) in &pages {
        let leaving = std::time::Instant::now();
        let mut retry_at = u64::MAX;
        asked.clear();
        let has_retries = retries.is_some();
        let (l, p) = poll(
            pending,
            cand,
            page,
            mask,
            s,
            e,
            st,
            count as usize,
            &mut |r, o| {
                host.not_left_to_draws(
                    r.start as u64..r.end as u64,
                    o,
                    has_retries.then_some(&mut retry_at),
                )
            },
            run,
            asked,
        );
        sync_parts::since(sync_parts::NOT_LEFT, leaving);
        looked += l;
        for_pending += p;
        let whole = mask == crate::watch::heap_4k::ALL;
        if !whole {
            part += 1;
        }
        if let Some(retries) = &mut retries {
            if whole {
                retries.after_read(page * PAGE, retry_at);
            } else {
                retries.after_read_part(page * PAGE, retry_at);
            }
        }
        let (lo, hi) = ((page * PAGE).max(s), ((page + 1) * PAGE).min(e));
        let mut flushed = 0u64;
        batch_reads(asked, s, st, lo, hi, batch, batch_asked, &mut |b, ba| {
            flushed += flush(b, ba);
        });
        mirrored += flushed;
    }
    mirrored += flush(batch, batch_asked);
    drop(all);
    for (cell, n) in TOLD
        .iter()
        .zip([part, read, for_pending, began.elapsed().as_micros() as u64])
    {
        cell.fetch_add(n, Relaxed);
    }
    (pages.len() as u64, looked, mirrored)
}

/// At the start of a pass: when the switch turned on since the last pass, forgets every
/// heap's pending slots, so all start pending ([`heap`]).
pub(super) fn begin() {
    static WAS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let now = on();
    if now && !WAS.swap(true, Relaxed) {
        if let Some(all) = PENDING.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            all.clear();
        }
    } else if !now {
        WAS.store(false, Relaxed);
    }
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
    let [part, read, pending, us] = TOLD.each_ref().map(|n| n.swap(0, Relaxed) as f64 / frames);
    tracing::info!(
        "heap-sync pass by 4 KiB pages per frame (VICTORY_HEAP_SYNC_4K=1): {part:.1} pages looked at in part, \
         {:.2} MB read, {pending:.0} slots looked at for being pending, {:.2} ms",
        read / 1e6,
        us / 1000.0
    );
}

#[cfg(test)]
#[path = "sync_4k_tests.rs"]
mod tests;
