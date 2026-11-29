//! (El1xr) `VICTORY_WINDOW_MODE=windowed|borderless` (live, default `windowed`): the title's
//! window as it is made, or without its frame covering the whole monitor it is on.
//!
//! The change runs on the window's own thread: the settings hook posts a registered message and
//! [`message`] (in the title window's procedure, `lifecycle`) restyles and moves the window. The
//! swap chain is not touched: its buffers follow the title's output texture, not the window, and
//! flip-model presents stretch them to whatever the client area is (as when a too-large window
//! is fitted to the screen today), so no `ResizeBuffers` and no wait on a present is needed.
//!
//! No exclusive fullscreen: it needs the back buffers at the display mode (they follow the
//! title's output here), the F9 menu, F10 overlay and F8 trainer are topmost windows of their own
//! that knock a window out of exclusive mode, and frame generation's proxy owns the swap chain.
//! A flip-model window covering the monitor gets independent flip instead, with the same latency.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, Once};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{self as gdi, HDC, HMONITOR};
use windows_sys::Win32::UI::WindowsAndMessaging as wm;
use windows_sys::core::w;

/// The setting.
pub const SWITCH: &str = "VICTORY_WINDOW_MODE";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Windowed,
    Borderless,
}

/// The setting's value as a mode: anything but `borderless` is the window as made.
pub fn parse(value: &str) -> Mode {
    if value.trim().eq_ignore_ascii_case("borderless") {
        Mode::Borderless
    } else {
        Mode::Windowed
    }
}

/// The frame bits a borderless window drops.
const FRAME: u32 =
    wm::WS_CAPTION | wm::WS_THICKFRAME | wm::WS_SYSMENU | wm::WS_MINIMIZEBOX | wm::WS_MAXIMIZEBOX;

/// A window style without its frame, as a pop-up; the rest (visible, clipping) kept.
pub fn borderless_style(style: u32) -> u32 {
    (style & !(FRAME | wm::WS_MAXIMIZE | wm::WS_MINIMIZE)) | wm::WS_POPUP
}

/// A screen rectangle (`RECT`'s edges, comparable and printable for the tests).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl From<RECT> for Rect {
    fn from(r: RECT) -> Self {
        Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
    }
}

/// The monitor a window at `window` is on: the one it overlaps most, else the one nearest its
/// centre (as `MonitorFromWindow` with `MONITOR_DEFAULTTONEAREST`). `None` without monitors.
pub fn monitor_for(window: Rect, monitors: &[Rect]) -> Option<Rect> {
    let overlap = |m: &Rect| {
        let w = (window.right.min(m.right) - window.left.max(m.left)).max(0) as i64;
        let h = (window.bottom.min(m.bottom) - window.top.max(m.top)).max(0) as i64;
        w * h
    };
    let (cx, cy) = (
        (i64::from(window.left) + i64::from(window.right)) / 2,
        (i64::from(window.top) + i64::from(window.bottom)) / 2,
    );
    let distance = |m: &Rect| {
        let dx = (i64::from(m.left) - cx).max(cx - i64::from(m.right)).max(0);
        let dy = (i64::from(m.top) - cy).max(cy - i64::from(m.bottom)).max(0);
        dx * dx + dy * dy
    };
    let best = monitors.iter().copied().max_by_key(|m| overlap(m))?;
    if overlap(&best) > 0 {
        return Some(best);
    }
    monitors.iter().copied().min_by_key(distance)
}

/// The window as it was before going borderless: its style, its rectangle and whether it was
/// maximised. Kept from when the window was made, so a start in borderless can go back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Windowed {
    pub style: u32,
    pub rect: Rect,
    pub maximised: bool,
}

/// What a change to `mode` does to a window with `style` at `rect` on `monitors`, given the
/// windowed state kept (`kept`): the style and rectangle to set, whether to maximise after, and
/// the windowed state to keep from now on. `None`: nothing to do (already in that mode).
pub fn plan(
    mode: Mode,
    style: u32,
    rect: Rect,
    maximised: bool,
    kept: Option<Windowed>,
    monitors: &[Rect],
) -> Option<(u32, Rect, bool, Option<Windowed>)> {
    let borderless = style & wm::WS_CAPTION == 0 && style & wm::WS_POPUP != 0 && kept.is_some();
    match mode {
        Mode::Borderless if !borderless => {
            // A maximised window's rectangle is the work area: it goes back to it, maximised.
            // A maximised window was restored first: `rect` is its size from before.
            let keep = Windowed { style, rect, maximised };
            let to = monitor_for(rect, monitors)?;
            Some((borderless_style(style), to, false, Some(keep)))
        }
        Mode::Windowed if borderless => {
            let k = kept?;
            Some((
                k.style & !(wm::WS_MAXIMIZE | wm::WS_MINIMIZE),
                k.rect,
                k.maximised,
                Some(k),
            ))
        }
        _ => None,
    }
}

