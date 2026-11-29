//! (El1xr) The trainer's live frame-rate cap, `VICTORY_TRAINER_FPS_CAP=1` (default off; it needs
//! the trainer): the Frame-rate cap row ([`ROW`]: 30, 40, 45, 60, unlocked) changes the title's
//! own frame rate while it runs.
//!
//! At start the loader makes the title's reads of its frame-rate setting load a rate of ours
//! (`victory_loader::frame_rate`), at the title's own 30, so nothing changes until a pick, and
//! hands [`set_patcher`] the change of that rate: the reads, the title's frame time and its
//! timers' shortest step (`1 / rate`). With that step at most one frame long, game time keeps
//! real time at 40 and 60 (no fast-forward); a frame slower than the cap is stepped by its real
//! length, as at 30. Our frame clock then ticks at the cap's frame time ([`interval`]) whatever
//! interval the title asks for later: at 40 and 45 on our 60 Hz display it would ask for 16.7 ms
//! and leave the rest to a limiter of its own, and frames shorter than the step would run fast.
//!
//! With `VICTORY_LOAD_FPS` the loader owns the rate until loading is over ([`ready`]); a pick
//! before that waits and is made then. Logs `trainer fps cap: <from> -> <to> (<n> sites)`.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

pub const VAR: &str = "VICTORY_TRAINER_FPS_CAP";
/// The trainer row.
pub const ROW: &str = "MOD_FPS_CAP";
/// The row's values.
pub const CHOICES: &[&str] = &["30", "40", "45", "60", "unlocked"];
/// The title's own rate on Series X, the one the loader patches in at start.
pub const TITLE_RATE: u32 = 30;
/// The title's "no limit" rate (its code reads 0 and 1000 or more as 1000).
pub const UNLOCKED: u32 = 1000;

/// `VICTORY_TRAINER_FPS_CAP=1` with the trainer on.
pub fn enabled() -> bool {
    static ON: LazyLock<bool> =
        LazyLock::new(|| std::env::var(VAR).is_ok_and(|v| v.trim() == "1") && super::enabled());
    *ON
}

/// A row value as the rate the title takes; `None` for anything else.
pub fn parse(v: &str) -> Option<u32> {
    match v.trim() {
        "unlocked" => Some(UNLOCKED),
        v if CHOICES.contains(&v) => v.parse().ok(),
        _ => None,
    }
}

/// A rate as the row shows it.
pub fn name(rate: u32) -> String {
    if rate >= UNLOCKED {
        "unlocked".into()
    } else {
        rate.to_string()
    }
}

/// The frame time the title makes of `rate`, as its code does (single-precision, truncated).
pub fn frame_us(rate: u32) -> u32 {
    let r = if rate == 0 || rate >= UNLOCKED {
        UNLOCKED
    } else {
        rate
    };
    (1_000_000.0_f32 / r as f32) as u32
}

/// Changes the title's rate `from` -> `to`; returns how many patched reads changed (0: none,
/// the rate was not `from`).
pub type Patcher = Box<dyn Fn(u32, u32) -> usize + Send + Sync>;

static PATCHER: OnceLock<Patcher> = OnceLock::new();

struct State {
    /// The loader is done with the rate (no `VICTORY_LOAD_FPS`, or loading is over).
    ready: bool,
    /// The rate the patched reads load now.
    applied: u32,
    /// The rate picked last, if any.
    asked: Option<u32>,
}

static STATE: Mutex<State> = Mutex::new(State {
    ready: false,
    applied: TITLE_RATE,
    asked: None,
});

/// The cap our clock keeps (0: none picked yet, the title's own interval).
static CAP: AtomicU32 = AtomicU32::new(0);

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The loader's change of the rate (once, at start), with the reads loading the title's own
/// rate ([`TITLE_RATE`]).
pub fn set_patcher(patcher: Patcher) {
    if PATCHER.set(patcher).is_err() {
        tracing::warn!("trainer fps cap: a second patcher ignored");
    }
}

/// The loader is done with the rate: the reads load [`TITLE_RATE`]; a pick made before is made now.
pub fn ready() {
    let mut s = state();
    s.ready = true;
    s.applied = TITLE_RATE;
    let pending = s.asked;
    tracing::info!(pending = pending.map(name), "trainer fps cap: ready");
    apply(
        &mut s,
        PATCHER
            .get()
            .map(|p| p.as_ref() as &dyn Fn(u32, u32) -> usize),
        restart,
    );
}

