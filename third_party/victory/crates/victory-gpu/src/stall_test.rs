//! (lowmem #463) `VICTORY_STALL_TEST_S=N` (Live; 0, the default: off): the
//! title's next present waits N seconds, once per value set. A test of what
//! a long stall does (a paging PC, a first start making pipelines): the
//! title's own watchdog ends the run after 30 s without a frame
//! (`victory_loader::no_watchdog`, `VICTORY_WATCHDOG_S`). Setting it to 0 and
//! back stalls again. Line: `stall test: the title's present waits`.

use std::sync::atomic::{AtomicU64, Ordering};

static SECONDS: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_STALL_TEST_S", |v| {
        v.and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0)
            .min(600)
    });

/// The value the last stall was made for (0: none since it was off).
static DONE: AtomicU64 = AtomicU64::new(0);

/// Seconds to stall now for the asked `seconds`, given the last value
/// stalled for in `done`: each value set stalls once.
fn due(seconds: u64, done: &AtomicU64) -> u64 {
    if done.swap(seconds, Ordering::Relaxed) == seconds {
        0
    } else {
        seconds
    }
}

/// Called at each of the title's presents.
pub(crate) fn at_present() {
    let seconds = due(SECONDS.get(), &DONE);
    if seconds == 0 {
        return;
    }
    tracing::warn!(
        seconds,
        "stall test: the title's present waits (VICTORY_STALL_TEST_S)"
    );
    std::thread::sleep(std::time::Duration::from_secs(seconds));
    tracing::warn!(seconds, "stall test: the title's present goes on");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_value_set_stalls_once() {
        let done = AtomicU64::new(0);
        assert_eq!(due(0, &done), 0);
        assert_eq!(due(40, &done), 40);
        assert_eq!(due(40, &done), 0);
        assert_eq!(due(0, &done), 0);
        assert_eq!(due(40, &done), 40, "off and on again: once more");
    }

    #[test]
    fn the_switch_is_live_and_defaults_off() {
        victory_core::settings::check_live("VICTORY_STALL_TEST_S", "35", || SECONDS.get(), 0, 35);
    }
}
