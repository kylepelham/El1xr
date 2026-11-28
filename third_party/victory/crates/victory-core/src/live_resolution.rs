//! (El1xr) Resolution, upscaler and quality applied while the title runs
//! (`VICTORY_LIVE_RESOLUTION=1`; off without it).
//!
//! The title computes its render size once, at start: its init system
//! +0x26192a0 hands the settings' output size to +0x1de4030, the one writer
//! of the render size (+0x99fecf8/+0x99fecfc), which asks the upscaler
//! (+0x7e92f0, FidelityFX's +0x28ef680) and sizes its targets from it. Its
//! passes read that size again every frame (FidelityFX's own dispatch sizes
//! its groups from it, +0x28efd34). So with the switch the title starts at
//! FidelityFX scale 1.0, its targets as large as the output (DLAA's size, the
//! allocation), and the size a mode asks for is written into the render size
//! between frames: the title then draws a sub-rectangle of its targets, and
//! the upscale (DLSS or the stretch) reads that sub-rectangle.
//!
//! The output size is not changed live: +0xd8c3a0, what the title calls when
//! the height changes, only posts an event with the screen size (hash
//! 0x32b9b38f, through +0xd8f300); nothing reallocates the targets. A live
//! resolution is the target the render size is planned from; the output
//! stays the one the title started at, and the chosen one is the output at
//! the next start.

use crate::render_plan::{self, Quality};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

/// The switch.
pub const SWITCH: &str = "VICTORY_LIVE_RESOLUTION";

/// `VICTORY_LIVE_RESOLUTION=1`.
pub fn enabled() -> bool {
    std::env::var(SWITCH).is_ok_and(|v| v.trim() == "1")
}

/// What renders: no upscale (the target itself), the stretch, or DLSS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Upscaler {
    Off,
    Stretch,
    Dlss,
}

impl Upscaler {
    /// `VICTORY_UPSCALE`'s value: anything but `stretch` and `dlss` is off.
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "stretch" => Self::Stretch,
            "dlss" => Self::Dlss,
            _ => Self::Off,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Stretch => "stretch",
            Self::Dlss => "dlss",
        }
    }
}

/// One choice of the three settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Choice {
    /// The resolution chosen (the target the render size is planned from).
    pub target: (u32, u32),
    pub upscaler: Upscaler,
    pub quality: Quality,
}

impl Choice {
    /// From the settings' values; `native` asks `native` for the monitor.
    /// An unknown or unset resolution is the title's output.
    pub fn from_values(
        resolution: Option<&str>,
        upscale: Option<&str>,
        quality: Option<&str>,
        started: (u32, u32),
        native: impl FnOnce() -> Option<(u32, u32)>,
    ) -> Self {
        let target = resolution
            .filter(|r| !r.trim().is_empty())
            .and_then(|r| render_plan::parse_resolution(r, native))
            .unwrap_or(started);
        let quality = quality
            .and_then(render_plan::quality)
            .unwrap_or_else(|| render_plan::quality(render_plan::DEFAULT_QUALITY).unwrap());
        Self {
            target,
            upscaler: Upscaler::parse(upscale.unwrap_or("off")),
            quality,
        }
    }
}

/// The render size for `choice` inside targets of `alloc`: the mode's size
/// of the target (the target itself with no upscale), from the allocation
/// when the target does not fit in it. Even, never larger than `alloc`.
pub fn render_for(alloc: (u32, u32), choice: &Choice) -> (u32, u32) {
    let fits = choice.target.0 <= alloc.0 && choice.target.1 <= alloc.1;
    let target = if fits { choice.target } else { alloc };
    let scale = match choice.upscaler {
        Upscaler::Off => 1.0,
        Upscaler::Stretch | Upscaler::Dlss => choice.quality.scale,
    };
    let (_, (w, h)) = render_plan::render_scale(target, scale);
    (w.min(alloc.0) & !1, h.min(alloc.1) & !1)
}

/// The log line the operator greps.
pub fn line(
    output: (u32, u32),
    render: (u32, u32),
    choice: &Choice,
    frame: u64,
    stall_ms: f64,
) -> String {
    format!(
        "live resolution: output={}x{} render={}x{} upscaler={} quality={} applied_frame={frame} stall_ms={stall_ms:.2}",
        output.0,
        output.1,
        render.0,
        render.1,
        choice.upscaler.name(),
        choice.quality.label.to_ascii_lowercase().replace(' ', "_"),
    )
}

/// The title's render size, as two `u32`s in its data (0: not armed).
static SLOT: AtomicUsize = AtomicUsize::new(0);
static ARMED: AtomicBool = AtomicBool::new(false);
static DIRTY: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, Default)]
struct State {
    /// The title's output, and the size its targets were made at.
    output: (u32, u32),
    alloc: (u32, u32),
    pending: Option<(Choice, (u32, u32))>,
    /// The size written and the choice it came from.
    written: Option<(Choice, (u32, u32))>,
    /// The size each upscale reads: what the frame it upscales was drawn at.
    current: Option<(u32, u32)>,
    /// Written at the last upscale: in effect from the next one.
    next: Option<(Choice, (u32, u32))>,
    frame: u64,
}

