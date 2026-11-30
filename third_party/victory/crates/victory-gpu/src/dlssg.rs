//! NVIDIA DLSS Frame Generation over our presents (`VICTORY_FRAME_GEN=dlss`,
//! off by default), through Streamline (`streamline.rs`; MIT, SDK 2.14.16,
//! DLLs from `VICTORY_STREAMLINE_DIR`, none in the repository).
//!
//! Streamline is used with manual hooking (`eUseManualHooking`), not as the
//! interposer of our device: the host device, its queue and every other
//! D3D12 object stay native (made before Streamline is loaded, and used by
//! NGX, FidelityFX and our own code by raw pointer), and only the window's
//! swap chain is Streamline's proxy, made from a factory upgraded with
//! `slUpgradeInterface`. `Present`, `GetBuffer`, `ResizeBuffers` and
//! `GetCurrentBackBufferIndex` (the calls DLSS-G hooks) go to that proxy
//! through the host's swap chain as before.
//!
//! The pieces, in the order they run:
//! 1. [`create_swap_chain`] (first present): `slInit`, `slSetD3DDevice`,
//!    `slIsFeatureSupported(DLSS-G)` on the device's adapter, Reflex in
//!    low-latency mode, the proxy swap chain, DLSS-G options (one generated
//!    frame). Any failure: Streamline is shut down again, the plain swap chain
//!    is made and a `DLSS-G:` line says why.
//! 2. [`tag_inputs`], after each upscale: the title's depth and motion vectors
//!    tagged for this frame (copied by Streamline on the upscale's list), and
//!    the upscale's jitter, motion-vector scale, near/far and reset kept for
//!    the constants. Without an upscale hook (the default Series X path, no
//!    `VICTORY_UPSCALER=7`), [`tag_from_camera`] at the title's UI composite
//!    (on Series X 1.0.2.1 the first Scaleform draw onto the target
//!    `PS_TAA2_SpatialUpscaleWithDithering` wrote) tags the depth and motion
//!    of `PS_VelocityFill` the camera job noted, and the constants take the
//!    camera's jitter and motion-vector scale ([`frame_upscale`]).
//!    `VICTORY_DLSSG_EVERY_FRAME=1` also tags at the bind of that scene pass
//!    and holds the last velocity textures and valid camera for a few frames
//!    ([`crate::camera_tag`]): the UI draw comes only with the HUD.
//! 3. [`before_present`] / [`after_present`] (`pacing.rs`): the frame's
//!    constants from `camera::latest()` (`VICTORY_CAMERA_CAPTURE=1`), DLSS-G
//!    switched off for frames without a valid camera (menus, loading) or
//!    without this frame's depth and motion vectors, and on
//!    again with a reset, the backbuffer tag, the PC-latency markers around
//!    `Present`, then the next frame's token and `slReflexSleep`
//!    (`VICTORY_DLSSG_SLEEP=0` skips the sleep; Live).
//!
//! With `VICTORY_CAMERA_HUDLESS=1` the camera job's copy of the picture just
//! before the title's UI blit (`camera_copy::hudless`) is tagged as the
//! HUD-less colour, so DLSS-G keeps the HUD out of the interpolation (it finds
//! the UI from the HUD-less picture and the back buffer). Without it the HUD
//! is interpolated with the scene.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

use crate::camera::{FrameCamera, Mat4};
use crate::streamline::{self as sl, Api};

/// The D3D12 state the upscale leaves depth and motion vectors in
/// (`NON_PIXEL_SHADER_RESOURCE`, `upscale.rs`'s `SHADER_READ`).
const SHADER_READ: u32 = 0x40;
/// The state the HUD-less copy rests in (`camera_copy::HUDLESS_STATE`).
const HUDLESS_STATE: u32 = crate::camera_copy::HUDLESS_STATE.0 as u32;
/// How often the `DLSS-G: window` line is written (real presents, those with
/// DLSS-G on, and `frames_per_present`: frames shown for the last real one,
/// 2 with one generated frame).
const WINDOW: Duration = Duration::from_secs(5);
/// How often [`crate::dlssg_status`] is refreshed.
const STATUS_EVERY: Duration = Duration::from_secs(1);
/// The project id DLSS is started with (`ngx.rs`).
const PROJECT_ID: &std::ffi::CStr = c"5e2f9a3c-1b7d-4c8e-9a6f-0d3b2c1e4f57";

/// What the upscale gave this frame, for the constants.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Upscaled {
    pub render: [u32; 2],
    pub jitter: [f32; 2],
    pub motion_scale: [f32; 2],
    pub near: f32,
    pub far: f32,
    pub reset: bool,
}

struct Session {
    api: &'static Api,
    set_options: sl::DlssgSetOptions,
    get_state: sl::DlssgGetState,
    reflex_set: sl::ReflexSetOptions,
    reflex_sleep: sl::ReflexSleep,
    set_marker: sl::PclSetMarker,
    options: sl::DlssgOptions,
    /// Synchronized frame index and Streamline token sequence (`SESSION`-locked).
    frame: u32,
    token: sl::FrameToken,
    /// Frame index whose `MARKER_SIMULATION_START` has already been emitted.
    simulating: Option<u32>,
    /// Last `frame_limit_us` passed to `slReflexSetOptions` (`VICTORY_FG_REFLEX_PACE=1`).
    reflex_cap_us: u32,
    /// Generating now (mode on).
    on: bool,
    /// `DLSSGState::numFramesToGenerateMax` (0: not read yet) and
    /// `bIsDynamicMFGSupported`.
    max_generated: u32,
    dynamic_ok: bool,
    /// The (mode, generated frames) last logged as `DLSS-G: multiplier`.
    told_mult: Option<(u32, u32)>,
    /// This second's real presents and those with DLSS-G on, for
    /// [`crate::dlssg_status`]; the last window's frames per present.
    st_real: u64,
    st_generating: u64,
    st_since: Instant,
    last_fpp: u32,
    /// The title's window (as an address), for the window line's `focused`.
    hwnd: isize,
    /// Presents of this window whose history was reset for the menu blur
    /// (`VICTORY_FG_BLUR_RESET=1`).
    blur_resets: u64,
    /// Presents reset after a vehicle deformation (`VICTORY_FG_DEFORM_RESET`).
    deform_resets: u64,
    /// When the last real frame reached `before_present`, and the presents
    /// reset because the gap since it was too long (`VICTORY_FG_GAP_RESET_MS`).
    last_real: Option<Instant>,
    gap_resets: u64,
    /// Real frames over Streamline's 100 ms pacing limit this window.
    long_gaps: u64,
    reset_next: bool,
    last: Option<Upscaled>,
    /// An upscale tagged this frame's depth and motion.
    upscaled_now: bool,
    /// [`tag_from_camera`] tagged them this frame, at this render size.
    camera_render: Option<[u32; 2]>,
    told_camera: bool,
    switches: u32,
    real: u64,
    /// Presents with DLSS-G on in this window.
    generating: u64,
    /// Frames of this window whose depth and motion came from an upscale,
    /// from the camera.
    upscale_tags: u64,
    camera_tags: u64,
    /// Camera tags of textures noted in an earlier frame, presents whose
    /// constants took an earlier frame's camera (`VICTORY_DLSSG_EVERY_FRAME`).
    held_tags: u64,
    held_cameras: u64,
    cameras: crate::camera_tag::CameraHold,
    /// Why DLSS-G was last off (for the window line).
    off_why: String,
    since: Instant,
    told_constants: bool,
    told_tags: bool,
    told_hudless: bool,
}

