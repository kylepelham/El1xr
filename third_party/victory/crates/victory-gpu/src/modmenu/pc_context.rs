//! (El1xr, #428) What the PC controls (`VICTORY_PC_CONTROLS=1`, in the HLE's `gameinput`) read
//! from the game, through the trainer's natives on the title's thread (every [`EVERY`] game
//! ticks while the controls are on; the trainer's native table, `VICTORY_MOD_MENU=1`, must be
//! up): the player's position, and whether the player is seated in a vehicle
//! (`IS_PED_SITTING_IN_ANY_VEHICLE`, named by openrage's 1.0.2.1 native list), which picks the
//! bindings' context.
//!
//! `VICTORY_PC_TRACE=1` (diag, off by default) logs a `pc trace:` line [`TRACE_HZ`] times a
//! second: seconds after the world's first frame, the player's position, the renderer camera's
//! yaw and pitch (`VICTORY_TRAINER_CAMERA=1` for those), and what the controls last put on the
//! right stick, in which context: the stick-to-turn-rate response is measured from these lines.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering::Relaxed};

use victory_core::settings::Live;

use super::spot::rotation;
use super::teleport::{Native, coords, player};

/// Game ticks between position reads.
pub const EVERY: u64 = 3;
pub const TRACE_HZ: u64 = 10;

/// `GET_GAME_TIMER()`: the game's clock in ms (it runs slower than the wall clock when the
/// frame rate is under the title's lowest step), for turn rates per game second in the trace.
pub const NATIVE_GET_GAME_TIMER: u64 = 0x582c_0998_b098_1713;

/// `IS_PED_SITTING_IN_ANY_VEHICLE(ped)`: 2 argument cells, a BOOL back.
pub const NATIVE_IS_PED_SITTING_IN_ANY_VEHICLE: u64 = 0x1246_0107_7d95_5a79;

/// The controls are on (`VICTORY_PC_CONTROLS=1`, live) or traced.
pub fn on() -> bool {
    static ON: Live = Live::flag("VICTORY_PC_CONTROLS");
    ON.get_bool() || trace_on()
}

fn trace_on() -> bool {
    static ON: Live = Live::flag("VICTORY_PC_TRACE");
    ON.get_bool()
}

/// What the game last said: 0 not known, 1 not seated, 2 seated in a vehicle.
static SEATED: AtomicU8 = AtomicU8::new(0);

/// Whether the player is seated in a vehicle, as the game last said; `None` when not read.
pub fn seated() -> Option<bool> {
    match SEATED.load(Relaxed) {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}

/// Asks for a picture of the next frame (`VICTORY_SNAP_DIR`), for the PC proof script.
pub fn snap() -> Result<(), String> {
    crate::snap::request()
}

static POS: Mutex<Option<[f32; 3]>> = Mutex::new(None);
static TICKS: AtomicU64 = AtomicU64::new(0);
static LAST_TRACE_MS: AtomicU64 = AtomicU64::new(0);
/// What the controls last sent: right stick x and y (f32 bits), the context (0 foot, 1
/// vehicle), mouse counts in the last poll, the buttons, left stick x and y and the left and
/// right triggers (f32 bits).
static SENT: [AtomicU32; 10] = [const { AtomicU32::new(0) }; 10];

/// The player's last position read, if any.
pub fn player_pos() -> Option<[f32; 3]> {
    *POS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Seconds after the world's first frame, `None` before it.
pub fn world_secs() -> Option<f64> {
    let now = crate::host::now_ms();
    crate::load_rate::world_ms().map(|w| now.saturating_sub(w) as f64 / 1000.0)
}

/// What the controls sent this poll, for the trace: right stick, context, mouse counts, buttons,
/// and left stick and triggers (`[lx, ly, lt, rt]`).
pub fn note_sent(rx: f32, ry: f32, vehicle: bool, dx: i32, dy: i32, buttons: u32, rest: [f32; 4]) {
    SENT[0].store(rx.to_bits(), Relaxed);
    SENT[1].store(ry.to_bits(), Relaxed);
    SENT[2].store(u32::from(vehicle), Relaxed);
    SENT[3].store(dx as u32, Relaxed);
    SENT[4].store(dy as u32, Relaxed);
    SENT[5].store(buttons, Relaxed);
    for (i, v) in rest.into_iter().enumerate() {
        SENT[6 + i].store(v.to_bits(), Relaxed);
    }
}

/// The renderer camera's frame, and its pitch and yaw (degrees) when the camera record is read.
fn camera() -> (Option<u64>, Option<[f32; 2]>) {
    let Some(cam) = crate::camera::latest() else {
        return (None, None);
    };
    (
        Some(cam.frame),
        cam.camera.as_ref().map(|c| rotation(c.forward)),
    )
}

/// The game-thread step.
pub fn tick(call: &mut Native) {
    if !on() || TICKS.fetch_add(1, Relaxed) % EVERY != 0 {
        return;
    }
    let ped = player(call);
    let pos = ped.and_then(|p| coords(call, p));
    *POS.lock().unwrap_or_else(|e| e.into_inner()) = pos;
    let seated = ped
        .and_then(|p| call(NATIVE_IS_PED_SITTING_IN_ANY_VEHICLE, &p))
        .map(|r| r[0] & 0xff != 0);
    SEATED.store(seated.map_or(0, |s| 1 + u8::from(s)), Relaxed);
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
    let (frame, cam) = camera();
    let cam = cam.map_or("?,?".into(), |[p, y]| format!("{y:.2},{p:.2}"));
    tracing::info!(
        "pc trace: world_s={} pos={} cam_yaw_pitch={cam} rx={:.3} ry={:.3} ctx={} seated={} game_ms={} mouse={},{} frame={} buttons={:#x} lx={:.2} ly={:.2} lt={:.2} rt={:.2}",
        world_secs().map_or("?".into(), |s| format!("{s:.2}")),
        show(pos),
        f(0),
        f(1),
        if SENT[2].load(Relaxed) == 1 {
            "vehicle"
        } else {
            "foot"
        },
        seated.map_or("?", |s| if s { "1" } else { "0" }),
        call(NATIVE_GET_GAME_TIMER, &[]).map_or("?".into(), |r| (r[0] as u32).to_string()),
        SENT[3].load(Relaxed) as i32,
        SENT[4].load(Relaxed) as i32,
        frame.map_or("?".into(), |f| f.to_string()),
        SENT[5].load(Relaxed),
        f(6),
        f(7),
        f(8),
        f(9),
    );
}
