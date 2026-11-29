//! (El1xr) Resolution, upscaler and quality applied while the title runs
//! (`VICTORY_LIVE_RESOLUTION=1`; off without it).
//!
//! The title computes its render size once, at start: its init system
//! +0x26192a0 hands the settings' output size to +0x1de4030, the one writer
//! of the render size (+0x99fecf8/+0x99fecfc), which asks the upscaler
//! (+0x7e92f0, FidelityFX's +0x28ef680) and sizes its targets from it. Its
//! passes read that size again every frame (FidelityFX's own dispatch sizes
//! its groups from it, +0x28efd34). So with the switch the title starts at
//! [`START_QUALITY`]'s scale whatever the mode (its targets at that size: the
//! allocation), and the size a mode asks for is written into the render size
//! between frames: the title then draws a sub-rectangle of its targets, and
//! the upscale (DLSS or the stretch) reads that sub-rectangle. A mode larger
//! than the allocation (DLAA, Off) renders at the allocation.
//!
//! Not scale 1.0: with the FidelityFX upscaler at a 3840x2160 output the
//! title's heap runs out at boot (title+0x2219620, its out-of-memory `int3`,
//! on a 0x1fe0000-byte 3840x2176 target made by +0x1ebc1e0; train_b5ab
//! 05_lr). The FSR 4 "maxUpscaleSize must be 1920x1080" line before it is
//! the title's FSR refusing any output but 1080p, in the restart path too;
//! the upscale is ours either way.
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

/// The rows that are live with the switch.
pub const ROWS: [&str; 3] = [
    "VICTORY_RESOLUTION",
    "VICTORY_UPSCALE",
    "VICTORY_UPSCALE_QUALITY",
];

/// The quality whose scale the title starts at: the largest the restart
/// path has run with (its targets fit the title's memory at 4K).
pub const START_QUALITY: &str = "quality";

/// The switch that enlarges the title's render target heap, arena 2 (`victory_loader::title_heap`).
pub const HEAP_SWITCH: &str = "VICTORY_TITLE_HEAP_EXTRA_MB";

/// The heap extra from which the title starts at its whole output (scale 1.0)
/// with an upscaler: DLAA and Off live at the full output.
pub const FULL_MIN_MB: u64 = 1024;

/// `VICTORY_TITLE_HEAP_EXTRA_MB`'s value in MiB: `None` unset, 0 or not a number.
pub fn heap_extra_mb(value: Option<&str>) -> Option<u64> {
    value?.trim().parse().ok().filter(|&n| n > 0)
}

/// The switch that enlarges the title's pool of pages for aliased render
/// targets (`victory_loader::target_pool`).
pub const POOL_SWITCH: &str = "VICTORY_TITLE_TARGET_POOL_MB";

/// The pool from which a 3840x2160 render's largest group of targets fits
/// (1293 MiB, rounded up to the next 64 MiB).
pub const POOL_MIN_MB: u64 = 1344;

/// Whether the heap and the target pool are large enough for targets at the
/// whole output (both switches set).
pub fn full_allocation(heap_value: Option<&str>, pool_value: Option<&str>) -> bool {
    let pool = pool_value.and_then(|v| v.trim().parse::<u64>().ok());
    heap_extra_mb(heap_value).is_some_and(|mb| mb >= FULL_MIN_MB)
        && pool.is_some_and(|mb| mb >= POOL_MIN_MB)
}

/// The FidelityFX scale the title starts at for `output`, and the size its
/// targets are then made at (the allocation), as the title computes it:
/// the whole output with `full` ([`full_allocation`]), else Quality's.
pub fn start_scale(output: (u32, u32), full: bool) -> (f32, (u32, u32)) {
    if full {
        return (1.0, output);
    }
    let q = render_plan::quality(START_QUALITY).unwrap();
    let (scale, _) = render_plan::render_scale(output, q.scale);
    (scale, render_plan::title_render_size(output, scale))
}