// SAFETY: Streamline's functions and our plain data, used under the mutex.
unsafe impl Send for Session {}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// Whether Reflex is actively pacing the frame cap (`VICTORY_FG_REFLEX_PACE=1`).
static REFLEX_PACING: AtomicBool = AtomicBool::new(false);

/// Whether DLSS-G's proxy swap chain presents.
pub(crate) fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// (voidopcode/vilocity fae85b41 + 6a983887) `VICTORY_FG_REFLEX_PACE=1`
/// (live, off by default): passes `VICTORY_PRESENT_CAP` to Reflex via
/// `frame_limit_us` while DLSS-G is generating, and ensures balanced
/// `SIMULATION_START` markers on the synchronized frame token sequence.
pub(crate) fn reflex_pace_on() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_FG_REFLEX_PACE");
    ON.get_bool()
}

/// Computes the `frame_limit_us` to pass to `slReflexSetOptions`.
#[inline]
pub(crate) const fn desired_reflex_cap_us(enabled: bool, generating: bool, cap_us: u32) -> u32 {
    if enabled && generating { cap_us } else { 0 }
}

fn viewport() -> sl::ViewportHandle {
    sl::ViewportHandle::new(0)
}

/// DLSS's `VICTORY_DLSS_MV_SIGN` and `VICTORY_DLSS_JITTER_SIGN` (`dlss.rs`),
/// shared so one flip fixes both.
fn signs() -> (f32, f32) {
    static SIGNS: std::sync::OnceLock<(f32, f32)> = std::sync::OnceLock::new();
    *SIGNS.get_or_init(|| {
        let sign = |name: &str| {
            std::env::var(name)
                .ok()
                .and_then(|v| v.trim().parse::<f32>().ok())
                .map_or(1.0, |v| if v < 0.0 { -1.0 } else { 1.0 })
        };
        (sign("VICTORY_DLSS_MV_SIGN"), sign("VICTORY_DLSS_JITTER_SIGN"))
    })
}

/// `VICTORY_FG_BLUR_RESET=1` (live, off by default): DLSS-G's history is
/// reset on every present while the title's full-screen menu blur
/// (`PS_GaussianAberrativePrePass`: weapon wheel, pause menus) drew in the
/// last two frames. The title still hands over the sharp scene's depth and
/// motion under the blurred picture, so generated frames moved the blur
/// along the hidden edges (black cracks). Ported from trustno1-coder/VIctory-NVIDIA
/// PR #2746 (nick0451, GPL-3.0-or-later; FSR 3 there, 11/53 damaged captures
/// -> 0/74).
fn blur_reset_on() -> bool {
    static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_FG_BLUR_RESET");
    ON.get_bool()
}

/// `crate::camera::frame()` the menu blur last drew in, plus one (0: never).
static SCREEN_BLUR_FRAME: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A draw of the title's full-screen menu blur (`draw::camera_tap`).
pub(crate) fn note_screen_blur() {
    SCREEN_BLUR_FRAME.store(crate::camera::frame() + 1, Ordering::Relaxed);
}

/// Whether the blur drew in frame `now` or the two before (`seen`: its
/// frame plus one, 0 never); the present can come either side of the count.
fn blur_recent(seen: u64, now: u64) -> bool {
    seen != 0 && now < seen + 2
}

/// `VICTORY_FG_DEFORM_RESET=<frames>` (live, 0 off by default): DLSS-G's
/// history reset on every present for `frames` frames after a vehicle's
/// damage ran `CS_DeformControlPoints*`. Lead (skinbreak, a friend at
/// DLSS 2x): a damaged car shows a second, undamaged outline in generated
/// frames only, as if its motion vectors still pointed at the shape before
/// the damage; a reset makes DLSS-G not warp by them.
fn deform_reset_frames() -> u64 {
    static N: victory_core::settings::Live = victory_core::settings::Live::new("VICTORY_FG_DEFORM_RESET", |v| {
        v.and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(0).min(600)
    });
    N.get()
}

/// `crate::camera::frame()` a deformation last ran in, plus one (0: never);
/// deformation dispatches since the last window line.
static DEFORM_FRAME: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DEFORM_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A `CS_DeformControlPoints*` dispatch (`draw::camera_tap`).
pub(crate) fn note_deform() {
    DEFORM_FRAME.store(crate::camera::frame() + 1, Ordering::Relaxed);
    DEFORM_COUNT.fetch_add(1, Ordering::Relaxed);
}

/// Whether frame `now` is within `frames` frames after a deformation
/// (`seen`: its frame plus one, 0 never); `frames` 0: never.
fn deform_recent(seen: u64, now: u64, frames: u64) -> bool {
    frames > 0 && seen != 0 && now < seen + frames
}

/// `VICTORY_FG_SHOW_GENERATED=1` (live, diagnostic, off by default):
/// Streamline shows only the frames DLSS-G generates
/// (`DLSSGFlags::eShowOnlyInterpolatedFrame`), so what generation does
/// wrong (a damaged car's second outline) stays on screen instead of
/// flashing every other frame. No snap or capture of ours can show a
/// generated frame (they copy the title's plane before Streamline).
fn show_generated_on() -> bool {
    static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_FG_SHOW_GENERATED");
    ON.get_bool()
}

/// `flags` with `eShowOnlyInterpolatedFrame` set or cleared.
fn show_generated_flags(flags: u32, on: bool) -> u32 {
    if on {
        flags | sl::DLSSG_FLAG_SHOW_ONLY_INTERPOLATED
    } else {
        flags & !sl::DLSSG_FLAG_SHOW_ONLY_INTERPOLATED
    }
}