static STATE: Mutex<State> = Mutex::new(State {
    output: (0, 0),
    alloc: (0, 0),
    pending: None,
    written: None,
    current: None,
    next: None,
    frame: 0,
});

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Arms live changes: `slot` is the address of the title's render size (two
/// aligned, writable `u32`s), `output` its output and `alloc` the size its
/// targets are made at.
///
/// # Safety
/// `slot` stays mapped, aligned and writable for the run.
pub unsafe fn arm(slot: usize, output: (u32, u32), alloc: (u32, u32)) {
    let mut s = state();
    s.output = output;
    s.alloc = alloc;
    SLOT.store(slot, Ordering::Relaxed);
    ARMED.store(true, Ordering::Release);
}

/// Whether [`arm`] ran (the rows are live).
pub fn armed() -> bool {
    ARMED.load(Ordering::Acquire)
}

/// Asks for `choice`; it is written at the next upscale (between frames).
/// Returns the render size it gives, `None` when not armed.
pub fn request(choice: Choice) -> Option<(u32, u32)> {
    if !armed() {
        return None;
    }
    let mut s = state();
    let render = render_for(s.alloc, &choice);
    s.pending = Some((choice, render));
    DIRTY.store(true, Ordering::Release);
    Some(render)
}

/// What one upscale reads: the size its frame was drawn at, whether it is
/// the first at a new size (history reset), and the line to log after it.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub render: Option<(u32, u32)>,
    pub first_at_new: Option<Applied>,
}

/// A change that took effect at this upscale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Applied {
    pub output: (u32, u32),
    pub render: (u32, u32),
    pub choice: Choice,
    pub frame: u64,
}

impl Applied {
    pub fn line(&self, stall_ms: f64) -> String {
        line(self.output, self.render, &self.choice, self.frame, stall_ms)
    }
}

/// Reads and writes the title's render size.
pub trait Slot {
    fn read(&self) -> (u32, u32);
    fn write(&self, size: (u32, u32));
}

struct Title(usize);

impl Slot for Title {
    fn read(&self) -> (u32, u32) {
        // SAFETY: `arm`'s promise: two aligned u32s, mapped for the run.
        unsafe {
            let p = self.0 as *const AtomicU32;
            (
                (*p).load(Ordering::Relaxed),
                (*p.add(1)).load(Ordering::Relaxed),
            )
        }
    }

    fn write(&self, (w, h): (u32, u32)) {
        // SAFETY: as `read`; the title's data is writable.
        unsafe {
            let p = self.0 as *const AtomicU32;
            (*p).store(w, Ordering::Relaxed);
            (*p.add(1)).store(h, Ordering::Relaxed);
        }
    }
}

/// Called at each upscale the title dispatches (once a frame, after its
/// passes): the frame now upscaled keeps the size it was drawn at; a pending
/// change is written for the next frame. A size the title wrote back over
/// ours (its start-up path ran again) is written again.
pub fn on_upscale() -> Frame {
    if !armed() {
        return Frame {
            render: None,
            first_at_new: None,
        };
    }
    step(
        &Title(SLOT.load(Ordering::Relaxed)),
        &mut state(),
        DIRTY.swap(false, Ordering::AcqRel),
    )
}

