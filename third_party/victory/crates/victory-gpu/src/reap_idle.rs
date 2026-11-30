//! (submitprep, #436) `VICTORY_REAP_IDLE=1` (Live; off by default): what the
//! once-a-second sweep lets go of for being idle, and staging buffers taken
//! out of the staging table, are dropped through `crate::host::retire` (on
//! `victory-reaper`, after every submission started so far has finished)
//! instead of on the thread that lets them go.
//!
//! The sweep (`crate::host::sweep`) runs on the submitting thread when no
//! flight is in the air, so the card waits for it. Host copies of textures
//! it lets go were already retired; two things were dropped there at once:
//! - a texture's staging buffer (`crate::texture::unstage`, and the idle
//!   ones `crate::texture::let_go_idle` removes): its upload buffer goes back
//!   to the pool, or, past the pool's size or `VICTORY_UPLOAD_CAP_MB`, is
//!   released (`NtGdiDdDDIDestroyAllocation2`);
//! - the depth texture's colour twin (`crate::resource::let_go_idle`).
//!
//! perfaudit (#422) found `resource::let_go_idle` / `DestroyAllocation2` in
//! 16% of victory-submit's run samples. With the switch these drops leave
//! the submitting thread (and title threads, which unstage too). They are
//! made later, never sooner: nothing that lets them go may still use them,
//! as before, and `retire` also waits for submissions in the air. Upload
//! buffers come back to the pool a moment later, so a few more may be made
//! meanwhile (memory peak, briefly).
//!
//! Line (every frame line once a sweep ran): `idle let go per frame`.
//! Not in the cache key: no shader or pipeline output.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_REAP_IDLE");

#[cfg(test)]
thread_local! {
    /// Tests: the switch for calls made on this thread.
    pub(crate) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

pub(crate) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = FORCED.with(std::cell::Cell::get) {
        return on;
    }
    ON.get_bool()
}

/// Since the last line: objects handed to the reaper, sweeps timed, and the
/// microseconds of their let-go passes.
const HANDED: usize = 0;
const SWEEPS: usize = 1;
const SWEEP_US: usize = 2;
const LONGEST_US: usize = 3;
const STAGING_US: usize = 4;
static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// Drops `object`: with the switch through `crate::host::retire`, without it
/// here and now, as before.
pub(crate) fn hand<T: 'static>(object: T) {
    if on() {
        COUNTS[HANDED].fetch_add(1, Relaxed);
        crate::host::retire(object);
    } else {
        drop(object);
    }
}

/// The sweep's let-go passes (staging buffers, then textures' host copies
/// and twins), timed for the line.
pub(crate) fn timed(staging: impl FnOnce(), textures: impl FnOnce()) {
    let at = Instant::now();
    staging();
    COUNTS[STAGING_US].fetch_add(at.elapsed().as_micros() as u64, Relaxed);
    textures();
    let us = at.elapsed().as_micros() as u64;
    COUNTS[SWEEPS].fetch_add(1, Relaxed);
    COUNTS[SWEEP_US].fetch_add(us, Relaxed);
    COUNTS[LONGEST_US].fetch_max(us, Relaxed);
}

/// The frame line's, once a sweep ran since the last one.
pub(crate) fn line(frames: f64) {
    let [handed, sweeps, us, longest, staging] =
        [HANDED, SWEEPS, SWEEP_US, LONGEST_US, STAGING_US].map(|i| COUNTS[i].swap(0, Relaxed));
    if sweeps == 0 && handed == 0 {
        return;
    }
    let frames = frames.max(1.0);
    tracing::info!(
        "idle let go per frame (VICTORY_REAP_IDLE={}): {:.2} ms in {sweeps} sweeps' texture and staging passes \
         ({:.2} ms of it the staging pass; longest sweep {:.2} ms), {:.1} staging buffers and twins handed to the reaper",
        u8::from(on()),
        us as f64 / 1e3 / frames,
        staging as f64 / 1e3 / frames,
        longest as f64 / 1e3,
        handed as f64 / frames,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Notes the thread it is dropped on.
    struct Noted(Arc<Mutex<Option<std::thread::ThreadId>>>);

    impl Drop for Noted {
        fn drop(&mut self) {
            *self.0.lock().unwrap() = Some(std::thread::current().id());
        }
    }

    #[test]
    fn off_drops_here_at_once() {
        FORCED.with(|f| f.set(Some(false)));
        let seen = Arc::new(Mutex::new(None));
        hand(Noted(seen.clone()));
        assert_eq!(*seen.lock().unwrap(), Some(std::thread::current().id()));
        FORCED.with(|f| f.set(None));
    }

    /// On: never dropped on the thread that lets go (the reaper drops it, or
    /// `retire` keeps it until the submissions in the air of other tests end).
    #[test]
    fn on_never_drops_on_the_thread_that_lets_go() {
        FORCED.with(|f| f.set(Some(true)));
        let before = COUNTS[HANDED].load(Relaxed);
        let seen = Arc::new(Mutex::new(None));
        hand(Noted(seen.clone()));
        assert!(COUNTS[HANDED].load(Relaxed) > before);
        let until = Instant::now() + std::time::Duration::from_secs(5);
        while seen.lock().unwrap().is_none() && Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let dropped_on = *seen.lock().unwrap();
        if std::env::var_os("VICTORY_REAPER").map_or(true, |v| v != "0") {
            assert_ne!(dropped_on, Some(std::thread::current().id()));
        }
        FORCED.with(|f| f.set(None));
    }

    #[test]
    fn timed_sweeps_are_counted_with_their_longest() {
        let before = COUNTS[SWEEPS].load(Relaxed);
        timed(|| std::thread::sleep(std::time::Duration::from_millis(2)), || {});
        assert!(COUNTS[SWEEPS].load(Relaxed) > before);
        assert!(COUNTS[LONGEST_US].load(Relaxed) >= 2_000);
    }
}
