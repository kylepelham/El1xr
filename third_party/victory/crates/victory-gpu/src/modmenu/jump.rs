//! (El1xr) The teleports a player uses from F8, `VICTORY_TRAINER_TELEPORT=1` (default off): to the
//! map marker, to a named place ([`super::places`]), to a saved spot, and into the last vehicle.
//!
//! With the switch on, the teleport native is pinned at start on 1.0.2.1 ([`TP_PIN`], the one
//! Find teleport found in game, `_SET_ENTITY_COORDS_AND_HEADING_NO_OFFSET` by openrage's list), so
//! no finder has to run first; a find in the cache still wins. Saved spots are kept in
//! `%LOCALAPPDATA%\victory\trainer_tp_spots.txt` across launches ([`super::teleport`]).
//!
//! A jump ([`Jump`]) freezes the player (or the vehicle they are in), puts them at the target and
//! holds them there, asking for the collision around it, until the ground probe under the target
//! answers; then it sets them down, stops them and lets go:
//! - a saved spot or place (a known height): set down at that height once the ground under it
//!   has loaded, or after [`KNOWN_TICKS`];
//! - the map marker (no height): held at [`HOLD_Z`] and set down [`ABOVE_GROUND`] over the first
//!   ground the probe finds from [`PROBE_Z`] down; if none within [`GROUND_TICKS`], back where
//!   they started.
//!
//! Into last vehicle seats the player in the driver's seat of the title's last vehicle (else the
//! last one the trainer spawned); if they do not end up in it, they are set down beside it.
//!
//! Each start and landing is logged (`mod menu: jump ...`); [`said`] is the short line the
//! Teleport tab shows.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex};

use super::places::{self, Place};
use super::teleport::{self, Native, coords, dist, move_to, pack, player, show, unpack};

pub const VAR: &str = "VICTORY_TRAINER_TELEPORT";

/// The teleport native on 1.0.2.1 and its argument slots (entity, position, heading, three flags):
/// found in game by Find teleport (`train_b5af_box6_trainer_reduced`, 0.00 m off on every jump).
pub const TP_PIN: (u64, usize) = (0xa3df_0fc3_f6e7_1ca9, 8);

// Natives by openrage's list (MIT, `natives-gta6-merged.json`, 1.0.2.1), each handler read here.
/// `IS_WAYPOINT_ACTIVE`: () -> bool.
pub const NATIVE_WAYPOINT_ACTIVE: u64 = 0x3954_a11b_dfd4_e440;
/// `_GET_ACTIVE_WAYPOINT_COORDS`: () -> x, y, z, w in result slots 0-1.
pub const NATIVE_WAYPOINT_COORDS: u64 = 0x3c08_78c4_d64c_f2f8;
/// `_SET_NEW_WAYPOINT_AT_COORD`: (x, y, z, int), one float a slot.
pub const NATIVE_SET_WAYPOINT: u64 = 0x43d5_f41a_ed04_7ff0;
/// `GET_GROUND_Z_AND_NORMAL_FOR_3D_COORD`: (position, float *z, vector *normal) -> bool.
pub const NATIVE_GROUND_Z: u64 = 0x9ce6_1954_d5d6_3565;
/// `REQUEST_COLLISION_AT_COORD`: (position).
pub const NATIVE_REQUEST_COLLISION: u64 = 0x9d5f_cc36_f5c8_df0e;
/// `FREEZE_ENTITY_POSITION`: (entity, bool).
pub const NATIVE_FREEZE: u64 = 0x294e_68ab_8261_0485;
/// `SET_ENTITY_VELOCITY`: (entity, vector).
pub const NATIVE_SET_VELOCITY: u64 = 0x9169_2e90_e366_4484;
/// `GET_PLAYERS_LAST_VEHICLE`: () -> vehicle handle.
pub const NATIVE_LAST_VEHICLE: u64 = 0xf4f4_e615_d069_188d;
/// `GET_VEHICLE_PED_IS_USING`: (ped, bool) -> vehicle handle.
pub const NATIVE_VEHICLE_USING: u64 = 0xe5d1_5782_9f6b_52fe;
/// `SET_PED_INTO_VEHICLE`: (ped, vehicle, seat; -1 the driver).
pub const NATIVE_SEAT: u64 = 0x61e3_f9c2_08a4_f29d;

