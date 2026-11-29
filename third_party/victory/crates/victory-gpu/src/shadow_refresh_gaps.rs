//! (faultcut, #435) `VICTORY_REFRESH_GAPS=1` (Live, off by default): a copy refreshed around ranges
//! shaders are writing asks the watch once for the span of its gaps, not once per gap.
//!
//! A refresh of a copy with pending shader writes ([`Shadow::update`]) refreshed each gap between
//! them on its own: one `watch::writes` per gap (the guards' walk, the journal, a write-watch
//! asking), and a big heap can have 20 or more such ranges. With the switch the gaps that have
//! nothing new (the lock-free stamp check, as before) are left at that; if two or more remain,
//! `watch::writes` is asked once over the span from the first to the last, and each gap copies
//! the pages of that answer that fall in it, as it would have from its own asking.
//!
//! Nothing is missed: `watch::writes` answers with the pages' stamps (`written_in`), which stay
//! after the asking, so the busy ranges asked about with the gaps lose nothing: their pages are
//! copied when they are free, as before, by their own stamps. Only copies watched by the asking
//! (not unwatched, not with lazy GPU pages anywhere, not with `VICTORY_COLD_SKIP`) take this way;
//! the others refresh gap by gap. Idea from trustno1-coder/VIctory-NVIDIA #2656 (0x4e454f,
//! `update_free_gaps`), rebuilt on our refresh. The submission side of #2656/#2504/#2530 (the
//! ahead snapshot, the journal locks) is submitprep's (#436). Not in any cache key.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::{LAZY_ARMED_COUNT, PAGE, Shadow};

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_REFRESH_GAPS");

#[cfg(test)]
thread_local! {
    pub(super) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED.with(std::cell::Cell::get) {
        return forced;
    }
    ON.get_bool()
}

/// Since the last line: refreshes taken this way, gaps in them, gaps with nothing new, askings.
static COUNTS: [std::sync::atomic::AtomicU64; 4] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 4];

pub(crate) fn line(frames: f64) {
    use std::sync::atomic::Ordering::Relaxed;
    let [taken, gaps, quiet, asked] = COUNTS
        .each_ref()
        .map(|c| c.swap(0, Relaxed) as f64 / frames);
    if !on() && taken == 0.0 {
        return;
    }
    tracing::info!(
        "refreshes around pending shader writes per frame (VICTORY_REFRESH_GAPS={}): {taken:.0} refreshes over \
         {gaps:.0} gaps, {quiet:.0} gaps with nothing new, {asked:.0} askings for the rest",
        u8::from(on())
    );
}

impl Shadow {
    /// [`Shadow::update`] of `gaps` (ascending, not overlapping) between `busy` ranges with one
    /// asking. `None`: not this way; the caller refreshes gap by gap.
    pub(super) fn update_gaps(
        self: &Arc<Self>,
        gaps: &[(usize, usize)],
        busy: &[(usize, usize)],
    ) -> Option<usize> {
        use std::sync::atomic::Ordering::Relaxed;
        if gaps.len() < 2
            || !on()
            || self.watched.load(Ordering::Relaxed) != 1
            || crate::cold_skip::on()
            || crate::copy_profile::enabled()
            || LAZY_ARMED_COUNT.load(Ordering::Acquire) > 0
            || self.deferred_count.load(Ordering::Acquire) > 0
            || self.resync_count.load(Ordering::Acquire) > 0
        {
            return None;
        }
        COUNTS[0].fetch_add(1, Relaxed);
        COUNTS[1].fetch_add(gaps.len() as u64, Relaxed);
        let base = self.start as usize / PAGE;
        let mut left = Vec::with_capacity(gaps.len());
        for &(from, to) in gaps {
            crate::refresh_prof::add(crate::refresh_prof::P::Calls, 1);
            crate::refresh_prof::add(crate::refresh_prof::P::Span, (to - from) as u64);
            let clean = if super::clean_lockfree::on() {
                crate::watch::nothing_new_atomic(from, to, base, self.copied.atomic_at())
            } else {
                crate::watch::nothing_new(from, to, base, &self.copied.look().at)
            };
            if clean {
                crate::refresh_prof::add(crate::refresh_prof::P::CleanCalls, 1);
                COUNTS[2].fetch_add(1, Relaxed);
                self.refresh_check(from, to);
            } else {
                left.push((from, to));
            }
        }
        match left.as_slice() {
            [] => return Some(0),
            &[(from, to)] => {
                COUNTS[3].fetch_add(1, Relaxed);
                return Some(self.update_free(from, to, busy));
            }
            _ => {}
        }
        let (span_from, span_to) = (left[0].0, left[left.len() - 1].1);
        let asking = crate::refresh_prof::start();
        let Some((now, written)) = crate::watch::writes(span_from, span_to, true) else {
            // Not watched after all: gap by gap, as before (each finds it so).
            return Some(
                left.iter()
                    .map(|&(from, to)| self.update_free(from, to, busy))
                    .sum(),
            );
        };
        COUNTS[3].fetch_add(1, Relaxed);
        crate::refresh_prof::add(crate::refresh_prof::P::AskCalls, 1);
        crate::refresh_prof::finish(crate::refresh_prof::P::AskUs, asking);
        let subs = crate::watch::subpages(span_from, span_to);
        let stale = crate::refresh_prof::start();
        let mut copied = 0;
        for &(from, to) in &left {
            let (first, last) = (from / PAGE, to.div_ceil(PAGE));
            let w = slice_pages(&written, first, last, |e| e.0);
            let s = slice_pages(&subs, first, last, |e| e.0);
            copied += self.copy_stale(from, to, now, w, s);
            self.refresh_check(from, to);
        }
        crate::refresh_prof::finish(crate::refresh_prof::P::StaleCopyUs, stale);
        crate::refresh_prof::add(crate::refresh_prof::P::StaleBytes, copied as u64);
        Some(copied)
    }
}

