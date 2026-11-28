//! (El1xr) Invincibility: player flag setters pinned offline, and Find invincible ([`GodFind`]),
//! which proves one in game by dropping the player from a height and reading the health after.
//!
//! Pinned on 1.0.2.1 ([`CANDIDATES`]): natives that take the player (slot 0) and a bool (slot 1),
//! return nothing, reach the player lookup (`+0x4b0330`) and set one flag of the player's info
//! (`+0x4da6540`). The first two store theirs obfuscated (a rolling bit pattern from the title's
//! random state at `+0x10b` of the info's `+0x1080` block), as protected flags are; the third
//! stores the inverse of its bool (bit 0 of `+0x1008`), so it is tried with 1 and with 0. No
//! getter reads these flags back, hence the fall test.
//!
//! Find invincible needs the teleport native (Find teleport) and the health setter (Find stats).
//! It refills health, lifts the player [`DROPS`] metres, waits [`FALL_TICKS`] and reads the health:
//! with nothing set the fall must hurt (else the next drop is tried); then each candidate is set
//! and the same drop repeated, and the first under which the fall does not hurt is kept. Each
//! candidate is set back and health refilled after its try. God mode then sets the found flag
//! every [`stats::HOLD_EVERY`] ticks while it is on, beside its health refill.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use super::stats;
use super::teleport::{Native, coords, move_to, player};

/// (setter, the bool that turns it on).
pub const CANDIDATES: &[(u64, u8)] = &[
    (0xfc2f_b742_a0e6_a6f3, 1),
    (0x080f_fe81_eda3_499e, 1),
    (0x33c1_2da8_7a6e_1196, 1),
    (0x33c1_2da8_7a6e_1196, 0),
    (0xe640_2d98_5973_a366, 1),
    (0x1f25_c3e7_bbdd_3228, 1),
    (0x9e14_7bc5_472b_7fb4, 1),
    (0xc77b_034a_d5af_fb48, 1),
    (0xa029_f630_0779_6864, 1),
    (0xf646_a451_0ebc_893f, 1),
    (0x8157_fc4f_ab4e_f884, 1),
    (0x7c0c_547c_04bd_e545, 1),
    (0x109f_8e3b_535b_a223, 1),
    (0x7fb3_84f8_dd8f_14df, 1),
    (0x7e33_202d_1fbb_8210, 1),
    (0x4c0c_8fdc_2397_7d64, 1),
];
/// Heights the player is lifted, tried in turn until a fall with nothing set hurts.
pub const DROPS: &[f32] = &[8.0, 14.0];
/// Game ticks from the lift to the health read.
pub const FALL_TICKS: u32 = 90;

/// The found setter (0: none) and its on value.
static FOUND: AtomicU64 = AtomicU64::new(0);
static ON: AtomicU64 = AtomicU64::new(1);
/// Whether God mode last set the flag on.
static APPLIED: AtomicBool = AtomicBool::new(false);

pub fn found() -> Option<(u64, u8)> {
    let h = FOUND.load(Relaxed);
    (h != 0).then(|| (h, ON.load(Relaxed) as u8))
}

/// Takes a setter from the settings file; only a [`CANDIDATES`] entry.
pub fn set_found(hash: u64, on: u8) -> bool {
    let ok = CANDIDATES.contains(&(hash, on));
    if ok {
        ON.store(u64::from(on), Relaxed);
        FOUND.store(hash, Relaxed);
    }
    ok
}

/// God mode's flag, on the game thread every [`stats::HOLD_EVERY`] ticks: on while God mode is
/// on, set back once when it turns off.
pub fn hold(tick: usize, god: bool, call: &mut Native) {
    let Some((h, on)) = found() else { return };
    if god && tick.is_multiple_of(stats::HOLD_EVERY) {
        if call(h, &[0, u64::from(on)]).is_some() && !APPLIED.swap(true, Relaxed) {
            tracing::info!("mod menu: invincible on via {h:#018x}");
        }
    } else if !god && APPLIED.swap(false, Relaxed) {
        call(h, &[0, u64::from(1 - on)]);
        tracing::info!("mod menu: invincible off");
    }
}

fn health(call: &mut Native) -> Option<(i32, i32)> {
    let now = stats::health_script(call, &[])?[0] as u32 as i32;
    let max = stats::max_health_script(call, &[])?[0] as u32 as i32;
    Some((now, max))
}

enum Step {
    /// About to lift the player for try `t` (`None`: nothing set) from drop `d`.
    Lift { t: Option<usize>, d: usize },
    Fall {
        t: Option<usize>,
        d: usize,
        ticks: u32,
    },
}