/// Where the ground probe starts when the height is not known (metres).
pub const PROBE_Z: f32 = 1000.0;
/// Where the player waits while the ground under the map marker loads.
pub const HOLD_Z: f32 = 150.0;
/// How far over the ground found a jump sets the player down.
pub const ABOVE_GROUND: f32 = 0.5;
/// Ticks a jump to a known height waits for the ground before it sets the player down anyway.
pub const KNOWN_TICKS: u32 = 90;
/// Ticks a jump to the map marker waits for the ground before it gives up.
pub const GROUND_TICKS: u32 = 450;
/// Ticks before the ground probe's first answer counts (the old place's collision may answer).
pub const MIN_TICKS: u32 = 4;
/// Ticks the seat waits before reading where the player is, and how near counts as seated.
pub const SEAT_TICKS: u32 = 5;
pub const SEATED_M: f32 = 3.0;
/// Where beside the vehicle the player is set down when the seat did not take.
pub const BESIDE: [f32; 2] = [2.5, 0.0];
/// Ticks a script step waits for a jump at most.
pub const SCRIPT_TICKS: u32 = GROUND_TICKS + 30;

pub fn on() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| std::env::var(VAR).is_ok_and(|v| v.trim() == "1"));
    *ON || TEST_ON.load(Relaxed)
}

static TEST_ON: AtomicBool = AtomicBool::new(false);

/// At start, after the finds cache: pins [`TP_PIN`] when the switch is on, no teleport native is
/// set yet, the build is a known one and the native is in its table. The log line, if any.
pub fn pin(known_build: bool, in_table: bool) -> Option<String> {
    if !on() || teleport::native().is_some() {
        return None;
    }
    let (h, n) = TP_PIN;
    if !known_build || !in_table {
        return Some(format!(
            "jump: teleport native {h:#018x} not pinned ({}); Find teleport sets it up",
            if known_build {
                "not in the table"
            } else {
                "unknown build"
            }
        ));
    }
    teleport::set_native(h, n);
    Some(format!(
        "jump: teleport native {h:#018x} slots={n} pinned (1.0.2.1)"
    ))
}

/// What a player asked for; the game thread turns it into a [`Jump`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Want {
    Waypoint,
    Place(&'static Place),
    /// A saved spot, 1-based.
    Spot(usize),
    Vehicle,
    /// Puts the map marker at x, y, z (scripts and tests).
    Marker([f32; 3]),
    /// (freezeguard #514) Back where the player was before a freeze.
    Back([f32; 3]),
}

/// How the jump sets the player down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Goal {
    /// At this height once the ground under it has loaded (or after [`KNOWN_TICKS`]).
    Known(f32),
    /// Over the ground the probe finds from `from` down; `fallback` when none comes in time
    /// (`None`: back to the start).
    Ground { from: f32, fallback: Option<f32> },
}

#[derive(Debug)]
pub struct Jump {
    pub what: String,
    pub xy: [f32; 2],
    pub goal: Goal,
    entity: Option<[u64; 2]>,
    start: Option<[f32; 3]>,
    ticks: u32,
    /// Where it set the player down (the tick after, it reads the position back).
    set_down: Option<[f32; 3]>,
    /// The vehicle the player was asked into, and where it stood.
    seat: Option<([u64; 2], [f32; 3])>,
    pub done: bool,
}