/// The NGX mode for `q` at `render` of `target`: DLAA's needs the whole
/// target; below it (the allocation caps it), Quality's.
pub fn ngx_for(q: &Quality, render: (u32, u32), target: (u32, u32)) -> u32 {
    if q.scale >= 1.0 && render != target {
        render_plan::quality(START_QUALITY).unwrap().ngx
    } else {
        q.ngx
    }
}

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

/// `VICTORY_LIVE_RES_FIT=1` (read at [`arm`]): the size of a mode is the
/// mode's share of the target, capped at the allocation ([`render_fit`]),
/// the NGX mode follows the share of the output drawn ([`ngx_by_share`]),
/// and DLSS's feature is made for the size drawn, as the restart path's.
pub const FIT_SWITCH: &str = "VICTORY_LIVE_RES_FIT";

static FIT: AtomicBool = AtomicBool::new(false);

/// Whether [`FIT_SWITCH`] is in effect (armed with it).
pub fn fit_active() -> bool {
    armed() && FIT.load(Ordering::Acquire)
}

/// The render size for `choice` with [`FIT_SWITCH`]: the mode's size of the
/// target (the target itself with no upscale), capped at `alloc`. Without
/// it, [`render_for`] scaled a target larger than the allocation twice: at a
/// 4K output with Quality's allocation (2560x1440), Quality drew 1706x960
/// and Performance 1280x720 (train_b5ae_diag 09_lr: DLSS in Quality and
/// Performance modes fed a third of the output, a patchwork).
pub fn render_fit(alloc: (u32, u32), choice: &Choice) -> (u32, u32) {
    let (w, h) = render_for(choice.target, choice);
    (w.min(alloc.0) & !1, h.min(alloc.1) & !1)
}

/// The NGX mode whose share of the output is nearest the share `render`
/// draws of `output` (by height, on a log scale): what DLSS is made for.
pub fn ngx_by_share(render: (u32, u32), output: (u32, u32)) -> u32 {
    let share = (render.1 as f32 / output.1.max(1) as f32).max(1e-3);
    render_plan::QUALITIES
        .iter()
        .filter_map(|n| render_plan::quality(n))
        .min_by(|a, b| {
            let da = (a.scale / share).ln().abs();
            let db = (b.scale / share).ln().abs();
            da.total_cmp(&db)
        })
        .map_or(0, |q| q.ngx)
}

/// The render size a change gives: [`render_fit`] with [`FIT_SWITCH`], else
/// [`render_for`].
fn render_of(alloc: (u32, u32), choice: &Choice) -> (u32, u32) {
    if FIT.load(Ordering::Acquire) {
        render_fit(alloc, choice)
    } else {
        render_for(alloc, choice)
    }
}