fn step(slot: &dyn Slot, s: &mut State, dirty: bool) -> Frame {
    s.frame += 1;
    let mut first_at_new = None;
    if let Some((choice, render)) = s.next.take() {
        s.current = Some(render);
        first_at_new = Some(Applied {
            output: s.output,
            render,
            choice,
            frame: s.frame,
        });
    }
    let render = s.current;
    if dirty && let Some(p) = s.pending.take() {
        slot.write(p.1);
        s.written = Some(p);
        s.next = Some(p);
    } else if let Some(w) = s.written
        && s.next.is_none()
        && slot.read() != w.1
    {
        // The title wrote its own size again: ours back, from the next frame.
        slot.write(w.1);
        s.next = Some(w);
    }
    Frame {
        render,
        first_at_new,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render_plan::{MODES, QUALITIES, quality};
    use std::cell::Cell;

    fn choice(target: (u32, u32), up: Upscaler, q: &str) -> Choice {
        Choice {
            target,
            upscaler: up,
            quality: quality(q).unwrap(),
        }
    }

    /// Every resolution by every quality and upscaler, in targets of every
    /// output size: an even size, never larger than the allocation.
    #[test]
    fn every_resolution_and_quality_is_even_and_fits() {
        for alloc in MODES {
            for target in MODES {
                for q in QUALITIES {
                    for up in [Upscaler::Off, Upscaler::Stretch, Upscaler::Dlss] {
                        let c = choice(target, up, q);
                        let (w, h) = render_for(alloc, &c);
                        assert!(
                            w % 2 == 0 && h % 2 == 0,
                            "{alloc:?} {target:?} {q} {up:?}: {w}x{h}"
                        );
                        assert!(
                            w <= alloc.0 && h <= alloc.1,
                            "{alloc:?} {target:?} {q} {up:?}: {w}x{h}"
                        );
                        assert!(w >= 2 && h >= 2);
                    }
                }
            }
        }
    }

    #[test]
    fn the_sizes_are_the_plans() {
        let alloc = (3840, 2160);
        let at = |t, up, q| render_for(alloc, &choice(t, up, q));
        assert_eq!(at((3840, 2160), Upscaler::Dlss, "quality"), (2560, 1440));
        assert_eq!(
            at((3840, 2160), Upscaler::Dlss, "performance"),
            (1920, 1080)
        );
        assert_eq!(at((3840, 2160), Upscaler::Dlss, "dlaa"), (3840, 2160));
        assert_eq!(at((3840, 2160), Upscaler::Off, "performance"), (3840, 2160));
        assert_eq!(at((2560, 1440), Upscaler::Stretch, "quality"), (1706, 960));
        assert_eq!(at((2560, 1440), Upscaler::Off, "quality"), (2560, 1440));
        // A target larger than the allocation plans from the allocation.
        assert_eq!(
            render_for(
                (2560, 1440),
                &choice((3840, 2160), Upscaler::Dlss, "quality")
            ),
            (1706, 960)
        );
        assert_eq!(
            render_for(
                (2560, 1440),
                &choice((3840, 2160), Upscaler::Off, "quality")
            ),
            (2560, 1440)
        );
    }

    #[test]
    fn values_parse_into_a_choice() {
        let c = Choice::from_values(
            Some("2560x1440"),
            Some("DLSS"),
            Some("performance"),
            (3840, 2160),
            || None,
        );
        assert_eq!(c, choice((2560, 1440), Upscaler::Dlss, "performance"));
        let c = Choice::from_values(Some("native"), None, None, (3840, 2160), || {
            Some((2560, 1440))
        });
        assert_eq!(c, choice((2560, 1440), Upscaler::Off, "quality"));
        let c = Choice::from_values(Some(""), Some("fsr"), Some("x"), (1920, 1080), || {
            panic!("not asked")
        });
        assert_eq!(c, choice((1920, 1080), Upscaler::Off, "quality"));
        assert_eq!(
            line(
                (3840, 2160),
                (1920, 1080),
                &choice((3840, 2160), Upscaler::Dlss, "ultra_performance"),
                42,
                3.456
            ),
            "live resolution: output=3840x2160 render=1920x1080 upscaler=dlss quality=ultra_performance applied_frame=42 stall_ms=3.46"
        );
    }

    struct Fake(Cell<(u32, u32)>, Cell<u32>);

    impl Slot for Fake {
        fn read(&self) -> (u32, u32) {
            self.0.get()
        }
        fn write(&self, size: (u32, u32)) {
            self.0.set(size);
            self.1.set(self.1.get() + 1);
        }
    }

    /// A change is written at one upscale and read from the next; the frame
    /// between keeps the size it was drawn at; the title writing its own size
    /// again gets ours back.
    #[test]
    fn a_change_lands_between_frames() {
        let slot = Fake(Cell::new((3840, 2160)), Cell::new(0));
        let mut s = State {
            output: (3840, 2160),
            alloc: (3840, 2160),
            ..State::default()
        };
        let f = step(&slot, &mut s, false);
        assert_eq!((f.render, f.first_at_new), (None, None));
        let c = choice((3840, 2160), Upscaler::Dlss, "performance");
        s.pending = Some((c, render_for(s.alloc, &c)));
        let f = step(&slot, &mut s, true);
        assert_eq!(f.render, None, "this frame was drawn at the title's size");
        assert_eq!(slot.0.get(), (1920, 1080), "written for the next frame");
        let f = step(&slot, &mut s, false);
        assert_eq!(f.render, Some((1920, 1080)));
        let a = f.first_at_new.unwrap();
        assert_eq!((a.render, a.frame), ((1920, 1080), 3));
        let f = step(&slot, &mut s, false);
        assert_eq!((f.render, f.first_at_new), (Some((1920, 1080)), None));
        assert_eq!(slot.1.get(), 1, "one write a change");
        // The title's start-up path ran again: ours is written back.
        slot.0.set((3840, 2160));
        step(&slot, &mut s, false);
        assert_eq!((slot.0.get(), slot.1.get()), ((1920, 1080), 2));
        let f = step(&slot, &mut s, false);
        assert!(f.first_at_new.is_some(), "a history reset after it");
        // Two requests before an upscale: the last one wins, one write.
        let q = choice((3840, 2160), Upscaler::Dlss, "quality");
        s.pending = Some((q, render_for(s.alloc, &q)));
        step(&slot, &mut s, true);
        assert_eq!((slot.0.get(), slot.1.get()), ((2560, 1440), 3));
    }

    #[test]
    fn nothing_happens_unarmed() {
        assert!(!armed());
        assert_eq!(
            request(choice((3840, 2160), Upscaler::Dlss, "quality")),
            None
        );
        assert_eq!(on_upscale().render, None);
    }
}