impl Jump {
    pub fn new(what: impl Into<String>, xy: [f32; 2], goal: Goal) -> Self {
        Jump {
            what: what.into(),
            xy,
            goal,
            entity: None,
            start: None,
            ticks: 0,
            set_down: None,
            seat: None,
            done: false,
        }
    }

    fn hold(&self) -> [f32; 3] {
        let z = match self.goal {
            Goal::Known(z) => z,
            Goal::Ground { from, .. } if from < PROBE_Z => from,
            Goal::Ground { .. } => HOLD_Z,
        };
        [self.xy[0], self.xy[1], z]
    }

    /// One game tick: starts, holds, sets down, then reads back and says how it went.
    pub fn tick(&mut self, call: &mut Native, log: &mut dyn FnMut(String)) {
        if self.done {
            return;
        }
        let Some((hash, slots)) = teleport::native() else {
            self.finish(log, "Teleport is not set up yet".into());
            return;
        };
        if let Some(to) = self.set_down {
            let now = player(call).and_then(|p| coords(call, p));
            match now {
                Some(now) => {
                    let aim = self.seat.map_or(to, |(_, at)| at);
                    teleport::set_landed(aim, now);
                    log(format!(
                        "jump {} landed: aimed {}, now {} ({:.2} m off) after {} ticks",
                        self.what,
                        show(to),
                        show(now),
                        dist(now, to),
                        self.ticks
                    ));
                    self.done = true;
                }
                None => self.finish(log, "Could not read where you are".into()),
            }
            return;
        }
        let Some(ped) = player(call) else {
            self.finish(log, "No player".into());
            return;
        };
        let entity = *self
            .entity
            .get_or_insert_with(|| riding(call, ped).unwrap_or(ped));
        let hold = self.hold();
        if self.ticks == 0 {
            self.start = coords(call, entity);
            log(format!(
                "jump {} start: from {} to {:.1} {:.1} ({:?}){}",
                self.what,
                self.start.map_or_else(|| "?".into(), show),
                self.xy[0],
                self.xy[1],
                self.goal,
                if entity == ped {
                    ""
                } else {
                    ", with the vehicle"
                }
            ));
            freeze(call, entity, true);
        }
        self.ticks += 1;
        move_to(call, hash, slots, entity, hold);
        request_collision(call, hold);
        let probe_from = match self.goal {
            Goal::Known(z) => z + 2.0,
            Goal::Ground { from, .. } => from,
        };
        let ground = (self.ticks > MIN_TICKS)
            .then(|| ground_z(call, self.xy[0], self.xy[1], probe_from))
            .flatten();
        let down = match (self.goal, ground) {
            (Goal::Known(z), Some(_)) => Some(z),
            (Goal::Known(z), None) if self.ticks >= KNOWN_TICKS => Some(z),
            (Goal::Ground { .. }, Some(g)) => Some(g + ABOVE_GROUND),
            (Goal::Ground { fallback, .. }, None) if self.ticks >= GROUND_TICKS => {
                log(format!(
                    "jump {}: no ground after {} ticks",
                    self.what, self.ticks
                ));
                match (fallback, self.start) {
                    (Some(z), _) => Some(z),
                    (None, Some(start)) => {
                        move_to(call, hash, slots, entity, start);
                        settle(call, entity);
                        self.finish(log, "The map there did not load".into());
                        return;
                    }
                    (None, None) => Some(HOLD_Z),
                }
            }
            _ => None,
        };
        if let Some(z) = down {
            let to = [self.xy[0], self.xy[1], z];
            move_to(call, hash, slots, entity, to);
            settle(call, entity);
            self.set_down = Some(to);
            if let Some(g) = ground {
                log(format!(
                    "jump {}: ground {g:.2} after {} ticks",
                    self.what, self.ticks
                ));
            }
        }
    }

    fn finish(&mut self, log: &mut dyn FnMut(String), why: String) {
        log(format!("jump {}: {why}", self.what));
        say(why);
        self.done = true;
    }
}

