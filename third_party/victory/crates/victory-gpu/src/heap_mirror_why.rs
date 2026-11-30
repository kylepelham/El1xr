//! `VICTORY_HEAP_MIRROR_WHY=1` (restart; diag, off unless `1`): why binds make descriptor tables
//! afresh instead of pointing the shader at the host heap's mirror of the title's slots
//! (heapmirror, #479). Translated shaders already read every table through
//! `ResourceDescriptorHeap[base + k]` with `base` a user-data dword (`emit` module docs), and
//! the host view heap already mirrors the title's slots one for one below its count
//! (`HostHeap::count`, 737,855 on a 1,000,000-view host). A table is made afresh in dynamic
//! slots only when its constant buffers need a copy per draw (`has_cbv`), when it moves 16-bit
//! halves (`half`), or when it reaches title slots past the host count (`past`). This line
//! splits the made-afresh groups by those reasons and says where the title's tables lie, which
//! decides what a mirror of the title's high slots would make direct.
//!
//! One line a second beside `descriptor tables per frame:`:
//! `heap mirror why per frame (VICTORY_HEAP_MIRROR_WHY=1): ...` with
//! - groups direct / afresh, and the afresh ones by reason set (`cbv`, `half`, `past`, mixes);
//! - the title slot of afresh tables: below the host count, from it to the host heap's end,
//!   past the host heap; slots afresh tables reach for `past` alone (what a mirror saves);
//! - the past-count title slots seen this second: lowest, highest, distinct 128-slot pages
//!   (the window a mirror of them needs);
//! - the `State::tables` CPU of binds whose tables were all direct against binds with one or
//!   more made afresh: count and us a bind.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

/// The switch, read once.
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HEAP_MIRROR_WHY").is_some_and(|v| v == "1"))
}

/// Reason bits of a group made afresh.
pub(crate) const CBV: usize = 1;
pub(crate) const HALF: usize = 2;
pub(crate) const PAST: usize = 4;

/// Direct groups, afresh groups.
static GROUPS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Afresh groups by reason set (bits above).
static REASONS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
/// Afresh groups' title slot: below the host count, to the host heap's end, past it; slots of
/// afresh tables whose only reason is `past`.
static WHERE: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// Lowest and highest title slot past the host count of this second's tables.
static PAST_LOW: AtomicU64 = AtomicU64::new(u64::MAX);
static PAST_HIGH: AtomicU64 = AtomicU64::new(0);
/// 128-slot pages past the host count touched (bit per page; 2^20 slots past it covered).
const PAGE_SLOTS: u32 = 128;
const PAGE_WORDS: usize = 128;
static PAGES: [AtomicU64; PAGE_WORDS] = [const { AtomicU64::new(0) }; PAGE_WORDS];
/// Binds all direct: count, ns; binds with any afresh: count, ns.
static BINDS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Where a title slot lies against the host heap: 0 below `host_count`, 1 below `host_end`,
/// 2 past it.
fn region(title: u32, host_count: u32, host_end: u32) -> usize {
    if title < host_count {
        0
    } else if title < host_end {
        1
    } else {
        2
    }
}

/// The page bit of a title slot past the host count, `None` past the covered range.
fn page_bit(title: u32, host_count: u32) -> Option<(usize, u64)> {
    let page = (title.checked_sub(host_count)? / PAGE_SLOTS) as usize;
    (page < PAGE_WORDS * 64).then(|| (page / 64, 1u64 << (page % 64)))
}

/// One table group of a bind: its reason bits (0 = direct), its title slot and its slot count.
pub(crate) fn group(reasons: usize, title: Option<u32>, slots: u32, host_count: u32) {
    if reasons == 0 {
        GROUPS[0].fetch_add(1, Relaxed);
    } else {
        GROUPS[1].fetch_add(1, Relaxed);
        REASONS[reasons & 7].fetch_add(1, Relaxed);
        if reasons == PAST {
            WHERE[3].fetch_add(u64::from(slots), Relaxed);
        }
    }
    let Some(title) = title else {
        return;
    };
    if reasons != 0 {
        let end = victory_shader::emit::view_heap_limit().saturating_add(1);
        WHERE[region(title, host_count, end)].fetch_add(1, Relaxed);
    }
    let last = title.saturating_add(slots.saturating_sub(1));
    if last >= host_count {
        let first = title.max(host_count);
        PAST_LOW.fetch_min(u64::from(first), Relaxed);
        PAST_HIGH.fetch_max(u64::from(last), Relaxed);
        let mut at = first;
        while at <= last {
            if let Some((word, bit)) = page_bit(at, host_count) {
                PAGES[word].fetch_or(bit, Relaxed);
            }
            at = (at / PAGE_SLOTS + 1) * PAGE_SLOTS;
        }
    }
}

