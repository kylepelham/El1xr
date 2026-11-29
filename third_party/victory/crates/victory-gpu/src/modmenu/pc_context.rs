//! (El1xr, #428) What the PC controls (`VICTORY_PC_CONTROLS=1`, in the HLE's `gameinput`) read
//! from the game: the player's position, from the trainer's natives on the title's thread (every
//! [`EVERY`] game ticks while the controls are on), which confirms entering a vehicle.
//!
//! `VICTORY_PC_TRACE=1` (diag, off by default) logs a `pc trace:` line [`TRACE_HZ`] times a
//! second: seconds after the world's first frame, the player's position, the renderer camera's
//! yaw and pitch (`VICTORY_TRAINER_CAMERA=1` for those), and what the controls last put on the
//! right stick, in which context: the stick-to-turn-rate response is measured from these lines.

use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

use super::spot::rotation;
use super::teleport::{Native, coords, player};

/// Game ticks between position reads.
pub const EVERY: u64 = 3;
pub const TRACE_HZ: u64 = 10;

fn flag(var: &str) -> bool {
    std::env::var(var).is_ok_and(|v| v.trim() == "1")
}

/// The controls are on (`VICTORY_PC_CONTROLS=1`) or traced.
pub fn on() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| flag("VICTORY_PC_CONTROLS") || trace_on());
    *ON
}

fn trace_on() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| flag("VICTORY_PC_TRACE"));
    *ON
}

static POS: Mutex<Option<[f32; 3]>> = Mutex::new(None);
static TICKS: AtomicU64 = AtomicU64::new(0);
static LAST_TRACE_MS: AtomicU64 = AtomicU64::new(0);
/// What the controls last sent: right stick x and y (f32 bits), and the context (0 foot, 1
/// vehicle), mouse counts in the last poll.
static SENT: [AtomicU32; 5] = [const { AtomicU32::new(0) }; 5];

/// The player's last position read, if any.
pub fn player_pos() -> Option<[f32; 3]> {
    *POS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Seconds after the world's first frame, `None` before it.
pub fn world_secs() -> Option<f64> {
    let now = crate::host::now_ms();
    crate::load_rate::world_ms().map(|w| now.saturating_sub(w) as f64 / 1000.0)
}

/// The controls' right stick, context and mouse counts, for the trace.
pub fn note_sent(rx: f32, ry: f32, vehicle: bool, dx: i32, dy: i32) {
    SENT[0].store(rx.to_bits(), Relaxed);
    SENT[1].store(ry.to_bits(), Relaxed);
    SENT[2].store(u32::from(vehicle), Relaxed);
    SENT[3].store(dx as u32, Relaxed);
    SENT[4].store(dy as u32, Relaxed);
}

/// The renderer camera's pitch and yaw (degrees), when the camera record is read.
fn camera() -> Option<[f32; 2]> {
    let cam = crate::camera::latest()?;
    cam.camera.as_ref().map(|c| rotation(c.forward))
}

/// The game-thread step.
pub fn tick(call: &mut Native) {
    if !on() || TICKS.fetch_add(1, Relaxed) % EVERY != 0 {
        return;
    }
    let pos = player(call).and_then(|p| coords(call, p));
    *POS.lock().unwrap_or_else(|e| e.into_inner()) = pos;
    if !trace_on() {
        return;
    }
    let ms = crate::host::now_ms();
    let last = LAST_TRACE_MS.load(Relaxed);
    if ms < last + 1000 / TRACE_HZ {
        return;
    }
    LAST_TRACE_MS.store(ms, Relaxed);
    let f = |i: usize| f32::from_bits(SENT[i].load(Relaxed));
    let show =
        |p: Option<[f32; 3]>| p.map_or("?".into(), |[x, y, z]| format!("{x:.2},{y:.2},{z:.2}"));
    let cam = camera().map_or("?,?".into(), |[p, y]| format!("{y:.2},{p:.2}"));
    tracing::info!(
        "pc trace: world_s={} pos={} cam_yaw_pitch={cam} rx={:.3} ry={:.3} ctx={} mouse={},{}",
        world_secs().map_or("?".into(), |s| format!("{s:.2}")),
        show(pos),
        f(0),
        f(1),
        if SENT[2].load(Relaxed) == 1 {
            "vehicle"
        } else {
            "foot"
        },
        SENT[3].load(Relaxed) as i32,
        SENT[4].load(Relaxed) as i32,
    );
}
