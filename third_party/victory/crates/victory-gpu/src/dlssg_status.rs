//! What DLSS-G is doing, for the overlay's Frame gen row and the menu's
//! frame generation help line: the multiplier and the frames shown against
//! the real ones (the game's own counters count real frames only), or why
//! it is not generating. Published by `dlssg.rs` once a second.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// One second of DLSS-G.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Status {
    /// Generating for most of the second.
    pub on: bool,
    /// `2x`..`6x` or `dynamic`.
    pub mult: String,
    pub shown_fps: f64,
    pub real_fps: f64,
    /// Why it is paused (empty while generating).
    pub why: String,
}

static STATUS: Mutex<Option<Status>> = Mutex::new(None);
/// Why the proxy swap chain was not made (`VICTORY_FRAME_GEN=dlss` asked).
static NOT_STARTED: Mutex<Option<String>> = Mutex::new(None);
/// The device's most frames shown per real one (0: not known) and Dynamic
/// MFG support, for the menu's multiplier choices.
static DEVICE_MAX_MULT: AtomicU32 = AtomicU32::new(0);
static DYNAMIC_OK: AtomicBool = AtomicBool::new(false);

/// The longest reason the menu's help line shows.
const WHY_CHARS: usize = 56;

pub(crate) fn publish(status: Status) {
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = Some(status);
}

pub(crate) fn not_started(why: &str) {
    *NOT_STARTED.lock().unwrap_or_else(|e| e.into_inner()) = Some(why.to_owned());
}

pub(crate) fn set_caps(max_generated: u32, dynamic_ok: bool) {
    if max_generated > 0 {
        DEVICE_MAX_MULT.store(max_generated + 1, Ordering::Relaxed);
    }
    DYNAMIC_OK.store(dynamic_ok, Ordering::Relaxed);
}

/// The most frames the card shows per real one (2 to 6), `None` before
/// DLSS-G has read it.
pub(crate) fn device_max_mult() -> Option<u32> {
    Some(DEVICE_MAX_MULT.load(Ordering::Relaxed)).filter(|&m| m >= 2)
}

pub(crate) fn dynamic_ok() -> bool {
    DYNAMIC_OK.load(Ordering::Relaxed)
}

/// Frames shown per second for `real` real ones of which `generating` had
/// DLSS-G on at `mult` frames each.
pub(crate) fn shown(real: u64, generating: u64, mult: u32, secs: f64) -> f64 {
    let frames = generating * u64::from(mult) + real.saturating_sub(generating);
    frames as f64 / secs.max(1e-3)
}

/// The longest reason the overlay shows (it sizes itself to its widest row).
const OVERLAY_WHY_CHARS: usize = 40;

fn short(why: &str) -> String {
    clip(why, WHY_CHARS)
}

fn clip(why: &str, chars: usize) -> String {
    if why.chars().count() <= chars {
        return why.to_owned();
    }
    let cut: String = why.chars().take(chars - 3).collect();
    format!("{cut}...")
}

/// The menu's line: `DLSS 4x: 88 shown / 22 real fps`, `DLSS paused: <why>`
/// or `DLSS off: <why>`; `None` when frame generation was not asked for.
pub(crate) fn line_of(
    status: Option<&Status>,
    not_started: Option<&str>,
    max: Option<u32>,
) -> Option<String> {
    let card = max.map_or(String::new(), |m| format!(" (card max {m}x)"));
    match (status, not_started) {
        (Some(s), _) if s.on => Some(format!(
            "DLSS {}: {:.0} shown / {:.0} real fps{card}",
            s.mult, s.shown_fps, s.real_fps
        )),
        (Some(s), _) => Some(format!("DLSS paused: {}", short(&s.why))),
        (None, Some(why)) => Some(format!("DLSS off: {}", short(why))),
        (None, None) => None,
    }
}

/// What the overlay shows about frame generation.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Overlay {
    /// Frames shown per rendered one (`factor`, from DLSS-G's last second)
    /// at the multiplier `mult` (`4x`, `dynamic`).
    Generating { mult: String, factor: f64 },
    /// Asked for but not generating: `paused - <why>` or `off - <why>`.
    Off(String),
}

pub(crate) fn overlay_of(status: Option<&Status>, not_started: Option<&str>) -> Option<Overlay> {
    match (status, not_started) {
        (Some(s), _) if s.on => Some(Overlay::Generating {
            mult: s.mult.clone(),
            factor: if s.real_fps > 0.0 { (s.shown_fps / s.real_fps).max(1.0) } else { 1.0 },
        }),
        (Some(s), _) => Some(Overlay::Off(format!("paused - {}", clip(&s.why, OVERLAY_WHY_CHARS)))),
        (None, Some(why)) => Some(Overlay::Off(format!("off - {}", clip(why, OVERLAY_WHY_CHARS)))),
        (None, None) => None,
    }
}

pub(crate) fn line() -> Option<String> {
    let status = STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let why = NOT_STARTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    line_of(status.as_ref(), why.as_deref(), device_max_mult())
}

pub(crate) fn overlay() -> Option<Overlay> {
    let status = STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let why = NOT_STARTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    overlay_of(status.as_ref(), why.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shown_frames_count_the_generated_ones() {
        assert_eq!(shown(22, 22, 4, 1.0), 88.0);
        assert_eq!(shown(20, 10, 2, 1.0), 30.0);
        assert_eq!(shown(20, 0, 6, 2.0), 10.0);
    }

    #[test]
    fn the_lines_say_what_is_shown_or_why_not() {
        let on = Status {
            on: true,
            mult: "4x".into(),
            shown_fps: 88.0,
            real_fps: 22.0,
            why: String::new(),
        };
        assert_eq!(
            line_of(Some(&on), None, Some(6)).unwrap(),
            "DLSS 4x: 88 shown / 22 real fps (card max 6x)"
        );
        assert_eq!(
            overlay_of(Some(&on), None),
            Some(Overlay::Generating { mult: "4x".into(), factor: 4.0 })
        );
        let paused = Status {
            why: "no upscale and no camera depth/motion tagged this frame (camera not valid: no velocity pass)".into(),
            ..Status::default()
        };
        let l = line_of(Some(&paused), None, None).unwrap();
        assert!(
            l.starts_with("DLSS paused: no upscale") && l.ends_with("...") && l.len() <= 76,
            "{l}"
        );
        let Some(Overlay::Off(o)) = overlay_of(Some(&paused), None) else { panic!() };
        assert!(o.starts_with("paused - no upscale") && o.chars().count() <= 49, "{o}");
        let off = line_of(None, Some("Streamline not loaded"), None).unwrap();
        assert_eq!(off, "DLSS off: Streamline not loaded");
        assert_eq!(overlay_of(None, Some("x")), Some(Overlay::Off("off - x".into())));
        assert_eq!(line_of(None, None, None), None);
        assert_eq!(overlay_of(None, None), None);
    }
}