/// The gaps of `[from, to)` around `busy` (sorted), as [`Shadow::update`] walks them.
pub(super) fn gaps(from: usize, to: usize, busy: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut out = Vec::with_capacity(busy.len() + 1);
    let mut at = from;
    for &(a, e) in busy {
        if a > at {
            out.push((at, a));
        }
        at = at.max(e);
    }
    if at < to {
        out.push((at, to));
    }
    out
}

/// The entries of `all` (ascending by page) for pages `[first, last)`: what an asking of that
/// range alone answers.
fn slice_pages<T>(all: &[T], first: usize, last: usize, page: impl Fn(&T) -> usize) -> &[T] {
    let lo = all.partition_point(|e| page(e) < first);
    let hi = all.partition_point(|e| page(e) < last);
    &all[lo..hi.max(lo)]
}

#[cfg(test)]
mod tests {
    use super::slice_pages;

    /// A copy of guarded title memory (a view, as the title's) with two ranges shaders write:
    /// over rounds of title writes everywhere and refreshes of the whole, the bytes outside the
    /// pending ranges equal title memory after every refresh, with and without the switch, and
    /// with it the gaps were asked about once.
    #[test]
    fn refreshes_around_pending_writes_leave_the_free_bytes_equal() {
        use std::sync::Arc;
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READWRITE,
            UnmapViewOfFile,
        };
        use crate::watch::PAGE;
        let Some(h) = crate::host::host() else {
            return;
        };
        let _lazy = crate::shadow::lazy::test_disable_lazy_copyback();
        const LEN: usize = 8 * PAGE;
        let busy = [(PAGE + 100, PAGE + 2100), (4 * PAGE, 5 * PAGE), (6 * PAGE + 8000, 6 * PAGE + 9000)];
        for on in [false, true] {
            super::FORCED.set(Some(on));
            // SAFETY: a fresh pagefile section and one view of it, let go below.
            let (section, at) = unsafe {
                let section =
                    CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE, 0, LEN as u32, std::ptr::null());
                assert!(!section.is_null());
                let at = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, LEN).Value as usize;
                assert_ne!(at, 0);
                for i in 0..LEN {
                    ((at + i) as *mut u8).write((i * 7 + 3) as u8);
                }
                crate::inplace::title_memory_view(at, LEN, section as usize, 0);
                (section, at)
            };
            let (buffer, data) = h.shared_buffer(LEN as u64).expect("a host buffer");
            // SAFETY: a live D3D12 buffer.
            let gpu = unsafe { buffer.GetGPUVirtualAddress() };
            let s = Arc::new(super::Shadow::new(buffer, data, gpu, at as u64, LEN as u64));
            assert_eq!(s.update(at, LEN), LEN, "the first refresh copies all");
            {
                let _submitting = h.submission_lock_for_test();
                for &(a, e) in &busy {
                    s.writing(at + a, e - a);
                }
                crate::shadow::take_snapshots();
            }
            let asked_before = super::COUNTS[3].load(std::sync::atomic::Ordering::Relaxed);
            let mut x = 0x2545_f491_4f6c_dd1du64;
            for round in 0..40u64 {
                for _ in 0..(round % 5) * 3 {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    let offset = (x as usize >> 8) % LEN;
                    // SAFETY: inside our view; the guards' handler opens a guarded block.
                    unsafe { ((at + offset) as *mut u8).write_volatile(x as u8) };
                }
                s.update(at, LEN);
                // SAFETY: our view and the copy's CPU side, both `LEN` bytes.
                let (title, copy) =
                    unsafe { (std::slice::from_raw_parts(at as *const u8, LEN), std::slice::from_raw_parts(s.data, LEN)) };
                let mut free = 0;
                for &(a, e) in busy.iter().chain([(LEN, LEN)].iter()) {
                    assert!(title[free..a] == copy[free..a], "on={on} round {round}: bytes {free:#x}..{a:#x} differ");
                    free = e;
                }
            }
            let asked = super::COUNTS[3].load(std::sync::atomic::Ordering::Relaxed) - asked_before;
            if on && crate::shadow::LAZY_ARMED_COUNT.load(std::sync::atomic::Ordering::Acquire) == 0 {
                assert!(asked > 0, "the gaps were asked about together");
            }
            super::FORCED.set(None);
            drop(s);
            crate::watch::title_memory_remapped(at, LEN);
            // SAFETY: our view and section.
            unsafe {
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: at as *mut _ });
                CloseHandle(section);
            }
        }
    }

    #[test]
    fn a_gap_gets_the_entries_of_its_pages() {
        let all = [(3usize, 1u64), (4, 2), (7, 3), (8, 4), (12, 5)];
        assert_eq!(slice_pages(&all, 4, 8, |e| e.0), &[(4, 2), (7, 3)]);
        assert_eq!(slice_pages(&all, 0, 3, |e| e.0), &[] as &[(usize, u64)]);
        assert_eq!(slice_pages(&all, 8, 13, |e| e.0), &[(8, 4), (12, 5)]);
        assert_eq!(slice_pages(&all, 9, 12, |e| e.0), &[] as &[(usize, u64)]);
    }
}