static WINDOW: AtomicUsize = AtomicUsize::new(0);
static KEPT: Mutex<Option<Windowed>> = Mutex::new(None);
static MESSAGE: AtomicU32 = AtomicU32::new(0);

/// The registered message that carries a change to the window's thread.
fn message_id() -> u32 {
    let id = MESSAGE.load(Relaxed);
    if id != 0 {
        return id;
    }
    // SAFETY: a constant NUL-terminated name.
    let id = unsafe { wm::RegisterWindowMessageW(w!("victory.window_mode")) };
    MESSAGE.store(id, Relaxed);
    id
}

/// After the title made top-level window `hwnd` (on its thread): the first one is the title's
/// window. Keeps how it was made, hooks the setting, and goes borderless if the setting says so.
pub fn created(hwnd: HWND) {
    if hwnd.is_null()
        || WINDOW
            .compare_exchange(0, hwnd as usize, Relaxed, Relaxed)
            .is_err()
    {
        return;
    }
    message_id();
    static HOOK: Once = Once::new();
    HOOK.call_once(|| victory_core::settings::on_change("VICTORY_WINDOW_MODE", changed));
    let mode = parse(&victory_core::settings::get(SWITCH).unwrap_or_default());
    if mode != Mode::Windowed {
        apply(hwnd, mode);
    }
}

/// The setting changed (any thread): the window's thread applies it.
fn changed(value: &str) {
    let hwnd = WINDOW.load(Relaxed) as HWND;
    if hwnd.is_null() {
        return;
    }
    let mode = parse(value) as usize;
    // SAFETY: posting to a window of this process; nothing waits for it.
    unsafe { wm::PostMessageW(hwnd, message_id(), mode, 0) };
}

/// In the title window's procedure: a change posted by [`changed`], applied here.
pub fn message(hwnd: HWND, message: u32, wparam: WPARAM, _lparam: LPARAM) -> Option<LRESULT> {
    let id = MESSAGE.load(Relaxed);
    if id == 0 || message != id || hwnd as usize != WINDOW.load(Relaxed) {
        return None;
    }
    let mode = if wparam == Mode::Borderless as usize {
        Mode::Borderless
    } else {
        Mode::Windowed
    };
    apply(hwnd, mode);
    Some(0)
}

/// The monitors' rectangles.
fn monitors() -> Vec<Rect> {
    unsafe extern "system" fn visit(_: HMONITOR, _: HDC, rect: *mut RECT, found: LPARAM) -> i32 {
        // SAFETY: the enumeration's rectangle and our vector.
        unsafe { (*(found as *mut Vec<Rect>)).push(Rect::from(*rect)) };
        1
    }
    let mut found: Vec<Rect> = Vec::new();
    // SAFETY: `found` lives through the enumeration.
    unsafe {
        gdi::EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(visit),
            (&raw mut found) as LPARAM,
        );
    }
    found
}