/// The log line the operator greps.
pub fn line(
    output: (u32, u32),
    render: (u32, u32),
    choice: &Choice,
    frame: u64,
    stall_ms: f64,
) -> String {
    let wanted = render_for(choice.target, choice);
    let capped = if wanted == render {
        String::new()
    } else {
        format!(" capped_from={}x{}", wanted.0, wanted.1)
    };
    format!(
        "live resolution: output={}x{} render={}x{} upscaler={} quality={} applied_frame={frame} stall_ms={stall_ms:.2}{capped}",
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
    FIT.store(
        std::env::var(FIT_SWITCH).is_ok_and(|v| v.trim() == "1"),
        Ordering::Release,
    );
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
    let render = render_of(s.alloc, &choice);
    s.pending = Some((choice, render));
    DIRTY.store(true, Ordering::Release);
    Some(render)
}

/// Whether a change asked for is still waiting for an upscale to write it
/// (none came: the title is not dispatching its upscale).
pub fn waiting() -> bool {
    armed() && state().pending.is_some()
}

/// The line under the Resolution row while changes are live: the chosen
/// size is what the render size is planned from now; the output the title
/// started at stays until the next start. `None` when not armed.
pub fn resolution_line(chosen: (u32, u32)) -> Option<String> {
    if !armed() {
        return None;
    }
    let out = state().output;
    Some(resolution_line_for(chosen, out))
}

fn resolution_line_for((w, h): (u32, u32), (ow, oh): (u32, u32)) -> String {
    if (w, h) == (ow, oh) {
        format!("Live: renders for {w}x{h}, the screen output")
    } else {
        format!("Live: renders for {w}x{h} now; screen stays {ow}x{oh} until restart")
    }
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
    /// DLSS upscales (else the stretch: Off and Stretch).
    pub fn dlss(&self) -> bool {
        self.choice.upscaler == Upscaler::Dlss
    }

    /// The NGX mode for the size drawn ([`ngx_for`]).
    pub fn ngx(&self) -> u32 {
        if FIT.load(Ordering::Acquire) {
            ngx_by_share(self.render, self.output)
        } else {
            ngx_for(&self.choice.quality, self.render, self.choice.target)
        }
    }

    pub fn line(&self, stall_ms: f64) -> String {
        line(self.output, self.render, &self.choice, self.frame, stall_ms)
    }
}

/// Reads and writes the title's render size.
pub trait Slot {
    fn read(&self) -> (u32, u32);
    fn write(&self, size: (u32, u32));
}

/// The render size, and a copy written with it (0: none; [`mirror`]).
struct Title(usize, usize);

/// # Safety
/// `at` is two aligned, mapped `u32`s.
unsafe fn load(at: usize) -> (u32, u32) {
    let p = at as *const AtomicU32;
    // SAFETY: the caller's promise.
    unsafe { ((*p).load(Ordering::Relaxed), (*p.add(1)).load(Ordering::Relaxed)) }
}

/// # Safety
/// `at` is two aligned, mapped, writable `u32`s.
unsafe fn store(at: usize, (w, h): (u32, u32)) {
    let p = at as *const AtomicU32;
    // SAFETY: the caller's promise.
    unsafe {
        (*p).store(w, Ordering::Relaxed);
        (*p.add(1)).store(h, Ordering::Relaxed);
    }
}

impl Slot for Title {
    /// The render size; `(0, 0)` when the copy is set and differs from it
    /// (the title re-made it), so both are written again.
    fn read(&self) -> (u32, u32) {
        // SAFETY: `arm`'s and `mirror`'s promises: two aligned u32s each,
        // mapped for the run.
        let size = unsafe { load(self.0) };
        if self.1 != 0 {
            // SAFETY: as above.
            let copy = unsafe { load(self.1) };
            if copy != (0, 0) && copy != size {
                return (0, 0);
            }
        }
        size
    }

    fn write(&self, size: (u32, u32)) {
        // SAFETY: as `read`; the title's data is writable.
        unsafe {
            store(self.0, size);
            if self.1 != 0 {
                store(self.1, size);
            }
        }
    }
}

/// A copy of the render size written with it: `VICTORY_LIVE_RES_MIRROR=1`.
static MIRROR: AtomicUsize = AtomicUsize::new(0);

/// The switch for [`mirror`].
pub const MIRROR_SWITCH: &str = "VICTORY_LIVE_RES_MIRROR";

/// `VICTORY_LIVE_RES_MIRROR=1`.
pub fn mirror_enabled() -> bool {
    std::env::var(MIRROR_SWITCH).is_ok_and(|v| v.trim() == "1")
}

/// Writes the live size into `copy` too (a copy of the render size the
/// title keeps), from the next change on.
///
/// # Safety
/// `copy` is two aligned `u32`s, mapped and writable for the run.
pub unsafe fn mirror(copy: usize) {
    MIRROR.store(copy, Ordering::Release);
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
        &Title(SLOT.load(Ordering::Relaxed), MIRROR.load(Ordering::Acquire)),
        &mut state(),
        DIRTY.swap(false, Ordering::AcqRel),
    )
}