/// `VICTORY_FG_GAP_RESET_MS=<ms>` (live, 0 off by default): DLSS-G's
/// history reset on a real frame that came more than `ms` after the one
/// before (a hitch: a crash's physics and deformation, streaming). DLSS-G
/// otherwise warps across the whole gap, so anything that moved far in it
/// (a car after a crash) is drawn half-way: a second outline. Streamline
/// itself stops pacing past 100 ms ("Frame rate over 100.00ms, reseting
/// frame timer"), 2,208 times in the friend's 25 min at 9-22 real fps.
fn gap_reset_ms() -> u64 {
    static N: victory_core::settings::Live = victory_core::settings::Live::new("VICTORY_FG_GAP_RESET_MS", |v| {
        v.and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(0).min(10_000)
    });
    N.get()
}

/// The real-frame gap past which Streamline stops pacing ("Frame rate over
/// 100.00ms, reseting frame timer").
const STREAMLINE_TIMER_RESET_MS: u64 = 100;

/// Whether a real frame `gap_ms` after the one before resets (`limit_ms` 0: never).
fn gap_too_long(gap_ms: f64, limit_ms: u64) -> bool {
    limit_ms > 0 && gap_ms > limit_ms as f64
}

/// Whether the title's window has the keyboard focus (DLSS-G generates only then).
fn focused(hwnd: isize) -> bool {
    // SAFETY: a plain query.
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow().0 as isize == hwnd }
}
/// (pacing #427) `VICTORY_DLSSG_SLEEP`, Live: on unless "0". The sleep runs on the thread that
/// presents, which with `VICTORY_ASYNC_PRESENT` is `victory-submit`: while it sleeps the next
/// frame's submissions wait aside (`queue::present_later`). Broadside-RT measured the same sleep,
/// at their frame origin, at 70-82% of the presenting thread, and 29.3 -> 35.5 fps on an RTX
/// 5090 without it (`VICTORY_REFLEX_ORIGIN_SLEEP=0`, README test 14). The markers stay either way.
static SLEEP: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_DLSSG_SLEEP", |v| u64::from(v.is_none_or(|v| v.trim() != "0")));

fn sleep_on() -> bool {
    SLEEP.get_bool()
}

/// Microseconds slept in `slReflexSleep` and the sleeps, since the last `DLSS-G: window` line.
static SLEPT: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// The most frames Streamline generates per real one (6x).
const MAX_GENERATED: u32 = 5;
/// [`MULT`]'s bits for `VICTORY_FRAME_GEN_MULT=auto`.
const MULT_AUTO: u64 = 0;

/// Generated frames per real one: `VICTORY_DLSSG_FRAMES` (1 to 5), default 1.
fn frames_to_generate() -> u32 {
    std::env::var("VICTORY_DLSSG_FRAMES")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .map_or(1, |n| n.clamp(1, MAX_GENERATED))
}

/// `VICTORY_FRAME_GEN_MULT=2..6|auto` as generated frames per real one
/// (multiplier - 1), [`MULT_AUTO`] for auto; unset: `VICTORY_DLSSG_FRAMES`.
fn mult_bits(value: Option<&str>) -> u64 {
    let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return u64::from(frames_to_generate());
    };
    if value.eq_ignore_ascii_case("auto") {
        return MULT_AUTO;
    }
    match value.parse::<u32>() {
        Ok(m) if (2..=MAX_GENERATED + 1).contains(&m) => u64::from(m - 1),
        _ => {
            tracing::warn!(value, "DLSS-G: VICTORY_FRAME_GEN_MULT is not 2 to 6 or auto; VICTORY_DLSSG_FRAMES or 2x");
            u64::from(frames_to_generate())
        }
    }
}

static MULT: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_FRAME_GEN_MULT", mult_bits);

/// Generated frames per real one asked for now (`VICTORY_FRAME_GEN_MULT`,
/// live); `None`: auto (Dynamic Multi Frame Generation).
fn asked_frames() -> Option<u32> {
    match MULT.get() {
        MULT_AUTO => None,
        n => Some(n as u32),
    }
}

/// The DLSS-G mode and generated frames to send while generating: what was
/// asked, never more than the device's `max` (0: not known yet, so 1). Auto
/// is Dynamic MFG where the device has it, else the device's most.
fn pick_frames(asked: Option<u32>, max: u32, dynamic_ok: bool) -> (u32, u32) {
    let cap = max.clamp(1, MAX_GENERATED);
    match asked {
        None if dynamic_ok => (sl::DLSSG_MODE_DYNAMIC, cap),
        None => (sl::DLSSG_MODE_ON, cap),
        Some(n) => (sl::DLSSG_MODE_ON, n.clamp(1, cap)),
    }
}

/// The multiplier as the log writes it: `2x`..`6x`, or `dynamic`.
fn mult_name(mode: u32, frames: u32) -> String {
    if mode == sl::DLSSG_MODE_DYNAMIC {
        "dynamic".to_owned()
    } else {
        format!("{}x", frames + 1)
    }
}

/// This second's frames for the overlay and the menu, then a new second.
fn publish_status(s: &mut Session) {
    let secs = s.st_since.elapsed().as_secs_f64();
    let (mode, frames) = (s.options.mode, s.options.num_frames_to_generate);
    let mult = if mode == sl::DLSSG_MODE_DYNAMIC && s.last_fpp > 0 {
        s.last_fpp
    } else {
        frames + 1
    };
    crate::dlssg_status::publish(crate::dlssg_status::Status {
        on: s.st_generating * 2 > s.st_real,
        mult: mult_name(mode, frames),
        shown_fps: crate::dlssg_status::shown(s.st_real, s.st_generating, mult, secs),
        real_fps: s.st_real as f64 / secs.max(1e-3),
        why: s.off_why.clone(),
    });
    (s.st_real, s.st_generating, s.st_since) = (0, 0, Instant::now());
}

/// Reads the device's most generated frames and Dynamic MFG support into
/// the session; Streamline's answer.
fn refresh_caps(s: &mut Session) -> i32 {
    let mut state = sl::DlssgState::new();
    // SAFETY: on the presenting thread; an out structure.
    let r = unsafe { (s.get_state)(&viewport(), &mut state, std::ptr::null()) };
    if r == sl::OK {
        s.max_generated = state.num_frames_to_generate_max;
        s.dynamic_ok = state.is_dynamic_mfg_supported == sl::TRUE;
        crate::dlssg_status::set_caps(s.max_generated, s.dynamic_ok);
    }
    r
}