/// One table group as `State::tables` decided it (`afresh`): its reasons worked out again.
pub(crate) fn table_group(
    group: &crate::draw::table_plan::TableGroup,
    table: Option<u64>,
    heap: Option<&crate::descriptor::Heap>,
    afresh: bool,
) {
    let host = heap.and_then(|h| h.host());
    let host_count = host.map_or(u32::MAX, |h| h.count());
    let title = table.zip(heap).and_then(|(t, h)| h.index(t));
    let slots = group.max_dword.map_or(1, |d| d / 8 + 1);
    let mut reasons = 0;
    if afresh {
        if group.has_cbv {
            reasons |= CBV;
        }
        if let Some(t) = table
            && group.half.iter().any(|&at| {
                crate::descriptor::view(t + u64::from(at) * 4)
                    .is_some_and(|v| crate::descriptor::host::half_view(&v).is_some())
            })
        {
            reasons |= HALF;
        }
        if let (Some(t), Some(h)) = (table, heap)
            && group.needs_snapshot(h, host_count, t)
        {
            reasons |= PAST;
        }
        // Made afresh for none of the three (cannot happen today): counted with `past`.
        if reasons == 0 {
            reasons = PAST;
        }
    }
    self::group(reasons, title, slots, host_count);
}

/// A bind's `State::tables` time from `began`, `afresh` when it made any table afresh.
pub(crate) fn bind(began: Instant, afresh: bool) {
    let ns = began.elapsed().as_nanos() as u64;
    let at = usize::from(afresh) * 2;
    BINDS[at].fetch_add(1, Relaxed);
    BINDS[at + 1].fetch_add(ns, Relaxed);
}

/// The line, once a second (`frames` since the last).
pub(crate) fn log(frames: f64) {
    if !on() || frames <= 0.0 {
        return;
    }
    let per = |c: &AtomicU64| c.swap(0, Relaxed) as f64 / frames;
    let groups = GROUPS.each_ref().map(per);
    let reasons = REASONS.each_ref().map(per);
    let place = WHERE.each_ref().map(per);
    let low = PAST_LOW.swap(u64::MAX, Relaxed);
    let high = PAST_HIGH.swap(0, Relaxed);
    let pages: u32 = PAGES.iter().map(|w| w.swap(0, Relaxed).count_ones()).sum();
    let binds = BINDS.each_ref().map(|c| c.swap(0, Relaxed));
    let us = |n: u64, ns: u64| {
        if n == 0 {
            0.0
        } else {
            ns as f64 / n as f64 / 1e3
        }
    };
    let (low, high) = if low == u64::MAX { (0, 0) } else { (low, high) };
    tracing::info!(
        "heap mirror why per frame (VICTORY_HEAP_MIRROR_WHY=1): groups {:.0} direct, {:.0} afresh \
         (cbv {:.0}, half {:.0}, past {:.0}, cbv+half {:.0}, cbv+past {:.0}, half+past {:.0}, all {:.0}); \
         afresh title slot below host count {:.0}, to host end {:.0}, past host end {:.0}; past-only slots {:.0}; \
         past-count slots this second {low}..{high}, {pages} pages of {PAGE_SLOTS}; \
         binds all direct {:.0} at {:.1} us, with afresh {:.0} at {:.1} us (tables CPU {:.1} ms/frame)",
        groups[0],
        groups[1],
        reasons[CBV],
        reasons[HALF],
        reasons[PAST],
        reasons[CBV | HALF],
        reasons[CBV | PAST],
        reasons[HALF | PAST],
        reasons[CBV | HALF | PAST],
        place[0],
        place[1],
        place[2],
        place[3],
        binds[0] as f64 / frames,
        us(binds[0], binds[1]),
        binds[2] as f64 / frames,
        us(binds[2], binds[3]),
        (binds[1] + binds[3]) as f64 / frames / 1e6,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_slots_fall_in_the_host_heaps_regions() {
        assert_eq!(region(5, 737_855, 1_000_000), 0);
        assert_eq!(region(737_855, 737_855, 1_000_000), 1);
        assert_eq!(region(1_000_000, 737_855, 1_000_000), 2);
    }

    #[test]
    fn pages_past_the_host_count_are_numbered_from_it() {
        assert_eq!(page_bit(10, 100), None);
        assert_eq!(page_bit(100, 100), Some((0, 1)));
        assert_eq!(page_bit(100 + 128 * 65, 100), Some((1, 2)));
        assert_eq!(page_bit(100 + 128 * 64 * 128, 100), None);
    }
}