fn step(slot: &dyn Slot, s: &mut State, dirty: bool) -> Frame {
    s.frame += 1;
    if s.frame == 1 && slot.read() != s.alloc {
        // The title's targets are not the size planned: nothing is written.
        tracing::warn!(
            title = ?slot.read(),
            planned = ?s.alloc,
            "live resolution: off, the title's render size at its first upscale is not the allocation planned"
        );
        ARMED.store(false, Ordering::Release);
        s.pending = None;
        return Frame {
            render: None,
            first_at_new: None,
        };
    }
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

/// The variable of a timeline of menu changes for one launch (seconds since
/// the process started): `quality=performance@60;quality=dlaa@70;upscale=off@80`.
/// Keys: `resolution`, `upscale`, `quality` (or the settings' full names).
pub const PROBE: &str = "VICTORY_LIVE_RES_PROBE";

/// One change of [`PROBE`].
#[derive(Clone, Debug, PartialEq)]
pub struct ProbeStep {
    pub at_s: f64,
    pub name: &'static str,
    pub value: String,
}

/// [`PROBE`]'s changes in time order, or what is wrong with it.
pub fn parse_probe(spec: &str) -> Result<Vec<ProbeStep>, String> {
    let mut steps = Vec::new();
    for part in spec.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        let (set, at) = part
            .rsplit_once('@')
            .ok_or_else(|| format!("{part}: expected key=value@seconds"))?;
        let (key, value) = set
            .split_once('=')
            .ok_or_else(|| format!("{part}: expected key=value@seconds"))?;
        let key = key.trim().to_ascii_lowercase();
        let name = match key.as_str() {
            "resolution" => ROWS[0],
            "upscale" | "upscaler" => ROWS[1],
            "quality" => ROWS[2],
            _ => ROWS
                .iter()
                .copied()
                .find(|r| r.eq_ignore_ascii_case(&key))
                .ok_or_else(|| format!("{part}: the key is resolution, upscale or quality"))?,
        };
        let at_s: f64 = at
            .trim()
            .trim_end_matches('s')
            .parse()
            .ok()
            .filter(|t: &f64| t.is_finite() && *t >= 0.0)
            .ok_or_else(|| format!("{part}: the time is seconds since the start"))?;
        let value = value.trim().to_string();
        let info = crate::settings::info(name).ok_or_else(|| format!("{name}: not a setting"))?;
        if !crate::settings::valid(info.kind, &value) {
            return Err(format!("{part}: {name} does not take {value:?}"));
        }
        steps.push(ProbeStep { at_s, name, value });
    }
    steps.sort_by(|a, b| a.at_s.total_cmp(&b.at_s));
    Ok(steps)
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

    /// The size the title's FSR 4 check wants is 1920x1080 (its shipping
    /// tables); it refuses every other output, the restart path's too, and
    /// the upscale is ours. What crashed at boot was the allocation at the
    /// whole 4K output: the live start is never larger than the restart
    /// path's at Quality, and below the output for every output above 1080p.
    #[test]
    fn the_live_start_is_the_restart_quality_allocation() {
        const FSR_SHIPPING: (u32, u32) = (1920, 1080);
        let q = quality("quality").unwrap();
        for output in MODES {
            let (scale, alloc) = start_scale(output, false);
            let (_, restart) = render_plan::render_scale(output, q.scale);
            let title = render_plan::title_render_size(output, scale);
            assert_eq!(alloc, title, "{output:?}");
            assert!(alloc.0 <= restart.0 + 1 && alloc.1 == restart.1, "{output:?}: {alloc:?}");
            assert!(scale < 1.0);
            if output.0 > FSR_SHIPPING.0 {
                assert!(alloc.0 < output.0 && alloc.1 < output.1, "{output:?}");
            }
        }
        assert_eq!(start_scale((3840, 2160), false).1.1, 1440);
    }

    #[test]
    fn dlaa_below_the_target_is_dlss_quality() {
        let dlaa = quality("dlaa").unwrap();
        assert_eq!(ngx_for(&dlaa, (2560, 1440), (3840, 2160)), quality("quality").unwrap().ngx);
        assert_eq!(ngx_for(&dlaa, (2560, 1440), (2560, 1440)), dlaa.ngx);
        let perf = quality("performance").unwrap();
        assert_eq!(ngx_for(&perf, (1920, 1080), (3840, 2160)), perf.ngx);
        let alloc = start_scale((3840, 2160), false).1;
        let c = choice((3840, 2160), Upscaler::Dlss, "dlaa");
        let r = render_for(alloc, &c);
        assert_eq!(r, (2560, 1440));
        assert!(line((3840, 2160), r, &c, 5, 0.0).ends_with(" capped_from=3840x2160"));
        let off = choice((3840, 2160), Upscaler::Off, "quality");
        assert_eq!(render_for(alloc, &off), (2560, 1440));
    }

    /// With the heap enlarged by at least [`FULL_MIN_MB`], the allocation is
    /// the whole output: DLAA and Off are no longer capped.
    #[test]
    fn a_large_heap_starts_at_the_whole_output() {
        assert!(!full_allocation(None, None));
        assert!(!full_allocation(Some("512"), Some("1536")));
        assert!(!full_allocation(Some("1024"), None), "02_n4k: the target pool too");
        assert!(!full_allocation(Some("1024"), Some("710")));
        assert!(full_allocation(Some("1024"), Some("1536")));
        assert_eq!(start_scale((3840, 2160), true), (1.0, (3840, 2160)));
        let alloc = start_scale((3840, 2160), true).1;
        let dlaa = choice((3840, 2160), Upscaler::Dlss, "dlaa");
        let r = render_for(alloc, &dlaa);
        assert_eq!(r, (3840, 2160));
        assert_eq!(ngx_for(&dlaa.quality, r, dlaa.target), dlaa.quality.ngx);
        assert!(!line((3840, 2160), r, &dlaa, 1, 0.0).contains("capped_from"));
        assert_eq!(render_for(alloc, &choice((3840, 2160), Upscaler::Off, "quality")), (3840, 2160));
    }

    #[test]
    fn a_probe_parses_into_settings_changes() {
        let steps = parse_probe("quality=performance@60;quality=dlaa@70; upscale=off@80 ;resolution=2560x1440@75s").unwrap();
        let got: Vec<_> = steps.iter().map(|s| (s.at_s, s.name, s.value.as_str())).collect();
        assert_eq!(
            got,
            [
                (60.0, "VICTORY_UPSCALE_QUALITY", "performance"),
                (70.0, "VICTORY_UPSCALE_QUALITY", "dlaa"),
                (75.0, "VICTORY_RESOLUTION", "2560x1440"),
                (80.0, "VICTORY_UPSCALE", "off"),
            ]
        );
        assert!(parse_probe("quality=fast@60").is_err());
        assert!(parse_probe("fps=30@60").is_err());
        assert!(parse_probe("quality=dlaa").is_err());
        assert!(parse_probe("quality=dlaa@-1").is_err());
        assert_eq!(parse_probe(""), Ok(Vec::new()));
    }

    /// The title's size at its first upscale is not the planned allocation:
    /// nothing is written, ever.
    #[test]
    fn a_wrong_allocation_disarms() {
        let slot = Fake(Cell::new((3840, 2160)), Cell::new(0));
        let mut s = State {
            output: (3840, 2160),
            alloc: (2560, 1440),
            ..State::default()
        };
        let c = choice((3840, 2160), Upscaler::Dlss, "performance");
        s.pending = Some((c, render_for(s.alloc, &c)));
        assert_eq!(step(&slot, &mut s, true).render, None);
        assert_eq!(slot.1.get(), 0);
        assert!(s.pending.is_none());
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
                &choice((3840, 2160), Upscaler::Dlss, "performance"),
                42,
                3.456
            ),
            "live resolution: output=3840x2160 render=1920x1080 upscaler=dlss quality=performance applied_frame=42 stall_ms=3.46"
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
        assert!(a.dlss());
        assert_eq!(a.ngx(), quality("performance").unwrap().ngx);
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
    fn the_resolution_line_names_the_render_target_and_the_output() {
        let l = resolution_line_for((2560, 1440), (3840, 2160));
        assert_eq!(l, "Live: renders for 2560x1440 now; screen stays 3840x2160 until restart");
        assert!(l.len() <= 74);
        assert_eq!(resolution_line_for((3840, 2160), (3840, 2160)), "Live: renders for 3840x2160, the screen output");
    }

    /// The mirrored copy is written with the size; the title re-making it
    /// (the copy differs) reads as stale, so both are written again.
    #[test]
    fn a_mirrored_copy_follows_the_size() {
        let size = Box::new([2560u32, 1440]);
        let copy = Box::new([0u32, 0]);
        let t = Title(size.as_ptr() as usize, copy.as_ptr() as usize);
        assert_eq!(t.read(), (2560, 1440), "an unset copy is not compared");
        t.write((1920, 1080));
        assert_eq!((*size, *copy), ([1920, 1080], [1920, 1080]));
        assert_eq!(t.read(), (1920, 1080));
        // SAFETY: our own box.
        unsafe { store(copy.as_ptr() as usize, (2560, 1440)) };
        assert_eq!(t.read(), (0, 0));
        let plain = Title(size.as_ptr() as usize, 0);
        assert_eq!(plain.read(), (1920, 1080));
    }

    /// 09_lr: a 4K output with Quality's allocation (2560x1440). Without the
    /// fit, Quality drew 1706x960 and Performance 1280x720; with it each mode
    /// draws its share of the output, as the restart path does, and DLSS is
    /// made in the mode whose share that is.
    #[test]
    fn the_fit_draws_each_modes_share_of_the_output() {
        let alloc = (2560, 1440);
        let out = (3840, 2160);
        let at = |q| render_fit(alloc, &choice(out, Upscaler::Dlss, q));
        assert_eq!(render_for(alloc, &choice(out, Upscaler::Dlss, "quality")), (1706, 960));
        assert_eq!(at("quality"), (2560, 1440));
        assert_eq!(at("performance"), (1920, 1080));
        assert_eq!(at("ultra_performance"), (1280, 720));
        assert_eq!(at("dlaa"), (2560, 1440), "capped at the allocation");
        assert_eq!(render_fit(alloc, &choice(out, Upscaler::Off, "quality")), (2560, 1440));
        let ngx = |n: &str| quality(n).unwrap().ngx;
        assert_eq!(ngx_by_share(at("quality"), out), ngx("quality"));
        assert_eq!(ngx_by_share(at("performance"), out), ngx("performance"));
        assert_eq!(ngx_by_share(at("ultra_performance"), out), ngx("ultra_performance"));
        assert_eq!(ngx_by_share(at("balanced"), out), ngx("balanced"));
        assert_eq!(ngx_by_share(out, out), ngx("dlaa"));
        // A 1440p target on the 4K output at Quality: 1706x960 of 2160 is
        // nearest Performance's share of the output, not Quality's.
        let t = render_fit(alloc, &choice((2560, 1440), Upscaler::Dlss, "quality"));
        assert_eq!(t, (1706, 960));
        assert_eq!(ngx_by_share(t, out), ngx("performance"));
        // Every resolution x quality: even and inside the allocation.
        for target in MODES {
            for q in QUALITIES {
                for up in [Upscaler::Off, Upscaler::Stretch, Upscaler::Dlss] {
                    let (w, h) = render_fit(alloc, &choice(target, up, q));
                    assert!(w % 2 == 0 && h % 2 == 0 && w <= alloc.0 && h <= alloc.1);
                }
            }
        }
    }

    #[test]
    fn nothing_happens_unarmed() {
        assert!(!fit_active());
        assert!(!armed());
        assert!(!waiting());
        assert_eq!(resolution_line((2560, 1440)), None);
        assert_eq!(
            request(choice((3840, 2160), Upscaler::Dlss, "quality")),
            None
        );
        assert_eq!(on_upscale().render, None);
    }
}