unsafe extern "C" fn log_message(ty: u32, msg: *const std::ffi::c_char) {
    if msg.is_null() {
        return;
    }
    // SAFETY: Streamline passes a NUL-terminated message.
    let text = unsafe { std::ffi::CStr::from_ptr(msg) }.to_string_lossy();
    let text = text.trim_end();
    match ty {
        0 => tracing::debug!("Streamline: {text}"),
        1 => tracing::warn!("Streamline: {text}"),
        _ => tracing::error!("Streamline: {text}"),
    }
}

/// The window's swap chain as Streamline's DLSS-G proxy; `None` (with a
/// `DLSS-G:` warning) makes the plain one.
pub(crate) fn create_swap_chain(
    factory: &IDXGIFactory2,
    device: &ID3D12Device,
    queue: &ID3D12CommandQueue,
    hwnd: HWND,
    desc: &DXGI_SWAP_CHAIN_DESC1,
) -> Option<IDXGISwapChain3> {
    if !crate::camera::on() {
        tracing::warn!(
            "DLSS-G: VICTORY_CAMERA_CAPTURE=1 is not set; without camera constants no frame is generated"
        );
    }
    let api = match sl::api() {
        Ok(a) => a,
        Err(why) => {
            tracing::warn!(
                why,
                "DLSS-G: Streamline not loaded (VICTORY_STREAMLINE_DIR); frame generation stays off"
            );
            crate::dlssg_status::not_started(&format!("Streamline not loaded ({why})"));
            return None;
        }
    };
    match start(api, factory, device, queue, hwnd, desc) {
        Ok(chain) => Some(chain),
        Err(why) => {
            tracing::warn!("DLSS-G: {why}; frame generation stays off, presenting without it");
            crate::dlssg_status::not_started(&why);
            None
        }
    }
}

fn wide(p: &std::path::Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain([0]).collect()
}

fn start(
    api: &'static Api,
    factory: &IDXGIFactory2,
    device: &ID3D12Device,
    queue: &ID3D12CommandQueue,
    hwnd: HWND,
    desc: &DXGI_SWAP_CHAIN_DESC1,
) -> Result<IDXGISwapChain3, String> {
    let plugins = api
        .path
        .parent()
        .ok_or("the interposer has no folder")?
        .to_path_buf();
    let logs = std::env::temp_dir().join("victory-streamline");
    let _ = std::fs::create_dir_all(&logs);
    let (plugins_w, logs_w) = (wide(&plugins), wide(&logs));
    let paths = [plugins_w.as_ptr()];
    let features = [sl::FEATURE_DLSS_G, sl::FEATURE_REFLEX, sl::FEATURE_PCL];
    let mut pref = sl::Preferences::new();
    pref.paths_to_plugins = paths.as_ptr();
    pref.num_paths_to_plugins = 1;
    pref.path_to_logs_and_data = logs_w.as_ptr();
    pref.log_message_callback = Some(log_message);
    pref.flags = sl::PREF_DISABLE_CL_STATE_TRACKING
        | sl::PREF_USE_MANUAL_HOOKING
        | sl::PREF_USE_FRAME_BASED_RESOURCE_TAGGING;
    pref.features_to_load = features.as_ptr();
    pref.num_features_to_load = features.len() as u32;
    pref.engine_version = c"1.0".as_ptr();
    pref.project_id = PROJECT_ID.as_ptr();
    // SAFETY: preferences and the strings they point at live through the call.
    let r = unsafe { (api.init)(&pref, sl::SDK_VERSION) };
    if r != sl::OK {
        return Err(format!("slInit refused: {}", sl::result_name(r)));
    }
    match start_after_init(api, factory, device, queue, hwnd, desc) {
        Ok(chain) => Ok(chain),
        Err(why) => {
            // SAFETY: Streamline was started above and nothing of it is kept.
            unsafe { (api.shutdown)() };
            Err(why)
        }
    }
}

fn check(what: &str, r: i32) -> Result<(), String> {
    if r == sl::OK {
        Ok(())
    } else {
        Err(format!("{what}: {}", sl::result_name(r)))
    }
}

