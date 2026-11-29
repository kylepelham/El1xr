//! (El1xr, #427) `VICTORY_PRESENT_PACE=<n>|auto` (Live; default 0, off): every frame of the
//! world is shown for the same number of display refreshes. The idea is trustno1-coder/
//! VIctory-NVIDIA PR #2201 (Anorak-314); written again here for our present path
//! (`crate::pacing`).
//!
//! Why: frames leave the card at uneven times (PR #2201 on an RTX 5090 at 3840x2160: every
//! 24.3 / 28.2 / 34.8 ms at p5 / median / p95), and a display without variable refresh shows
//! each for however many refreshes that happens to take (5 to 9 at 240 Hz), which reads as
//! judder even at a good mean rate.
//!
//! How: the present waits on the display's vertical blanks (`IDXGIOutput::WaitForVBlank`) until
//! the refresh `n` after the one the last paced present went out after, then presents without
//! tearing. A frame that is ready more than half a refresh after its refresh goes at once and
//! the count starts again from it. `auto` starts at the title's frame interval in refreshes
//! (`crate::frame::interval`: 33.3 ms is 2 at 60 Hz, 4 at 120 Hz, 8 at 240 Hz; the trainer's
//! frame-rate cap moves it and `auto` follows) and adapts ([`Auto`]): one refresh more when over
//! a quarter of the frames are late, and now and then one fewer (never below the title's own
//! interval, which its frame clock keeps anyway), kept when no more than a sixth are late.
//!
//! With the other present switches (`crate::pacing`):
//! - while a frame is paced, `VICTORY_PRESENT_CAP` and `VICTORY_PRESENT_SMOOTH` do not hold it
//!   (the refresh grid is the hold), the sync interval is 0 and the present cannot tear.
//! - menus and loading screens (fewer than [`SCENE_DRAWS`] draws since the last present) are not
//!   paced: the other switches apply to them as before.
//! - DLSS and FSR frame generation pace their own presents (and `VICTORY_FG_REFLEX_PACE` paces
//!   through Reflex): no pace while either is active.
//! - `VICTORY_PRESENT_BESIDE=1`: the waits run on `victory-present` and the submitting thread
//!   prepares the next frame meanwhile; without it they hold the submitting thread, as the
//!   smoothing hold does.
//! - `VICTORY_PACE` (`frame.rs`) is the title's frame clock, another thing: it says when frames
//!   start; this says when they are shown.
//!
//! Unlike PR #2201 the present does not first wait for the card to have drawn the frame (that
//! needs a present queue of the swap chain's own): the flip goes out at the first refresh after
//! the card has drawn it, so a card tail longer than the slack shows the frame a refresh later.
//!
//! Line with each `frame pacing:` line while on: `present pace (VICTORY_PRESENT_PACE=...)`.
//! Not in any shader or pipeline key.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Dxgi::{IDXGIOutput, IDXGISwapChain3};
use windows::core::Interface;

/// The most refreshes a frame may be shown for (30 fps at 360 Hz).
pub(crate) const MOST: u32 = 12;
/// `auto` in [`PACE`].
const AUTO: u64 = u64::MAX;
/// Fewer draws than this since the last present: a menu or a loading screen, not paced.
pub(crate) const SCENE_DRAWS: u64 = 200;
/// Blanks timed to learn the refresh period.
const PERIOD_SAMPLES: usize = 6;
/// Gaps between blanks shorter than this are a wait that returned at once, not a refresh.
const SHORTEST_GAP: Duration = Duration::from_micros(500);
/// How long the grid's phase is trusted after the last blank waited for (the period measured
/// is a few microseconds off, which adds up).
const PHASE_KEPT: Duration = Duration::from_secs(1);

/// `auto`: frames between looks; a try of one refresh fewer is judged early after
/// [`EARLY_LOOK`] frames.
const LOOK: u32 = 192;
const EARLY_LOOK: u32 = 48;
/// Frames after a change before one refresh fewer may be tried, and the longest wait after
/// tries that did not hold.
const TRY_AGAIN: u32 = 384;
const BACKOFF_START: u32 = 2048;
const BACKOFF_MOST: u32 = 16384;
/// Frames before the first try.
const FIRST_TRY: u32 = 1024;

