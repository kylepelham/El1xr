//! (lowmem #463) `VICTORY_PIPELINE_OOM_RETRY=1` (Live, off by default): a host pipeline the
//! driver refuses for want of memory (`E_OUTOFMEMORY`, 0x8007000E) is asked for again, on a
//! pipeline maker thread, after 1, 2 and 4 s; the refusal stands only if all of them fail.
//! Off, such a pipeline was given up for the run and its draws dropped for good.
//!
//! On a 32 GB PC a player saw 121 host pipelines (120 mesh) refused with 0x8007000E in the
//! first minute of the world, never retried (trustno1-coder/VIctory-NVIDIA issue #3761,
//! Smoodie7; concept only: the retry here is ours). The driver's compile needs memory for a
//! moment; seconds later the PC has it again.
//!
//! Only on the makers' own threads (`victory-pipelines-*`): a title thread that makes one
//! itself does not wait. Not a shader or pipeline key: the pipeline asked for is the same.
//! Line: `pipeline out of memory:` (at the first and then each power of two).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use victory_core::settings::Live;
use windows::Win32::Foundation::E_OUTOFMEMORY;

static ON: Live = Live::flag("VICTORY_PIPELINE_OOM_RETRY");

/// Waits before each retry.
const WAITS_MS: [u64; 3] = [1000, 2000, 4000];

/// Refused for memory; retries made; pipelines a retry made; refusals not retried (off, or
/// not a maker thread).
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn on_maker_thread() -> bool {
    std::thread::current()
        .name()
        .is_some_and(|n| n.starts_with("victory-pipelines-"))
}

/// `made`, or when it is a refusal for memory and retrying is on and allowed here, what
/// `again` gives after the waits; `sleep` waits (a test passes its own).
pub(crate) fn retried<T>(
    made: windows::core::Result<T>,
    allowed: bool,
    mut sleep: impl FnMut(Duration),
    mut again: impl FnMut() -> windows::core::Result<T>,
) -> windows::core::Result<T> {
    let Err(e) = &made else { return made };
    if e.code() != E_OUTOFMEMORY {
        return made;
    }
    COUNTS[0].fetch_add(1, Relaxed);
    if !allowed {
        COUNTS[3].fetch_add(1, Relaxed);
        say();
        return made;
    }
    let mut last = made;
    for ms in WAITS_MS {
        sleep(Duration::from_millis(ms));
        COUNTS[1].fetch_add(1, Relaxed);
        last = again();
        match &last {
            Ok(_) => {
                COUNTS[2].fetch_add(1, Relaxed);
                break;
            }
            Err(e) if e.code() == E_OUTOFMEMORY => continue,
            Err(_) => break,
        }
    }
    say();
    last
}

/// [`retried`] as the makers use it.
pub(crate) fn retry<T>(
    made: windows::core::Result<T>,
    again: impl FnMut() -> windows::core::Result<T>,
) -> windows::core::Result<T> {
    if made.is_ok() {
        return made;
    }
    let allowed = ON.get_bool() && on_maker_thread();
    retried(made, allowed, std::thread::sleep, again)
}

fn say() {
    let refused = COUNTS[0].load(Relaxed);
    if refused.is_power_of_two() {
        let free = crate::host::available_physical_ram().unwrap_or(0) >> 20;
        tracing::warn!(
            refused,
            retries = COUNTS[1].load(Relaxed),
            made_by_a_retry = COUNTS[2].load(Relaxed),
            not_retried = COUNTS[3].load(Relaxed),
            pc_free_mb = free,
            "pipeline out of memory: host pipelines the driver refused for memory (VICTORY_PIPELINE_OOM_RETRY)"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::Error;

    fn oom() -> Error {
        Error::from_hresult(E_OUTOFMEMORY)
    }

    #[test]
    fn a_refusal_for_memory_is_asked_again_until_made() {
        let mut waited = Vec::new();
        let mut asks = 0;
        let made = retried(
            Err(oom()),
            true,
            |d| waited.push(d.as_millis()),
            || {
                asks += 1;
                if asks < 2 { Err(oom()) } else { Ok(7) }
            },
        );
        assert_eq!(made.unwrap(), 7);
        assert_eq!(waited, [1000, 2000]);
    }

    #[test]
    fn other_refusals_and_disallowed_threads_are_not_retried() {
        let mut asks = 0;
        let other = retried::<u32>(
            Err(Error::from_hresult(
                windows::Win32::Foundation::E_INVALIDARG,
            )),
            true,
            |_| {},
            || {
                asks += 1;
                Ok(1)
            },
        );
        assert!(other.is_err());
        let not_here = retried::<u32>(
            Err(oom()),
            false,
            |_| {},
            || {
                asks += 1;
                Ok(1)
            },
        );
        assert!(not_here.is_err());
        assert_eq!(asks, 0);
    }

    #[test]
    fn it_gives_up_after_three_waits() {
        let mut asks = 0;
        let made = retried::<u32>(
            Err(oom()),
            true,
            |_| {},
            || {
                asks += 1;
                Err(oom())
            },
        );
        assert!(made.is_err());
        assert_eq!(asks, 3);
    }

    #[test]
    fn the_switch_is_live_and_defaults_off() {
        victory_core::settings::check_live(
            "VICTORY_PIPELINE_OOM_RETRY",
            "1",
            || ON.get_bool(),
            false,
            true,
        );
    }
}
