//! (freezeguard #514) The freeze decision, from the heartbeat the game writes once a second
//! (`victory_gpu::freeze_guard::files::Beat`). Pure: times are seconds since the watcher began.
//!
//! - Frames come: healthy (a loading screen presents too: 60 a second with `VICTORY_LOAD_FPS`).
//! - Before the world's first frame: no frame for [`Limits::boot`] but shaders or pipelines still
//!   being made in the last [`Limits::freeze`]: busy (a first start, a cold cache: boot waits for
//!   its pipelines), up to [`Limits::busy`] without a frame.
//! - In the world, frames only: no frame for [`Limits::freeze`] is a freeze, whatever the shader
//!   workers do. A world frame waits for its pipelines 12 s at most (`pipeline::make`'s loading
//!   allowance), and the workers go on translating while the title thread is stuck (gpud request
//!   20261130T152620970: 15 translations a second through a 25 s stall, which counted as busy).
//! - Otherwise frozen. A heartbeat file no longer rewritten (every thread of the game stuck, or
//!   paged out) changes nothing in it, so it ends the same way.
//!
//! The window's "Not Responding" (`IsHungAppWindow`) goes into the evidence and the status line
//! only: the game's input does not pass through its window, and a window may stop answering
//! while frames still come.

use victory_gpu::freeze_guard::files::Beat;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    /// Seconds without a frame, in the world, before a freeze is called.
    pub freeze: f64,
    /// The same before the world's first frame (boot, first loading).
    pub boot: f64,
    /// Seconds without a frame a game still making shaders or pipelines before the world is let run.
    pub busy: f64,
    /// Seconds with no heartbeat at all from the start before the watcher says so.
    pub start: f64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            freeze: 30.0,
            boot: 120.0,
            busy: 300.0,
            start: 180.0,
        }
    }
}