/// Restyles and moves `hwnd` (on its thread) to `mode`.
fn apply(hwnd: HWND, mode: Mode) {
    // SAFETY: our title window, on its own thread.
    unsafe {
        let style = wm::GetWindowLongPtrW(hwnd, wm::GWL_STYLE) as u32;
        let maximised = wm::IsZoomed(hwnd) != 0;
        let mut style = style;
        if maximised && mode == Mode::Borderless {
            // Back to its size from before it was maximised, which windowed returns to.
            wm::ShowWindow(hwnd, wm::SW_RESTORE);
            style = wm::GetWindowLongPtrW(hwnd, wm::GWL_STYLE) as u32;
        }
        let mut rect = RECT::default();
        wm::GetWindowRect(hwnd, &mut rect);
        let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        let Some((to_style, to, maximise, keep)) =
            plan(mode, style, Rect::from(rect), maximised, *kept, &monitors())
        else {
            return;
        };
        *kept = keep;
        drop(kept);
        wm::SetWindowLongPtrW(hwnd, wm::GWL_STYLE, to_style as isize);
        let after = if mode == Mode::Borderless {
            wm::HWND_TOP
        } else {
            std::ptr::null_mut()
        };
        wm::SetWindowPos(
            hwnd,
            after,
            to.left,
            to.top,
            to.right - to.left,
            to.bottom - to.top,
            wm::SWP_FRAMECHANGED | wm::SWP_NOOWNERZORDER | wm::SWP_SHOWWINDOW,
        );
        if maximise {
            wm::ShowWindow(hwnd, wm::SW_MAXIMIZE);
        }
        let mut client = RECT::default();
        wm::GetClientRect(hwnd, &mut client);
        tracing::info!(
            mode = ?mode,
            x = to.left,
            y = to.top,
            width = to.right - to.left,
            height = to.bottom - to.top,
            client_width = client.right,
            client_height = client.bottom,
            "window mode changed"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(left: i32, top: i32, w: i32, h: i32) -> Rect {
        Rect {
            left,
            top,
            right: left + w,
            bottom: top + h,
        }
    }

    const WINDOWED: u32 = wm::WS_OVERLAPPEDWINDOW | wm::WS_VISIBLE | wm::WS_CLIPCHILDREN;

    #[test]
    fn values_parse_to_a_mode() {
        assert_eq!(parse("borderless"), Mode::Borderless);
        assert_eq!(parse(" Borderless "), Mode::Borderless);
        for v in ["", "windowed", "fullscreen", "1"] {
            assert_eq!(parse(v), Mode::Windowed, "{v}");
        }
    }

    #[test]
    fn borderless_drops_the_frame_and_keeps_the_rest() {
        let s = borderless_style(WINDOWED | wm::WS_MAXIMIZE);
        assert_eq!(s & FRAME, 0);
        assert_eq!(s & wm::WS_MAXIMIZE, 0);
        assert_ne!(s & wm::WS_POPUP, 0);
        assert_ne!(s & wm::WS_VISIBLE, 0);
        assert_ne!(s & wm::WS_CLIPCHILDREN, 0);
        assert_eq!(borderless_style(s), s, "again: the same");
    }

    /// Borderless covers the whole monitor (taskbar too) at 1080p, 1440p and 4K, and windowed
    /// goes back to the window as it was.
    #[test]
    fn borderless_fills_the_monitor_and_windowed_comes_back() {
        for (w, h) in [(1920, 1080), (2560, 1440), (3840, 2160)] {
            let monitor = r(0, 0, w, h);
            let window = r(w / 8, h / 8, w * 3 / 4, h * 3 / 4);
            let (style, to, max, kept) =
                plan(Mode::Borderless, WINDOWED, window, false, None, &[monitor]).unwrap();
            assert_eq!(to, monitor, "{w}x{h}");
            assert!(!max);
            assert_eq!(style, borderless_style(WINDOWED));
            let kept = kept.unwrap();
            assert_eq!(
                kept,
                Windowed {
                    style: WINDOWED,
                    rect: window,
                    maximised: false
                }
            );
            assert_eq!(
                plan(Mode::Borderless, style, to, false, Some(kept), &[monitor]),
                None,
                "already"
            );
            let (back, rect, max, _) =
                plan(Mode::Windowed, style, to, false, Some(kept), &[monitor]).unwrap();
            assert_eq!((back, rect, max), (WINDOWED, window, false));
            assert_eq!(
                plan(
                    Mode::Windowed,
                    WINDOWED,
                    window,
                    false,
                    Some(kept),
                    &[monitor]
                ),
                None,
                "already"
            );
        }
    }

    /// A maximised window goes back maximised over its rectangle from before.
    #[test]
    fn a_maximised_window_comes_back_maximised() {
        let monitor = r(0, 0, 2560, 1440);
        // Restored before planning: its own size, the maximised flag carried.
        let normal = r(200, 100, 1600, 900);
        let (style, to, _, kept) = plan(Mode::Borderless, WINDOWED, normal, true, None, &[monitor]).unwrap();
        assert_eq!(to, monitor);
        assert_eq!(kept.unwrap().rect, normal);
        let (back, rect, max, _) =
            plan(Mode::Windowed, style, to, false, kept, &[monitor]).unwrap();
        assert_eq!((back & wm::WS_MAXIMIZE, rect, max), (0, normal, true));
    }

    /// Several monitors, one left of the primary: the one the window is on (or mostly on).
    #[test]
    fn borderless_picks_the_monitor_the_window_is_on() {
        let primary = r(0, 0, 3840, 2160);
        let left = r(-2560, 360, 2560, 1440);
        let right = r(3840, 0, 1920, 1080);
        let all = [primary, left, right];
        assert_eq!(monitor_for(r(-2000, 500, 1280, 720), &all), Some(left));
        assert_eq!(monitor_for(r(4000, 100, 800, 600), &all), Some(right));
        assert_eq!(
            monitor_for(r(-400, 400, 1280, 720), &all),
            Some(primary),
            "mostly on the primary"
        );
        assert_eq!(
            monitor_for(r(-1000, 400, 1280, 720), &all),
            Some(left),
            "mostly on the left"
        );
        assert_eq!(
            monitor_for(r(9000, 9000, 100, 100), &all),
            Some(right),
            "off screen: the nearest"
        );
        assert_eq!(monitor_for(r(0, 0, 10, 10), &[]), None);
        let (_, to, _, _) = plan(
            Mode::Borderless,
            WINDOWED,
            r(-2000, 500, 1280, 720),
            false,
            None,
            &all,
        )
        .unwrap();
        assert_eq!(to, left);
    }

    /// Windowed with nothing kept (never went borderless) does nothing.
    #[test]
    fn windowed_without_a_kept_window_does_nothing() {
        let popup = borderless_style(WINDOWED);
        assert_eq!(
            plan(
                Mode::Windowed,
                popup,
                r(0, 0, 1920, 1080),
                false,
                None,
                &[r(0, 0, 1920, 1080)]
            ),
            None
        );
    }
}
