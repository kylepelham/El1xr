//! Motion: short ease-out transitions keyed on state, so nothing repaints while
//! nothing moves. Hovers are eased from the time they changed (the window asks
//! for frames only while one is moving), so a clickable element keeps its id.
//! Selection and view changes bump a sequence number carried by the id of an
//! animated layer, which restarts its animation once.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{Animation, SharedString};

pub const FAST: Duration = Duration::from_millis(140);
pub const MEDIUM: Duration = Duration::from_millis(200);

pub fn ease_out(t: f32) -> f32 {
    1. - (1. - t).powi(3)
}

pub fn anim(d: Duration) -> Animation {
    Animation::new(d).with_easing(ease_out)
}

#[derive(Clone, Copy, Default)]
pub struct Slide {
    pub from: usize,
    pub to: usize,
    pub seq: u32,
}

#[derive(Default)]
pub struct Motion {
    hovers: HashMap<SharedString, (bool, Instant)>,
    slides: HashMap<SharedString, Slide>,
    pub pressed: bool,
    /// Bumped on every change of view or section, for their enter transition.
    pub view_seq: u32,
    /// Bumped on every change of settings section.
    pub section_seq: u32,
}

impl Motion {
    /// How far `id` is toward its hovered look, 0 to 1, eased.
    pub fn hover_amount(&self, id: &SharedString) -> f32 {
        let Some((on, since)) = self.hovers.get(id) else { return 0. };
        let t = ease_out((since.elapsed().as_secs_f32() / FAST.as_secs_f32()).min(1.));
        if *on { t } else { 1. - t }
    }

    /// Records a hover change; true when it changed.
    pub fn set_hover(&mut self, id: SharedString, on: bool) -> bool {
        if self.hovers.get(&id).is_some_and(|(o, _)| *o == on) {
            return false;
        }
        self.hovers.insert(id, (on, Instant::now()));
        true
    }

    /// Whether a hover is still easing: the window then asks for another frame.
    pub fn moving(&self) -> bool {
        self.hovers.values().any(|(_, since)| since.elapsed() < FAST)
    }

    /// The slide of choice `key`, now at `selected`.
    pub fn slide(&self, key: &SharedString, selected: usize) -> Slide {
        match self.slides.get(key) {
            Some(s) if s.to == selected => *s,
            _ => Slide { from: selected, to: selected, seq: 0 },
        }
    }

    pub fn start_slide(&mut self, key: SharedString, from: usize, to: usize) {
        let seq = self.slides.get(&key).map_or(0, |s| s.seq) + 1;
        self.slides.insert(key, Slide { from, to, seq });
    }
}
