//! Where the HUD-less colour is copied against the title's interface
//! composite on Series X: one triangle, pixel program `a78d088fa55aa495`
//! (vertex `0602c2384acbb3b2`), the last draw into the presented texture
//! (Lidrial/VIctory-LITE-DLSS `8bba97fa` by readmet3xt-lab; scout r24 item
//! 14). DLSS-G's HUD-less input must be the picture without the interface,
//! so the copy has to land before that draw.
//!
//! Always (with `VICTORY_CAMERA_CAPTURE=1`): each frame notes where our copy
//! point ran (the UI blit or the first Scaleform draw, `draw::camera_tap`)
//! and whether the composite drew before or after it, and into the scene's
//! target; a line `fg hudless order: ...` every [`EVERY`] frames.
//!
//! `VICTORY_FG_HUDLESS_AT_COMPOSITE=1` (live, off by default; needs
//! `VICTORY_CAMERA_HUDLESS=1` to be tagged): the copy is taken in front of
//! the composite instead, and the earlier points take none.

use std::sync::Mutex;

/// The composite's pixel program (`Shader::hash`).
pub const COMPOSITE_PS: &str = "a78d088fa55aa495";
/// Frames between two `fg hudless order` lines.
const EVERY: u64 = 300;

pub(crate) fn at_composite() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_FG_HUDLESS_AT_COMPOSITE");
    ON.get_bool()
}

/// One frame's order.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Frame {
    /// Our copy point ran (before the composite if `composite` is still false then).
    pub point: bool,
    pub point_before_composite: bool,
    pub composite: bool,
    /// The composite drew into the target the scene reached output size in.
    pub composite_on_scene: bool,
}

/// Counts over frames.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Counts {
    pub frames: u64,
    pub composite: u64,
    pub composite_on_scene: u64,
    pub point_before: u64,
    pub point_after: u64,
    pub no_point: u64,
}

impl Counts {
    pub(crate) fn add(&mut self, f: Frame) {
        self.frames += 1;
        self.composite += u64::from(f.composite);
        self.composite_on_scene += u64::from(f.composite_on_scene);
        match (f.point, f.point_before_composite) {
            (false, _) => self.no_point += 1,
            (true, true) => self.point_before += 1,
            (true, false) => self.point_after += 1,
        }
    }
}

struct State {
    frame: u64,
    now: Frame,
    counts: Counts,
}

static STATE: Mutex<State> = Mutex::new(State {
    frame: u64::MAX,
    now: Frame {
        point: false,
        point_before_composite: false,
        composite: false,
        composite_on_scene: false,
    },
    counts: Counts {
        frames: 0,
        composite: 0,
        composite_on_scene: 0,
        point_before: 0,
        point_after: 0,
        no_point: 0,
    },
});

fn with(frame: u64, f: impl FnOnce(&mut Frame)) {
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if s.frame != frame {
        if s.frame != u64::MAX {
            let done = s.now;
            s.counts.add(done);
            if s.counts.frames >= EVERY {
                let c = std::mem::take(&mut s.counts);
                tracing::info!(
                    frames = c.frames,
                    composite = c.composite,
                    composite_on_scene = c.composite_on_scene,
                    point_before_composite = c.point_before,
                    point_after_composite = c.point_after,
                    no_point = c.no_point,
                    at_composite = at_composite(),
                    "fg hudless order: our HUD-less copy point against the interface composite a78d088fa55aa495"
                );
            }
        }
        s.frame = frame;
        s.now = Frame::default();
    }
    f(&mut s.now);
}

/// Our copy point (UI blit or first Scaleform draw) ran in `frame`.
pub(crate) fn note_point(frame: u64) {
    with(frame, |f| {
        if !f.point {
            f.point = true;
            f.point_before_composite = !f.composite;
        }
    });
}

/// The composite drew in `frame`, into the scene's target or not.
pub(crate) fn note_composite(frame: u64, on_scene: bool) {
    with(frame, |f| {
        f.composite = true;
        f.composite_on_scene |= on_scene;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_counted_by_order() {
        let mut c = Counts::default();
        c.add(Frame {
            point: true,
            point_before_composite: true,
            composite: true,
            composite_on_scene: true,
        });
        c.add(Frame {
            point: true,
            point_before_composite: false,
            composite: true,
            composite_on_scene: false,
        });
        c.add(Frame::default());
        assert_eq!(
            c,
            Counts {
                frames: 3,
                composite: 2,
                composite_on_scene: 1,
                point_before: 1,
                point_after: 1,
                no_point: 1
            }
        );
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live(
            "VICTORY_FG_HUDLESS_AT_COMPOSITE",
            "1",
            at_composite,
            false,
            true,
        );
    }
}
