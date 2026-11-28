//! (El1xr) Time of day beyond the clock rows: the time as `hh:mm`, Freeze clock, and Find clock
//! pause ([`PauseFind`]), which proves a pause native in game.
//!
//! Freeze clock keeps the time it read when turned on. With a pause native found it calls that
//! once (on, and off when turned off); without one it sets the clock back to the frozen hour and
//! minute on every game tick through the confirmed `SET_CLOCK_TIME`-like native, so the sun stands
//! still either way (lighting checks at one sun angle).
//!
//! Pinned on 1.0.2.1 ([`PAUSE`]): `6d40c881b2e5a6f3` takes one bool and stores it in the byte at
//! `+0x92e0031` (and a bit of the clock owner's flags, `+0x29974e0`); `e140157f368c1995` returns
//! that byte; `SET_CLOCK_TIME` (`+0x3cde5e0`) reads the neighbouring byte `+0x92e0030`. Find clock
//! pause first times how long the minute takes to move with nothing set, then calls each
//! candidate with 1 and keeps the one under which the minute stands still twice as long; it calls
//! each with 0 afterwards.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::Relaxed};

use super::model::{NATIVE_CLOCK_HOURS, NATIVE_CLOCK_MINUTES, NATIVE_SET_CLOCK_TIME};
use super::teleport::Native;

/// (setter taking a bool, getter returning it).
pub const PAUSE: &[(u64, u64)] = &[(0x6d40_c881_b2e5_a6f3, 0xe140_157f_368c_1995)];
/// Game ticks Find clock pause waits for the minute to move with nothing set.
pub const BASE_MAX: u32 = 900;

static FREEZE: AtomicBool = AtomicBool::new(false);
/// The frozen time in minutes of the day (`-1`: not read yet).
static FROZEN_AT: AtomicI64 = AtomicI64::new(-1);
static PAUSE_FOUND: AtomicU64 = AtomicU64::new(0);
/// Whether the pause native is on because of Freeze clock.
static PAUSED: AtomicBool = AtomicBool::new(false);

pub fn found() -> Option<u64> {
    let h = PAUSE_FOUND.load(Relaxed);
    (h != 0).then_some(h)
}

/// Takes a pause native from the settings file; only a [`PAUSE`] candidate.
pub fn set_found(hash: u64) -> bool {
    let ok = PAUSE.iter().any(|p| p.0 == hash);
    if ok {
        PAUSE_FOUND.store(hash, Relaxed);
    }
    ok
}

/// The clock's time in minutes of the day.
pub fn now(call: &mut Native) -> Option<i64> {
    let h = call(NATIVE_CLOCK_HOURS, &[])?[0] as u32 as i32;
    let m = call(NATIVE_CLOCK_MINUTES, &[])?[0] as u32 as i32;
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some(i64::from(h * 60 + m))
}

/// Script: the time, minutes of the day in slot 0.
pub fn time_script(call: &mut Native, _: &[u64]) -> Option<[u64; 4]> {
    now(call).map(|t| [t as u64, 0, 0, 0])
}

pub fn show_time([t, ..]: [u64; 4]) -> String {
    format!("{:02}:{:02}", t / 60 % 24, t % 60)
}

pub fn freeze_set(v: &str) {
    FREEZE.store(v == "on", Relaxed);
}

pub fn freeze_get() -> String {
    if FREEZE.load(Relaxed) { "on" } else { "off" }.into()
}

/// The game-thread step of Freeze clock; two atomic loads while it is off.
pub fn tick(call: &mut Native) {
    let on = FREEZE.load(Relaxed);
    if !on {
        if FROZEN_AT.swap(-1, Relaxed) >= 0 {
            tracing::info!("mod menu: clock freeze off");
        }
        if PAUSED.swap(false, Relaxed)
            && let Some(p) = found()
        {
            call(p, &[0]);
        }
        return;
    }
    if FROZEN_AT.load(Relaxed) < 0 {
        let Some(t) = now(call) else { return };
        FROZEN_AT.store(t, Relaxed);
        tracing::info!(
            "mod menu: clock freeze at {} ({})",
            show_time([t as u64, 0, 0, 0]),
            found().map_or_else(|| "set every tick".into(), |h| format!("pause {h:#018x}"))
        );
    }
    match found() {
        Some(p) if !PAUSED.load(Relaxed) => {
            if call(p, &[1]).is_some() {
                PAUSED.store(true, Relaxed);
            }
        }
        Some(_) => {}
        None => {
            let t = FROZEN_AT.load(Relaxed) as u64;
            call(NATIVE_SET_CLOCK_TIME, &[t / 60, t % 60, 0, 0]);
        }
    }
}