fn start_after_init(
    api: &'static Api,
    factory: &IDXGIFactory2,
    device: &ID3D12Device,
    queue: &ID3D12CommandQueue,
    hwnd: HWND,
    desc: &DXGI_SWAP_CHAIN_DESC1,
) -> Result<IDXGISwapChain3, String> {
    // SAFETY: Streamline calls with live objects and out structures.
    unsafe {
        check("slSetD3DDevice", (api.set_d3d_device)(device.as_raw()))?;
        let luid = device.GetAdapterLuid();
        let mut bytes = [0u8; 8];
        bytes[..4].copy_from_slice(&luid.LowPart.to_le_bytes());
        bytes[4..].copy_from_slice(&luid.HighPart.to_le_bytes());
        let adapter = sl::AdapterInfo::luid(&bytes);
        check(
            "DLSS-G not supported here (slIsFeatureSupported)",
            (api.is_feature_supported)(sl::FEATURE_DLSS_G, &adapter),
        )?;
        let mut loaded = false;
        let _ = (api.is_feature_loaded)(sl::FEATURE_DLSS_G, &mut loaded);
        let mut version = sl::FeatureVersion::new();
        let _ = (api.get_feature_version)(sl::FEATURE_DLSS_G, &mut version);
        let set_options: sl::DlssgSetOptions =
            std::mem::transmute(api.feature_function(sl::FEATURE_DLSS_G, c"slDLSSGSetOptions")?);
        let get_state: sl::DlssgGetState =
            std::mem::transmute(api.feature_function(sl::FEATURE_DLSS_G, c"slDLSSGGetState")?);
        let reflex_set: sl::ReflexSetOptions =
            std::mem::transmute(api.feature_function(sl::FEATURE_REFLEX, c"slReflexSetOptions")?);
        let reflex_sleep: sl::ReflexSleep =
            std::mem::transmute(api.feature_function(sl::FEATURE_REFLEX, c"slReflexSleep")?);
        let set_marker: sl::PclSetMarker =
            std::mem::transmute(api.feature_function(sl::FEATURE_PCL, c"slPCLSetMarker")?);
        check(
            "slReflexSetOptions",
            reflex_set(&sl::ReflexOptions::new(sl::REFLEX_LOW_LATENCY)),
        )?;
        let mut raw = factory.clone().into_raw();
        let r = (api.upgrade_interface)(&mut raw);
        let proxy_factory = IDXGIFactory2::from_raw(raw);
        check("slUpgradeInterface(factory)", r)?;
        let chain = proxy_factory
            .CreateSwapChainForHwnd(queue, hwnd, desc, None, None)
            .map_err(|e| format!("the proxy factory refused the swap chain: {e}"))?
            .cast::<IDXGISwapChain3>()
            .map_err(|e| format!("the proxy swap chain is not IDXGISwapChain3: {e}"))?;
        crate::fg_capture::start(&chain);
        let mut options = sl::DlssgOptions::new();
        options.mode = sl::DLSSG_MODE_OFF;
        options.num_frames_to_generate = 1;
        options.flags = sl::DLSSG_FLAG_RETAIN_RESOURCES_WHEN_OFF;
        options.num_back_buffers = desc.BufferCount;
        options.color_width = desc.Width;
        options.color_height = desc.Height;
        options.color_buffer_format = desc.Format.0 as u32;
        let mut token: sl::FrameToken = std::ptr::null();
        check(
            "slGetNewFrameToken",
            (api.get_new_frame_token)(&mut token, &0),
        )?;
        let mut state = sl::DlssgState::new();
        let caps = get_state(&viewport(), &mut state, std::ptr::null());
        let (max_generated, dynamic_ok) = if caps == sl::OK {
            (state.num_frames_to_generate_max, state.is_dynamic_mfg_supported == sl::TRUE)
        } else {
            (0, false)
        };
        crate::dlssg_status::set_caps(max_generated, dynamic_ok);
        REFLEX_PACING.store(false, Ordering::Relaxed);
        *SESSION.lock().unwrap_or_else(|e| e.into_inner()) = Some(Session {
            api,
            set_options,
            get_state,
            reflex_set,
            reflex_sleep,
            set_marker,
            options,
            frame: 0,
            token,
            simulating: None,
            reflex_cap_us: 0,
            on: false,
            max_generated,
            dynamic_ok,
            told_mult: None,
            st_real: 0,
            st_generating: 0,
            st_since: Instant::now(),
            last_fpp: 0,
            hwnd: hwnd.0 as isize,
            blur_resets: 0,
            deform_resets: 0,
            last_real: None,
            gap_resets: 0,
            long_gaps: 0,
            reset_next: true,
            last: None,
            upscaled_now: false,
            camera_render: None,
            told_camera: false,
            switches: 0,
            real: 0,
            generating: 0,
            upscale_tags: 0,
            camera_tags: 0,
            held_tags: 0,
            held_cameras: 0,
            cameras: crate::camera_tag::CameraHold::default(),
            off_why: String::new(),
            since: Instant::now(),
            told_constants: false,
            told_tags: false,
            told_hudless: false,
        });
        ACTIVE.store(true, Ordering::Relaxed);
        tracing::info!(
            dll = %api.path.display(),
            width = desc.Width,
            height = desc.Height,
            format = desc.Format.0,
            loaded,
            sl = ?(version.sl.major, version.sl.minor, version.sl.build),
            ngx = ?(version.ngx.major, version.ngx.minor, version.ngx.build),
            asked = %asked_frames().map_or("auto".to_owned(), |n| format!("{}x", n + 1)),
            caps = sl::result_name(caps),
            max_mult = max_generated + 1,
            dynamic_ok,
            "DLSS-G: Streamline proxy swap chain (VICTORY_FRAME_GEN=dlss, manual hooking, Reflex low latency)"
        );
        Ok(chain)
    }
}

fn texture_tag(
    resource: &mut sl::Resource,
    ty: u32,
    lifecycle: u32,
    extent: sl::Extent,
) -> sl::ResourceTag {
    sl::ResourceTag::new(resource, ty, lifecycle, extent)
}

/// Tags the title's depth and motion vectors for this frame (copied now on
/// `list`, where they are readable by shaders) and keeps the upscale's
/// values for the constants. Nothing without the proxy swap chain.
pub(crate) fn tag_inputs(list: &ID3D12GraphicsCommandList, inputs: &crate::framegen::Inputs<'_>) {
    if !active() {
        return;
    }
    let mut guard = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = guard.as_mut() else {
        return;
    };
    s.last = Some(Upscaled {
        render: inputs.render,
        jitter: inputs.jitter,
        motion_scale: inputs.motion_scale,
        near: inputs.near,
        far: inputs.far,
        reset: inputs.reset,
    });
    let (Some(depth), Some(motion)) = (inputs.depth, inputs.motion) else {
        return;
    };
    s.upscaled_now = true;
    tag_depth_motion(s, list, depth, motion, inputs.render);
}

/// Without an upscale this frame: tags the velocity pass's depth and motion
/// vectors (`camera_copy::tag_textures`, `VICTORY_CAMERA_CAPTURE=1`), moved
/// to a shader-read state on `list` (at `point`, which runs after the
/// velocity pass) for Streamline's copy and back. Once a frame.
pub(crate) fn tag_from_camera(list: &crate::host::HostList, point: crate::camera_tag::Point) {
    if !active() {
        return;
    }
    let mut guard = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = guard.as_mut() else {
        return;
    };
    if s.upscaled_now || s.camera_render.is_some() {
        return;
    }
    let Some(((depth, motion), age)) = crate::camera_copy::tag_textures(point) else {
        return;
    };
    s.held_tags += u64::from(age > 0);
    // SAFETY: a live host texture.
    let desc = unsafe { motion.texture.GetDesc() };
    let render = [desc.Width as u32, desc.Height];
    let back = [
        crate::camera_copy::move_to(list, &depth, SHADER_READ),
        crate::camera_copy::move_to(list, &motion, SHADER_READ),
    ];
    tag_depth_motion(s, &list.list, &depth.texture, &motion.texture, render);
    crate::fg_mv_dump::record(&list.list, &motion.texture, D3D12_RESOURCE_STATES(SHADER_READ as i32));
    for (t, b) in [&depth, &motion].into_iter().zip(back) {
        if let Some(before) = b {
            crate::camera_copy::move_to(list, t, before);
        }
    }
    s.camera_render = Some(render);
    if !s.told_camera {
        s.told_camera = true;
        // SAFETY: a live host texture.
        let d = unsafe { depth.texture.GetDesc() };
        let depth_size = [d.Width as u32, d.Height];
        tracing::info!(
            render = ?render,
            motion_format = desc.Format.0,
            depth_format = d.Format.0,
            depth_size = ?depth_size,
            "DLSS-G: depth and motion vectors from the camera's velocity pass (no upscale hook)"
        );
        if depth_size != render {
            tracing::warn!(
                ?depth_size,
                motion_size = ?render,
                "DLSS-G: the camera's depth and motion vectors differ in size; tagged at the motion size"
            );
        }
    }
}