/// Find invincible's state, one step per game tick.
pub struct GodFind {
    list: Vec<(u64, u8)>,
    /// The teleport native (hash, slots) when the finder started.
    tp: Option<(u64, usize)>,
    step: Step,
    pub found: Option<(u64, u8)>,
    pub done: bool,
}

impl GodFind {
    pub fn new(list: &[(u64, u8)], tp: Option<(u64, usize)>) -> Self {
        Self {
            list: list.to_vec(),
            tp,
            step: Step::Lift { t: None, d: 0 },
            found: None,
            done: false,
        }
    }

    pub fn status(&self) -> String {
        match (&self.step, self.found, self.done) {
            (_, Some((h, _)), _) => format!("found {h:#018x}"),
            (_, None, true) => "done: none kept the player from harm".into(),
            (Step::Lift { t: None, .. } | Step::Fall { t: None, .. }, ..) => "test fall".into(),
            (Step::Lift { t: Some(i), .. } | Step::Fall { t: Some(i), .. }, ..) => {
                format!("trying {}/{}", i + 1, self.list.len())
            }
        }
    }

    fn set(&self, call: &mut Native, t: Option<usize>, on: bool) -> bool {
        let Some((h, v)) = t.map(|i| self.list[i]) else {
            return true;
        };
        let v = if on { v } else { 1 - v };
        call(h, &[0, u64::from(v)]).is_some()
    }

