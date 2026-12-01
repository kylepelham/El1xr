//! (upscale60) `VICTORY_DLSS_EARLY=1`: NGX started on a thread of its own
//! when the title makes its FidelityFX context, not at the first upscale.
//!
//! Without it, the first DLSS upscale starts NGX (`NVSDK_NGX_D3D12_Init`
//! with the project id, which loads and checks `nvngx_dlss.dll`) inside the
//! title's list on its recording thread, holding the frame: 4.1 s measured
//! at world entry (texflicker hf/A_off: `using the driver store's
//! nvngx_dlss.dll` at 10.58 s, `DLSS: started` at 14.68 s, the feature at
//! 14.90 s, world frame 476 took 5729 ms).
//!
//! With it, [`start`] (from `ffxCreateContext`, while the title loads) runs
//! that start on its own thread. An upscale recorded while it is still
//! running is a stretch (the caller's fallback, said once) instead of a
//! wait; afterwards DLSS's lock is taken as before. The feature itself is
//! still made at the first DLSS upscale (about 0.2 s): it is recorded into
//! the title's list and its size is the colour texture's. Only when the
//! start-up environment asks for DLSS (`VICTORY_UPSCALE=dlss`): a live switch
//! to DLSS starts it as before. Read once (restart).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock, TryLockError};

const SWITCH: &str = "VICTORY_DLSS_EARLY";

/// Whether the switch and the start-up upscaler ask for an early start.
pub(crate) fn wanted(switch: Option<&str>, upscale: Option<&str>) -> bool {
    switch.map(str::trim) == Some("1")
        && upscale.is_some_and(|u| u.trim().eq_ignore_ascii_case("dlss"))
}

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        wanted(
            std::env::var(SWITCH).ok().as_deref(),
            std::env::var("VICTORY_UPSCALE").ok().as_deref(),
        )
    })
}

static ASKED: AtomicBool = AtomicBool::new(false);
/// Set from before the start thread runs until it has finished.
static STARTING: AtomicBool = AtomicBool::new(false);
static STRETCHED: AtomicU64 = AtomicU64::new(0);

/// Starts NGX on its own thread, once, if the switch asks for it.
pub(crate) fn start() {
    if !on() || ASKED.swap(true, Relaxed) {
        return;
    }
    STARTING.store(true, Relaxed);
    let spawned = std::thread::Builder::new().name("victory-dlss-start".into()).spawn(|| {
        let began = std::time::Instant::now();
        let started = crate::host::host().map(|host| crate::dlss::start(&host.device));
        STARTING.store(false, Relaxed);
        tracing::info!(
            ms = format_args!("{:.0}", began.elapsed().as_secs_f64() * 1000.0),
            started = ?started,
            stretched = STRETCHED.load(Relaxed),
            "DLSS: NGX started early on its own thread ({SWITCH}=1); upscales stretched meanwhile counted"
        );
    });
    if spawned.is_err() {
        STARTING.store(false, Relaxed);
    }
}

/// DLSS's lock for an upscale: as before, except that while the early start
/// runs it is not waited for (`None`: this upscale is a stretch).
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    if STARTING.load(Relaxed) {
        match mutex.try_lock() {
            Ok(g) => return Some(g),
            Err(TryLockError::Poisoned(e)) => return Some(e.into_inner()),
            Err(TryLockError::WouldBlock) => {
                if STRETCHED.fetch_add(1, Relaxed) == 0 {
                    tracing::info!(
                        "DLSS: still starting on its own thread ({SWITCH}=1); upscales are stretched until it is ready"
                    );
                }
                return None;
            }
        }
    }
    Some(mutex.lock().unwrap_or_else(|e| e.into_inner()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_with_the_switch_and_dlss_at_start() {
        assert!(wanted(Some("1"), Some("dlss")));
        assert!(wanted(Some(" 1 "), Some("DLSS")));
        assert!(!wanted(None, Some("dlss")));
        assert!(!wanted(Some("0"), Some("dlss")));
        assert!(!wanted(Some("1"), Some("stretch")));
        assert!(!wanted(Some("1"), None));
    }

    #[test]
    fn a_busy_lock_is_not_waited_for_while_starting() {
        let m = Mutex::new(0);
        STARTING.store(true, Relaxed);
        let held = m.lock().unwrap();
        assert!(lock(&m).is_none());
        drop(held);
        assert!(lock(&m).is_some());
        STARTING.store(false, Relaxed);
        // Afterwards the lock is waited for as before.
        let m = std::sync::Arc::new(Mutex::new(0));
        let held = m.lock().unwrap();
        let m2 = m.clone();
        let t = std::thread::spawn(move || *lock(&m2).unwrap() + 1);
        std::thread::sleep(std::time::Duration::from_millis(50));
        drop(held);
        assert_eq!(t.join().unwrap(), 1);
    }
}
