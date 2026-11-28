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
    }
}

/// One line a second, once the switch counted.
pub(crate) fn line(frames: f64) {
    let c = COUNTS.each_ref().map(|a| a.swap(0, Relaxed));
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
    fn miss_diag_switch_is_live() {
        victory_core::settings::check_live("VICTORY_VIEW_MISS_DIAG", "1", super::on, false, true);
    }
}