/// The constants' upscale values from the camera when [`tag_from_camera`]
/// tagged this frame: motion in render pixels (previous minus current, as
/// DLSS-G wants) scaled to UV by the camera's scale, its jitter, reversed
/// depth (near 1).
pub(crate) fn from_camera(cam: &FrameCamera, render: [u32; 2]) -> Option<Upscaled> {
    let d = cam.camera.as_ref()?;
    let scale = |i: usize| cam.mv_scale[i] * render[i] as f32;
    Some(Upscaled {
        render,
        jitter: cam.jitter_px,
        motion_scale: [scale(0), scale(1)],
        // Reversed depth: `constants` reads near > far as inverted.
        near: d.near.max(d.far),
        far: d.near.min(d.far),
        reset: false,
    })
}

/// Why DLSS-G is off when nothing gave this frame depth and motion vectors.
const NOTHING_TAGGED: &str = "no upscale and no camera depth/motion tagged this frame (velocity pass, or the first UI draw after PS_TAA2_SpatialUpscale, not seen)";

/// The constants' upscale values for this frame: the upscale's when it
/// tagged this frame's depth and motion, else the camera's when
/// [`tag_from_camera`] did (`render`: the size it tagged), else none: an
/// earlier frame's values without this frame's tags would make DLSS-G
/// generate from inputs Streamline does not have.
pub(crate) fn frame_upscale(
    upscaled_now: bool,
    camera_render: Option<[u32; 2]>,
    last: Option<&Upscaled>,
    cam: Option<&FrameCamera>,
) -> Option<Upscaled> {
    if upscaled_now {
        return last.copied();
    }
    from_camera(cam?, camera_render?)
}

/// Tags `depth` and `motion` (in [`SHADER_READ`] on `list`) for this frame.
fn tag_depth_motion(
    s: &mut Session,
    list: &ID3D12GraphicsCommandList,
    depth: &ID3D12Resource,
    motion: &ID3D12Resource,
    render: [u32; 2],
) {
    let extent = sl::Extent {
        top: 0,
        left: 0,
        width: render[0],
        height: render[1],
    };
    let mut d = sl::Resource::texture(depth.as_raw(), SHADER_READ);
    let mut m = sl::Resource::texture(motion.as_raw(), SHADER_READ);
    let tags = [
        texture_tag(
            &mut d,
            sl::BUFFER_DEPTH,
            sl::LIFECYCLE_ONLY_VALID_NOW,
            extent,
        ),
        texture_tag(
            &mut m,
            sl::BUFFER_MOTION_VECTORS,
            sl::LIFECYCLE_ONLY_VALID_NOW,
            extent,
        ),
    ];
    let token = s.token;
    // SAFETY: live resources and list; the tags are copied by Streamline.
    let r = unsafe {
        (s.api.set_tag_for_frame)(
            token,
            &viewport(),
            tags.as_ptr(),
            tags.len() as u32,
            list.as_raw(),
        )
    };
    if r != sl::OK && !s.told_tags {
        s.told_tags = true;
        tracing::warn!(
            result = sl::result_name(r),
            "DLSS-G: depth and motion vectors not tagged"
        );
    }
}

/// A column-vector matrix (`camera.rs`) as Streamline's row-vector one.
fn transpose(m: &Mat4) -> sl::Float4x4 {
    let mut t = [[0.0; 4]; 4];
    for (r, row) in m.iter().enumerate() {
        for (c, v) in row.iter().enumerate() {
            t[c][r] = *v;
        }
    }
    t
}

/// The frame's constants, or why there are none.
pub(crate) fn constants(
    cam: Option<&FrameCamera>,
    up: Option<&Upscaled>,
) -> Result<sl::Constants, String> {
    let cam = cam.ok_or("no camera (VICTORY_CAMERA_CAPTURE=1)")?;
    if !cam.valid {
        return Err(format!("camera not valid: {}", cam.why));
    }
    let d = cam.camera.as_ref().ok_or("no camera matrices")?;
    let up = up.ok_or(NOTHING_TAGGED)?;
    if up.render[0] == 0 || up.render[1] == 0 {
        return Err("no render size".into());
    }
    // Streamline wants the projection without the jitter (given apart).
    let mut proj = d.proj;
    proj[0][2] = 0.0;
    proj[1][2] = 0.0;
    let view_proj = crate::camera::mul(&proj, &d.view);
    let inv = crate::camera::inverse(&view_proj).ok_or("singular view-projection")?;
    let clip_to_prev = crate::camera::mul(&d.prev_view_proj, &inv);
    let prev_to_clip = crate::camera::inverse(&clip_to_prev).ok_or("singular clip-to-previous")?;
    let proj_inv = crate::camera::inverse(&proj).ok_or("singular projection")?;
    let finite = |v: f32| v.is_finite() && v > 0.0;
    let (near, far) = (up.near.min(up.far), up.near.max(up.far));
    let (near, far) = (
        if finite(near) {
            near
        } else {
            d.near.min(d.far)
        },
        if finite(far) { far } else { 1.0e5 },
    );
    let scale = |s: f32, n: u32| if s == 0.0 { 1.0 } else { s / n as f32 };
    let mut c = sl::Constants::new();
    c.camera_view_to_clip = transpose(&proj);
    c.clip_to_camera_view = transpose(&proj_inv);
    c.clip_to_prev_clip = transpose(&clip_to_prev);
    c.prev_clip_to_clip = transpose(&prev_to_clip);
    c.jitter_offset = up.jitter;
    c.mvec_scale = [
        scale(up.motion_scale[0], up.render[0]),
        scale(up.motion_scale[1], up.render[1]),
    ];
    c.camera_pos = [0.0; 3];
    c.camera_up = d.up;
    c.camera_right = d.right;
    c.camera_fwd = d.forward;
    c.camera_near = near;
    c.camera_far = far;
    c.camera_fov = d.fov_y;
    c.camera_aspect_ratio = d.aspect;
    c.depth_inverted = if up.near > up.far {
        sl::TRUE
    } else {
        sl::FALSE
    };
    c.camera_motion_included = sl::TRUE;
    c.motion_vectors_3d = sl::FALSE;
    c.reset = if up.reset { sl::TRUE } else { sl::FALSE };
    Ok(c)
}

