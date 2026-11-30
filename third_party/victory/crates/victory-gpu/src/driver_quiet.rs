//! (lowmem #463) How long the display driver has been left alone by our pipelines: ms since a
//! host pipeline was last made or loaded, 0 while one waits to be made. Memory handed back
//! while the driver makes pipelines stood a game still about 101 s (KyleS98/VIctory-Neo
//! 18231b9b, c14deeac: a Direct3D thread in NVIDIA's `NvMemMapStoragex.dll`, the driver's
//! mapped store of compiled programs, held the driver's lock while the pages it read had just
//! been taken out of the process; thirteen pipeline threads and the present waited on it).
//! `ws_trim` and `cache_files` wait for this to be long enough. Asked every few seconds (the
//! commit line), which is how fine it is.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Pipelines made so far and when that count or a waiting one was last seen (ms).
static SEEN: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// [`quiet_ms`] from the counts given: `made` pipelines made or loaded so far, `waiting` queued.
fn quiet_of(made: u64, waiting: u64, now: u64, seen: &[AtomicU64; 2]) -> u64 {
    if waiting > 0 || seen[0].swap(made, Relaxed) != made || seen[1].load(Relaxed) == 0 {
        seen[1].store(now, Relaxed);
        return 0;
    }
    now.saturating_sub(seen[1].load(Relaxed))
}

pub(crate) fn quiet_ms() -> u64 {
    use crate::pipeline::{made_so_far, making};
    quiet_of(made_so_far(), making(), crate::host::now_ms().max(1), &SEEN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_counts_from_the_last_pipeline_made_or_waiting() {
        let seen = [const { AtomicU64::new(0) }; 2];
        assert_eq!(quiet_of(5, 0, 1000, &seen), 0, "first look");
        assert_eq!(quiet_of(5, 0, 4000, &seen), 3000);
        assert_eq!(quiet_of(6, 0, 5000, &seen), 0, "one more made");
        assert_eq!(quiet_of(6, 0, 9000, &seen), 4000);
        assert_eq!(quiet_of(6, 2, 9500, &seen), 0, "two waiting");
        assert_eq!(quiet_of(6, 0, 20_000, &seen), 10_500);
    }
}
