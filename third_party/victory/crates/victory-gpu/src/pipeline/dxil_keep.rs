//! (El1xr) `VICTORY_DXIL_KEEP_S=<s>` (live, off by default; job `memcut`, #190): a bounce guard for
//! `VICTORY_DROP_DXIL` / `VICTORY_DROP_DXIL_AHEAD`. Without it a shader's host DXIL is let go right
//! after each pipeline made from it, after translate-ahead, and by the sweep on every commit tick,
//! whatever its age or the memory left; the next pipeline that uses the shader (another vertex/pixel
//! pairing or graphics state) reads it back from the disk shader cache. With it, DXIL a pipeline
//! used within the last `s` seconds is kept; the sweep lets it go once it has been unused that long.
//! DXIL translated ahead and never used yet still goes at once, so the low-memory path keeps most
//! of its saving.
//!
//! Always on: how long read-backs took and how many came within [`BOUNCE_MS`] of their drop
//! (the `ram line (shaders)` line).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use victory_core::settings::Live;

/// A read-back this soon after its drop counts as a bounce.
pub(crate) const BOUNCE_MS: u64 = 60_000;

static KEEP: Live = Live::new("VICTORY_DXIL_KEEP_S", secs_bits);

fn secs_bits(value: Option<&str>) -> u64 {
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

/// `VICTORY_DXIL_KEEP_S` in ms (0: off).
fn keep_ms() -> u64 {
    KEEP.get().saturating_mul(1000)
}

/// Whether the switch is on: the sweep then lets kept DXIL go even with
/// `VICTORY_DROP_DXIL_AHEAD` off.
pub(crate) fn on() -> bool {
    keep_ms() > 0
}

/// Read-back time (ns), read-backs within [`BOUNCE_MS`] of their drop, drops the guard refused.
pub(crate) static COUNTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Milliseconds since the first call, plus one (0 stands for never).
fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// When a translation's DXIL was last used by a pipeline and last let go (ms, 0: never).
#[derive(Default)]
pub(crate) struct Stamp {
    used: AtomicU64,
    dropped: AtomicU64,
}

impl Stamp {
    /// The DXIL was handed to a pipeline.
    pub(crate) fn used(&self) {
        self.used.store(now_ms(), Relaxed);
    }

    /// The DXIL was read back from the disk cache, taking `since`'s elapsed time.
    pub(crate) fn read_back(&self, since: Instant) {
        COUNTS[0].fetch_add(since.elapsed().as_nanos() as u64, Relaxed);
        if self.bounce_at(now_ms()) {
            COUNTS[1].fetch_add(1, Relaxed);
        }
    }

    fn bounce_at(&self, now: u64) -> bool {
        let dropped = self.dropped.load(Relaxed);
        dropped != 0 && now.saturating_sub(dropped) <= BOUNCE_MS
    }

    /// Whether the DXIL may go now; stamps the drop when it may.
    pub(crate) fn may_drop(&self) -> bool {
        self.may_drop_at(keep_ms(), now_ms())
    }

    fn may_drop_at(&self, keep_ms: u64, now: u64) -> bool {
        let used = self.used.load(Relaxed);
        if keep_ms > 0 && used != 0 && now.saturating_sub(used) < keep_ms {
            COUNTS[2].fetch_add(1, Relaxed);
            return false;
        }
        self.dropped.store(now, Relaxed);
        true
    }
}

/// For the ram line: read-back ms, bounces, drops kept back, and the switch (s).
pub(crate) fn line() -> [u64; 4] {
    [
        COUNTS[0].load(Relaxed) / 1_000_000,
        COUNTS[1].load(Relaxed),
        COUNTS[2].load(Relaxed),
        KEEP.get(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_live_and_off_by_default() {
        victory_core::settings::check_live("VICTORY_DXIL_KEEP_S", "120", keep_ms, 0, 120_000);
    }

    /// Off: every drop goes. On: DXIL used within the window stays, older or never-used DXIL goes.
    #[test]
    fn it_keeps_only_dxil_used_lately() {
        let s = Stamp::default();
        assert!(s.may_drop_at(0, 10), "off: goes");
        assert!(
            s.may_drop_at(5_000, 10),
            "never used (translated ahead): goes"
        );
        s.used.store(1_000, Relaxed);
        assert!(!s.may_drop_at(5_000, 3_000), "used 2 s ago: kept");
        assert!(s.may_drop_at(5_000, 6_000), "used 5 s ago: goes");
        assert_eq!(s.dropped.load(Relaxed), 6_000);
        assert!(s.may_drop_at(0, 3_000), "off again: goes");
    }

    #[test]
    fn a_read_back_soon_after_its_drop_is_a_bounce() {
        let s = Stamp::default();
        assert!(!s.bounce_at(1_000), "never dropped: no bounce");
        assert!(s.may_drop_at(0, 1_000));
        assert!(s.bounce_at(1_000 + BOUNCE_MS), "within a minute: a bounce");
        assert!(!s.bounce_at(1_001 + BOUNCE_MS), "later: not a bounce");
    }
}