/// The camera job's HUD-less copy of this camera's frame, when it made one.
fn hudless_for(cam: Option<&FrameCamera>) -> Option<crate::camera_copy::Hudless> {
    let cam = cam?;
    if !crate::camera_copy::hudless_on() || cam.hudless.is_none() {
        return None;
    }
    crate::camera_copy::hudless().filter(|h| h.frame == cam.frame)
}

/// Before the proxy's `Present`: the frame's constants (DLSS-G on while they
/// exist, off otherwise), the backbuffer tag and the markers up to
/// `ePresentStart`.
pub(crate) fn before_present() {
    if !active() {
        return;
    }
    before_present_with(crate::camera::latest());
}

fn before_present_with(latest: Option<std::sync::Arc<FrameCamera>>) {
    let mut guard = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = guard.as_mut() else {
        return;
    };
    let hold = if crate::camera_tag::every_frame() {
        crate::camera_tag::HOLD_FRAMES
    } else {
        0
    };
    let (cam, held) = s.cameras.pick(latest, hold);
    s.held_cameras += u64::from(held);
    let gap_ms = s.last_real.replace(Instant::now()).map_or(0.0, |t| t.elapsed().as_secs_f64() * 1000.0);
    s.long_gaps += u64::from(gap_too_long(gap_ms, STREAMLINE_TIMER_RESET_MS));
    let cam = cam.as_deref();
    let (frame, token) = (s.frame, s.token);
    let up = frame_upscale(s.upscaled_now, s.camera_render, s.last.as_ref(), cam);
    let consts = constants(cam, up.as_ref());
    if let Err(why) = &consts {
        s.off_why.clone_from(why);
    }
    let want = consts.is_ok();
    if want && !s.on && s.max_generated == 0 {
        refresh_caps(s);
    }
    let asked = asked_frames();
    let (on_mode, frames) = pick_frames(asked, s.max_generated, s.dynamic_ok);
    let mode = if want { on_mode } else { sl::DLSSG_MODE_OFF };
    let mut r = sl::OK;
    let flags = show_generated_flags(s.options.flags, show_generated_on());
    if mode != s.options.mode || frames != s.options.num_frames_to_generate || flags != s.options.flags {
        s.options.mode = mode;
        s.options.num_frames_to_generate = frames;
        s.options.flags = flags;
        // SAFETY: on the presenting thread, before its present.
        r = unsafe { (s.set_options)(&viewport(), &s.options) };
    }
    if want && s.told_mult != Some((mode, frames)) {
        s.told_mult = Some((mode, frames));
        tracing::info!(
            requested = %asked.map_or("auto".to_owned(), |n| format!("{}x", n + 1)),
            used = %mult_name(mode, frames),
            max_mult = s.max_generated + 1,
            dynamic_ok = s.dynamic_ok,
            result = sl::result_name(r),
            "DLSS-G: multiplier (VICTORY_FRAME_GEN_MULT, never above the device's most)"
        );
    }
    if want != s.on {
        s.on = want;
        s.reset_next |= want;
        s.switches += 1;
        if s.switches <= 20 || s.switches.is_power_of_two() {
            match &consts {
                Ok(_) => tracing::info!(
                    switches = s.switches,
                    result = sl::result_name(r),
                    "DLSS-G: generating"
                ),
                Err(why) => tracing::info!(
                    switches = s.switches,
                    result = sl::result_name(r),
                    "DLSS-G: paused ({why})"
                ),
            }
        }
    }
    let cap_us = desired_reflex_cap_us(reflex_pace_on(), s.on, crate::pacing::cap_us());
    if cap_us != s.reflex_cap_us {
        let options = sl::ReflexOptions::with_limit(sl::REFLEX_LOW_LATENCY, cap_us);
        // SAFETY: filled options on the presenting thread.
        let r = unsafe { (s.reflex_set)(&options) };
        s.reflex_cap_us = cap_us;
        REFLEX_PACING.store(cap_us > 0, Ordering::Relaxed);
        tracing::info!(
            frame_limit_us = cap_us,
            result = sl::result_name(r),
            "DLSS-G: Reflex frame_limit_us pacing updated (VICTORY_FG_REFLEX_PACE=1)"
        );
    }
    if let Ok(mut c) = consts {
        if s.reset_next {
            c.reset = sl::TRUE;
            s.reset_next = false;
        }
        let now = crate::camera::frame();
        if blur_reset_on() && blur_recent(SCREEN_BLUR_FRAME.load(Ordering::Relaxed), now) {
            c.reset = sl::TRUE;
            s.blur_resets += 1;
        }
        if deform_recent(DEFORM_FRAME.load(Ordering::Relaxed), now, deform_reset_frames()) {
            c.reset = sl::TRUE;
            s.deform_resets += 1;
        }
        if gap_too_long(gap_ms, gap_reset_ms()) {
            c.reset = sl::TRUE;
            s.gap_resets += 1;
        }
        let (mv, jit) = signs();
        c.mvec_scale = c.mvec_scale.map(|v| v * mv);
        c.jitter_offset = c.jitter_offset.map(|v| v * jit);
        // SAFETY: plain constants; Streamline keeps a copy.
        let r = unsafe { (s.api.set_constants)(&c, token, &viewport()) };
        if r != sl::OK && !s.told_constants {
            s.told_constants = true;
            tracing::warn!(result = sl::result_name(r), "DLSS-G: constants refused");
        }
    }
    let back_extent = sl::Extent {
        top: 0,
        left: 0,
        width: s.options.color_width,
        height: s.options.color_height,
    };
    let mut back = sl::Resource::texture(std::ptr::null_mut(), 0);
    let mut tags = vec![texture_tag(
        &mut back,
        sl::BUFFER_BACKBUFFER,
        sl::LIFECYCLE_VALID_UNTIL_PRESENT,
        back_extent,
    )];
    let hudless = hudless_for(cam);
    let mut hud_resource;
    if let Some(h) = &hudless {
        if !s.told_hudless {
            s.told_hudless = true;
            tracing::info!(
                width = h.width,
                height = h.height,
                format = h.format.0,
                back = ?(back_extent.width, back_extent.height),
                "DLSS-G: tagging the HUD-less colour (VICTORY_CAMERA_HUDLESS=1)"
            );
        }
        hud_resource = sl::Resource::texture(h.resource.as_raw(), HUDLESS_STATE);
        tags.push(texture_tag(
            &mut hud_resource,
            sl::BUFFER_HUDLESS_COLOR,
            sl::LIFECYCLE_VALID_UNTIL_PRESENT,
            sl::Extent {
                top: 0,
                left: 0,
                width: h.width,
                height: h.height,
            },
        ));
    }
    let need_sim_start = reflex_pace_on() && s.simulating != Some(frame);
    s.simulating = None;
    // SAFETY: Streamline calls with its token and our structures.
    unsafe {
        let _ = (s.api.set_tag_for_frame)(token, &viewport(), tags.as_ptr(), tags.len() as u32, std::ptr::null_mut());
        if need_sim_start {
            let _ = (s.set_marker)(sl::MARKER_SIMULATION_START, token);
        }
        for m in [
            sl::MARKER_SIMULATION_END,
            sl::MARKER_RENDER_SUBMIT_START,
            sl::MARKER_RENDER_SUBMIT_END,
            sl::MARKER_PRESENT_START,
        ] {
            let _ = (s.set_marker)(m, token);
        }
    }
}

