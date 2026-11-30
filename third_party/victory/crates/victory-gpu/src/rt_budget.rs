//! (El1xr, rtbudget #460) `VICTORY_RT_BUDGET_GUARD=1|2`: the card's side of
//! `victory_core::settings::rt_budget`.
//!
//! - [`card_budget_mb`]: the budget of the card's own memory the system
//!   gives this process, read before the device is made (adapter 0, the one
//!   `D3D12CreateDevice(None)` takes), under `VICTORY_VRAM_CAP_MB`, for the
//!   start's fit decision.
//! - [`note_snapshots`]: while running with ray tracing on, the bytes the
//!   CPU snapshots of shader-written ranges a second (`shadow::take_snapshots`).
//!   When the builder's windows get CPU sides they run to gigabytes a second
//!   (#396 r6: 12.6 GB a frame at 0.6 fps); for [`STORM_SECONDS`] seconds in
//!   a row over [`STORM_MB_PER_S`] the guard warns once, and at level 2 also
//!   turns the structure builder off for the rest of the run
//!   (`pipeline::builder_off`, as when one of its dispatches cannot be
//!   bound). The translated reflection traces then walk the last structures
//!   built, so level 2 is a trial, not the default. Every ten seconds of
//!   snapshots the rate is logged (`rt budget: snapshots`).

use std::sync::Mutex;
use std::sync::OnceLock;

use victory_core::settings::{ray_tracing, rt_budget};

/// The card's memory budget for this process in MB, under
/// `VICTORY_VRAM_CAP_MB`; `None` when DXGI does not say.
#[cfg(windows)]
pub fn card_budget_mb() -> Option<u64> {
    use windows::Win32::Graphics::Dxgi::*;
    use windows::core::Interface;
    // SAFETY: plain DXGI queries that fill our structure.
    let budget = unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
        let adapter: IDXGIAdapter3 = factory.EnumAdapters1(0).ok()?.cast().ok()?;
        let mut own = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        adapter
            .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut own)
            .ok()?;
        own.Budget
    };
    let cap = crate::vram_cap::parse(std::env::var("VICTORY_VRAM_CAP_MB").ok().as_deref());
    Some(crate::vram_cap::capped_by(budget, cap) >> 20)
}

#[cfg(not(windows))]
pub fn card_budget_mb() -> Option<u64> {
    None
}

/// Snapshot bytes a second that count as a storm, in MB.
const STORM_MB_PER_S: u64 = 2048;

/// Seconds in a row over [`STORM_MB_PER_S`] before the guard acts.
const STORM_SECONDS: u32 = 5;

/// Seconds between the rate lines.
const REPORT_SECONDS: u64 = 10;

/// The snapshot rate, a second at a time.
#[derive(Debug, Default)]
struct Storm {
    /// The open second's start (ms) and bytes.
    start_ms: u64,
    bytes: u64,
    /// Seconds in a row over the line.
    hot: u32,
    tripped: bool,
    /// The open report's start (ms) and bytes.
    report_ms: u64,
    report_bytes: u64,
}

/// What a call of [`Storm::add`] found.
#[derive(Debug, Default, PartialEq)]
struct Step {
    /// The storm reached [`STORM_SECONDS`]: once a run.
    trip: Option<u64>,
    /// A report closed: its MB a second and seconds.
    report: Option<(u64, u64)>,
}

impl Storm {
    /// `bytes` snapshotted at `now_ms`.
    fn add(&mut self, now_ms: u64, bytes: u64) -> Step {
        let mut step = Step::default();
        if self.start_ms == 0 && self.report_ms == 0 {
            self.start_ms = now_ms.max(1);
            self.report_ms = now_ms.max(1);
        }
        self.bytes += bytes;
        self.report_bytes += bytes;
        let open = now_ms.saturating_sub(self.start_ms);
        if open >= 1000 {
            let mb_per_s = (self.bytes >> 20) * 1000 / open;
            self.hot = if mb_per_s >= STORM_MB_PER_S {
                self.hot + 1
            } else {
                0
            };
            if self.hot >= STORM_SECONDS && !self.tripped {
                self.tripped = true;
                step.trip = Some(mb_per_s);
            }
            self.start_ms = now_ms.max(1);
            self.bytes = 0;
        }
        let report = now_ms.saturating_sub(self.report_ms);
        if report >= REPORT_SECONDS * 1000 {
            step.report = Some(((self.report_bytes >> 20) * 1000 / report, report / 1000));
            self.report_ms = now_ms.max(1);
            self.report_bytes = 0;
        }
        step
    }
}