static PACE: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_PRESENT_PACE", parse);

fn parse(v: Option<&str>) -> u64 {
    match v.map(str::trim) {
        Some("auto") => AUTO,
        Some(n) => n
            .parse::<u32>()
            .ok()
            .filter(|n| (1..=MOST).contains(n))
            .map_or(0, u64::from),
        None => 0,
    }
}

/// The refreshes nearest `interval` (at least 1, at most [`MOST`]).
pub(crate) fn refreshes_for(interval: Duration, period: Duration) -> u32 {
    if period.is_zero() {
        return 1;
    }
    (interval.as_secs_f64() / period.as_secs_f64())
        .round()
        .clamp(1.0, f64::from(MOST)) as u32
}

/// One refresh: the shortest gap between blanks that is not a wait that returned at once.
pub(crate) fn shortest_period(blanks: &[Instant]) -> Option<Duration> {
    blanks
        .windows(2)
        .map(|w| w[1].saturating_duration_since(w[0]))
        .filter(|gap| *gap > SHORTEST_GAP)
        .min()
}

/// Where frames go on the refresh grid (no display: the tests drive it).
///
/// A present is made right after a blank and its frame is on the screen from the next one; the
/// frame after it is due after the blank `refreshes` later, so each is on the screen for
/// `refreshes` refreshes.
#[derive(Debug)]
pub(crate) struct Grid {
    pub(crate) period: Duration,
    pub(crate) refreshes: u32,
    /// The blank the last paced present went out after.
    shown: Option<Instant>,
    /// The last blank a wait returned at: the grid's phase.
    blank: Option<Instant>,
}

impl Grid {
    pub(crate) fn new(period: Duration, refreshes: u32, blank: Option<Instant>) -> Grid {
        Grid {
            period,
            refreshes,
            shown: None,
            blank,
        }
    }

    /// The blank the next frame is due after, once a paced frame was shown.
    pub(crate) fn due(&self) -> Option<Instant> {
        self.shown.map(|shown| shown + self.period * self.refreshes)
    }

    /// Whether at `now` the present still waits for a blank (a quarter of a refresh of slack
    /// for blanks that return a little before the grid says).
    pub(crate) fn waits(&self, now: Instant) -> bool {
        self.due().is_some_and(|due| now + self.period / 4 < due)
    }

    /// Whether a frame ready at `ready` misses the refresh after its due blank.
    pub(crate) fn late(&self, ready: Instant) -> bool {
        self.due().is_some_and(|due| ready > due + self.period * 3 / 4)
    }

    /// The last blank at or before `at` on the grid, when its phase is known and recent.
    pub(crate) fn blank_before(&self, at: Instant) -> Instant {
        match self.blank {
            Some(blank) if at >= blank && at - blank < PHASE_KEPT && !self.period.is_zero() => {
                let k = (at - blank).as_nanos() / self.period.as_nanos();
                blank + self.period * k as u32
            }
            _ => at,
        }
    }

    /// The paced present went out at `at`, right after a blank when `waited`.
    pub(crate) fn shown(&mut self, at: Instant, waited: bool) {
        if waited {
            self.blank = Some(at);
        }
        self.shown = Some(self.blank_before(at));
    }

    /// The present returned at `now`: one the driver held past a refresh moves the count on.
    pub(crate) fn returned(&mut self, now: Instant) {
        if let Some(shown) = self.shown
            && now > shown + self.period
        {
            self.shown = Some(self.blank_before(now));
        }
    }

    /// A frame not paced (menu, loading): the next paced one goes at once.
    pub(crate) fn unpaced(&mut self) {
        self.shown = None;
    }
}

/// `auto`: frames and late ones since the last look, and when one refresh fewer may be tried.
#[derive(Debug)]
pub(crate) struct Auto {
    frames: u32,
    late: u32,
    hold: u32,
    backoff: u32,
    trying: bool,
}

impl Default for Auto {
    fn default() -> Auto {
        Auto {
            frames: 0,
            late: 0,
            hold: FIRST_TRY,
            backoff: BACKOFF_START,
            trying: false,
        }
    }
}