/// The row's value: the rate picked, else the one the title runs at.
pub fn row_get() -> String {
    if !enabled() {
        return "off".into();
    }
    let s = state();
    name(s.asked.unwrap_or(s.applied))
}

/// The row's change: picks `v` and makes it now if the loader is done.
pub fn row_set(v: &str) {
    let Some(rate) = parse(v) else { return };
    if !enabled() {
        return;
    }
    let mut s = state();
    s.asked = Some(rate);
    apply(
        &mut s,
        PATCHER
            .get()
            .map(|p| p.as_ref() as &dyn Fn(u32, u32) -> usize),
        restart,
    );
}

fn restart(interval: Duration) {
    crate::frame::restart(interval);
}

/// Makes the rate picked in `s` with `patcher`, then our clock at its interval (`clock`).
fn apply(s: &mut State, patcher: Option<&dyn Fn(u32, u32) -> usize>, clock: fn(Duration)) {
    let Some(to) = s.asked else { return };
    if !s.ready {
        tracing::info!(
            to = name(to),
            "trainer fps cap: waits for the end of loading"
        );
        return;
    }
    if to == s.applied && CAP.load(Relaxed) == to {
        return;
    }
    let Some(patch) = patcher else {
        tracing::warn!(
            "trainer fps cap: the title's frame rate reads were not patched at start; unchanged"
        );
        return;
    };
    let from = s.applied;
    let sites = if to == from { 0 } else { patch(from, to) };
    if to != from && sites == 0 {
        tracing::warn!(
            from = name(from),
            to = name(to),
            "trainer fps cap: no read loaded the rate expected; unchanged"
        );
        return;
    }
    s.applied = to;
    CAP.store(to, Relaxed);
    clock(Duration::from_micros(u64::from(frame_us(to))));
    tracing::info!(
        frame_us = frame_us(to),
        "trainer fps cap: {} -> {} ({sites} sites)",
        name(from),
        name(to)
    );
}

/// The interval our clock keeps once a cap was picked, whatever the title asks for.
pub(crate) fn interval() -> Option<Duration> {
    match CAP.load(Relaxed) {
        0 => None,
        r => Some(Duration::from_micros(u64::from(frame_us(r)))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    #[test]
    fn values_and_frame_times() {
        assert_eq!(parse("40"), Some(40));
        assert_eq!(parse(" unlocked "), Some(UNLOCKED));
        assert_eq!(parse("50"), None);
        assert_eq!(parse(""), None);
        for c in CHOICES {
            assert_eq!(name(parse(c).unwrap()), *c);
        }
        assert_eq!(frame_us(30), 33333);
        assert_eq!(frame_us(40), 25000);
        assert_eq!(frame_us(45), 22222);
        assert_eq!(frame_us(60), 16666);
        assert_eq!(frame_us(UNLOCKED), 1000);
        assert_eq!(frame_us(0), 1000);
    }

    static CLOCK_US: AtomicU64 = AtomicU64::new(0);
    fn clock(d: Duration) {
        CLOCK_US.store(d.as_micros() as u64, Relaxed);
    }

    /// A pick waits for the loader, then changes the rate from the one applied; a patcher that
    /// finds nothing to change leaves the rate and our clock alone.
    #[test]
    fn picks_wait_for_the_loader_and_follow_the_applied_rate() {
        let calls = Mutex::new(Vec::new());
        let patch = |from: u32, to: u32| {
            calls.lock().unwrap().push((from, to));
            3
        };
        let mut s = State {
            ready: false,
            applied: TITLE_RATE,
            asked: Some(60),
        };
        apply(&mut s, Some(&patch), clock);
        assert!(calls.lock().unwrap().is_empty(), "loading: nothing yet");
        s.ready = true;
        apply(&mut s, Some(&patch), clock);
        assert_eq!(s.applied, 60);
        assert_eq!(CLOCK_US.load(Relaxed), 16666);
        s.asked = Some(UNLOCKED);
        apply(&mut s, Some(&patch), clock);
        assert_eq!(*calls.lock().unwrap(), [(30, 60), (60, UNLOCKED)]);
        assert_eq!(CLOCK_US.load(Relaxed), 1000);
        let none = |_: u32, _: u32| 0;
        s.asked = Some(40);
        apply(&mut s, Some(&none), clock);
        assert_eq!(s.applied, UNLOCKED, "nothing changed: the rate stays");
        assert_eq!(CLOCK_US.load(Relaxed), 1000);
        apply(&mut s, None, clock);
        assert_eq!(s.applied, UNLOCKED);
        CAP.store(0, Relaxed);
    }
}