enum Step {
    /// Timing the minute with nothing set: the time read first and ticks since.
    Base { at: Option<i64>, ticks: u32 },
    /// Candidate `i` on since `at`.
    Try { i: usize, at: i64, ticks: u32 },
}

/// Find clock pause's state, one step per game tick.
pub struct PauseFind {
    list: Vec<(u64, u64)>,
    step: Step,
    /// Ticks the minute took to move with nothing set.
    base: u32,
    pub found: Option<u64>,
    pub done: bool,
}

impl PauseFind {
    pub fn new(list: &[(u64, u64)]) -> Self {
        Self {
            list: list.to_vec(),
            step: Step::Base { at: None, ticks: 0 },
            base: 0,
            found: None,
            done: false,
        }
    }

    pub fn status(&self) -> String {
        match (&self.step, self.found, self.done) {
            (_, Some(h), _) => format!("found {h:#018x}"),
            (_, None, true) => format!("none of {} stopped the clock", self.list.len()),
            (Step::Base { .. }, ..) => "timing the clock".into(),
            (Step::Try { i, .. }, ..) => format!("trying {}/{}", i + 1, self.list.len()),
        }
    }

    pub fn tick(&mut self, call: &mut Native, log: &mut dyn FnMut(String)) {
        if self.done {
            return;
        }
        let Some(t) = now(call) else { return };
        match &mut self.step {
            Step::Base { at, ticks } => {
                let start = *at.get_or_insert(t);
                *ticks += 1;
                if t != start {
                    self.base = *ticks;
                    log(format!(
                        "clock find: the minute moved after {} ticks with nothing set",
                        self.base
                    ));
                    self.start(0, call, log);
                } else if *ticks >= BASE_MAX {
                    log(format!(
                        "clock find: the minute did not move in {BASE_MAX} ticks (a hold, a freeze or a script stops it); nothing tried"
                    ));
                    self.done = true;
                }
            }
            Step::Try { i, at, ticks } => {
                *ticks += 1;
                let (set, _) = self.list[*i];
                let i = *i;
                if t != *at {
                    log(format!(
                        "clock find no {set:#018x}: the minute moved after {ticks} ticks"
                    ));
                    call(set, &[0]);
                    self.start(i + 1, call, log);
                } else if *ticks >= 2 * self.base.max(30) {
                    log(format!(
                        "clock find found {set:#018x}: the minute stood still {ticks} ticks (moved after {} with nothing set)",
                        self.base
                    ));
                    call(set, &[0]);
                    self.found = Some(set);
                    self.done = true;
                }
            }
        }
    }

