//! (cpuhot, #469; CPU audit round 6 #16) A list's [`Deferred`] is emptied
//! in place when the list is reset, instead of being replaced by a new one:
//! the same as dropping it (what it held let go, in the order of its
//! fields; `ALIVE` told the upload buffers are gone), but its containers
//! keep what they had allocated, so the next recording does not grow them
//! again (about 260 resets a frame at the dock, some fifteen containers and
//! the four maps of `San` each).
//!
//! The destructuring names every field: a field added to [`Deferred`]
//! without a line here does not build.

use std::sync::atomic::Ordering;

use super::{ALIVE, Deferred};

impl Deferred {
    /// As `*self = Deferred::default()`, keeping the containers' room.
    pub(super) fn clear_for_reset(&mut self) {
        ALIVE[6].fetch_sub(self.uploads.len() as u64, Ordering::Relaxed);
        ALIVE[7].fetch_sub(self.upload_bytes, Ordering::Relaxed);
        let Deferred {
            copies,
            reads,
            uploads,
            upload_bytes,
            kept,
            bound,
            refreshed,
            cbv_snapshots,
            refresh_spans,
            gathered,
            share_seen,
            share_after,
            refresh_map,
            rebar_refreshes,
            gpu_writes,
            gpu_write_map,
            textures,
            filled_root_cbvs,
            writes,
            backs,
            back_wanted,
            texture_backs,
            budget_zeroed,
            budget_open,
            ahead,
            gpu_ranges,
            san,
            after,
        } = self;
        copies.clear();
        reads.clear();
        uploads.clear();
        *upload_bytes = 0;
        kept.clear();
        bound.clear();
        refreshed.clear();
        cbv_snapshots.clear();
        refresh_spans.clear();
        *gathered = None;
        *share_seen = 0;
        *share_after = 0;
        refresh_map.clear();
        rebar_refreshes.clear();
        gpu_writes.clear();
        gpu_write_map.clear();
        textures.clear();
        filled_root_cbvs.clear();
        writes.clear();
        backs.clear();
        back_wanted.clear();
        texture_backs.clear();
        *budget_zeroed = false;
        *budget_open = false;
        ahead.clear();
        gpu_ranges.clear();
        san.clear();
        after.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cleared_deferred_is_a_default_one_with_its_room() {
        let mut d = Deferred::default();
        d.gpu_ranges.extend([(1, 2), (3, 4)]);
        d.refreshed.insert((1, 2, 3));
        d.cbv_snapshots.insert((5, 6), 7);
        d.budget_zeroed = true;
        d.budget_open = true;
        d.upload_bytes = 0;
        d.san.wrote(0x1000, 0x2000);
        d.after.push(Box::new(|| {}));
        let room = d.gpu_ranges.capacity();
        d.clear_for_reset();
        assert!(d.gpu_ranges.is_empty() && d.gpu_ranges.capacity() == room);
        assert!(d.refreshed.is_empty() && d.cbv_snapshots.is_empty() && d.after.is_empty());
        assert!(!d.budget_zeroed && !d.budget_open && d.upload_bytes == 0);
        assert!(d.san.ranges().is_empty());
        assert!(d.san.is_empty());
        assert!(d.reads.is_empty());
    }
}