    pub fn tick(&mut self, call: &mut Native, log: &mut dyn FnMut(String)) {
        if self.done {
            return;
        }
        let (Some((tp, slots)), Some(_)) = (self.tp, stats::health_found()) else {
            log("god find: needs the teleport native and the health setter (Find teleport, Find stats)".into());
            self.done = true;
            return;
        };
        match self.step {
            Step::Lift { t, d } => {
                if let Some(i) = t
                    && i >= self.list.len()
                {
                    log(format!(
                        "god find: none of {} candidates kept the player from harm",
                        self.list.len()
                    ));
                    self.done = true;
                    return;
                }
                let Some(ped) = player(call) else { return };
                let Some(at) = coords(call, ped) else { return };
                stats::refill_script(call, &[]);
                if !self.set(call, t, true) {
                    let (h, _) = self.list[t.expect("a candidate")];
                    log(format!("god find skip {h:#018x}: no call"));
                    self.step = Step::Lift {
                        t: t.map(|i| i + 1),
                        d,
                    };
                    return;
                }
                let what = t.map_or_else(
                    || "nothing set".into(),
                    |i| {
                        let (h, v) = self.list[i];
                        format!("try {}/{} {h:#018x}={v}", i + 1, self.list.len())
                    },
                );
                log(format!("god find {what}: drop {} m", DROPS[d]));
                move_to(call, tp, slots, ped, [at[0], at[1], at[2] + DROPS[d]]);
                self.step = Step::Fall { t, d, ticks: 0 };
            }
            Step::Fall { t, d, ticks } => {
                if ticks + 1 < FALL_TICKS {
                    self.step = Step::Fall {
                        t,
                        d,
                        ticks: ticks + 1,
                    };
                    return;
                }
                let Some((now, max)) = health(call) else {
                    return;
                };
                self.set(call, t, false);
                stats::refill_script(call, &[]);
                let hurt = now < max;
                log(format!("god find health after the fall {now}/{max}"));
                self.step = match (t, hurt) {
                    (None, true) => Step::Lift { t: Some(0), d },
                    (None, false) if d + 1 < DROPS.len() => Step::Lift { t: None, d: d + 1 },
                    (None, false) => {
                        log("god find: falls did not hurt with nothing set; nothing tried".into());
                        self.done = true;
                        return;
                    }
                    (Some(i), false) => {
                        let (h, v) = self.list[i];
                        log(format!(
                            "god find found {h:#018x}={v}: the fall did not hurt"
                        ));
                        self.found = Some((h, v));
                        self.done = true;
                        return;
                    }
                    (Some(i), true) => Step::Lift { t: Some(i + 1), d },
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modmenu::model::{NATIVE_GET_ENTITY_COORDS, NATIVE_PLAYER_PED_ID};
    use crate::modmenu::stats::{NATIVE_HEALTH, NATIVE_MAX_HEALTH};
    use crate::modmenu::teleport::{pack, unpack};

    const TP: u64 = 0x7a;
    /// The health setter the other tests set too (the setters are process-wide).
    const SET_HEALTH: u64 = 0x51;

    /// A player on flat ground at z 0 who loses 10 health per metre fallen past 5 m unless flag
    /// 0x91 is 1; 0x92 changes nothing.
    struct World {
        z: f32,
        fall: f32,
        health: i32,
        flag: bool,
    }

    impl World {
        fn call(&mut self, h: u64, a: &[u64]) -> Option<[u64; 4]> {
            match h {
                NATIVE_PLAYER_PED_ID => Some([1, 2, 0, 0]),
                NATIVE_GET_ENTITY_COORDS => {
                    let [x, y] = pack([0.0, 0.0, self.z]);
                    Some([x, y, 0, 0])
                }
                NATIVE_HEALTH => Some([self.health as u32 as u64, 0, 0, 0]),
                NATIVE_MAX_HEALTH => Some([200, 0, 0, 0]),
                SET_HEALTH => {
                    self.health = a[2] as u32 as i32;
                    Some([0; 4])
                }
                TP => {
                    self.z = unpack([a[2], a[3], 0, 0])[2];
                    self.fall = self.z;
                    Some([0; 4])
                }
                0x91 => {
                    self.flag = a[1] == 1;
                    Some([0; 4])
                }
                0x92 => Some([0; 4]),
                _ => None,
            }
        }
        fn frame(&mut self) {
            if self.z > 0.0 {
                self.z = 0.0;
                if !self.flag && self.fall > 5.0 {
                    self.health -= ((self.fall - 5.0) * 10.0) as i32;
                }
            }
        }
    }

    #[test]
    fn find_invincible_keeps_the_flag_under_which_a_fall_does_not_hurt() {
        stats::set_health_found(SET_HEALTH, 4, false);
        let mut w = World {
            z: 0.0,
            fall: 0.0,
            health: 200,
            flag: false,
        };
        let mut f = GodFind::new(&[(0x93, 1), (0x92, 1), (0x91, 1)], Some((TP, 7)));
        let mut lines = Vec::new();
        for _ in 0..2000 {
            f.tick(&mut |h, a| w.call(h, a), &mut |s| lines.push(s));
            w.frame();
            if f.done {
                break;
            }
        }
        assert_eq!(f.found, Some((0x91, 1)), "{lines:?}");
        assert_eq!(lines[0], "god find nothing set: drop 8 m");
        assert_eq!(lines[1], "god find health after the fall 170/200");
        assert!(lines.contains(&"god find skip 0x0000000000000093: no call".to_string()));
        assert!(
            lines
                .last()
                .unwrap()
                .starts_with("god find found 0x0000000000000091=1")
        );
        assert!(!w.flag, "set back after its try");
        assert_eq!(w.health, 200, "refilled after each fall");
        // God mode then holds it, and sets it back once when turned off.
        assert!(set_found(0x7fb3_84f8_dd8f_14df, 1));
        FOUND.store(0x91, Relaxed);
        hold(stats::HOLD_EVERY, true, &mut |h, a| w.call(h, a));
        assert!(w.flag);
        hold(stats::HOLD_EVERY + 1, false, &mut |h, a| w.call(h, a));
        assert!(!w.flag);
        // Kept in the settings file for the next launch.
        assert!(!set_found(0x91, 1), "only a pinned candidate");
        let lines = super::super::found::apply("god=33c12da87a6e1196:0;god=33c12da87a6e1196:2");
        assert_eq!(lines[0], "found god=33c12da87a6e1196:0: taken");
        assert_eq!(
            lines[1],
            "found god=33c12da87a6e1196:2: ignored (bad value)"
        );
        assert_eq!(found(), Some((0x33c1_2da8_7a6e_1196, 0)));
        assert!(
            super::super::found::format()
                .split(';')
                .any(|p| p == "god=33c12da87a6e1196:0")
        );
    }

    #[test]
    fn find_invincible_waits_for_its_prerequisites_and_needs_a_fall_that_hurts() {
        let mut lines = Vec::new();
        let mut f = GodFind::new(CANDIDATES, None);
        f.tick(&mut |_, _| None, &mut |s| lines.push(s));
        assert!(f.done && lines[0].starts_with("god find: needs the teleport native"));
        let mut f = GodFind::new(CANDIDATES, Some((TP, 7)));
        assert_eq!(f.status(), "test fall");
        lines.clear();
        // A world where falls never hurt: both drops, then nothing tried.
        stats::set_health_found(SET_HEALTH, 4, false);
        let mut w = World {
            z: 0.0,
            fall: 0.0,
            health: 200,
            flag: true,
        };
        for _ in 0..1000 {
            f.tick(&mut |h, a| w.call(h, a), &mut |s| lines.push(s));
            w.frame();
            if f.done {
                break;
            }
        }
        assert!(f.found.is_none());
        assert_eq!(lines[2], "god find nothing set: drop 14 m", "{lines:?}");
        assert!(lines.last().unwrap().ends_with("nothing tried"));
        for &(_, v) in CANDIDATES {
            assert!(v <= 1);
        }
        assert_eq!(CANDIDATES.len(), 16);
    }
}
