//! (entryhitch, #16) `VICTORY_VIEW_MISS_DIAG=1` (Live, off by default): why fresh tables' views
//! are made rather than copied. Counts, for views made into the global view cache
//! (`view_cache`), whether the record was new, let go by the cache's ring, or still there but
//! showing something else (and what); for views made outside the cache, why the cache did not
//! keep them; and (`view_memo`) whether a memo miss was a record new to the thread, one an
//! earlier list resolved that was still valid (`VICTORY_TABLE_VIEW_MEMO_KEEP` would hit it), or
//! stale. Lines: table view misses per frame; table view memo across lists per frame. With the
//! switch on the memo keeps entries across recordings to tell them apart (they are used only
//! with the keep switch).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_VIEW_MISS_DIAG");

#[inline]
pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Why a view was made.
#[derive(Clone, Copy)]
pub(crate) enum Why {
    /// Into the cache: a record it never held (or held before the ring let it go).
    NewRecord,
    /// Into the cache: a record its ring let go to make room.
    RingLetGo,
    /// A texture record whose title texture has another host copy now (made again after
    /// eviction, or replaced).
    NewHostCopy,
    /// A texture record whose first level shown changed (levels on demand).
    FirstLevel,
    /// A texture record whose host copy filled more levels.
    LevelsFilled,
    /// A texture record that names another title texture now.
    OtherTexture,
    /// A buffer record whose buffer's host copy is another one now.
    NewBufferCopy,
    /// A buffer record whose own-bytes copy is another one now (or appeared or went).
    NewOwnCopy,
    /// Outside the cache: the record names no view of the view table.
    NoViewEntry,
    /// Outside the cache: unordered access, a constant buffer or another kind it does not keep.
    OtherKind,
    /// Outside the cache: the title resource has no host copy yet.
    NoHostCopy,
    /// Outside the cache: the view made was a stand-in or refused.
    StandIn,
}

const KINDS: usize = 12;
static COUNTS: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];

#[inline]
pub(crate) fn note(why: Why) {
    if on() {
        COUNTS[why as usize].fetch_add(1, Relaxed);
        LAST.set(Some(why));
    }
}

thread_local! {
    /// (tablereuse) The last reason this thread noted, for [`timed`].
    static LAST: std::cell::Cell<Option<Why>> = const { std::cell::Cell::new(None) };
}

/// (tablereuse) What a memo miss's resolve cost, by what it was: a hit in the global view cache
/// (nothing noted), made into the cache, outside it (no view entry or another kind), no host
/// copy yet, a stand-in. Per class: count, ns.
const COSTS: usize = 5;
static COST: [[AtomicU64; 2]; COSTS] = [const { [const { AtomicU64::new(0) }; 2] }; COSTS];

fn cost_class(why: Option<Why>) -> usize {
    match why {
        None => 0,
        Some(Why::NoViewEntry | Why::OtherKind) => 2,
        Some(Why::NoHostCopy) => 3,
        Some(Why::StandIn) => 4,
        Some(_) => 1,
    }
}

/// Starts timing a memo miss's resolve (None with the switch off).
#[inline]
pub(crate) fn start() -> Option<std::time::Instant> {
    on().then(|| {
        LAST.set(None);
        std::time::Instant::now()
    })
}

/// A memo miss's resolve begun at `began` ended.
pub(crate) fn timed(began: Option<std::time::Instant>) {
    if let Some(began) = began {
        let c = &COST[cost_class(LAST.take())];
        c[0].fetch_add(1, Relaxed);
        c[1].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
    }
}

fn cost_text(c: &[[u64; 2]; COSTS], frames: f64) -> String {
    let names = ["global cache hits", "made into the cache", "made outside it", "no host copy yet", "stand-ins"];
    let parts: Vec<String> = names
        .iter()
        .zip(c)
        .map(|(name, &[n, ns])| {
            let each = if n > 0 { ns as f64 / n as f64 } else { 0.0 };
            format!("{name} {:.0} {:.1} ms ({each:.0} ns each)", n as f64 / frames, ns as f64 / 1e6 / frames)
        })
        .collect();
    parts.join(", ")
}

/// One line a second, once the switch counted.
pub(crate) fn line(frames: f64) {
    let c = COUNTS.each_ref().map(|a| a.swap(0, Relaxed));
    let cost: [[u64; 2]; COSTS] = std::array::from_fn(|k| std::array::from_fn(|i| COST[k][i].swap(0, Relaxed)));
    if frames > 0.0 && cost.iter().any(|k| k[0] > 0) {
        tracing::info!(
            "table view miss cost per frame (VICTORY_VIEW_MISS_DIAG=1, VICTORY_VIEW_CACHE_FAST={}): {}",
            u8::from(super::view_cache_fast::on()),
            cost_text(&cost, frames)
        );
    }
    if frames <= 0.0 || c.iter().all(|&n| n == 0) {
        return;
    }
    let f = |w: Why| c[w as usize] as f64 / frames;
    tracing::info!(
        "table view misses per frame (VICTORY_VIEW_MISS_DIAG=1): made into the cache: {:.0} new records, {:.0} let go by its ring; \
         textures made again for {:.0} another host copy, {:.0} first level, {:.0} levels filled, {:.0} another texture; \
         buffers made again for {:.0} another buffer copy, {:.0} another own-bytes copy; \
         made outside the cache: {:.0} no view entry, {:.0} unordered or other kind, {:.0} no host copy yet, {:.0} stand-ins or refused",
        f(Why::NewRecord),
        f(Why::RingLetGo),
        f(Why::NewHostCopy),
        f(Why::FirstLevel),
        f(Why::LevelsFilled),
        f(Why::OtherTexture),
        f(Why::NewBufferCopy),
        f(Why::NewOwnCopy),
        f(Why::NoViewEntry),
        f(Why::OtherKind),
        f(Why::NoHostCopy),
        f(Why::StandIn),
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn miss_costs_are_told_by_class() {
        use super::*;
        assert_eq!(
            [None, Some(Why::NewRecord), Some(Why::OtherKind), Some(Why::NoHostCopy), Some(Why::StandIn)].map(cost_class),
            [0, 1, 2, 3, 4]
        );
        let mut c = [[0u64; 2]; COSTS];
        c[0] = [1000, 2_000_000];
        let t = cost_text(&c, 2.0);
        assert!(t.starts_with("global cache hits 500 1.0 ms (2000 ns each), made into the cache 0 0.0 ms (0 ns each)"), "{t}");
    }

    #[test]
    fn miss_diag_switch_is_live() {
        victory_core::settings::check_live("VICTORY_VIEW_MISS_DIAG", "1", super::on, false, true);
    }
}
