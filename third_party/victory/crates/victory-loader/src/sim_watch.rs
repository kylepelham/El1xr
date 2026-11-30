//! (El1xr, physdetach #470) `VICTORY_SIM_STEP_WATCH=1` (Live, diagnostic,
//! nothing visible): once a second, one line of the title's game timer
//! against the wall clock.
//!
//! game_scarlett_master.exe 1.0.2.1: the game timer is +0xabbef40, stepped
//! once a frame by +0x2226040 (see `sim_step`): `+0` game time in ms (u32,
//! scaled and clipped), `+4` frames (u32), `+0xc` the last step in seconds
//! (f32). The line: `sim step watch: wall_ms=<since last> game_ms=<since
//! last> frames=<since last> speed=<game/wall> fps=<frames/wall s>
//! step_s=<last> step_avg_s=<game s/frames>`. Speed 1.0 is real time; 2.0
//! fast-forward; under 1.0 slow motion.

#[cfg(windows)]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// The game timer.
pub const TIMER: usize = 0xabbef40;

/// One reading of the timer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    pub game_ms: u32,
    pub frames: u32,
    pub step_s: f32,
}

/// The line for two readings `wall_ms` apart.
pub fn line(before: Reading, after: Reading, wall_ms: f64) -> String {
    let game_ms = after.game_ms.wrapping_sub(before.game_ms);
    let frames = after.frames.wrapping_sub(before.frames);
    let speed = if wall_ms > 0.0 {
        f64::from(game_ms) / wall_ms
    } else {
        0.0
    };
    let fps = if wall_ms > 0.0 {
        f64::from(frames) * 1000.0 / wall_ms
    } else {
        0.0
    };
    let avg = if frames > 0 {
        f64::from(game_ms) / 1000.0 / f64::from(frames)
    } else {
        0.0
    };
    format!(
        "sim step watch: wall_ms={wall_ms:.0} game_ms={game_ms} frames={frames} speed={speed:.3} fps={fps:.1} step_s={:.4} step_avg_s={avg:.4}",
        after.step_s
    )
}

/// Reads the timer of the image at `base`.
///
/// # Safety
/// The title's image of at least `TIMER + 0x10` bytes is mapped at `base`.
#[cfg(windows)]
pub unsafe fn read(base: usize) -> Reading {
    let at = base + TIMER;
    // SAFETY: title data inside the mapped image; racy reads of words the
    // title writes, each whole.
    unsafe {
        Reading {
            game_ms: (at as *const u32).read_volatile(),
            frames: ((at + 4) as *const u32).read_volatile(),
            step_s: ((at + 0xc) as *const f32).read_volatile(),
        }
    }
}

#[cfg(windows)]
static BASE: AtomicUsize = AtomicUsize::new(0);
#[cfg(windows)]
static STARTED: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
fn on() -> bool {
    victory_core::settings::get("VICTORY_SIM_STEP_WATCH").is_some_and(|v| v.trim() == "1")
}

#[cfg(windows)]
fn changed(v: &str) {
    if v.trim() == "1" && !STARTED.swap(true, Ordering::Relaxed) {
        let base = BASE.load(Ordering::Relaxed);
        std::thread::Builder::new()
            .name("sim step watch".into())
            .spawn(move || {
                // SAFETY: `arm`'s image, mapped for the run.
                let mut last = (std::time::Instant::now(), unsafe { read(base) });
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    // SAFETY: `arm`'s image, mapped for the run.
                    let now = (std::time::Instant::now(), unsafe { read(base) });
                    if on() {
                        let wall = now.0.duration_since(last.0).as_secs_f64() * 1000.0;
                        tracing::info!("{}", line(last.1, now.1, wall));
                    }
                    last = now;
                }
            })
            .ok();
    }
}

/// Keeps the title's image and starts the watch when the setting is (or
/// becomes) 1.
///
/// # Safety
/// The image of `size` bytes at `base` is the title's and stays mapped.
#[cfg(windows)]
pub unsafe fn arm(base: usize, size: usize) {
    if TIMER + 0x10 > size {
        return;
    }
    BASE.store(base, Ordering::Relaxed);
    if on() {
        changed("1");
    }
    victory_core::settings::on_change("VICTORY_SIM_STEP_WATCH", changed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line() {
        let a = Reading {
            game_ms: 1000,
            frames: 10,
            step_s: 0.0333,
        };
        let b = Reading {
            game_ms: 3000,
            frames: 70,
            step_s: 0.0333,
        };
        let l = line(a, b, 1000.0);
        assert!(
            l.contains("game_ms=2000 frames=60 speed=2.000 fps=60.0"),
            "{l}"
        );
        assert!(l.contains("step_avg_s=0.0333"), "{l}");
        let wrap = line(
            Reading {
                game_ms: u32::MAX - 9,
                ..a
            },
            Reading { game_ms: 10, ..a },
            20.0,
        );
        assert!(wrap.contains("game_ms=20 frames=0 speed=1.000"), "{wrap}");
    }
}
