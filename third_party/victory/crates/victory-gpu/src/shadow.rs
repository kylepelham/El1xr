//! Host copies of title buffers (decision 0007, step 3 and "Copies of title
//! memory"). Title buffers are title memory, which the host GPU cannot
//! read, so a buffer a draw uses gets a persistent host buffer of its size
//! on first use (system memory shaders may also write), and the ranges each
//! submission reads (vertex, index and constant data, buffer views) are
//! brought up to date from title memory before it runs: the 64 KiB pages
//! the title wrote since they were last copied ([`crate::watch`]: write
//! watching, or read-only guards on physical-page views), all of it where
//! neither works. A title GPU address inside the buffer is the same offset
//! in its copy. Ranges shaders write go back to title memory after the
//! submission ([`Shadow::gpu_writes`]).
//!
//! shortcut: only the ranges draws are known to read are brought up to
//! date (vertex and index buffer views, constant buffers in tables, root
//! descriptors, buffer views in tables); buffers read through directly
//! indexed heaps keep what their first use copied.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use crate::host::{HostList, host};
use crate::watch::PAGE;

#[path = "lazy.rs"]
pub(crate) mod lazy;
#[path = "shadow_build.rs"]
mod build;
mod builder_windows;
/// (cpuhot, #469) `VICTORY_STREAM_COPY=1`: snapshots copied with streaming stores.
pub(crate) mod stream_copy;
/// (cpuhot, #469) `VICTORY_LAND_RUNS=1`: the copy-back opens title memory once per run of pieces.
pub(crate) mod land_runs;
pub(crate) mod window_census;
mod placement;
#[path = "shadow_pending.rs"]
mod pending;
#[path = "shadow_plan_split.rs"]
pub(crate) mod plan_split;
#[path = "shadow_plan_snapshot.rs"]
pub(crate) mod plan_snapshot;
#[path = "shadow_copied_shared.rs"]
pub(crate) mod copied_shared;
#[path = "shadow_fast.rs"]
pub(crate) mod fast;
#[path = "shadow_pending_shared.rs"]
pub(crate) mod pending_shared;
#[path = "shadow_clean_lockfree.rs"]
pub(crate) mod clean_lockfree;
#[path = "shadow_partial_clean.rs"]
pub(crate) mod partial_clean;
#[path = "shadow_refresh_stamp.rs"]
pub(crate) mod refresh_stamp;
#[path = "shadow_merge_due.rs"]
pub(crate) mod merge_due;
#[path = "shadow_wide_wake.rs"]
pub(crate) mod wide_wake;
#[path = "shadow_wide_own.rs"]
mod wide_own;
#[path = "shadow_warm.rs"]
pub(crate) mod warm;
#[path = "shadow_run_lean.rs"]
pub(crate) mod run_lean;
/// (faultcut, #435) `VICTORY_LOOKUP_SPAN=1`: big parent buffers found past 64 buffers inside them.
#[path = "shadow_lookup_span.rs"]
mod lookup_span;
/// (faultcut, #435) `VICTORY_REFRESH_GAPS=1`: one asking over the gaps between pending shader writes.
#[path = "shadow_refresh_gaps.rs"]
pub(crate) mod refresh_gaps;
/// (watchcut, #448) `VICTORY_RELAY_BACK_PAGES=1`: the relay's copy-back writes only the pages it changed.
#[path = "shadow_relay_pages.rs"]
pub(crate) mod relay_pages;
/// (watchcut, #448) `VICTORY_RELAY_SENT_INDEX=1`: the relay finds `sent` entries by binary search.
#[path = "shadow_sent_index.rs"]
pub(crate) mod sent_index;
pub use lazy::LazyAccessHold;
pub(crate) use lazy::{
    LAZY_ARMED_COUNT, LAZY_EAGER, LAZY_RESYNC, LazyRemapGuard, has_lazy_mapped_view_pages,
    is_lazy_held, is_lazy_mapped_view_page, lazy_begin_remapping_barrier, lazy_copyback,
    lazy_deferred_pages_in_range, lazy_flush_and_hold, lazy_flush_other_shadows, lazy_flush_range,
    lazy_hold_access, lazy_line, lazy_on_fault, lazy_other_deferred_pages, lazy_pin_range,
    lazy_range_may_have_armed_bytes, lazy_read_bypass, lazy_record_protect_ns, lazy_release_range,
    lazy_release_written_range, lazy_submit_gpu_guard, take_lazy_interval,
};
#[cfg(test)]
use lazy::{
    LAZY_STATS, LAZY_TABLE, LazyTestGuard, TRY_DEFER_POST_TRANSITION_HOOK, lazy_telemetry_snapshot,
    protect_private_run_noaccess, rollback_noaccess_pages_coalesced,
};
#[cfg(test)]
fn note_carded(shadow: &Arc<Shadow>) {
    let weak = Arc::downgrade(shadow);
    if let Some(c) = &shadow.card {
        let _ = c.me.set(weak.clone());
    }
    CARDED.lock().unwrap_or_else(|e| e.into_inner()).push(weak);
}

/// Inline-first buffer for coalesced dirty page runs produced by
/// [`CopiedPages::plan_stale`]: avoids heap allocation for up to 8 runs per
/// refresh (the overwhelming majority of refreshes).
struct SmallRuns {
    inline: [(usize, usize); 8],
    inline_len: usize,
    spill: Vec<(usize, usize)>,
}

impl SmallRuns {
    fn new() -> Self {
        Self {
            inline: [(0, 0); 8],
            inline_len: 0,
            spill: Vec::new(),
        }
    }

    fn push(&mut self, from: usize, to: usize) {
        if let Some(last) = self.spill.last_mut() {
            if last.1 == from {
                last.1 = to;
                return;
            }
        } else if self.inline_len > 0 && self.inline[self.inline_len - 1].1 == from {
            self.inline[self.inline_len - 1].1 = to;
            return;
        }
        if self.inline_len < self.inline.len() {
            self.inline[self.inline_len] = (from, to);
            self.inline_len += 1;
        } else {
            self.spill.push((from, to));
        }
    }

    fn iter(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.inline[..self.inline_len]
            .iter()
            .copied()
            .chain(self.spill.iter().copied())
    }
}

/// Inserts a disjoint byte span `(lo, hi, stamp)` into `spans` (kept sorted
/// and non-overlapping), merging with an adjacent span that shares `stamp`.
fn insert_partial_span(spans: &mut Vec<(u32, u32, u64)>, lo: u32, hi: u32, stamp: u64) {
    if lo >= hi {
        return;
    }
    let pos = spans.partition_point(|&(a, _, _)| a < lo);
    spans.insert(pos, (lo, hi, stamp));
    if pos + 1 < spans.len()
        && spans[pos].1 == spans[pos + 1].0
        && spans[pos].2 == spans[pos + 1].2
    {
        spans[pos].1 = spans[pos + 1].1;
        spans.remove(pos + 1);
    }
    if pos > 0 && spans[pos - 1].1 == spans[pos].0 && spans[pos - 1].2 == spans[pos].2 {
        spans[pos - 1].1 = spans[pos].1;
        spans.remove(pos);
    }
}

/// Prunes partial spans invalidated by `write` (`stamp < write`) and returns
/// the sorted gaps inside `[req_lo, req_hi)` not covered by remaining spans.
fn stale_gaps_in_page(
    spans: &mut Vec<(u32, u32, u64)>,
    write: u64,
    req_lo: u32,
    req_hi: u32,
) -> Vec<(u32, u32)> {
    spans.retain(|&(_, _, stamp)| write <= stamp);
    let mut gaps = Vec::new();
    let mut cursor = req_lo;
    for &(a, b, _) in spans.iter() {
        if b <= cursor {
            continue;
        }
        if a >= req_hi {
            break;
        }
        if a > cursor {
            gaps.push((cursor, a));
        }
        cursor = cursor.max(b);
        if cursor >= req_hi {
            break;
        }
    }
    if cursor < req_hi {
        gaps.push((cursor, req_hi));
    }
    gaps
}

/// Per-page last copied write-watch sequence, paired with a 64-page-per-word
/// bitmask of uncopied pages so partially-initialized buffers and windows
/// still hit the O(1)/O(|written|) fast path on initialized subranges and skip
/// initialized regions 64 pages at a time when uncopied pages exist.
struct CopiedPages {
    at: Vec<u64>,
    /// Bit `i` (word `i / 64`, bit `i % 64`) is 1 iff `at[i] == 0`.
    /// Unused high bits in the final word are always 0.
    uncopied_bits: Vec<u64>,
    uncopied: usize,
    /// Per page index (`page - base`) that has only been copied in part:
    /// sorted, non-overlapping byte spans `(lo, hi, stamp)` within the 64 KiB
    /// page that are current as of `stamp`.
    partial: std::collections::HashMap<usize, Vec<(u32, u32, u64)>>,
    /// First 64 KiB page of the shadow (`start / PAGE`), for chunk indexing.
    base: usize,
    /// With `VICTORY_COLD_SKIP`: per 2 MiB chunk, the journal's mark when a
    /// walk last left every page of it fresh (`crate::cold_skip::Chunks`);
    /// empty until the first cold-skip walk.
    verified: Vec<u64>,
    /// Optional lock-free mirror of `at` attached by `CopiedLock::new`
    /// (`VICTORY_CLEAN_LOCKFREE=1`). Updated on every `set` with `Release`.
    atomic_at: Option<Arc<[AtomicU64]>>,
}

impl CopiedPages {
    #[cfg(test)]
    fn new(pages: usize) -> Self {
        Self::with_base(pages, 0)
    }

    fn with_base(pages: usize, base: usize) -> Self {
        let words = pages.div_ceil(64);
        let mut uncopied_bits = vec![u64::MAX; words];
        let rem = pages % 64;
        if rem != 0 {
            uncopied_bits[words - 1] = (1u64 << rem) - 1;
        }
        Self {
            at: vec![0; pages],
            uncopied_bits,
            uncopied: pages,
            partial: std::collections::HashMap::new(),
            base,
            verified: Vec::new(),
            atomic_at: None,
        }
    }

    fn get(&self, index: usize) -> Option<u64> {
        self.at.get(index).copied()
    }

    fn forget_page(&mut self, page: usize) {
        if !self.verified.is_empty() {
            crate::cold_skip::forget(&mut self.verified, self.base, page);
        }
    }

    fn set(&mut self, index: usize, now: u64) {
        if let Some(slot) = self.at.get_mut(index) {
            let old = *slot;
            if old == 0 && now != 0 {
                self.uncopied -= 1;
                self.uncopied_bits[index / 64] &= !(1u64 << (index % 64));
            } else if old != 0 && now == 0 {
                self.uncopied += 1;
                self.uncopied_bits[index / 64] |= 1u64 << (index % 64);
            }
            *slot = now;
            if let Some(mirror) = &self.atomic_at {
                mirror[index].store(now, Ordering::Release);
            }
            self.partial.remove(&index);
            if !self.verified.is_empty() && (now == 0 || now < old) {
                crate::cold_skip::forget(&mut self.verified, self.base, self.base + index);
            }
        }
    }

    fn advance_partial(&mut self, index: usize, before: u64, now: u64) {
        if let Some(spans) = self.partial.get_mut(&index) {
            for (_, _, stamp) in spans.iter_mut() {
                if *stamp >= before {
                    *stamp = (*stamp).max(now);
                }
            }
        }
    }

    fn stale_gaps(&mut self, idx: usize, write: u64, r_lo: u32, r_hi: u32) -> Vec<(u32, u32)> {
        match self.partial.get_mut(&idx) {
            Some(spans) => {
                let g = stale_gaps_in_page(spans, write, r_lo, r_hi);
                if spans.is_empty() {
                    self.partial.remove(&idx);
                }
                g
            }
            None => vec![(r_lo, r_hi)],
        }
    }

    fn all_uncopied(&self) -> bool {
        self.uncopied == self.at.len() && self.partial.is_empty()
    }

    #[cfg(test)]
    fn all_copied(&self) -> bool {
        self.uncopied == 0
    }

    #[cfg(feature = "diagnostics")]
    fn copied_count(&self) -> usize {
        self.at.len() - self.uncopied
    }

    /// Whether every page index in `lo..=hi` has been copied whole at least once.
    fn range_all_copied(&self, lo: usize, hi: usize) -> bool {
        if self.uncopied == 0 {
            return true;
        }
        let first_w = lo / 64;
        let last_w = hi / 64;
        let lo_mask = u64::MAX << (lo % 64);
        let hi_mask = u64::MAX >> (63 - (hi % 64));
        if first_w == last_w {
            return (self.uncopied_bits[first_w] & lo_mask & hi_mask) == 0;
        }
        if (self.uncopied_bits[first_w] & lo_mask) != 0 {
            return false;
        }
        for &word in &self.uncopied_bits[first_w + 1..last_w] {
            if word != 0 {
                return false;
            }
        }
        (self.uncopied_bits[last_w] & hi_mask) == 0
    }

    /// Lowest page index `>= from_idx` and `<= hi` that has never been copied whole.
    fn next_uncopied(&self, from_idx: usize, hi: usize) -> Option<usize> {
        if from_idx > hi || self.uncopied == 0 {
            return None;
        }
        let mut w = from_idx / 64;
        let last_w = hi / 64;
        let mut word = self.uncopied_bits[w] & (u64::MAX << (from_idx % 64));
        loop {
            if w == last_w {
                word &= u64::MAX >> (63 - (hi % 64));
            }
            if word != 0 {
                return Some(w * 64 + word.trailing_zeros() as usize);
            }
            if w == last_w {
                return None;
            }
            w += 1;
            word = self.uncopied_bits[w];
        }
    }

    /// Plans the coalesced byte ranges `[run_from, run_to)` inside `[from, to)`
    /// that must be copied from title memory, updating whole-page copied
    /// timestamps to `now`. Runs purely on metadata so callers can release the
    /// `copied` mutex before invoking memory copies.
    #[allow(clippy::too_many_arguments)]
    fn plan_stale(
        &mut self,
        base: usize,
        start: usize,
        end: usize,
        from: usize,
        to: usize,
        now: u64,
        written: &[(usize, u64)],
    ) -> SmallRuns {
        self.plan_stale_filtered(base, start, end, from, to, now, written, |_| false)
    }

    /// Like [`Self::plan_stale`], skipping page indices for which `skip_idx`
    /// returns `true` (used by lazy GPU-resident write-back so `DEFERRED`
    /// pages are neither copied from title memory nor coalesced across).
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_arguments)]
    fn plan_page(
        &mut self,
        runs: &mut SmallRuns,
        run: &mut Option<(usize, usize)>,
        base: usize,
        start: usize,
        end: usize,
        from: usize,
        to: usize,
        now: u64,
        page: usize,
        write: u64,
    ) {
        let idx = page - base;
        let page_base = page * PAGE;
        let page_lo = page_base.max(start);
        let page_hi = (page_base + PAGE).min(end);
        let req_lo = page_lo.max(from);
        let req_hi = page_hi.min(to);
        let r_lo = (req_lo - page_base) as u32;
        let r_hi = (req_hi - page_base) as u32;
        let full_page = req_lo == page_lo && req_hi == page_hi;

        let gaps = if self.partial.is_empty() {
            vec![(r_lo, r_hi)]
        } else {
            self.stale_gaps(idx, write, r_lo, r_hi)
        };
        if gaps.is_empty() {
            if let Some((run_start, run_end)) = run.take() {
                runs.push((run_start * PAGE).max(from), (run_end * PAGE).min(to));
            }
            if full_page {
                self.set(idx, now);
            }
            return;
        }
        if full_page {
            self.set(idx, now);
        }
        if gaps.len() == 1 && gaps[0] == (r_lo, r_hi) {
            match *run {
                Some((_, run_end)) if page < run_end => {}
                Some((run_start, run_end)) if page == run_end => {
                    *run = Some((run_start, page + 1));
                }
                Some((run_start, run_end)) => {
                    runs.push((run_start * PAGE).max(from), (run_end * PAGE).min(to));
                    *run = Some((page, page + 1));
                }
                None => *run = Some((page, page + 1)),
            }
        } else {
            if let Some((run_start, run_end)) = run.take() {
                runs.push((run_start * PAGE).max(from), (run_end * PAGE).min(to));
            }
            for &(g_lo, g_hi) in &gaps {
                runs.push(page_base + g_lo as usize, page_base + g_hi as usize);
            }
        }
        if !full_page {
            let spans = self.partial.entry(idx).or_default();
            for (g_lo, g_hi) in gaps {
                insert_partial_span(spans, g_lo, g_hi, now);
            }
        }
    }

    fn plan_stale_filtered(
        &mut self,
        base: usize,
        start: usize,
        end: usize,
        from: usize,
        to: usize,
        now: u64,
        written: &[(usize, u64)],
        skip_idx: impl Fn(usize) -> bool,
    ) -> SmallRuns {
        let mut runs = SmallRuns::new();
        let from = from.max(start);
        let to = to.min(end);
        if from >= to {
            return runs;
        }
        let first_page = from / PAGE;
        let last = (to - 1) / PAGE;
        let lo = first_page - base;
        let hi = last - base;

        let mut run: Option<(usize, usize)> = None;
        let w_start = if written.len() > 8 {
            written.partition_point(|&(p, _)| p < first_page)
        } else {
            0
        };

        // Fast path: every page in `[from, to)` has been initialized at least
        // once (even if other pages of the same buffer/window have not).
        if self.range_all_copied(lo, hi) {
            if written.is_empty() {
                return runs;
            }
            for &(page, write) in &written[w_start..] {
                if page < first_page {
                    continue;
                }
                if page > last {
                    break;
                }
                let idx = page - base;
                if skip_idx(idx) || write <= self.at[idx] {
                    continue;
                }
                self.plan_page(&mut runs, &mut run, base, start, end, from, to, now, page, write);
            }
            if let Some((run_start, run_end)) = run {
                runs.push((run_start * PAGE).max(from), (run_end * PAGE).min(to));
            }
            return runs;
        }

        // Sparse merge of uncopied pages (via 64-page bitmask) and dirty
        // `written` entries in `[first_page, last]`.
        let mut wi = w_start;
        while wi < written.len() && written[wi].0 < first_page {
            wi += 1;
        }
        let mut next_u = self.next_uncopied(lo, hi);
        loop {
            while wi < written.len() && written[wi].0 <= last {
                let (wp, write) = written[wi];
                let idx = wp - base;
                if self.at[idx] == 0 || write > self.at[idx] {
                    break;
                }
                wi += 1;
            }
            let next_w =
                (wi < written.len() && written[wi].0 <= last).then(|| written[wi].0 - base);
            let (idx, write) = match (next_u, next_w) {
                (Some(u), Some(w)) if u < w => {
                    next_u = self.next_uncopied(u + 1, hi);
                    (u, 0)
                }
                (Some(u), Some(w)) if w < u => {
                    let wr = written[wi].1;
                    wi += 1;
                    (w, wr)
                }
                (Some(u), Some(_)) => {
                    let wr = written[wi].1;
                    next_u = self.next_uncopied(u + 1, hi);
                    wi += 1;
                    (u, wr)
                }
                (Some(u), None) => {
                    next_u = self.next_uncopied(u + 1, hi);
                    (u, 0)
                }
                (None, Some(w)) => {
                    let wr = written[wi].1;
                    wi += 1;
                    (w, wr)
                }
                (None, None) => break,
            };
            if skip_idx(idx) {
                continue;
            }
            let page = base + idx;
            self.plan_page(&mut runs, &mut run, base, start, end, from, to, now, page, write);
        }
        if let Some((run_start, run_end)) = run {
            runs.push((run_start * PAGE).max(from), (run_end * PAGE).min(to));
        }
        runs
    }

    /// [`Self::plan_stale_filtered`] with `VICTORY_COLD_SKIP` (`crate::cold_skip`):
    /// `marks` are the 2 MiB chunk marks read before `written`. Chunks with no
    /// write note since a walk left every page of them fresh are passed over.
    #[allow(clippy::too_many_arguments)]
    fn plan_stale_cold(
        &mut self,
        base: usize,
        start: usize,
        end: usize,
        from: usize,
        to: usize,
        now: u64,
        written: &[(usize, u64)],
        marks: &[(usize, u64)],
        skip_idx: impl Fn(usize) -> bool,
    ) -> SmallRuns {
        let mut runs = SmallRuns::new();
        let from = from.max(start);
        let to = to.min(end);
        if from >= to {
            return runs;
        }
        let first_page = from / PAGE;
        let last = (to - 1) / PAGE;
        let pages = base..base + self.at.len();
        let mut verified = std::mem::take(&mut self.verified);
        let mut chunks = crate::cold_skip::Chunks::new(&mut verified, pages, marks);
        let mut wi = if written.len() > 8 {
            written.partition_point(|&(p, _)| p < first_page)
        } else {
            0
        };
        let mut run: Option<(usize, usize)> = None;
        let (mut walked, mut passed) = (0u64, 0u64);
        for span in crate::cold_skip::spans(first_page, last) {
            if chunks.unchanged(&span) {
                if let Some((run_start, run_end)) = run.take() {
                    runs.push((run_start * PAGE).max(from), (run_end * PAGE).min(to));
                }
                passed += span.len() as u64;
                continue;
            }
            walked += span.len() as u64;
            let mut all_fresh = true;
            for page in span.clone() {
                while wi < written.len() && written[wi].0 < page {
                    wi += 1;
                }
                let write = if wi < written.len() && written[wi].0 == page {
                    let w = written[wi].1;
                    wi += 1;
                    w
                } else {
                    0
                };
                let idx = page - base;
                if skip_idx(idx) {
                    if let Some((run_start, run_end)) = run.take() {
                        runs.push((run_start * PAGE).max(from), (run_end * PAGE).min(to));
                    }
                    all_fresh = false;
                    continue;
                }
                let taken = self.at[idx];
                if taken == 0 || write > taken {
                    self.plan_page(
                        &mut runs, &mut run, base, start, end, from, to, now, page, write,
                    );
                } else if let Some((run_start, run_end)) = run.take() {
                    runs.push((run_start * PAGE).max(from), (run_end * PAGE).min(to));
                }
                all_fresh &= crate::cold_skip::fresh(self.at[idx], write);
            }
            chunks.walked(&span, all_fresh);
        }
        if let Some((run_start, run_end)) = run {
            runs.push((run_start * PAGE).max(from), (run_end * PAGE).min(to));
        }
        self.verified = verified;
        crate::cold_skip::count(walked, passed);
        runs
    }

    /// Sub-page planner (`VICTORY_WATCH_4K=1` or `VICTORY_DIRTY_4K=1|alt`) with
    /// per-span partial-page stamps and lazy-deferred page skipping.
    #[allow(clippy::too_many_arguments)]
    fn plan_stale_subpages(
        &mut self,
        base: usize,
        start: usize,
        end: usize,
        from: usize,
        to: usize,
        now: u64,
        written: &[(usize, u64)],
        subs: &[(usize, u64, u64, u16)],
        mut page_mask: impl FnMut(usize, u64, Option<(u64, u16)>) -> Option<u16>,
        skip_idx: impl Fn(usize) -> bool,
    ) -> Vec<(usize, usize)> {
        const KERNEL_PAGE: usize = 4096;
        let from = from.max(start);
        let to = to.min(end);
        if from >= to {
            return Vec::new();
        }
        let mut writes = written.iter().peekable();
        let mut subs = subs.iter().peekable();
        let (mut run, mut bytes_runs) = (None::<(usize, usize)>, Vec::new());
        let last = (to - 1) / PAGE;
        for page in from / PAGE..=last {
            let write = match writes.peek() {
                Some(&&(p, w)) if p == page => {
                    writes.next();
                    w
                }
                _ => 0,
            };
            while subs.peek().is_some_and(|s| s.0 < page) {
                subs.next();
            }
            let sub = subs
                .peek()
                .filter(|s| s.0 == page && s.1 == write && write != 0)
                .map(|s| (s.2, s.3));
            let idx = page - base;
            if skip_idx(idx) {
                continue;
            }
            let prev = self.get(idx).unwrap_or(0);
            if prev == 0 || write > prev {
                let page_base = page * PAGE;
                let page_lo = page_base.max(start);
                let page_hi = (page_base + PAGE).min(end);
                let req_lo = page_lo.max(from);
                let req_hi = page_hi.min(to);
                let r_lo = (req_lo - page_base) as u32;
                let r_hi = (req_hi - page_base) as u32;
                let full_page = req_lo == page_lo && req_hi == page_hi;

                let gaps = if self.partial.is_empty() {
                    vec![(r_lo, r_hi)]
                } else {
                    self.stale_gaps(idx, write, r_lo, r_hi)
                };
                if gaps.is_empty() {
                    bytes_runs.extend(run.take());
                    if full_page {
                        self.set(idx, now);
                    }
                    continue;
                }
                let mask = page_mask(page, prev, sub);
                if full_page {
                    self.set(idx, now);
                }
                if let Some(bits) = mask {
                    bytes_runs.extend(run.take());
                    let mut k = 0;
                    while k < PAGE / KERNEL_PAGE {
                        if bits & (1 << k) == 0 {
                            k += 1;
                            continue;
                        }
                        let a = k;
                        while k < PAGE / KERNEL_PAGE && bits & (1 << k) != 0 {
                            k += 1;
                        }
                        let sub_lo = (a * KERNEL_PAGE) as u32;
                        let sub_hi = (k * KERNEL_PAGE) as u32;
                        for &(g_lo, g_hi) in &gaps {
                            let lo = g_lo.max(sub_lo);
                            let hi = g_hi.min(sub_hi);
                            if lo < hi {
                                bytes_runs.push((page_base + lo as usize, page_base + hi as usize));
                                if !full_page {
                                    insert_partial_span(
                                        self.partial.entry(idx).or_default(),
                                        lo,
                                        hi,
                                        now,
                                    );
                                }
                            }
                        }
                    }
                } else {
                    if gaps.len() == 1 && gaps[0] == (r_lo, r_hi) {
                        extend_runs(&mut run, &mut bytes_runs, page, u16::MAX);
                    } else {
                        bytes_runs.extend(run.take());
                        for &(g_lo, g_hi) in &gaps {
                            bytes_runs.push((page_base + g_lo as usize, page_base + g_hi as usize));
                        }
                    }
                    if !full_page {
                        let spans = self.partial.entry(idx).or_default();
                        for (g_lo, g_hi) in gaps {
                            insert_partial_span(spans, g_lo, g_hi, now);
                        }
                    }
                }
            } else {
                bytes_runs.extend(run.take());
            }
        }
        bytes_runs.extend(run);
        bytes_runs
            .into_iter()
            .filter_map(|(a, b)| {
                let (a, b) = (a.max(from), b.min(to));
                (a < b).then_some((a, b))
            })
            .collect()
    }
}

/// A title buffer's host copy.
pub(crate) struct Shadow {
    pub(crate) buffer: ID3D12Resource,
    data: *mut u8,
    gpu: u64,
    /// Where the title buffer starts and how long it is.
    start: u64,
    len: u64,
    /// Per page of title memory from `start`'s on: the write-watch asking
    /// after which it was last copied (0: never), paired with an uncopied bitmask.
    copied: copied_shared::CopiedLock,
    /// Whether the memory is write-watched: unknown, yes, no.
    watched: AtomicU8,
    /// Ranges shaders of a submission not yet copied back may be writing:
    /// title memory there is older than the copy.
    pending: pending_shared::PendingLock,
    /// Lock-free mirror of `!pending.is_empty()` so read-only buffers and
    /// windows skip acquiring `pending` on every refresh and flight check.
    has_pending: AtomicBool,
    /// With `VICTORY_REFRESH_STAMP`: the last range refreshed whole and when
    /// ([`refresh_stamp`]).
    stamp: refresh_stamp::Stamp,
    /// With [`relay`]: how many submissions not yet copied back declared
    /// each range of `pending` ([`Flights`]). Locked inside `pending`'s
    /// lock.
    flights: Mutex<Flights>,
    /// The copy's bytes before the submission ran, for the ranges its
    /// shaders write (`pending`), each at its offset in the copy: what the
    /// GPU wrote differs. Room for the whole copy; only those ranges' bytes
    /// are set (and read).
    before: Mutex<Option<Vec<u8>>>,
    /// With snapshots kept ([`keeps`]): which 64 KiB pieces of the snapshot
    /// hold the copy's bytes as they are now, and whether the snapshot is
    /// counted in [`KEPT_BYTES`].
    kept: Mutex<(Vec<bool>, bool)>,
    /// When the copy was last asked for (`crate::host::moment`): a window
    /// outside buffers nothing asked for in a while, and nothing holds, is
    /// let go ([`let_go_idle`]).
    used: AtomicU64,
    /// The lowest and highest title address asked for in the copy (a
    /// window is 4 MiB whatever was asked: measured for the memory line).
    asked: [AtomicU64; 2],
    /// Asks for the copy that gave no length (root views: they read from
    /// their address to the copy's end, whatever lies there).
    unsized_asks: AtomicU64,
    /// A number no other copy has had. Its address is no name for a copy:
    /// one let go and another made may share it.
    id: u64,
    /// With [`cards`], for a big title buffer: `buffer` is in the card's
    /// own memory, and this is the rest of the copy.
    card: Option<Card>,
    /// A window of title memory outside buffers, not a title buffer's copy.
    window: bool,
    /// Whether a shader write to this transient or rebar window was logged.
    written_said: std::sync::atomic::AtomicBool,
    /// Whether a list's shaders were said to write the copy (`gpu_writes`), ever:
    /// `crate::port_cbv::written_level`.
    shaders_wrote: AtomicBool,
    /// (Neptune) `VICTORY_WINDOW_REBAR=1`: a window whose one copy is `buffer`, in a GPU upload heap
    /// (card memory the CPU maps write-combined) that `data` maps. No CPU twin, no card twin, no
    /// card: refreshes write the title's pages into it and shaders read it. The CPU must never
    /// read `data`.
    rebar: bool,
    /// With `crate::inplace`: not a copy at all. `buffer` is placed in a
    /// heap opened on the title memory itself, so shaders read and write
    /// the title's own bytes and nothing is copied either way. The heap,
    /// and the bytes from the buffer's first byte to `start` (the heap
    /// begins on a 64 KiB line; a title buffer need not).
    place: Option<(windows::Win32::Graphics::Direct3D12::ID3D12Heap, u64)>,
    /// Per-64 KiB page state for opt-in lazy GPU-resident write-back
    /// (`VICTORY_LAZY_COPYBACK=1`). Zero overhead when unused.
    lazy_state: Vec<AtomicU8>,
    /// Number of pages currently in `LAZY_DEFERRED` or `LAZY_FLUSHING`.
    deferred_count: AtomicUsize,
    /// Number of pages currently in `LAZY_RESYNC` (flushed to title memory on
    /// demand via VEH; CPU staging/snapshot needs resync on next update).
    resync_count: AtomicUsize,
    /// Highest `Host::fence` value signalled after a GPU submission that
    /// declared shader writes on this shadow (for lock-free cross-queue sync).
    last_write_fence: AtomicU64,
    /// (`crate::memory`) Copy number in the title-memory directory (0: none; 1..=cap).
    /// Bit 31 set once marked for per-list refresh (constant buffers / raw-address copies).
    pub(crate) memory_copy: std::sync::atomic::AtomicU32,
    #[cfg(test)]
    lazy_opted_in: bool,
}

/// What a copy in the card's memory ([`cards`]) has beside the buffer
/// shaders see.
struct Card {
    /// The CPU's side, in the PC's memory: what `data` maps. Title memory
    /// is copied into it as into any copy, and what changed in it goes to
    /// the card's side before the next submission.
    /// `None` for a transient window ([`window_upload`]): no CPU side, `chunks` instead.
    staging: Option<ID3D12Resource>,
    /// (Neptune) Transient window: the pages the title changed, each in a chunk of pooled
    /// upload memory (`crate::windowup`), in the order they were copied, until [`card_dirty`]
    /// takes them for the send.
    chunks: Mutex<Vec<(usize, usize, crate::windowup::Chunk)>>,
    /// (Neptune) Whether `dirty` took a range since [`card_dirty`] last looked.
    flagged: std::sync::atomic::AtomicBool,
    /// Weak self-reference for O(dirty) [`CARD_CHANGED`] queueing.
    me: std::sync::OnceLock<std::sync::Weak<Shadow>>,
    /// The card side's bytes as they were when the submission's shaders
    /// started, in the card's memory too: made when shader writes are
    /// first declared for the copy, and compared with the card's side, on
    /// the card, after each submission that declares some.
    before: Mutex<Option<ID3D12Resource>>,
    /// Offsets of the copy whose bytes changed on the CPU's side and have
    /// not gone to the card's side yet.
    dirty: Mutex<Vec<(usize, usize)>>,
    /// Lock-free mirror of `!dirty.is_empty()` updated strictly under `dirty`.
    has_dirty: AtomicBool,
    /// With [`relay`]: the offsets that went from `dirty` to the card's
    /// side, each with the number of the send that took it
    /// ([`card_dirty`]), kept until a fetch sent after it has been merged.
    /// Locked inside `dirty`'s lock.
    sent: Mutex<Vec<(usize, usize, u64)>>,
    /// Lock-free mirror of `!sent.is_empty()` updated strictly under `sent`.
    has_sent: AtomicBool,
    /// (`VICTORY_RELAY_SENT_INDEX`) `sent` sorted by offset, its longest entry's length plus one;
    /// 0: not sorted. Changed strictly under `sent`.
    sent_reach: std::sync::atomic::AtomicUsize,
    /// Sharded CPU-side lock for `self.data` (64 KiB stripes), replacing a
    /// single per-`Shadow` mutex so parallel `card_merge_relay` workers and
    /// `merge_under_writes` on disjoint regions of the same large buffer do not
    /// serialize on one lock.
    side: [Mutex<()>; 64],
    /// The buffers' bytes (the title buffer's, rounded up to 64 KiB).
    size: u64,
}

const SIDE_SHARDS: usize = 64;
const SIDE_SHIFT: usize = 16;

/// Lock guard over the 64 KiB stripes of `Card::side` covering `[at, at + len)`.
/// Always locks shard indices in strictly ascending order (`0..64`), so it is
/// deadlock-free regardless of overlap.
struct SideGuard<'a> {
    _first: Option<std::sync::MutexGuard<'a, ()>>,
    _second: Option<std::sync::MutexGuard<'a, ()>>,
    _many: Vec<std::sync::MutexGuard<'a, ()>>,
}

impl Card {
    fn lock_side(&self, at: usize, len: usize) -> SideGuard<'_> {
        if len == 0 {
            return SideGuard {
                _first: None,
                _second: None,
                _many: Vec::new(),
            };
        }
        let lo = at >> SIDE_SHIFT;
        let hi = (at + len - 1) >> SIDE_SHIFT;
        if lo == hi {
            return SideGuard {
                _first: Some(
                    self.side[lo & (SIDE_SHARDS - 1)]
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()),
                ),
                _second: None,
                _many: Vec::new(),
            };
        }
        if hi == lo + 1 {
            let a = lo & (SIDE_SHARDS - 1);
            let b = hi & (SIDE_SHARDS - 1);
            let (first, second) = if a < b { (a, b) } else { (b, a) };
            return SideGuard {
                _first: Some(self.side[first].lock().unwrap_or_else(|e| e.into_inner())),
                _second: Some(self.side[second].lock().unwrap_or_else(|e| e.into_inner())),
                _many: Vec::new(),
            };
        }
        let mut mask = 0u64;
        for blk in lo..=hi {
            mask |= 1u64 << (blk & (SIDE_SHARDS - 1));
            if mask == u64::MAX {
                break;
            }
        }
        let mut many = Vec::with_capacity(mask.count_ones() as usize);
        for idx in 0..SIDE_SHARDS {
            if mask & (1u64 << idx) != 0 {
                many.push(self.side[idx].lock().unwrap_or_else(|e| e.into_inner()));
            }
        }
        SideGuard {
            _first: None,
            _second: None,
            _many: many,
        }
    }
}

/// Whether the host copies of big title buffers are in the card's own
/// memory (on by default since run 75 showed it holds: the BVH skinning
/// list went from 50.5 to 4.5 ms on the card; `VICTORY_CARD_BUFFERS=0`
/// keeps every copy in the PC's memory, as before. Read when a copy is
/// made, so it takes a fresh start).
///
/// Every host copy was a buffer in the PC's memory that the card reads
/// and writes over the bus, so that our code can fill it and compare it.
/// The title's shaders read almost all their buffer data from a few big
/// title buffers (in the gameplay frame of run 69, 190-330 MB of distinct
/// ranges of the 174 MB heap per list against 0-13 MB elsewhere), and a
/// skinning dispatch of ONE group of 32 threads took 1.8 ms on the card
/// (run 70): the time of some 170 loads one after the other, not of the
/// arithmetic.
///
/// With the switch, a title buffer of [`card_limits`]' size or more has two
/// sides. Shaders see `Shadow::buffer`, in the card's memory. The CPU's
/// side (`Card::staging`, what `Shadow::data` maps) takes title memory as
/// before, and the ranges that changed in it are copied to the card's side
/// before each submission (`Host::card_before`). What shaders wrote is
/// found on the card: after the submission's lists a compute pass of ours
/// compares each declared range, by 64 KiB piece, with the card side's
/// bytes from before (`Card::before`), and only the pieces that differ are
/// fetched and merged into title memory, byte by byte as
/// [`Shadow::copy_back`] does (`Host::card_back`, [`Shadow::card_merge`]).
/// No snapshot is taken and nothing is compared on the CPU for such a copy.
///
/// What it assumes is what [`keeps`] assumes: shaders write a copy only in
/// ranges declared as written. A write outside them is seen by later
/// shaders, as before, and goes back to the title the next time a declared
/// range holds its piece (before: never).
pub(crate) fn cards() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_CARD_BUFFERS").is_none_or(|v| v != "0"))
}

/// The smallest title buffer whose copy goes to the card's memory, and the
/// most bytes of such copies (their "before" twins not counted: a copy
/// shaders write takes its size twice), both in bytes:
/// `VICTORY_CARD_BUFFERS_MIN_MB` (16) and `VICTORY_CARD_BUFFERS_MB` (512).
/// Run 69's gameplay has ten title buffers of 16 MiB or more, 494 MB, and
/// 1,650 MB of the card's budget free.
fn card_limits() -> (u64, u64) {
    static LIMITS: std::sync::OnceLock<(u64, u64)> = std::sync::OnceLock::new();
    *LIMITS.get_or_init(|| {
        let number = |name: &str| std::env::var(name).ok().and_then(|v| v.trim().parse::<u64>().ok());
        // From 1 MiB up and 1,024 MB in all by default (it was 16 and 512):
        // the shader writes of the smaller buffers are then found by the
        // card's hashes too, and with that the first room's walls were
        // drawn in every run.
        // (Neptune) `VICTORY_CARD_BUFFERS_MIN_KB` sets the least size below a megabyte (64 KiB at
        // the least, a piece of the card's compare): an experiment on whether the shader writes
        // of the small buffers, found on the CPU otherwise, are what the first room's walls miss.
        // `VICTORY_CARD_SIDE=1`: sizes no switch says by the card's budget.
        placement::buffer_limits(
            number("VICTORY_CARD_BUFFERS_MIN_KB"),
            number("VICTORY_CARD_BUFFERS_MIN_MB"),
            number("VICTORY_CARD_BUFFERS_MB"),
            placement::set(),
        )
    })
}

/// Bytes alive of copies' card sides, and of their "before" twins.
static CARD_BYTES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Whether the texture queue leaves room on the card for the card copies
/// of title buffers that are not made yet
/// (`VICTORY_CARD_ROOM_FOR_BUFFERS=1`; off by default).
///
/// The copies are made in one burst when the world loads (run 189: 94 of
/// its 95 within two seconds, right before the first world frame), and
/// [`card_for`] makes one only while the card is under eight tenths of its
/// budget. That held as long as the textures picked by index filled the
/// card after the burst. Since the texture queue keeps packed neighbours
/// (52b8060) it fills the card while the world loads: 85% and more at the
/// burst in runs 190 to 192, so one copy of 95 was made, the CPU looked
/// for shader writes in 600 to 720 MB a frame where it had been 30, and
/// the frame went from about 240 to 370-470 ms.
///
/// With the switch, the texture queue's rule (`resource::room`) counts the
/// part of [`card_limits`]' second number that no copy has taken yet as
/// used, and a copy may be made up to nine tenths of the budget: the room
/// it takes was kept for it. After the burst what is kept is what the
/// burst left of the limit (87 MB of 1,024 in run 189).
///
/// On by default from the build after run 199
/// (`VICTORY_CARD_ROOM_FOR_BUFFERS=0`: off, as before). Run 193 had it on and still made 31 copies of 95: the copies
/// and the world's render targets (+1,603 MB) arrive in the same first
/// world frame and raced for the 448 MB left under the line, and a copy
/// turned down is not asked for again (`lookup` asks once), while its room
/// went on being kept (616 MB to the end of the run). So now: the texture
/// queue also keeps room for the targets (`resource::targets_room_kept`),
/// a copy is made up to 97 hundredths of the budget (its room was kept),
/// and the room of a copy turned down is given up ([`CARD_REFUSED`]).
fn card_room_kept_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_CARD_ROOM_FOR_BUFFERS").is_none_or(|v| v != "0"))
}

/// Title buffers big enough for a copy in the card's memory that were
/// turned down for want of room, since the start, and their bytes: their
/// copies stay in the PC's memory for as long as the title keeps the
/// buffers, so no room is kept for them any more.
static CARD_REFUSED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Title buffers big enough for a copy in the card's memory turned down
/// because the copies made already hold the most [`card_limits`] allows,
/// since the start, and their bytes (counted only).
static CARD_CAPPED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The bytes of the card's memory the texture queue leaves free for card
/// copies of title buffers not made yet ([`card_room_kept_on`]): 0 with
/// the switch off or without card copies.
pub(crate) fn card_room_kept() -> u64 {
    if !card_room_kept_on() || !cards() {
        return 0;
    }
    // (`VICTORY_CARD_SIDE=1`: the windows' room too.)
    placement::kept_room(
        card_limits().1,
        CARD_BYTES[0].load(Ordering::Relaxed) + CARD_REFUSED[1].load(Ordering::Relaxed),
        placement::set().map(|_| (window_card_most(), WINDOW_CARD_BYTES.load(Ordering::Relaxed))),
    )
}

/// The copies in the card's memory.
static CARDED: Mutex<Vec<std::sync::Weak<Shadow>>> = Mutex::new(Vec::new());

/// Copies whose CPU side changed since the last [`card_dirty`] drain
/// (`VICTORY_CARD_CHANGED_LIST=0` falls back to scanning `CARDED`).
static CARD_CHANGED: Mutex<Vec<std::sync::Weak<Shadow>>> = Mutex::new(Vec::new());

fn card_changed_list() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_CARD_CHANGED_LIST").is_none_or(|v| v != "0"))
}

/// Since the last frame line: bytes copied to card sides and the ranges
/// they were; pieces compared on the card, pieces fetched and their
/// bytes; the waits for the card the fetches added and their microseconds.
pub(crate) static CARD_STATS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

/// [`CARD_STATS`], taken; then the copies in the card's memory, their
/// bytes and their "before" twins' bytes.
pub(crate) fn card_stats() -> [u64; 10] {
    let mut out = [0u64; 10];
    for (i, stat) in CARD_STATS.iter().enumerate() {
        out[i] = stat.swap(0, Ordering::Relaxed);
    }
    {
        let mut carded = CARDED.lock().unwrap_or_else(|e| e.into_inner());
        carded.retain(|w| w.strong_count() > 0);
        out[7] = carded.len() as u64;
    }
    out[8] = CARD_BYTES[0].load(Ordering::Relaxed) + WINDOW_CARD_BYTES.load(Ordering::Relaxed);
    out[9] = CARD_BYTES[1].load(Ordering::Relaxed);
    out
}

/// Bytes of the copies in the card's memory (buffers and windows) and of
/// their "before" twins, for the ram line.
pub(crate) fn card_copy_bytes() -> [u64; 2] {
    [
        CARD_BYTES[0].load(Ordering::Relaxed) + WINDOW_CARD_BYTES.load(Ordering::Relaxed),
        CARD_BYTES[1].load(Ordering::Relaxed),
    ]
}

/// The bytes of the hashes kept on the card for a copy of `size` bytes: 16
/// for each 64 KiB piece (a copy that does not start on a piece boundary
/// has one piece more).
pub(crate) fn card_hash_bytes(size: u64) -> u64 {
    (size / PIECE as u64 + 2) * 16
}

/// A buffer of `size` bytes in the card's memory for a title buffer's
/// copy, if the copy is to be there: [`cards`] is on, the size is within
/// [`card_limits`] and below 1 GiB (the compare counts in 32 bits), and the
/// host has what it takes (`Host::card_ready`).
fn card_for(size: u64) -> Option<ID3D12Resource> {
    if !cards() {
        return None;
    }
    let (least, most) = card_limits();
    if size < least || size >= 1 << 30 {
        return None;
    }
    let host = host()?;
    if !host.card_ready() {
        return None;
    }
    // Only while the card has room: with this copy on it, a fifth of the
    // budget the system gives us must still be free. Copies are made when
    // the world loads, before the textures fill the card; the texture
    // queue's own rule (`resource::room`: nine tenths of the budget) counts
    // them, so the card's use stays where it was and the textures' share
    // shrinks by the copies' bytes, at most `card_limits`' second number.
    // (With `card_room_kept_on` the texture queue kept this copy's room
    // free, and the copy may go up to the queue's own line.)
    let hundredths = if card_room_kept_on() { 97 } else { 80 };
    if let Some([budget, used, ..]) = host.video_memory()
        && used + size > budget / 100 * hundredths
    {
        // Said, with the numbers it was decided by: run 193 made 31 copies
        // of 95 and no line named the others. The first 64, then every
        // 32nd.
        let n = CARD_REFUSED[0].fetch_add(1, Ordering::Relaxed) + 1;
        let bytes = CARD_REFUSED[1].fetch_add(size, Ordering::Relaxed) + size;
        if n <= 64 || n.is_multiple_of(32) {
            tracing::info!(
                "no card copy for a title buffer of {} KiB: the card has {} MB in use of a budget of {} MB and a copy is made up to \
                 {} MB; the copies made hold {} MB of at most {} MB; {} buffers turned down so far ({} MB), frame {}",
                size >> 10,
                used >> 20,
                budget >> 20,
                (budget / 100 * hundredths) >> 20,
                CARD_BYTES[0].load(Ordering::Relaxed) >> 20,
                most >> 20,
                n,
                bytes >> 20,
                crate::frame::current()
            );
        }
        return None;
    }
    if CARD_BYTES[0].fetch_add(size, Ordering::Relaxed) + size > most {
        CARD_BYTES[0].fetch_sub(size, Ordering::Relaxed);
        let n = CARD_CAPPED[0].fetch_add(1, Ordering::Relaxed) + 1;
        let bytes = CARD_CAPPED[1].fetch_add(size, Ordering::Relaxed) + size;
        if n <= 16 || n.is_multiple_of(64) {
            tracing::info!(
                "no card copy for a title buffer of {} KiB: the copies made hold {} MB of at most {} MB                  (VICTORY_CARD_BUFFERS_MB); {} buffers turned down so far for it ({} MB), frame {}",
                size >> 10,
                CARD_BYTES[0].load(Ordering::Relaxed) >> 20,
                most >> 20,
                n,
                bytes >> 20,
                crate::frame::current()
            );
        }
        return None;
    }
    let buffer = host.uav_buffer(size);
    if buffer.is_none() {
        CARD_BYTES[0].fetch_sub(size, Ordering::Relaxed);
    }
    buffer
}

/// The most bytes of windows outside buffers whose copies go to the card's
/// memory (`VICTORY_CARD_WINDOWS_MB`; 0, the default, none).
///
/// Windows are two thirds of the PC memory the card shares (run 104: 861
/// windows, 3,552 MB of 5,400), and every draw that takes vertices, indices
/// or constants from the title's own allocator reads them over the bus.
/// Shaders write none of them (run 91: "0.0 MB compared in 0 ranges of
/// windows"), so a window on the card needs only what a card copy has
/// already: the CPU's side takes title memory as before, and what changed
/// in it goes up before each submission. No hashes, no compare, no fetch,
/// unless a shader does declare a write to it one day.
///
/// A window goes to the card while there is room under this number and
/// while a fifth of the card's budget is free, as title buffers do
/// (`card_for`): textures keep their room, and once they have filled the
/// card later windows stay where they are. The CPU's side stays in the PC's
/// memory, so the memory shared with the card does not shrink by this
/// alone; what moves is what shaders read.
fn window_card_most() -> u64 {
    window_card_base().saturating_add(builder_windows::more())
}

/// [`window_card_most`] without the structure builder's windows
/// (`builder_windows`: a card side past it is asked for there).
fn window_card_base() -> u64 {
    static MOST: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MOST.get_or_init(|| {
        // (Neptune) Unset: 4,096 MB where the system gives the process 14 GB of
        // the card or more (a 16 GB card: the windows then have room beside the
        // textures, and draws stop reading their vertices over the bus; the first
        // launches with it had every wall and body), none on a smaller card.
        let unset = || match host().and_then(|h| h.video_memory()) {
            Some([budget, ..]) if budget >= 14 << 30 => 4096,
            _ => 0,
        };
        // (`VICTORY_CARD_SIDE=1`: never under the placement's total.)
        let switch = std::env::var("VICTORY_CARD_WINDOWS_MB").ok().and_then(|v| v.trim().parse::<u64>().ok());
        let total = placement::windows_most(switch, if switch.is_none() { unset() << 20 } else { 0 }, placement::set());
        let cap = std::env::var("VICTORY_CARD_WINDOWS_CAP_MB").ok().and_then(|v| v.trim().parse::<u64>().ok());
        let most = placement::windows_capped(total, switch, cap);
        if most != total {
            tracing::info!(
                "windows on the card up to {} MB instead of the card's {} MB (VICTORY_CARD_WINDOWS_CAP_MB)",
                most >> 20,
                total >> 20
            );
        }
        most
    })
}

/// Bytes alive of windows' card sides ([`window_card_most`]).
static WINDOW_CARD_BYTES: AtomicU64 = AtomicU64::new(0);

/// A buffer in the card's memory for the window of `size` bytes at
/// `start`, if it is to be there ([`window_card_most`]).
fn window_card_for(start: u64, size: u64) -> Option<ID3D12Resource> {
    let most = window_card_most();
    if most == 0 || !cards() {
        return None;
    }
    let host = host()?;
    if !host.card_ready() {
        return None;
    }
    let card = host.video_memory();
    if let Some([budget, used, ..]) = card
        && used + size > placement::window_line(budget, card_room_kept_on())
    {
        return None;
    }
    let held = WINDOW_CARD_BYTES.fetch_add(size, Ordering::Relaxed);
    if held + size > most || !builder_windows::admits(start, size, window_card_base(), held, card.map(|[b, u, ..]| [b, u])) {
        WINDOW_CARD_BYTES.fetch_sub(size, Ordering::Relaxed);
        return None;
    }
    let buffer = host.uav_buffer(size);
    if buffer.is_none() {
        WINDOW_CARD_BYTES.fetch_sub(size, Ordering::Relaxed);
    }
    buffer
}

/// (Neptune) With `VICTORY_WINDOW_REBAR=1` (off by default): windows outside buffers keep one copy,
/// in a GPU upload heap (`Host::gpu_upload_buffer`): refreshes write title pages straight into
/// the card's memory through the CPU mapping and shaders read the same bytes. Taken before
/// `window_upload` and the card side; a window that gets none of it is made as without.
pub(crate) fn window_rebar() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_WINDOW_REBAR").is_some_and(|v| v == "1"))
}

/// Rebar windows alive, their bytes, bytes written into them since the ram line last looked, windows
/// refused for budget, buffers refused folding into one, windows refused for other reasons (no
/// support, no memory), shader writes declared to one (bug), unordered-access bindings refused.
pub(crate) static REBAR: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

/// A GPU upload buffer for a window of `size` bytes, if it is to have one: within the windows' card
/// budget (`window_card_most`, counted with the card sides in `WINDOW_CARD_BYTES`) and the
/// card's own memory (the same fifth kept free as `window_card_for` keeps).
fn window_rebar_for(start: u64, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
    let host = host()?;
    if !host.gpu_upload_supported() {
        REBAR[5].fetch_add(1, Ordering::Relaxed);
        return None;
    }
    let most = window_card_most();
    let card = host.video_memory();
    let room = most != 0
        && card.is_none_or(|[budget, used, ..]| used + size <= placement::window_line(budget, card_room_kept_on()));
    if !room || {
        let held = WINDOW_CARD_BYTES.fetch_add(size, Ordering::Relaxed);
        held + size > most || !builder_windows::admits(start, size, window_card_base(), held, card.map(|[b, u, ..]| [b, u]))
    } {
        if room {
            WINDOW_CARD_BYTES.fetch_sub(size, Ordering::Relaxed);
        }
        REBAR[3].fetch_add(1, Ordering::Relaxed);
        return None;
    }
    let made = host.gpu_upload_buffer(size);
    if made.is_none() {
        WINDOW_CARD_BYTES.fetch_sub(size, Ordering::Relaxed);
        REBAR[5].fetch_add(1, Ordering::Relaxed);
    }
    made
}

/// The copies in the card's memory whose CPU side changed since they were
/// last asked: each with the changed offsets, in order and joined where
/// they touch. The ranges are taken: the caller copies them to the card's
/// side (`Host::card_before`).
///
/// With [`relay`], `sent_as` is the number of the send that takes them
/// (`crate::host`'s order of the queue): each range is noted with it, in
/// the same lock that took it, so that a merge of pieces fetched before
/// that send knows the card did not hold these bytes yet
/// ([`Shadow::card_merge_relay`]). Notes of sends that every fetch still to
/// be merged came after are dropped.
///
/// (Neptune) The second list is the transient windows ([`window_upload`]): each with the
/// ranges and the chunks they are sent from, in the order they were copied, not joined.
/// Nothing merges them back, so nothing is noted in `sent`.
pub(crate) fn card_dirty(sent_as: u64) -> (Vec<(Arc<Shadow>, Vec<(usize, usize)>)>, Vec<Uploads>) {
    let mut out = Vec::new();
    let mut uploads: Vec<Uploads> = Vec::new();
    let fetched = RELAY_FETCHED.load(Ordering::Acquire);
    let mut drain_one = |shadow: Arc<Shadow>| {
        // (Neptune) Nothing changed since it was last asked: no lock taken.
        if shadow
            .card
            .as_ref()
            .is_some_and(|c| !c.flagged.swap(false, Ordering::AcqRel))
        {
            return;
        }
        if shadow.transient() {
            let taken = shadow
                .card
                .as_ref()
                .map(|c| std::mem::take(&mut *c.chunks.lock().unwrap_or_else(|e| e.into_inner())));
            if let Some(taken) = taken.filter(|t| !t.is_empty()) {
                uploads.push((shadow, taken));
            }
            return;
        }
        let ranges = shadow
            .card
            .as_ref()
            .map(|c| {
                let mut dirty = c.dirty.lock().unwrap_or_else(|e| e.into_inner());
                let ranges = std::mem::take(&mut *dirty);
                if relay() {
                    let mut sent = c.sent.lock().unwrap_or_else(|e| e.into_inner());
                    sent.retain(|s| s.2 > fetched);
                    sent.extend(ranges.iter().map(|&(a, b)| (a, b, sent_as)));
                    sent_index::drained(&mut sent, &c.sent_reach);
                    // Store `has_sent` BEFORE clearing `has_dirty` so a lock-free
                    // reader checking `has_dirty` then `has_sent` never sees both
                    // false while ranges transfer from `dirty` to `sent`.
                    c.has_sent.store(!sent.is_empty(), Ordering::Release);
                }
                c.has_dirty.store(false, Ordering::Release);
                ranges
            })
            .unwrap_or_default();
        if !ranges.is_empty() {
            out.push((shadow, joined(ranges)));
        }
    };
    if card_changed_list() {
        let changed = std::mem::take(&mut *CARD_CHANGED.lock().unwrap_or_else(|e| e.into_inner()));
        for weak in changed {
            if let Some(shadow) = weak.upgrade() {
                drain_one(shadow);
            }
        }
    } else {
        let mut carded = CARDED.lock().unwrap_or_else(|e| e.into_inner());
        carded.retain(|weak| {
            let Some(shadow) = weak.upgrade() else {
                return false;
            };
            drain_one(shadow);
            true
        });
    }
    (out, uploads)
}

/// A transient window and what to send to its card side: (offset, end, chunk).
pub(crate) type Uploads = (Arc<Shadow>, Vec<(usize, usize, crate::windowup::Chunk)>);

/// Ranges in order, those that overlap or touch as one.
fn joined(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    let lap = crate::joined_apart::lap(ranges.len());
    if crate::joined_apart::on() && crate::joined_apart::apart(&ranges) {
        lap.as_they_were();
        return ranges;
    }
    if !ranges.is_sorted() {
        ranges.sort_unstable();
    }
    // In place, no second vector (fxceless/victory-fork #1431).
    ranges.dedup_by(|next, last| {
        if next.0 > last.1 {
            return false;
        }
        last.1 = last.1.max(next.1);
        true
    });
    ranges
}

/// Runs of pieces to hash again (`Host::card_before`), those that overlap
/// or touch as one, in order: every piece of `runs` is in the result once
/// and no other piece is. Ranges sent up lie close together (514 a frame
/// for 87 MB in run 102), and each had a pass of its own over its pieces,
/// so a piece that held several ranges was hashed once for each.
pub(crate) fn joined_piece_runs(mut runs: Vec<CardSpan>) -> Vec<CardSpan> {
    if !runs.is_sorted_by_key(|r| r.first) {
        runs.sort_unstable_by_key(|r| r.first);
    }
    let mut out: Vec<CardSpan> = Vec::with_capacity(runs.len());
    for run in runs {
        match out.last_mut() {
            Some(last) if run.first <= last.first + last.pieces => {
                last.pieces = last.pieces.max(run.first + run.pieces - last.first);
                last.to = last.to.max(run.to);
            }
            _ => out.push(run),
        }
    }
    out
}

/// Streaming [`joined_piece_runs`] over an iterator of [`CardSpan`]s: when the
/// input is already ordered by `first` (as `card_dirty`'s sorted ranges are),
/// adjacent pieces merge in place without allocating an unmerged `Vec<CardSpan>`
/// of tens of thousands of two-byte runs or sorting them.
pub(crate) fn joined_piece_runs_iter(runs: impl IntoIterator<Item = CardSpan>) -> Vec<CardSpan> {
    let mut out: Vec<CardSpan> = Vec::new();
    let mut unsorted = false;
    for run in runs {
        match out.last_mut() {
            Some(last) if run.first < last.first => {
                unsorted = true;
                out.push(run);
            }
            Some(last) if run.first <= last.first + last.pieces => {
                last.pieces = last.pieces.max(run.first + run.pieces - last.first);
                last.to = last.to.max(run.to);
            }
            _ => out.push(run),
        }
    }
    if unsorted {
        joined_piece_runs(out)
    } else {
        out
    }
}

/// A declared range of a copy in the card's memory, as the compare on the
/// card takes it: its offsets in the copy, its first 64 KiB piece (pieces
/// are cut at multiples of 64 KiB of title memory; piece 0 holds offset
/// 0), how many pieces hold it, and where the copy starts in piece 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CardSpan {
    pub(crate) from: u32,
    pub(crate) to: u32,
    pub(crate) first: u32,
    pub(crate) pieces: u32,
    pub(crate) skew: u32,
}

/// [`CardSpan`] for offsets `[from, to)` (`from < to`) of a copy of title
/// memory from `start` on.
fn card_span_of(start: usize, from: usize, to: usize) -> CardSpan {
    let pieces = pieces_of(start, from, to);
    CardSpan {
        from: from as u32,
        to: to as u32,
        first: pieces.start as u32,
        pieces: pieces.len() as u32,
        skew: (start % PIECE) as u32,
    }
}

/// The offsets of piece `i` of `span` that lie in the span, for a copy of
/// `len` bytes of title memory from `start` on: what is fetched and merged
/// of a piece the compare found differing.
fn card_piece_of(start: usize, len: usize, span: &CardSpan, i: u32) -> (usize, usize) {
    let (lo, hi) = piece_at(start, len, (span.first + i) as usize);
    (lo.max(span.from as usize), hi.min(span.to as usize))
}

#[cfg(test)]
mod card_tests {
    use super::{
        CardSpan, PIECE, card_piece_of, card_span_of, joined, joined_piece_runs,
        joined_piece_runs_iter,
    };

    /// Joined runs hold every piece of the runs given, once, and no other.
    #[test]
    fn piece_runs_join_without_losing_or_adding_pieces() {
        let run = |first: u32, pieces: u32| CardSpan {
            from: first * 65536,
            to: (first + pieces) * 65536,
            first,
            pieces,
            skew: 7,
        };
        let runs = vec![
            run(40, 1),
            run(3, 2),
            run(4, 1),
            run(5, 3),
            run(40, 1),
            run(9, 1),
            run(41, 2),
            run(100, 1),
        ];
        let mut wanted: Vec<u32> = runs
            .iter()
            .flat_map(|r| r.first..r.first + r.pieces)
            .collect();
        wanted.sort_unstable();
        wanted.dedup();
        let from_unsorted_iter = joined_piece_runs_iter(runs.iter().copied());
        let mut sorted_runs = runs.clone();
        sorted_runs.sort_unstable_by_key(|r| r.first);
        let from_sorted_iter = joined_piece_runs_iter(sorted_runs);
        let joined = joined_piece_runs(runs);
        assert_eq!(from_unsorted_iter, joined);
        assert_eq!(from_sorted_iter, joined);
        let got: Vec<u32> = joined
            .iter()
            .flat_map(|r| r.first..r.first + r.pieces)
            .collect();
        assert_eq!(got, wanted);
        assert_eq!(
            joined
                .iter()
                .map(|r| (r.first, r.pieces))
                .collect::<Vec<_>>(),
            [(3, 5), (9, 1), (40, 3), (100, 1)]
        );
        assert!(joined.iter().all(|r| r.skew == 7));
        assert!(joined_piece_runs(Vec::new()).is_empty());
        assert!(joined_piece_runs_iter(std::iter::empty()).is_empty());
    }

    /// The offsets the compare's shader takes for a piece (`CARD_COMPARE`
    /// in host.rs), before it widens them to 16 bytes.
    fn shader_piece(span: &CardSpan, i: u32) -> (u32, u32) {
        let piece = span.first + i;
        let lo = piece * 65536;
        let lo = if lo > span.skew { lo - span.skew } else { 0 };
        let hi = (piece + 1) * 65536 - span.skew;
        (lo.max(span.from), hi.min(span.to))
    }

    /// The pieces of a span cover it without gaps, and the shader's
    /// arithmetic names the same bytes as ours.
    #[test]
    fn the_shader_and_the_merge_cut_the_same_pieces() {
        for start in [
            0usize,
            4096,
            PIECE - 16,
            PIECE,
            3 * PIECE + 0x1f00,
            0xd_b790_df00,
        ] {
            let len = 5 * PIECE + 4096;
            for (from, to) in [
                (0, len),
                (0, 1),
                (16, PIECE),
                (PIECE - 4, PIECE + 4),
                (2 * PIECE, len),
                (12345, 4 * PIECE + 7),
            ] {
                let span = card_span_of(start, from, to);
                let mut at = from;
                for i in 0..span.pieces {
                    let (lo, hi) = card_piece_of(start, len, &span, i);
                    assert_eq!(lo, at, "{start:#x} {from} {to} piece {i}");
                    assert!(hi > lo && hi - lo <= PIECE);
                    assert_eq!(
                        shader_piece(&span, i),
                        (lo as u32, hi as u32),
                        "{start:#x} {from} {to} piece {i}"
                    );
                    at = hi;
                }
                assert_eq!(at, to, "{start:#x} {from} {to}");
            }
        }
    }

    /// The fetch inside flights (`CARD_FETCH` in host.rs) copies each piece
    /// from `inflight_piece_from` on: what the merge takes of the piece lies
    /// in that slot.
    #[test]
    fn a_piece_fetched_in_flight_fits_its_slot() {
        let slot = crate::host::INFLIGHT_SLOT as usize;
        for start in [
            0usize,
            4096,
            7,
            PIECE - 16,
            PIECE - 3,
            3 * PIECE + 0x1f09,
            0xd_b790_df00,
        ] {
            let len = 5 * PIECE + 4096;
            for (from, to) in [
                (0, len),
                (0, 1),
                (16, PIECE),
                (PIECE - 4, PIECE + 4),
                (2 * PIECE, len),
                (12345, 4 * PIECE + 7),
            ] {
                let span = card_span_of(start, from, to);
                for i in 0..span.pieces {
                    let (lo, hi) = card_piece_of(start, len, &span, i);
                    let at = crate::host::inflight_piece_from(&span, i);
                    assert_eq!(at % 16, 0);
                    assert!(
                        lo >= at && hi - at <= slot,
                        "{start:#x} {from} {to} piece {i}: {lo}..{hi} from {at}"
                    );
                }
            }
        }
    }

    /// The slots are a power of two, one per 64 KiB asked, within the
    /// shader's 32-bit offsets.
    #[test]
    fn inflight_slots_are_a_power_of_two() {
        use crate::host::{INFLIGHT_SLOT, inflight_slots};
        assert_eq!(inflight_slots(64 << 20), 1024);
        assert_eq!(inflight_slots(100 << 20), 1024);
        assert_eq!(inflight_slots(1), 1);
        assert_eq!(inflight_slots(1 << 20), 16);
        let most = inflight_slots(u64::MAX);
        assert!(most.is_power_of_two() && u64::from(most) * INFLIGHT_SLOT <= 1 << 32);
    }

    /// Tickets drawn and landed in order, the mark raised as the landing
    /// raises it (every ticket a landed flight drew), through the counter's
    /// wrap with the slots the default gives: no two tickets in the air
    /// that got a slot share one, slots are still given after the wrap, and
    /// the mark follows the counter.
    #[test]
    fn inflight_tickets_never_share_a_slot_across_the_wrap() {
        use crate::host::{inflight_gets_slot, inflight_raise, inflight_slots};
        let slots = inflight_slots(64 << 20);
        let mut landed = u32::MAX - 3000;
        let mut next = landed;
        // Flights of 1 to 700 flagged pieces, up to three in the air:
        // (tickets drawn, those that got a slot).
        let mut air: std::collections::VecDeque<(Vec<u32>, Vec<u32>)> = Default::default();
        let mut after_wrap = 0;
        for flight in 0..40u32 {
            let drawn: Vec<u32> = (0..1 + flight * 37 % 700)
                .map(|i| next.wrapping_add(i))
                .collect();
            next = next.wrapping_add(drawn.len() as u32);
            let slotted: Vec<u32> = drawn
                .iter()
                .copied()
                .filter(|&k| inflight_gets_slot(k, landed, slots))
                .collect();
            after_wrap += slotted.iter().filter(|&&k| k < 1 << 20).count();
            air.push_back((drawn, slotted));
            let mut used: Vec<u32> = air
                .iter()
                .flat_map(|a| a.1.iter())
                .map(|k| k % slots)
                .collect();
            let n = used.len();
            used.sort_unstable();
            used.dedup();
            assert_eq!(
                used.len(),
                n,
                "flight {flight}: two tickets in the air share a slot"
            );
            if air.len() == 3
                && let Some((drawn, _)) = air.pop_front()
            {
                for k in drawn {
                    landed = inflight_raise(landed, k);
                }
            }
        }
        while let Some((drawn, _)) = air.pop_front() {
            for k in drawn {
                landed = inflight_raise(landed, k);
            }
        }
        assert!(next < 1 << 20, "the counter wrapped");
        assert!(after_wrap > 0, "slots after the wrap");
        assert_eq!(landed, next);
        // Raised in wrapping order, never back.
        assert_eq!(inflight_raise(u32::MAX - 1, u32::MAX), 0);
        assert_eq!(inflight_raise(5, 2), 5);
        assert_eq!(inflight_raise(u32::MAX - 1, 3), 4);
        assert!(!inflight_gets_slot(3, 4, 8));
    }

    /// Flights 5, 6, 7 in the air with the fetch inside flights: 5 lands
    /// the old way with the queue's count at 7. The title's byte that went
    /// up in send 7 must still be told apart when 6 lands from its slot
    /// (its merge leaves out sends after 6), so send 7's note must outlive
    /// the mark (`card_dirty` keeps notes above it, `card_merge_relay`
    /// leaves out those above its "fetched after").
    #[test]
    fn a_fetch_the_old_way_keeps_the_notes_flights_in_the_air_need() {
        use crate::host::fallback_fetched_mark;
        let notes = [5u64, 6, 7];
        let mark = fallback_fetched_mark(true, 7, Some(5));
        let kept: Vec<u64> = notes.iter().copied().filter(|&s| s > mark).collect();
        assert!(
            kept.iter().any(|&s| s > 6),
            "send 7's note was dropped before flight 6 merged"
        );
        assert_eq!(mark, 5);
        // Without the switch every later merge fetches after 7: as before.
        assert_eq!(fallback_fetched_mark(false, 7, Some(5)), 7);
        assert_eq!(fallback_fetched_mark(true, 7, None), 0);
    }

    /// Changed ranges are joined where they overlap or touch, and only there.
    #[test]
    fn ranges_join_where_they_touch() {
        assert_eq!(
            joined(vec![(8, 12), (0, 4), (4, 6), (10, 20), (30, 31)]),
            [(0, 6), (8, 20), (30, 31)]
        );
        assert!(joined(Vec::new()).is_empty());
    }

    /// Joined in place (#1431) gives what the join into a second vector
    /// gave, for ranges in any order, nested, touching or apart.
    #[test]
    fn ranges_joined_in_place_equal_the_two_vector_join() {
        fn two_vectors(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
            ranges.sort_unstable();
            let mut out: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
            for (from, to) in ranges {
                match out.last_mut() {
                    Some(last) if from <= last.1 => last.1 = last.1.max(to),
                    _ => out.push((from, to)),
                }
            }
            out
        }
        let mut seed = 0x9e37_79b9_u64;
        let mut next = |most: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % most) as usize
        };
        for case in 0..2000 {
            let n = case % 40;
            let ranges: Vec<(usize, usize)> = (0..n)
                .map(|_| {
                    let from = next(4096);
                    (from, from + next(300))
                })
                .collect();
            assert_eq!(joined(ranges.clone()), two_vectors(ranges.clone()), "{ranges:?}");
            let mut sorted = ranges.clone();
            sorted.sort_unstable();
            assert_eq!(joined(sorted.clone()), two_vectors(sorted), "sorted {ranges:?}");
            // (`crate::joined_apart`, Vice-Tay #286) Ranges it returns as they are are what
            // the join gives, for these and for ranges in order and apart.
            let mut at = next(64);
            let spaced: Vec<(usize, usize)> = (0..n)
                .map(|_| {
                    let from = at + 1 + next(3);
                    at = from + next(300);
                    (from, at)
                })
                .collect();
            assert!(crate::joined_apart::apart(&spaced));
            for r in [&ranges, &spaced] {
                if crate::joined_apart::apart(r) {
                    assert_eq!(*r, two_vectors(r.clone()), "{r:?}");
                }
            }
        }
    }
}

/// Whether the copy-back of what shaders wrote runs on a thread of its own,
/// beside the submitting thread and outside the submission lock
/// (`VICTORY_RELAY=1` or `2`; off by default; not with kept snapshots,
/// [`keeps`]). `crate::host::relay` says what it does; here it changes
/// what a copy keeps:
///
/// - the ranges shaders may be writing are counted per submission
///   ([`Flights`]): a range two flights declared stays closed to refreshes
///   until both have been copied back;
/// - the merge of what the card wrote never stores into memory the card
///   may be writing ([`merge_piece`]): what it learns goes into title
///   memory and into the copy's reference (the snapshot, or the CPU's side
///   of a copy in the card's memory), under that reference's lock;
/// - what goes up to a copy in the card's memory is numbered
///   ([`card_dirty`]), so that a merge can tell the title's bytes the card
///   had not received from bytes the card wrote.
pub(crate) fn relay() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // On by default (stage 2, `crate::host::relay_exact`); `VICTORY_RELAY=0`
    // turns it off, `=1` asks for the first stage.
    // The crate's own tests run without it unless they ask: several of
    // them look at title memory right after a submission, which the
    // relay's landing thread may still be writing.
    *ON.get_or_init(|| {
        std::env::var("VICTORY_RELAY").map_or(!cfg!(test), |v| v == "1" || v == "2") && !keeps()
    })
}

/// The submission being prepared (its number among those started): what
/// [`Shadow::writing`] counts a declared range for ([`Flights`]).
static PREPARED: AtomicU64 = AtomicU64::new(0);

/// A submission's preparing begins (`crate::host`, under the submission
/// lock).
pub(crate) fn preparing(number: u64) {
    PREPARED.store(number, Ordering::Relaxed);
}

/// The submission being prepared last ([`preparing`]).
#[cfg(feature = "diagnostics")]
pub(crate) fn prepared() -> u64 {
    PREPARED.load(Ordering::Relaxed)
}

/// With [`relay`]: the number of the last send of changed ranges to the
/// card (`crate::host`'s order of the queue) that every fetch still to be
/// merged came after. Notes of sends up to it are of no use any more.
static RELAY_FETCHED: AtomicU64 = AtomicU64::new(0);

/// A fetch sent after send `number` is the oldest one that may still be
/// merged ([`RELAY_FETCHED`]).
pub(crate) fn relay_fetched(number: u64) {
    RELAY_FETCHED.fetch_max(number, Ordering::AcqRel);
}

/// With [`relay`]: how many submissions that are not copied back yet
/// declared each range shaders may be writing (range, count, the last
/// submission that declared it).
///
/// Without it a range declared by two flights was one entry, and the end
/// of the first flight's copy-back removed it while the second was still
/// writing: the next refresh would have put title bytes over what the
/// second flight's shaders were writing.
#[derive(Default)]
struct Flights(Vec<((usize, usize), u32, u64)>);

impl Flights {
    /// Submission `number` declares `range`: counted once for it, however
    /// often it declares it.
    fn declare(&mut self, range: (usize, usize), number: u64) {
        match self.0.iter_mut().find(|f| f.0 == range) {
            Some(f) => {
                if f.2 != number {
                    f.1 += 1;
                    f.2 = number;
                }
            }
            None => self.0.push((range, 1, number)),
        }
    }

    /// One submission that declared `ranges` (each once) is copied back:
    /// the ranges no other submission still holds.
    fn done(&mut self, ranges: &[(usize, usize)]) -> Vec<(usize, usize)> {
        let mut free = Vec::new();
        for range in ranges {
            match self.0.iter().position(|f| f.0 == *range) {
                Some(at) => {
                    self.0[at].1 = self.0[at].1.saturating_sub(1);
                    if self.0[at].1 == 0 {
                        self.0.swap_remove(at);
                        free.push(*range);
                    }
                }
                // Not counted (declared before anything counted): free.
                None => free.push(*range),
            }
        }
        free
    }
}

/// The relay's merge of a stretch of a copy ([`relay`]). `now` is what the
/// card's memory holds, read once; `held` is the copy's reference for the
/// stretch (its snapshot, or the CPU's side of a copy in the card's
/// memory): what the card's memory held when it was last looked at;
/// `title` is title memory as just read. Every byte the card changed
/// (`now` differs from `held`) goes into `title` and into `held`; every
/// other byte of both stays as it is, so a byte the title wrote and the
/// card did not keeps the title's value. Whether `title` changed.
///
/// Nothing is stored into `now`'s source: the card may be writing it for a
/// later flight at this moment, and a store there, even of the value just
/// read, could undo that write. (The merge of a waited-for submission
/// stores every byte of a differing stretch back into the copy.)
#[cfg(target_arch = "x86_64")]
#[inline]
fn has_avx2() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::arch::is_x86_feature_detected!("avx2"))
}

/// Drains write-combining buffers after sequential CPU stores into a ReBAR
/// (`D3D12_HEAP_TYPE_GPU_UPLOAD`) mapping so subsequent reads or GPU work
/// observe the completed writes in order.
#[inline]
fn wc_sfence() {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: SFENCE is part of baseline SSE2 on every x86-64 CPU.
    unsafe {
        std::arch::x86_64::_mm_sfence();
    }
}

/// Copies `len` bytes from write-combined (USWC) memory (`src`) into cached
/// system memory (`dst`) using AVX2 `VMOVNTDQA` streaming loads on 32-byte
/// aligned addresses bracketed by `_mm_mfence()`.
///
/// # Safety
/// `src` must be valid for reads of `len` bytes, `dst` valid for writes of
/// `len` bytes, and the two ranges must not overlap.
#[cfg_attr(not(test), allow(dead_code))]
unsafe fn copy_from_wc(src: *const u8, dst: *mut u8, len: usize) {
    #[cfg(target_arch = "x86_64")]
    if len >= 32 && has_avx2() {
        // SAFETY: AVX2 verified via `has_avx2()`; pointer bounds guaranteed by caller.
        unsafe { copy_from_wc_avx2(src, dst, len) };
        return;
    }
    // SAFETY: caller's bounds and non-overlap guarantee.
    unsafe { std::ptr::copy_nonoverlapping(src, dst, len) };
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn copy_from_wc_avx2(src: *const u8, dst: *mut u8, len: usize) {
    use std::arch::x86_64::{__m256i, _mm_mfence, _mm256_storeu_si256, _mm256_stream_load_si256};
    struct MfenceOnExit;
    impl Drop for MfenceOnExit {
        #[inline]
        fn drop(&mut self) {
            // SAFETY: MFENCE is part of baseline SSE2 on every x86-64 CPU.
            unsafe { _mm_mfence() };
        }
    }
    _mm_mfence();
    let _exit_fence = MfenceOnExit;

    let prefix = src.align_offset(32).min(len);
    if prefix > 0 {
        // SAFETY: `prefix <= len`.
        unsafe { std::ptr::copy_nonoverlapping(src, dst, prefix) };
    }
    let mut at = prefix;
    while at + 256 <= len {
        // SAFETY: `src.add(at)` is 32-byte aligned and `at + 256 <= len`.
        unsafe {
            let s = src.add(at);
            let d = dst.add(at);
            let v0 = _mm256_stream_load_si256(s.cast::<__m256i>());
            let v1 = _mm256_stream_load_si256(s.add(32).cast::<__m256i>());
            let v2 = _mm256_stream_load_si256(s.add(64).cast::<__m256i>());
            let v3 = _mm256_stream_load_si256(s.add(96).cast::<__m256i>());
            let v4 = _mm256_stream_load_si256(s.add(128).cast::<__m256i>());
            let v5 = _mm256_stream_load_si256(s.add(160).cast::<__m256i>());
            let v6 = _mm256_stream_load_si256(s.add(192).cast::<__m256i>());
            let v7 = _mm256_stream_load_si256(s.add(224).cast::<__m256i>());
            _mm256_storeu_si256(d.cast::<__m256i>(), v0);
            _mm256_storeu_si256(d.add(32).cast::<__m256i>(), v1);
            _mm256_storeu_si256(d.add(64).cast::<__m256i>(), v2);
            _mm256_storeu_si256(d.add(96).cast::<__m256i>(), v3);
            _mm256_storeu_si256(d.add(128).cast::<__m256i>(), v4);
            _mm256_storeu_si256(d.add(160).cast::<__m256i>(), v5);
            _mm256_storeu_si256(d.add(192).cast::<__m256i>(), v6);
            _mm256_storeu_si256(d.add(224).cast::<__m256i>(), v7);
        }
        at += 256;
    }
    while at + 32 <= len {
        // SAFETY: `src.add(at)` is 32-byte aligned and `at + 32 <= len`.
        unsafe {
            let v = _mm256_stream_load_si256(src.add(at).cast::<__m256i>());
            _mm256_storeu_si256(dst.add(at).cast::<__m256i>(), v);
        }
        at += 32;
    }
    if at < len {
        // SAFETY: remaining tail within `len`.
        unsafe { std::ptr::copy_nonoverlapping(src.add(at), dst.add(at), len - at) };
    }
}

/// Compares `len` bytes of write-combined memory (`wc_src`) against cached
/// memory (`cached`) using AVX2 `VMOVNTDQA` streaming loads bracketed by
/// `_mm_mfence()`.
///
/// # Safety
/// Both `wc_src` and `cached` must be valid for reads of `len` bytes.
#[cfg_attr(not(test), allow(dead_code))]
unsafe fn slices_equal_wc(wc_src: *const u8, cached: *const u8, len: usize) -> bool {
    #[cfg(target_arch = "x86_64")]
    if len >= 32 && has_avx2() {
        // SAFETY: AVX2 verified via `has_avx2()`; pointer bounds guaranteed by caller.
        return unsafe { slices_equal_wc_avx2(wc_src, cached, len) };
    }
    // SAFETY: caller's bounds guarantee.
    unsafe { std::slice::from_raw_parts(wc_src, len) == std::slice::from_raw_parts(cached, len) }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn slices_equal_wc_avx2(wc_src: *const u8, cached: *const u8, len: usize) -> bool {
    use std::arch::x86_64::{
        __m256i, _mm_mfence, _mm256_and_si256, _mm256_cmpeq_epi8, _mm256_loadu_si256,
        _mm256_movemask_epi8, _mm256_set1_epi8, _mm256_stream_load_si256,
    };
    struct MfenceOnExit;
    impl Drop for MfenceOnExit {
        #[inline]
        fn drop(&mut self) {
            // SAFETY: MFENCE is part of baseline SSE2 on every x86-64 CPU.
            unsafe { _mm_mfence() };
        }
    }
    _mm_mfence();
    let _exit_fence = MfenceOnExit;

    let prefix = wc_src.align_offset(32).min(len);
    for i in 0..prefix {
        // SAFETY: `i < prefix <= len`.
        if unsafe { *wc_src.add(i) != *cached.add(i) } {
            return false;
        }
    }
    let mut at = prefix;
    const BLOCK: usize = 4096;
    while at + 256 <= len {
        let block_end = at.saturating_add(BLOCK).min(len - (len - at) % 256);
        let mut acc0 = _mm256_set1_epi8(-1);
        let mut acc1 = _mm256_set1_epi8(-1);
        while at < block_end {
            // SAFETY: `wc_src.add(at)` is 32-byte aligned and `at + 256 <= len`.
            unsafe {
                let w = wc_src.add(at);
                let c = cached.add(at);
                let w0 = _mm256_stream_load_si256(w.cast::<__m256i>());
                let w1 = _mm256_stream_load_si256(w.add(32).cast::<__m256i>());
                let w2 = _mm256_stream_load_si256(w.add(64).cast::<__m256i>());
                let w3 = _mm256_stream_load_si256(w.add(96).cast::<__m256i>());
                let w4 = _mm256_stream_load_si256(w.add(128).cast::<__m256i>());
                let w5 = _mm256_stream_load_si256(w.add(160).cast::<__m256i>());
                let w6 = _mm256_stream_load_si256(w.add(192).cast::<__m256i>());
                let w7 = _mm256_stream_load_si256(w.add(224).cast::<__m256i>());
                let e0 = _mm256_cmpeq_epi8(w0, _mm256_loadu_si256(c.cast::<__m256i>()));
                let e1 = _mm256_cmpeq_epi8(w1, _mm256_loadu_si256(c.add(32).cast::<__m256i>()));
                let e2 = _mm256_cmpeq_epi8(w2, _mm256_loadu_si256(c.add(64).cast::<__m256i>()));
                let e3 = _mm256_cmpeq_epi8(w3, _mm256_loadu_si256(c.add(96).cast::<__m256i>()));
                let e4 = _mm256_cmpeq_epi8(w4, _mm256_loadu_si256(c.add(128).cast::<__m256i>()));
                let e5 = _mm256_cmpeq_epi8(w5, _mm256_loadu_si256(c.add(160).cast::<__m256i>()));
                let e6 = _mm256_cmpeq_epi8(w6, _mm256_loadu_si256(c.add(192).cast::<__m256i>()));
                let e7 = _mm256_cmpeq_epi8(w7, _mm256_loadu_si256(c.add(224).cast::<__m256i>()));
                acc0 = _mm256_and_si256(
                    acc0,
                    _mm256_and_si256(_mm256_and_si256(e0, e1), _mm256_and_si256(e2, e3)),
                );
                acc1 = _mm256_and_si256(
                    acc1,
                    _mm256_and_si256(_mm256_and_si256(e4, e5), _mm256_and_si256(e6, e7)),
                );
            }
            at += 256;
        }
        if _mm256_movemask_epi8(_mm256_and_si256(acc0, acc1)) != -1i32 {
            return false;
        }
    }
    while at + 32 <= len {
        // SAFETY: `wc_src.add(at)` is 32-byte aligned and `at + 32 <= len`.
        let eq = unsafe {
            let w = _mm256_stream_load_si256(wc_src.add(at).cast::<__m256i>());
            let c = _mm256_loadu_si256(cached.add(at).cast::<__m256i>());
            _mm256_cmpeq_epi8(w, c)
        };
        if _mm256_movemask_epi8(eq) != -1i32 {
            return false;
        }
        at += 32;
    }
    for i in at..len {
        // SAFETY: `i < len`.
        if unsafe { *wc_src.add(i) != *cached.add(i) } {
            return false;
        }
    }
    true
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn merge_piece_avx2(now: &[u8], held: &mut [u8], title: &mut [u8]) -> bool {
    use std::arch::x86_64::*;
    let len = now.len().min(held.len()).min(title.len());
    let now_p = now.as_ptr();
    let held_p = held.as_mut_ptr();
    let title_p = title.as_mut_ptr();
    let mut i = 0usize;
    let mut diff_acc = _mm256_setzero_si256();
    while i + 32 <= len {
        // SAFETY: `i + 32 <= len`, all three pointers are valid for `len` bytes.
        let n = unsafe { _mm256_loadu_si256(now_p.add(i) as *const __m256i) };
        let h = unsafe { _mm256_loadu_si256(held_p.add(i) as *const __m256i) };
        let eq = _mm256_cmpeq_epi8(n, h);
        // Fast skip: if all 32 bytes are unchanged on the card, touch neither `title` nor `held`.
        if _mm256_movemask_epi8(eq) != -1i32 {
            let t = unsafe { _mm256_loadu_si256(title_p.add(i) as *const __m256i) };
            // `eq` is 0xFF where unchanged (keep `t`), 0x00 where card wrote (take `n`).
            let merged = _mm256_blendv_epi8(n, t, eq);
            diff_acc = _mm256_or_si256(diff_acc, _mm256_xor_si256(merged, t));
            unsafe {
                _mm256_storeu_si256(title_p.add(i) as *mut __m256i, merged);
                _mm256_storeu_si256(held_p.add(i) as *mut __m256i, n);
            }
        }
        i += 32;
    }
    let mut differs = u8::from(_mm256_testz_si256(diff_acc, diff_acc) == 0);
    for ((n, h), t) in now[i..len]
        .iter()
        .zip(&mut held[i..len])
        .zip(&mut title[i..len])
    {
        let wrote = if *n != *h { 0xffu8 } else { 0 };
        let merged = (*t & !wrote) | (*n & wrote);
        differs |= merged ^ *t;
        *t = merged;
        *h = (*h & !wrote) | (*n & wrote);
    }
    differs != 0
}

fn merge_piece(now: &[u8], held: &mut [u8], title: &mut [u8]) -> bool {
    let n = now.len().min(held.len()).min(title.len());
    #[cfg(target_arch = "x86_64")]
    if n >= 32 && has_avx2() {
        // SAFETY: AVX2 checked at runtime.
        return unsafe { merge_piece_avx2(&now[..n], &mut held[..n], &mut title[..n]) };
    }
    merge_piece_scalar(&now[..n], &mut held[..n], &mut title[..n])
}

fn merge_piece_scalar(now: &[u8], held: &mut [u8], title: &mut [u8]) -> bool {
    let mut differs = 0u8;
    for ((&n, h), t) in now.iter().zip(held.iter_mut()).zip(title.iter_mut()) {
        if n != *h {
            differs |= n ^ *t;
            *t = n;
            *h = n;
        }
    }
    differs != 0
}

/// Synchronous card-buffer copy-back merge for [`Shadow::card_merge`]: takes
/// `gpu` where `gpu != old`, else `title`, writing merged bytes into both
/// `title` and `old` without dirtying unchanged 32-byte vectors. Returns
/// whether `title` changed.
fn merge_sync_card(title: &mut [u8], gpu: &[u8], old: &mut [u8]) -> bool {
    let n = title.len().min(gpu.len()).min(old.len());
    #[cfg(target_arch = "x86_64")]
    if n >= 32 && has_avx2() {
        // SAFETY: AVX2 verified via `has_avx2()`; slices share length `>= n`.
        return unsafe { merge_sync_card_avx2(&mut title[..n], &gpu[..n], &mut old[..n]) };
    }
    merge_sync_card_scalar(&mut title[..n], &gpu[..n], &mut old[..n])
}

fn merge_sync_card_scalar(title: &mut [u8], gpu: &[u8], old: &mut [u8]) -> bool {
    let mut differs = 0u8;
    for ((t, &g), o) in title.iter_mut().zip(gpu).zip(old.iter_mut()) {
        if g != *o {
            differs |= g ^ *t;
            *t = g;
            *o = g;
        } else if *o != *t {
            *o = *t;
        }
    }
    differs != 0
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn merge_sync_card_avx2(title: &mut [u8], gpu: &[u8], old: &mut [u8]) -> bool {
    use std::arch::x86_64::{
        __m256i, _mm256_and_si256, _mm256_blendv_epi8, _mm256_cmpeq_epi8, _mm256_loadu_si256,
        _mm256_movemask_epi8, _mm256_or_si256, _mm256_setzero_si256, _mm256_storeu_si256,
        _mm256_testz_si256, _mm256_xor_si256,
    };
    let n = title.len();
    let (tp, gp, op) = (title.as_mut_ptr(), gpu.as_ptr(), old.as_mut_ptr());
    let mut vdiff = _mm256_setzero_si256();
    let mut i = 0usize;
    while i + 32 <= n {
        // SAFETY: `i + 32 <= n` within all three slices.
        unsafe {
            let vt = _mm256_loadu_si256(tp.add(i).cast::<__m256i>());
            let vg = _mm256_loadu_si256(gp.add(i).cast::<__m256i>());
            let vo = _mm256_loadu_si256(op.add(i).cast::<__m256i>());
            let eq_go = _mm256_cmpeq_epi8(vg, vo);
            let eq_to = _mm256_cmpeq_epi8(vt, vo);
            if _mm256_movemask_epi8(_mm256_and_si256(eq_go, eq_to)) != -1i32 {
                let merged = _mm256_blendv_epi8(vg, vt, eq_go);
                let diff_t = _mm256_xor_si256(merged, vt);
                if _mm256_testz_si256(diff_t, diff_t) == 0 {
                    vdiff = _mm256_or_si256(vdiff, diff_t);
                    _mm256_storeu_si256(tp.add(i).cast::<__m256i>(), merged);
                }
                if _mm256_movemask_epi8(_mm256_cmpeq_epi8(merged, vo)) != -1i32 {
                    _mm256_storeu_si256(op.add(i).cast::<__m256i>(), merged);
                }
            }
        }
        i += 32;
    }
    let differs = _mm256_testz_si256(vdiff, vdiff) == 0;
    merge_sync_card_scalar(&mut title[i..], &gpu[i..], &mut old[i..]) || differs
}

/// `[from, to)` without the ranges of `skip`, in order.
pub(crate) fn outside(
    from: usize,
    to: usize,
    mut skip: Vec<(usize, usize)>,
) -> Vec<(usize, usize)> {
    skip.sort_unstable();
    let mut out = Vec::new();
    let mut at = from;
    for (a, b) in skip {
        if b <= at {
            continue;
        }
        if a >= to {
            break;
        }
        if a > at {
            out.push((at, a));
        }
        at = at.max(b);
    }
    if at < to {
        out.push((at, to));
    }
    out
}

/// The runs of 4-byte words of title memory (cut on its addresses;
/// `read` and `merged` are of the memory at `address`) that hold a byte in
/// which `merged` differs from `read`, as (offset, bytes) in order to
/// `put`. A shader stores words, so these are what the card wrote; every
/// other byte of `merged` is the title's as it was read.
fn word_runs(address: usize, read: &[u8], merged: &[u8], mut put: impl FnMut(usize, usize)) {
    let n = read.len().min(merged.len());
    let mut i = 0;
    while i < n {
        // Equal bytes are passed over, 32 at a time while they last.
        match first_difference(&read[i..n], &merged[i..n]) {
            Some(d) => i += d,
            None => break,
        }
        // From the word that holds this byte (or the stretch's first
        // byte) to the end of the last word in a row that holds one.
        let first = i - ((address + i) & 3).min(i);
        let mut end = first;
        while end < n {
            let word = (((address + end) | 3) + 1 - address).min(n);
            if read[end..word] == merged[end..word] {
                break;
            }
            end = word;
        }
        put(first, end - first);
        i = end;
    }
}

/// Whether the merges that write a stretch of title memory back
/// ([`Shadow::relay_merge`], [`Shadow::card_merge`],
/// [`Shadow::card_merge_relay`]) look, right before that write, for title
/// bytes it is about to put back to older values (`VICTORY_MERGE_RACE=1`;
/// off by default). Logging only: [`merge_race`].
fn merge_race_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_MERGE_RACE").is_some_and(|v| v == "1"))
}

/// [`merge_race`]'s sums. Of frame `frame`, and in `total` since the
/// start: stretches written back, their bytes, title bytes put back to
/// older values, bytes the title and the card both changed, stretches with
/// either, the runs a write of the card's words alone makes
/// ([`word_runs`]) and their bytes. `said`: the frame's first stretches
/// with either. `quiet`: frames since the last line.
struct MergeRace {
    frame: u64,
    now: [u64; 7],
    said: Vec<String>,
    total: [u64; 7],
    quiet: u64,
}

static MERGE_RACE: Mutex<MergeRace> = Mutex::new(MergeRace {
    frame: 0,
    now: [0; 7],
    said: Vec::new(),
    total: [0; 7],
    quiet: 0,
});

/// With [`merge_race_on`], right before a merge writes `merged` over title
/// memory at `address` (a stretch of the copy of the title buffer `copy`:
/// start and bytes): title memory is read once more and compared with
/// `read`, what the merge read of it before. A byte that changed in
/// between and that the write-back stores with its value as first read
/// (the card did not change it) is a title byte put back to an older
/// value; one the write-back stores with the card's byte is one both
/// changed. Only bytes the write-back stores are looked at. Summed per
/// frame; a line for every frame that has any, and one every 100 frames
/// whatever it holds, so that "none" is said, not assumed.
///
/// A lower bound: a title write that lands after this read (while the
/// write-back itself runs) is not seen, nor one that wrote a byte and then
/// its old value again. Costs one more read and two compares of every
/// stretch written back, on the thread that merges.
fn merge_race(
    read: Option<&[u8]>,
    copy: (u64, u64),
    address: usize,
    merged: &[u8],
    which: &'static str,
) {
    if !merge_race_on() {
        return;
    }
    let Some(read) = read else {
        return;
    };
    let n = read.len().min(merged.len());
    let (read, merged) = (&read[..n], &merged[..n]);
    let mut runs: Vec<(usize, usize)> = Vec::new();
    word_runs(address, read, merged, |off, len| runs.push((off, len)));
    let whole = [(0, n)];
    let looked: &[(usize, usize)] = &whole;
    let mut again = vec![0u8; n];
    let (mut put_back, mut both, mut first) = (0u64, 0u64, None);
    if crate::host::read_into(address as *const u8, &mut again) {
        for &(off, len) in looked {
            for i in off..off + len {
                if again[i] == read[i] || again[i] == merged[i] {
                    continue;
                }
                if merged[i] == read[i] {
                    put_back += 1;
                    first.get_or_insert(i);
                } else {
                    both += 1;
                }
            }
        }
    }
    let frame = crate::frame::current();
    let mut race = MERGE_RACE.lock().unwrap_or_else(|e| e.into_inner());
    if race.frame != frame {
        race.quiet += 1;
        if race.now[4] > 0 || race.quiet >= 100 {
            tracing::info!(
                frame = race.frame,
                stretches = race.now[0],
                stretch_bytes = race.now[1],
                put_back = race.now[2],
                both_changed = race.now[3],
                stretches_hit = race.now[4],
                word_runs = race.now[5],
                word_run_bytes = race.now[6],
                stretches_since_start = race.total[0],
                stretch_bytes_since_start = race.total[1],
                put_back_since_start = race.total[2],
                both_changed_since_start = race.total[3],
                stretches_hit_since_start = race.total[4],
                word_runs_since_start = race.total[5],
                word_run_bytes_since_start = race.total[6],
                first = ?race.said,
                "merge race: title bytes that changed between a merge's read of title memory and its write-back of what shaders wrote, in this frame (VICTORY_MERGE_RACE=1)"
            );
            race.quiet = 0;
        }
        race.frame = frame;
        race.now = [0; 7];
        race.said.clear();
    }
    let hit = u64::from(put_back + both > 0);
    let run_bytes: u64 = runs.iter().map(|r| r.1 as u64).sum();
    let add = [
        1,
        n as u64,
        put_back,
        both,
        hit,
        runs.len() as u64,
        run_bytes,
    ];
    for (i, v) in add.iter().enumerate() {
        race.now[i] += v;
        race.total[i] += v;
    }
    if hit > 0 && race.said.len() < 8 {
        race.said.push(format!(
            "{which}: copy {:#x}+{:#x} stretch {address:#x}+{n:#x}: {put_back} put back (first at {:#x}), {both} both changed",
            copy.0,
            copy.1,
            address + first.unwrap_or(0)
        ));
    }
}

#[cfg(test)]
mod relay_tests {
    use super::{Flights, changed_runs, merge_piece, outside};

    /// A range two flights declared is free only when both are done, in
    /// either order; a submission that declares it many times counts once.
    #[test]
    fn a_range_stays_closed_until_every_flight_that_declared_it_is_done() {
        let (a, b) = ((0x1000, 0x2000), (0x1800, 0x3000));
        let mut flights = Flights::default();
        for _ in 0..3 {
            flights.declare(a, 7);
        }
        flights.declare(b, 7);
        flights.declare(a, 8);
        // Flight 7 lands: `a` is still flight 8's, `b` was only flight 7's.
        assert_eq!(flights.done(&[a, b]), vec![b]);
        // Declared again meanwhile by a third.
        flights.declare(a, 9);
        assert_eq!(flights.done(&[a]), vec![]);
        assert_eq!(flights.done(&[a]), vec![a]);
        assert!(flights.0.is_empty());
        // The later flight first: the same.
        flights.declare(a, 1);
        flights.declare(a, 2);
        assert_eq!(flights.done(&[a]), vec![]);
        assert_eq!(flights.done(&[a]), vec![a]);
        // A range never counted is free at once.
        assert_eq!(flights.done(&[b]), vec![b]);
    }

    /// The merge moves exactly the bytes the card changed, into title
    /// memory and into the reference, and stores nothing else.
    #[test]
    fn the_merge_stores_only_what_the_card_changed() {
        let held0: Vec<u8> = (0..200u32).map(|i| (i * 5 + 1) as u8).collect();
        let mut now = held0.clone();
        for at in [0usize, 3, 4, 5, 64, 199] {
            now[at] ^= 0x33;
        }
        // The title wrote other bytes meanwhile, and one the card wrote too.
        let mut title = held0.clone();
        for at in [1usize, 5, 100] {
            title[at] = 0xee;
        }
        let title0 = title.clone();
        let mut held = held0.clone();
        assert!(merge_piece(&now, &mut held, &mut title));
        for at in 0..200 {
            if now[at] != held0[at] {
                assert_eq!(
                    (title[at], held[at]),
                    (now[at], now[at]),
                    "the card's byte at {at}"
                );
            } else {
                assert_eq!(
                    (title[at], held[at]),
                    (title0[at], held0[at]),
                    "untouched at {at}"
                );
            }
        }
        // Again with nothing new: nothing changes and nothing is reported.
        let (title1, held1) = (title.clone(), held.clone());
        assert!(!merge_piece(&now, &mut held, &mut title));
        assert_eq!((title, held), (title1, held1));
    }

    #[test]
    fn ranges_are_cut_out() {
        assert_eq!(outside(10, 50, vec![]), vec![(10, 50)]);
        assert_eq!(outside(10, 50, vec![(0, 10), (50, 60)]), vec![(10, 50)]);
        assert_eq!(
            outside(10, 50, vec![(30, 35), (0, 12), (34, 40), (48, 99)]),
            vec![(12, 30), (40, 48)]
        );
        assert_eq!(outside(10, 50, vec![(0, 99)]), vec![]);
    }

    /// A model of a copy in the PC's memory under the relay: the card
    /// writes `copy` directly; `snap` is the snapshot; `title` is title
    /// memory. Flight A and flight B declare overlapping ranges and both
    /// are in the air; the title's CPU writes in between and its bytes are
    /// put in beside the flights' (`merge_under_writes`: into the copy and
    /// the snapshot); A lands while B is still writing; then B lands.
    #[test]
    fn two_flights_overlapping_ranges_and_a_cpu_write_in_between() {
        const N: usize = 64;
        let base: Vec<u8> = (0..N as u32).map(|i| i as u8).collect();
        let (mut copy, mut title) = (base.clone(), base.clone());
        // A declares [0, 40), B declares [24, 64): each byte's snapshot is
        // taken when the first range that holds it is declared.
        let (a, b) = ((0usize, 40usize), (24usize, 64usize));
        let mut snap = base.clone();
        // The card runs A: writes 4..12 and 30..34.
        for at in (4..12).chain(30..34) {
            copy[at] = 0xa0;
        }
        // The title's CPU writes 8..10 (over A's bytes), 20 and 50, after
        // A's refresh: the next submission's preparing finds them against
        // the snapshot and puts them in, into the copy and the snapshot.
        for at in [8usize, 9, 20, 50] {
            title[at] = 0x77;
        }
        for (at, n) in changed_runs(&title, &snap) {
            copy[at..at + n].copy_from_slice(&title[at..at + n]);
            snap[at..at + n].copy_from_slice(&title[at..at + n]);
        }
        // The card starts B: it has written 32..36 so far, over A's 32..34.
        for at in 32..36 {
            copy[at] = 0xb0;
        }
        // A lands (B still on the card): its range is merged. The copy is
        // read once and not written.
        let seen = copy.clone();
        {
            let mut t = title[a.0..a.1].to_vec();
            assert!(merge_piece(&seen[a.0..a.1], &mut snap[a.0..a.1], &mut t));
            title[a.0..a.1].copy_from_slice(&t);
        }
        assert_eq!(copy, seen, "the merge stores nothing into the copy");
        // A's bytes are in title memory, except where the title wrote
        // after A's shaders did (8, 9: the title's); B's first bytes came
        // along; nothing of B's range beyond A's was touched.
        for at in (4..8).chain(10..12).chain(30..32) {
            assert_eq!(title[at], 0xa0, "A's byte at {at}");
        }
        assert_eq!(
            (title[8], title[9], title[20], title[50]),
            (0x77, 0x77, 0x77, 0x77)
        );
        for at in 32..36 {
            assert_eq!(title[at], 0xb0, "B's byte so far at {at}");
        }
        // The card finishes B: 36..44.
        for at in 36..44 {
            copy[at] = 0xb1;
        }
        // The title's CPU writes 40 after B's shader did: found against
        // the snapshot at the next preparing, which is before B lands.
        title[40] = 0x55;
        for (at, n) in changed_runs(&title[b.0..b.1], &snap[b.0..b.1]) {
            let at = at + b.0;
            copy[at..at + n].copy_from_slice(&title[at..at + n]);
            snap[at..at + n].copy_from_slice(&title[at..at + n]);
        }
        // B lands.
        let seen = copy.clone();
        {
            let mut t = title[b.0..b.1].to_vec();
            assert!(merge_piece(&seen[b.0..b.1], &mut snap[b.0..b.1], &mut t));
            title[b.0..b.1].copy_from_slice(&t);
        }
        // B's results are there, never replaced by A's older ones.
        for at in 32..36 {
            assert_eq!(title[at], 0xb0);
        }
        for at in (36..40).chain(41..44) {
            assert_eq!(title[at], 0xb1, "B's byte at {at}");
        }
        assert_eq!(title[40], 0x55, "the title wrote it last");
        // In the declared ranges the copy, the snapshot and title memory
        // now agree byte for byte: nothing is left to hand back, and
        // nothing was lost.
        assert_eq!(copy[a.0..b.1], title[a.0..b.1]);
        assert_eq!(snap[a.0..b.1], title[a.0..b.1]);
        // A third merge finds nothing.
        let mut t = title.clone();
        assert!(!merge_piece(&copy, &mut snap, &mut t));
    }

    /// A model of a copy in the card's memory under the relay: `card` is
    /// the card's side, `cpu` the CPU's side, `title` title memory. The
    /// title's changed bytes go into the CPU's side at once and up to the
    /// card with a later send; pieces fetched before that send must not
    /// take the card's older bytes there for something the card wrote.
    #[test]
    fn title_bytes_not_yet_on_the_card_are_not_taken_for_shader_writes() {
        const N: usize = 48;
        let base: Vec<u8> = (0..N as u32).map(|i| (i + 100) as u8).collect();
        let (mut card, mut cpu, mut title) = (base.clone(), base.clone(), base.clone());
        // Flight A's shaders write 10..14 on the card.
        for at in 10..14 {
            card[at] = 0xa0;
        }
        // The title's CPU writes 12 (over A's) and 30; the preparing of
        // the next submission puts both into the CPU's side and notes them
        // to go up (send 5). They are not on the card yet.
        title[12] = 0x77;
        title[30] = 0x78;
        let mut noted = Vec::new();
        for (at, n) in changed_runs(&title, &cpu) {
            cpu[at..at + n].copy_from_slice(&title[at..at + n]);
            noted.push((at, at + n, 5u64));
        }
        // A's pieces are fetched after send 4, before send 5: the fetch
        // holds A's bytes and the card's old bytes at 12 and 30.
        let fetched = card.clone();
        let fetched_after = 4u64;
        // Send 5 goes up behind it.
        for &(a, b, _) in &noted {
            card[a..b].copy_from_slice(&cpu[a..b]);
        }
        // The merge leaves out what went up after the fetch.
        let skip: Vec<(usize, usize)> = noted
            .iter()
            .filter(|s| s.2 > fetched_after)
            .map(|s| (s.0, s.1))
            .collect();
        let mut changed = false;
        for (a, b) in outside(0, N, skip) {
            let mut t = title[a..b].to_vec();
            changed |= merge_piece(&fetched[a..b], &mut cpu[a..b], &mut t);
            title[a..b].copy_from_slice(&t);
        }
        assert!(changed);
        // A's bytes arrived; the title's two writes stand, in title memory
        // and on both sides of the copy.
        for at in [10usize, 11, 13] {
            assert_eq!((title[at], cpu[at]), (0xa0, 0xa0));
        }
        assert_eq!((title[12], cpu[12], card[12]), (0x77, 0x77, 0x77));
        assert_eq!((title[30], cpu[30], card[30]), (0x78, 0x78, 0x78));
        assert_eq!(card, cpu);
        assert_eq!(card, title);
        // Without the leaving out, the card's old byte at 30 would have
        // been taken for a shader write and put over the title's.
        let mut wrong_title = title.clone();
        let mut wrong_cpu = cpu.clone();
        merge_piece(&fetched, &mut wrong_cpu, &mut wrong_title);
        assert_eq!(wrong_title[30], base[30]);
    }
}

/// Snapshot memory kept for reuse (already touched, so no page faults).
static POOL: Mutex<SnapshotPool> = Mutex::new(SnapshotPool { buffers: Vec::new(), bytes: 0 });

/// The snapshot buffers kept, shared by the submitting and worker threads:
/// kept in order so a checkout is a binary search and a return an insert,
/// not a scan and a sort under the lock.
#[derive(Default)]
struct SnapshotPool {
    /// Descending capacity order, preserved on insertion and removal.
    buffers: Vec<Vec<u8>>,
    /// The capacities of `buffers`, summed.
    bytes: usize,
}

impl SnapshotPool {
    /// The smallest buffer with room for `n` bytes and at most four times
    /// that (or 1 MiB).
    fn take(&mut self, n: usize) -> Option<Vec<u8>> {
        let most = n.saturating_mul(4).max(1 << 20);
        let i = self.buffers.partition_point(|v| v.capacity() >= n).checked_sub(1)?;
        if self.buffers[i].capacity() > most {
            return None;
        }
        let v = self.buffers.remove(i);
        self.bytes -= v.capacity();
        Some(v)
    }

    fn put(&mut self, v: Vec<u8>) {
        let capacity = v.capacity();
        let i = self.buffers.partition_point(|b| b.capacity() >= capacity);
        self.buffers.insert(i, v);
        self.bytes += capacity;
    }

    /// Keeps at most `count` buffers, the largest, and of those the largest
    /// one and the next ones up to `most` bytes in all; returns the others.
    fn keep_largest(&mut self, count: usize, most: usize) -> Vec<Vec<u8>> {
        if self.buffers.len() <= count && self.bytes <= most {
            return Vec::new();
        }
        let (mut keep, mut bytes) = (0, 0usize);
        for v in self.buffers.iter().take(count) {
            let next = bytes.saturating_add(v.capacity());
            if keep > 0 && next > most {
                break;
            }
            keep += 1;
            bytes = next;
        }
        self.bytes = bytes;
        self.buffers.split_off(keep)
    }
}

/// An empty buffer with room for `n` bytes, from the pool if it has one
/// of about that size: a small copy's snapshot took the 174 MB buffer kept
/// for the big heap's, which then got another, until eight of them were
/// reserved (1.4 GB in run 24). A miss allocates outside the lock.
fn pooled(n: usize) -> Vec<u8> {
    let reused = POOL.lock().unwrap_or_else(|e| e.into_inner()).take(n);
    let mut v = reused.unwrap_or_else(|| Vec::with_capacity(n));
    v.clear();
    v
}

/// Returns a snapshot buffer to the pool: at most 8 kept, the largest, and
/// of those the largest one and the next ones up to `KEPT` bytes in all.
fn give_back(v: Vec<u8>) {
    const KEPT: usize = 512 << 20;
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    pool.put(v);
    let gone = pool.keep_largest(8, KEPT);
    // (Given back to the kernel without the lock.)
    drop(pool);
    drop(gone);
}

#[cfg(test)]
mod pool_tests {
    use super::*;

    fn sizes(pool: &[Vec<u8>]) -> Vec<usize> {
        pool.iter().map(Vec::capacity).collect()
    }

    fn pool_with_sizes(mib: &[usize]) -> SnapshotPool {
        let mut pool = SnapshotPool::default();
        for &n in mib {
            pool.put(Vec::with_capacity(n << 20));
        }
        pool
    }

    #[test]
    fn reuse_takes_the_smallest_fit_and_tracks_capacity() {
        let mut pool = pool_with_sizes(&[8, 1, 4, 2, 4]);
        assert!(pool.take(9 << 20).is_none());
        assert_eq!(pool.take(3 << 20).unwrap().capacity(), 4 << 20);
        assert_eq!(pool.take(5 << 20).unwrap().capacity(), 8 << 20);
        assert_eq!(sizes(&pool.buffers), [4 << 20, 2 << 20, 1 << 20]);
        assert_eq!(pool.bytes, 7 << 20);
        assert_eq!(pool.take(1).unwrap().capacity(), 1 << 20);
        assert!(pool.take(1).is_none());
        assert_eq!(pool.bytes, 6 << 20);
    }

    #[test]
    fn returns_obey_size_and_count_limits() {
        let mut pool = pool_with_sizes(&[8, 2, 4, 1]);
        assert!(pool.keep_largest(4, 16 << 20).is_empty());
        assert_eq!(pool.bytes, 15 << 20);
        assert_eq!(sizes(&pool.keep_largest(2, 16 << 20)), [2 << 20, 1 << 20]);
        assert_eq!(pool.bytes, 12 << 20);
        assert_eq!(sizes(&pool.keep_largest(2, 7 << 20)), [4 << 20]);
        assert_eq!(pool.bytes, 8 << 20);
        assert_eq!(sizes(&pool.keep_largest(0, 7 << 20)), [8 << 20]);
        assert!(pool.buffers.is_empty());
        assert_eq!(pool.bytes, 0);
    }

    #[test]
    fn the_largest_buffer_is_kept_even_past_the_limit() {
        let mut pool = pool_with_sizes(&[600, 1]);
        assert_eq!(sizes(&pool.keep_largest(8, 512 << 20)), [1 << 20]);
        assert_eq!(sizes(&pool.buffers), [600 << 20]);
        assert_eq!(pool.bytes, 600 << 20);
    }
}

const NOT_WATCHED: u8 = 2;

// Fixed-size equality compiles to two SIMD comparisons on Windows x64.
// Only the first or last unequal chunk needs a byte-wise search.
const DIFF_CHUNK: usize = 32;

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn first_difference_avx2(a: &[u8], b: &[u8]) -> Option<usize> {
    use std::arch::x86_64::*;
    let len = a.len().min(b.len());
    let (ap, bp) = (a.as_ptr(), b.as_ptr());
    let mut i = 0usize;
    while i + 32 <= len {
        let va = unsafe { _mm256_loadu_si256(ap.add(i) as *const __m256i) };
        let vb = unsafe { _mm256_loadu_si256(bp.add(i) as *const __m256i) };
        let mask = _mm256_movemask_epi8(_mm256_cmpeq_epi8(va, vb)) as u32;
        if mask != u32::MAX {
            return Some(i + (!mask).trailing_zeros() as usize);
        }
        i += 32;
    }
    a[i..len]
        .iter()
        .zip(&b[i..len])
        .position(|(x, y)| x != y)
        .map(|j| i + j)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn last_difference_avx2(a: &[u8], b: &[u8]) -> Option<usize> {
    use std::arch::x86_64::*;
    let len = a.len().min(b.len());
    let tail = len & 31;
    let body = len - tail;
    if let Some(j) = a[body..len]
        .iter()
        .zip(&b[body..len])
        .rposition(|(x, y)| x != y)
    {
        return Some(body + j);
    }
    let (ap, bp) = (a.as_ptr(), b.as_ptr());
    let mut i = body;
    while i >= 32 {
        i -= 32;
        let va = unsafe { _mm256_loadu_si256(ap.add(i) as *const __m256i) };
        let vb = unsafe { _mm256_loadu_si256(bp.add(i) as *const __m256i) };
        let mask = _mm256_movemask_epi8(_mm256_cmpeq_epi8(va, vb)) as u32;
        if mask != u32::MAX {
            return Some(i + 31 - (!mask).leading_zeros() as usize);
        }
    }
    None
}

/// Where `a` and `b` first differ within their common length.
fn first_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") && a.len().min(b.len()) >= 32 {
        // SAFETY: AVX2 checked at runtime.
        return unsafe { first_difference_avx2(a, b) };
    }
    let len = a.len().min(b.len());
    let (a_chunks, a_tail) = a[..len].as_chunks::<DIFF_CHUNK>();
    let (b_chunks, b_tail) = b[..len].as_chunks::<DIFF_CHUNK>();
    let (offset, a, b) = match a_chunks.iter().zip(b_chunks).position(|(x, y)| x != y) {
        Some(i) => (i * DIFF_CHUNK, &a_chunks[i][..], &b_chunks[i][..]),
        None => (len - a_tail.len(), a_tail, b_tail),
    };
    a.iter()
        .zip(b)
        .position(|(x, y)| x != y)
        .map(|i| offset + i)
}

/// Where `a` and `b` last differ within their common length.
fn last_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") && a.len().min(b.len()) >= 32 {
        // SAFETY: AVX2 checked at runtime.
        return unsafe { last_difference_avx2(a, b) };
    }
    let len = a.len().min(b.len());
    let (a_chunks, a_tail) = a[..len].as_chunks::<DIFF_CHUNK>();
    let (b_chunks, b_tail) = b[..len].as_chunks::<DIFF_CHUNK>();
    if let Some(i) = a_tail.iter().zip(b_tail).rposition(|(x, y)| x != y) {
        return Some(len - a_tail.len() + i);
    }
    let chunk = a_chunks.iter().zip(b_chunks).rposition(|(x, y)| x != y)?;
    a_chunks[chunk]
        .iter()
        .zip(&b_chunks[chunk])
        .rposition(|(x, y)| x != y)
        .map(|i| chunk * DIFF_CHUNK + i)
}

#[cfg(test)]
mod simd_tests {
    use super::{changed_runs, changed_spans, diff_copy_spans, diff_copy_spans_at, merge_piece};

    fn merge_piece_scalar(now: &[u8], held: &mut [u8], title: &mut [u8]) -> bool {
        let mut differs = 0u8;
        for ((n, h), t) in now.iter().zip(held.iter_mut()).zip(title.iter_mut()) {
            let wrote = if *n != *h { 0xffu8 } else { 0 };
            let merged = (*t & !wrote) | (*n & wrote);
            differs |= merged ^ *t;
            *t = merged;
            *h = (*h & !wrote) | (*n & wrote);
        }
        differs != 0
    }

    fn changed_runs_scalar(now: &[u8], was: &[u8]) -> Vec<(usize, usize)> {
        let n = now.len().min(was.len());
        let mut runs = Vec::new();
        let mut i = 0;
        while i < n {
            while i < n && now[i] == was[i] {
                i += 1;
            }
            if i >= n {
                break;
            }
            let first = i;
            while i < n && now[i] != was[i] {
                i += 1;
            }
            runs.push((first, i - first));
        }
        runs
    }

    #[test]
    fn merge_piece_simd_matches_scalar() {
        for len in [0, 1, 15, 31, 32, 33, 63, 64, 65, 127, 257, 4099] {
            let mut now = vec![0u8; len];
            let mut held_a = vec![0u8; len];
            let mut title_a = vec![0u8; len];
            for i in 0..len {
                let h = (i.wrapping_mul(37) & 0xff) as u8;
                held_a[i] = h;
                now[i] = if i % 19 == 0 || (i >= 30 && i <= 35) || (i >= 95 && i <= 129) {
                    h.wrapping_add(1)
                } else {
                    h
                };
                title_a[i] = if i % 7 == 0 { h.wrapping_add(3) } else { h };
            }
            let mut held_b = held_a.clone();
            let mut title_b = title_a.clone();
            let got = merge_piece(&now, &mut held_a, &mut title_a);
            let want = merge_piece_scalar(&now, &mut held_b, &mut title_b);
            assert_eq!(got, want, "len {len}");
            assert_eq!(held_a, held_b, "held len {len}");
            assert_eq!(title_a, title_b, "title len {len}");
        }
    }

    #[test]
    fn diff_copy_spans_and_changed_runs_match_scalar() {
        for len in [0, 1, 31, 32, 33, 255, 256, 257, 1536, 4096, 4129] {
            let now: Vec<u8> = (0..len).map(|i| ((i * 13 + 7) & 0xff) as u8).collect();
            let mut was = now.clone();
            for pos in [0, 1, 31, 32, 33, 63, 64, 255, 256, 1300, 1301, 4095, 4128] {
                if pos < len {
                    was[pos] ^= 0x5a;
                }
            }
            assert_eq!(
                changed_runs(&now, &was),
                changed_runs_scalar(&now, &was),
                "runs len {len}"
            );
            let want_spans = changed_spans(&now, &was);
            let mut was_copy = was.clone();
            let mut got_spans = Vec::new();
            diff_copy_spans(&now, &mut was_copy, &mut got_spans);
            assert_eq!(got_spans, want_spans, "spans len {len}");
            assert_eq!(was_copy, now, "copied bytes len {len}");
        }
    }

    #[test]
    fn diff_copy_spans_at_chunked_matches_changed_spans_across_64k_boundary() {
        const CHUNK: usize = 64 * 1024;
        let len = 131_072 + 500;
        let now: Vec<u8> = (0..len).map(|i| ((i * 29 + 11) & 0xff) as u8).collect();
        let mut was = now.clone();
        // Changes right before and after 65_536 (within JOIN = 1024),
        // separated by > JOIN across 131_072, plus tail and start.
        for pos in [
            7,
            65_536 - 512,
            65_536 - 3,
            65_536,
            65_536 + 500,
            131_072 - 2048,
            131_072 + 300,
            len - 1,
        ] {
            was[pos] ^= 0x5a;
        }
        let want_spans = changed_spans(&now, &was);
        let mut was_copy = was.clone();
        let mut got_spans = Vec::new();
        let mut off = 0;
        while off < len {
            let step = (len - off).min(CHUNK);
            diff_copy_spans_at(
                &now[off..off + step],
                &mut was_copy[off..off + step],
                off,
                &mut got_spans,
            );
            off += step;
        }
        assert_eq!(got_spans, want_spans);
        assert_eq!(was_copy, now);
    }
}

/// Cuts backwards to a piece boundary inside the span being scanned. The
/// first cut of a span that does not start on a piece is the span's start:
/// subtracting its offset into the piece would run below it (and wrap).
/// After Kelvaroq 0009-shadow-compare (GPL-3.0).
fn scan_boundary(start: usize, from: usize, at: usize) -> usize {
    at.saturating_sub((start + at) % PIECE).max(from)
}

#[cfg(test)]
mod difference_tests {
    use super::{PIECE, first_difference, last_difference, scan_boundary};

    /// Spans that start inside a piece (a buffer at an odd address, a scan
    /// that begins part way) are cut on piece boundaries, the first cut at
    /// the span's own start, with no wrap below it.
    #[test]
    fn unaligned_parallel_scan_covers_the_first_piece() {
        let span = 48 << 20;
        for start in [0, 1, 31, PIECE - 1] {
            for from in [0, 1, 31, PIECE - 1, PIECE + 3] {
                let end = from + span;
                let cuts = [
                    scan_boundary(start, from, from),
                    scan_boundary(start, from, from + span / 3),
                    scan_boundary(start, from, from + 2 * span / 3),
                    end,
                ];
                assert_eq!(cuts[0], from);
                assert!(cuts.windows(2).all(|pair| pair[0] < pair[1]));
                assert_eq!((start + cuts[1]) % PIECE, 0);
                assert_eq!((start + cuts[2]) % PIECE, 0);
            }
        }
    }

    /// The chunk searches agree with a byte-wise scan across chunk boundaries.
    #[test]
    fn differences_are_found_as_byte_by_byte() {
        let base: Vec<u8> = (0..98u32).map(|i| (i * 7 + 3) as u8).collect();
        for len in [0, 1, 31, 32, 33, 63, 64, 65, 97] {
            let a = &base[1..1 + len];
            let same = a.to_vec();
            assert_eq!(first_difference(&same, a), None);
            assert_eq!(last_difference(&same, a), None);
            for at in 0..len {
                for other in at..len {
                    let mut b = a.to_vec();
                    b[at] ^= 0x80;
                    b[other] ^= 0x01;
                    let first = a.iter().zip(&b).position(|(x, y)| x != y);
                    let last = a.iter().zip(&b).rposition(|(x, y)| x != y);
                    assert_eq!(first_difference(a, &b), first, "{len} {at} {other}");
                    assert_eq!(last_difference(a, &b), last, "{len} {at} {other}");
                }
            }
        }
    }

    #[test]
    fn differences_ignore_bytes_past_the_shorter_slice() {
        let a = [0; 65];
        let mut b = [0; 67];
        b[65] = 1;
        assert_eq!(first_difference(&a, &b), None);
        assert_eq!(last_difference(&b, &a), None);
        b[32] = 1;
        b[64] = 1;
        assert_eq!(first_difference(&b, &a), Some(32));
        assert_eq!(last_difference(&a, &b), Some(64));
    }
}

/// The unit shader writes are looked for and put back in.
const PIECE: usize = 64 << 10;

/// Copies `len` bytes, on several threads if they are many: a snapshot of
/// the world's big heap is 100-170 MB per submission, 2-4 GB a frame, and
/// one thread copies some 8 GB/s.
///
/// # Safety
/// Both ranges are valid for `len` bytes and do not overlap.
unsafe fn copy_wide(src: *const u8, dst: *mut u8, len: usize) {
    const PER_THREAD: usize = 16 << 20;
    let threads = (len / PER_THREAD).clamp(1, 6);
    if threads == 1 {
        // SAFETY: the caller's.
        unsafe { stream_copy::copy(src, dst, len) };
        return;
    }
    let (src, dst, each) = (src as usize, dst as usize, len.div_ceil(threads));
    std::thread::scope(|s| {
        for i in 0..threads {
            let at = (i * each).min(len);
            let n = each.min(len - at);
            s.spawn(move || {
                // SAFETY: a part of the caller's ranges.
                unsafe { stream_copy::copy((src + at) as *const u8, (dst + at) as *mut u8, n) };
            });
        }
    });
}

/// Whether the snapshots of a submission's shader-written ranges, and the
/// compare that finds what the shaders wrote, run on several threads
/// across ranges (`VICTORY_WIDE_BACK=1`; off by default).
///
/// Both ran range by range on the submitting thread, a range on several
/// threads only if it was 16 MiB or more. The ranges left on the CPU's side
/// since the big buffers went to the card are small and many: in run 86,
/// 7,024 declared ranges a frame, 375 MB of them compared after the card
/// ran in 563 pieces of work, none of 16 MiB: 51 ms a frame of snapshots
/// and 35 ms of comparing, one thread, bound by one core's memory speed.
///
/// With the switch a submission's snapshots are noted as it is prepared
/// and taken together when its refreshes are done, just before it goes to
/// the card ([`take_snapshots`]), and the compares of everything declared
/// run together after the card ([`find_all`]), both cut into pieces of
/// work of about 1 MiB for a few threads that are kept ([`wide`]). The
/// bytes taken and the bytes compared are the same ones: a range's bytes
/// cannot change between the moment it is declared and the end of the
/// preparing (a declared range is left alone by every refresh, the title's
/// own copies write title memory and not the copy, and the card runs the
/// lists only afterwards).
pub(crate) fn wide_back() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // On by default; `VICTORY_WIDE_BACK=0` turns it off.
    *ON.get_or_init(|| std::env::var_os("VICTORY_WIDE_BACK").is_none_or(|v| v != "0"))
}

type Job = Box<dyn FnOnce() + Send>;

/// Threads kept for [`wide`]: what they are to do, and the word that there
/// is something.
struct Workers {
    jobs: Mutex<std::collections::VecDeque<Job>>,
    more: std::sync::Condvar,
    threads: usize,
}

thread_local! {
    /// (Neptune) Whether this thread is the one that copies back (`crate::host`'s relay):
    /// its jobs go to kept threads of its own.
    static BACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// (Neptune) This thread is the one that copies back: see [`workers`].
pub(crate) fn wide_for_back() {
    BACK.with(|back| back.set(true));
}

/// The kept threads for this thread's jobs. (Neptune) Two sets: the submitting thread's
/// refreshes and merges under shader writes, and the copy-back's merges. In one line of
/// jobs the submitting thread's waited behind the copy-back's, and it stood waiting for the
/// kept threads an eighth of its time.
/// Number of worker threads in the current thread's pool (`wide_run`).
pub(crate) fn wide_threads() -> usize {
    workers().threads
}

fn workers() -> &'static Workers {
    static WORKERS: [std::sync::OnceLock<Workers>; 2] = [const { std::sync::OnceLock::new() }; 2];
    static STARTED: [std::sync::Once; 2] = [const { std::sync::Once::new() }; 2];
    let which = usize::from(BACK.with(std::cell::Cell::get));
    let workers = WORKERS[which].get_or_init(|| {
        // `VICTORY_WIDE_THREADS=<n>` sets the submitting thread's number (2-24); the
        // copy-back gets half as many.
        let n = std::env::var("VICTORY_WIDE_THREADS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .map_or_else(
                || {
                    std::thread::available_parallelism()
                        .map_or(4, |n| n.get() / 4)
                        .clamp(2, 6)
                },
                |n| n.clamp(2, 24),
            );
        let threads = if which == 1 { (n / 2).max(2) } else { n };
        Workers {
            jobs: Mutex::new(std::collections::VecDeque::new()),
            more: std::sync::Condvar::new(),
            threads,
        }
    });
    STARTED[which].call_once(|| {
        for i in 0..workers.threads {
            let _ = std::thread::Builder::new()
                .name(format!("victory-wide-{which}-{i}"))
                .spawn(move || {
                    crate::cores::keep_helper_on_fast_cores();
                    let workers = WORKERS[which].get().expect("made above");
                    loop {
                        let job = {
                            let mut jobs = workers.jobs.lock().unwrap_or_else(|e| e.into_inner());
                            loop {
                                if let Some(job) = jobs.pop_front() {
                                    break job;
                                }
                                jobs = workers.more.wait(jobs).unwrap_or_else(|e| e.into_inner());
                            }
                        };
                        job();
                    }
                });
        }
    });
    workers
}

thread_local! {
    static IN_WIDE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct WideGuard(bool);

impl WideGuard {
    fn enter() -> Self {
        Self(IN_WIDE.with(|c| c.replace(true)))
    }
}

impl Drop for WideGuard {
    fn drop(&mut self) {
        IN_WIDE.with(|c| c.set(self.0));
    }
}

fn in_wide() -> bool {
    IN_WIDE.with(|c| c.get())
}

/// Runs `f` as a job of [`wide_chunks`] runs: wide work it asks for runs
/// on this thread (`crate::tex_early`'s checks, which ran in `wide_chunks`).
pub(crate) fn as_wide_job<R>(f: impl FnOnce() -> R) -> R {
    let _guard = WideGuard::enter();
    f()
}

/// Runs `jobs` on the kept threads and on this one, and returns when all
/// of them are done. The jobs copy and compare memory; they do not panic.
fn wide(jobs: Vec<Job>) {
    if jobs.len() < 2 {
        for job in jobs {
            let _guard = WideGuard::enter();
            job();
        }
        return;
    }
    struct Wait {
        left: std::sync::atomic::AtomicUsize,
        done: Mutex<bool>,
        cv: std::sync::Condvar,
    }
    let workers = workers();
    let wait = Arc::new(Wait {
        left: std::sync::atomic::AtomicUsize::new(jobs.len()),
        done: Mutex::new(false),
        cv: std::sync::Condvar::new(),
    });
    #[cfg(test)]
    let scope = lazy::lazy_test_scope_now();
    // (`VICTORY_STAGED_PREP`) The kept threads work for the submission the caller works for.
    let submission = crate::watch::per_submit::on().then(crate::watch::per_submit::current);
    let queued = jobs.len();
    // `VICTORY_WIDE_OWN_JOBS=1`: this call's jobs, which it alone runs itself.
    let own = wide_own::on().then(wide_own::Own::default);
    {
        let mut queue = workers.jobs.lock().unwrap_or_else(|e| e.into_inner());
        for job in jobs {
            let wait = wait.clone();
            let job: Job = Box::new(move || {
                {
                    #[cfg(test)]
                    let _scope = lazy::LazyTestScope::enter(scope);
                    let _entered = submission.map(crate::watch::per_submit::enter);
                    let _guard = WideGuard::enter();
                    job();
                }
                if wait.left.fetch_sub(1, Ordering::AcqRel) == 1 {
                    let mut done = wait.done.lock().unwrap_or_else(|e| e.into_inner());
                    *done = true;
                    wait.cv.notify_all();
                }
            });
            queue.push_back(match &own {
                Some(own) => own.add(job),
                None => job,
            });
        }
    }
    wide_wake::wake(&workers.more, queued, workers.threads);
    loop {
        let job = match &own {
            Some(own) => own.take(),
            None => workers
                .jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop_front(),
        };
        match job {
            Some(job) => job(),
            None => break,
        }
    }
    wide_wake::spin_for_last(&wait.left);
    if wait.left.load(Ordering::Acquire) > 0 {
        let mut done = wait.done.lock().unwrap_or_else(|e| e.into_inner());
        while !*done {
            done = wait.cv.wait(done).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// [`wide`], for the host's own work on host copies (a submission's
/// refreshes, the merge of what shaders wrote to card copies).
pub(crate) fn wide_run(jobs: Vec<Box<dyn FnOnce() + Send>>) {
    wide(jobs);
}

/// Runs `work(start, end)` over `0..total` in chunks of `chunk`, spread across
/// the kept threads and this one via an atomic work-stealing cursor so large
/// batches (thousands of refreshes) do not allocate or lock per item.
pub(crate) fn wide_chunks<F: Fn(usize, usize) + Send + Sync + 'static>(
    total: usize,
    chunk: usize,
    work: F,
) {
    if total == 0 {
        return;
    }
    let chunk = chunk.max(1);
    if total <= chunk {
        let _guard = WideGuard::enter();
        work(0, total);
        return;
    }
    let workers = workers();
    let tasks = (workers.threads + 1).min(total.div_ceil(chunk));
    let next = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let work = Arc::new(work);
    let jobs: Vec<Job> = (0..tasks)
        .map(|_| {
            let (next, work) = (next.clone(), work.clone());
            Box::new(move || {
                loop {
                    let start = next.fetch_add(chunk, Ordering::Relaxed);
                    if start >= total {
                        break;
                    }
                    work(start, (start + chunk).min(total));
                }
            }) as Job
        })
        .collect();
    let _offered = crate::wide_help::offer(&next, total, chunk, work.clone() as Arc<dyn Fn(usize, usize) + Send + Sync>);
    wide(jobs);
}

/// About this many bytes to a piece of work for [`wide`].
const WIDE_JOB: usize = 1 << 20;

/// With [`wide_back`]: the snapshots noted while a submission is prepared
/// (from, to, bytes), taken by [`take_snapshots`].
static SNAPS: Mutex<Vec<(usize, usize, usize)>> = Mutex::new(Vec::new());

/// (Tests) Takes out the notes in [`SNAPS`] from the copy at `data` (`len`
/// bytes), which is going or giving its snapshot back, and fails the test
/// that left them. A submission notes and takes its snapshots under its lock
/// while its lists hold the copy, so a note is never left for a copy that
/// goes; a test that declares writes by hand (`Shadow::writing`) without
/// `take_snapshots` left one for the next submission of any test, which
/// copied from the freed copy into the freed snapshot (0xC0000005 in
/// `take_snapshots`, #78).
#[cfg(test)]
fn no_notes_left(data: *mut u8, len: usize) {
    if data.is_null() {
        return;
    }
    let lo = data as usize;
    let mut snaps = SNAPS.lock().unwrap_or_else(|e| e.into_inner());
    let had = snaps.len();
    snaps.retain(|&(from, _, _)| from < lo || from >= lo + len);
    let left = had - snaps.len();
    drop(snaps);
    assert!(
        left == 0 || std::thread::panicking(),
        "{left} snapshot notes of a copy that is going were never taken: declare writes under \
         the submission lock and take_snapshots() before it goes (#78)"
    );
}

/// With [`wide_back`], when a submission's refreshes are done and before
/// its lists go to the card: takes the snapshots [`Shadow::writing`] noted.
/// Nothing to do without the switch.
pub(crate) fn take_snapshots() {
    let snaps = std::mem::take(&mut *SNAPS.lock().unwrap_or_else(|e| e.into_inner()));
    if snaps.is_empty() {
        return;
    }
    crate::rt_budget::note_snapshots(snaps.iter().map(|&(_, _, len)| len as u64).sum());
    wide(copy_jobs(snaps));
}

/// `copies` (from, to, bytes) as pieces of work of about [`WIDE_JOB`]
/// bytes each: long ones cut, short ones together.
fn copy_jobs(copies: Vec<(usize, usize, usize)>) -> Vec<Job> {
    let mut jobs: Vec<Job> = Vec::new();
    let mut group: Vec<(usize, usize, usize)> = Vec::new();
    let mut bytes = 0;
    let flush = |group: &mut Vec<(usize, usize, usize)>, jobs: &mut Vec<Job>| {
        let group = std::mem::take(group);
        if !group.is_empty() {
            jobs.push(Box::new(move || {
                for (src, dst, len) in group {
                    // SAFETY: the caller's ranges: a host copy's mapping and
                    // its snapshot, which do not overlap.
                    unsafe { stream_copy::copy(src as *const u8, dst as *mut u8, len) };
                }
            }));
        }
    };
    for (src, dst, len) in copies {
        let mut at = 0;
        while at < len {
            let n = (WIDE_JOB - bytes).min(len - at);
            group.push((src + at, dst + at, n));
            at += n;
            bytes += n;
            if bytes >= WIDE_JOB {
                flush(&mut group, &mut jobs);
                bytes = 0;
            }
        }
    }
    flush(&mut group, &mut jobs);
    jobs
}

/// With [`wide_back`]: for each of `work` (a copy not in the card's memory
/// and a range `[address, end)` its shaders may have written, declared and
/// not yet done), the 64 KiB pieces that differ from the snapshot, as
/// [`Shadow::copy_back_with`] takes them; found on several threads.
pub(crate) fn find_all(work: &[(Arc<Shadow>, usize, usize)]) -> Vec<Vec<(usize, usize)>> {
    let scans = work
        .iter()
        .map(|(shadow, address, end)| {
            let (from, to) = shadow.inside(*address, end.saturating_sub(*address));
            // The snapshot's memory stays until the range is done with
            // (`copy_back_done`), which comes after this.
            match shadow
                .before
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
            {
                Some(before) => (
                    shadow.data as usize,
                    before.as_ptr() as usize,
                    shadow.start as usize,
                    from,
                    to,
                ),
                None => (0, 0, 0, 0, 0),
            }
        })
        .collect();
    find_pieces(scans)
}

/// For each of `scans` (where a copy's bytes are, where its snapshot's
/// are, the title address the copy starts at, offsets from and to): the
/// 64 KiB pieces (cut at multiples of 64 KiB of title memory, as
/// [`Shadow::differing`] cuts them) of `[from, to)` whose bytes differ, as
/// (offset, bytes) in order. On several threads ([`wide`]), in pieces of
/// work of about [`WIDE_JOB`] bytes that hold whole pieces.
fn find_pieces(scans: Vec<(usize, usize, usize, usize, usize)>) -> Vec<Vec<(usize, usize)>> {
    // What a job finds: (which scan, its place among that scan's jobs, the
    // pieces).
    type Found = Vec<(usize, usize, Vec<(usize, usize)>)>;
    // A job's part of a scan: the scan, then which and place.
    type Part = (usize, usize, usize, usize, usize, usize, usize);
    let found: Arc<Mutex<Found>> = Arc::default();
    let mut jobs: Vec<Job> = Vec::new();
    let mut group: Vec<Part> = Vec::new();
    let mut bytes = 0;
    let flush = |group: &mut Vec<Part>, jobs: &mut Vec<Job>| {
        let group = std::mem::take(group);
        if group.is_empty() {
            return;
        }
        let found = found.clone();
        jobs.push(Box::new(move || {
            let mut mine: Found = Vec::with_capacity(group.len());
            for (data, before, start, from, to, which, place) in group {
                let mut pieces = Vec::new();
                let mut at = from;
                while at < to {
                    let n = (PIECE - (start + at) % PIECE).min(to - at);
                    // SAFETY: inside the copy's mapping and its snapshot
                    // (which holds the copy's bytes at the copy's offsets);
                    // nothing writes either while a submission's results
                    // are compared.
                    let (now, old) = unsafe {
                        (
                            std::slice::from_raw_parts((data + at) as *const u8, n),
                            std::slice::from_raw_parts((before + at) as *const u8, n),
                        )
                    };
                    if now != old {
                        pieces.push((at, n));
                    }
                    at += n;
                }
                mine.push((which, place, pieces));
            }
            found.lock().unwrap_or_else(|e| e.into_inner()).extend(mine);
        }));
    };
    let count = scans.len();
    for (which, (data, before, start, from, to)) in scans.into_iter().enumerate() {
        let (mut at, mut place) = (from, 0);
        while at < to {
            // Cut where pieces end, so that every job sees whole pieces.
            let room = (WIDE_JOB - bytes).max(PIECE);
            let mut next = (at + room).min(to);
            if next < to {
                next -= (start + next) % PIECE;
                if next <= at {
                    next = (at + PIECE - (start + at) % PIECE).min(to);
                }
            }
            group.push((data, before, start, at, next, which, place));
            bytes += next - at;
            place += 1;
            at = next;
            if bytes >= WIDE_JOB {
                flush(&mut group, &mut jobs);
                bytes = 0;
            }
        }
    }
    flush(&mut group, &mut jobs);
    wide(jobs);
    let mut found = std::mem::take(&mut *found.lock().unwrap_or_else(|e| e.into_inner()));
    found.sort_unstable_by_key(|f| (f.0, f.1));
    let mut out = vec![Vec::new(); count];
    for (which, _, pieces) in found {
        out[which].extend(pieces);
    }
    out
}

/// Since the last frame-rate line, of the shader-written ranges looked for
/// on the CPU (copies not in the card's memory): bytes snapshotted in
/// windows outside buffers and in title buffers' copies; bytes compared in
/// windows, in buffers' copies, and of those in copies of 1 MiB or more;
/// ranges compared in windows and in buffers' copies.
static BACK_CLASS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

/// For the frame-rate line: where the CPU's search for shader writes goes
/// (per frame). A copy of a title buffer can go to the card's memory,
/// where the card does the search (`VICTORY_CARD_BUFFERS_MIN_MB`); a
/// window outside buffers cannot as the code stands.
pub(crate) fn back_line(frames: f64) {
    #[cfg(feature = "mimalloc")]
    crate::heap::log_once();
    crate::cold_skip::line(frames);
    let c: Vec<f64> = BACK_CLASS
        .iter()
        .map(|c| c.swap(0, Ordering::Relaxed) as f64 / frames)
        .collect();
    if c.iter().all(|&v| v == 0.0) {
        return;
    }
    let mb = |v: f64| v / (1 << 20) as f64;
    tracing::info!(
        "shader writes looked for on the CPU per frame: {:.1} MB compared in {:.0} ranges of windows outside buffers ({:.1} MB \
         snapshotted), {:.1} MB in {:.0} ranges of title buffers' copies ({:.1} MB snapshotted), of them {:.1} MB in copies \
         of 1 MiB or more (VICTORY_CARD_BUFFERS_MIN_MB=1 would have the card look there)",
        mb(c[2]),
        c[5],
        mb(c[0]),
        mb(c[3]),
        c[6],
        mb(c[1]),
        mb(c[4]),
    );
}

#[cfg(test)]
mod wide_tests {
    use super::{Job, PIECE, WIDE_JOB, copy_jobs, find_pieces, wide};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Every job runs once, however many there are, and `wide` returns
    /// only when all have.
    #[test]
    fn all_jobs_run_before_wide_returns() {
        for n in [0usize, 1, 2, 7, 300] {
            let ran = Arc::new(AtomicUsize::new(0));
            let jobs: Vec<Job> = (0..n)
                .map(|i| {
                    let ran = ran.clone();
                    Box::new(move || {
                        ran.fetch_add(i + 1, Ordering::Relaxed);
                    }) as Job
                })
                .collect();
            wide(jobs);
            assert_eq!(ran.load(Ordering::Relaxed), n * (n + 1) / 2, "{n} jobs");
        }
    }

    /// Copies cut into jobs copy every byte once: long ones, short ones
    /// and empty ones.
    #[test]
    fn copies_cut_into_jobs_copy_the_same_bytes() {
        let len = 3 * WIDE_JOB + 12345;
        let src: Vec<u8> = (0..len).map(|i| (i * 31 + i / 977) as u8).collect();
        let mut dst = vec![0u8; len];
        let (s, d) = (src.as_ptr() as usize, dst.as_mut_ptr() as usize);
        // Ranges of the buffer, each to the same offsets of the other.
        let cuts = [
            0,
            1,
            1,
            4096,
            70_000,
            WIDE_JOB + 3,
            2 * WIDE_JOB + 3,
            2 * WIDE_JOB + 9,
            len,
        ];
        let copies: Vec<(usize, usize, usize)> = cuts
            .windows(2)
            .map(|w| (s + w[0], d + w[0], w[1] - w[0]))
            .collect();
        let jobs = copy_jobs(copies);
        assert!(jobs.len() >= 3);
        wide(jobs);
        assert!(src == dst);
    }

    /// The pieces found on several threads are the ones a walk piece by
    /// piece finds, for copies that start anywhere in a 64 KiB piece of
    /// title memory and ranges that start and end anywhere.
    #[test]
    fn pieces_found_wide_are_those_found_one_by_one() {
        let len = 5 * WIDE_JOB / 2 + 777;
        let old: Vec<u8> = (0..len).map(|i| (i * 7 + i / 513) as u8).collect();
        let mut now = old.clone();
        // Changes: single bytes at piece edges, a run across two pieces,
        // the last byte, and nothing in between.
        for at in [
            0usize,
            1,
            PIECE - 1,
            PIECE,
            3 * PIECE + 5,
            WIDE_JOB - 1,
            WIDE_JOB,
            WIDE_JOB + PIECE / 2,
            2 * WIDE_JOB + 9,
            len - 1,
        ] {
            now[at] ^= 0x5a;
        }
        for byte in &mut now[9 * PIECE - 40..9 * PIECE + 40] {
            *byte ^= 0x01;
        }
        let (data, before) = (now.as_ptr() as usize, old.as_ptr() as usize);
        let mut scans = Vec::new();
        let mut wanted = Vec::new();
        for start in [0usize, 4096, PIECE - 16, 0xd_b790_df00] {
            for (from, to) in [
                (0, len),
                (0, 1),
                (1, 2),
                (PIECE - 1, PIECE + 1),
                (3 * PIECE, 3 * PIECE),
                (12345, len - 1),
                (WIDE_JOB - 3, 2 * WIDE_JOB + 10),
            ] {
                scans.push((data, before, start, from, to));
                let mut pieces = Vec::new();
                let mut at = from;
                while at < to {
                    let n = (PIECE - (start + at) % PIECE).min(to - at);
                    if now[at..at + n] != old[at..at + n] {
                        pieces.push((at, n));
                    }
                    at += n;
                }
                wanted.push(pieces);
            }
        }
        // A scan of nothing (a range whose snapshot is gone).
        scans.push((0, 0, 0, 0, 0));
        wanted.push(Vec::new());
        assert_eq!(find_pieces(scans), wanted);
    }
}

/// What [`Shadow::copy_back`] does with a piece that differs from the
/// snapshot: `host` is the copy's bytes there, `old` the snapshot's. From
/// the first byte that differs to the last, title memory is read into
/// `title` (scratch, sized to that stretch) by `read` (the stretch's offset
/// in the piece, where to), the GPU's bytes are put in and `host` takes the
/// result. The stretch's offset in the piece and its length if that changed
/// title memory; none if nothing differs or title memory is not there.
/// `runs` takes the runs of the stretch (offsets into `title`, lengths)
/// whose bytes are the GPU's and differ from the title's as read: only
/// those are to be written, so a title write that lands between the read
/// and the write elsewhere in the stretch stays (upstream VIctory #2009).
/// `mask` is scratch.
fn back_piece(
    host: &mut [u8],
    old: &[u8],
    title: &mut Vec<u8>,
    mask: &mut Vec<u8>,
    runs: &mut Vec<(usize, usize)>,
    read: impl FnOnce(usize, &mut [u8]) -> bool,
) -> Option<(usize, usize)> {
    runs.clear();
    // From the first byte that differs to the last: title memory is read
    // and written there only (a shader that sets a few words of a piece
    // cost a read, a walk and a write of all 64 KiB of it).
    let first = first_difference(host, old)?;
    let last = last_difference(host, old).unwrap_or(first);
    let n = last + 1 - first;
    let (host, old) = (&mut host[first..=last], &old[first..=last]);
    title.clear();
    title.resize(n, 0);
    if !read(first, title) {
        return None;
    }
    // Title memory with the GPU's bytes put in; the copy takes the title's
    // bytes in turn.
    // Without a branch, so the loop runs many bytes at a time: the GPU's
    // byte where the copy's byte is not what it was before the submission
    // and the title left its byte as it was, else the title's. (With the
    // two searches above this was 44 ms a frame for 970 pieces.)
    // Where the shader and the title both changed a byte while the GPU ran,
    // the title's stays: the shader computed its byte from the copy's older
    // data (one cleared a bit of a record the title had already replaced,
    // and copying it back broke the title's object: an access violation
    // through 0xffffffff00000000; PalmVIDev e0b70476, VIctory f39c6c2).
    mask.clear();
    mask.resize(n, 0);
    let mut differs = 0u8;
    for (((t, h), o), m) in title
        .iter_mut()
        .zip(host.iter_mut())
        .zip(old)
        .zip(mask.iter_mut())
    {
        let gpu = if (*h != *o) & (*t == *o) { 0xffu8 } else { 0 };
        let merged = (*t & !gpu) | (*h & gpu);
        *m = merged ^ *t;
        differs |= *m;
        *t = merged;
        *h = merged;
    }
    if differs == 0 {
        return None;
    }
    let mut i = 0;
    while i < n {
        while i < n && mask[i] == 0 {
            i += 1;
        }
        let start = i;
        while i < n && mask[i] != 0 {
            i += 1;
        }
        if i > start {
            runs.push((start, i - start));
        }
    }
    Some((first, n))
}

thread_local! {
    /// [`MergePage`]'s buffer between merges on this thread.
    static MERGE_PAGE: std::cell::Cell<Vec<u8>> = const { std::cell::Cell::new(Vec::new()) };
}

/// The page buffer of [`Shadow::merge_under_writes`], taken from the
/// thread and given back to it when dropped (on every return).
struct MergePage(Vec<u8>);

impl MergePage {
    fn take() -> Self {
        MergePage(MERGE_PAGE.with(std::cell::Cell::take))
    }
}

impl Drop for MergePage {
    fn drop(&mut self) {
        let buf = std::mem::take(&mut self.0);
        MERGE_PAGE.with(|cell| cell.set(buf));
    }
}

/// Since the last frame-rate line, of [`Shadow::merge_under_writes`]: pages
/// compared, changed runs put in, and their bytes.
///
/// (Neptune) Then the times it told the caller to settle the flights, by
/// why: memory not write-watched, the journal could not say what was
/// written, more changed runs than the submission may send up, no snapshot.
static MERGED: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

/// [`MERGED`], taken.
pub(crate) fn merged_stats() -> [u64; 7] {
    [0, 1, 2, 3, 4, 5, 6].map(|i| MERGED[i].swap(0, Ordering::Relaxed))
}

/// (Neptune) Whether a refresh of a copy in the card's memory sends up only the bytes that
/// differ from what the copy holds (`VICTORY_COPY_CHANGED=1`; off by default).
///
/// A page counts as written when the kernel says so, and what our own copy-back writes into
/// title memory counts too: some 1,500 pieces of 64 KiB a frame came back from the card,
/// were written into title memory, were found written by the next refresh, were copied into
/// the copy that already held them, were sent up to the card that had made them, and were
/// hashed there again. With the switch the title's bytes are read beside the copy and only
/// the stretches that differ go in and up. What also changes: title bytes written again
/// with the value the copy holds do not go up over what a shader has written there since.
pub(crate) fn copy_changed() -> bool {
    #[cfg(test)]
    if let Some(on) = run_lean::COPY_CHANGED_IN_TEST.with(std::cell::Cell::get) {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_COPY_CHANGED").is_some_and(|v| v == "1"))
}

/// (fps-neptune) `VICTORY_COPY_COALESCE=<bytes>` (0, off, by default; 256 suggested): changed
/// runs of one refresh that lie fewer bytes apart than this are sent up as one range. The bytes
/// between them are the same on the CPU side and the card (nothing of the stretch is being written
/// by shaders: `update` cut those ranges out), so sending them again changes nothing; what it saves
/// is ranges (27,661 a frame for 51 MB in run main-neptune-2258).
/// Live: the in-game menu may change it between refreshes (each refresh's runs are joined with
/// one value; any value sends the same bytes).
fn copy_coalesce_gap() -> usize {
    static GAP: victory_core::settings::Live =
        victory_core::settings::Live::new("VICTORY_COPY_COALESCE", |v| {
            v.and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0) as u64
        });
    GAP.get() as usize
}

/// `runs` (offset, bytes; in order) with those at most `gap` bytes apart joined.
#[cfg(test)]
pub(crate) fn coalesce_runs_for_bench(runs: &[(usize, usize)]) -> Vec<(usize, usize)> {
    coalesce_runs(runs, copy_coalesce_gap())
}

fn coalesce_runs(runs: &[(usize, usize)], gap: usize) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::with_capacity(runs.len());
    for &(r, m) in runs {
        match out.last_mut() {
            Some(last) if gap > 0 && r <= last.0 + last.1 + gap => {
                last.1 = (r + m).max(last.0 + last.1) - last.0
            }
            _ => out.push((r, m)),
        }
    }
    out
}

#[cfg(test)]
mod coalesce_tests {
    use super::coalesce_runs;

    #[test]
    fn zero_gap_changes_nothing() {
        let runs = [(0, 4), (8, 4), (100, 4)];
        assert_eq!(coalesce_runs(&runs, 0), runs.to_vec());
    }

    #[test]
    fn near_runs_join_far_ones_stay() {
        let runs = [(0, 4), (8, 4), (100, 4), (300, 4)];
        assert_eq!(coalesce_runs(&runs, 16), vec![(0, 12), (100, 4), (300, 4)]);
        assert_eq!(coalesce_runs(&runs, 100), vec![(0, 104), (300, 4)]);
    }

    #[test]
    fn touching_and_contained_runs() {
        assert_eq!(coalesce_runs(&[(0, 8), (8, 4), (2, 2)], 1), vec![(0, 12)]);
    }
}

/// (Neptune) Whether windows outside buffers with a card side keep no CPU side
/// (`VICTORY_CARD_WINDOW_UPLOAD=1`; off by default): the pages the title changed are copied
/// at refresh into pooled upload memory (`crate::windowup`) and sent from there. Such a
/// window ("transient") cannot be written by shaders: a buffer is not folded into one, and a
/// declared shader write to one is counted and logged as an error.
pub(crate) fn window_upload() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_CARD_WINDOW_UPLOAD").is_some_and(|v| v == "1"))
}

/// Transient windows alive, buffers not folded into one, shader writes declared to one.
pub(crate) static TRANSIENT: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Pages the copy-back told their copy it holds (`crate::watch::quiet_back`).
static QUIET_BACK: AtomicU64 = AtomicU64::new(0);

/// Writes of the copy-back that went through a view of our own.
static QUIET_BACK_VIEWS: AtomicU64 = AtomicU64::new(0);

/// [`QUIET_BACK`] and [`QUIET_BACK_VIEWS`], taken.
pub(crate) fn quiet_back_stats() -> [u64; 2] {
    [
        QUIET_BACK.swap(0, Ordering::Relaxed),
        QUIET_BACK_VIEWS.swap(0, Ordering::Relaxed),
    ]
}

/// Bytes read for refreshes with [`copy_changed`], and those of them that differed.
static COPY_CHANGED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// [`COPY_CHANGED`], taken.
pub(crate) fn copy_changed_stats() -> [u64; 2] {
    [0, 1].map(|i| COPY_CHANGED[i].swap(0, Ordering::Relaxed))
}

/// Adds the 4 KiB pages of `page` named by `mask` to the byte run being built (`run`), which
/// grows where they follow it and goes to `done` where they do not.
fn extend_runs(
    run: &mut Option<(usize, usize)>,
    done: &mut Vec<(usize, usize)>,
    page: usize,
    mask: u16,
) {
    const SUB: usize = 4096;
    for k in (0..16).filter(|k| mask >> k & 1 == 1) {
        let (a, b) = (page * PAGE + k * SUB, page * PAGE + (k + 1) * SUB);
        match run {
            Some((_, e)) if *e == a => *e = b,
            _ => done.extend(run.replace((a, b))),
        }
    }
}

/// Contiguous 4 KiB byte sub-ranges of `page` named by `mask` (or the whole
/// 64 KiB page when `mask` is `None`), clamped to `[a, e)`.
fn mask_sub_ranges(page: usize, mask: Option<u16>, a: usize, e: usize) -> Vec<(usize, usize)> {
    match mask {
        Some(m) => {
            let (mut run, mut out) = (None, Vec::new());
            extend_runs(&mut run, &mut out, page, m);
            out.extend(run);
            out.into_iter()
                .filter_map(|(lo, hi)| {
                    let (lo, hi) = (lo.max(a), hi.min(e));
                    (lo < hi).then_some((lo, hi))
                })
                .collect()
        }
        None => {
            let (lo, hi) = ((page * PAGE).max(a), ((page + 1) * PAGE).min(e));
            if lo < hi { vec![(lo, hi)] } else { Vec::new() }
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn diff_copy_spans_avx2(
    now: &[u8],
    was: &mut [u8],
    base: usize,
    runs: &mut Vec<(usize, usize)>,
) {
    use std::arch::x86_64::*;
    const STEP: usize = 256;
    const JOIN: usize = 1024;
    let n = now.len().min(was.len());
    let (np, wp) = (now.as_ptr(), was.as_mut_ptr());
    let mut i = 0usize;
    while i < n {
        let e = (i + STEP).min(n);
        let mut dirty = false;
        let mut j = i;
        while j + 32 <= e {
            let vn = unsafe { _mm256_loadu_si256(np.add(j) as *const __m256i) };
            let vw = unsafe { _mm256_loadu_si256(wp.add(j) as *const __m256i) };
            if _mm256_movemask_epi8(_mm256_cmpeq_epi8(vn, vw)) != -1i32 {
                unsafe { _mm256_storeu_si256(wp.add(j) as *mut __m256i, vn) };
                dirty = true;
            }
            j += 32;
        }
        if j < e && now[j..e] != was[j..e] {
            was[j..e].copy_from_slice(&now[j..e]);
            dirty = true;
        }
        if dirty {
            let at = base + i;
            let end = base + e;
            match runs.last_mut() {
                Some(last) if at <= last.0 + last.1 + JOIN => last.1 = end - last.0,
                _ => runs.push((at, e - i)),
            }
        }
        i = e;
    }
}

/// Fused single-pass diff and copy for a chunk starting at offset `base`:
/// updates every differing 256-byte step of `was` from `now` and appends
/// changed runs (joined within 1 KiB, including across chunk boundaries)
/// into `runs`. Avoids the double-scan + separate `copy_from_slice` of
/// `changed_spans`.
fn diff_copy_spans_at(now: &[u8], was: &mut [u8], base: usize, runs: &mut Vec<(usize, usize)>) {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") && now.len().min(was.len()) >= 32 {
        // SAFETY: AVX2 checked at runtime.
        unsafe { diff_copy_spans_avx2(now, was, base, runs) };
        return;
    }
    const STEP: usize = 256;
    const JOIN: usize = 1024;
    let n = now.len().min(was.len());
    let mut i = 0;
    while i < n {
        let e = (i + STEP).min(n);
        if now[i..e] != was[i..e] {
            was[i..e].copy_from_slice(&now[i..e]);
            let at = base + i;
            let end = base + e;
            match runs.last_mut() {
                Some(last) if at <= last.0 + last.1 + JOIN => last.1 = end - last.0,
                _ => runs.push((at, e - i)),
            }
        }
        i = e;
    }
}

#[cfg(test)]
fn diff_copy_spans(now: &[u8], was: &mut [u8], runs: &mut Vec<(usize, usize)>) {
    runs.clear();
    diff_copy_spans_at(now, was, 0, runs);
}

/// Where `now` differs from `was`, as runs (offset, bytes) in steps of 256 bytes; runs
/// less than 1 KiB apart are one.
#[cfg(test)]
fn changed_spans(now: &[u8], was: &[u8]) -> Vec<(usize, usize)> {
    const STEP: usize = 256;
    const JOIN: usize = 1024;
    let n = now.len().min(was.len());
    let mut runs: Vec<(usize, usize)> = Vec::new();
    if now[..n] == was[..n] {
        return runs;
    }
    let mut i = 0;
    while i < n {
        let e = (i + STEP).min(n);
        if now[i..e] != was[i..e] {
            match runs.last_mut() {
                Some(last) if i <= last.0 + last.1 + JOIN => last.1 = e - last.0,
                _ => runs.push((i, e - i)),
            }
        }
        i = e;
    }
    runs
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn changed_runs_avx2(now: &[u8], was: &[u8]) -> Vec<(usize, usize)> {
    use std::arch::x86_64::*;
    let n = now.len().min(was.len());
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let (np, wp) = (now.as_ptr(), was.as_ptr());
    let mut i = 0usize;
    let mut open: Option<usize> = None;
    while i + 32 <= n {
        let vn = unsafe { _mm256_loadu_si256(np.add(i) as *const __m256i) };
        let vw = unsafe { _mm256_loadu_si256(wp.add(i) as *const __m256i) };
        let diff = !(_mm256_movemask_epi8(_mm256_cmpeq_epi8(vn, vw)) as u32);
        if diff == 0 {
            if let Some(first) = open.take() {
                runs.push((first, i - first));
            }
        } else if diff == u32::MAX {
            if open.is_none() {
                open = Some(i);
            }
        } else {
            let mut m = diff;
            let mut bit = 0u32;
            while bit < 32 {
                if let Some(first) = open {
                    let ones = (!m).trailing_zeros().min(32 - bit);
                    bit += ones;
                    m = m.checked_shr(ones).unwrap_or(0);
                    if bit < 32 {
                        runs.push((first, i + bit as usize - first));
                        open = None;
                    }
                } else {
                    let zeros = m.trailing_zeros().min(32 - bit);
                    bit += zeros;
                    m = m.checked_shr(zeros).unwrap_or(0);
                    if bit < 32 {
                        open = Some(i + bit as usize);
                    }
                }
            }
        }
        i += 32;
    }
    while i < n {
        if now[i] != was[i] {
            if open.is_none() {
                open = Some(i);
            }
        } else if let Some(first) = open.take() {
            runs.push((first, i - first));
        }
        i += 1;
    }
    if let Some(first) = open {
        runs.push((first, n - first));
    }
    runs
}

/// The runs of bytes where `now` differs from `was` (of one length), as
/// (offset, bytes) in order: every differing byte is in a run and no equal
/// byte is.
fn changed_runs(now: &[u8], was: &[u8]) -> Vec<(usize, usize)> {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") && now.len().min(was.len()) >= 32 {
        // SAFETY: AVX2 checked at runtime.
        return unsafe { changed_runs_avx2(now, was) };
    }
    let n = now.len().min(was.len());
    let mut runs = Vec::new();
    // (Neptune) Nothing differs, the usual answer: one comparison of the whole.
    if now[..n] == was[..n] {
        return runs;
    }
    let mut i = 0;
    while i < n {
        // Equal bytes, eight at a time while they last.
        while i + 8 <= n && now[i..i + 8] == was[i..i + 8] {
            i += 8;
        }
        while i < n && now[i] == was[i] {
            i += 1;
        }
        if i >= n {
            break;
        }
        let first = i;
        while i < n && now[i] != was[i] {
            i += 1;
        }
        runs.push((first, i - first));
    }
    runs
}

/// (Neptune) Whether the title's changed bytes under flights' shader writes
/// go up to a copy in the card's memory as whole 32-bit words
/// (`VICTORY_UNDER_WRITES_WORDS=1`; off by default).
///
/// The first scene's title rewrites 26,000-33,000 runs a frame there, about
/// two bytes each and some 400 to a page (runs ve44, ve45): numbers that
/// move a little, of which the low bytes change and the high ones stay.
/// Each run was a copy of its own on the card, and with more than
/// `VICTORY_UNDER_WRITES_RUNS` of them in a submission the flights were
/// settled. Widened to the words they lie in, runs of neighbouring numbers
/// touch and are one.
///
/// What it changes: the bytes a run is widened by are the title's, as the
/// copy's CPU side holds them (the title did not change them), and they go
/// up with the run. A shader's write to them is undone only if a flight in
/// the air wrote the very word the title also wrote, and a word that is
/// half the title's and half a shader's is no value either way.
pub(crate) fn under_writes_words() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_UNDER_WRITES_WORDS").is_some_and(|v| v == "1"))
}

/// (Neptune) `runs` (offset, bytes; in order, as [`changed_runs`] gives
/// them) of a stretch of `n` bytes of title memory from `address` on,
/// widened to the 32-bit words of title memory they lie in (cut to the
/// stretch) and joined where they then touch or overlap.
fn widen_to_words(address: usize, n: usize, runs: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::with_capacity(runs.len());
    for (at, bytes) in runs {
        let from = ((address + at) & !3).max(address) - address;
        let to = ((address + at + bytes + 3) & !3).min(address + n) - address;
        match out.last_mut() {
            Some(last) if from <= last.0 + last.1 => last.1 = last.1.max(to - last.0),
            _ => out.push((from, to - from)),
        }
    }
    out
}

#[cfg(test)]
mod merge_page_tests {
    use super::{MergePage, PAGE};

    /// The page buffer goes back to its thread on drop, early returns
    /// included, and the next merge on the thread takes it as it was.
    #[test]
    fn the_page_buffer_is_kept_by_its_thread() {
        let first = {
            let mut page = MergePage::take();
            page.0.resize(PAGE, 7);
            page.0.as_ptr() as usize
        };
        let page = MergePage::take();
        assert_eq!(page.0.len(), PAGE);
        assert_eq!(page.0.as_ptr() as usize, first);
        drop(page);
        let other = std::thread::spawn(|| MergePage::take().0.len()).join().unwrap();
        assert_eq!(other, 0, "another thread has a buffer of its own");
    }
}

#[cfg(test)]
mod merge_tests {
    use super::{PIECE, back_piece, changed_runs, widen_to_words};

    /// Runs widened to words hold every byte of the runs given, lie in the
    /// stretch, begin and end on word lines of title memory (or at the
    /// stretch's ends), and do not touch one another.
    #[test]
    fn word_runs_hold_the_runs_and_end_on_word_lines() {
        for address in [0x1000usize, 0x1001, 0x1002, 0x1003] {
            let n = 64;
            let runs = vec![(0, 1), (5, 2), (9, 2), (13, 1), (30, 3), (40, 1), (62, 2)];
            let words = widen_to_words(address, n, runs.clone());
            for &(at, bytes) in &runs {
                assert!(
                    words.iter().any(|&(w, m)| w <= at && at + bytes <= w + m),
                    "{address:#x} {at}"
                );
            }
            for &(w, m) in &words {
                assert!(m > 0 && w + m <= n);
                assert!(w == 0 || (address + w) % 4 == 0, "{address:#x} {w}");
                assert!(
                    w + m == n || (address + w + m) % 4 == 0,
                    "{address:#x} {w} {m}"
                );
            }
            assert!(
                words.windows(2).all(|w| w[0].0 + w[0].1 < w[1].0),
                "{address:#x} {words:?}"
            );
        }
        // Neighbouring numbers of which two bytes each changed: one run.
        assert_eq!(
            widen_to_words(0x2000, 32, vec![(0, 2), (4, 2), (8, 2), (12, 2), (20, 2)]),
            [(0, 16), (20, 4)]
        );
        assert!(widen_to_words(0x2000, 32, Vec::new()).is_empty());
    }

    /// A piece put back takes the GPU's bytes where the copy changed and
    /// the title's everywhere else, reads and writes title memory only from
    /// the first change to the last, and its scratch holds that stretch and
    /// no more: not the 64 KiB per range it once was.
    #[test]
    fn a_piece_put_back_reads_only_its_stretch() {
        let old: Vec<u8> = (0..PIECE).map(|i| (i * 7 + i / 251) as u8).collect();
        // The title wrote 7 and 40,000 since the snapshot; the GPU wrote 5,
        // 9 and 40,000 (the GPU's byte wins where both wrote).
        let mut title_memory = old.clone();
        title_memory[7] ^= 0x11;
        title_memory[40_000] ^= 0x22;
        let mut host = old.clone();
        for at in [5, 9] {
            host[at] ^= 0x33;
        }
        let gpu = host.clone();
        let mut scratch = Vec::new();
        let (mut mask, mut runs) = (Vec::new(), Vec::new());
        let mut asked = None;
        let read = |first: usize, into: &mut [u8]| {
            asked = Some((first, into.len()));
            into.copy_from_slice(&title_memory[first..first + into.len()]);
            true
        };
        assert_eq!(
            back_piece(&mut host, &old, &mut scratch, &mut mask, &mut runs, read),
            Some((5, 5))
        );
        assert_eq!(asked, Some((5, 5)));
        let mut wanted = title_memory[5..10].to_vec();
        wanted[0] = gpu[5];
        wanted[4] = gpu[9];
        assert_eq!(scratch, wanted);
        assert_eq!(host[5..10], wanted);
        // Only the GPU's two bytes are written back (upstream #2009).
        assert_eq!(runs, [(0, 1), (4, 1)]);
        // The copy outside the stretch is left as it was.
        assert!(host[..5] == gpu[..5] && host[10..] == gpu[10..]);
        assert!(
            scratch.capacity() < PIECE / 2,
            "scratch of {} bytes for a stretch of 5",
            scratch.capacity()
        );

        // Nothing differs: title memory is not read.
        let mut same = old.clone();
        assert_eq!(
            back_piece(
                &mut same,
                &old,
                &mut scratch,
                &mut mask,
                &mut runs,
                |_, _| unreachable!()
            ),
            None
        );
        // Title memory not there: nothing to write, the copy unchanged.
        let mut host = gpu.clone();
        assert_eq!(
            back_piece(
                &mut host,
                &old,
                &mut scratch,
                &mut mask,
                &mut runs,
                |_, _| false
            ),
            None
        );
        assert!(host == gpu);
        // The GPU wrote what the title holds already: nothing to write.
        let mut title_memory = old.clone();
        title_memory[5] = gpu[5];
        title_memory[9] = gpu[9];
        let mut host = gpu.clone();
        let read = |first: usize, into: &mut [u8]| {
            into.copy_from_slice(&title_memory[first..first + into.len()]);
            true
        };
        assert_eq!(
            back_piece(&mut host, &old, &mut scratch, &mut mask, &mut runs, read),
            None
        );
        // A whole piece changed: the scratch grows to it.
        let mut host: Vec<u8> = old.iter().map(|b| !b).collect();
        assert_eq!(
            back_piece(
                &mut host,
                &old,
                &mut scratch,
                &mut mask,
                &mut runs,
                |_, into| into.len() == PIECE
            ),
            Some((0, PIECE))
        );
        assert_eq!(scratch.len(), PIECE);
    }

    /// A byte the shader and the title both changed while the GPU ran keeps
    /// the title's (the shader computed it from the copy's older data); a
    /// byte only the shader changed goes back, and only such bytes are in
    /// the runs to write (PalmVIDev e0b70476, upstream #2009).
    #[test]
    fn a_byte_both_changed_keeps_the_titles_and_only_gpu_bytes_are_written() {
        let old = vec![1u8, 2, 3, 4, 5, 6];
        let mut host = old.clone();
        host[1] = 20; // the GPU alone
        host[3] = 40; // both
        host[4] = 50; // the GPU alone
        let mut title_memory = old.clone();
        title_memory[3] = 44;
        title_memory[5] = 66; // the title alone
        let (mut scratch, mut mask, mut runs) = (Vec::new(), Vec::new(), Vec::new());
        let read = |first: usize, into: &mut [u8]| {
            into.copy_from_slice(&title_memory[first..first + into.len()]);
            true
        };
        assert_eq!(
            back_piece(&mut host, &old, &mut scratch, &mut mask, &mut runs, read),
            Some((1, 4))
        );
        assert_eq!(
            scratch,
            [20, 3, 44, 50],
            "the title's byte where both changed"
        );
        assert_eq!(host[1..5], [20, 3, 44, 50], "the copy takes the result");
        assert_eq!(runs, [(0, 1), (3, 1)], "the GPU's bytes only");
    }

    /// The runs hold exactly the bytes that differ: putting them into the
    /// old bytes gives the new ones, and no run holds an equal byte.
    #[test]
    fn changed_runs_are_exactly_the_bytes_that_differ() {
        let was: Vec<u8> = (0..300u32).map(|i| (i * 13 + 5) as u8).collect();
        for changes in [
            vec![],
            vec![0],
            vec![299],
            vec![7, 8, 9],
            vec![7, 9],
            vec![
                15, 16, 17, 23, 24, 64, 65, 66, 67, 68, 69, 70, 71, 72, 298, 299,
            ],
        ] {
            let mut now = was.clone();
            for &at in &changes {
                now[at] ^= 0x41;
            }
            let runs = changed_runs(&now, &was);
            let mut put = was.clone();
            let mut held = Vec::new();
            for &(at, n) in &runs {
                assert!(n > 0);
                put[at..at + n].copy_from_slice(&now[at..at + n]);
                held.extend(at..at + n);
            }
            assert_eq!(put, now, "{changes:?}");
            assert_eq!(held, changes, "{changes:?}");
            // Runs do not touch: two that did would be one.
            assert!(
                runs.windows(2).all(|w| w[0].0 + w[0].1 < w[1].0),
                "{changes:?}"
            );
        }
        assert!(changed_runs(&[], &[]).is_empty());
    }
}

/// Host copies alive (also those only a list, a descriptor pass or a
/// snapshot still holds) and the bytes of title memory they copy.
static LIVE: [std::sync::atomic::AtomicU64; 2] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Live in-place shadows (`Shadow::placed`) and live small shader-written
/// non-in-place non-window copies (`VICTORY_TABLE_CBV_FAST` fast skip of
/// `shadow::find` when zero exist).
static IN_PLACE_LIVE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static SMALL_WRITTEN_LIVE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Whether at least one in-place `Shadow` is currently alive.
#[inline]
pub(crate) fn any_in_place() -> bool {
    IN_PLACE_LIVE.load(Ordering::Relaxed) != 0
}

/// Whether at least one small (`<= SMALL_WRITTEN`) non-in-place, non-window
/// host copy has ever been marked shader-written.
#[inline]
pub(crate) fn any_small_written() -> bool {
    SMALL_WRITTEN_LIVE.load(Ordering::Relaxed) != 0
}

/// (cpuhot) The write a list is to copy back for [`Shadow::gpu_writes`]: a range as it is, or
/// one whose read-only parts `crate::gpu_ro` leaves out (its own `defer`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum GpuWrite {
    Range(usize, usize),
    ReadOnlyParts(u64, u64),
}

impl Drop for Shadow {
    fn drop(&mut self) {
        #[cfg(test)]
        no_notes_left(self.data, self.len as usize);
        if self.deferred_count.load(Ordering::Acquire) > 0
            || self.resync_count.load(Ordering::Acquire) > 0
        {
            self.lazy_flush_all_on_drop();
        }
        if self.place.is_some() {
            // Never counted with the copies (`Shadow::placed`).
            IN_PLACE_LIVE.fetch_sub(1, Ordering::Relaxed);
            crate::inplace::gone(self.window, self.len);
            return;
        }
        if !self.window
            && self.len <= crate::port_cbv::SMALL_WRITTEN
            && *self.shaders_wrote.get_mut()
        {
            SMALL_WRITTEN_LIVE.fetch_sub(1, Ordering::Relaxed);
        }
        LIVE[0].fetch_sub(1, Ordering::Relaxed);
        if self.rebar {
            REBAR[0].fetch_sub(1, Ordering::Relaxed);
            REBAR[1].fetch_sub(self.len, Ordering::Relaxed);
            WINDOW_CARD_BYTES.fetch_sub(self.len, Ordering::Relaxed);
        } else if self.transient() {
            TRANSIENT[0].fetch_sub(1, Ordering::Relaxed);
        } else {
            LIVE[1].fetch_sub(self.len, Ordering::Relaxed);
        }
        if self.kept.get_mut().unwrap_or_else(|e| e.into_inner()).1 {
            KEPT_BYTES.fetch_sub(self.len, Ordering::Relaxed);
        }
        let window = self.window;
        if let Some(card) = &mut self.card {
            if window {
                WINDOW_CARD_BYTES.fetch_sub(card.size, Ordering::Relaxed);
            } else {
                CARD_BYTES[0].fetch_sub(card.size, Ordering::Relaxed);
            }
            if card
                .before
                .get_mut()
                .unwrap_or_else(|e| e.into_inner())
                .is_some()
            {
                CARD_BYTES[1].fetch_sub(card_hash_bytes(card.size), Ordering::Relaxed);
            }
        }
    }
}

/// Whether a copy's snapshot is kept from one submission to the next and
/// only the pieces that changed in between are taken again
/// (`VICTORY_KEEP_SNAPSHOTS=1`; off by default).
///
/// A snapshot is the copy's bytes before a submission, to find what its
/// shaders wrote. Taken anew for every submission it is 1,050 MB of copying
/// a frame (72-86 ms in gameplay, runs 61 and 62) for buffers of which
/// 100 MB changed. Kept, a piece of it is taken again only after something
/// changed the copy there: a refresh from title memory ([`Shadow::copy`]),
/// shader writes found after a submission, or the bytes put back then
/// ([`Shadow::copy_back`]).
///
/// What it assumes, and why it is not on by default: that nothing else
/// writes a copy. A shader that writes a buffer through a view we did not
/// declare as written (we declare the unordered-access views of shaders
/// that can store) changes the copy unseen; with a fresh snapshot that
/// write is simply never put back, with a kept one it would be taken for a
/// write of a later submission and put back then, over whatever the title
/// wrote there since.
fn keeps() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_KEEP_SNAPSHOTS").is_some_and(|v| v == "1"))
}

/// Bytes of the snapshots kept, and the most that may be.
static KEPT_BYTES: AtomicU64 = AtomicU64::new(0);
/// `VICTORY_KEEP_SNAPSHOTS_MB`, 256 unless set (it was 768: run 80, with
/// kept snapshots beside copies in the card's memory, ran the PC out of
/// memory in 27 s; kept snapshots are the PC's memory, all of it resident).
fn kept_most() -> u64 {
    static MOST: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MOST.get_or_init(|| {
        std::env::var("VICTORY_KEEP_SNAPSHOTS_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(256)
            << 20
    })
}

/// The 64 KiB pieces, cut at multiples of 64 KiB of title memory, that
/// hold offsets `[from, to)` of a copy of memory from `start` on
/// (`from < to`); piece 0 holds offset 0.
fn pieces_of(start: usize, from: usize, to: usize) -> std::ops::Range<usize> {
    let first = start / PIECE;
    (start + from) / PIECE - first..(start + to - 1) / PIECE - first + 1
}

/// The offsets that piece `piece` holds of a copy of `len` bytes of memory
/// from `start` on.
fn piece_at(start: usize, len: usize, piece: usize) -> (usize, usize) {
    let first = start / PIECE;
    let lo = ((first + piece) * PIECE).saturating_sub(start);
    let hi = ((first + piece + 1) * PIECE - start).min(len);
    (lo, hi)
}

#[cfg(test)]
mod piece_tests {
    use super::{PIECE, piece_at, pieces_of};

    /// The pieces cover a copy without gaps, each cut where the compare
    /// cuts (at multiples of 64 KiB of title memory).
    #[test]
    fn pieces_cover_the_copy_as_the_compare_cuts_it() {
        for start in [
            0usize,
            1,
            4096,
            PIECE - 1,
            PIECE,
            PIECE + 77,
            5 * PIECE + 12345,
        ] {
            for len in [1usize, 100, PIECE - 1, PIECE, PIECE + 1, 3 * PIECE + 500] {
                let count = pieces_of(start, 0, len).end;
                let mut at = 0;
                for piece in 0..count {
                    let (lo, hi) = piece_at(start, len, piece);
                    assert_eq!(lo, at, "{start} {len} {piece}");
                    // As `Shadow::differing` cuts: to the next multiple.
                    let n = (PIECE - (start + at) % PIECE).min(len - at);
                    assert_eq!(hi, at + n, "{start} {len} {piece}");
                    assert_eq!(pieces_of(start, lo, hi), piece..piece + 1);
                    assert_eq!(pieces_of(start, hi - 1, hi), piece..piece + 1);
                    at = hi;
                }
                assert_eq!(at, len, "{start} {len}");
                assert_eq!(pieces_of(start, 0, len), 0..count);
            }
        }
    }
}

/// The pages of `[a, e)` (title addresses, `a < e`) that a copy whose
/// first page is `base` must take from title memory before it holds the
/// title's bytes: those it never took (`copied` 0), whether or not the
/// title wrote them since tracking began, and those `written` (as
/// `crate::watch::writes` gives it, by page in order) shows written after
/// the copy took them. As [`Shadow::copy_stale`] decides it.
///
/// [`Shadow::stale_under_writes`] and [`Shadow::merge_under_writes`] looked
/// at `written` alone, so a page of a range shaders may be writing that the
/// copy never took, and the title had not written lately, was neither
/// merged nor a reason to settle; the refresh leaves such ranges alone, and
/// shaders read zeros there (fxceless/victory-fork#206: missing geometry
/// with `VICTORY_LATE_WAIT`/`VICTORY_RELAY`).
fn stale_pages_in(
    base: usize,
    copied: &[u64],
    a: usize,
    e: usize,
    written: &[(usize, u64)],
) -> Vec<usize> {
    if fast::on() {
        return fast::stale_pages_in_linear(base, copied, a, e, written);
    }
    (a / PAGE..e.div_ceil(PAGE))
        .filter(|&page| page >= base)
        .filter(|&page| match copied.get(page - base) {
            None => false,
            Some(0) => true,
            Some(&at) => written
                .binary_search_by_key(&page, |&(p, _)| p)
                .is_ok_and(|i| written[i].1 > at),
        })
        .collect()
}

#[cfg(test)]
mod stale_tests {
    use super::*;

    #[test]
    fn pages_never_taken_are_stale_written_or_not() {
        let base = 0x100;
        let copied = [5, 0, 5, 5];
        let at = |page: usize| page * PAGE;
        // Page 0x101 was never taken; page 0x102 was written after it was
        // taken, page 0x103 before.
        let written = [(0x102, 6), (0x103, 4)];
        assert_eq!(
            stale_pages_in(base, &copied, at(0x100), at(0x104), &written),
            [0x101, 0x102]
        );
        // Part of a page counts as the page; pages outside the copy do not.
        assert_eq!(
            stale_pages_in(base, &copied, at(0x101) + 8, at(0x101) + 16, &[]),
            [0x101]
        );
        assert!(stale_pages_in(base, &copied, at(0x104), at(0x106), &[(0x104, 9)]).is_empty());
    }

    #[test]
    fn mask_sub_ranges_coalesces_4k_runs_and_clamps() {
        let page = 3usize;
        let base = page * PAGE;
        // Bits 1..3 (coalesced) and bit 8.
        let mask = 0b0000_0001_0000_0110u16;
        assert_eq!(
            mask_sub_ranges(page, Some(mask), base, base + PAGE),
            vec![
                (base + 4096, base + 3 * 4096),
                (base + 8 * 4096, base + 9 * 4096)
            ]
        );
        // Clamped to a narrower [a, e) window: bit 1 partially cut, bit 8 outside.
        assert_eq!(
            mask_sub_ranges(page, Some(mask), base + 4096 + 512, base + 4 * 4096),
            vec![(base + 4096 + 512, base + 3 * 4096)]
        );
        // None falls back to the whole page clamped to [a, e).
        assert_eq!(
            mask_sub_ranges(page, None, base + 128, base + PAGE - 64),
            vec![(base + 128, base + PAGE - 64)]
        );
        // All set bits outside [a, e): empty.
        assert!(mask_sub_ranges(page, Some(1 << 8), base, base + 4096).is_empty());
        // Full mask coalesces into one 64 KiB range.
        assert_eq!(
            mask_sub_ranges(page, Some(u16::MAX), base, base + PAGE),
            vec![(base, base + PAGE)]
        );
    }

    #[test]
    fn partial_page_refresh_skips_unchanged_and_reuploads_written_spans() {
        let base = 0x100usize;
        let start = base * PAGE;
        let len = 3 * PAGE;
        let end = start + len;
        let mut title = vec![0xAAu8; len];
        let mut shadow = vec![0u8; len];
        let mut copied = CopiedPages::new(3);

        // Unaligned span crossing both a 4 KiB subpage boundary and the
        // 64 KiB boundary between page 0x100 and page 0x101.
        let from = start + 0xF500;
        let to = start + PAGE + 0x1300;
        let do_refresh = |copied: &mut CopiedPages,
                          title: &[u8],
                          shadow: &mut [u8],
                          now: u64,
                          written: &[(usize, u64)]| {
            let runs = copied.plan_stale(base, start, end, from, to, now, written);
            let mut bytes = 0;
            for (lo, hi) in runs.iter() {
                shadow[lo - start..hi - start].copy_from_slice(&title[lo - start..hi - start]);
                bytes += hi - lo;
            }
            bytes
        };

        // 1st refresh: copies the entire unaligned span across the boundary.
        assert_eq!(do_refresh(&mut copied, &title, &mut shadow, 10, &[]), to - from);
        assert_eq!(copied.at, [0, 0, 0]);
        assert!(!copied.all_uncopied());
        assert_eq!(&shadow[from - start..to - start], &title[from - start..to - start]);

        // 2nd refresh with no CPU writes: skips every already-covered byte.
        assert_eq!(do_refresh(&mut copied, &title, &mut shadow, 11, &[]), 0);

        // CPU writes to the second page only; 3rd refresh uploads only that page's covered span.
        title[PAGE + 0x200..PAGE + 0x400].fill(0x55);
        assert_eq!(
            do_refresh(&mut copied, &title, &mut shadow, 13, &[(base + 1, 12)]),
            0x1300
        );
        assert_eq!(&shadow[from - start..to - start], &title[from - start..to - start]);

        // 4th refresh with no new write: skips again.
        assert_eq!(do_refresh(&mut copied, &title, &mut shadow, 14, &[(base + 1, 12)]), 0);
    }

    #[test]
    fn partial_page_refresh_handles_overlapping_extension_and_whole_promotion() {
        let base = 0x200usize;
        let start = base * PAGE;
        let end = start + PAGE;
        let mut copied = CopiedPages::new(1);

        // First partial refresh [0x100, 0x500).
        let r1: Vec<_> = copied
            .plan_stale(base, start, end, start + 0x100, start + 0x500, 10, &[])
            .iter()
            .map(|(lo, hi)| (lo - start, hi - start))
            .collect();
        assert_eq!(r1, vec![(0x100, 0x500)]);

        // Extended refresh [0x100, 0x800): copies only [0x500, 0x800).
        let r2: Vec<_> = copied
            .plan_stale(base, start, end, start + 0x100, start + 0x800, 11, &[])
            .iter()
            .map(|(lo, hi)| (lo - start, hi - start))
            .collect();
        assert_eq!(r2, vec![(0x500, 0x800)]);

        // Full-page refresh promotes to whole-page stamp and clears partial entry.
        let r3: Vec<_> = copied
            .plan_stale(base, start, end, start, end, 12, &[])
            .iter()
            .map(|(lo, hi)| (lo - start, hi - start))
            .collect();
        assert_eq!(r3, vec![(0, 0x100), (0x800, PAGE)]);
        assert_eq!(copied.at[0], 12);
        assert!(copied.partial.is_empty());
    }

    #[test]
    fn partial_page_refresh_with_dirty4k_skips_clean_and_already_copied_subpages() {
        let base = 0x300usize;
        let start = base * PAGE;
        let end = start + PAGE;
        let mut copied = CopiedPages::new(1);
        copied.set(0, 5);

        // Whole page was copied at 5, then written at 12 (before=4 <= 5),
        // with only 4 KiB page 1 (0x1000..0x2000) dirty.
        let subs = [(base, 12u64, 4u64, 1u16 << 1)];
        let r1: Vec<_> = copied
            .plan_stale_subpages(
                base,
                start,
                end,
                start + 0x0800,
                start + 0x2400,
                13,
                &[(base, 12)],
                &subs,
                |_, prev, sub| sub.filter(|&(before, _)| prev != 0 && before <= prev).map(|(_, b)| b),
                |_| false,
            )
            .into_iter()
            .map(|(lo, hi)| (lo - start, hi - start))
            .collect();
        assert_eq!(r1, vec![(0x1000, 0x2000)]);

        // Second partial refresh of the same range with no new write skips it completely.
        let r2 = copied.plan_stale_subpages(
            base,
            start,
            end,
            start + 0x0800,
            start + 0x2400,
            14,
            &[(base, 12)],
            &subs,
            |_, prev, sub| sub.filter(|&(before, _)| prev != 0 && before <= prev).map(|(_, b)| b),
            |_| false,
        );
        assert!(r2.is_empty());
    }

    #[test]
    fn plan_stale_cold_matches_plan_stale_and_respects_forget_and_lazy_skip() {
        let base = 40usize;
        let pages = 96usize;
        let start = base * PAGE;
        let end = start + pages * PAGE;
        let mut cold = CopiedPages::with_base(pages, base);
        let mut plain = CopiedPages::with_base(pages, base);

        // Initial full refresh marks all 3 chunks verified (marks empty -> 0).
        let r_cold: Vec<_> = cold
            .plan_stale_cold(base, start, end, start, end, 1, &[], &[], |_| false)
            .iter()
            .collect();
        let r_plain: Vec<_> = plain
            .plan_stale(base, start, end, start, end, 1, &[])
            .iter()
            .collect();
        assert_eq!(r_cold, r_plain);
        assert_eq!(r_cold, vec![(start, end)]);

        // Unchanged chunks produce empty runs.
        assert!(
            cold.plan_stale_cold(base, start, end, start, end, 2, &[], &[], |_| false)
                .iter()
                .next()
                .is_none()
        );

        // Write page 70 (chunk 2) -> only chunk 2 walked and copied.
        let marks = [(70 / crate::cold_skip::CHUNK_PAGES, 1u64)];
        let written = [(70usize, 3u64)];
        let r_cold: Vec<_> = cold
            .plan_stale_cold(base, start, end, start, end, 3, &written, &marks, |_| false)
            .iter()
            .collect();
        let r_plain: Vec<_> = plain
            .plan_stale(base, start, end, start, end, 3, &written)
            .iter()
            .collect();
        assert_eq!(r_cold, r_plain);
        assert_eq!(r_cold, vec![(70 * PAGE, 71 * PAGE)]);

        // Invalidating page 45 via `set(..., 0)` automatically forgets its chunk.
        cold.set(45 - base, 0);
        plain.set(45 - base, 0);
        let r_cold: Vec<_> = cold
            .plan_stale_cold(base, start, end, start, end, 4, &written, &marks, |_| false)
            .iter()
            .collect();
        let r_plain: Vec<_> = plain
            .plan_stale(base, start, end, start, end, 4, &written)
            .iter()
            .collect();
        assert_eq!(r_cold, r_plain);
        assert_eq!(r_cold, vec![(45 * PAGE, 46 * PAGE)]);

        // Lazy-deferred page 70 keeps chunk 2 unverified so it is re-walked once cleared.
        let marks2 = [(70 / crate::cold_skip::CHUNK_PAGES, 2u64)];
        let written2 = [(70usize, 5u64)];
        assert!(
            cold.plan_stale_cold(base, start, end, start, end, 5, &written2, &marks2, |i| {
                i == 70 - base
            })
            .iter()
            .next()
            .is_none()
        );
        let r_after: Vec<_> = cold
            .plan_stale_cold(base, start, end, start, end, 6, &written2, &marks2, |_| {
                false
            })
            .iter()
            .collect();
        assert_eq!(r_after, vec![(70 * PAGE, 71 * PAGE)]);
    }
}

/// Copies of windows outside buffers let go since the start, and their
/// bytes.
static LET_GO: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// For the memory line: the windows let go since the start and their
/// bytes, and of the bytes of the windows alive, how many lie between the
/// lowest and the highest address ever asked for in each.
#[cfg(feature = "diagnostics")]
pub(crate) fn windows() -> [u64; 3] {
    let asked: u64 = {
        let loose = loose_write();
        loose
            .values()
            .map(|s| {
                let low = s.asked[0].load(Ordering::Relaxed);
                let high = s.asked[1].load(Ordering::Relaxed);
                high.saturating_sub(low)
            })
            .sum()
    };
    [
        LET_GO[0].load(Ordering::Relaxed),
        LET_GO[1].load(Ordering::Relaxed),
        asked,
    ]
}

/// For the memory line, of the windows alive: the bytes of their pages
/// ever copied from title memory (the rest of each window is memory the
/// host zeroed and nothing read: what a window made no bigger than what is
/// read would not hold); the windows a descriptor slot shows and their
/// bytes (they stay until the title writes the slot again); the windows a
/// list or a pass over the heap holds and their bytes; the windows asked
/// for without a length (root views, which keep the 4 MiB grid) and their
/// bytes; and the window grid in bytes ([`window`]).
#[cfg(feature = "diagnostics")]
pub(crate) fn window_use() -> [u64; 8] {
    let mut out = [0u64; 8];
    let loose = loose_write();
    for s in loose.values() {
        let copied = s.copied.lock().unwrap_or_else(|e| e.into_inner());
        let pages = copied.copied_count() as u64;
        out[0] += (pages * PAGE as u64).min(s.len);
        if crate::host::references(&s.buffer) > 1 {
            out[1] += 1;
            out[2] += s.len;
        }
        if Arc::strong_count(s) > 1 {
            out[3] += 1;
            out[4] += s.len;
        }
        if s.unsized_asks.load(Ordering::Relaxed) > 0 {
            out[5] += 1;
            out[6] += s.len;
        }
    }
    out[7] = window();
    out
}

/// Lets go of the copies of windows outside buffers that nothing names any
/// more. They were never freed, and the world's streaming keeps asking for
/// new ones: 648 windows (2.8 GB) when the cutscene began, 974 (4.3 GB)
/// eight minutes later (run 24). A window goes when
/// - only the table of windows holds its copy: no list not yet reset reads
///   or writes it, no pass over the heap keeps its range, no submission is
///   comparing it;
/// - only the copy holds its host buffer: no descriptor slot views it (a
///   slot keeps the buffer it views, `HostHeap::kept`), so no draw can read
///   it through a slot made earlier;
/// - nothing asked for it for `IDLE_MS` and `IDLE_FRAMES` frames.
///
/// The next read of that memory makes a new copy and copies the window
/// again. Called before a submission starts, by the thread that submits.
pub(crate) fn let_go_idle() {
    const IDLE_FRAMES: u64 = 4;
    let gone: Vec<Arc<Shadow>> = {
        // Held from the look to the removal: `loose` hands a copy out
        // under the same lock, so none is handed out in between.
        let mut map = loose_write();
        if map.is_empty() {
            return;
        }
        let idle_ms = crate::host::ram_idle_ms(crate::host::available_physical_ram());
        let idle: Vec<(u64, u64)> = map
            .iter()
            .filter(|(_, s)| {
                Arc::strong_count(s) == 1
                    && crate::host::long_ago(s.used.load(Ordering::Relaxed), idle_ms, IDLE_FRAMES)
                    && crate::host::references(&s.buffer) == 1
            })
            .map(|(key, _)| *key)
            .collect();
        let removed: Vec<Arc<Shadow>> = idle
            .into_iter()
            .filter_map(|key| map.remove(&key))
            .collect();
        if !removed.is_empty() {
            bump_view_epoch();
        }
        removed
    };
    if !gone.is_empty() {
        let (went, bytes) = (gone.len(), gone.iter().map(|s| s.len).sum::<u64>());
        crate::host::trail(|| {
            format!(
                "sweep: {went} host copies of windows of title memory let go ({} KiB), held by no list and no slot",
                bytes >> 10
            )
        });
    }
    if !gone.is_empty() {
        crate::flicker_catch::periodic::ran(crate::flicker_catch::periodic::Task::ShadowsGone);
    }
    for shadow in gone {
        LET_GO[0].fetch_add(1, Ordering::Relaxed);
        LET_GO[1].fetch_add(shadow.len, Ordering::Relaxed);
        // Nothing runs now and nothing names it: freed at once unless a
        // submission is running after all.
        crate::host::retire(shadow);
    }
}

/// For the resident line: the CPU sides of the copies of title buffers and of the windows
/// outside buffers, as (address, length) each. Copies in place have no CPU side.
pub(crate) fn cpu_ranges() -> [Vec<(usize, usize)>; 2] {
    let sides = |shadows: Vec<Arc<Shadow>>| -> Vec<(usize, usize)> {
        let mut out: Vec<_> = shadows
            .iter()
            .filter(|s| !s.data.is_null() && s.place.is_none() && !s.transient() && !s.rebar)
            .map(|s| (s.data as usize, s.len as usize))
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    };
    let loose: Vec<_> = LOOSE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .cloned()
        .collect();
    let kept: Vec<_> = build::walk_br(&BUFFERS, build::read_locks_on(), buffers)
        .values()
        .filter_map(|e| e.shadow.clone())
        .collect();
    [sides(kept), sides(loose)]
}

/// For the memory line: host copies alive and their bytes, of them the
/// windows of memory outside buffers and their bytes, and the snapshot
/// buffers kept for reuse and the bytes they reserve.
pub(crate) fn memory() -> [u64; 6] {
    let (windows, window_bytes) = {
        let loose = loose_write();
        // Each copy once: a window may stand under several keys.
        let mut seen = std::collections::HashSet::new();
        let bytes: u64 = loose
            .values()
            .filter(|s| seen.insert(Arc::as_ptr(s) as usize))
            .filter(|s| !s.transient() && !s.rebar)
            .map(|s| s.len)
            .sum();
        (seen.len() as u64, bytes)
    };
    let (kept, kept_bytes) = {
        let pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        (pool.buffers.len() as u64, pool.bytes as u64)
    };
    [
        LIVE[0].load(Ordering::Relaxed),
        LIVE[1].load(Ordering::Relaxed),
        windows,
        window_bytes,
        kept,
        kept_bytes,
    ]
}

// SAFETY: D3D12 resources are free-threaded; `data` is a persistent mapping
// written only on the submitting thread.
unsafe impl Send for Shadow {}
// SAFETY: as above.
unsafe impl Sync for Shadow {}

impl Shadow {
    /// The host GPU address of a title address inside the buffer.
    pub(crate) fn gpu(&self, address: u64) -> u64 {
        self.gpu + (address - self.start)
    }

    /// Whether this is a window of title memory outside buffers, not a title buffer's copy.
    pub(crate) fn window(&self) -> bool {
        self.window
    }

    /// Whether shaders read the copy in the card's memory (a card side or a GPU upload heap).
    pub(crate) fn on_card(&self) -> bool {
        self.card.is_some() || self.rebar
    }

    /// Whether a list's shaders were ever said to write the copy.
    pub(crate) fn shaders_wrote(&self) -> bool {
        self.shaders_wrote.load(Ordering::Relaxed)
    }

    /// The title memory the copy is of: its start and length.
    pub(crate) fn span(&self) -> (u64, u64) {
        (self.start, self.len)
    }

    /// The offset of a title address in the copy, if it lies in it.
    pub(crate) fn offset_in(&self, address: u64) -> Option<u64> {
        address.checked_sub(self.start).filter(|&at| at < self.len)
    }

    /// Bytes from a title address to the buffer's end.
    pub(crate) fn left(&self, address: u64) -> u64 {
        (self.start + self.len).saturating_sub(address)
    }

    /// Whether the memory behind the copy turned out not to be write-watched:
    /// every refresh then copies its whole range.
    pub(crate) fn unwatched(&self) -> bool {
        self.watched.load(Ordering::Relaxed) == NOT_WATCHED
    }

    /// The copy's own number (see the field).
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// Whether this copy is title memory in place (`crate::inplace`, `crate::port`).
    pub(crate) fn in_place(&self) -> bool {
        self.place.is_some()
    }

    /// Offset of a title address from the buffer's start.
    pub(crate) fn offset(&self, address: u64) -> u64 {
        address - self.start + self.place.as_ref().map_or(0, |place| place.1)
    }

    /// Title memory `[start, start + len)` in place: `placed` is a buffer
    /// over it in a heap opened on it. Shaped as a copy so that everything
    /// that binds, views or keeps a copy works on it unchanged; what
    /// copies does nothing ([`Shadow::update`], [`Shadow::gpu_writes`]).
    fn placed(placed: crate::inplace::Placed, start: u64, len: u64, window: bool) -> Shadow {
        crate::host::name(&placed.buffer, || {
            format!("title memory {start:#x}+{len:#x} in place")
        });
        let mut shadow = Shadow::new(placed.buffer, start as *mut u8, placed.gpu, start, len);
        // Not a copy: not counted with them, and nothing asks what the
        // title wrote there.
        LIVE[0].fetch_sub(1, Ordering::Relaxed);
        LIVE[1].fetch_sub(len, Ordering::Relaxed);
        *shadow.watched.get_mut() = NOT_WATCHED;
        shadow.window = window;
        crate::inplace_free::register(
            start,
            len,
            windows::core::Interface::as_raw(&shadow.buffer) as usize,
            &placed.heap,
        );
        shadow.place = Some((placed.heap, placed.bias));
        IN_PLACE_LIVE.fetch_add(1, Ordering::Relaxed);
        shadow
    }

    /// Brings `len` bytes at `address` up to date when `list` is submitted,
    /// and keeps the copy alive until the list is reset.
    /// Marks the copy in use, as a [`find`] that finds it does.
    pub(crate) fn touch(&self) {
        self.used.store(crate::host::moment(), Ordering::Relaxed);
    }

    pub(crate) fn refresh(self: &Arc<Self>, list: &HostList, address: u64, len: u64) {
        let len = len.min(self.start + self.len - address);
        #[cfg(feature = "diagnostics")]
        crate::trace_va::event("refresh asked", address, len, list as *const HostList as u64);
        list.defer_refresh(self, address as usize, len as usize);
    }

    fn new(buffer: ID3D12Resource, data: *mut u8, gpu: u64, start: u64, len: u64) -> Shadow {
        let pages = ((start + len).div_ceil(PAGE as u64) - start / PAGE as u64) as usize;
        LIVE[0].fetch_add(1, Ordering::Relaxed);
        LIVE[1].fetch_add(len, Ordering::Relaxed);
        Shadow {
            buffer,
            data,
            gpu,
            start,
            len,
            copied: copied_shared::CopiedLock::new(CopiedPages::with_base(pages, (start / PAGE as u64) as usize)),
            watched: AtomicU8::new(0),
            pending: pending_shared::PendingLock::default(),
            has_pending: AtomicBool::new(false),
            stamp: refresh_stamp::Stamp::default(),
            flights: Mutex::default(),
            before: Mutex::default(),
            kept: Mutex::default(),
            used: AtomicU64::new(crate::host::moment()),
            asked: [AtomicU64::new(u64::MAX), AtomicU64::new(0)],
            unsized_asks: AtomicU64::new(0),
            id: {
                static NEXT: AtomicU64 = AtomicU64::new(1);
                NEXT.fetch_add(1, Ordering::Relaxed)
            },
            card: None,
            window: false,
            written_said: std::sync::atomic::AtomicBool::new(false),
            shaders_wrote: AtomicBool::new(false),
            rebar: false,
            place: None,
            lazy_state: (0..pages).map(|_| AtomicU8::new(LAZY_EAGER)).collect(),
            deferred_count: AtomicUsize::new(0),
            resync_count: AtomicUsize::new(0),
            last_write_fence: AtomicU64::new(0),
            memory_copy: std::sync::atomic::AtomicU32::new(0),
            #[cfg(test)]
            lazy_opted_in: lazy_copyback(),
        }
    }

    /// (Neptune) A window of title memory outside buffers with a card side and no CPU side
    /// ([`window_upload`]).
    pub(crate) fn transient(&self) -> bool {
        self.window && self.card.as_ref().is_some_and(|c| c.staging.is_none())
    }

    /// Whether this is a transient window that shaders are said to write: a bug (it keeps no
    /// CPU side to merge into), logged once per window.
    fn transient_written(&self, address: usize) -> bool {
        if self.rebar {
            // Nothing to merge into or compare with: write-combined memory is never read.
            REBAR[6].fetch_add(1, Ordering::Relaxed);
            if !self.written_said.swap(true, Ordering::Relaxed) {
                tracing::error!(
                    address = format_args!("{address:#x}"),
                    copy_start = format_args!("{:#x}", self.start),
                    copy_bytes = self.len,
                    "shaders write a window in a GPU upload heap (VICTORY_WINDOW_REBAR=1): its writes are not merged back"
                );
            }
            return true;
        }
        if !self.transient() {
            return false;
        }
        TRANSIENT[2].fetch_add(1, Ordering::Relaxed);
        if !self.written_said.swap(true, Ordering::Relaxed) {
            tracing::error!(
                address = format_args!("{address:#x}"),
                copy_start = format_args!("{:#x}", self.start),
                copy_bytes = self.len,
                "shaders write a transient window (VICTORY_CARD_WINDOW_UPLOAD=1): its writes are not merged back"
            );
        }
        true
    }

    /// (Neptune) Whether this is a window in a GPU upload heap ([`window_rebar`]).
    pub(crate) fn is_rebar(&self) -> bool {
        self.rebar
    }

    /// (Neptune) Of a rebar window: whether [`Shadow::update`] of `[address, address + len)` would
    /// overwrite bytes a flight in the air may still be reading, i.e. a page the title wrote since
    /// the copy last took it (as [`Shadow::stale_under_writes`] decides, from the journal; where it
    /// cannot say: yes). A window never refreshed has nothing in the air.
    pub(crate) fn rebar_stale(&self, address: usize, len: usize) -> bool {
        if !self.rebar {
            return false;
        }
        let (start, end) = (self.start as usize, (self.start + self.len) as usize);
        let (from, to) = (address.max(start), (address + len).min(end));
        let base = start / PAGE;
        let copied = self.copied.look();
        if from >= to || copied.all_uncopied() {
            return false;
        }
        if self.watched.load(Ordering::Relaxed) == NOT_WATCHED {
            return true;
        }
        match crate::watch::asked(from, to) {
            Some((_, written)) => written.into_iter().any(|(page, write)| {
                page >= base
                    && copied
                        .get(page - base)
                        .is_none_or(|at| at == 0 || write > at)
            }),
            None => true,
        }
    }

    /// `[address, address + len)` cut to the buffer, as offsets in the copy.
    fn inside(&self, address: usize, len: usize) -> (usize, usize) {
        let (start, end) = (self.start as usize, (self.start + self.len) as usize);
        let from = address.clamp(start, end);
        (from - start, (address + len).clamp(from, end) - start)
    }

    /// Shaders of `list` may write `[address, address + len)` of the copy
    /// (unordered access): after the list's submission has run, the range
    /// is copied back into title memory, where the title reads it; until
    /// then no refresh copies title memory over it. Call after the
    /// [`Shadow::refresh`] that gives the shaders the title's data.
    ///
    /// shortcut: what shaders wrote is found by keeping the range's bytes
    /// before the submission (a copy per declared range and submission);
    /// a GPU-side dirty mask would save that if big ranges make it slow.
    pub(crate) fn gpu_writes(self: &Arc<Self>, list: &HostList, address: u64, len: u64) {
        let (san, gpu) = self.gpu_writes_plan(list, address, len);
        if let Some((from, to)) = san {
            list.with_san(|s| s.wrote(from, to));
        }
        match gpu {
            Some(GpuWrite::Range(at, n)) => list.defer_gpu_write(self, at, n),
            Some(GpuWrite::ReadOnlyParts(at, n)) => crate::gpu_ro::defer(list, self, at, n),
            None => {}
        }
    }

    /// (cpuhot; CPU audit round 6 #12, `VICTORY_ROOT_UAV_ONE_LOCK=1`) [`Shadow::refresh`] then
    /// [`Shadow::gpu_writes`] of the same range, with one taking of the list's lock.
    pub(crate) fn refresh_and_gpu_writes(self: &Arc<Self>, list: &HostList, address: u64, len: u64) {
        let refresh_len = len.min(self.start + self.len - address);
        #[cfg(feature = "diagnostics")]
        crate::trace_va::event("refresh asked", address, refresh_len, list as *const HostList as u64);
        let (san, gpu) = self.gpu_writes_plan(list, address, len);
        let (direct, through_ro) = match gpu {
            Some(GpuWrite::Range(at, n)) => (Some((at, n)), None),
            Some(GpuWrite::ReadOnlyParts(at, n)) => (None, Some((at, n))),
            None => (None, None),
        };
        list.defer_refresh_and_writes(self, (address as usize, refresh_len as usize), san, direct);
        // (`crate::gpu_ro` splitting the range: its own lock trips, after the rest as before.)
        if let Some((at, n)) = through_ro {
            crate::gpu_ro::defer(list, self, at, n);
        }
    }

    /// What [`Shadow::gpu_writes`] notes in the list: the sanitizer's written range, and the
    /// range to copy back (`defer_gpu_write`).
    #[cfg_attr(not(feature = "diagnostics"), allow(unused_variables))]
    fn gpu_writes_plan(&self, list: &HostList, address: u64, len: u64) -> (Option<(usize, usize)>, Option<GpuWrite>) {
        if !self.shaders_wrote.load(Ordering::Relaxed)
            && !self.shaders_wrote.swap(true, Ordering::Relaxed)
            && self.place.is_none()
            && !self.window
            && self.len <= crate::port_cbv::SMALL_WRITTEN
        {
            SMALL_WRITTEN_LIVE.fetch_add(1, Ordering::Relaxed);
        }
        // (Neptune) Every declaration, before the cases below that return: the sanitizer must see
        // them all (`VICTORY_CLAMP_AFTER_WRITER`).
        let san = (crate::indirect::after_writer() || crate::indirect::raw_barrier()).then(|| {
            let end = address.saturating_add(len.min(self.left(address)));
            (address as usize, end as usize)
        });
        // In place the shaders write title memory itself: no snapshot, no
        // compare, nothing to copy back, and no wait on its account.
        // shortcut: another host copy of the same bytes (a title buffer
        // inside this one with a copy of its own, a texture in it) is not
        // told: the card's writes are not seen by write watching.
        if self.place.is_some() || self.transient_written(address as usize) {
            // (`crate::port_order::account_on`) In place: in the flights' account all the same.
            if self.place.is_some() && crate::port_order::account_on() {
                crate::port_order::accounted();
                return (san, Some(GpuWrite::Range(address as usize, len.min(self.left(address)) as usize)));
            }
            return (san, None);
        }
        let len = len.min(self.left(address));
        #[cfg(feature = "diagnostics")]
        crate::trace_va::event("gpu writes asked", address, len, list as *const HostList as u64);
        // (`crate::gpu_ro`) Read-only parts of the range are left out: through `gpu_ro::defer`
        // unless it passes the range through whole.
        if !crate::gpu_ro::passes_through() {
            return (san, Some(GpuWrite::ReadOnlyParts(address, len)));
        }
        (san, Some(GpuWrite::Range(address as usize, len as usize)))
    }

    /// At submission, after the range's refresh: a submitted list's shaders
    /// write this range. Its bytes are kept to tell later what the GPU wrote:
    /// one snapshot per copy and submission, each byte taken once, when the
    /// first range holding it is declared (the world declares overlapping
    /// views of its 174 MB heap dozens of times, from different offsets: a
    /// snapshot grown to cover each was copied whole every time), in reused
    /// memory (fresh snapshots cost ~2.3 million page faults per world
    /// frame).
    pub(crate) fn writing(&self, address: usize, len: usize) {
        #[cfg(feature = "diagnostics")]
        crate::trace_va::event("writing (snapshot)", address as u64, len as u64, 0);
        if self.place.is_some() || self.transient_written(address) {
            return;
        }
        // Flush overlapping OTHER shadows' deferred pages and resync any
        // `LAZY_RESYNC` pages ONLY on subranges not already in `self.pending`:
        // ranges in `self.pending` may be concurrently read/merged by the relay
        // thread and still need their `FlushedBaseline` intact.
        let (start, end) = (self.start as usize, (self.start + self.len) as usize);
        let (from, to) = (address.max(start), address.saturating_add(len).min(end));
        let need_other = LAZY_ARMED_COUNT.load(Ordering::Acquire) > 0;
        let need_resync = self.resync_count.load(Ordering::Acquire) > 0;
        if from < to && (need_other || need_resync) {
            let busy_raw: Vec<(usize, usize)> = if self.has_pending.load(Ordering::Acquire) {
                self.pending.look().overlapping(from, to).collect()
            } else {
                Vec::new()
            };
            let free: Vec<(usize, usize)> = if busy_raw.is_empty() {
                vec![(from, to)]
            } else {
                let busy_pages: Vec<(usize, usize)> = busy_raw
                    .iter()
                    .map(|&(a, e)| (a & !(PAGE - 1), e.div_ceil(PAGE).saturating_mul(PAGE)))
                    .collect();
                outside(from, to, busy_pages)
            };
            for (a, e) in free {
                if need_other && LAZY_ARMED_COUNT.load(Ordering::Acquire) > 0 {
                    let flushed = lazy_flush_other_shadows(self.id, a, e);
                    if !flushed.is_empty() {
                        self.resync_pages_from_title(&flushed, &busy_raw);
                    }
                }
                if self.resync_count.load(Ordering::Acquire) > 0 {
                    self.lazy_resync_range(a, e, &busy_raw);
                }
            }
        }
        let range = (address, address + len);
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        // With the copy-back on its own thread: counted for this submission
        // (once), whether or not an earlier one still holds the range.
        if relay() {
            self.flights
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .declare(range, PREPARED.load(Ordering::Relaxed));
        }
        // Dispatches declare the same ranges thousands of times.
        if pending.contains(&range) {
            return;
        }
        // In the card's memory: no snapshot. What shaders wrote is found on
        // the card (`Host::card_before` reads the declared ranges from the
        // lists).
        if self.card.is_some() {
            pending.insert(range);
            self.has_pending.store(true, Ordering::Release);
            return;
        }
        // The parts no declared range holds yet: their bytes are taken now,
        // just after the range's refresh (a part declared earlier has not
        // been refreshed since, and keeps the bytes taken then).
        let parts = pending.uncovered(address, len, |a, l| self.inside(a, l));
        pending.insert(range);
        self.has_pending.store(true, Ordering::Release);
        let taken: usize = parts
            .iter()
            .map(|&(from, to)| to.saturating_sub(from))
            .sum();
        BACK_CLASS[usize::from(!self.window)].fetch_add(taken as u64, Ordering::Relaxed);
        let total = self.len as usize;
        let mut before = self.before.lock().unwrap_or_else(|e| e.into_inner());
        let snapshot = before.get_or_insert_with(|| pooled(total));
        if keeps() {
            // Piece by piece, and only the pieces not known current. A
            // piece the part holds whole is current from now on; of a
            // piece it holds partly only the part's bytes are taken, as
            // without the switch, and it is taken again next time (the
            // rest of it may belong to a range declared earlier, whose
            // bytes stay as they were taken).
            let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
            if kept.0.is_empty() {
                kept.0 = vec![false; self.pieces(0, total.max(1)).end];
            }
            for (from, to) in parts {
                if from >= to {
                    continue;
                }
                for piece in self.pieces(from, to) {
                    if kept.0[piece] {
                        continue;
                    }
                    let (lo, hi) = self.piece(piece);
                    let whole = from <= lo && hi <= to;
                    let (lo, hi) = (lo.max(from), hi.min(to));
                    // SAFETY: as below; `hi <= total`.
                    unsafe {
                        stream_copy::copy(self.data.add(lo), snapshot.as_mut_ptr().add(lo), hi - lo);
                    }
                    kept.0[piece] = whole;
                }
            }
            return;
        }
        if wide_back() {
            // Noted, and taken with the submission's other snapshots when
            // its refreshes are done (`take_snapshots`): the range is
            // declared from here on, so nothing changes its bytes before
            // then. The snapshot's memory stays where it is until the
            // range is done with (`copy_back_done`).
            let mut snaps = SNAPS.lock().unwrap_or_else(|e| e.into_inner());
            let (data, snapshot) = (self.data as usize, snapshot.as_mut_ptr() as usize);
            snaps.extend(
                parts
                    .into_iter()
                    .filter(|&(from, to)| from < to)
                    .map(|(from, to)| (data + from, snapshot + from, to - from)),
            );
            return;
        }
        for (from, to) in parts {
            if from < to {
                // SAFETY: the copy's mapping and the snapshot's allocation
                // (`pooled`) both hold `total` bytes, and `to <= total`.
                unsafe {
                    copy_wide(
                        self.data.add(from),
                        snapshot.as_mut_ptr().add(from),
                        to - from,
                    );
                }
            }
        }
    }

    /// After the submission ran: copies the bytes its shaders wrote back
    /// into title memory (unmapped pages left alone), and only those: the
    /// title's threads write the same buffers while the GPU runs (its
    /// command memory shares the big GPU heap with what shaders write), and
    /// putting back the copy's older bytes there broke the title's own
    /// records (a fence list read as -1, title+0x4e9b54a). Returns the bytes
    /// written. The range must lie in ranges declared with
    /// [`Shadow::writing`] and not yet done: `Host::execute` passes the
    /// union of a submission's ranges, each byte once, then calls
    /// [`Shadow::copy_back_done`].
    pub(crate) fn copy_back(self: &Arc<Self>, address: usize, len: usize) -> usize {
        self.copy_back_with(address, len, None)
    }

    /// [`Shadow::copy_back`]; `found`, if given, is the pieces of the range
    /// that differ from the snapshot, found beforehand ([`find_all`]).
    pub(crate) fn copy_back_with(
        self: &Arc<Self>,
        address: usize,
        len: usize,
        found: Option<Vec<(usize, usize)>>,
    ) -> usize {
        let n = self.copy_back_inner(address, len, found);
        crate::bvh_declare::landed(self.id, self.start, self.len, address as u64, n);
        #[cfg(feature = "diagnostics")]
        crate::trace_va::event("copy back", address as u64, len as u64, n as u64);
        n
    }

    fn copy_back_inner(
        self: &Arc<Self>,
        address: usize,
        len: usize,
        found: Option<Vec<(usize, usize)>>,
    ) -> usize {
        let _break = crate::host::ask_share::BreakAfter::new(); // (`VICTORY_ASK_SHARE`) after the writes back
        if self.place.is_some() {
            return 0;
        }
        let mut snapshot = self.before.lock().unwrap_or_else(|e| e.into_inner());
        let mut written = 0;
        let (from, to) = self.inside(address, len);
        let start = self.start as usize;
        self.compared(from, to);
        if let Some(before_vec) = snapshot.as_mut()
            && from < to
        {
            if self.resync_count.load(Ordering::Acquire) > 0 {
                self.lazy_apply_flushed_baseline(from, &mut before_vec[from..to]);
            }
            // SAFETY: `writing` set the snapshot's bytes of every declared
            // range, at the copy's offsets.
            let before =
                unsafe { std::slice::from_raw_parts(before_vec.as_ptr().add(from), to - from) };
            // By 64 KiB piece: the copy compared with its bytes before the
            // submission (on several threads: gigabytes a frame, bound by
            // memory speed), title memory read only where the GPU wrote.
            #[cfg(feature = "diagnostics")]
            let scanning = std::time::Instant::now();
            let differing = match found {
                Some(found) => found,
                None => self.differing(from, to, before),
            };
            #[cfg(feature = "diagnostics")]
            let syncing = {
                use crate::copystat::{C, add};
                add(C::BackScanUs, scanning.elapsed().as_micros() as u64);
                add(C::BackDiffer, differing.len() as u64);
                std::time::Instant::now()
            };
            // Where the copy changes (the GPU wrote, and below the title's
            // bytes come in), a kept snapshot is no longer current.
            for &(at, n) in &differing {
                self.changed(at, at + n);
            }
            let deferred_mask: Vec<bool> = if lazy_copyback() && !differing.is_empty() {
                let offsets: Vec<(usize, usize)> =
                    differing.iter().map(|&(at, n)| (at, at + n)).collect();
                self.try_defer_shadow_pieces(&offsets, None)
            } else {
                Vec::new()
            };
            // Sized to each stretch read (`back_piece`): a zeroed 64 KiB per
            // range, most of whose ranges differ nowhere, was most of the
            // work for small ranges.
            let (mut title, mut mask, mut runs) = (Vec::new(), Vec::new(), Vec::new());
            // (`VICTORY_LAND_RUNS`) Title memory got ready once per run of adjacent pieces.
            let by_run = land_runs::on();
            if by_run {
                for (lo, hi, pieces) in land_runs::runs(&differing, &deferred_mask) {
                    land_runs::open(start + lo, hi - lo, pieces);
                }
            }
            for (idx, (at, n)) in differing.into_iter().enumerate() {
                if deferred_mask.get(idx).copied().unwrap_or(false) {
                    continue;
                }
                // SAFETY: inside the mapping; only the submitting thread
                // writes it.
                let host = unsafe { std::slice::from_raw_parts_mut(self.data.add(at), n) };
                let old = &before[at - from..at - from + n];
                let read = |first: usize, title: &mut [u8]| {
                    crate::host::read_buffer_into((start + at + first) as *const u8, title)
                };
                let Some((first, n)) =
                    back_piece(host, old, &mut title, &mut mask, &mut runs, read)
                else {
                    continue;
                };
                let at = at + first;
                crate::gpu_ro::checked(start + at, &runs);
                if !by_run {
                    land_runs::open(start + at, n, 1);
                }
                // Only the GPU's bytes (upstream #2009): the rest of the
                // stretch is the title's as read, and a title write landing
                // there since stays.
                for &(off, len) in &runs {
                    crate::host::write_mapped(
                        (start + at + off) as *mut u8,
                        title[off..].as_ptr(),
                        len,
                    );
                    written += len;
                }
            }
            // Our write shows as a title write at the copy's next refresh,
            // which copies those pages once more (some dozens of MB a
            // frame). Asking about the whole range here, to note them
            // current, cost more: 19-31 askings a frame over 110-174 MB of
            // view memory, each a walk of its guards.
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(
                crate::copystat::C::BackSyncUs,
                syncing.elapsed().as_micros() as u64,
            );
        }
        written
    }

    /// Offsets `[from, to)` of the copy are compared with the snapshot: for
    /// the frame line's counts.
    fn compared(&self, from: usize, to: usize) {
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::BackCompared, (to - from) as u64);
        let (bytes, ranges) = if self.window { (2, 5) } else { (3, 6) };
        BACK_CLASS[bytes].fetch_add((to - from) as u64, Ordering::Relaxed);
        BACK_CLASS[ranges].fetch_add(1, Ordering::Relaxed);
        if !self.window && self.len >= 1 << 20 {
            BACK_CLASS[4].fetch_add((to - from) as u64, Ordering::Relaxed);
        }
    }

    /// [`relay`]: the declared range `[address, address + len)` of a copy
    /// in the PC's memory is about to be looked through
    /// (`crate::shadow::find_all`) by the thread that settles: counted as
    /// [`Shadow::copy_back_with`] counts it.
    pub(crate) fn relay_compared(&self, address: usize, len: usize) {
        let (from, to) = self.inside(address, len);
        self.compared(from, to);
    }

    /// [`relay`], for a copy in the PC's memory: offsets `[at, at + n)`
    /// are a 64 KiB piece of a declared range that differed from the
    /// snapshot when it was looked through. What the card wrote there
    /// since the snapshot was last brought up goes into title memory, from
    /// the first to the last such byte, and into the snapshot, so that the
    /// next flight's merge finds only what the card writes from now on.
    /// The copy is read once and never written: a later flight's shaders
    /// may be writing it at this moment. Under the snapshot's lock, which
    /// [`Shadow::merge_under_writes`] holds while it reads title memory
    /// and puts the title's bytes into the copy and the snapshot: the two
    /// never see each other half done. `now` and `title` are scratch
    /// memory. Returns the bytes written to title memory.
    pub(crate) fn relay_merge(
        &self,
        at: usize,
        n: usize,
        now: &mut Vec<u8>,
        title: &mut Vec<u8>,
    ) -> usize {
        self.stamp.clear();
        let written = self.relay_merge_inner(at, n, now, title);
        crate::bvh_declare::landed(self.id, self.start, self.len, self.start + at as u64, written);
        #[cfg(feature = "diagnostics")]
        crate::trace_va::event("relay merge", self.start + at as u64, n as u64, written as u64);
        written
    }

    fn relay_merge_inner(
        &self,
        at: usize,
        n: usize,
        now: &mut Vec<u8>,
        title: &mut Vec<u8>,
    ) -> usize {
        let _break = crate::host::ask_share::BreakAfter::new(); // (`VICTORY_ASK_SHARE`) after the writes back
        let start = self.start as usize;
        if self.card.is_some() || self.rebar || n == 0 || at + n > self.len as usize {
            return 0;
        }
        let mut snapshot = self.before.lock().unwrap_or_else(|e| e.into_inner());
        let Some(before) = snapshot.as_mut() else {
            return 0;
        };
        now.clear();
        now.reserve(n);
        // SAFETY: inside the copy's mapping (checked above), read into
        // room just reserved; the card may write the mapping meanwhile, and
        // each byte read is one it held at some moment.
        unsafe {
            std::ptr::copy_nonoverlapping(self.data.add(at), now.as_mut_ptr(), n);
            now.set_len(n);
        }
        // SAFETY: the snapshot's allocation holds the copy's length
        // (`writing`), and these offsets are in a range declared and not
        // done with, whose bytes it holds; nothing else touches them
        // without the lock held here.
        let held = unsafe { std::slice::from_raw_parts_mut(before.as_mut_ptr().add(at), n) };
        if self.resync_count.load(Ordering::Acquire) > 0 {
            self.lazy_apply_flushed_baseline(at, held);
        }
        let Some(first) = first_difference(now, held) else {
            return 0;
        };
        let last = last_difference(now, held).unwrap_or(first);
        let (at, n) = (at + first, last + 1 - first);
        let (now, held) = (&now[first..=last], &mut held[first..=last]);
        title.clear();
        title.resize(n, 0);
        // Title memory not there: looked at again when the next flight
        // that declared the range lands (the snapshot stays as it is).
        if !crate::host::read_buffer_into((start + at) as *const u8, title) {
            return 0;
        }
        // The stretch as read: what the card did not change is the
        // title's, and may have been written again since.
        let as_read = merge_race_on().then(|| title.clone());
        if !merge_piece(now, held, title) {
            return 0;
        }
        if !land_runs::opened() {
            land_runs::open(start + at, n, 1);
        }
        merge_race(
            as_read.as_deref(),
            (self.start, self.len),
            start + at,
            &title[..],
            "pc relay",
        );
        crate::host::write_mapped((start + at) as *mut u8, title.as_ptr(), n);
        n
    }

    /// The 64 KiB pieces (cut at multiples of 64 KiB of title memory) of
    /// `[from, to)` of the copy that differ from `before` (the bytes from
    /// `from` on), as (offset, bytes) in order; compared on several threads
    /// when the range is big.
    fn differing(&self, from: usize, to: usize, before: &[u8]) -> Vec<(usize, usize)> {
        let (start, data) = (self.start as usize, self.data as usize);
        let scan = |a: usize, b: usize| -> Vec<(usize, usize)> {
            let mut found = Vec::new();
            let mut at = a;
            while at < b {
                let n = (PIECE - (start + at) % PIECE).min(b - at);
                // SAFETY: inside the mapping, which nothing writes while a
                // submission's results are compared.
                let host = unsafe { std::slice::from_raw_parts((data + at) as *const u8, n) };
                if host != &before[at - from..at - from + n] {
                    found.push((at, n));
                }
                at += n;
            }
            found
        };
        const PER_THREAD: usize = 16 << 20;
        let threads = ((to - from) / PER_THREAD).clamp(1, 8);
        if threads == 1 {
            return scan(from, to);
        }
        // Cut on piece boundaries, so that every thread sees whole pieces.
        let cut = |i: usize| {
            if i == threads {
                return to;
            }
            let at = from + (to - from) / threads * i;
            scan_boundary(start, from, at)
        };
        let scan = &scan;
        std::thread::scope(|s| {
            let parts: Vec<_> = (0..threads)
                .map(|i| {
                    let (a, b) = (cut(i), cut(i + 1));
                    s.spawn(move || scan(a, b))
                })
                .collect();
            parts
                .into_iter()
                .flat_map(|part| match part.join() {
                    Ok(found) => found,
                    Err(panic) => std::panic::resume_unwind(panic),
                })
                .collect()
        })
    }

    /// After [`Shadow::copy_back`] of a submission's ranges: every submitted
    /// step that declared one of `ranges` (`(address, end)`, as declared) is
    /// done with it (one submission runs at a time), and the snapshot with
    /// the last range.
    ///
    /// With [`relay`] several submissions may hold a range: `ranges` are
    /// those of one of them (each once), and a range is done with when the
    /// last submission that declared it is ([`Flights`]).
    pub(crate) fn copy_back_done(&self, ranges: &[(usize, usize)]) {
        if self.place.is_some() {
            // (El1xr) `VICTORY_INPLACE_WINDOWS`: the card wrote title memory
            // itself; copies of the same bytes are told now that it is done.
            if crate::inplace::windows_on() {
                for &(from, to) in ranges {
                    crate::inplace::told_written(from, to.saturating_sub(from));
                }
            }
            return;
        }
        #[cfg(feature = "diagnostics")]
        for &(a, e) in ranges {
            crate::trace_va::event("copy back done", a as u64, (e - a) as u64, 0);
            self.trace_differs("after copy back differs", a, e - a);
        }
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if relay() {
            let free = self
                .flights
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .done(ranges);
            pending.retain(|r| !free.contains(r));
        } else {
            pending.retain(|r| !ranges.contains(r));
        }
        self.has_pending
            .store(!pending.is_empty(), Ordering::Release);
        if !pending.is_empty() || self.card.is_some() {
            return;
        }
        if keeps() {
            // Kept for the next submission, if it is worth it (a megabyte
            // or more) and there is room.
            let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
            if !kept.1 && self.len >= 1 << 20 {
                if KEPT_BYTES.fetch_add(self.len, Ordering::Relaxed) + self.len <= kept_most() {
                    kept.1 = true;
                } else {
                    KEPT_BYTES.fetch_sub(self.len, Ordering::Relaxed);
                }
            }
            if kept.1 {
                return;
            }
            // Given back: nothing of it is current next time. (The lock
            // on the pieces ends here: `copy_back` takes it while it holds
            // the snapshot's.)
            kept.0.clear();
        }
        if let Some(bytes) = self.before.lock().unwrap_or_else(|e| e.into_inner()).take() {
            #[cfg(test)]
            no_notes_left(self.data, self.len as usize);
            give_back(bytes);
        }
    }

    /// The 64 KiB pieces (cut at multiples of 64 KiB of title memory, as
    /// [`Shadow::differing`] cuts them) that hold offsets `[from, to)` of
    /// the copy; `from < to`.
    fn pieces(&self, from: usize, to: usize) -> std::ops::Range<usize> {
        pieces_of(self.start as usize, from, to)
    }

    /// The offsets in the copy that piece `piece` holds.
    fn piece(&self, piece: usize) -> (usize, usize) {
        piece_at(self.start as usize, self.len as usize, piece)
    }

    /// The copy's bytes at offsets `[from, to)` change: a kept snapshot is
    /// not current there any more.
    fn changed(&self, from: usize, to: usize) {
        if !keeps() || from >= to {
            return;
        }
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        if kept.0.is_empty() {
            return;
        }
        for piece in self.pieces(from, to) {
            kept.0[piece] = false;
        }
    }

    /// Whether shaders of a submission not yet copied back may be writing
    /// the copy.
    pub(crate) fn writes_pending(&self) -> bool {
        self.has_pending.load(Ordering::Acquire)
    }

    /// Stamps the `Host::fence` value signalled after a GPU submission that
    /// declared shader writes on this shadow (monotonic max).
    pub(crate) fn note_write_fence(&self, fence: u64) {
        self.last_write_fence.fetch_max(fence, Ordering::Release);
    }

    /// Whether [`Shadow::update`] of `[address, address + len)` would leave
    /// title bytes behind: a range shaders may be writing holds a page the
    /// title wrote since the copy last took it. The answer comes from the
    /// write-watch journal alone, as the submission's one asking left it
    /// (`crate::watch::asked`); where the journal cannot say (memory not
    /// write-watched, a range not asked about) it is yes. A page the copy
    /// never took whole counts as written if the title ever wrote it.
    ///
    /// For submissions sent to the card without a wait
    /// (`crate::host::late`): the ranges are those of flights in the air,
    /// which are then settled before this refresh.
    pub(crate) fn stale_under_writes(&self, address: usize, len: usize) -> bool {
        if !self.has_pending.load(Ordering::Acquire) {
            return false;
        }
        let (start, end) = (self.start as usize, (self.start + self.len) as usize);
        let (from, to) = (address.max(start), (address + len).min(end));
        if from >= to {
            return false;
        }
        let busy: Vec<(usize, usize)> = self
            .pending
            .look()
            .overlapping(from, to)
            .map(|(a, e)| (a.max(from), e.min(to)))
            .collect();
        if busy.is_empty() {
            return false;
        }
        if self.watched.load(Ordering::Relaxed) == NOT_WATCHED {
            return true;
        }
        let base = start / PAGE;
        let has_deferred = self.deferred_count.load(Ordering::Acquire) > 0;
        if self.resync_count.load(Ordering::Acquire) > 0 {
            for &(a, e) in &busy {
                for page in a / PAGE..e.div_ceil(PAGE) {
                    if page >= base
                        && (page - base) < self.lazy_state.len()
                        && self.lazy_state[page - base].load(Ordering::Acquire) == LAZY_RESYNC
                    {
                        return true;
                    }
                }
            }
        }
        let copied = self.copied.look();
        busy.into_iter()
            .any(|(a, e)| match crate::watch::asked(a, e) {
                Some((_, written)) => stale_pages_in(base, &copied.at, a, e, &written)
                    .into_iter()
                    .any(|p| {
                        !has_deferred
                            || !is_lazy_held(self.lazy_state[p - base].load(Ordering::Acquire))
                    }),
                None => true,
            })
    }

    /// Whether `[address, address + len)` overlaps both `self.pending` and at
    /// least one `LAZY_RESYNC` page (used by `host::stale_under_flights` for
    /// UAV-only `Step::GpuWrite` commands without a preceding `Step::Refresh`).
    pub(crate) fn has_lazy_resync_under_writes(&self, address: usize, len: usize) -> bool {
        if self.resync_count.load(Ordering::Acquire) == 0
            || !self.has_pending.load(Ordering::Acquire)
        {
            return false;
        }
        let (start, end) = (self.start as usize, (self.start + self.len) as usize);
        let (from, to) = (address.max(start), address.saturating_add(len).min(end));
        if from >= to {
            return false;
        }
        let busy: Vec<(usize, usize)> = self
            .pending
            .look()
            .overlapping(from, to)
            .map(|(a, e)| (a.max(from), e.min(to)))
            .collect();
        if busy.is_empty() {
            return false;
        }
        let base = start / PAGE;
        for (a, e) in busy {
            for page in a / PAGE..e.div_ceil(PAGE) {
                if page >= base
                    && (page - base) < self.lazy_state.len()
                    && self.lazy_state[page - base].load(Ordering::Acquire) == LAZY_RESYNC
                {
                    return true;
                }
            }
        }
        false
    }

    /// Where [`Shadow::stale_under_writes`] says yes: puts the bytes the
    /// title changed into the copy, in the ranges shaders may be writing,
    /// and only those bytes, so that what the shaders write beside them
    /// stays (`crate::host::late_exact`). For each page of such a range
    /// that the title wrote since the copy last took it, title memory as
    /// it is now is compared with what the copy held when the range was
    /// given to the shaders: the copy's CPU side for a copy in the card's
    /// memory (the changed runs go up before the next submission, each a
    /// copy of its own bytes, `runs_left` of them at most), the snapshot
    /// for the others (the changed bytes go into the copy and into the
    /// snapshot, so the compare after the card ran takes them for the
    /// title's and not the shaders').
    ///
    /// Whether the caller must still settle the flights: the journal
    /// cannot say what was written, a snapshot is missing, or `runs_left`
    /// ran out. Pages done before that stay done.
    pub(crate) fn merge_under_writes(
        &self,
        address: usize,
        len: usize,
        runs_left: &mut usize,
    ) -> bool {
        if !self.has_pending.load(Ordering::Acquire) {
            return false;
        }
        self.stamp.clear();
        let (start, end) = (self.start as usize, (self.start + self.len) as usize);
        let (from, to) = (address.max(start), (address + len).min(end));
        if from >= to {
            return false;
        }
        let busy: Vec<(usize, usize)> = self
            .pending
            .look()
            .overlapping(from, to)
            .map(|(a, e)| (a.max(from), e.min(to)))
            .collect();
        if busy.is_empty() {
            return false;
        }
        let watched = self.watched.load(Ordering::Relaxed);
        if watched == NOT_WATCHED {
            MERGED[3].fetch_add(1, Ordering::Relaxed);
            return true;
        }
        let busy = if busy.len() > 1 { joined(busy) } else { busy };
        let base = start / PAGE;
        let has_deferred = self.deferred_count.load(Ordering::Acquire) > 0;
        if self.resync_count.load(Ordering::Acquire) > 0 {
            for &(a, e) in &busy {
                for page in a / PAGE..e.div_ceil(PAGE) {
                    if page >= base
                        && (page - base) < self.lazy_state.len()
                        && self.lazy_state[page - base].load(Ordering::Acquire) == LAZY_RESYNC
                    {
                        return true;
                    }
                }
            }
        }
        // A page's bytes, kept by the thread for its next merge
        // (fxceless/victory-fork #1437): not 64 KiB made and zeroed a call.
        let mut page_buf = MergePage::take();
        for (a, e) in busy {
            if watched == 1 {
                let clean = if clean_lockfree::on() {
                    crate::watch::nothing_new_atomic(a, e, base, self.copied.atomic_at())
                } else {
                    let copied = self.copied.look();
                    crate::watch::nothing_new(a, e, base, &copied.at)
                };
                if clean {
                    continue;
                }
            }
            // As the refresh itself asks (`update_free`): the journal if
            // the submission's asking covered the range, else the kernel,
            // else the guards. The journal alone said nothing for copies
            // of view memory, which is guarded and not write-watched, and
            // those were all of run 99's cases: the flights were settled
            // 4-5 times a frame for "0 pages looked at".
            let Some((now, written)) = crate::watch::writes(a, e, true) else {
                MERGED[4].fetch_add(1, Ordering::Relaxed);
                return true;
            };
            let stale: Vec<(usize, u64)> = {
                let copied = self.copied.look();
                stale_pages_in(base, &copied.at, a, e, &written)
                    .into_iter()
                    .filter(|&p| {
                        !has_deferred
                            || !is_lazy_held(self.lazy_state[p - base].load(Ordering::Acquire))
                    })
                    .map(|page| (page, copied.get(page - base).unwrap_or(0)))
                    .collect()
            };
            if stale.is_empty() {
                continue;
            }
            if crate::shadow_under::on() {
                if self.merge_under_writes_slots(a, e, start, end, base, now, &stale, runs_left) {
                    return true;
                }
                continue;
            }
            if page_buf.0.is_empty() {
                page_buf.0.resize(PAGE, 0u8);
            }
            for (page, prev_at) in stale {
                let st_before = self.lazy_state[page - base].load(Ordering::Acquire);
                if is_lazy_held(st_before) {
                    continue;
                }
                if st_before == LAZY_RESYNC {
                    return true;
                }
                let mask = crate::watch::stale_mask(page, prev_at);
                let sub_ranges = mask_sub_ranges(page, mask, a, e);
                let mut any_read = false;
                let mut all_read = true;
                for (lo, hi) in sub_ranges {
                    let n = hi - lo;
                    let title = &mut page_buf.0[..n];
                    // The lock of the copy's reference (the snapshot, or the
                    // CPU's side of a copy in the card's memory), from before
                    // title memory is read until the title's bytes are in: with
                    // the copy-back on its own thread ([`relay`]) that thread
                    // puts what the card wrote into title memory and into the
                    // reference under the same lock, and a page read before
                    // such a merge and compared after it would take the card's
                    // bytes for the title's.
                    let at = lo - start;
                    let _card_side = self.card.as_ref().map(|card| card.lock_side(at, n));
                    let mut before = self
                        .card
                        .is_none()
                        .then(|| self.before.lock().unwrap_or_else(|e| e.into_inner()));
                    // A page that is not there is left as it is, and looked at
                    // again next time.
                    if !crate::host::read_into_fast(lo as *const u8, title) {
                        all_read = false;
                        continue;
                    }
                    // Re-check after `read_into_fast`: if a concurrent VEH fault
                    // transitioned this page to `LAZY_RESYNC`, settle in-flight
                    // flights instead of misclassifying prior GPU bytes as CPU writes.
                    if self.lazy_state[page - base].load(Ordering::Acquire) == LAZY_RESYNC {
                        return true;
                    }
                    if !any_read {
                        any_read = true;
                        MERGED[0].fetch_add(1, Ordering::Relaxed);
                    }
                    if self.card.is_some() {
                        debug_assert!(
                            !self.transient(),
                            "no shader writes reach a transient window"
                        );
                        // SAFETY: inside the mapping of the copy's CPU side,
                        // which only the submitting thread writes.
                        let held = unsafe { std::slice::from_raw_parts_mut(self.data.add(at), n) };
                        if fast::on() && under_writes_words() && *runs_left >= n / 8 + 2 {
                            let runs = fast::word_runs_and_update(lo, title, held);
                            *runs_left -= runs.len();
                            let bytes: usize = runs.iter().map(|&(_, m)| m).sum();
                            MERGED[1].fetch_add(runs.len() as u64, Ordering::Relaxed);
                            MERGED[2].fetch_add(bytes as u64, Ordering::Relaxed);
                            self.card_changed_runs(at, &runs, false);
                        } else {
                            let runs = changed_runs(title, held);
                            // (Neptune) As whole 32-bit words of title memory, joined
                            // where they touch (`under_writes_words`).
                            let runs = if under_writes_words() {
                                widen_to_words(lo, n, runs)
                            } else {
                                runs
                            };
                            if runs.len() > *runs_left {
                                MERGED[5].fetch_add(1, Ordering::Relaxed);
                                return true;
                            }
                            *runs_left -= runs.len();
                            for &(r, m) in &runs {
                                held[r..r + m].copy_from_slice(&title[r..r + m]);
                                MERGED[2].fetch_add(m as u64, Ordering::Relaxed);
                            }
                            MERGED[1].fetch_add(runs.len() as u64, Ordering::Relaxed);
                            // (Neptune) One taking of the lock for the page's runs:
                            // there are hundreds to a page. Never coalesce here: the
                            // gaps between changed runs may hold live shader writes.
                            self.card_changed_runs(at, &runs, false);
                        }
                    } else {
                        let Some(snapshot) = before.as_mut().and_then(|g| g.as_mut()) else {
                            MERGED[6].fetch_add(1, Ordering::Relaxed);
                            return true;
                        };
                        // SAFETY: the snapshot's allocation holds the copy's
                        // bytes at the copy's offsets (`writing`), and these
                        // are in a declared range.
                        let held = unsafe {
                            std::slice::from_raw_parts_mut(snapshot.as_mut_ptr().add(at), n)
                        };
                        for (r, m) in changed_runs(title, held) {
                            // SAFETY: inside the copy's mapping. The card may be
                            // writing the copy beside these bytes; they are
                            // written here and nothing around them.
                            unsafe {
                                std::ptr::copy_nonoverlapping(
                                    title.as_ptr().add(r),
                                    self.data.add(at + r),
                                    m,
                                )
                            };
                            held[r..r + m].copy_from_slice(&title[r..r + m]);
                            MERGED[1].fetch_add(1, Ordering::Relaxed);
                            MERGED[2].fetch_add(m as u64, Ordering::Relaxed);
                        }
                    }
                    drop(before);
                }
                // Taken, if all sub-ranges were read and the range holds all of
                // the page that is in the copy; else the rest of it is the
                // refresh's, which notes only whole pages, and the page is
                // looked at again.
                if all_read && (page * PAGE).max(start) >= a && ((page + 1) * PAGE).min(end) <= e {
                    let mut copied = self.copied.lock().unwrap_or_else(|e| e.into_inner());
                    copied.set(page - base, now);
                    copied.forget_page(page);
                }
            }
        }
        false
    }

    /// Lock-free `UnderSlots` fast path for [`Self::merge_under_writes`]
    /// (`VICTORY_UNDER_SLOTS=1`, port of `trustno1-coder` PR #1400): holds
    /// `card.lock_side` / `self.before` once for `(a, e)`, writes per-page
    /// results into lock-free `UnderSlots`, and batches `card.dirty`,
    /// `self.copied`, and `MERGED` updates into one lock / atomic add each.
    #[allow(clippy::too_many_arguments)]
    fn merge_under_writes_slots(
        &self,
        a: usize,
        e: usize,
        start: usize,
        end: usize,
        base: usize,
        now: u64,
        stale: &[(usize, u64)],
        runs_left: &mut usize,
    ) -> bool {
        use crate::shadow_under::{PageMerge, UnderSlots, for_each_page, push_dirty_runs};
        use std::sync::atomic::{AtomicBool, AtomicI64};

        let _side = self.card.as_ref().map(|c| c.lock_side(a - start, e - a));
        let mut before = self
            .card
            .is_none()
            .then(|| self.before.lock().unwrap_or_else(|e| e.into_inner()));
        let held_base = if self.card.is_some() {
            debug_assert!(
                !self.transient(),
                "no shader writes reach a transient window"
            );
            self.data as usize
        } else {
            let Some(snapshot) = before.as_mut().and_then(|g| g.as_mut()) else {
                MERGED[6].fetch_add(1, Ordering::Relaxed);
                return true;
            };
            snapshot.as_mut_ptr() as usize
        };
        let carded = self.card.is_some();
        let data_base = self.data as usize;
        let done = UnderSlots::new(stale.len());
        let left = AtomicI64::new(*runs_left as i64);
        let over = AtomicBool::new(false);
        let resync_hit = AtomicBool::new(false);
        let fast_on = fast::on();
        let words_on = under_writes_words();

        for_each_page(stale.len(), |i| {
            if over.load(Ordering::Relaxed) || resync_hit.load(Ordering::Relaxed) {
                return;
            }
            let (page, prev_at) = stale[i];
            let st_before = self.lazy_state[page - base].load(Ordering::Acquire);
            if is_lazy_held(st_before) {
                return;
            }
            if st_before == LAZY_RESYNC {
                resync_hit.store(true, Ordering::Relaxed);
                return;
            }
            let mask = crate::watch::stale_mask(page, prev_at);
            let sub_ranges = mask_sub_ranges(page, mask, a, e);
            let mut page_buf = MergePage::take();
            if page_buf.0.is_empty() {
                page_buf.0.resize(PAGE, 0u8);
            }
            let mut any_read = false;
            let mut all_read = true;
            let mut runs_abs: Vec<(usize, usize)> = Vec::new();
            let mut run_count = 0usize;
            let mut bytes = 0usize;
            for (lo, hi) in sub_ranges {
                if over.load(Ordering::Relaxed) || resync_hit.load(Ordering::Relaxed) {
                    return;
                }
                let n = hi - lo;
                let title = &mut page_buf.0[..n];
                let at = lo - start;
                if !crate::host::read_into_fast(lo as *const u8, title) {
                    all_read = false;
                    continue;
                }
                if self.lazy_state[page - base].load(Ordering::Acquire) == LAZY_RESYNC {
                    resync_hit.store(true, Ordering::Relaxed);
                    return;
                }
                any_read = true;
                if carded {
                    // SAFETY: distinct pages `page` in `stale`, and `_side` is held
                    // for `[a - start, e - start)` covering `[at, at + n)`.
                    let held =
                        unsafe { std::slice::from_raw_parts_mut((held_base as *mut u8).add(at), n) };
                    let cur_left = left.load(Ordering::Relaxed);
                    let runs = if fast_on && words_on && cur_left >= (n / 8 + 2) as i64 {
                        let runs = fast::word_runs_and_update(lo, title, held);
                        left.fetch_sub(runs.len() as i64, Ordering::Relaxed);
                        runs
                    } else {
                        let runs = changed_runs(title, held);
                        let runs = if words_on {
                            widen_to_words(lo, n, runs)
                        } else {
                            runs
                        };
                        if left.fetch_sub(runs.len() as i64, Ordering::Relaxed)
                            < runs.len() as i64
                        {
                            over.store(true, Ordering::Relaxed);
                            return;
                        }
                        for &(r, m) in &runs {
                            held[r..r + m].copy_from_slice(&title[r..r + m]);
                        }
                        runs
                    };
                    run_count += runs.len();
                    for (r, m) in runs {
                        bytes += m;
                        runs_abs.push((at + r, at + r + m));
                    }
                } else {
                    // SAFETY: distinct pages `page` in `stale`, and `before` lock is held.
                    let held =
                        unsafe { std::slice::from_raw_parts_mut((held_base as *mut u8).add(at), n) };
                    for (r, m) in changed_runs(title, held) {
                        unsafe {
                            std::ptr::copy_nonoverlapping(
                                title.as_ptr().add(r),
                                (data_base as *mut u8).add(at + r),
                                m,
                            );
                        }
                        held[r..r + m].copy_from_slice(&title[r..r + m]);
                        run_count += 1;
                        bytes += m;
                    }
                }
            }
            let mark_copied =
                all_read && (page * PAGE).max(start) >= a && ((page + 1) * PAGE).min(end) <= e;
            // SAFETY: disjoint index `i`.
            unsafe {
                done.put(
                    i,
                    PageMerge::Done {
                        any_read,
                        mark_copied,
                        runs: runs_abs,
                        run_count,
                        bytes,
                    },
                );
            }
        });

        drop(before);
        drop(_side);

        let results = done.into_vec();
        let mut total_pages_read = 0usize;
        let mut total_runs = 0usize;
        let mut total_bytes = 0usize;
        let mut total_dirty_runs = 0usize;
        let mut any_mark_copied = false;
        for r in &results {
            if let PageMerge::Done {
                any_read,
                mark_copied,
                runs,
                run_count,
                bytes,
            } = r
            {
                if *any_read {
                    total_pages_read += 1;
                }
                if *mark_copied {
                    any_mark_copied = true;
                }
                total_runs += *run_count;
                total_bytes += *bytes;
                total_dirty_runs += runs.len();
            }
        }

        if let Some(card) = &self.card
            && total_dirty_runs > 0
        {
            let mut dirty = card.dirty.lock().unwrap_or_else(|e| e.into_inner());
            dirty.reserve(total_dirty_runs);
            for r in &results {
                if let PageMerge::Done { runs, .. } = r {
                    push_dirty_runs(&mut dirty, runs);
                }
            }
            if !dirty.is_empty() {
                card.has_dirty.store(true, Ordering::Release);
            }
            drop(dirty);
            self.card_flag(card);
        }

        if any_mark_copied {
            let mut copied = self.copied.lock().unwrap_or_else(|e| e.into_inner());
            for (idx, r) in results.iter().enumerate() {
                if let PageMerge::Done {
                    mark_copied: true, ..
                } = r
                {
                    let page = stale[idx].0;
                    copied.set(page - base, now);
                    copied.forget_page(page);
                }
            }
        }

        if total_pages_read > 0 {
            MERGED[0].fetch_add(total_pages_read as u64, Ordering::Relaxed);
        }
        if total_runs > 0 {
            MERGED[1].fetch_add(total_runs as u64, Ordering::Relaxed);
        }
        if total_bytes > 0 {
            MERGED[2].fetch_add(total_bytes as u64, Ordering::Relaxed);
        }
        *runs_left = left.load(Ordering::Relaxed).max(0) as usize;

        if resync_hit.load(Ordering::Relaxed) {
            return true;
        }
        if over.load(Ordering::Relaxed) {
            MERGED[5].fetch_add(1, Ordering::Relaxed);
            return true;
        }
        false
    }

    /// At submission: copies what changed of `[address, address + len)`
    /// since it was last copied (all of it if the memory is not
    /// write-watched). Returns the bytes copied.
    pub(crate) fn update(self: &Arc<Self>, address: usize, len: usize) -> usize {
        #[cfg(feature = "diagnostics")]
        if crate::trace_va::on() {
            let end = address + len;
            let busy = if self.has_pending.load(Ordering::Acquire) {
                let pending = self.pending.look();
                pending.overlapping(address, end).count() as u64
            } else {
                0
            };
            crate::trace_va::event("refresh pending", address as u64, len as u64, busy);
            self.trace_differs("refresh differs", address, len);
        }
        let n = self.update_inner(address, len);
        #[cfg(feature = "diagnostics")]
        crate::trace_va::event("refresh copied", address as u64, len as u64, n as u64);
        n
    }

    /// (diagnostics, `VICTORY_TRACE_VA`) Logs how many bytes of title memory
    /// `[address, address + len)` differ from the copy's CPU side, and where
    /// the first one is; only for traced ranges of a copy not in place.
    #[cfg(feature = "diagnostics")]
    fn trace_differs(&self, what: &str, address: usize, len: usize) {
        if self.place.is_some()
            || self.window
            || self.transient()
            || self.data.is_null()
            || !crate::trace_va::watched(address as u64, len as u64)
        {
            return;
        }
        let (start, end) = (self.start as usize, (self.start + self.len) as usize);
        let (from, to) = (address.max(start), (address + len).min(end));
        if from >= to {
            return;
        }
        let mut title = vec![0u8; to - from];
        if !crate::host::read_into_fast(from as *const u8, &mut title) {
            return;
        }
        // SAFETY: inside the mapping of the copy's CPU side.
        let held = unsafe { std::slice::from_raw_parts(self.data.add(from - start), to - from) };
        let mut first = None;
        let mut n = 0u64;
        for (i, (a, b)) in title.iter().zip(held).enumerate() {
            if a != b {
                first.get_or_insert(i);
                n += 1;
            }
        }
        if let Some(i) = first {
            let kind = if self.card.is_some() { " (card)" } else { " (host)" };
            crate::trace_va::event(&format!("{what}{kind}"), (from + i) as u64, 1, n);
        }
    }

    fn update_inner(self: &Arc<Self>, address: usize, len: usize) -> usize {
        // In place: the card reads title memory itself.
        if self.place.is_some() {
            return 0;
        }
        let (start, end) = (self.start as usize, (self.start + self.len) as usize);
        let (from, to) = (address.max(start), (address + len).min(end));
        if from >= to {
            return 0;
        }
        // (`VICTORY_REFRESH_STAMP`) Refreshed whole already in this stretch of the submission.
        let stamp = refresh_stamp::epoch_if_on().filter(|_| self.stampable());
        if let Some(epoch) = stamp
            && self.stamp.holds(epoch, from, to)
        {
            refresh_stamp::answered();
            return 0;
        }
        if !self.has_pending.load(Ordering::Acquire) {
            let bytes = self.update_free(from, to, &[]);
            if let Some(epoch) = stamp {
                self.stamp.set(epoch, from, to);
            }
            return bytes;
        }
        let prof_p = crate::refresh_prof::start();
        let mut busy: Vec<(usize, usize)> = self.pending.look().overlapping(from, to).collect();
        if prof_p.is_some() {
            crate::refresh_prof::add(crate::refresh_prof::P::PendingCalls, 1);
            crate::refresh_prof::finish(crate::refresh_prof::P::PendingUs, prof_p);
        }
        if !busy.is_empty() {
            // Around ranges shaders are writing: the gaps, each as below
            // (in the world most submissions have such ranges; copying the
            // gaps whole cost ~1 s per frame).
            busy.sort_unstable();
            if refresh_gaps::on()
                && let Some(bytes) = self.update_gaps(&refresh_gaps::gaps(from, to, &busy), &busy)
            {
                return bytes;
            }
            let (mut at, mut bytes) = (from, 0);
            for &(a, e) in &busy {
                if a > at {
                    bytes += self.update_free(at, a, &busy);
                }
                at = at.max(e);
            }
            if at < to {
                bytes += self.update_free(at, to, &busy);
            }
            return bytes;
        }
        let bytes = self.update_free(from, to, &[]);
        if let Some(epoch) = stamp {
            self.stamp.set(epoch, from, to);
        }
        bytes
    }

    /// Which kind of copy this is, for `crate::copy_profile`.
    fn profile_kind(&self) -> crate::copy_profile::ShadowKind {
        use crate::copy_profile::ShadowKind;
        match (self.window, self.rebar, self.transient(), self.card.is_some()) {
            (true, true, _, _) => ShadowKind::WinRebar,
            (true, _, true, _) => ShadowKind::WinTransient,
            (true, _, _, true) => ShadowKind::WinCard,
            (true, _, _, false) => ShadowKind::WinHost,
            (false, _, _, true) => ShadowKind::BufCard,
            (false, _, _, false) => ShadowKind::BufHost,
        }
    }

    /// The end of a refresh of `[from, to)` that copied `copied` bytes, for
    /// `crate::copy_profile` (`started` when it is on).
    fn profiled(
        &self,
        started: Option<std::time::Instant>,
        from: usize,
        to: usize,
        copied: usize,
        unwatched: bool,
    ) {
        if let Some(started) = started {
            crate::copy_profile::end(
                self.id,
                self.start,
                self.len,
                self.profile_kind(),
                to - from,
                copied,
                started.elapsed().as_micros() as u64,
                unwatched,
            );
        }
    }

    /// [`Shadow::update`] of `[from, to)` (inside the buffer) where no
    /// shader writes.
    fn update_free(
        self: &Arc<Self>,
        from: usize,
        to: usize,
        skip_busy: &[(usize, usize)],
    ) -> usize {
        let profiled = crate::copy_profile::enabled().then(|| {
            crate::copy_profile::begin(crate::watch::is_known_view(from));
            std::time::Instant::now()
        });
        // Detect any overlapping OTHER shadow's deferred pages WITHOUT flushing
        // or unprotecting them: marking those pages stale (`copied = 0`) makes
        // `copy_stale` -> `copy` -> `host::copy_mapped` read their fresh GPU
        // bytes directly from the owning shadow via self-bypass while keeping
        // the owning shadow's pages GPU-resident (`PAGE_NOACCESS`, zero VEH
        // faults, zero `LAZY_RESYNC` ping-pong).
        let other_deferred = if LAZY_ARMED_COUNT.load(Ordering::Acquire) > 0 {
            lazy_other_deferred_pages(self.id, from, to)
        } else {
            Vec::new()
        };
        if !other_deferred.is_empty() {
            let base = self.start as usize / PAGE;
            let mut copied = self.copied.lock().unwrap_or_else(|e| e.into_inner());
            for &page in &other_deferred {
                if page >= base {
                    copied.set(page - base, 0);
                }
            }
        }
        if self.deferred_count.load(Ordering::Acquire) > 0
            || self.resync_count.load(Ordering::Acquire) > 0
        {
            self.lazy_prepare_update(from, to, skip_busy);
        }
        let w = self.watched.load(Ordering::Relaxed);
        crate::refresh_prof::add(crate::refresh_prof::P::Calls, 1);
        crate::refresh_prof::add(crate::refresh_prof::P::Span, (to - from) as u64);
        if w != NOT_WATCHED {
            let skip = crate::cold_skip::on();
            let asking = crate::refresh_prof::start();
            if w == 1 {
                let clean = if !skip && clean_lockfree::on() {
                    crate::watch::nothing_new_atomic(
                        from,
                        to,
                        self.start as usize / PAGE,
                        self.copied.atomic_at(),
                    )
                } else {
                    let copied = self.copied.look();
                    if skip {
                        crate::watch::nothing_new_cold(
                            from,
                            to,
                            self.start as usize / PAGE,
                            &copied.at,
                            &copied.verified,
                        )
                    } else {
                        crate::watch::nothing_new(from, to, self.start as usize / PAGE, &copied.at)
                    }
                };
                // (`VICTORY_REFRESH_SKIP`) Asked earlier in this submission, nothing written since.
                let clean = clean
                    || (!skip
                        && clean_lockfree::on()
                        && crate::refresh_skip::skip(from, to, self.start as usize / PAGE, self.copied.atomic_at()))
                    // (`VICTORY_PARTIAL_CLEAN`) Pages held in part by spans that hold the range.
                    || (!skip
                        && clean_lockfree::on()
                        && partial_clean::clean(&self.copied, self.copied.atomic_at(), self.start as usize / PAGE, from, to));
                if clean {
                    crate::refresh_prof::add(crate::refresh_prof::P::CleanCalls, 1);
                    crate::refresh_prof::finish(crate::refresh_prof::P::CleanUs, asking);
                    self.refresh_check(from, to);
                    #[cfg(feature = "diagnostics")]
                    {
                        use crate::copystat::{C, add};
                        add(C::Checked, (to - from) as u64);
                        add(C::Unchanged, (to - from) as u64);
                    }
                    return 0;
                }
            }
            let mut marks = Vec::new();
            let answer = if skip {
                crate::watch::writes_marked(from, to, true, &mut marks)
            } else {
                crate::watch::writes(from, to, true)
            };
            crate::refresh_prof::add(crate::refresh_prof::P::AskCalls, 1);
            crate::refresh_prof::finish(crate::refresh_prof::P::AskUs, asking);
            if let Some((now, written)) = answer {
                self.watched.store(1, Ordering::Relaxed);
                crate::refresh_skip::asked(from, to);
                let stale = crate::refresh_prof::start();
                // With `VICTORY_DIRTY_4K`: the 4 KiB pages the kernel found, read before the copy's lock.
                // Counted only when the table is read (not with `VICTORY_SUBPAGES_SKIP` acting).
                let prof_sub = crate::watch::dirty4k_kept()
                    .then(crate::refresh_prof::start)
                    .flatten();
                let subs = crate::watch::subpages(from, to);
                if prof_sub.is_some() {
                    crate::refresh_prof::add(crate::refresh_prof::P::SubpagesCalls, 1);
                    crate::refresh_prof::finish(crate::refresh_prof::P::SubpagesUs, prof_sub);
                }
                let copied = if skip {
                    self.copy_stale_cold(from, to, now, &written, &subs, &marks)
                } else {
                    self.copy_stale(from, to, now, &written, &subs)
                };
                crate::refresh_prof::finish(crate::refresh_prof::P::StaleCopyUs, stale);
                crate::refresh_prof::add(crate::refresh_prof::P::StaleBytes, copied as u64);
                // Keep pages still deferred in another shadow marked `0` so
                // future GPU writes on that owning shadow remain visible to
                // this overlapping shadow on subsequent refreshes.
                if !other_deferred.is_empty() {
                    let base = self.start as usize / PAGE;
                    let mut c = self.copied.lock().unwrap_or_else(|e| e.into_inner());
                    for &page in &other_deferred {
                        if page >= base {
                            c.set(page - base, 0);
                        }
                    }
                }
                self.refresh_check(from, to);
                self.profiled(profiled, from, to, copied, false);
                #[cfg(feature = "diagnostics")]
                {
                    use crate::copystat::{C, add};
                    add(C::Checked, (to - from) as u64);
                    add(C::Unchanged, (to - from).saturating_sub(copied) as u64);
                }
                return copied;
            }
            self.watched.store(NOT_WATCHED, Ordering::Relaxed);
        }
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        let prof_u = crate::refresh_prof::start();
        let bytes = if self.deferred_count.load(Ordering::Acquire) > 0 {
            self.copy_unwatched_skipping_deferred(from, to)
        } else if !in_wide() && to - from >= 1 << 20 && wide_threads() > 1 {
            const CHUNK: usize = 256 * 1024;
            let count = (to - from).div_ceil(CHUNK);
            let me = Arc::clone(self);
            wide_chunks(count, 1, move |s, e| {
                for i in s..e {
                    let a = from + i * CHUNK;
                    let b = from + ((i + 1) * CHUNK).min(to - from);
                    me.copy(a, b);
                }
            });
            to - from
        } else {
            self.copy(from, to)
        };
        if prof_u.is_some() {
            crate::refresh_prof::add(crate::refresh_prof::P::UnwatchedCalls, 1);
            crate::refresh_prof::finish(crate::refresh_prof::P::UnwatchedUs, prof_u);
        }
        self.profiled(profiled, from, to, bytes, true);
        #[cfg(feature = "diagnostics")]
        {
            crate::copystat::add(crate::copystat::C::WholeBytes, bytes as u64);
            if bytes > 0 {
                crate::copystat::whole(from, bytes, started.elapsed().as_micros() as u64);
            }
        }
        bytes
    }

    /// Diagnostic (`VICTORY_REFRESH_CHECK=1`; off by default): after a
    /// refresh of `[from, to)` that trusted the write watch or the guards,
    /// the first 256 bytes of every 64 KiB block of it are read from title
    /// memory and compared with the copy. A block that differs on three
    /// refreshes in a row was changed with nothing to tell of it (a write
    /// through another view of its pages, as DirectStorage's page
    /// destinations make) and the card reads old bytes there: said with
    /// the copy and the address. One that differs once is a write of the
    /// title's that arrived between the refresh and the look.
    fn refresh_check(&self, from: usize, to: usize) {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*ON.get_or_init(|| std::env::var_os("VICTORY_REFRESH_CHECK").is_some_and(|v| v == "1"))
        {
            return;
        }
        // A transient window has no CPU side to look at; a rebar window's is write-combined
        // memory, which the CPU does not read.
        if self.data.is_null() || self.rebar {
            return;
        }
        const SAMPLE: usize = 256;
        // Blocks found differing: how many refreshes in a row.
        static DIFFERING: Mutex<Option<std::collections::HashMap<usize, u32>>> = Mutex::new(None);
        static SAID: AtomicU64 = AtomicU64::new(0);
        let start = self.start as usize;
        let base = start / PAGE;
        let has_deferred = self.deferred_count.load(Ordering::Acquire) > 0;
        let mut title = [0u8; SAMPLE];
        let mut at = from;
        while at < to {
            let idx = (at / PAGE) - base;
            if has_deferred && is_lazy_held(self.lazy_state[idx].load(Ordering::Acquire)) {
                at = (at / PAGE + 1) * PAGE;
                continue;
            }
            let n = SAMPLE.min(to - at);
            if crate::host::read_into(at as *const u8, &mut title[..n]) {
                // SAFETY: `[from, to)` lies inside the buffer (`update`),
                // so these bytes are inside the copy's mapping.
                let copy = unsafe {
                    std::slice::from_raw_parts(self.data.add(at - start).cast_const(), n)
                };
                let mut map = DIFFERING.lock().unwrap_or_else(|e| e.into_inner());
                let map = map.get_or_insert_with(Default::default);
                if copy == &title[..n] {
                    map.remove(&at);
                } else {
                    let times = map.entry(at).or_insert(0);
                    *times += 1;
                    if *times == 3 {
                        let said = SAID.fetch_add(1, Ordering::Relaxed) + 1;
                        if said <= 64 || said.is_power_of_two() {
                            tracing::warn!(
                                said,
                                copy = self.id,
                                copy_start = format_args!("{start:#x}"),
                                copy_bytes = self.len,
                                address = format_args!("{at:#x}"),
                                refreshed = format_args!("{from:#x}..{to:#x}"),
                                on_the_card = self.card.is_some(),
                                window = self.window,
                                "a host copy of title memory is stale after its refresh, three times in a row:                                  the memory changed with nothing to tell of it (VICTORY_REFRESH_CHECK=1)"
                            );
                        }
                    }
                }
            }
            // The first bytes of the next 64 KiB block.
            at = (at / PAGE + 1) * PAGE;
        }
    }

    /// Copies the pages of `[from, to)` written after their last copy
    /// (`written`: last writes by page, in page order; `now`: this
    /// asking), whole pages within the buffer.
    fn copy_runs_wide(self: &Arc<Self>, runs: impl Iterator<Item = (usize, usize)>) -> usize {
        const CHUNK: usize = 64 * 1024;
        let mut chunks: Vec<(usize, usize)> = Vec::new();
        for (a, b) in runs {
            let mut at = a;
            while at < b {
                let e = (at + CHUNK).min(b);
                chunks.push((at, e));
                at = e;
            }
        }
        if chunks.len() >= 2 {
            let me = Arc::clone(self);
            let chunks = Arc::new(chunks);
            let copied_bytes = Arc::new(AtomicUsize::new(0));
            let copied_bytes_w = Arc::clone(&copied_bytes);
            wide_chunks(chunks.len(), 1, move |s, e| {
                let mut n = 0;
                for &(a, b) in &chunks[s..e] {
                    n += me.copy(a, b);
                }
                if n > 0 {
                    copied_bytes_w.fetch_add(n, Ordering::Relaxed);
                }
            });
            return copied_bytes.load(Ordering::Relaxed);
        }
        let mut bytes = 0;
        for (a, b) in chunks {
            bytes += self.copy(a, b);
        }
        bytes
    }

    /// Copies the pages of `[from, to)` written after their last copy
    /// (`written`: last writes by page, in page order; `now`: this asking),
    /// whole pages within the buffer.
    ///
    /// `subs` ([`crate::watch::subpages`], `VICTORY_DIRTY_4K`): for a page the
    /// kernel's write watch found written, the 4 KiB pages its last asking
    /// found and the asking before that which found the page written. A copy
    /// that took the page at or after that earlier asking copies only those
    /// 4 KiB pages (`crate::watch::dirty4k`).
    fn copy_stale(
        self: &Arc<Self>,
        from: usize,
        to: usize,
        now: u64,
        written: &[(usize, u64)],
        subs: &[(usize, u64, u64, u16)],
    ) -> usize {
        let base = self.start as usize / PAGE;
        let (start, end) = (self.start as usize, (self.start + self.len) as usize);
        let has_deferred = self.deferred_count.load(Ordering::Acquire) > 0;
        let four_k = crate::watch::watch_4k();
        let dirty_4k_kept = crate::watch::dirty4k_kept();
        if !four_k && !dirty_4k_kept {
            let planning = crate::refresh_prof::start();
            let runs = {
                let mut copied = self.copied.lock().unwrap_or_else(|e| e.into_inner());
                crate::refresh_prof::finish(crate::refresh_prof::P::StalePlanWaitUs, planning);
                if has_deferred {
                    copied.plan_stale_filtered(base, start, end, from, to, now, written, |idx| {
                        is_lazy_held(self.lazy_state[idx].load(Ordering::Acquire))
                    })
                } else {
                    copied.plan_stale(base, start, end, from, to, now, written)
                }
            };
            crate::refresh_prof::finish(crate::refresh_prof::P::StalePlanUs, planning);
            let total: usize = runs.iter().map(|(a, b)| b - a).sum();
            if !in_wide() && total >= 128 * 1024 && wide_threads() > 1 {
                return self.copy_runs_wide(runs.iter());
            }
            return self.copy_runs_here(runs.iter());
        }
        let narrow = !subs.is_empty() && crate::watch::dirty4k();
        let planning = crate::refresh_prof::start();
        let lean = run_lean::on();
        let mut tally = run_lean::Tally::default();
        let mut page_mask = |page: usize, prev: u64, sub: Option<(u64, u16)>| {
            let mask = if four_k {
                let m = crate::watch::stale_mask(page, prev);
                if lean {
                    tally.page(m);
                } else {
                    crate::watch::note_4k(m);
                }
                m
            } else {
                let found = sub
                    .filter(|&(before, _)| prev != 0 && before <= prev)
                    .map(|(_, bits)| bits);
                crate::watch::dirty4k_count(found, narrow && found.is_some());
                if narrow { found } else { None }
            };
            crate::copy_profile::page(prev, mask);
            mask
        };
        let skip_idx =
            |idx: usize| has_deferred && is_lazy_held(self.lazy_state[idx].load(Ordering::Acquire));
        // Sub-page path (`VICTORY_WATCH_4K=1` or `VICTORY_DIRTY_4K=1|alt`) preserved
        // with CopiedPages bitset consistency, partial-page stamps, and lazy-deferred skipping.
        let bytes_runs = if plan_snapshot::on() {
            plan_snapshot::plan(
                &self.copied, base, start, end, from, to, now, written, subs, &mut page_mask,
                skip_idx, planning,
            )
        } else if plan_split::on() {
            // (feedcard, #88) The masks of pages taken whole and the runs after the lock.
            let claimed = {
                let mut copied = self.copied.lock().unwrap_or_else(|e| e.into_inner());
                crate::refresh_prof::finish(crate::refresh_prof::P::StalePlanWaitUs, planning);
                copied.plan_stale_subpages_claim(
                    base,
                    start,
                    end,
                    from,
                    to,
                    now,
                    written,
                    subs,
                    &mut page_mask,
                    skip_idx,
                )
            };
            crate::refresh_prof::finish(crate::refresh_prof::P::StalePlanUs, planning);
            claimed.finish(&mut page_mask)
        } else {
            let runs = {
                let mut copied = self.copied.lock().unwrap_or_else(|e| e.into_inner());
                crate::refresh_prof::finish(crate::refresh_prof::P::StalePlanWaitUs, planning);
                copied.plan_stale_subpages(
                    base, start, end, from, to, now, written, subs, &mut page_mask, skip_idx,
                )
            };
            crate::refresh_prof::finish(crate::refresh_prof::P::StalePlanUs, planning);
            runs
        };
        let total: usize = bytes_runs.iter().map(|&(a, b)| b - a).sum();
        if lean {
            tally.add();
        }
        if !in_wide() && total >= 128 * 1024 && wide_threads() > 1 {
            return self.copy_runs_wide(bytes_runs.into_iter());
        }
        if lean {
            return self.copy_runs_lean(&run_lean::join(bytes_runs));
        }
        self.copy_runs_here(bytes_runs.into_iter())
    }

    /// [`Shadow::copy_stale`] with `VICTORY_COLD_SKIP` (`crate::cold_skip`):
    /// skips 2 MiB chunks whose mark has not moved since a walk left every page
    /// of them fresh; delegates to [`Shadow::copy_stale`] when sub-page
    /// tracking (`VICTORY_WATCH_4K` / `VICTORY_DIRTY_4K`) is active.
    fn copy_stale_cold(
        self: &Arc<Self>,
        from: usize,
        to: usize,
        now: u64,
        written: &[(usize, u64)],
        subs: &[(usize, u64, u64, u16)],
        marks: &[(usize, u64)],
    ) -> usize {
        if crate::watch::watch_4k() || crate::watch::dirty4k_kept() {
            return self.copy_stale(from, to, now, written, subs);
        }
        let base = self.start as usize / PAGE;
        let (start, end) = (self.start as usize, (self.start + self.len) as usize);
        let has_deferred = self.deferred_count.load(Ordering::Acquire) > 0;
        let runs = {
            let mut copied = self.copied.lock().unwrap_or_else(|e| e.into_inner());
            if has_deferred {
                copied.plan_stale_cold(base, start, end, from, to, now, written, marks, |idx| {
                    is_lazy_held(self.lazy_state[idx].load(Ordering::Acquire))
                })
            } else {
                copied.plan_stale_cold(base, start, end, from, to, now, written, marks, |_| false)
            }
        };
        let total: usize = runs.iter().map(|(a, b)| b - a).sum();
        if !in_wide() && total >= 128 * 1024 && wide_threads() > 1 {
            return self.copy_runs_wide(runs.iter());
        }
        self.copy_runs_here(runs.iter())
    }

    /// Copies title memory `[from, to)`, cut to the buffer, into the copy.
    fn copy(&self, from: usize, to: usize) -> usize {
        let (start, end) = (self.start as usize, (self.start + self.len) as usize);
        let (from, to) = (from.max(start), to.min(end));
        crate::copy_again::note(self.id, from, to);
        // (Neptune) A transient window has no CPU side: the whole pages go into a chunk of
        // pooled upload memory, to be sent as they are (no byte compare, no snapshot).
        if self.transient() {
            return self.copy_to_chunk(from, to);
        }
        // (Neptune) A rebar window: the whole pages go straight into the card's memory. No byte
        // compare (it would read write-combined memory), no dirty ranges, no send.
        if self.rebar {
            if to > from {
                // SAFETY: inside the mapping (`from` and `to` are within the buffer).
                let at = unsafe { self.data.add(from - start) };
                crate::host::copy_mapped(at, from as *const u8, to - from, false);
                wc_sfence();
                REBAR[2].fetch_add((to - from) as u64, Ordering::Relaxed);
            }
            return to.saturating_sub(from);
        }
        // SAFETY: inside the mapping (`from` and `to` are within the buffer).
        let at = unsafe { self.data.add(from - start) };
        // (Neptune) A copy in the card's memory takes only what differs (`copy_changed`).
        if self.card.is_some() && to > from && to - from <= 16 << 20 && copy_changed() {
            const CHUNK: usize = 64 * 1024;
            let n = to - from;
            // SAFETY: `n` bytes of the mapping, which this refresh alone writes (the ranges
            // shaders are writing were cut out by `update`), as the plain copy below does.
            let held = unsafe { std::slice::from_raw_parts_mut(at, n) };
            thread_local! {
                static RUNS: std::cell::RefCell<Vec<(usize, usize)>> =
                    const { std::cell::RefCell::new(Vec::new()) };
            }
            RUNS.with(|runs_cell| {
                let mut runs = runs_cell.borrow_mut();
                runs.clear();
                let mut off = 0usize;
                while off < n {
                    let len = (n - off).min(CHUNK);
                    let src = (from + off) as *const u8;
                    let skip = match crate::host::diff_copy_direct(
                        src,
                        &mut held[off..off + len],
                        off,
                        &mut runs,
                    ) {
                        Ok(()) => {
                            off += len;
                            continue;
                        }
                        Err(done) => done,
                    };
                    let rem = len - skip;
                    let mut tail = [0u8; 32];
                    let mut full;
                    let dst: &mut [u8] = if rem <= tail.len() {
                        &mut tail[..rem]
                    } else {
                        full = [0u8; CHUNK];
                        &mut full[..rem]
                    };
                    let tail_src = (from + off + skip) as *const u8;
                    // Fast path: every page is readable, so `dst` is overwritten whole
                    // without first copying `held` into it. Only on a missing page do we
                    // seed `dst` from `held` so unreadable pages stay as the copy has them.
                    if !crate::host::read_into_fast(tail_src, dst) {
                        dst.copy_from_slice(&held[off + skip..off + len]);
                        crate::host::copy_mapped(dst.as_mut_ptr(), tail_src, rem, false);
                    }
                    diff_copy_spans_at(
                        dst,
                        &mut held[off + skip..off + len],
                        off + skip,
                        &mut runs,
                    );
                    off += len;
                }
                COPY_CHANGED[0].fetch_add(n as u64, Ordering::Relaxed);
                let differing: usize = runs.iter().map(|&(_, m)| m).sum();
                crate::copy_profile::diff(n, differing);
                if let (Some(first), Some(last)) = (runs.first(), runs.last()) {
                    let copied = differing;
                    COPY_CHANGED[1].fetch_add(copied as u64, Ordering::Relaxed);
                    let noting = crate::refresh_prof::start();
                    let (a, b) = (from - start + first.0, from - start + last.0 + last.1);
                    if crate::stale_batch::active(self as *const Self as usize) {
                        let merged = coalesce_runs(&runs, copy_coalesce_gap());
                        crate::stale_batch::note(a, b, from - start, &merged);
                    } else {
                        self.changed(a, b);
                        self.card_changed_runs(from - start, &runs, true);
                    }
                    crate::refresh_prof::finish(crate::refresh_prof::P::StaleNoteUs, noting);
                }
            });
            return n;
        }
        crate::host::copy_mapped(at, from as *const u8, to - from, false);
        // After the bytes are in: a snapshot taken meanwhile is not current.
        if crate::stale_batch::active(self as *const Self as usize) {
            if from < to {
                let (a, b) = (from - start, to - start);
                let card: &[(usize, usize)] = if self.card.is_some() { &[(0, b - a)] } else { &[] };
                crate::stale_batch::note(a, b, a, card);
            }
        } else {
            self.changed(from - start, to - start);
            self.card_changed(from - start, to - start);
        }
        to - from
    }

    /// (feedcard) `VICTORY_STALE_BATCH=1`: what the runs of a refresh noted
    /// (`crate::stale_batch`), taken in one go as `changed` and
    /// `card_changed_runs` took them run by run.
    fn take_notes(&self, notes: crate::stale_batch::Notes) {
        let noting = crate::refresh_prof::start();
        if keeps() && !notes.changed.is_empty() {
            let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
            if !kept.0.is_empty() {
                for &(from, to) in &notes.changed {
                    for piece in self.pieces(from, to) {
                        kept.0[piece] = false;
                    }
                }
            }
        }
        if let Some(card) = &self.card
            && !notes.card.is_empty()
        {
            let mut dirty = card.dirty.lock().unwrap_or_else(|e| e.into_inner());
            crate::stale_batch::push_dirty(&mut dirty, &notes.card);
            card.has_dirty.store(true, Ordering::Release);
            drop(dirty);
            self.card_flag(card);
        }
        crate::refresh_prof::finish(crate::refresh_prof::P::StaleNoteUs, noting);
    }

    /// The stale runs of a refresh copied one after another on this thread,
    /// with `VICTORY_STALE_BATCH=1` their notes taken once at the end.
    fn copy_runs_here(&self, runs: impl Iterator<Item = (usize, usize)>) -> usize {
        let batch = crate::stale_batch::begin(self as *const Self as usize);
        let mut bytes = 0;
        let mut count = 0;
        for (a, b) in runs {
            bytes += self.copy(a, b);
            count += 1;
        }
        crate::refresh_prof::add(crate::refresh_prof::P::StaleRuns, count);
        if let Some(notes) = batch.end() {
            self.take_notes(notes);
        }
        bytes
    }

    /// [`Shadow::copy`] of a transient window: title memory `[from, to)` into a chunk, noted
    /// for the send. What a read that fails leaves alone is whatever the chunk held.
    fn copy_to_chunk(&self, from: usize, to: usize) -> usize {
        let Some(card) = &self.card else {
            return 0;
        };
        if from >= to {
            return 0;
        }
        let n = to - from;
        let Some(chunk) = crate::windowup::alloc(n as u64) else {
            // (lowmem #463, `VICTORY_UPLOAD_REFUSAL_SURVIVE`) Relief, pieces, a wait; else the
            // pages are left to be sent again.
            if crate::upload_survive::on() {
                let Some(got) = crate::upload_survive::window_chunks(from, to) else {
                    self.left_uncopied(from, to);
                    return 0;
                };
                for (a, b, chunk) in got {
                    self.chunk_noted(card, a, b, chunk);
                }
                return n;
            }
            crate::host::fail(format_args!(
                "no upload memory for a window of title memory ({n} bytes)"
            ));
        };
        self.chunk_noted(card, from, to, chunk);
        n
    }

    fn chunk_noted(&self, card: &Card, from: usize, to: usize, chunk: crate::windowup::Chunk) {
        crate::host::copy_mapped(chunk.ptr(), from as *const u8, to - from, false);
        let (a, b) = (from - self.start as usize, to - self.start as usize);
        let mut chunks = card.chunks.lock().unwrap_or_else(|e| e.into_inner());
        // Pages sent again before a send replace the earlier ones (their chunks go back at once).
        chunks.retain(|c| !(a <= c.0 && c.1 <= b));
        chunks.push((a, b, chunk));
        drop(chunks);
        self.card_flag(card);
    }

    /// (lowmem #463) Title memory `[from, to)` that got no upload memory: its pages count as
    /// never copied, so the next walk copies and sends them again. If the stamps are held now,
    /// the pages stay as they are (counted in the line as lost).
    fn left_uncopied(&self, from: usize, to: usize) {
        let base = self.start as usize / PAGE;
        let Some(mut copied) = self.copied.try_lock() else {
            tracing::warn!(from, to, "upload refusal survive: a window's pages could not be left uncopied (stamps held): sent when next written");
            return;
        };
        for page in from / PAGE..to.div_ceil(PAGE) {
            copied.set(page - base, 0);
        }
    }

    fn card_flag(&self, card: &Card) {
        if !card.flagged.swap(true, Ordering::AcqRel) && card_changed_list() {
            if let Some(weak) = card.me.get() {
                CARD_CHANGED
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(weak.clone());
            }
        }
    }

    /// Whether shaders read and write this copy in the card's own memory
    /// ([`cards`]).
    pub(crate) fn carded(&self) -> bool {
        self.card.is_some()
    }

    /// The CPU side's bytes at offsets `[from, to)` changed: they go to the
    /// card's side before the next submission.
    fn card_changed(&self, from: usize, to: usize) {
        let Some(card) = &self.card else {
            return;
        };
        if from >= to {
            return;
        }
        #[cfg(feature = "diagnostics")]
        crate::trace_va::event("card changed", self.start + from as u64, (to - from) as u64, 0);
        let mut dirty = card.dirty.lock().unwrap_or_else(|e| e.into_inner());
        match dirty.last_mut() {
            Some(last) if from <= last.1 && to >= last.0 => {
                *last = (last.0.min(from), last.1.max(to))
            }
            _ => dirty.push((from, to)),
        }
        card.has_dirty.store(true, Ordering::Release);
        drop(dirty);
        self.card_flag(card);
    }

    /// (Neptune) [`Shadow::card_changed`] for `runs` (offset, bytes; in
    /// order) of the stretch that begins at offset `at`. `coalesce` joins
    /// nearby runs up to `VICTORY_COPY_COALESCE` bytes apart; callers writing
    /// under active shader writes must pass `false` so gap bytes written by
    /// shaders are never overwritten.
    fn card_changed_runs(&self, at: usize, runs: &[(usize, usize)], coalesce: bool) {
        let Some(card) = &self.card else {
            return;
        };
        let merged = if coalesce {
            Some(coalesce_runs(runs, copy_coalesce_gap()))
        } else {
            None
        };
        let iter = merged.as_deref().unwrap_or(runs);
        #[cfg(feature = "diagnostics")]
        if let (Some(first), Some(last)) = (iter.first(), iter.last()) {
            let bytes: usize = iter.iter().map(|&(_, m)| m).sum();
            crate::trace_va::event(
                if coalesce { "card send (refresh)" } else { "card send (under writes)" },
                self.start + (at + first.0) as u64,
                (last.0 + last.1 - first.0) as u64,
                bytes as u64,
            );
        }
        let mut dirty = card.dirty.lock().unwrap_or_else(|e| e.into_inner());
        for &(r, m) in iter {
            let (from, to) = (at + r, at + r + m);
            match dirty.last_mut() {
                Some(last) if from <= last.1 && to >= last.0 => {
                    *last = (last.0.min(from), last.1.max(to))
                }
                _ => dirty.push((from, to)),
            }
        }
        if !dirty.is_empty() {
            card.has_dirty.store(true, Ordering::Release);
        }
        drop(dirty);
        self.card_flag(card);
    }

    /// Of a copy in the card's memory: the CPU's side (PC memory), the
    /// card side's bytes from before if made yet, and their size.
    pub(crate) fn card_sides(
        &self,
    ) -> Option<(Option<&ID3D12Resource>, Option<ID3D12Resource>, u64)> {
        let card = self.card.as_ref()?;
        let before = card
            .before
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        Some((card.staging.as_ref(), before, card.size))
    }

    /// (`VICTORY_SEND_OWN`) Copies `len` bytes of a card copy's CPU side from
    /// offset `at` to `dst`, under the side's stripe locks. False if it has
    /// no CPU side or the bytes are not in it.
    ///
    /// # Safety
    /// `dst` is valid for `len` bytes of writes.
    pub(crate) unsafe fn card_side_take(&self, at: usize, len: usize, dst: *mut u8) -> bool {
        let Some(card) = self.card.as_ref().filter(|c| c.staging.is_some()) else {
            return false;
        };
        if at.checked_add(len).is_none_or(|end| end as u64 > card.size) {
            return false;
        }
        let _side = card.lock_side(at, len);
        // SAFETY: `data` maps the CPU side's `size` bytes; the caller's `dst`.
        unsafe { std::ptr::copy_nonoverlapping(self.data.add(at).cast_const(), dst, len) };
        true
    }

    /// Shader writes are declared for a copy in the card's memory: makes
    /// its "before" twin with `make` (bytes to buffer) if it has none.
    /// Whether one was made now: the caller fills it, whole, from the
    /// card's side before the submission's lists run. Without one (no
    /// memory) every piece of a declared range is fetched.
    pub(crate) fn card_make_before(
        &self,
        make: impl FnOnce(u64) -> Option<ID3D12Resource>,
    ) -> bool {
        let Some(card) = &self.card else {
            return false;
        };
        let mut before = card.before.lock().unwrap_or_else(|e| e.into_inner());
        if before.is_some() {
            return false;
        }
        *before = make(card.size);
        if before.is_some() {
            CARD_BYTES[1].fetch_add(card_hash_bytes(card.size), Ordering::Relaxed);
        }
        before.is_some()
    }

    /// The declared range `[address, end)` as the compare on the card
    /// takes it; `None` if none of it lies in the copy.
    pub(crate) fn card_span(&self, address: usize, end: usize) -> Option<CardSpan> {
        let (from, to) = self.inside(address, end.saturating_sub(address));
        (from < to).then(|| card_span_of(self.start as usize, from, to))
    }

    /// The pieces that hold offsets `[from, to)` of the copy (cut to it),
    /// as the card's hashing takes them.
    pub(crate) fn card_run(&self, from: usize, to: usize) -> CardSpan {
        let to = to.min(self.len as usize);
        card_span_of(self.start as usize, from.min(to.saturating_sub(1)), to)
    }

    /// The offsets of piece `i` of `span` that lie in the span.
    pub(crate) fn card_piece(&self, span: &CardSpan, i: u32) -> (usize, usize) {
        card_piece_of(self.start as usize, self.len as usize, span, i)
    }

    /// (El1xr) `VICTORY_FETCH_CHECK`: of a copy in the card's memory, the
    /// piece offset `at` lies in and the offsets the compare hashes of it
    /// (`crate::fetch_check::hashed`, cut at the card buffer's size).
    pub(crate) fn card_hashed(&self, at: usize) -> Option<(u32, usize, usize)> {
        let size = self.card.as_ref()?.size as usize;
        let piece = ((self.start as usize + at) / PIECE - self.start as usize / PIECE) as u32;
        let (lo, hi) = crate::fetch_check::hashed(piece, (self.start as usize % PIECE) as u32, size);
        Some((piece, lo, hi))
    }

    /// The walls trace (`crate::host::walls_trace`): a piece of `fetched`
    /// bytes of this copy came back from the card and `written` of them
    /// went into title memory. Summed per buffer and logged once a frame:
    /// which shader-written buffers the title's CPU could see fresh in
    /// that frame, and how much of each changed.
    pub(crate) fn walls_merged(&self, fetched: usize, written: usize) {
        if !crate::host::walls_trace() {
            return;
        }
        static SEEN: Mutex<(u64, BTreeMap<u64, (u64, u32, u64, u64)>)> =
            Mutex::new((0, BTreeMap::new()));
        let frame = crate::frame::current();
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        if seen.0 != frame {
            let buffers: Vec<String> = seen
                .1
                .iter()
                .map(|(at, v)| {
                    format!(
                        "{at:#x}+{:#x}: {} pieces, {} fetched, {} written",
                        v.0, v.1, v.2, v.3
                    )
                })
                .take(32)
                .collect();
            if !buffers.is_empty() {
                tracing::info!(
                    frame = seen.0,
                    count = seen.1.len(),
                    buffers = ?buffers,
                    "walls trace: shader-written card buffers merged into title memory in this frame"
                );
            }
            seen.1.clear();
            seen.0 = frame;
        }
        let entry = seen.1.entry(self.start).or_insert((self.len, 0, 0, 0));
        entry.1 += 1;
        entry.2 += fetched as u64;
        entry.3 += written as u64;
        drop(seen);
        crate::host::walls_landed(
            crate::host::CARD_COPY,
            self.start as usize,
            self.len as usize,
            fetched,
            written,
            0,
            None,
        );
    }

    /// After a submission, for a copy in the card's memory: `gpu` is what
    /// the card's side holds at offset `at` on, in a piece the compare
    /// found differing. The bytes shaders wrote (those that differ from the
    /// CPU's side, which is what the card's side held when they started)
    /// go into title memory, from the first to the last of them, as
    /// [`Shadow::copy_back`] puts them; the CPU's side takes the result and
    /// sends it up before the next submission. `title` is scratch memory.
    /// Returns the bytes written to title memory.
    pub(crate) fn card_merge(&self, at: usize, gpu: &[u8], title: &mut Vec<u8>) -> usize {
        let written = self.card_merge_inner(at, gpu, title);
        crate::bvh_declare::landed(self.id, self.start, self.len, self.start + at as u64, written);
        written
    }

    fn card_merge_inner(&self, at: usize, gpu: &[u8], title: &mut Vec<u8>) -> usize {
        let _break = crate::host::ask_share::BreakAfter::new(); // (`VICTORY_ASK_SHARE`) after the writes back
        self.stamp.clear();
        let start = self.start as usize;
        if self.card.is_none() || self.transient() || at + gpu.len() > self.len as usize {
            return 0;
        }
        // SAFETY: inside the mapping (checked above); only the submitting
        // thread writes it.
        let old = unsafe { std::slice::from_raw_parts_mut(self.data.add(at), gpu.len()) };
        if self.resync_count.load(Ordering::Acquire) > 0 {
            self.lazy_apply_flushed_baseline(at, old);
        }
        let Some(first) = first_difference(gpu, old) else {
            return 0;
        };
        let last = last_difference(gpu, old).unwrap_or(first);
        let (at, n) = (at + first, last + 1 - first);
        let (gpu, old) = (&gpu[first..=last], &mut old[first..=last]);
        title.clear();
        title.resize(n, 0);
        let mut written = 0;
        if crate::host::read_buffer_into((start + at) as *const u8, title) {
            // The stretch as read: what the card did not change is the
            // title's, and may have been written again since.
            let as_read = merge_race_on().then(|| title.clone());
            // As in `copy_back`: the card's byte where it is not what it
            // was before the submission, else the title's.
            if merge_sync_card(title, gpu, old) {
                crate::watch::writing(start + at, n);
                merge_race(
                    as_read.as_deref(),
                    (self.start, self.len),
                    start + at,
                    &title[..],
                    "card",
                );
                crate::host::write_mapped((start + at) as *mut u8, title.as_ptr(), n);
                written = n;
            }
        } else {
            // Title memory is not mapped there: the copy keeps what the
            // card wrote, as before.
            old.copy_from_slice(gpu);
        }
        // The card's side and its "before" take the result.
        self.card_changed(at, at + n);
        written
    }

    /// [`relay`], for a copy in the card's memory: `gpu` is what the
    /// card's side held at offset `at` on when a fetch sent after send
    /// `fetched_after` (`crate::host`'s order of the queue) ran, in a piece
    /// the compare found differing. The bytes that differ from the CPU's
    /// side are what shaders wrote; they go into title memory, from the
    /// first to the last of them, and into the CPU's side. Nothing is sent
    /// up afterwards (the card holds these bytes or newer ones: sending
    /// them up could undo a later flight's write), and the title's other
    /// bytes are left to the refresh.
    ///
    /// Left out: bytes of the CPU's side that hold title bytes the card
    /// had not received when the fetch ran, those still to go up and those
    /// that went up with a later send. There the card's side is the older
    /// one, and taking it for a shader's write would put it over what the
    /// title wrote. Under the CPU side's lock (the snapshot's, which such
    /// a copy has no other use for), as [`Shadow::merge_under_writes`].
    /// `title` is scratch memory. Returns the bytes written to title
    /// memory.
    pub(crate) fn card_merge_relay(
        &self,
        at: usize,
        gpu: &[u8],
        fetched_after: u64,
        title: &mut Vec<u8>,
    ) -> usize {
        self.stamp.clear();
        let written = self.card_merge_relay_inner(at, gpu, fetched_after, title);
        crate::bvh_declare::landed(self.id, self.start, self.len, self.start + at as u64, written);
        #[cfg(feature = "diagnostics")]
        crate::trace_va::event(
            "card relay merge",
            self.start + at as u64,
            gpu.len() as u64,
            written as u64,
        );
        written
    }

    fn card_merge_relay_inner(
        &self,
        at: usize,
        gpu: &[u8],
        fetched_after: u64,
        title: &mut Vec<u8>,
    ) -> usize {
        let _break = crate::host::ask_share::BreakAfter::new(); // (`VICTORY_ASK_SHARE`) after the writes back
        let start = self.start as usize;
        let Some(card) = &self.card else {
            return 0;
        };
        if self.transient() || at + gpu.len() > self.len as usize {
            return 0;
        }
        let _side = card.lock_side(at, gpu.len());
        // SAFETY: inside the mapping (checked above). The offsets are in a
        // range declared and not done with, which no refresh writes; what
        // does write it (the title's bytes put in under shader writes)
        // holds the same stripe lock(s) held here, and `relay_card_back`
        // deduplicates overlapping pieces across workers.
        let held = unsafe { std::slice::from_raw_parts_mut(self.data.add(at), gpu.len()) };
        if self.resync_count.load(Ordering::Acquire) > 0 {
            self.lazy_apply_flushed_baseline(at, held);
        }
        let Some(first) = first_difference(gpu, held) else {
            return 0;
        };
        let last = last_difference(gpu, held).unwrap_or(first);
        let (at, n) = (at + first, last + 1 - first);
        let (gpu, held) = (&gpu[first..=last], &mut held[first..=last]);
        // Lock-free fast path: check `has_dirty` before `has_sent` (matching
        // `card_dirty`'s store of `has_sent` before clearing `has_dirty`) so
        // parallel relay workers skip both mutexes and any `Vec` allocation
        // when neither list has entries.
        let need_dirty = card.has_dirty.load(Ordering::Acquire);
        let need_sent = card.has_sent.load(Ordering::Acquire);
        let skip: Vec<(usize, usize)> = if !need_dirty && !need_sent {
            Vec::new()
        } else if !need_dirty {
            let sent = card.sent.lock().unwrap_or_else(|e| e.into_inner());
            if sent.is_empty() {
                Vec::new()
            } else if sent_index::on() {
                sent_index::over(&sent, card.sent_reach.load(Ordering::Relaxed), at, n, fetched_after).collect()
            } else {
                sent.iter()
                    .filter(|s| s.2 > fetched_after && s.0 < at + n && s.1 > at)
                    .map(|s| (s.0, s.1))
                    .collect()
            }
        } else {
            let dirty = card.dirty.lock().unwrap_or_else(|e| e.into_inner());
            let sent = card.sent.lock().unwrap_or_else(|e| e.into_inner());
            if dirty.is_empty() && sent.is_empty() {
                Vec::new()
            } else if sent_index::on() {
                let reach = card.sent_reach.load(Ordering::Relaxed);
                dirty
                    .iter()
                    .copied()
                    .filter(|&(a, b)| a < at + n && b > at)
                    .chain(sent_index::over(&sent, reach, at, n, fetched_after))
                    .collect()
            } else {
                dirty
                    .iter()
                    .copied()
                    .chain(
                        sent.iter()
                            .filter(|s| s.2 > fetched_after)
                            .map(|s| (s.0, s.1)),
                    )
                    .filter(|&(a, b)| a < at + n && b > at)
                    .collect()
            }
        };
        if title.len() < n {
            title.resize(n, 0);
        }
        let title = &mut title[..n];
        let mapped = crate::host::read_into_fast((start + at) as *const u8, title);
        // The stretch as read: what the card did not change is the
        // title's, and may have been written again since.
        let as_read = (mapped && merge_race_on()).then(|| title.to_vec());
        let mut changed = false;
        let mut pages = relay_pages::on().then(|| relay_pages::Pages::new(start + at, n));
        if let Some(pages) = pages.as_mut() {
            let skip = if skip.is_empty() { Vec::new() } else { joined(skip) };
            let mut parts = Vec::new();
            crate::shadow_under::outside_sorted_into(at, at + n, &skip, &mut parts);
            for (a, b) in parts {
                changed |= pages.merge(a - at, b - at, gpu, held, title, merge_piece);
            }
        } else if skip.is_empty() {
            changed = merge_piece(gpu, held, title);
        } else if crate::shadow_under::on() {
            let skip = joined(skip);
            let mut parts = Vec::new();
            crate::shadow_under::outside_sorted_into(at, at + n, &skip, &mut parts);
            for (a, b) in parts {
                let (a, b) = (a - at, b - at);
                // Title memory that is not mapped: the CPU's side keeps what
                // the card wrote, as before; `title` is scratch then.
                changed |= merge_piece(&gpu[a..b], &mut held[a..b], &mut title[a..b]);
            }
        } else {
            for (a, b) in outside(at, at + n, skip) {
                let (a, b) = (a - at, b - at);
                // Title memory that is not mapped: the CPU's side keeps what
                // the card wrote, as before; `title` is scratch then.
                changed |= merge_piece(&gpu[a..b], &mut held[a..b], &mut title[a..b]);
            }
        }
        if !mapped || !changed {
            return 0;
        }
        // (Neptune) Our write is not the title's (`crate::watch::quiet_back`).
        if crate::watch::quiet_back() {
            // View memory that is guarded and clean: through a view of our own of the same
            // pages. No guard is opened for it, so none has to be set again, and the copy
            // stays clean for the refreshes.
            if crate::watch::guarded_clean(start + at, n)
                && let Some(alias) = crate::inplace::host_alias(start + at, n)
                && crate::host::write_alias(alias, title.as_ptr(), n)
            {
                crate::descriptor::host::remapped(start + at, n);
                let marks = crate::watch::ours_through(start + at, n);
                self.holds(&marks, &[]);
                QUIET_BACK_VIEWS.fetch_add(1, Ordering::Relaxed);
                return n;
            }
            // Write-watched memory: the kernel forgets our write. Only with
            // `VICTORY_QUIET_BACK_WATCHED=1`: the kernel's note of our write cannot be told
            // from one of the title's into the same 4 KiB page, the title rewrites pages
            // under shader writes all the time, and a write of its own that fell between
            // our asking and our reset never went up to the card (runs came up with lights
            // and colours missing). Without it our write counts as written and the copy
            // reads the page again and compares.
            if crate::watch::quiet_back_watched()
                && let Some(theirs) = crate::watch::ours_before(start + at, n)
            {
                crate::watch::writing(start + at, n);
                crate::host::write_mapped((start + at) as *mut u8, title.as_ptr(), n);
                let marks = crate::watch::ours_after(start + at, n);
                self.holds(&marks, &theirs);
                return n;
            }
        }
        if let Some(pages) = pages {
            merge_race(as_read.as_deref(), (self.start, self.len), start + at, &title[..], "card relay");
            let runs = pages.runs();
            relay_pages::count(n, &runs);
            for &(a, b) in &runs {
                crate::watch::writing(start + at + a, b - a);
                crate::host::write_mapped((start + at + a) as *mut u8, title[a..].as_ptr(), b - a);
            }
            return runs.iter().map(|r| r.1 - r.0).sum();
        }
        crate::watch::writing(start + at, n);
        merge_race(
            as_read.as_deref(),
            (self.start, self.len),
            start + at,
            &title[..],
            "card relay",
        );
        crate::host::write_mapped((start + at) as *mut u8, title.as_ptr(), n);
        n
    }

    /// (Neptune) The copy-back wrote the journal pages of `marks` (page, the asking that had
    /// last found it written, this one) into title memory from this copy, which holds
    /// those bytes: they are not read again for it. Not the pages of `theirs`, which the
    /// title wrote too, nor one this copy had not taken the last write of.
    fn holds(&self, marks: &[(usize, u64, u64)], theirs: &[usize]) {
        self.stamp.clear();
        let base = self.start as usize / PAGE;
        let mut copied = self.copied.lock().unwrap_or_else(|e| e.into_inner());
        for &(page, before, now) in marks {
            if theirs.contains(&page) {
                continue;
            }
            if let Some(i) = page.checked_sub(base) {
                copied.advance_partial(i, before, now);
                if let Some(held) = copied.get(i)
                    && held != 0
                    && before <= held
                {
                    copied.set(i, now);
                    QUIET_BACK.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
}

struct Entry {
    end: u64,
    shadow: Option<Arc<Shadow>>,
    /// While its copy is made outside the table's lock ([`build`]).
    building: Option<build::Ticket>,
}

/// Title buffers by (start address, resource), with their copy once made.
// (Neptune) Read by many at once: the title's recording threads look a copy up for every
// buffer view a draw names, and stood in line at one lock for it (a tenth of their working
// time in a sample).
static BUFFERS: crate::brlock::BrLock<BTreeMap<(u64, usize), Entry>> =
    crate::brlock::BrLock::new(BTreeMap::new());

fn buffers() -> crate::brlock::WriteGuard<'static, BTreeMap<(u64, usize), Entry>> {
    SHAPE.fetch_add(1, Ordering::Release);
    BUFFERS.write()
}

/// (Neptune) Counts the takings of the two tables' locks to write (title buffers, windows):
/// what a thread found there before the count moved it need not look up again ([`lookup`]).
static SHAPE: AtomicU64 = AtomicU64::new(0);

/// (`VICTORY_ROOT_VIEW_MEMO`) [`SHAPE`] as it stands: while it does, [`find`] gives what it gave.
pub(crate) fn shape() -> u64 {
    SHAPE.load(Ordering::Acquire)
}

/// (`VICTORY_TABLE_VIEW_MEMO`) Monotonic epoch bumped *after* any mutation to
/// `BUFFERS`, `LOOSE` or `EXACT` (while holding its write lock) that could
/// invalidate a memoized buffer view.
static VIEW_EPOCH: AtomicU64 = AtomicU64::new(0);

#[inline]
pub(crate) fn view_epoch() -> u64 {
    VIEW_EPOCH.load(Ordering::Acquire)
}

#[inline]
pub(super) fn bump_view_epoch() {
    VIEW_EPOCH.fetch_add(1, Ordering::Release);
}

/// [`bump_view_epoch`] (tests).
#[cfg(test)]
pub(crate) fn bump_view_epoch_for_test() {
    bump_view_epoch();
}

/// The windows' table, to change it.
fn loose_write() -> std::sync::RwLockWriteGuard<'static, BTreeMap<(u64, u64), Arc<Shadow>>> {
    SHAPE.fetch_add(1, Ordering::Release);
    LOOSE.write().unwrap_or_else(|e| e.into_inner())
}

thread_local! {
    /// (Neptune) What this thread's look-ups found, while [`SHAPE`] stands: the count, and
    /// the copy by (address, length, any).
    static FOUND: std::cell::RefCell<(u64, crate::bind_hash::Map<(u64, u64, bool), Arc<Shadow>>)> =
        std::cell::RefCell::new((u64::MAX, crate::bind_hash::Map::default()));
}

/// (Neptune) Whether a thread remembers what its look-ups found
/// (`VICTORY_LOOKUP_CACHE=0`: every look-up goes to the tables, as before). A draw names the
/// same few buffers as the draws before it, and a look-up was a tenth of the recording
/// threads' working time.
fn lookup_cache() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_LOOKUP_CACHE").is_none_or(|v| v != "0"))
}

fn lookup(address: u64, len: u64, any: bool) -> Option<Arc<Shadow>> {
    if !lookup_cache() {
        return lookup_tables(address, len, any);
    }
    let shape = SHAPE.load(Ordering::Acquire);
    let hit = FOUND.with(|found| {
        let found = found.borrow();
        (found.0 == shape)
            .then(|| found.1.get(&(address, len, any)).cloned())
            .flatten()
    });
    if let Some(shadow) = hit {
        // Still in use (what lets idle copies go looks at this).
        shadow.used.store(crate::host::moment(), Ordering::Relaxed);
        return Some(shadow);
    }
    let found = lookup_tables(address, len, any);
    if let Some(shadow) = &found {
        // The count as it stands now: a copy made by this very look-up moved it.
        let shape = SHAPE.load(Ordering::Acquire);
        FOUND.with(|kept| {
            let mut kept = kept.borrow_mut();
            if kept.0 != shape || kept.1.len() >= 8192 {
                kept.1.clear();
                kept.0 = shape;
            }
            kept.1.insert((address, len, any), shadow.clone());
        });
    }
    found
}

/// A title buffer exists at `start` (`len` bytes).
pub(crate) fn register(resource: usize, start: u64, len: u64) {
    let mut map = buffers();
    lookup_span::registered(resource, start, len);
    map.insert(
        (start, resource),
        Entry {
            end: start + len,
            shadow: None,
            building: None,
        },
    );
    bump_view_epoch();
}

/// The title released it; lists that still hold its copy keep it alive.
pub(crate) fn unregister(resource: usize, start: u64) {
    let removed = {
        let mut map = buffers();
        lookup_span::unregistered(resource, start);
        let removed = map.remove(&(start, resource)).and_then(|e| e.shadow);
        bump_view_epoch();
        removed
    };
    if let Some(shadow) = removed
        && shadow.deferred_count.load(Ordering::Acquire) > 0
    {
        // Keep `save_baseline = true` because in-flight lists may still hold
        // `Arc<Shadow>` and settle via `card_merge_relay` / `relay_merge`.
        shadow.lazy_flush_all(true);
    }
}

/// The title buffer holding `address`, as (start, length), without making
/// its copy (diagnostics: which buffer a dropped program's root view names).
#[cfg(feature = "diagnostics")]
pub(crate) fn extent(address: u64) -> Option<(u64, u64)> {
    let map = buffers();
    let key = lookup_span::holding(&map, address, address.saturating_add(1))?;
    map.get(&key).map(|e| (key.0, e.end - key.0))
}

/// Title memory `[at, at + len)` is about to show something else or be
/// given up: what is in place there (`crate::inplace`) is taken out of the
/// tables, so that the next ask makes a copy or opens the memory anew, and
/// goes when no list and no slot holds it any more. Returns how many.
/// Removes every in-place [`Shadow`] overlapping `[at, at + len)` from `LOOSE` and `BUFFERS`
/// and returns them without retiring, so callers that have waited for GPU idle can drop them
/// synchronously (used by `crate::inplace_free` before `VirtualFree`).
pub(crate) fn in_place_take(at: u64, len: u64) -> Vec<Arc<Shadow>> {
    let end = at.saturating_add(len);
    let mut gone: Vec<Arc<Shadow>> = Vec::new();
    {
        let mut map = loose_write();
        let keys: Vec<(u64, u64)> = map
            .range((at.saturating_sub(WINDOW + reach()), 0)..(end, 0))
            .filter(|(key, shadow)| shadow.place.is_some() && key.0 + key.1 > at)
            .map(|(key, _)| *key)
            .collect();
        let before = gone.len();
        gone.extend(keys.into_iter().filter_map(|key| map.remove(&key)));
        if gone.len() > before {
            bump_view_epoch();
        }
    }
    {
        // As `lookup` finds a buffer: among the 256 that start below.
        let mut map = buffers();
        let before = gone.len();
        for (_, entry) in map.range_mut(..(end, 0)).rev().take(256) {
            if entry.end > at && entry.shadow.as_ref().is_some_and(|s| s.place.is_some()) {
                gone.extend(entry.shadow.take());
            }
        }
        // `VICTORY_LOOKUP_SPAN=1`: big buffers found further back than these 256.
        for key in lookup_span::overlapping(at, end) {
            if let Some(entry) = map.get_mut(&key)
                && entry.end > at
                && entry.shadow.as_ref().is_some_and(|s| s.place.is_some())
            {
                gone.extend(entry.shadow.take());
            }
        }
        if gone.len() > before {
            bump_view_epoch();
        }
    }
    gone
}

#[cfg(test)]
pub(crate) fn insert_placed_for_test(placed: crate::inplace::Placed, start: u64, len: u64) {
    let shadow = Arc::new(Shadow::placed(placed, start, len, true));
    loose_write().insert((start, len), shadow);
}

pub(crate) fn in_place_let_go(at: u64, len: u64) -> u64 {
    let gone = in_place_take(at, len);
    let n = gone.len() as u64;
    for shadow in gone {
        crate::host::retire(shadow);
    }
    n
}

/// For the in-place census (`crate::inplace`): the title buffers (start,
/// bytes, false) and the windows outside buffers that have a copy (start,
/// bytes, true).
pub(crate) fn spans() -> Vec<(u64, u64, bool)> {
    let read = build::read_locks_on();
    let mut spans: Vec<(u64, u64, bool)> = build::walk_br(&BUFFERS, read, buffers)
        .iter()
        .map(|(key, entry)| (key.0, entry.end - key.0, false))
        .collect();
    let loose = build::walk(&LOOSE, read, loose_write);
    spans.extend(loose.keys().map(|&(start, len)| (start, len, true)));
    spans
}

/// The copy of the innermost title buffer holding `[address, address +
/// len)`, made on first use. A `len` of 0 or 1 is an ask without a length
/// (a root view: the caller reads on to the copy's end).
pub(crate) fn find(address: u64, len: u64) -> Option<Arc<Shadow>> {
    lookup(address, len, false)
}

/// An already-created host copy holding `[address, address + len)` (never creates a new window
/// or buffer copy). If a registered title buffer owns the range without a copy yet, returns
/// `None` instead of falling through to a loose window so the view never aliases a different copy.
pub(crate) fn find_existing(address: u64, len: u64) -> Option<Arc<Shadow>> {
    let end = address.checked_add(len.max(1))?;
    {
        let map = BUFFERS.read();
        if let Some(entry) = lookup_span::holding(&map, address, end).and_then(|k| map.get(&k)) {
            return entry.shadow.clone();
        }
    }
    let map = LOOSE.read().unwrap_or_else(|e| e.into_inner());
    let (cell, _) = window_of(address, end, WINDOW);
    for (&(start, wlen), shadow) in map.range((cell, 0)..=(address, u64::MAX)).rev() {
        if start + wlen >= end {
            return Some(shadow.clone());
        }
    }
    None
}

/// As [`find`], for an ask that is done with the copy when its list has
/// run (a draw's vertex and index buffers, indirect arguments): outside
/// buffer objects it takes a window that is there already and holds the
/// range ([`holder`]), and makes one of its own only if none does.
///
/// [`find`] names a window by the ask alone, which a descriptor slot needs
/// (the slot shows the window its view found when it was made, and the
/// pass that brings it up to date must find the same one). A draw needs no
/// such thing: it binds the copy it found and brings that copy up to date.
/// Named by the ask alone, every draw's range was a window of its own
/// wherever the windows are cut finer than 4 MiB: draws that bind
/// different ranges of the same memory then each copied their range, and
/// windows nothing asked for again for ten seconds were let go and made
/// (and copied) anew. Run 71, on a 256 KiB grid: 350 MB copied per frame
/// against 120 MB, 7,087 write-watch askings against 2,600, and 5,263
/// windows (4.5 GB) let go in two minutes against 393 in a whole run.
pub(crate) fn find_any(address: u64, len: u64) -> Option<Arc<Shadow>> {
    // With whole windows (the default) there is one window to a cell and
    // nothing to choose: exactly `find`.
    if !fine() {
        return find(address, len);
    }
    lookup(address, len, true)
}

fn lookup_tables(address: u64, len: u64, any: bool) -> Option<Arc<Shadow>> {
    let ask_len = len;
    let end = address.checked_add(len.max(1))?;
    {
        // (Neptune) The buffer's copy is there already, the usual case: found beside the
        // other readers.
        let map = BUFFERS.read();
        match lookup_span::holding(&map, address, end).and_then(|k| map.get(&k)) {
            Some(entry) => {
                if let Some(shadow) = &entry.shadow {
                    return Some(shadow.clone());
                }
            }
            None => {
                drop(map);
                return loose(address, end, len <= 1, any);
            }
        }
    }
    let mut map = buffers();
    let key = lookup_span::holding(&map, address, end);
    let Some(key) = key else {
        drop(map);
        return loose(address, end, len <= 1, any);
    };
    let entry = map.get_mut(&key)?;
    if entry.shadow.is_none() {
        let len = entry.end - key.0;
        // Rounded up so that views ending in the buffer's last 256 bytes fit.
        // Shaders write some buffers (unordered access), so not upload memory.
        let size = len.next_multiple_of(1 << 16);
        // In place, if asked for and the memory can be opened
        // (`crate::inplace::place_for`): the buffer is the title's own
        // memory. Not the big ones `cards` puts in the card's memory: those
        // are read too often to stay in the PC's.
        let big = cards() && size >= card_limits().0;
        // Renderer port 1 (`crate::port`, `VICTORY_PORT_CONSTANTS=1`): the
        // title's 32-bit graphics heap in place, big or not.
        if let Some(placed) = crate::port::place_for(key.0, len, false) {
            entry.shadow = Some(Arc::new(Shadow::placed(placed, key.0, len, false)));
            return entry.shadow.clone();
        }
        // Folded (`VICTORY_FOLD_BUFFERS=1`): a small buffer inside one
        // window cell takes the cell's window as its copy, so that the
        // buffer and the memory around it, which the title also reaches by
        // address, are one copy. Two copies of the same bytes made every
        // submission that refreshed one while a flight's shaders wrote the
        // other wait for the card to drain: ~2.8 times a frame in the
        // world, for 10-40 KB each (a 6.4 KB ring and a 465 KB buffer
        // inside 4 MiB windows). One copy's own pending writes are left
        // alone by its refresh and need no such wait.
        if !big
            && fold_buffers()
            && !fine()
            && key.0 & !(WINDOW - 1) == (entry.end - 1) & !(WINDOW - 1)
        {
            // (Neptune) Not into a transient window: shaders write a buffer, and such a window
            // has no CPU side to merge into (`window_upload`).
            let window = loose(key.0, entry.end, false, false).filter(|w| {
                let refuse = w.transient() || w.rebar;
                if w.rebar {
                    REBAR[4].fetch_add(1, Ordering::Relaxed);
                } else if refuse && TRANSIENT[1].fetch_add(1, Ordering::Relaxed) < 8 {
                    tracing::info!(
                        start = format_args!("{:#x}", key.0),
                        len,
                        "a buffer is not folded into a transient window: it has a copy of its own"
                    );
                }
                !refuse
            });
            if let Some(window) = window {
                if FOLDED.fetch_add(1, Ordering::Relaxed) < 24 {
                    tracing::info!(
                        start = format_args!("{:#x}", key.0),
                        len,
                        "a buffer's copy is its window's (VICTORY_FOLD_BUFFERS)"
                    );
                }
                entry.shadow = Some(window);
                return entry.shadow.clone();
            }
        }
        if !big && let Some(placed) = crate::inplace::place_for(key.0, len, false) {
            entry.shadow = Some(Arc::new(Shadow::placed(placed, key.0, len, false)));
            return entry.shadow.clone();
        }
        if build::on() {
            // Another thread makes it already: wait for its ticket, not the table.
            let ticket = entry.building.get_or_insert_with(Default::default).clone();
            drop(map);
            return build::made_outside(address, ask_len, any, end, key, ticket, || {
                copied_buffer(key, len, size)
            });
        }
        // `VICTORY_BUFFER_AHEAD`: the host buffers are made with the tables
        // let go, so that threads making copies of different buffers make
        // them side by side (`crate::buffer_ahead`); the first to be done
        // gives the buffer its copy, and a copy made for nothing goes.
        if crate::buffer_ahead::on() {
            drop(map);
            let made = copied_buffer(key, len, size)?;
            let mut map = buffers();
            let entry = map.get_mut(&key)?;
            return Some(entry.shadow.get_or_insert(made).clone());
        }
        entry.shadow = Some(copied_buffer(key, len, size)?);
    }
    entry.shadow.clone()
}

/// The host copy of title buffer `key` (`len` bytes, `size` rounded up):
/// a buffer of the PC's memory, and for a big one with `cards` one in the
/// card's memory that shaders use.
fn copied_buffer(key: (u64, usize), len: u64, size: u64) -> Option<Arc<Shadow>> {
    let (buffer, data) = host()?.shared_buffer(size)?;
    crate::host::name(&buffer, || format!("title buffer {:#x}+{len:#x}", key.0));
    // A big one, with `cards`: shaders get a buffer in the card's own
    // memory, and the one just made is the CPU's side.
    let (buffer, card) = match card_for(size) {
        Some(on_card) => {
            crate::host::name(&on_card, || {
                format!("title buffer {:#x}+{len:#x} on the card", key.0)
            });
            // About 30 a second in the world on the submission thread (RipcuBAN 963be18).
            tracing::debug!(
                start = format_args!("{:#x}", key.0),
                len,
                "a buffer's host copy is in the card's memory"
            );
            let card = Card {
                staging: Some(buffer),
                chunks: Mutex::default(),
                flagged: std::sync::atomic::AtomicBool::new(false),
                me: std::sync::OnceLock::new(),
                before: Mutex::default(),
                dirty: Mutex::default(),
                has_dirty: AtomicBool::new(false),
                sent: Mutex::default(),
                has_sent: AtomicBool::new(false),
                sent_reach: std::sync::atomic::AtomicUsize::new(0),
                side: [const { Mutex::new(()) }; 64],
                size,
            };
            (on_card, Some(card))
        }
        None => (buffer, None),
    };
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    if len >= 16 << 20 {
        tracing::info!(
            start = format_args!("{:#x}", key.0),
            len,
            "large buffer copied to the host"
        );
    } else {
        tracing::debug!(
            start = format_args!("{:#x}", key.0),
            len,
            "buffer copied to the host"
        );
    }
    let mut shadow = Shadow::new(buffer, data, gpu, key.0, len);
    shadow.card = card;
    let shadow = Arc::new(shadow);
    if let Some(card) = &shadow.card {
        let weak = Arc::downgrade(&shadow);
        let _ = card.me.set(weak.clone());
        CARDED.lock().unwrap_or_else(|e| e.into_inner()).push(weak);
    }
    Some(shadow)
}

/// Whether small title buffers inside one window cell share the cell's
/// window as their copy (on by default; `VICTORY_FOLD_BUFFERS=0` gives
/// each its own copy as before). Measured in the world (4090, same load):
/// 179.2 -> 160.1 ms a frame, settles 4.5 -> 1.0 a frame.
fn fold_buffers() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_FOLD_BUFFERS").is_none_or(|v| v != "0"))
}

/// Buffers folded into windows so far ([`fold_buffers`]).
pub(crate) static FOLDED: AtomicU64 = AtomicU64::new(0);

/// Titles also use memory outside any buffer object as GPU memory (
/// the title's interface vertices, from its own allocator). Such memory
/// gets copies of the aligned windows it touches.
/// A window nothing names any more is let go ([`let_go_idle`]).
/// shortcut: a window is a whole cell of this however little of it is
/// read (the memory line says how much was ever asked for, and how much was
/// ever copied); [`window`] cuts the windows of asks that give a length on
/// a finer grid, and [`tails`] those of asks without one.
const WINDOW: u64 = 4 << 20;

/// The grid the windows of asks with a length are cut on, in bytes: 1 MiB
/// ([`GRID`]) unless `VICTORY_WINDOW_KB` names another power of two from 64
/// to 4096 (4096: whole 4 MiB windows, as before).
/// A window is the PC's memory, all of it, however little of it is read:
/// 803 windows held 3.3 GB in run 60's gameplay, and all that was ever
/// asked for in them lay within 1.6 GB. On a grid of 1 MiB or 256 KiB a
/// window ends nearer to what is read. An ask without a length keeps the
/// 4 MiB grid whatever is set: a root view reads from its address to its
/// window's end, and mesh streams bound that way reach megabytes.
/// The default since three pairs of runs (RTX 3060 12 GB, 32 GB of RAM, the
/// prison yard; 1 MiB with tails against 4 MiB, measured over the first
/// 120 s in the world): windows 2.5-3.1 GB -> 1.6-1.8 GB, the process's
/// private bytes 25.5-27.1 GB -> 23.4-24.8 GB, page faults in frames over
/// a second 4.4-7.2 -> 1.4-3.6 million, and those frames 41-75 s -> 28-52
/// s; the usual frame was no slower (103-152 ms -> 82-131 ms).
/// shortcut: the same memory asked for with different ranges then lies in
/// more than one window.
fn window() -> u64 {
    static GRID: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *GRID.get_or_init(|| {
        let kb = std::env::var("VICTORY_WINDOW_KB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok());
        grid(kb)
    })
}

/// The window grid in bytes for a setting in KiB: a power of two from
/// 64 KiB to 4 MiB, [`GRID`] for anything else.
fn grid(kb: Option<u64>) -> u64 {
    match kb {
        Some(kb) if kb.is_power_of_two() && (64..=4096).contains(&kb) => kb << 10,
        _ => GRID,
    }
}

/// The window grid unless said otherwise ([`window`]).
const GRID: u64 = 1 << 20;

/// (El1xr) `VICTORY_WINDOW_REACH_KB=<n>` (0, off, by default): what an ask
/// without a length can read past the end of its 4 MiB cell, in bytes (a
/// multiple of 64 KiB, 4096 at the most; anything else is 0, as before).
/// A root view has no length: the console reads from its address as far as
/// the program goes. The title binds each mesh's vertex block that way, and
/// the block's streams lie megabytes apart (positions, then normals, texture
/// coordinates, part numbers). A window that ends with the cell cuts off
/// every block that begins near the cell's end: what lies past it reads
/// zeros, so a vehicle's body comes out with panels missing or stretched to
/// its origin, matte paint, decals drawn in part. (trustno1-coder/VIctory-NVIDIA
/// #1197, one captured frame: a van's block of 1.1 MB began 128 KiB below
/// the line.) 2048 is their default: +0.3 GB on the card, +1.3 GB shared.
/// shortcut: a block longer than this that begins nearer than its length to
/// the line is still cut off; the longest stream offset seen is 2.4 MB.
fn reach() -> u64 {
    static REACH: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *REACH.get_or_init(|| {
        let kb = std::env::var("VICTORY_WINDOW_REACH_KB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok());
        let reach = reach_of(kb);
        if reach > 0 {
            tracing::info!(
                "windows of asks without a length reach {} KiB past their 4 MiB cell (VICTORY_WINDOW_REACH_KB)",
                reach >> 10
            );
        }
        reach
    })
}

/// The reach in bytes for a setting in KiB: a multiple of 64 KiB up to
/// 4 MiB, 0 for anything else.
fn reach_of(kb: Option<u64>) -> u64 {
    match kb {
        Some(kb) if kb % 64 == 0 && kb <= 4096 => kb << 10,
        _ => 0,
    }
}

/// The window (start, bytes) of an ask without a length at `address`: its
/// 4 MiB cell and `reach` bytes of the next ([`reach`]).
fn unsized_window(address: u64, reach: u64) -> (u64, u64) {
    (address & !(WINDOW - 1), WINDOW + reach)
}

/// The window an ask names. An ask without a length names its cell's long
/// window ([`unsized_window`]); so does an ask with a length whose window on
/// `grid` is that very cell, so that a cell's memory is held once whoever
/// asks. Other asks with a length name the window they did. With a reach of
/// 0, the windows there always were.
fn named_window(address: u64, end: u64, unsized_ask: bool, grid: u64, reach: u64) -> (u64, u64) {
    let long = unsized_window(address, reach);
    if unsized_ask {
        return long;
    }
    let sized = window_of(address, end, grid);
    if sized == (long.0, WINDOW) { long } else { sized }
}

/// The window (start, bytes) of title memory for an ask of `[address,
/// end)` on a grid of `grid` bytes.
fn window_of(address: u64, end: u64, grid: u64) -> (u64, u64) {
    let start = address & !(grid - 1);
    (start, end.next_multiple_of(grid) - start)
}

/// Whether the window of an ask without a length begins at the ask instead
/// of at the 4 MiB line below it. Such an ask (a root view) reads from its
/// address to the end of its 4 MiB cell; what lies below the lowest
/// address ever asked for in the cell is memory the host zeroed and nothing
/// reads (513 of run 65's 782 windows were asked for that way, 2,052 MB;
/// of all windows' 3,236 MB, 1,988 MB were ever copied). With this on, the
/// window is the cell's tail from the ask's step on ([`TAIL_STEP`]); an ask
/// lower in the cell later makes a longer tail, which every ask from then
/// on takes, and the shorter one goes when nothing holds it any more.
/// On by default with the 1 MiB grid ([`window`]);
/// `VICTORY_WINDOW_TAILS=0` turns it off. A longer tail is another
/// host buffer than the shorter one: what was bound to the shorter stays
/// right only because every list brings up to date the copy it bound
/// (`draw.rs` keeps a root view's copy with its slot). It pays only
/// together with `VICTORY_WINDOW_KB` below 4096: on the 4 MiB grid an ask
/// with a length in the same cell makes the whole cell's window, and the
/// tail is that.
fn tails_enabled(val: Option<&std::ffi::OsStr>) -> bool {
    val.is_none_or(|v| v != "0")
}

fn tails() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| tails_enabled(std::env::var_os("VICTORY_WINDOW_TAILS").as_deref()))
}

/// Tails begin on multiples of this. A longer tail is a new host buffer,
/// filled from title memory from its first byte to its last: begun on the
/// 64 KiB page of each ask, a cell whose asks came from the top down made
/// up to 63 of them, one after the other (part of run 71's copies). On
/// this step it is 15 at most, and a tail holds up to 192 KiB it did not
/// need.
const TAIL_STEP: u64 = 256 << 10;

/// The window (start, bytes) a tail ask at `address` makes: from the ask's
/// step ([`TAIL_STEP`]) to the end of its 4 MiB cell and `reach` bytes on
/// ([`reach`]).
fn tail_of(address: u64, end: u64, reach: u64) -> (u64, u64) {
    let (cell, len) = window_of(address, end, WINDOW);
    let start = address & !(TAIL_STEP - 1);
    (start, cell + len + reach - start)
}

/// Of `windows` (start, bytes), the one an ask of `[address, end)` that
/// may take any window takes ([`find_any`]): the longest that holds the
/// whole range.
fn holder(windows: impl Iterator<Item = (u64, u64)>, address: u64, end: u64) -> Option<(u64, u64)> {
    windows
        .filter(|&(start, bytes)| start <= address && start + bytes >= end)
        .max_by_key(|&(start, bytes)| (bytes, std::cmp::Reverse(start)))
}

/// Whether windows may be smaller than their 4 MiB cell (a finer grid, or
/// tails): only then is there more than one window to choose from.
fn fine() -> bool {
    tails() || window() < WINDOW
}

/// For the memory line: the bytes of title memory the windows alive lie
/// over (each byte once), beside the windows' own bytes in
/// [`memory`]: the difference is memory that is in more than one window,
/// which is copied once for each.
#[cfg(feature = "diagnostics")]
pub(crate) fn window_cover() -> u64 {
    let loose = loose_write();
    cover(loose.keys().copied())
}

/// The bytes `windows` (start, bytes; in order of start) lie over, each
/// byte once.
#[cfg_attr(not(any(test, feature = "diagnostics")), allow(dead_code))]
fn cover(windows: impl Iterator<Item = (u64, u64)>) -> u64 {
    let (mut covered, mut reached) = (0, 0);
    for (start, bytes) in windows {
        let end = start + bytes;
        if end > reached {
            covered += end - start.max(reached);
            reached = end;
        }
    }
    covered
}

/// Of `windows` (start, bytes; in order), the longest tail a tail ask at
/// `address` can take: the first that begins in the ask's cell at or below
/// the ask's page and ends where the cell ends.
fn longest_tail(
    windows: impl Iterator<Item = (u64, u64)>,
    address: u64,
    end: u64,
    reach: u64,
) -> Option<(u64, u64)> {
    let (cell, len) = window_of(address, end, WINDOW);
    let step = address & !(TAIL_STEP - 1);
    windows
        .filter(|&(start, bytes)| {
            start >= cell && start <= step && start + bytes == cell + len + reach
        })
        .min()
}

/// Copies of title memory outside buffers, by (start, length).
static LOOSE: std::sync::RwLock<BTreeMap<(u64, u64), Arc<Shadow>>> =
    std::sync::RwLock::new(BTreeMap::new());

fn loose(address: u64, end: u64, unsized_ask: bool, any: bool) -> Option<Arc<Shadow>> {
    {
        // (Neptune) The window is there already, the usual case: found and noted used beside
        // the other readers (what lets windows go takes the lock alone).
        let map = LOOSE.read().unwrap_or_else(|e| e.into_inner());
        let (cell, _) = window_of(address, end, WINDOW);
        let named = named_window(address, end, unsized_ask, window(), reach());
        let (start, len) = if unsized_ask && tails() {
            let there = map
                .range((cell, 0)..=(address, u64::MAX))
                .map(|(key, _)| *key);
            longest_tail(there, address, end, reach()).unwrap_or_else(|| tail_of(address, end, reach()))
        } else if any && fine() && !unsized_ask {
            let there = map
                .range((cell, 0)..=(address, u64::MAX))
                .map(|(key, _)| *key);
            holder(there, address, end).unwrap_or(named)
        } else {
            named
        };
        if let Some(shadow) = map.get(&(start, len)) {
            shadow.used.store(crate::host::moment(), Ordering::Relaxed);
            shadow.asked[0].fetch_min(address, Ordering::Relaxed);
            shadow.asked[1].fetch_max(end, Ordering::Relaxed);
            if unsized_ask {
                shadow.unsized_asks.fetch_add(1, Ordering::Relaxed);
            }
            return Some(shadow.clone());
        }
    }
    let mut map = loose_write();
    let (cell, _) = window_of(address, end, WINDOW);
    let named = named_window(address, end, unsized_ask, window(), reach());
    let (start, len) = if unsized_ask && tails() {
        let there = map
            .range((cell, 0)..=(address, u64::MAX))
            .map(|(key, _)| *key);
        longest_tail(there, address, end, reach()).unwrap_or_else(|| tail_of(address, end, reach()))
    } else if any && fine() && !unsized_ask {
        // The windows that begin in the ask's cell at or below the ask (one
        // that begins in a cell below and reaches this far is passed over:
        // the ask then makes its own).
        let there = map
            .range((cell, 0)..=(address, u64::MAX))
            .map(|(key, _)| *key);
        holder(there, address, end).unwrap_or(named)
    } else {
        named
    };
    // Under the lock, with the handing out: see `let_go_idle`.
    let note = |shadow: &Shadow| {
        shadow.used.store(crate::host::moment(), Ordering::Relaxed);
        shadow.asked[0].fetch_min(address, Ordering::Relaxed);
        shadow.asked[1].fetch_max(end, Ordering::Relaxed);
        if unsized_ask {
            shadow.unsized_asks.fetch_add(1, Ordering::Relaxed);
        }
    };
    if let Some(shadow) = map.get(&(start, len)) {
        note(shadow);
        return Some(shadow.clone());
    }
    // In place, if asked for and the window's memory can be opened: the
    // window is the title's own memory, with nothing to copy.
    if let Some(placed) = crate::port::place_for(start, len, true)
        .or_else(|| crate::inplace::place_for(start, len, true))
    {
        let shadow = Arc::new(Shadow::placed(placed, start, len, true));
        note(&shadow);
        map.insert((start, len), shadow.clone());
        bump_view_epoch();
        return Some(shadow);
    }
    let ask = (!unsized_ask).then(|| end - address);
    if build::loose_on() {
        // Made outside the windows' table's lock (`VICTORY_LOOSE_ALLOC_OUTSIDE`).
        drop(map);
        return build::loose_outside(
            (start, len),
            |map| loose_key(map, address, end, unsized_ask, any),
            || loose_copy(start, len, ask),
            note,
        )
        .unwrap_or_else(|| loose(address, end, unsized_ask, any));
    }
    let shadow = loose_copy(start, len, ask)?;
    note(&shadow);
    map.insert((start, len), shadow.clone());
    bump_view_epoch();
    Some(shadow)
}

/// The window of title memory `[address, end)` an ask selects in `map`, as
/// [`loose`] selects it.
fn loose_key(
    map: &BTreeMap<(u64, u64), Arc<Shadow>>,
    address: u64,
    end: u64,
    unsized_ask: bool,
    any: bool,
) -> (u64, u64) {
    let (cell, _) = window_of(address, end, WINDOW);
    let named = named_window(address, end, unsized_ask, window(), reach());
    if unsized_ask && tails() {
        let there = map
            .range((cell, 0)..=(address, u64::MAX))
            .map(|(key, _)| *key);
        longest_tail(there, address, end, reach()).unwrap_or_else(|| tail_of(address, end, reach()))
    } else if any && fine() && !unsized_ask {
        let there = map
            .range((cell, 0)..=(address, u64::MAX))
            .map(|(key, _)| *key);
        holder(there, address, end).unwrap_or(named)
    } else {
        named
    }
}

/// The copy of window `[start, start + len)` of title memory outside
/// buffers: in a GPU upload heap, on the card alone (transient), or in the
/// PC's memory with or without a card side; or, with
/// `VICTORY_INPLACE_WINDOWS=1`, instead of the last with no card side, the
/// title's own memory (`crate::inplace::place_window`). `ask`: the length
/// of the ask that makes it, `None` if unsized.
fn loose_copy(start: u64, len: u64, ask: Option<u64>) -> Option<Arc<Shadow>> {
    // (Neptune) With `window_upload`, a window that gets a card side has no CPU side
    // (a transient window); one that gets none is made as before.
    // (Neptune) With `window_rebar`: one copy in a GPU upload heap, before either.
    let rebar = if window_rebar() {
        window_rebar_for(start, len)
    } else {
        None
    };
    let rebar_made = rebar.is_some();
    // (El1xr) A window the structure builder writes is made as without window
    // upload (`builder_windows::keeps_cpu_side`).
    let upload = window_upload() && !(rebar.is_none() && builder_windows::keeps_cpu_side(start, len));
    let transient = if upload && rebar.is_none() {
        window_card_for(start, len)
    } else {
        None
    };
    // (El1xr) Without `window_upload` the card side is asked for after the
    // CPU side is made: such a window may still get one, so it is not tried.
    let card = rebar_made || transient.is_some() || (!upload && cards() && window_card_most() > 0);
    if let Some(placed) = crate::inplace::place_window(start, len, ask, card) {
        return Some(Arc::new(Shadow::placed(placed, start, len, true)));
    }
    let (buffer, data, card) = if let Some((buffer, data)) = rebar {
        crate::host::name(&buffer, || {
            format!("title memory {start:#x}+{len:#x} in a GPU upload heap")
        });
        (buffer, data, None)
    } else if let Some(on_card) = transient {
        crate::host::name(&on_card, || {
            format!("title memory {start:#x}+{len:#x} on the card (transient)")
        });
        let card = Card {
            staging: None,
            chunks: Mutex::default(),
            flagged: std::sync::atomic::AtomicBool::new(false),
            me: std::sync::OnceLock::new(),
            before: Mutex::default(),
            dirty: Mutex::default(),
            has_dirty: AtomicBool::new(false),
            sent: Mutex::default(),
            has_sent: AtomicBool::new(false),
            sent_reach: std::sync::atomic::AtomicUsize::new(0),
            side: [const { Mutex::new(()) }; 64],
            size: len,
        };
        (on_card, std::ptr::null_mut(), Some(card))
    } else {
        let (buffer, data) = crate::texpool::shared_as_window(|| host()?.shared_buffer(len))?;
        crate::host::name(&buffer, || format!("title memory {start:#x}+{len:#x}"));
        // With room for windows on the card (`window_card_most`): shaders get a
        // buffer there, and the one just made is the CPU's side.
        match window_card_for(start, len) {
            Some(on_card) => {
                crate::host::name(&on_card, || {
                    format!("title memory {start:#x}+{len:#x} on the card")
                });
                let card = Card {
                    staging: Some(buffer),
                    chunks: Mutex::default(),
                    flagged: std::sync::atomic::AtomicBool::new(false),
                    me: std::sync::OnceLock::new(),
                    before: Mutex::default(),
                    dirty: Mutex::default(),
                    has_dirty: AtomicBool::new(false),
                    sent: Mutex::default(),
                    has_sent: AtomicBool::new(false),
                    sent_reach: std::sync::atomic::AtomicUsize::new(0),
                    side: [const { Mutex::new(()) }; 64],
                    size: len,
                };
                (on_card, data, Some(card))
            }
            None => (buffer, data, None),
        }
    };
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    tracing::debug!(
        start = format_args!("{start:#x}"),
        len,
        "loose memory copied to the host"
    );
    let mut shadow = Shadow::new(buffer, data, gpu, start, len);
    shadow.window = true;
    shadow.card = card;
    shadow.rebar = rebar_made;
    if shadow.rebar {
        // No CPU side: not counted with the copies' bytes in the PC's memory.
        LIVE[1].fetch_sub(len, Ordering::Relaxed);
        REBAR[0].fetch_add(1, Ordering::Relaxed);
        REBAR[1].fetch_add(len, Ordering::Relaxed);
    }
    if shadow.transient() {
        // No CPU side: not counted with the copies' bytes in the PC's memory.
        LIVE[1].fetch_sub(len, Ordering::Relaxed);
        TRANSIENT[0].fetch_add(1, Ordering::Relaxed);
    }
    let shadow = Arc::new(shadow);
    if shadow.card.is_some() {
        window_census::made(&shadow, WINDOW_CARD_BYTES.load(Ordering::Relaxed) > window_card_base());
    }
    if let Some(card) = &shadow.card {
        let weak = Arc::downgrade(&shadow);
        let _ = card.me.set(weak.clone());
        CARDED.lock().unwrap_or_else(|e| e.into_inner()).push(weak);
    }
    Some(shadow)
}

/// Copies of single buffer views' own bytes ([`exact`]), by (start,
/// bytes), each with the asking that last took it; and the askings so far.
/// (A read-write lock, and the askings counted apart: with
/// `VICTORY_SHADOW_READ_LOCKS` one that is there is found to read.)
#[allow(clippy::type_complexity)]
static EXACT: std::sync::RwLock<(u64, BTreeMap<(u64, u64), (Arc<Shadow>, AtomicU64)>)> =
    std::sync::RwLock::new((0, BTreeMap::new()));

/// Since the last frame line: askings for such copies, copies made with a
/// new buffer, and copies given a spare one ([`exact_reuse`]).
static EXACT_STATS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// A copy of the title memory `[address, address + len)` that starts at
/// `address` itself: for a buffer view whose bytes do not start on an
/// element of the copy its buffer has (`descriptor/host.rs` `own_bytes`).
/// A host view counts its first element from its buffer's start; a console
/// view starts at any address, and the title places views at ring
/// positions inside its big GPU heap. Such a view was refused and its slot
/// read zeros ("buffer view not on an element of its host copy", in every
/// run; upstream VIctory 86a5ed6 found its meshlet culling constants and
/// colour-bake parameter blocks among them and gives each a copy of its
/// own bytes, as here).
///
/// The copy is brought up to date and written back like any other (a list
/// refreshes the copy its view's slot shows, `buffer_copy`). Kept by
/// (start, bytes) for as long as a list or a slot holds it; of the others,
/// those not asked for lately go once there are many (ring positions
/// change every frame).
pub(crate) fn exact(address: u64, len: u64) -> Option<Arc<Shadow>> {
    /// Copies kept before the idle ones are looked for, and the askings an
    /// idle one stays for.
    const MANY: usize = 256;
    const LATELY: u64 = 512;
    if len == 0 {
        return None;
    }
    EXACT_STATS[0].fetch_add(1, Ordering::Relaxed);
    let width = len.next_multiple_of(256);
    let reuse = exact_reuse();
    if build::read_locks_on() {
        // There already (nearly always): found beside the other readers, and
        // noted asked at the latest asking counted (askings count on the
        // way that takes the table to write).
        let guard = EXACT.read().unwrap_or_else(|e| e.into_inner());
        if let Some((shadow, used)) = guard.1.get(&(address, len)) {
            used.fetch_max(guard.0, Ordering::Relaxed);
            shadow.used.store(crate::host::moment(), Ordering::Relaxed);
            return Some(shadow.clone());
        }
    }
    let gone = {
        let mut guard = EXACT.write().unwrap_or_else(|e| e.into_inner());
        let (tick, map) = &mut *guard;
        *tick += 1;
        let now = *tick;
        if let Some((shadow, used)) = map.get_mut(&(address, len)) {
            *used.get_mut() = now;
            shadow.used.store(crate::host::moment(), Ordering::Relaxed);
            return Some(shadow.clone());
        }
        // Held by the map alone (no list), its buffer by the copy alone (no
        // slot shows it), and not asked for lately. With [`exact_reuse`]
        // looked for once every [`SWEEP_EVERY`] new copies, not at every new
        // one (all under the lock every thread recording lists takes), and
        // the cheap tests first (`references` is two calls into the buffer).
        let mut gone = Vec::new();
        let due = !reuse || EXACT_SWEEP.fetch_add(1, Ordering::Relaxed).is_multiple_of(SWEEP_EVERY);
        if map.len() >= MANY && due {
            map.retain(|_, (shadow, used)| {
                let keep = Arc::strong_count(shadow) > 1
                    || *used.get_mut() + LATELY > now
                    || crate::host::references(&shadow.buffer) > 1;
                if !keep {
                    gone.push(shadow.clone());
                }
                keep
            });
            if !gone.is_empty() {
                bump_view_epoch();
            }
        }
        gone
    };
    // Outside the lock: the buffers of copies let go of are kept to be used
    // again, and a new copy's buffer is made or taken from them.
    if reuse {
        for shadow in gone {
            spare_exact(shadow);
        }
    } else {
        drop(gone);
    }
    let (buffer, data) = match if reuse { take_spare(width) } else { None } {
        Some(spare) => {
            EXACT_STATS[2].fetch_add(1, Ordering::Relaxed);
            spare
        }
        None => {
            let made = crate::texpool::shared_as_window(|| host()?.shared_buffer(width))?;
            EXACT_STATS[1].fetch_add(1, Ordering::Relaxed);
            made
        }
    };
    crate::host::name(&buffer, || format!("title view {address:#x}+{len:#x}"));
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    let mut guard = EXACT.write().unwrap_or_else(|e| e.into_inner());
    let (tick, map) = &mut *guard;
    let now = *tick;
    if let Some((shadow, used)) = map.get_mut(&(address, len)) {
        // Another thread made it meanwhile: that one, and this buffer to the
        // spares (nothing has seen it).
        *used.get_mut() = now;
        shadow.used.store(crate::host::moment(), Ordering::Relaxed);
        let shadow = shadow.clone();
        drop(guard);
        if reuse {
            give_spare(buffer, data, width, (0, 0));
        }
        return Some(shadow);
    }
    let shadow = Arc::new(Shadow::new(buffer, data, gpu, address, len));
    map.insert((address, len), (shadow.clone(), AtomicU64::new(now)));
    Some(shadow)
}

/// Whether the buffers of copies of views' own bytes ([`exact`]) are used
/// again once nothing names them and the card is done with them
/// (`VICTORY_EXACT_REUSE`, on unless `0`).
fn exact_reuse() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_EXACT_REUSE").is_none_or(|v| v != "0"))
}

/// Submissions past those begun when a spare was let go of that must have
/// finished before it is used again (`VICTORY_EXACT_REUSE_LAG`, 64).
fn exact_reuse_lag() -> u64 {
    static LAG: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *LAG.get_or_init(|| {
        std::env::var("VICTORY_EXACT_REUSE_LAG")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(64)
    })
}

/// Frames a spare waits at least before it is used again
/// (`VICTORY_EXACT_REUSE_FRAMES`, 3).
fn exact_reuse_frames() -> u64 {
    static FRAMES: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *FRAMES.get_or_init(|| {
        std::env::var("VICTORY_EXACT_REUSE_FRAMES")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(3)
    })
}

/// The submission after whose end, and the frame from which, a spare let go
/// of now (`started`, `frame`) may be used again.
pub(crate) fn spare_gate(started: u64, frame: u64, lag: u64, frames: u64) -> (u64, u64) {
    (started + lag, frame + frames)
}

/// New copies between two looks for idle ones (with [`exact_reuse`]).
const SWEEP_EVERY: u64 = 32;
static EXACT_SWEEP: AtomicU64 = AtomicU64::new(0);

/// A buffer of a copy let go of, mapped, kept for another copy.
struct Spare {
    buffer: ID3D12Resource,
    data: usize,
}

// SAFETY: D3D12 resources are free-threaded; `data` is the buffer's CPU
// mapping, used by whoever takes the spare alone.
unsafe impl Send for Spare {}

/// Buffers kept to be used again, by width; at most 256 MB of them.
static SPARES: Mutex<Spares<Spare>> = Mutex::new(Spares::new(256 << 20));

/// Bytes held in [`SPARES`] for `commit_rest`.
pub(crate) fn spares_bytes() -> u64 {
    SPARES.lock().unwrap_or_else(|e| e.into_inner()).bytes
}

/// Releases all buffers sitting in [`SPARES`], returning `(count, bytes)`.
pub(crate) fn trim_spares() -> (u64, u64) {
    let (items, bytes) = {
        let mut s = SPARES.lock().unwrap_or_else(|e| e.into_inner());
        let bytes = s.bytes;
        s.bytes = 0;
        (std::mem::take(&mut s.items), bytes)
    };
    let n = items.len() as u64;
    for (_, _, spare) in items {
        crate::host::retire(spare.buffer);
    }
    (n, bytes)
}

/// A copy of [`exact`] let go of: its buffer to the spares, if nothing but
/// the copy names it.
fn spare_exact(shadow: Arc<Shadow>) {
    let Ok(shadow) = Arc::try_unwrap(shadow) else {
        return;
    };
    if shadow.place.is_some() || shadow.card.is_some() || shadow.rebar || shadow.data.is_null() {
        return;
    }
    let (buffer, data, width) = (
        shadow.buffer.clone(),
        shadow.data,
        shadow.len.next_multiple_of(256),
    );
    drop(shadow);
    // Ours alone now (a slot's or a list's hold would show).
    if crate::host::references(&buffer) != 1 {
        return;
    }
    let gate = spare_gate(
        crate::host::submissions_started(),
        crate::frame::current(),
        exact_reuse_lag(),
        exact_reuse_frames(),
    );
    give_spare(buffer, data, width, gate);
}

fn give_spare(buffer: ID3D12Resource, data: *mut u8, width: u64, gate: (u64, u64)) {
    let dropped = SPARES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .give(width, gate, Spare { buffer, data: data as usize });
    for spare in dropped {
        crate::host::retire(spare.buffer);
    }
}

/// A spare buffer of `width` bytes the card is done with, zeroed.
fn take_spare(width: u64) -> Option<(ID3D12Resource, *mut u8)> {
    let now = (crate::host::submissions_finished(), crate::frame::current());
    let spare = SPARES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take(width, now)?;
    let data = spare.data as *mut u8;
    // SAFETY: the buffer's CPU mapping of `width` bytes (it was made so),
    // which neither a copy nor the card uses any more.
    unsafe { std::ptr::write_bytes(data, 0, width as usize) };
    Some((spare.buffer, data))
}

/// Things kept by width, each with the (submission, frame) gate after which
/// it may be used again; at most `most` bytes, the oldest given up first.
pub(crate) struct Spares<T> {
    items: std::collections::VecDeque<(u64, (u64, u64), T)>,
    bytes: u64,
    most: u64,
}

impl<T> Spares<T> {
    pub(crate) const fn new(most: u64) -> Self {
        Spares {
            items: std::collections::VecDeque::new(),
            bytes: 0,
            most,
        }
    }

    /// Keeps `item` of `width` bytes until `gate`; gives back what had to go
    /// for room (`item` itself if it is over an eighth of the most).
    pub(crate) fn give(&mut self, width: u64, gate: (u64, u64), item: T) -> Vec<T> {
        let mut out = Vec::new();
        if width > self.most / 8 {
            out.push(item);
            return out;
        }
        while self.bytes + width > self.most {
            let Some((w, _, old)) = self.items.pop_front() else {
                break;
            };
            self.bytes -= w;
            out.push(old);
        }
        self.bytes += width;
        self.items.push_back((width, gate, item));
        out
    }

    /// The oldest kept of `width` whose gate (submission finished, frame
    /// reached) `now` has passed.
    pub(crate) fn take(&mut self, width: u64, now: (u64, u64)) -> Option<T> {
        let at = self
            .items
            .iter()
            .position(|&(w, (after, frame), _)| w == width && after <= now.0 && frame <= now.1)?;
        let (w, _, item) = self.items.remove(at)?;
        self.bytes -= w;
        Some(item)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }
}

/// With the frame line: the buffer views that got a copy of their own
/// bytes ([`exact`]), per frame over `frames`, and the copies kept now.
/// Nothing while there are none.
pub(crate) fn exact_line(frames: f64) {
    let [asked, made, reused] = [0, 1, 2].map(|i| EXACT_STATS[i].swap(0, Ordering::Relaxed));
    if asked == 0 {
        return;
    }
    let kept = EXACT.read().unwrap_or_else(|e| e.into_inner()).1.len();
    let (spares, spare_mb) = {
        let s = SPARES.lock().unwrap_or_else(|e| e.into_inner());
        (s.items.len(), s.bytes >> 20)
    };
    tracing::info!(
        "buffer views off their copy's elements (they were refused and read zeros; VICTORY_VIEW_OWN_COPY=0 refuses them again):          {:.1} asked for per frame, {:.1} copies of their own bytes made per frame, {:.1} given a spare buffer          (VICTORY_EXACT_REUSE=0: none), {kept} kept, {spares} spare buffers ({spare_mb} MB)",
        asked as f64 / frames,
        made as f64 / frames,
        reused as f64 / frames
    );
}

#[cfg(test)]
mod spare_tests {
    use super::{Spares, spare_gate};

    #[test]
    fn a_spare_is_taken_only_of_its_width_and_after_its_gate() {
        let mut s = Spares::new(1 << 20);
        assert!(s.give(256, (5, 2), 'a').is_empty());
        assert!(s.give(512, (1, 0), 'b').is_empty());
        assert_eq!(s.take(256, (4, 9)), None, "the card may still read it");
        assert_eq!(s.take(256, (9, 1)), None, "too few frames since");
        assert_eq!(s.take(1024, (9, 9)), None, "no other width");
        assert_eq!(s.take(256, (5, 2)), Some('a'));
        assert_eq!(s.take(256, (9, 9)), None);
        assert_eq!(s.take(512, (1, 0)), Some('b'));
        assert_eq!(s.len(), 0);
    }

    #[test]
    fn spares_keep_to_their_bytes_oldest_first_and_refuse_big_ones() {
        let mut s = Spares::new(64 << 10);
        assert!(s.give(4 << 10, (0, 0), 1).is_empty());
        assert!(s.give(4 << 10, (0, 0), 2).is_empty());
        assert_eq!(s.give(16 << 10, (0, 0), 3), vec![3], "over an eighth of the most");
        for i in 0..14 {
            assert!(s.give(4 << 10, (0, 0), 10 + i).is_empty());
        }
        assert_eq!(s.give(4 << 10, (0, 0), 99), vec![1], "the oldest goes first");
        assert_eq!(s.len(), 16);
    }

    #[test]
    fn a_spare_waits_past_the_lag_and_some_frames() {
        assert_eq!(spare_gate(100, 10, 64, 3), (164, 13));
        let mut s = Spares::new(1 << 20);
        assert!(s.give(256, spare_gate(100, 10, 64, 3), 'x').is_empty());
        assert_eq!(s.take(256, (101, 20)), None, "lists not yet sent may still name it");
        assert_eq!(s.take(256, (200, 12)), None);
        assert_eq!(s.take(256, (164, 13)), Some('x'));
    }
}

#[cfg(test)]
mod window_tests {
    use super::{
        WINDOW, cover, grid, holder, longest_tail, named_window, reach_of, tail_of,
        unsized_window, window_of,
    };

    /// An ask that may take any window takes the longest that holds all of
    /// it, and none that holds only a part.
    #[test]
    fn an_ask_takes_the_longest_window_that_holds_it() {
        let cell = 0xd_1200_0000u64;
        let (ask, end) = (cell + 0x9_0000, cell + 0xb_0000);
        assert_eq!(holder([].into_iter(), ask, end), None);
        let there = [
            (cell, 0x4_0000),             // ends below the ask
            (cell + 0x8_0000, 0x2_0000),  // holds its first half only
            (cell + 0x8_0000, 0x4_0000),  // holds it
            (cell + 0x4_0000, 0x10_0000), // holds it, longer
            (cell + 0xa_0000, 0x40_0000), // begins above it
        ];
        assert_eq!(
            holder(there.into_iter(), ask, end),
            Some((cell + 0x4_0000, 0x10_0000))
        );
        // Of two as long, the one that begins lower.
        let two = [(cell + 0x8_0000, 0x8_0000), (cell + 0x4_0000, 0x8_0000)];
        assert_eq!(
            holder(two.into_iter(), ask, end),
            Some((cell + 0x4_0000, 0x8_0000))
        );
    }

    /// (`VICTORY_WINDOW_REACH_KB`) An ask without a length reads past the
    /// end of its 4 MiB cell: a mesh's vertex block that begins 128 KiB
    /// below the line and is 1.1 MB long (a van's, in a captured frame,
    /// trustno1 #1197) lies whole in its window; with no reach, the windows
    /// there always were.
    #[test]
    fn an_unsized_ask_reads_past_its_cells_end() {
        let cell = 0xc_9a80_0000u64;
        let (ask, block) = (cell + 0x3e_0040, 1_155_028u64);
        let (start, bytes) = unsized_window(ask, 0);
        assert_eq!((start, bytes), (cell, WINDOW));
        assert_eq!(start + bytes - ask, 131_008);
        assert!(start + bytes < ask + block);
        let reach = reach_of(Some(2048));
        assert_eq!(reach, 2 << 20);
        let (start, bytes) = unsized_window(ask, reach);
        assert_eq!((start, bytes), (cell, WINDOW + reach));
        assert!(start + bytes >= ask + block);
        let last = cell + WINDOW - 1;
        assert_eq!(unsized_window(cell, reach), unsized_window(last, reach));
        // Every ask of a cell names the same window; one with a length
        // inside the cell on the 4 MiB grid too, one cut finer or over two
        // cells the window it did.
        let long = unsized_window(ask, reach);
        assert_eq!(named_window(ask, ask + 1, true, WINDOW, reach), long);
        assert_eq!(named_window(cell + 0x1000, cell + 0x9000, false, WINDOW, reach), long);
        assert_eq!(
            named_window(cell + 0x1000, cell + 0x9000, false, 1 << 20, reach),
            (cell, 1 << 20)
        );
        assert_eq!(named_window(last, last + 0x1000, false, WINDOW, reach), (cell, 2 * WINDOW));
        // Off: the windows as before, for every ask.
        for (a, e, u, g) in [
            (ask, ask + 1, true, WINDOW),
            (cell + 0x1000, cell + 0x9000, false, WINDOW),
            (cell + 0x1000, cell + 0x9000, false, 1 << 20),
            (last, last + 0x1000, false, 1 << 20),
        ] {
            let before = window_of(a, e, if u { WINDOW } else { g });
            assert_eq!(named_window(a, e, u, g, 0), before);
        }
        // A tail reaches as far, and is the longest tail there.
        let tail = tail_of(ask, ask + 1, reach);
        assert_eq!(tail, (cell + 0x3c_0000, 0x4_0000 + reach));
        assert_eq!(
            longest_tail([(cell, WINDOW), tail].into_iter(), ask, ask + 1, reach),
            Some(tail)
        );
        // The setting: multiples of 64 KiB up to 4 MiB; else none.
        assert_eq!(reach_of(None), 0);
        assert_eq!(reach_of(Some(0)), 0);
        assert_eq!(reach_of(Some(1024)), 1 << 20);
        assert_eq!(reach_of(Some(4096)), 4 << 20);
        for bad in [1, 100, 8192] {
            assert_eq!(reach_of(Some(bad)), 0, "{bad}");
        }
    }

    /// What windows lie over counts each byte once.
    #[test]
    fn overlapping_windows_cover_their_memory_once() {
        assert_eq!(cover([].into_iter()), 0);
        let apart = [(0x10_0000u64, 0x4_0000u64), (0x20_0000, 0x4_0000)];
        assert_eq!(cover(apart.into_iter()), 0x8_0000);
        // One inside another, one overlapping its end, one touching.
        let over = [
            (0x10_0000u64, 0x10_0000u64),
            (0x14_0000, 0x4_0000),
            (0x1c_0000, 0x8_0000),
            (0x24_0000, 0x4_0000),
        ];
        assert_eq!(cover(over.into_iter()), 0x18_0000);
    }

    /// A tail runs from the ask's page to the end of its 4 MiB cell, and an
    /// ask takes the longest tail there is that holds it.
    #[test]
    fn tails_run_to_the_cells_end_and_the_longest_is_taken() {
        let cell = 0xd_1200_0000u64;
        let ask = cell + 0x12_3456;
        assert_eq!(
            tail_of(ask, ask + 1, 0),
            (cell + 0x10_0000, WINDOW - 0x10_0000)
        );
        // The cell's first page: the whole cell, the window there always was.
        assert_eq!(tail_of(cell + 0xffff, cell + 0x1_0000, 0), (cell, WINDOW));
        let end = cell + WINDOW;
        let tail = |from: u64| (cell + from, WINDOW - from);
        // Nothing there, or only tails that begin above the ask.
        assert_eq!(longest_tail([].into_iter(), ask, ask + 1, 0), None);
        assert_eq!(
            longest_tail([tail(0x20_0000)].into_iter(), ask, ask + 1, 0),
            None
        );
        // The longest of those that hold the ask; windows that do not reach
        // the cell's end (cut on a finer grid for asks with a length) and
        // windows of other cells are not tails.
        let there = [
            (cell - WINDOW, WINDOW),
            (cell, 0x4_0000),
            tail(0x8_0000),
            tail(0x10_0000),
            (cell + 0x10_0000, 0x4_0000),
            tail(0x20_0000),
        ];
        assert_eq!(
            longest_tail(there.into_iter(), ask, ask + 1, 0),
            Some(tail(0x8_0000))
        );
        let (start, bytes) = tail(0x8_0000);
        assert!(start <= ask && start + bytes == end);
        // The whole cell's window is the longest tail of all.
        let with_whole = [(cell, WINDOW), tail(0x8_0000)];
        assert_eq!(
            longest_tail(with_whole.into_iter(), ask, ask + 1, 0),
            Some((cell, WINDOW))
        );
    }

    /// The setting takes powers of two from 64 KiB to 4 MiB; anything else
    /// leaves the grid at its default, 1 MiB.
    #[test]
    fn the_grid_is_a_power_of_two_or_the_default() {
        assert_eq!(grid(None), 1 << 20);
        assert_eq!(grid(Some(4096)), WINDOW);
        assert_eq!(grid(Some(1024)), 1 << 20);
        assert_eq!(grid(Some(256)), 256 << 10);
        assert_eq!(grid(Some(64)), 64 << 10);
        for bad in [0, 32, 100, 1000, 8192] {
            assert_eq!(grid(Some(bad)), 1 << 20, "{bad}");
        }
    }

    #[test]
    fn window_tails_default_on_and_zero_turns_them_off() {
        use std::ffi::OsStr;
        assert!(super::tails_enabled(None));
        assert!(super::tails_enabled(Some(OsStr::new("1"))));
        assert!(!super::tails_enabled(Some(OsStr::new("0"))));
    }

    /// A window holds its ask and is cut on the grid; on the default grid
    /// it is the window there always was.
    #[test]
    fn windows_hold_their_ask_on_the_grid() {
        let (address, end) = (0xd_1234_5678u64, 0xd_1234_5678u64 + 0x9000);
        assert_eq!(window_of(address, end, WINDOW), (0xd_1200_0000, 4 << 20));
        assert_eq!(window_of(address, end, 1 << 20), (0xd_1230_0000, 1 << 20));
        assert_eq!(
            window_of(address, end, 256 << 10),
            (0xd_1234_0000, 256 << 10)
        );
        // An ask across a grid line takes both cells.
        let end = address + 0x4_0000;
        assert_eq!(
            window_of(address, end, 256 << 10),
            (0xd_1234_0000, 512 << 10)
        );
        for g in [64u64 << 10, 256 << 10, 1 << 20, WINDOW] {
            let (start, len) = window_of(address, end, g);
            assert!(start <= address && start + len >= end);
            assert!(start % g == 0 && len % g == 0);
        }
    }
}

#[cfg(test)]
mod card_merge_tests {
    use super::{Card, Shadow};
    use std::sync::Mutex;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    use windows::Win32::Graphics::Dxgi::*;

    /// A plain buffer on the software adapter: what a copy's `buffer` and
    /// its card's `staging` are; the merge never touches them.
    fn warp_buffer() -> Option<ID3D12Resource> {
        // SAFETY: plain DXGI and D3D12 creation calls on the software adapter.
        unsafe {
            crate::test_d3d12_debug::enable();
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
            let adapter: IDXGIAdapter = factory.EnumWarpAdapter().ok()?;
            let mut device: Option<ID3D12Device> = None;
            crate::no_card::D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).ok()?;
            let device = device?;
            let heap = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                ..Default::default()
            };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: 64 << 10,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                ..Default::default()
            };
            let mut buffer: Option<ID3D12Resource> = None;
            device
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut buffer,
                )
                .ok()?;
            buffer
        }
    }

    /// The mixed landing the fetch inside flights must survive, on a real
    /// copy in the card's memory and its merge (`Shadow::card_merge_relay`):
    /// flights 5, 6, 7 in the air; 5 lands the old way with the queue's
    /// count at 7; the title wrote a byte that went up in send 7 into a
    /// piece flight 6's shaders write; 6 then lands from its own slot, which
    /// holds that byte as it was before send 7. The notes of sends are
    /// dropped as `card_dirty` drops them, below the mark the old-way fetch
    /// sets (`crate::host::fallback_fetched_mark`): with the mark at the
    /// landed plans' send the title's byte survives and the shader's write
    /// lands; with the mark at the fetch's count (as before the fix) the
    /// title's byte is put back to the card's older one.
    #[test]
    fn a_title_byte_sent_after_a_flight_survives_its_slot() {
        let (Some(buffer), Some(staging)) = (warp_buffer(), warp_buffer()) else {
            return;
        };
        const LEN: usize = 64 << 10;
        let (title_byte, shader_byte) = (100usize, 200usize);
        let content: Vec<u8> = (0..LEN).map(|i| (i * 7 + 3) as u8).collect();
        let land = |mark: u64| -> Vec<u8> {
            let mut title = content.clone();
            let mut side = content.clone();
            // The title's byte, refreshed into the CPU's side and sent up in send 7.
            title[title_byte] ^= 0x5a;
            side[title_byte] = title[title_byte];
            let mut shadow = Shadow::new(
                buffer.clone(),
                side.as_mut_ptr(),
                0,
                title.as_ptr() as u64,
                LEN as u64,
            );
            shadow.card = Some(Card {
                staging: Some(staging.clone()),
                chunks: Mutex::default(),
                flagged: std::sync::atomic::AtomicBool::new(false),
                me: std::sync::OnceLock::new(),
                before: Mutex::new(None),
                dirty: Mutex::default(),
                has_dirty: std::sync::atomic::AtomicBool::new(false),
                sent: Mutex::new(vec![(title_byte, title_byte + 1, 7)]),
                has_sent: std::sync::atomic::AtomicBool::new(true),
                sent_reach: std::sync::atomic::AtomicUsize::new(0),
                side: [const { Mutex::new(()) }; 64],
                // 0: no card bytes counted (`Drop` takes them off again).
                size: 0,
            });
            // As `card_dirty` with the mark set by the old-way fetch.
            if let Some(card) = &shadow.card {
                let mut sent = card.sent.lock().unwrap();
                sent.retain(|s| s.2 > mark);
                card.has_sent
                    .store(!sent.is_empty(), std::sync::atomic::Ordering::Release);
            }
            // Flight 6's slot: the card's bytes behind its lists, before send 7.
            let mut slot = content.clone();
            slot[shader_byte] ^= 0xc3;
            let written = shadow.card_merge_relay(0, &slot, 6, &mut Vec::new());
            assert!(written > 0);
            drop(shadow);
            title
        };
        let fixed = land(crate::host::fallback_fetched_mark(true, 7, Some(5)));
        assert_eq!(
            fixed[title_byte],
            content[title_byte] ^ 0x5a,
            "the title's byte was lost"
        );
        assert_eq!(
            fixed[shader_byte],
            content[shader_byte] ^ 0xc3,
            "the shader's write did not land"
        );
        // The mark at the fetch's count: the note of send 7 is gone and the
        // older card byte is taken for a shader's write.
        let before = land(7);
        assert_eq!(before[title_byte], content[title_byte]);
    }
}

/// For device-removed reports: the copy of title memory whose host range
/// starts closest below host GPU address `va`, and where `va` is in it.
pub(crate) fn near(va: u64) -> String {
    let read = build::read_locks_on();
    let mut all: Vec<(u64, u64, u64)> = build::walk_br(&BUFFERS, read, buffers)
        .values()
        .filter_map(|e| e.shadow.as_deref().map(|s| (s.gpu, s.start, s.len)))
        .collect();
    all.extend(
        build::walk(&LOOSE, read, loose_write)
            .values()
            .map(|s| (s.gpu, s.start, s.len)),
    );
    let below = all.iter().filter(|c| c.0 <= va).max();
    let above = all.iter().filter(|c| c.0 > va).min();
    let mut text = match below {
        Some(&(gpu, start, len)) => format!(
            "; the nearest title memory copy below it: {start:#x}+{len:#x} at host {gpu:#x}, offset {:#x}",
            va - gpu
        ),
        None => "; no title memory copy below it".into(),
    };
    if let Some(&(gpu, start, len)) = above {
        text.push_str(&format!(
            "; the nearest above: {start:#x}+{len:#x} at host {gpu:#x} ({} copies in all)",
            all.len()
        ));
    }
    text
}

#[cfg(test)]
mod run_tests {
    use super::{PAGE, extend_runs};

    #[test]
    fn masks_become_merged_byte_runs() {
        let (mut run, mut done) = (None, Vec::new());
        extend_runs(&mut run, &mut done, 1, 0b1000_0000_0000_0110); // sub-pages 1, 2 and 15
        extend_runs(&mut run, &mut done, 2, 0b11); // 15 of page 1 joins 0 and 1 of page 2
        extend_runs(&mut run, &mut done, 4, u16::MAX);
        done.extend(run);
        let p = PAGE;
        assert_eq!(
            done,
            [
                (p + 4096, p + 3 * 4096),
                (p + 15 * 4096, 2 * p + 2 * 4096),
                (4 * p, 5 * p)
            ]
        );
    }

    #[test]
    fn wide_chunks_visits_every_index_once() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        for (total, chunk) in [(0, 4), (1, 4), (17, 4), (1000, 16)] {
            let hits: Arc<Vec<AtomicUsize>> =
                Arc::new((0..total).map(|_| AtomicUsize::new(0)).collect());
            let seen = hits.clone();
            super::wide_chunks(total, chunk, move |start, end| {
                for i in start..end {
                    seen[i].fetch_add(1, Ordering::Relaxed);
                }
            });
            assert!(
                hits.iter().all(|h| h.load(Ordering::Relaxed) == 1),
                "total={total} chunk={chunk}"
            );
        }
    }
}

#[cfg(test)]
#[path = "shadow_lazy_tests.rs"]
mod lazy_and_simd_tests;