/// Stops `entity` and lets go of it.
fn settle(call: &mut Native, entity: [u64; 2]) {
    let [a, b] = pack([0.0; 3]);
    call(NATIVE_SET_VELOCITY, &[entity[0], entity[1], a, b]);
    freeze(call, entity, false);
}

fn freeze(call: &mut Native, entity: [u64; 2], on: bool) {
    call(NATIVE_FREEZE, &[entity[0], entity[1], u64::from(on)]);
}

fn request_collision(call: &mut Native, at: [f32; 3]) {
    let [a, b] = pack(at);
    call(NATIVE_REQUEST_COLLISION, &[a, b]);
}

/// The vehicle `ped` is in, if any.
pub fn riding(call: &mut Native, ped: [u64; 2]) -> Option<[u64; 2]> {
    let [lo, hi, ..] = call(NATIVE_VEHICLE_USING, &[ped[0], ped[1], 0])?;
    (lo | hi != 0).then_some([lo, hi])
}

/// The ground's height under x, y, probed from `from` down; `None` where nothing has loaded.
pub fn ground_z(call: &mut Native, x: f32, y: f32, from: f32) -> Option<f32> {
    let mut z = [0f32; 4];
    let mut normal = [0f32; 4];
    let [a, b] = pack([x, y, from]);
    let r = call(
        NATIVE_GROUND_Z,
        &[a, b, z.as_mut_ptr() as u64, normal.as_mut_ptr() as u64],
    )?;
    // SAFETY: `z` is ours and alive; the native wrote it through the pointer.
    let g = unsafe { std::ptr::read_volatile(z.as_ptr()) };
    (r[0] & 0xff != 0 && g.is_finite()).then_some(g)
}

/// The map marker, if one is set.
pub fn waypoint(call: &mut Native) -> Option<[f32; 3]> {
    let [active, ..] = call(NATIVE_WAYPOINT_ACTIVE, &[])?;
    if active & 0xff == 0 {
        return None;
    }
    call(NATIVE_WAYPOINT_COORDS, &[]).map(unpack)
}

fn set_marker(call: &mut Native, [x, y, z]: [f32; 3]) -> bool {
    let f = |v: f32| u64::from(v.to_bits());
    call(NATIVE_SET_WAYPOINT, &[f(x), f(y), f(z), 0]).is_some()
}

/// The jump `want` asks for, or the line to say why there is none.
pub fn plan(want: Want, call: &mut Native) -> Result<Jump, String> {
    match want {
        Want::Waypoint => {
            let w = waypoint(call).ok_or("No map marker set")?;
            Ok(Jump::new(
                format!("waypoint (marker {})", show(w)),
                [w[0], w[1]],
                Goal::Ground {
                    from: PROBE_Z,
                    fallback: None,
                },
            ))
        }
        Want::Place(p) => {
            let at = p.at.ok_or("That place has no spot yet")?;
            Ok(Jump::new(p.name, [at[0], at[1]], Goal::Known(at[2])))
        }
        Want::Spot(n) => {
            let at = teleport::saved(n).ok_or(format!("Spot {n} is empty"))?;
            Ok(Jump::new(
                format!("spot {n}"),
                [at[0], at[1]],
                Goal::Known(at[2]),
            ))
        }
        Want::Vehicle => {
            let ped = player(call).ok_or("No player")?;
            let [lo, hi, ..] = call(NATIVE_LAST_VEHICLE, &[]).unwrap_or_default();
            let veh = if lo | hi != 0 {
                [lo, hi]
            } else {
                super::cheat::last_vehicle().ok_or("No last vehicle")?
            };
            let at = coords(call, veh).ok_or("No last vehicle")?;
            call(
                NATIVE_SEAT,
                &[ped[0], ped[1], veh[0], veh[1], u64::from(-1i32 as u32)],
            );
            let mut j = Jump::new(
                format!("last vehicle at {}", show(at)),
                [at[0] + BESIDE[0], at[1] + BESIDE[1]],
                Goal::Ground {
                    from: at[2] + 3.0,
                    fallback: Some(at[2] + 1.0),
                },
            );
            j.seat = Some((veh, at));
            Ok(j)
        }
        Want::Back(at) => Ok(Jump::new(BACK, [at[0], at[1]], Goal::Known(at[2]))),
        Want::Marker(at) => {
            if !set_marker(call, at) {
                return Err("Could not set the map marker".into());
            }
            let back = waypoint(call);
            Err(format!(
                "Map marker set; it reads {}",
                back.map_or_else(|| "nothing".into(), show)
            ))
        }
    }
}

