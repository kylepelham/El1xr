//! (El1xr #425, audit 2026-11-30 #9) `VICTORY_DETILE_RETRY=1` (live, off by default): a staging
//! whose detile failed part way is read and detiled again at its next refresh.
//!
//! `refresh` stores the hash of what it read and `detile` marks the staging dirty before it
//! detiles; a `layout.detile` error then returned with the buffer half filled. The half-filled
//! texture was uploaded, and the next refresh found the same hash and skipped it, until the
//! title rewrote those bytes. With the switch the failure is remembered, and the next refresh
//! of that texture forgets the stored hash and the write it last asked about, so it reads and
//! detiles again (and again fails visibly on the line if the bytes are still bad).

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_DETILE_RETRY");
static FAILED: Mutex<Option<HashSet<usize>>> = Mutex::new(None);
/// Entries in `FAILED`: a refresh takes no lock while there are none.
static PENDING: AtomicU64 = AtomicU64::new(0);
/// Detiles that failed, refreshes that forgot a failed one's hash.
static COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

pub(super) fn on() -> bool {
    ON.get_bool()
}

/// The detile of `resource`'s staging failed (counted whether the switch is on or not).
pub(super) fn failed(resource: usize, on: bool) {
    COUNTS[0].fetch_add(1, Relaxed);
    if on {
        if FAILED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashSet::new).insert(resource) {
            PENDING.fetch_add(1, Relaxed);
        }
    }
}

/// At the start of a refresh of `resource`: if its last detile failed, the stored hash and the
/// write last asked about are forgotten, so this refresh reads and detiles it.
pub(super) fn forget<H>(resource: usize, hash: &mut Option<H>, asked: &mut u64) -> bool {
    if PENDING.load(Relaxed) == 0 {
        return false;
    }
    let mut failed = FAILED.lock().unwrap_or_else(|e| e.into_inner());
    let Some(set) = failed.as_mut() else {
        return false;
    };
    if set.is_empty() || !set.remove(&resource) {
        return false;
    }
    PENDING.fetch_sub(1, Relaxed);
    *hash = None;
    *asked = 0;
    COUNTS[1].fetch_add(1, Relaxed);
    true
}

/// The line: failed detiles and retried refreshes since the last line.
pub(crate) fn log() {
    let [failed, retried] = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    if failed + retried > 0 {
        tracing::info!(failed, retried, on = on(), "texture detiles that failed part way (VICTORY_DETILE_RETRY)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// After a failed detile the next refresh sees no stored hash and no write asked about, so
    /// the `last.hash == Some(hash)` skip cannot keep the half-filled texture; once only, and
    /// never with the switch off.
    #[test]
    fn a_failed_detile_is_read_again() {
        let resource = 0xD371_1E00;
        let (mut hash, mut asked) = (Some(7u32), 42u64);
        failed(resource, false);
        assert!(!forget(resource, &mut hash, &mut asked), "off: kept as before");
        assert_eq!((hash, asked), (Some(7), 42));
        failed(resource, true);
        assert!(forget(resource, &mut hash, &mut asked));
        assert_eq!((hash, asked), (None, 0));
        hash = Some(8);
        assert!(!forget(resource, &mut hash, &mut asked), "once");
        assert_eq!(hash, Some(8));
    }
}