/// The guard's level while console ray tracing runs; 0 otherwise.
fn armed() -> u8 {
    static LEVEL: OnceLock<u8> = OnceLock::new();
    *LEVEL.get_or_init(|| {
        if ray_tracing::on() {
            rt_budget::guard_level()
        } else {
            0
        }
    })
}

static STORM: Mutex<Storm> = Mutex::new(Storm {
    start_ms: 0,
    bytes: 0,
    hot: 0,
    tripped: false,
    report_ms: 0,
    report_bytes: 0,
});

/// `bytes` of shader-written ranges were just snapshotted on the CPU.
pub(crate) fn note_snapshots(bytes: u64) {
    let level = armed();
    if level == 0 || bytes == 0 {
        return;
    }
    let now_ms = victory_core::settings::started().elapsed().as_millis() as u64;
    let step = STORM
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .add(now_ms, bytes);
    if let Some((mb_per_s, seconds)) = step.report {
        tracing::info!(
            "rt budget: snapshots {mb_per_s} MB/s over the last {seconds} s (a storm: {STORM_MB_PER_S} MB/s for {STORM_SECONDS} s; VICTORY_RT_BUDGET_GUARD={level})"
        );
    }
    if let Some(mb_per_s) = step.trip {
        tracing::warn!(
            "rt budget: WARNING the structure builder's windows are snapshotted on the CPU, {mb_per_s} MB/s for {STORM_SECONDS} s: \
             the card has no room left for them, ray tracing will run at a few fps and may show white patches; \
             set Ray tracing off (VICTORY_RAY_TRACING=off){}",
            if level >= 2 {
                "; the structure builder is turned off now (VICTORY_RT_BUDGET_GUARD=2)"
            } else {
                ""
            }
        );
        #[cfg(windows)]
        if level >= 2 {
            crate::pipeline::builder_off(
                "its windows are snapshotted on the CPU (VICTORY_RT_BUDGET_GUARD=2)",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{STORM_SECONDS, Step, Storm};

    const GB: u64 = 1 << 30;

    /// On the PC: the budget the start's fit decision reads
    /// (`cargo test -p victory-gpu rt_budget_reads -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn rt_budget_reads_the_cards_budget() {
        let mb = super::card_budget_mb();
        println!("card budget {mb:?} MB");
        assert!(mb.is_some_and(|mb| mb > 1024));
    }

    #[test]
    fn a_storm_trips_once_after_five_hot_seconds() {
        let mut s = Storm::default();
        let mut trips = 0;
        // 3 GB a second, in four pieces a second, for 12 s.
        for i in 1..=48u64 {
            let step = s.add(1000 + i * 250, 3 * GB / 4);
            if step.trip.is_some() {
                trips += 1;
                assert!(i / 4 >= u64::from(STORM_SECONDS), "tripped at {i}");
            }
        }
        assert_eq!(trips, 1);
    }

    #[test]
    fn a_cool_second_starts_the_count_again() {
        let mut s = Storm::default();
        let mut at = 1000;
        for second in 0..20 {
            // Four hot seconds, then one at 100 MB.
            let bytes = if second % 5 == 4 { 100 << 20 } else { 3 * GB };
            at += 1000;
            assert_eq!(s.add(at, bytes).trip, None, "second {second}");
        }
    }

    #[test]
    fn reports_every_ten_seconds() {
        let mut s = Storm::default();
        assert_eq!(s.add(1000, 0), Step::default());
        let mut reports = Vec::new();
        for i in 1..=25u64 {
            if let Some(r) = s.add(1000 + i * 1000, 512 << 20).report {
                reports.push(r);
            }
        }
        assert_eq!(reports, [(512, 10), (512, 10)]);
    }
}