static WANT: Mutex<Option<Want>> = Mutex::new(None);
static NOW: Mutex<Option<(Jump, u32)>> = Mutex::new(None);
static SAID: Mutex<String> = Mutex::new(String::new());

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn say(s: String) {
    *lock(&SAID) = s;
}

/// The Teleport tab's line: what the last jump did.
pub fn said() -> String {
    let s = lock(&SAID);
    if s.is_empty() { "-".into() } else { s.clone() }
}

/// Asks the game thread for a jump (a new one waits for the one in progress).
pub fn ask(want: Want) {
    *lock(&WANT) = Some(want);
    teleport::set_landed_none();
}

/// Whether a jump is asked for or in progress.
pub fn busy() -> bool {
    lock(&WANT).is_some() || lock(&NOW).is_some()
}

/// The game-thread step; one lock while nothing runs.
pub fn tick(call: &mut Native) {
    let mut log = |s: String| tracing::info!("mod menu: {s}");
    let mut now = lock(&NOW);
    if now.is_none() {
        let Some(want) = lock(&WANT).take() else {
            return;
        };
        match plan(want, call) {
            Ok(j) => {
                say(format!("Going to {}", label(&j.what)));
                *now = Some((j, 0));
            }
            Err(why) => {
                log(format!("jump {want:?}: {why}"));
                say(why);
                return;
            }
        }
    }
    let Some((j, seat_wait)) = now.as_mut() else {
        return;
    };
    if let Some((_, at)) = j.seat
        && j.ticks == 0
    {
        *seat_wait += 1;
        if *seat_wait < SEAT_TICKS {
            return;
        }
        let me = player(call).and_then(|p| coords(call, p));
        if let Some(me) = me
            && dist(me, at) <= SEATED_M
        {
            teleport::set_landed(at, me);
            log(format!(
                "jump {}: seated, player at {} ({:.2} m from the vehicle)",
                j.what,
                show(me),
                dist(me, at)
            ));
            say("In your last vehicle".into());
            *now = None;
            return;
        }
        log(format!(
            "jump {}: not seated (player at {}); setting down beside it",
            j.what,
            me.map_or_else(|| "?".into(), show)
        ));
    }
    j.tick(call, &mut log);
    if j.done {
        if j.set_down.is_some() {
            say(if j.seat.is_some() {
                "Beside your last vehicle".into()
            } else {
                format!("At {}", label(&j.what))
            });
        }
        *now = None;
    }
}

/// A jump back where the player was before a freeze ([`Want::Back`]).
pub const BACK: &str = "where you were before the freeze";

/// A jump's name as the tab says it.
fn label(what: &str) -> String {
    if what == BACK {
        what.into()
    } else if what.starts_with("waypoint") {
        "the map marker".into()
    } else if what.starts_with("last vehicle") {
        "your last vehicle".into()
    } else if let Some(n) = what.strip_prefix("spot ") {
        format!("spot {n}")
    } else {
        places::find(what).map_or_else(|| what.to_string(), |p| p.label.to_string())
    }
}

/// The Teleport to map marker row.
pub fn waypoint_set(_: &str) {
    ask(Want::Waypoint);
}