impl Limits {
    /// `VICTORY_FREEZE_GUARD_S` (the in-world limit; the boot limit is 4x, at least 120 s) and
    /// `VICTORY_FREEZE_GUARD_BUSY_S`.
    pub fn from(freeze: Option<&str>, busy: Option<&str>) -> Limits {
        let num = |v: Option<&str>| {
            v.and_then(|v| v.trim().parse::<f64>().ok())
                .filter(|v| *v >= 5.0)
        };
        let d = Limits::default();
        let freeze = num(freeze).unwrap_or(d.freeze);
        let busy = num(busy).unwrap_or(d.busy).max(freeze);
        Limits {
            freeze,
            boot: (freeze * 4.0).max(d.boot),
            busy,
            start: d.start,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    /// No heartbeat yet (the game is not started or the guard is off in it).
    Waiting,
    /// No heartbeat in [`Limits::start`]: said once, nothing done.
    NoBeat,
    Healthy,
    /// No frame for `quiet` seconds, but shaders or pipelines are being made.
    Busy {
        quiet: f64,
    },
    /// No frame and no work for `quiet` seconds.
    Frozen {
        quiet: f64,
        world: bool,
    },
}

/// What the watcher remembers of the game it watches.
#[derive(Debug, Default)]
pub struct Tracker {
    pid: u32,
    frames: u64,
    work: u64,
    frame_at: f64,
    work_at: f64,
    world: bool,
}

impl Tracker {
    /// The verdict at `at` with the heartbeat read now (`None`: none yet or unreadable).
    pub fn look(&mut self, at: f64, beat: Option<&Beat>, limits: &Limits) -> Verdict {
        let Some(b) = beat else {
            return if self.pid == 0 && at >= limits.start {
                Verdict::NoBeat
            } else if self.pid == 0 {
                Verdict::Waiting
            } else {
                self.judge(at, limits)
            };
        };
        if b.pid != self.pid {
            *self = Tracker {
                pid: b.pid,
                frames: b.frames,
                work: b.work,
                frame_at: at,
                work_at: at,
                world: b.world,
            };
        }
        if b.frames != self.frames {
            self.frames = b.frames;
            self.frame_at = at;
        }
        if b.work != self.work {
            self.work = b.work;
            self.work_at = at;
        }
        self.world |= b.world;
        self.judge(at, limits)
    }

    fn judge(&self, at: f64, limits: &Limits) -> Verdict {
        let quiet = at - self.frame_at;
        let limit = if self.world {
            limits.freeze
        } else {
            limits.boot
        };
        if quiet < limit {
            Verdict::Healthy
        } else if !self.world && at - self.work_at < limits.freeze && quiet < limits.busy {
            Verdict::Busy { quiet }
        } else {
            Verdict::Frozen {
                quiet,
                world: self.world,
            }
        }
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn beat(frames: u64, work: u64, world: bool) -> Beat {
        Beat {
            pid: 7,
            frames,
            work,
            world,
            world_s: 0,
            resume: false,
            unix_ms: 0,
        }
    }

    /// Runs `beats` one a second from 0 and returns the verdict after each.
    fn run(beats: impl IntoIterator<Item = Option<Beat>>) -> Vec<Verdict> {
        let mut t = Tracker::default();
        let l = Limits::default();
        beats
            .into_iter()
            .enumerate()
            .map(|(i, b)| t.look(i as f64, b.as_ref(), &l))
            .collect()
    }

    #[test]
    fn frames_coming_is_healthy() {
        let v = run((0..100).map(|i| Some(beat(i * 30, 0, true))));
        assert!(v.iter().all(|v| *v == Verdict::Healthy));
    }

    #[test]
    fn a_loading_screen_presents_so_it_is_healthy_however_long() {
        let v = run((0..400).map(|i| Some(beat(i * 60, 5, false))));
        assert!(v.iter().all(|v| *v == Verdict::Healthy));
    }

    #[test]
    fn no_frame_in_the_world_for_the_limit_is_a_freeze() {
        let v = run((0..40).map(|i| Some(beat(if i < 5 { i * 30 } else { 120 }, 3, true))));
        assert_eq!(v[33], Verdict::Healthy, "29 s quiet");
        assert_eq!(
            v[34],
            Verdict::Frozen {
                quiet: 30.0,
                world: true
            }
        );
    }

    #[test]
    fn a_first_start_making_pipelines_without_frames_is_busy_up_to_the_busy_limit() {
        // Booting: one frame, then 400 s of pipelines and no frame.
        let v = run((0..400).map(|i| Some(beat(1, i * 4, false))));
        assert_eq!(v[100], Verdict::Healthy, "under the boot limit");
        assert_eq!(v[150], Verdict::Busy { quiet: 150.0 });
        assert_eq!(v[299], Verdict::Busy { quiet: 299.0 });
        assert_eq!(
            v[300],
            Verdict::Frozen {
                quiet: 300.0,
                world: false
            }
        );
    }

    #[test]
    fn work_that_stops_ends_busy_after_the_freeze_limit() {
        let v = run((0..200).map(|i| Some(beat(1, i.min(130) * 2, false))));
        assert_eq!(v[150], Verdict::Busy { quiet: 150.0 });
        assert_eq!(v[159], Verdict::Busy { quiet: 159.0 });
        assert_eq!(
            v[160],
            Verdict::Frozen {
                quiet: 160.0,
                world: false
            }
        );
    }

    #[test]
    fn shader_workers_busy_in_the_world_do_not_hide_a_freeze() {
        // The title thread stuck at present in the world while workers translate 15 a second.
        let v = run((0..40).map(|i| Some(beat(if i < 5 { i * 30 } else { 120 }, i * 15, true))));
        assert_eq!(v[33], Verdict::Healthy);
        assert_eq!(
            v[34],
            Verdict::Frozen {
                quiet: 30.0,
                world: true
            }
        );
    }

    #[test]
    fn booting_without_frames_or_work_waits_for_the_boot_limit() {
        let v = run((0..130).map(|_| Some(beat(0, 0, false))));
        assert_eq!(v[119], Verdict::Healthy);
        assert_eq!(
            v[120],
            Verdict::Frozen {
                quiet: 120.0,
                world: false
            }
        );
    }

    #[test]
    fn a_heartbeat_no_longer_written_freezes_too() {
        let v = run((0..40).map(|i| (i < 3).then(|| beat(i * 30, 0, true))));
        assert_eq!(v[31], Verdict::Healthy);
        assert_eq!(
            v[32],
            Verdict::Frozen {
                quiet: 30.0,
                world: true
            }
        );
    }

    #[test]
    fn frames_coming_back_is_healthy_again() {
        let mut b: Vec<_> = (0..40).map(|_| Some(beat(5, 0, true))).collect();
        b.push(Some(beat(6, 0, true)));
        let v = run(b);
        assert!(matches!(v[39], Verdict::Frozen { .. }));
        assert_eq!(v[40], Verdict::Healthy);
    }

    #[test]
    fn a_new_game_starts_afresh() {
        let mut t = Tracker::default();
        let l = Limits::default();
        assert!(matches!(
            t.look(100.0, Some(&beat(5, 0, true)), &l),
            Verdict::Healthy
        ));
        assert!(matches!(
            t.look(200.0, Some(&beat(5, 0, true)), &l),
            Verdict::Frozen { .. }
        ));
        let other = Beat {
            pid: 8,
            ..beat(0, 0, false)
        };
        assert_eq!(t.look(201.0, Some(&other), &l), Verdict::Healthy);
        assert_eq!(t.pid(), 8);
    }

    #[test]
    fn no_heartbeat_at_all_waits_then_says_so_once_known() {
        let mut t = Tracker::default();
        let l = Limits::default();
        assert_eq!(t.look(10.0, None, &l), Verdict::Waiting);
        assert_eq!(t.look(180.0, None, &l), Verdict::NoBeat);
    }

    #[test]
    fn limits_read_the_switches_and_keep_their_order() {
        assert_eq!(Limits::from(None, None), Limits::default());
        let l = Limits::from(Some("45"), Some("20"));
        assert_eq!((l.freeze, l.boot, l.busy), (45.0, 180.0, 45.0));
        assert_eq!(
            Limits::from(Some("1"), Some("x")),
            Limits::default(),
            "under 5 s refused"
        );
    }
}