    /// Turns candidate `i` on (the time read again first), or ends the search.
    fn start(&mut self, i: usize, call: &mut Native, log: &mut dyn FnMut(String)) {
        let Some(&(set, get)) = self.list.get(i) else {
            log(format!(
                "clock find: none of {} candidates stopped the clock",
                self.list.len()
            ));
            self.done = true;
            return;
        };
        let Some(at) = now(call) else { return };
        log(format!(
            "clock find try {}/{} {set:#018x}",
            i + 1,
            self.list.len()
        ));
        if call(set, &[1]).is_none() {
            log(format!("clock find skip {set:#018x}: no call"));
            return self.start(i + 1, call, log);
        }
        let reads = call(get, &[]).map(|r| r[0] & 0xff);
        log(format!(
            "clock find {set:#018x} on; {get:#018x} reads {reads:?}"
        ));
        self.step = Step::Try { i, at, ticks: 0 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clock that moves a minute every 10 ticks unless paused (0x51 pauses, 0x52 does nothing,
    /// 0x53 faults); 0x61 reads the pause flag.
    struct Clock {
        min: i64,
        tick: u32,
        paused: bool,
        set_calls: Vec<Vec<u64>>,
    }

    impl Clock {
        fn call(&mut self, h: u64, a: &[u64]) -> Option<[u64; 4]> {
            match h {
                NATIVE_CLOCK_HOURS => Some([(self.min / 60) as u64, 0, 0, 0]),
                NATIVE_CLOCK_MINUTES => Some([(self.min % 60) as u64, 0, 0, 0]),
                NATIVE_SET_CLOCK_TIME => {
                    self.set_calls.push(a.to_vec());
                    self.min = (a[0] * 60 + a[1]) as i64;
                    Some([0; 4])
                }
                0x51 => {
                    self.paused = a[0] == 1;
                    Some([0; 4])
                }
                0x52 => Some([0; 4]),
                0x61 => Some([u64::from(self.paused), 0, 0, 0]),
                _ => None,
            }
        }
        fn frame(&mut self) {
            self.tick += 1;
            if !self.paused && self.tick.is_multiple_of(10) {
                self.min += 1;
            }
        }
    }

    #[test]
    fn find_clock_pause_keeps_the_candidate_that_stops_the_minute() {
        let mut c = Clock {
            min: 7 * 60 + 30,
            tick: 0,
            paused: false,
            set_calls: Vec::new(),
        };
        let mut f = PauseFind::new(&[(0x53, 0x61), (0x52, 0x61), (0x51, 0x61)]);
        assert_eq!(f.status(), "timing the clock");
        let mut lines = Vec::new();
        for _ in 0..500 {
            f.tick(&mut |h, a| c.call(h, a), &mut |s| lines.push(s));
            c.frame();
            if f.done {
                break;
            }
        }
        assert_eq!(f.found, Some(0x51), "{lines:?}");
        assert!(lines[0].starts_with("clock find: the minute moved after"));
        assert!(
            lines
                .iter()
                .any(|l| l == "clock find skip 0x0000000000000053: no call")
        );
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("clock find no 0x0000000000000052"))
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("0x0000000000000061 reads Some(1)"))
        );
        assert!(!c.paused, "put back after the find");
        assert_eq!(f.status(), "found 0x0000000000000051");
        // A clock that never moves: nothing is tried.
        let mut still = Clock {
            min: 0,
            tick: 0,
            paused: true,
            set_calls: Vec::new(),
        };
        let mut f = PauseFind::new(PAUSE);
        let mut lines = Vec::new();
        for _ in 0..BASE_MAX {
            f.tick(&mut |h, a| still.call(h, a), &mut |s| lines.push(s));
        }
        assert!(f.done && f.found.is_none());
        assert!(lines[0].contains("nothing tried"), "{lines:?}");
    }

    #[test]
    fn freeze_holds_the_time_it_read_through_set_clock_time_or_the_pause() {
        let mut c = Clock {
            min: 18 * 60 + 45,
            tick: 0,
            paused: false,
            set_calls: Vec::new(),
        };
        assert_eq!(show_time([18 * 60 + 45, 0, 0, 0]), "18:45");
        assert_eq!(
            time_script(&mut |h, a| c.call(h, a), &[]),
            Some([18 * 60 + 45, 0, 0, 0])
        );
        freeze_set("on");
        for _ in 0..40 {
            tick(&mut |h, a| c.call(h, a));
            c.frame();
        }
        assert_eq!(freeze_get(), "on");
        assert_eq!(c.set_calls.last(), Some(&vec![18, 45, 0, 0]));
        assert!(c.min - (18 * 60 + 45) <= 1, "set back every tick");
        freeze_set("off");
        tick(&mut |h, a| c.call(h, a));
        assert_eq!(freeze_get(), "off");
        assert!(
            !set_found(0x51),
            "only a pinned candidate from the settings file"
        );
        // Found again at the next launch through the settings file.
        let lines = super::super::found::apply("pause=6d40c881b2e5a6f3;pause=51");
        assert_eq!(
            lines,
            vec!["found pause=6d40c881b2e5a6f3: taken", "found pause=51: ignored (bad value)"]
        );
        assert_eq!(found(), Some(PAUSE[0].0));
        assert!(super::super::found::format().split(';').any(|p| p == "pause=6d40c881b2e5a6f3"));
        // With the pause found, freeze calls it once on and once off.
        let mut calls = Vec::new();
        freeze_set("on");
        for _ in 0..3 {
            tick(&mut |h, a| {
                calls.push((h, a.to_vec()));
                c.call(h, a).or(Some([0; 4]))
            });
        }
        freeze_set("off");
        tick(&mut |h, a| {
            calls.push((h, a.to_vec()));
            Some([0; 4])
        });
        let pause: Vec<_> = calls.iter().filter(|c| c.0 == PAUSE[0].0).collect();
        assert_eq!(pause, vec![&(PAUSE[0].0, vec![1]), &(PAUSE[0].0, vec![0])]);
        PAUSE_FOUND.store(0, Relaxed);
    }
}