pub fn waypoint_get() -> String {
    if on() { "go".into() } else { off() }
}

/// The Last jump row.
pub fn status() -> String {
    if on() { said() } else { off() }
}

fn off() -> String {
    format!("not found: {VAR} is off")
}

/// The Place row: the place Go to place goes to.
static PICK: Mutex<Option<&'static Place>> = Mutex::new(None);

pub fn place_set(v: &str) {
    if let Some(p) = places::find(v).filter(|p| p.at.is_some()) {
        *lock(&PICK) = Some(p);
    }
}

pub fn place_get() -> String {
    if !on() {
        return off();
    }
    picked().name.to_string()
}

/// The picked place, else the first with coordinates.
pub fn picked() -> &'static Place {
    lock(&PICK).unwrap_or_else(|| {
        places::with_coords()
            .next()
            .expect("a place with coordinates")
    })
}

pub fn place_go_set(_: &str) {
    ask(Want::Place(picked()));
}

pub fn place_go_get() -> String {
    if on() {
        picked().label.to_string()
    } else {
        off()
    }
}

pub fn vehicle_set(_: &str) {
    ask(Want::Vehicle);
}

pub fn vehicle_get() -> String {
    if on() { "go".into() } else { off() }
}

/// Set map marker: `x,y,z` (tests and scripts put the marker where they want it).
pub fn marker_set(v: &str) {
    if let Some(at) = teleport::parse_xyz(v) {
        ask(Want::Marker(at));
    }
}