/// After the proxy's `Present`: `ePresentEnd`, now and then the `DLSS-G:
/// window` line, the next frame's token, `slReflexSleep` and
/// `eSimulationStart`.
pub(crate) fn after_present() {
    if !active() {
        return;
    }
    crate::fg_mv_dump::after_present();
    let (sleep, marker, token, next_frame) = {
        let mut guard = SESSION.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = guard.as_mut() else {
            return;
        };
        let token = s.token;
        // SAFETY: Streamline calls with its token and our structures.
        unsafe {
            let _ = (s.set_marker)(sl::MARKER_PRESENT_END, token);
        }
        s.real += 1;
        s.generating += u64::from(s.on);
        crate::fg_capture::after_present(s.on && show_generated_on());
        s.upscale_tags += u64::from(s.upscaled_now);
        s.camera_tags += u64::from(!s.upscaled_now && s.camera_render.is_some());
        s.upscaled_now = false;
        s.camera_render = None;
        s.st_real += 1;
        s.st_generating += u64::from(s.on);
        if s.st_since.elapsed() >= STATUS_EVERY {
            publish_status(s);
        }
        if s.since.elapsed() >= WINDOW {
            let mut state = sl::DlssgState::new();
            // The options as set, asking for the VRAM estimate (the line's
            // `vram_mb`); the flag is not kept for `slDLSSGSetOptions`.
            let flags = s.options.flags;
            s.options.flags |= sl::DLSSG_FLAG_REQUEST_VRAM_ESTIMATE;
            // SAFETY: on the presenting thread; an out structure and our options.
            let r = unsafe { (s.get_state)(&viewport(), &mut state, &s.options) };
            s.options.flags = flags;
            if r == sl::OK {
                s.max_generated = state.num_frames_to_generate_max;
                s.dynamic_ok = state.is_dynamic_mfg_supported == sl::TRUE;
                s.last_fpp = state.num_frames_actually_presented;
                crate::dlssg_status::set_caps(s.max_generated, s.dynamic_ok);
            }
            let secs = s.since.elapsed().as_secs_f64();
            let (aside_calls, aside_skipped, aside_ms) = crate::dlssg_aside::take_counts();
            let slept_us = SLEPT[0].swap(0, std::sync::atomic::Ordering::Relaxed);
            let sleeps = SLEPT[1].swap(0, std::sync::atomic::Ordering::Relaxed);
            tracing::info!(
                result = sl::result_name(r),
                real = s.real,
                real_fps = format_args!("{:.1}", s.real as f64 / secs),
                reflex_sleeps = sleeps,
                reflex_sleep_ms_per_real = format_args!("{:.2}", slept_us as f64 / 1000.0 / s.real.max(1) as f64),
                generating_presents = s.generating,
                upscale_tags = s.upscale_tags,
                camera_tags = s.camera_tags,
                held_tags = s.held_tags,
                held_cameras = s.held_cameras,
                every_frame = crate::camera_tag::every_frame(),
                frames_per_present = state.num_frames_actually_presented,
                generating = s.on,
                off_why = %s.off_why,
                status = %sl::dlssg_status(state.status),
                max_generated = state.num_frames_to_generate_max,
                multiplier = %mult_name(s.options.mode, s.options.num_frames_to_generate),
                vram_mb = state.estimated_vram_usage_in_bytes >> 20,
                focused = focused(s.hwnd),
                blur_resets = s.blur_resets,
                deform_frames = DEFORM_COUNT.swap(0, Ordering::Relaxed),
                deform_resets = s.deform_resets,
                gap_resets = s.gap_resets,
                long_gaps = s.long_gaps,
                aside = crate::dlssg_aside::on(),
                aside_calls,
                aside_skipped,
                aside_sleep_ms = format_args!("{aside_ms:.0}"),
                "DLSS-G: window"
            );
            s.blur_resets = 0;
            s.deform_resets = 0;
            s.gap_resets = 0;
            s.long_gaps = 0;
            (s.real, s.generating, s.since) = (0, 0, Instant::now());
            (s.upscale_tags, s.camera_tags) = (0, 0);
            (s.held_tags, s.held_cameras) = (0, 0);
            s.off_why.clear();
        }
        let next_frame = s.frame.wrapping_add(1);
        s.frame = next_frame;
        let mut next: sl::FrameToken = std::ptr::null();
        // SAFETY: an out pointer and the frame index under the `SESSION` lock.
        let r = unsafe { (s.api.get_new_frame_token)(&mut next, &next_frame) };
        if r == sl::OK {
            s.token = next;
        }
        (s.reflex_sleep, s.set_marker, s.token, next_frame)
    };
    // Outside the lock: the sleep may hold this thread for a while
    // (`VICTORY_REFLEX_ASIDE=1`: on a thread of its own instead).
    // SAFETY: Streamline calls with its token.
    unsafe {
        if sleep_on() && !(crate::dlssg_aside::on() && crate::dlssg_aside::hand(sleep, token)) {
            let began = Instant::now();
            let _ = sleep(token);
            let us = began.elapsed().as_micros() as u64;
            SLEPT[0].fetch_add(us, std::sync::atomic::Ordering::Relaxed);
            SLEPT[1].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            crate::pace_waits::reflex_slept(us);
        }
        let _ = marker(sl::MARKER_SIMULATION_START, token);
    }
    let mut guard = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = guard.as_mut()
        && s.frame == next_frame
    {
        s.simulating = Some(next_frame);
    }
}

#[cfg(test)]
#[path = "dlssg_tests.rs"]
mod tests;
