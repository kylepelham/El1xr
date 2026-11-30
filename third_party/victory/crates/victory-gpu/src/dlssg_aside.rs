//! `VICTORY_REFLEX_ASIDE=1` (live, off by default): `slReflexSleep` for the
//! next frame on a thread of its own instead of the presenting thread. The
//! presenting thread also prepares and submits the title's work, so Reflex's
//! sleep there (4-22 ms a frame) held every submission back; nothing waits
//! for this thread. While it is still asleep for an earlier frame, the
//! frame's call is left out (counted). Ported from trustno1-coder/VIctory-NVIDIA
//! PR #3411 (dragoso, GPL-3.0-or-later): median frame 46.8 -> 42.2 ms on an
//! RTX 5060 Ti.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Instant;

use crate::streamline as sl;

pub(crate) fn on() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_REFLEX_ASIDE");
    ON.get_bool()
}

/// The call the thread is to make (`slReflexSleep` and the token, as an
/// address), whether it is in one, and whether it was started.
struct Aside {
    call: Option<(sl::ReflexSleep, usize)>,
    asleep: bool,
    started: bool,
}

static ASIDE: Mutex<Aside> = Mutex::new(Aside {
    call: None,
    asleep: false,
    started: false,
});
static WAKE: Condvar = Condvar::new();
/// Calls left out (the thread still asleep for a frame before), and the
/// time spent asleep in microseconds, since the last [`take_counts`].
static SKIPPED: AtomicU64 = AtomicU64::new(0);
static SLEPT_US: AtomicU64 = AtomicU64::new(0);
static CALLS: AtomicU64 = AtomicU64::new(0);

/// What [`hand`] does with a frame's call given the thread's state.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Hand {
    /// Handed to the thread.
    Queued,
    /// Left out: the thread is still in (or has not taken) an earlier call.
    Skipped,
}

pub(crate) fn decide(asleep: bool, pending: bool) -> Hand {
    if asleep || pending {
        Hand::Skipped
    } else {
        Hand::Queued
    }
}

fn run() {
    loop {
        let (sleep, token) = {
            let mut a = ASIDE.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(call) = a.call.take() {
                    a.asleep = true;
                    break call;
                }
                a = WAKE.wait(a).unwrap_or_else(|e| e.into_inner());
            }
        };
        let began = Instant::now();
        // SAFETY: Streamline's sleep with a token it gave; the token stays
        // valid (Streamline keeps a ring of them) for the frames ahead.
        let _ = unsafe { sleep(token as sl::FrameToken) };
        SLEPT_US.fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
        CALLS.fetch_add(1, Ordering::Relaxed);
        ASIDE.lock().unwrap_or_else(|e| e.into_inner()).asleep = false;
    }
}

/// Hands `sleep(token)` to the thread; false when the thread could not be
/// started (the caller then sleeps itself).
pub(crate) fn hand(sleep: sl::ReflexSleep, token: sl::FrameToken) -> bool {
    let mut a = ASIDE.lock().unwrap_or_else(|e| e.into_inner());
    if decide(a.asleep, a.call.is_some()) == Hand::Skipped {
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        return true;
    }
    if !a.started {
        if std::thread::Builder::new()
            .name("victory-reflex".into())
            .spawn(run)
            .is_err()
        {
            return false;
        }
        a.started = true;
        tracing::info!(
            "DLSS-G: slReflexSleep runs on a thread of its own (VICTORY_REFLEX_ASIDE=1)"
        );
    }
    a.call = Some((sleep, token as usize));
    WAKE.notify_one();
    true
}

/// (calls made, calls left out, ms asleep) since the last call.
pub(crate) fn take_counts() -> (u64, u64, f64) {
    (
        CALLS.swap(0, Ordering::Relaxed),
        SKIPPED.swap(0, Ordering::Relaxed),
        SLEPT_US.swap(0, Ordering::Relaxed) as f64 / 1000.0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_is_left_out_while_the_thread_is_busy() {
        assert_eq!(decide(false, false), Hand::Queued);
        assert_eq!(decide(true, false), Hand::Skipped);
        assert_eq!(decide(false, true), Hand::Skipped);
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_REFLEX_ASIDE", "1", on, false, true);
    }
}