pub fn marker_get() -> String {
    if on() { "x,y,z".into() } else { off() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modmenu::model::{NATIVE_GET_ENTITY_COORDS, NATIVE_PLAYER_PED_ID};

    /// A world with one player, a floor at `floor` once `loads_after` collision requests came in,
    /// and the teleport native at 0x77.
    struct World {
        pos: [f32; 3],
        floor: f32,
        loads_after: u32,
        requests: u32,
        frozen: bool,
        marker: Option<[f32; 3]>,
        calls: Vec<u64>,
    }

    impl World {
        fn call(&mut self, h: u64, a: &[u64]) -> Option<[u64; 4]> {
            self.calls.push(h);
            let v = |p: [f32; 3]| {
                let [x, y] = pack(p);
                Some([x, y, 0, 0])
            };
            match h {
                NATIVE_PLAYER_PED_ID => Some([0x11, 0x22, 0, 0]),
                NATIVE_GET_ENTITY_COORDS => v(self.pos),
                NATIVE_VEHICLE_USING => Some([0; 4]),
                0x77 => {
                    self.pos = unpack([a[2], a[3], 0, 0]);
                    Some([0; 4])
                }
                NATIVE_FREEZE => {
                    self.frozen = a[2] == 1;
                    Some([0; 4])
                }
                NATIVE_REQUEST_COLLISION => {
                    self.requests += 1;
                    Some([0; 4])
                }
                NATIVE_GROUND_Z => {
                    if self.requests < self.loads_after {
                        return Some([0; 4]);
                    }
                    // SAFETY: the test's ground_z passes a live [f32; 4].
                    unsafe { (a[2] as *mut f32).write(self.floor) };
                    Some([1, 0, 0, 0])
                }
                NATIVE_WAYPOINT_ACTIVE => Some([u64::from(self.marker.is_some()), 0, 0, 0]),
                NATIVE_WAYPOINT_COORDS => v(self.marker?),
                _ => Some([0; 4]),
            }
        }
    }

    fn world(floor: f32, loads_after: u32) -> World {
        World {
            pos: [0.0, 0.0, 5.0],
            floor,
            loads_after,
            requests: 0,
            frozen: false,
            marker: None,
            calls: Vec::new(),
        }
    }

    fn run(w: &mut World, j: &mut Jump, most: u32) -> u32 {
        let mut log = |_: String| {};
        for t in 0..most {
            if j.done {
                return t;
            }
            j.tick(&mut |h, a| w.call(h, a), &mut log);
        }
        most
    }

    #[test]
    fn the_marker_sets_the_player_down_on_the_ground_once_it_loads() {
        let _lock = teleport::TEST_NATIVE.lock().unwrap_or_else(|e| e.into_inner());
        teleport::set_native(0x77, 8);
        let mut w = world(12.0, 30);
        w.marker = Some([100.0, 200.0, 0.0]);
        let mut j = plan(Want::Waypoint, &mut |h, a| w.call(h, a)).unwrap();
        assert_eq!(
            j.goal,
            Goal::Ground {
                from: PROBE_Z,
                fallback: None
            }
        );
        run(&mut w, &mut j, 5);
        assert!(w.frozen, "held while the map loads");
        assert_eq!(w.pos, [100.0, 200.0, HOLD_Z]);
        let ticks = run(&mut w, &mut j, 100);
        assert!(ticks < 100 && j.done);
        assert_eq!(w.pos, [100.0, 200.0, 12.0 + ABOVE_GROUND]);
        assert!(!w.frozen, "let go");
        assert!(w.calls.contains(&NATIVE_SET_VELOCITY), "stopped");
    }

    #[test]
    fn no_marker_and_no_ground_say_so_and_go_back() {
        let _lock = teleport::TEST_NATIVE.lock().unwrap_or_else(|e| e.into_inner());
        teleport::set_native(0x77, 8);
        let mut w = world(12.0, u32::MAX);
        assert_eq!(
            plan(Want::Waypoint, &mut |h, a| w.call(h, a)).unwrap_err(),
            "No map marker set"
        );
        w.marker = Some([100.0, 200.0, 0.0]);
        let mut j = plan(Want::Waypoint, &mut |h, a| w.call(h, a)).unwrap();
        run(&mut w, &mut j, GROUND_TICKS + 5);
        assert!(j.done);
        assert_eq!(w.pos, [0.0, 0.0, 5.0], "back at the start");
        assert!(!w.frozen);
    }

    #[test]
    fn a_known_height_waits_for_the_ground_then_lands_on_it() {
        let _lock = teleport::TEST_NATIVE.lock().unwrap_or_else(|e| e.into_inner());
        teleport::set_native(0x77, 8);
        let mut w = world(-50.0, 10);
        let diner = places::find("diner").unwrap();
        let mut j = plan(Want::Place(diner), &mut |h, a| w.call(h, a)).unwrap();
        let ticks = run(&mut w, &mut j, KNOWN_TICKS + 5);
        assert!(ticks < KNOWN_TICKS, "the ground came first ({ticks})");
        assert_eq!(w.pos, diner.at.unwrap(), "the place's own height");
        let mut w = world(0.0, u32::MAX);
        let mut j = plan(Want::Place(diner), &mut |h, a| w.call(h, a)).unwrap();
        let ticks = run(&mut w, &mut j, KNOWN_TICKS + 5);
        assert!(ticks > KNOWN_TICKS, "waited for the ground");
        assert_eq!(w.pos, diner.at.unwrap(), "then set down anyway");
    }

    #[test]
    fn pin_only_on_a_known_build_with_the_switch() {
        let _lock = teleport::TEST_NATIVE.lock().unwrap_or_else(|e| e.into_inner());
        teleport::set_native(0, 0);
        assert_eq!(pin(true, true), None, "switch off: nothing");
        TEST_ON.store(true, Relaxed);
        assert!(pin(false, true).unwrap().contains("unknown build"));
        assert_eq!(teleport::native(), None);
        assert!(pin(true, true).unwrap().contains("pinned"));
        assert_eq!(teleport::native(), Some(TP_PIN));
        assert_eq!(pin(true, true), None, "already set: the cache's find wins");
        TEST_ON.store(false, Relaxed);
    }
}