impl Auto {
    /// One paced frame at `refreshes`, `late` or not; the refreshes for the next. Never below
    /// `floor` (the title's own interval) when it tries fewer.
    pub(crate) fn frame(&mut self, refreshes: u32, late: bool, floor: u32) -> u32 {
        self.frames += 1;
        self.late += u32::from(late);
        self.hold = self.hold.saturating_sub(1);
        let (frames, late) = (self.frames, self.late);
        if self.trying && frames >= EARLY_LOOK && late * 3 > frames {
            return self.back(refreshes);
        }
        if frames < LOOK {
            return refreshes;
        }
        (self.frames, self.late) = (0, 0);
        if self.trying {
            if late * 6 > frames {
                return self.back(refreshes);
            }
            // It holds: the next try soon.
            self.trying = false;
            (self.backoff, self.hold) = (BACKOFF_START, TRY_AGAIN);
            return refreshes;
        }
        if late * 4 > frames && refreshes < MOST {
            (self.backoff, self.hold) = (BACKOFF_START, TRY_AGAIN);
            return refreshes + 1;
        }
        if self.hold == 0 && refreshes > floor.max(1) {
            self.trying = true;
            return refreshes - 1;
        }
        refreshes
    }

    /// One refresh fewer did not hold: back, and twice as long until the next try.
    fn back(&mut self, refreshes: u32) -> u32 {
        (self.frames, self.late, self.trying) = (0, 0, false);
        self.backoff = (self.backoff * 2).min(BACKOFF_MOST);
        self.hold = self.backoff;
        (refreshes + 1).min(MOST)
    }
}

/// The display the swap chain is on.
struct Output(IDXGIOutput);
// SAFETY: used by the one thread that presents at a time (`crate::pacing` holds its window lock
// across the present, and `crate::present_beside` runs one present at a time).
unsafe impl Send for Output {}

struct State {
    chain: usize,
    output: Option<Output>,
    asked: u64,
    /// The title's interval `auto` started from.
    interval: Option<Duration>,
    grid: Grid,
    auto: Auto,
    drawn: u64,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Since the last line: paced frames, late ones, frames not paced, blanks waited.
static STATS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Asks the display for one refresh, and the last blank.
fn measure(output: &IDXGIOutput) -> Option<(Duration, Instant)> {
    let mut blanks = Vec::with_capacity(PERIOD_SAMPLES);
    for _ in 0..PERIOD_SAMPLES {
        // SAFETY: a wait on a live output.
        unsafe { output.WaitForVBlank() }.ok()?;
        blanks.push(Instant::now());
    }
    Some((shortest_period(&blanks)?, *blanks.last()?))
}

/// The refreshes to start at for `asked`.
fn start_refreshes(asked: u64, interval: Option<Duration>, period: Duration) -> u32 {
    if asked == AUTO {
        refreshes_for(interval.unwrap_or(Duration::from_micros(33_333)), period)
    } else {
        asked as u32
    }
}

/// Before a present: when this frame is paced, waits for its refresh. Whether it is paced (the
/// present is then made at sync interval 0, without tearing, and with no other hold).
pub(crate) fn hold(chain: &IDXGISwapChain3) -> bool {
    let asked = PACE.get();
    if asked == 0 || crate::framegen::active() || crate::dlssg::active() {
        return false;
    }
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let key = chain.as_raw() as usize;
    if guard.as_ref().is_none_or(|s| s.chain != key) {
        // SAFETY: a plain query of the swap chain this thread presents now.
        let output = unsafe { chain.GetContainingOutput() }.ok();
        let measured = output.as_ref().and_then(measure);
        let period = measured.map(|(period, _)| period);
        let interval = crate::frame::interval();
        let refreshes = period.map_or(1, |p| start_refreshes(asked, interval, p));
        match period {
            Some(period) => tracing::info!(
                refreshes,
                refresh_us = period.as_micros() as u64,
                auto = asked == AUTO,
                "frames are paced: each is shown for that many refreshes (VICTORY_PRESENT_PACE)"
            ),
            None => tracing::warn!(
                "no refresh to pace by (no output or its blanks could not be waited for): presents are not paced (VICTORY_PRESENT_PACE)"
            ),
        }
        *guard = Some(State {
            chain: key,
            output: period.and(output).map(Output),
            asked,
            interval,
            grid: Grid::new(period.unwrap_or_default(), refreshes, measured.map(|(_, blank)| blank)),
            auto: Auto::default(),
            drawn: crate::draw::drawn(),
        });
    }
    let Some(s) = guard.as_mut() else {
        return false;
    };
    let Some(output) = s.output.as_ref().map(|o| o.0.clone()) else {
        return false;
    };
    // A change of the switch, or of the title's interval under `auto`: start again from it.
    let interval = crate::frame::interval();
    if s.asked != asked || (asked == AUTO && s.interval != interval) {
        (s.asked, s.interval) = (asked, interval);
        s.grid.refreshes = start_refreshes(asked, interval, s.grid.period);
        s.grid.unpaced();
        s.auto = Auto::default();
        tracing::info!(
            refreshes = s.grid.refreshes,
            auto = asked == AUTO,
            "the pace changed (VICTORY_PRESENT_PACE)"
        );
    }
    let drawn = crate::draw::drawn();
    let scene = drawn.saturating_sub(std::mem::replace(&mut s.drawn, drawn)) >= SCENE_DRAWS;
    if !scene {
        s.grid.unpaced();
        STATS[2].fetch_add(1, Relaxed);
        return false;
    }
    let ready = Instant::now();
    let late = s.grid.late(ready);
    let mut waits = 0;
    while s.grid.waits(Instant::now()) && waits < s.grid.refreshes + 2 {
        // SAFETY: a wait on a live output.
        if unsafe { output.WaitForVBlank() }.is_err() {
            tracing::warn!(
                "a blank could not be waited for: presents are not paced from now (VICTORY_PRESENT_PACE)"
            );
            s.output = None;
            break;
        }
        waits += 1;
    }
    s.grid.shown(Instant::now(), waits > 0);
    STATS[0].fetch_add(1, Relaxed);
    STATS[1].fetch_add(u64::from(late), Relaxed);
    STATS[3].fetch_add(u64::from(waits), Relaxed);
    if asked == AUTO {
        let floor = interval.map_or(1, |i| refreshes_for(i, s.grid.period));
        let before = s.grid.refreshes;
        s.grid.refreshes = s.auto.frame(before, late, floor);
        if s.grid.refreshes != before {
            tracing::info!(
                refreshes = s.grid.refreshes,
                a_second = format_args!(
                    "{:.1}",
                    1.0 / (s.grid.period.as_secs_f64() * f64::from(s.grid.refreshes))
                ),
                trying = s.auto.trying,
                "the pace changed (VICTORY_PRESENT_PACE=auto)"
            );
        }
    }
    true
}

/// After a paced present returned.
pub(crate) fn returned() {
    if let Some(s) = STATE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        s.grid.returned(Instant::now());
    }
}

/// The line for a window (with the pacing line), when the switch is on or frames were paced.
pub(crate) fn line() {
    let s: [u64; 4] = std::array::from_fn(|i| STATS[i].swap(0, Relaxed));
    let asked = PACE.get();
    if s[0] == 0 && asked == 0 {
        return;
    }
    let (refreshes, period) = STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map_or((0, Duration::ZERO), |st| {
            (st.grid.refreshes, st.grid.period)
        });
    let hz = if period.is_zero() {
        0.0
    } else {
        1.0 / period.as_secs_f64()
    };
    tracing::info!(
        "present pace (VICTORY_PRESENT_PACE={}): {refreshes} refreshes a frame at {hz:.1} Hz ({:.1} fps), \
         {} frames paced, {} late, {} not paced (menus, loading), {:.2} blanks waited a paced frame",
        if asked == AUTO {
            "auto".to_string()
        } else {
            asked.to_string()
        },
        if refreshes == 0 {
            0.0
        } else {
            hz / f64::from(refreshes)
        },
        s[0],
        s[1],
        s[2],
        s[3] as f64 / s[0].max(1) as f64,
    );
}

#[cfg(test)]
#[path = "present_pace_tests.rs"]
mod tests;
