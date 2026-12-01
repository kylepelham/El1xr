//! (El1xr) The trainer script, `VICTORY_TRAINER_SCRIPT="<action>@<when>[;...]"`: drives the
//! trainer's rows (F8) without keys, for agents and the operator. Each action sets the same rows
//! the menu sets, through the same model ([`super::model::Trainer`] over the same queue), one row
//! per game tick, then reads the result back and logs
//! `trainer script: <action> ok|failed at_s=<s> (<what it read, or what was not found>)`.
//!
//! `<when>` is seconds after the world's first frame (`@20`, `@20s`), or after launch
//! (`@launch+90`, but never before the world's first frame: the rows need the player); no
//! `@` is `@0`. Actions run in the order written, each when its time has come
//! and the one before it has finished. `state@every=<s>` and `where@every=<s>` repeat.
//!
//! Actions: `teleport=<x>,<y>,<z>[,<heading>]` or `teleport=<place>` ([`super::places`]),
//! `time=<hh:mm>` (sets the clock and freezes it there), `freeze=0|1`, `weather=<name>`,
//! `vehicle=<name, 0x hash or found>` (spawned 4 m away, the player put in it), `heading=<deg>`,
//! `weapon=<name, 0x hash or all>`, `invincible=0|1`, `wanted=<0..5>`, `health=full`, `where`,
//! `state`; `camera=` parses but fails until the trainer has a camera native ([`NO_CAMERA`]).
//! `spot` saves the spot ([`super::spot`]: position, heading, the renderer's camera) to the spots
//! file; `spot=<number, last or a spot line>` goes back: a teleport with the spot's heading (else
//! its camera yaw). The camera itself is not set.
//! The Teleport tab's jumps ([`super::jump`], `VICTORY_TRAINER_TELEPORT=1`): `waypoint`,
//! `place=<name>`, `lastvehicle`, `gospot=<1..3>`; `savespot=<1..3>` saves a spot and
//! `marker=<x>,<y>,<z>` puts the map marker there. `direct=god:on|god:off|heal|wanted:<0..5>|
//! never:on|never:off` sets the Player tab's direct rows ([`super::direct`]); their calls log
//! `mod menu: direct ...`.
//! Heading, weapons and the seat come from [`super::ped`]'s finders.
//!
//! Before the first step the script runs the finders its actions need that the finds cache
//! ([`super::found`]) lacks, one after another, logs each, and saves what they found to the cache.
//! Find invincible lifts the player 8 and 14 m and lets them fall, so finders run before any step.
//!
//! `state` logs one line, `trainer state: at_s=... pos=x,y,z heading=... time=hh:mm ...`: each
//! field the trainer can read, and `?(needs:<what>)` for each it cannot yet.

use std::sync::{LazyLock, Mutex};

use super::model::parse_hhmm;
use super::stats::{NATIVE_HEALTH, NATIVE_MAX_HEALTH};
use super::teleport::{self, Native, coords, dist, parse_xyz, player};
use super::{clock, finder, found, god, ped, places, spot, stats, vehicle, weather};
use crate::menu::model::MenuModel;

pub const VAR: &str = "VICTORY_TRAINER_SCRIPT";

/// When a step runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum When {
    /// Seconds after the world's first frame.
    World(f64),
    /// Seconds after launch.
    Launch(f64),
    /// Every so many seconds from the world's first frame (`state` and `where` only).
    Every(f64),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Teleport {
        to: [f32; 3],
        heading: Option<f32>,
    },
    /// A named place without coordinates yet.
    Placeholder(&'static str),
    Time(u8, u8),
    Freeze(bool),
    Weather(String),
    Weapon(String),
    Vehicle(String),
    /// `ped=find` runs Find ped; `ped=spawn` spawns one ([`super::pedspawn`]).
    Ped(bool),
    Invincible(bool),
    Wanted(u8),
    HealthFull,
    Heading(f32),
    Camera(String),
    /// `cam=x,y,z,pitch,roll,yaw[,fov]`, `cam=off`, `cam=here` ([`super::campin`]).
    Cam(super::campin::Step),
    /// Save this spot.
    SpotSave,
    /// A jump from the Teleport tab: the rows it sets.
    Jump(Vec<(&'static str, String)>),
    /// Puts the map marker at x, y, z; the check reads it back.
    Marker([f32; 3]),
    /// Save spot 1..3 of the Teleport tab.
    SaveSpot(usize),
    /// A direct Player row and its value.
    Direct(&'static str, String),
    Where,
    State,
    /// End the title cleanly (suspend, keep the pipeline cache, end the process), as a window close does.
    Exit,
    /// `call=<hash>:<args>` and `dump` ([`super::rawcall`], with its switch on).
    Call(String),
    Dump,
    /// `models`: the model table's keys sorted into vehicles and peds ([`super::rawcall`]).
    Models,
    /// `types`: the built-in Task type table ([`super::rawcall`]).
    Types,
    /// `extra=<word>`: repair, never wanted, fast run, next weather ([`super::cheat::extra`]).
    Extra(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    /// The action as written, for the log.
    pub text: String,
    pub action: Action,
    pub when: When,
}

/// Why `camera=` cannot run in this build: no camera native is mapped, and none could be picked
/// offline safely (a camera getter takes no argument, and calling unknown no-argument natives has
/// side effects); the census of what the title's own scripts call names candidates first.
pub const NO_CAMERA: &str = "no camera native is mapped in the trainer yet (needs a camera finder over the natives the title's scripts call: run with VICTORY_MOD_MENU_CENSUS=1)";

/// The finders: Find all's stages ([`finder::STAGES`]), then heading, weapon and seat
/// ([`super::ped`]); the row that starts each, its name and what it finds.
pub const STAGE_ROWS: [&str; 9] = [
    "MOD_TP_FIND",
    "MOD_FIND_STATS",
    "MOD_WEATHER_FIND",
    "MOD_VEHICLE_FIND",
    "MOD_CLOCK_FIND",
    "MOD_GOD_FIND",
    "MOD_HEADING_FIND",
    "MOD_WEAPON_FIND",
    "MOD_SEAT_FIND",
];
pub const STAGE_NAMES: [&str; 9] = [
    "teleport", "stats", "weather", "vehicle", "clock", "god", "heading", "weapon", "seat",
];
const STAGE_WHAT: [&str; 9] = [
    "teleport native (Find teleport)",
    "health, armour and wanted setters (Find stats)",
    "weather setter (Find weather)",
    "vehicle spawn natives (Find vehicle)",
    "clock pause native (Find clock pause)",
    "invincible flag (Find invincible)",
    "heading setter and getter (Find heading)",
    "give-weapon native and weapon getter (Find weapon)",
    "seat native (Find seat)",
];

/// The finders that call unknown setters, gives or seat natives on the player (stats, invincible,
/// heading, weapon, seat): one of the stats setters corrupted the game in part AF box 6. The script
/// runs them only with [`PROBE_VAR`]`=1`; what they find is cached, so one probing launch serves the
/// later ones, and a crash leaves its candidate in the trying marker (`found::take_trying`).
/// Stage 3 (vehicle) calls unknown create natives: one faulted and the game died after it
/// (heapcap run 20261130T040554493).
pub const PROBING: [usize; 6] = [1, 3, 5, 6, 7, 8];
pub const PROBE_VAR: &str = "VICTORY_TRAINER_PROBE";
/// [`PROBE_VAR`], live: the game thread takes a change at its next step ([`tick`]), so a step
/// given after it is set may run a probing finder held back before.
static PROBE: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_TRAINER_PROBE");

/// Whether the probing finders may run now ([`PROBE`]).
pub fn probe_wanted() -> bool {
    PROBE.get_bool()
}

/// A finder gets this long before the script gives up on it and goes on.
pub const FINDER_TIMEOUT_S: f64 = 300.0;
/// A teleport that lands this close counts.
pub const TP_NEAR: f32 = 3.0;

fn flag(v: &str) -> Result<bool, String> {
    match v.trim() {
        "0" | "off" => Ok(false),
        "1" | "on" => Ok(true),
        _ => Err(format!("{v}: want 0 or 1")),
    }
}

fn seconds(v: &str) -> Result<f64, String> {
    let v = v.trim();
    let n = v.strip_suffix('s').unwrap_or(v).trim();
    match n.parse::<f64>() {
        Ok(s) if s.is_finite() && s >= 0.0 => Ok(s),
        _ => Err(format!("{v}: want seconds")),
    }
}

fn when(v: Option<&str>) -> Result<When, String> {
    let Some(v) = v.map(str::trim) else {
        return Ok(When::World(0.0));
    };
    if let Some(e) = v.strip_prefix("every=") {
        let s = seconds(e)?;
        return if s > 0.0 {
            Ok(When::Every(s))
        } else {
            Err("every=0: want more than 0 s".into())
        };
    }
    match v.strip_prefix("launch+") {
        Some(l) => seconds(l).map(When::Launch),
        None => seconds(v).map(When::World),
    }
}

fn action(name: &str, value: Option<&str>) -> Result<Action, String> {
    let need = || {
        value
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .ok_or(format!("{name}: needs ={name} value"))
    };
    let none = |a: Action| match value {
        None => Ok(a),
        Some(_) => Err(format!("{name} takes no value")),
    };
    Ok(match name {
        "teleport" | "tp" => {
            let v = need()?;
            let parts: Vec<&str> = v.split(',').collect();
            if parts.len() == 4
                && let Some(to) = parse_xyz(&parts[..3].join(","))
            {
                let h = parts[3]
                    .trim()
                    .parse::<f32>()
                    .map_err(|_| format!("{v}: heading is not a number"))?;
                Action::Teleport {
                    to,
                    heading: Some(h),
                }
            } else if let Some(to) = parse_xyz(v) {
                Action::Teleport { to, heading: None }
            } else if parts.len() > 1 {
                return Err(format!("{v}: want x,y,z[,heading] or a place"));
            } else {
                let p = places::find(v).ok_or_else(|| {
                    let known: Vec<&str> = places::PLACES.iter().map(|p| p.name).collect();
                    format!("{v}: no such place (known: {})", known.join(", "))
                })?;
                match p.at {
                    Some(to) => Action::Teleport { to, heading: None },
                    None => Action::Placeholder(p.name),
                }
            }
        }
        "time" => {
            let v = need()?;
            let (h, m) = parse_hhmm(v).ok_or(format!("{v}: want hh:mm"))?;
            Action::Time(h, m)
        }
        "freeze" | "pause" => Action::Freeze(flag(need()?)?),
        "weather" => {
            let v = need()?.to_ascii_uppercase();
            let v = if v == "NEXT" { "next".to_string() } else { v };
            if !weather::CHOICES.contains(&v.as_str()) {
                return Err(format!(
                    "{v}: not a weather (known: {})",
                    weather::CHOICES.join(", ")
                ));
            }
            Action::Weather(v)
        }
        "weapon" | "weapons" => Action::Weapon(need()?.to_string()),
        "vehicle" | "car" => Action::Vehicle(need()?.to_string()),
        "ped" => match need()? {
            "find" => Action::Ped(true),
            "spawn" => Action::Ped(false),
            v => return Err(format!("{v}: want find or spawn")),
        },
        "invincible" | "god" => Action::Invincible(flag(need()?)?),
        "wanted" => {
            let v = need()?;
            match v.parse::<u8>() {
                Ok(n) if n <= 5 => Action::Wanted(n),
                _ => return Err(format!("{v}: want 0 to 5")),
            }
        }
        "health" => match need()? {
            "full" => Action::HealthFull,
            v => return Err(format!("{v}: want full")),
        },
        "heading" => {
            let v = need()?;
            Action::Heading(v.parse().map_err(|_| format!("{v}: want degrees"))?)
        }
        "camera" => Action::Camera(need()?.to_string()),
        "cam" => Action::Cam(super::campin::parse_step(need()?)?),
        "spot" => match value {
            None => Action::SpotSave,
            Some(_) => {
                let s = spot::resolve(need()?, spot::read_file)?;
                Action::Teleport {
                    to: s.pos,
                    heading: s.go_heading(),
                }
            }
        },
        "where" => none(Action::Where)?,
        "waypoint" => none(Action::Jump(vec![("MOD_TP_WAYPOINT", "go".into())]))?,
        "lastvehicle" => none(Action::Jump(vec![("MOD_TP_VEHICLE", "go".into())]))?,
        "place" => {
            let v = need()?;
            let p = places::find(v)
                .filter(|p| p.at.is_some())
                .ok_or_else(|| format!("{v}: no place with coordinates by that name"))?;
            Action::Jump(vec![
                ("MOD_TP_PLACE", p.name.into()),
                ("MOD_TP_PLACE_GO", "go".into()),
            ])
        }
        "gospot" | "savespot" => {
            let v = need()?;
            let n = v
                .parse::<usize>()
                .ok()
                .filter(|n| (1..=teleport::SPOTS).contains(n))
                .ok_or(format!("{v}: want 1 to {}", teleport::SPOTS))?;
            if name == "gospot" {
                let row = ["MOD_TP_GOTO_1", "MOD_TP_GOTO_2", "MOD_TP_GOTO_3"][n - 1];
                Action::Jump(vec![(row, "go".into())])
            } else {
                Action::SaveSpot(n)
            }
        }
        "direct" => {
            let v = need()?;
            let (what, arg) = v.split_once(':').unwrap_or((v, ""));
            let ok_flag = matches!(arg, "on" | "off");
            match what {
                "god" if ok_flag => Action::Direct("MOD_DIRECT_GOD", arg.into()),
                "never" if ok_flag => Action::Direct("MOD_DIRECT_NEVER", arg.into()),
                "heal" => Action::Direct("MOD_DIRECT_HEAL", "refill".into()),
                "wanted" if arg.parse::<u8>().is_ok_and(|n| n <= 5) => {
                    Action::Direct("MOD_DIRECT_WANTED", arg.into())
                }
                _ => return Err(format!("{v}: want god:on|off, heal, wanted:0-5, never:on|off")),
            }
        }
        "marker" => {
            let v = need()?;
            Action::Marker(parse_xyz(v).ok_or(format!("{v}: want x,y,z"))?)
        }
        "call" => {
            let v = need()?;
            super::rawcall::parse(v)?;
            Action::Call(v.to_string())
        }
        "dump" => none(Action::Dump)?,
        "models" => none(Action::Models)?,
        "extra" => Action::Extra(need()?.to_string()),
        "types" => none(Action::Types)?,
        "state" => none(Action::State)?,
        "exit" | "quit" => none(Action::Exit)?,
        _ => return Err(format!("{name}: no such action")),
    })
}

/// The script's steps, in order.
pub fn parse(script: &str) -> Result<Vec<Step>, String> {
    let mut steps = Vec::new();
    for part in script.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        let (text, at) = match part.split_once('@') {
            Some((a, w)) => (a.trim(), Some(w)),
            None => (part, None),
        };
        let (name, value) = match text.split_once('=') {
            Some((n, v)) => (n.trim().to_ascii_lowercase(), Some(v)),
            None => (text.to_ascii_lowercase(), None),
        };
        let action = action(&name, value).map_err(|e| format!("{part}: {e}"))?;
        let when = when(at).map_err(|e| format!("{part}: {e}"))?;
        if matches!(when, When::Every(_)) && !matches!(action, Action::State | Action::Where) {
            return Err(format!("{part}: only state and where repeat"));
        }
        steps.push(Step {
            text: text.to_string(),
            action,
            when,
        });
    }
    Ok(steps)
}

/// The trainer rows an action sets, in order, with their values; or why it cannot run.
pub fn rows(action: &Action) -> Result<Vec<(&'static str, String)>, String> {
    let onoff = |b: bool| if b { "on" } else { "off" }.to_string();
    Ok(match action {
        Action::Teleport {
            to: [x, y, z],
            heading,
        } => {
            let mut r = vec![("MOD_TP_TO", format!("{x},{y},{z}"))];
            if let Some(h) = heading {
                r.push(("MOD_HEADING", h.to_string()));
            }
            r
        }
        Action::Placeholder(p) => {
            return Err(format!(
                "place {p} has no coordinates yet (a placeholder): fill it from a trainer where line"
            ));
        }
        Action::Time(h, m) => vec![
            ("MOD_CLOCK_FREEZE", "off".into()),
            ("MOD_CLOCK_SET_TIME", format!("{h:02}:{m:02}")),
            ("MOD_CLOCK_FREEZE", "on".into()),
        ],
        Action::Freeze(b) => vec![("MOD_CLOCK_FREEZE", onoff(*b))],
        Action::Weather(w) => vec![("MOD_WEATHER", w.clone())],
        Action::Vehicle(v) if v.starts_with('#') => vec![
            ("MOD_VEHICLE_NAME", v.clone()),
            ("MOD_VEHICLE_SPAWN", "spawn".into()),
        ],
        Action::Vehicle(v) => vec![
            ("MOD_VEHICLE_NAME", v.clone()),
            ("MOD_VEHICLE_SPAWN", "spawn".into()),
            ("MOD_SEAT", "seat".into()),
        ],
        Action::Ped(true) => vec![("MOD_PED_FIND", "run".into())],
        Action::Ped(false) => vec![("MOD_PED_SPAWN", "spawn".into())],
        Action::Call(v) => vec![("MOD_RAW_CALL", v.clone())],
        Action::Dump => vec![("MOD_RAW_CALL", "dump".into())],
        Action::Models => vec![("MOD_RAW_CALL", "models".into())],
        Action::Extra(_) => Vec::new(),
        Action::Types => vec![("MOD_RAW_CALL", "types".into())],
        Action::Invincible(b) => vec![("MOD_GOD_MODE", onoff(*b))],
        Action::Wanted(n) => vec![("MOD_WANTED_LEVEL", n.to_string())],
        Action::HealthFull => vec![("MOD_HEALTH_REFILL", "refill".into())],
        Action::Where => vec![("MOD_TP_WHERE", "log".into())],
        Action::State | Action::Exit => Vec::new(),
        Action::Weapon(w) => vec![("MOD_WEAPON_GIVE", w.clone())],
        Action::Heading(h) => vec![("MOD_HEADING", h.to_string())],
        Action::Camera(_) => return Err(NO_CAMERA.into()),
        Action::Cam(_) => Vec::new(),
        Action::SpotSave => vec![("MOD_SPOT_SAVE", "save".into())],
        Action::Jump(rows) => rows.clone(),
        Action::Marker([x, y, z]) => vec![("MOD_TP_MARKER", format!("{x},{y},{z}"))],
        Action::Direct(row, v) => vec![(*row, v.clone())],
        Action::SaveSpot(n) => vec![(
            ["MOD_TP_SAVE_1", "MOD_TP_SAVE_2", "MOD_TP_SAVE_3"][n - 1],
            "save".into(),
        )],
    })
}

/// Actions [`super::cheat`] runs when `VICTORY_TRAINER_DIRECT=1`: no finder stage needed, and
/// checked by its own outcome.
fn direct(action: &Action) -> bool {
    super::cheat::enabled()
        && matches!(
            action,
            Action::Vehicle(_)
                | Action::Extra(_)
                | Action::Weapon(_)
                | Action::Invincible(_)
                | Action::Wanted(_)
                | Action::HealthFull
        )
}

/// The finder stages ([`finder::STAGES`]) an action needs.
pub fn needs(action: &Action) -> &'static [usize] {
    if direct(action)
        || matches!(action, Action::Extra(_))
        || (matches!(action, Action::Vehicle(_)) && super::vmcall::installed())
    {
        return &[];
    }
    match action {
        Action::Teleport { heading: None, .. } => &[0],
        Action::Teleport { .. } => &[0, 6],
        Action::Jump(_) => &[0],
        Action::Invincible(true) => &[0, 1, 5],
        Action::Wanted(_) | Action::HealthFull => &[1],
        Action::Weather(_) => &[2],
        Action::Vehicle(_) => &[0, 3, 8],
        Action::Heading(_) => &[6],
        Action::Weapon(_) => &[7],
        _ => &[],
    }
}

/// Stages an action runs without: a teleport without its heading, a vehicle the player is not
/// seated in (and the teleport only Find seat uses); the check says what was missed.
fn soft(action: &Action, stage: usize) -> bool {
    matches!(
        (action, stage),
        (Action::Teleport { .. }, 6) | (Action::Vehicle(_), 0 | 8)
    )
}

/// Game ticks between the last row set and the read back.
fn settle(action: &Action) -> u32 {
    match action {
        Action::Vehicle(_) => vehicle::LOAD_TICKS * 6,
        Action::Ped(false) if super::vmcall::installed() => vehicle::LOAD_TICKS * 2,
        Action::Ped(true) => {
            super::pedspawn::WAIT + 4 * (super::pedspawn::TRY + super::pedspawn::LOADED_TRY) as u32 + 20
        }
        Action::Weapon(_) | Action::Heading(_) => 10,
        Action::Teleport { .. } => 10,
        Action::Invincible(_) => 15,
        Action::SpotSave => spot::WAIT_TICKS + 5,
        Action::Cam(_) => super::campin::VERIFY_TICKS + 6,
        Action::Jump(_) => super::jump::SCRIPT_TICKS,
        Action::Direct(..) => 10,
        // A survey asks [`super::survey::PER_TICK`] names a tick: about 15 ticks for the lists.
        Action::Extra(v) if v.trim().starts_with("survey") => 60,
        _ => 5,
    }
}

/// What the script reads and keeps outside the rows: the live trainer, or a test's world.
pub trait World {
    /// Whether finder stage `i` has a result (from the cache or a run).
    fn has(&self, stage: usize) -> bool;
    fn stage_done(&self, stage: usize) -> bool;
    /// Saves this run's finds to the cache; the log's words.
    fn save_finds(&mut self) -> String;
    /// Where the last Teleport to aimed and landed (taken).
    fn landed(&mut self) -> Option<([f32; 3], [f32; 3])>;
    /// The last spawn's log line, once per spawn.
    fn spawn_line(&mut self) -> Option<String>;
    fn wanted(&self, call: &mut Native) -> Option<i32>;
    fn armour(&self, call: &mut Native) -> Option<i32>;
    fn paused(&self) -> bool;
    /// God mode's flag: `None` while Find invincible has not named it.
    fn invincible(&self) -> Option<bool>;
    /// The last spawned vehicle: model and handle.
    fn spawned(&self) -> Option<(u32, [u64; 2])>;
    /// The last heading, weapon or seat line, once per action.
    fn ped_line(&mut self) -> Option<String>;
    fn heading(&self, call: &mut Native) -> Option<f32>;
    /// The weapon in hand.
    fn weapon(&self, call: &mut Native) -> Option<u32>;
    /// The trainer's spawned vehicle when the player sits in it: its name and position.
    fn in_vehicle(&self, call: &mut Native) -> Option<(String, [f32; 3])>;
    /// The line the last Save this spot wrote, or why it did not (taken).
    fn spot_written(&mut self) -> Option<Result<String, String>> {
        None
    }
    /// Hands a `cam=` step to the camera pin.
    fn cam(&mut self, _step: &super::campin::Step) {}
    /// The camera pin's last line (taken).
    fn cam_line(&mut self) -> Option<Result<String, String>> {
        None
    }
    /// Whether a jump is asked for or in progress, and what the last one said.
    fn jumping(&self) -> bool {
        false
    }
    fn jump_said(&self) -> String {
        String::new()
    }
    /// Whether a vehicle step's spawn (and seat) has its final outcome, so its fixed
    /// [`settle`] may end early (`VICTORY_TRAINER_VEHICLE_EARLY`).
    fn vehicle_settled(&self, _action: &Action) -> bool {
        false
    }
}

/// (itspeed #423) `VICTORY_TRAINER_VEHICLE_EARLY=1` (Live): a vehicle step made through the game's
/// cheats (`VICTORY_TRAINER_DIRECT=1`) ends once [`super::cheat::settled`] says the spawn and its
/// seat have their outcome, not after the fixed `LOAD_TICKS * 6` ticks (about 12 s, a full second
/// or less of which the spawn takes).
static VEHICLE_EARLY: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_TRAINER_VEHICLE_EARLY");

/// The live trainer.
pub struct Live;

impl World for Live {
    fn vehicle_settled(&self, action: &Action) -> bool {
        VEHICLE_EARLY.get_bool() && direct(action) && super::cheat::settled()
    }
    fn has(&self, stage: usize) -> bool {
        match stage {
            0 => teleport::native().is_some(),
            1 => stats::health_found().is_some() && stats::wanted_found().is_some(),
            2 => weather::found().is_some(),
            3 => vehicle::found().is_some(),
            4 => clock::found().is_some(),
            5 => god::found().is_some(),
            6 => ped::heading_found().is_some(),
            7 => ped::weapon_found().is_some(),
            _ => ped::seat_found().is_some(),
        }
    }
    fn stage_done(&self, stage: usize) -> bool {
        if stage < 6 {
            finder::stage_done(stage)
        } else {
            ped::find_done(stage - 6)
        }
    }
    fn ped_line(&mut self) -> Option<String> {
        ped::take_line()
    }
    fn heading(&self, call: &mut Native) -> Option<f32> {
        let p = player(call)?;
        ped::heading(call, p)
    }
    fn weapon(&self, call: &mut Native) -> Option<u32> {
        let p = player(call)?;
        ped::weapon(call, p)
    }
    fn in_vehicle(&self, call: &mut Native) -> Option<(String, [f32; 3])> {
        let p = player(call)?;
        ped::in_spawned(call, p).map(|(m, at)| (vehicle::label(m), at))
    }
    fn spot_written(&mut self) -> Option<Result<String, String>> {
        spot::take_written()
    }
    fn cam(&mut self, step: &super::campin::Step) {
        super::campin::request(step);
    }
    fn cam_line(&mut self) -> Option<Result<String, String>> {
        super::campin::take_line()
    }
    fn jumping(&self) -> bool {
        super::jump::busy()
    }
    fn jump_said(&self) -> String {
        super::jump::said()
    }
    fn save_finds(&mut self) -> String {
        let line = found::format();
        match found::save(&line) {
            Ok(()) => format!("saved {}={line}", found::SETTING),
            Err(e) => format!("{}={line} not saved ({e})", found::SETTING),
        }
    }
    fn landed(&mut self) -> Option<([f32; 3], [f32; 3])> {
        teleport::take_landed()
    }
    fn spawn_line(&mut self) -> Option<String> {
        vehicle::take_spawn_line()
    }
    fn wanted(&self, call: &mut Native) -> Option<i32> {
        let (.., getter) = stats::wanted_found()?;
        (getter != 0).then_some(())?;
        call(getter, &[0]).map(|r| r[0] as u32 as i32)
    }
    fn armour(&self, call: &mut Native) -> Option<i32> {
        let (.., getter) = stats::armour_found()?;
        (getter != 0).then_some(())?;
        let ped = player(call)?;
        call(getter, &ped).map(|r| r[0] as u32 as i32)
    }
    fn paused(&self) -> bool {
        clock::freeze_get() == "on"
    }
    fn invincible(&self) -> Option<bool> {
        god::found().map(|_| stats::god_on())
    }
    fn spawned(&self) -> Option<(u32, [u64; 2])> {
        vehicle::spawned()
    }
}

/// What the state line holds; `None`: not readable.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    /// Seconds after the world's first frame (`None`: before it).
    pub at_s: Option<f64>,
    pub launch_s: f64,
    pub pos: Option<[f32; 3]>,
    pub time: Option<(u8, u8)>,
    pub paused: bool,
    pub weather: Option<String>,
    pub health: Option<(i32, i32)>,
    pub armor: Option<i32>,
    pub wanted: Option<i32>,
    pub invincible: Option<bool>,
    /// The last vehicle the trainer spawned: name and position.
    pub spawned: Option<(String, Option<[f32; 3]>)>,
    pub heading: Option<f32>,
    /// The weapon in hand.
    pub weapon: Option<u32>,
    /// The trainer's vehicle when the player sits in it.
    pub vehicle: Option<(String, [f32; 3])>,
}

fn unknown(needs: &str) -> String {
    format!("?(needs:{needs})")
}

fn xyz([x, y, z]: [f32; 3]) -> String {
    format!("{x:.2},{y:.2},{z:.2}")
}

impl State {
    pub fn read(at_s: Option<f64>, launch_s: f64, call: &mut Native, world: &dyn World) -> State {
        let ped = player(call);
        let pos = ped.and_then(|p| coords(call, p));
        let int = |r: [u64; 4]| r[0] as u32 as i32;
        let time = clock::now(call).map(|t| ((t / 60) as u8, (t % 60) as u8));
        let weather = call(weather::NATIVE_WEATHER_NEXT, &[]).map(|r| weather::name(r[0] as u32));
        let health = ped.and_then(|p| {
            Some((
                int(call(NATIVE_HEALTH, &p)?),
                int(call(NATIVE_MAX_HEALTH, &p)?),
            ))
        });
        let spawned = world
            .spawned()
            .map(|(m, h)| (vehicle::label(m), coords(call, h)));
        State {
            heading: world.heading(call),
            weapon: world.weapon(call),
            vehicle: world.in_vehicle(call),
            at_s,
            launch_s,
            pos,
            time,
            paused: world.paused(),
            weather,
            health,
            armor: world.armour(call),
            wanted: world.wanted(call),
            invincible: world.invincible(),
            spawned,
        }
    }

    /// The `trainer state:` line: `key=value` words, `?(needs:<what>)` for what is not readable.
    pub fn line(&self) -> String {
        let or = |v: Option<String>, needs: &str| v.unwrap_or_else(|| unknown(needs));
        let words = [
            (
                "at_s",
                or(self.at_s.map(|s| format!("{s:.1}")), "world-entry"),
            ),
            ("launch_s", format!("{:.1}", self.launch_s)),
            ("pos", or(self.pos.map(xyz), "player")),
            (
                "heading",
                or(self.heading.map(|h| format!("{h:.1}")), "find-heading"),
            ),
            (
                "time",
                or(self.time.map(|(h, m)| format!("{h:02}:{m:02}")), "clock"),
            ),
            ("paused", u8::from(self.paused).to_string()),
            ("weather", or(self.weather.clone(), "weather-getter")),
            (
                "health",
                or(self.health.map(|(h, m)| format!("{h}/{m}")), "player"),
            ),
            (
                "armor",
                or(
                    self.armor.map(|a| a.to_string()),
                    "find-stats-armour-getter",
                ),
            ),
            (
                "wanted",
                or(
                    self.wanted.map(|w| w.to_string()),
                    "find-stats-wanted-getter",
                ),
            ),
            (
                "invincible",
                or(
                    self.invincible.map(|b| u8::from(b).to_string()),
                    "find-invincible",
                ),
            ),
            (
                "vehicle",
                or(
                    self.vehicle.as_ref().map(|v| v.0.replace(' ', "_")),
                    "ped-vehicle-getter",
                ),
            ),
            (
                "vehicle_pos",
                or(
                    self.vehicle.as_ref().map(|v| xyz(v.1)),
                    "ped-vehicle-getter",
                ),
            ),
            (
                "spawned",
                self.spawned
                    .as_ref()
                    .map_or_else(|| "none".into(), |s| s.0.replace(' ', "_")),
            ),
            (
                "spawned_pos",
                match &self.spawned {
                    None => "none".into(),
                    Some((_, p)) => or(p.map(xyz), "spawned-entity"),
                },
            ),
            (
                "weapon",
                or(self.weapon.map(ped::weapon_name), "find-weapon"),
            ),
            ("weapons", unknown("has-weapon-getter")),
            ("interior", unknown("interior-getter")),
            ("camera", unknown("camera-getter")),
        ];
        let words: Vec<String> = words.iter().map(|(k, v)| format!("{k}={v}")).collect();
        format!("trainer state: {}", words.join(" "))
    }
}

/// The clocks a tick sees.
#[derive(Clone, Copy, Debug)]
pub struct Now {
    /// Seconds after the world's first frame (`None`: before it).
    pub world: Option<f64>,
    pub launch: f64,
}

impl Now {
    fn at(&self) -> String {
        match self.world {
            Some(s) => format!("at_s={s:.1}"),
            None => format!("at_s=? launch_s={:.1}", self.launch),
        }
    }
}

struct Job {
    step: usize,
    rows: Vec<(&'static str, String)>,
    next_row: usize,
    settle: u32,
}

/// The script's state: steps in order, the finders it runs first, the job in progress.
pub struct Runner {
    steps: Vec<Step>,
    /// Repeating steps and when each is due next (world seconds).
    every: Vec<(Step, f64)>,
    next: usize,
    /// Whether the cached/to-run line has been logged.
    logged: bool,
    finder: Option<(usize, f64)>,
    /// Finders run this launch (each once, found or not).
    tried: Vec<usize>,
    /// Whether the probing finders ([`PROBING`]) may run ([`PROBE_VAR`]).
    pub probe: bool,
    job: Option<Job>,
    /// Set once an `exit` step ran: the title should end ([`exit_requested`]).
    pub exit: bool,
}

impl Runner {
    pub fn new(steps: Vec<Step>) -> Self {
        let (every, steps): (Vec<Step>, Vec<Step>) = steps
            .into_iter()
            .partition(|s| matches!(s.when, When::Every(_)));
        Runner {
            steps,
            every: every
                .into_iter()
                .map(|s| {
                    let When::Every(e) = s.when else {
                        unreachable!()
                    };
                    (s, e)
                })
                .collect(),
            next: 0,
            logged: false,
            finder: None,
            tried: Vec::new(),
            probe: false,
            job: None,
            exit: false,
        }
    }

    /// Whether every one-off step has run.
    pub fn done(&self) -> bool {
        self.next >= self.steps.len() && self.job.is_none()
    }

    /// (serve) `steps` run after the ones left, their times counted from `now` (`@5`: five
    /// seconds after it; repeating ones first due a period after it).
    pub fn append(&mut self, steps: Vec<Step>, now: Now) {
        let w = now.world.unwrap_or(0.0);
        for mut s in steps {
            match s.when {
                When::Every(e) => self.every.push((s, w + e)),
                When::World(t) => {
                    s.when = When::World(w + t);
                    self.steps.push(s);
                }
                When::Launch(t) => {
                    s.when = When::Launch(now.launch + t);
                    self.steps.push(s);
                }
            }
        }
    }

    /// One game tick.
    pub fn tick(
        &mut self,
        now: Now,
        model: &mut dyn MenuModel,
        call: &mut Native,
        world: &mut dyn World,
        log: &mut dyn FnMut(String),
    ) {
        if !self.finders_ready(now, model, world, log) {
            return;
        }
        if let Some(w) = now.world {
            for (step, due) in &mut self.every {
                let When::Every(e) = step.when else { continue };
                if w >= *due {
                    *due += e;
                    Self::read_only(step, now, call, world, log);
                }
            }
        }
        if let Some(job) = &mut self.job {
            let step = &self.steps[job.step];
            if let Some((row, value)) = job.rows.get(job.next_row) {
                job.next_row += 1;
                if let Err(e) = model.set(row, value) {
                    log(format!(
                        "trainer script: {} failed {} (row {row}={value} refused: {e:?})",
                        step.text,
                        now.at()
                    ));
                    self.job = None;
                    self.next += 1;
                }
                return;
            }
            if job.settle > 0
                && !(matches!(step.action, Action::Jump(_)) && !world.jumping())
                && !(matches!(step.action, Action::Vehicle(_))
                    && world.vehicle_settled(&step.action))
            {
                job.settle -= 1;
                return;
            }
            let line = match check(&step.action, call, world) {
                Ok(m) => {
                    if matches!(step.action, Action::Where) {
                        log(format!("trainer where: {} {m}", now.at()));
                    }
                    format!("trainer script: {} ok {} ({m})", step.text, now.at())
                }
                Err(m) => format!("trainer script: {} failed {} ({m})", step.text, now.at()),
            };
            log(line);
            self.job = None;
            self.next += 1;
            return;
        }
        let Some(step) = self.steps.get(self.next) else {
            return;
        };
        if !due(step, now) {
            return;
        }
        if matches!(step.action, Action::State) {
            Self::read_only(step, now, call, world, log);
            self.next += 1;
            return;
        }
        if matches!(step.action, Action::Exit) {
            log(format!(
                "trainer script: {} ok {} (ending the title)",
                step.text,
                now.at()
            ));
            self.exit = true;
            self.next += 1;
            return;
        }
        let missing: Vec<String> = needs(&step.action)
            .iter()
            .filter(|&&i| !world.has(i) && !soft(&step.action, i))
            .map(|&i| self.what(i))
            .collect();
        let rows = match rows(&step.action) {
            Ok(_) if !missing.is_empty() => Err(format!("not found: {}", missing.join(", "))),
            r => r,
        };
        match rows {
            Ok(rows) => {
                if matches!(step.action, Action::Teleport { .. } | Action::Jump(_)) {
                    world.landed();
                }
                if matches!(step.action, Action::Vehicle(_)) {
                    world.spawn_line();
                }
                if let Action::Cam(c) = &step.action {
                    world.cam(c);
                }
                if let Action::Extra(v) = &step.action {
                    super::cheat::extra(v);
                }
                self.job = Some(Job {
                    step: self.next,
                    settle: settle(&step.action),
                    rows,
                    next_row: 0,
                });
            }
            Err(e) => {
                log(format!(
                    "trainer script: {} failed {} ({e})",
                    step.text,
                    now.at()
                ));
                self.next += 1;
            }
        }
    }

    /// `state` and `where`: read and log at once.
    fn read_only(
        step: &Step,
        now: Now,
        call: &mut Native,
        world: &mut dyn World,
        log: &mut dyn FnMut(String),
    ) {
        match step.action {
            Action::State => log(State::read(now.world, now.launch, call, world).line()),
            _ => {
                let at = player(call).and_then(|p| coords(call, p));
                log(format!(
                    "trainer where: {} pos={}",
                    now.at(),
                    at.map_or_else(|| unknown("player"), xyz)
                ));
            }
        }
    }

    /// What finder stage `i` finds, and why it did not run when it is a probing one held back.
    fn what(&self, i: usize) -> String {
        if PROBING.contains(&i) && !self.probe && !self.tried.contains(&i) {
            format!(
                "{} (a probing finder: it calls unknown natives on the player, so it runs only with {PROBE_VAR}=1)",
                STAGE_WHAT[i]
            )
        } else {
            STAGE_WHAT[i].to_string()
        }
    }

    /// Whether finder stage `i` may run now: not cached, not run yet this launch, and not a probing
    /// one held back.
    fn may_run(&self, i: usize, world: &dyn World) -> bool {
        !world.has(i) && !self.tried.contains(&i) && (self.probe || !PROBING.contains(&i))
    }

    /// Runs, one at a time, the finders the next due step needs that the cache lacks, just before
    /// that step (so a finder runs where the script has taken the player, and a fully cached
    /// script starts at once); saves the finds after each. True when the step may go on.
    fn finders_ready(
        &mut self,
        now: Now,
        model: &mut dyn MenuModel,
        world: &mut dyn World,
        log: &mut dyn FnMut(String),
    ) -> bool {
        let Some(w) = now.world else {
            return false;
        };
        if !self.logged {
            self.logged = true;
            let mut want: Vec<usize> = self
                .steps
                .iter()
                .flat_map(|s| needs(&s.action))
                .copied()
                .collect();
            want.sort_unstable();
            want.dedup();
            let names = |v: Vec<usize>| {
                let n: Vec<&str> = v.iter().map(|&i| STAGE_NAMES[i]).collect();
                if n.is_empty() {
                    "none".to_string()
                } else {
                    n.join(",")
                }
            };
            let have = want.iter().copied().filter(|&i| world.has(i)).collect();
            let run = want
                .iter()
                .copied()
                .filter(|&i| self.may_run(i, world))
                .collect();
            let held: Vec<usize> = want
                .iter()
                .copied()
                .filter(|&i| !world.has(i) && !self.may_run(i, world))
                .collect();
            let held = if held.is_empty() {
                String::new()
            } else {
                format!("; probing, not run without {PROBE_VAR}=1: {}", names(held))
            };
            log(format!(
                "trainer script: finders at_s={w:.1}: cached {}; to run {}{held} (each just before the first step that needs it)",
                names(have),
                names(run)
            ));
        }
        if let Some((i, since)) = self.finder {
            let took = w - since;
            if world.stage_done(i) && took > 0.0 {
                log(format!(
                    "trainer script: finder {} done at_s={w:.1} in {took:.1} s ({})",
                    STAGE_NAMES[i],
                    if world.has(i) {
                        "found"
                    } else {
                        "found nothing"
                    }
                ));
            } else if took > FINDER_TIMEOUT_S {
                log(format!(
                    "trainer script: finder {} failed at_s={w:.1} (not done after {FINDER_TIMEOUT_S} s)",
                    STAGE_NAMES[i]
                ));
            } else {
                return false;
            }
            self.finder = None;
            self.tried.push(i);
            if world.has(i) {
                log(format!("trainer script: finds {}", world.save_finds()));
            }
            return false;
        }
        if self.job.is_some() {
            return true;
        }
        let Some(step) = self.steps.get(self.next) else {
            return true;
        };
        if !due(step, now) {
            return true;
        }
        let Some(&i) = needs(&step.action)
            .iter()
            .find(|&&i| self.may_run(i, world))
        else {
            return true;
        };
        if w < 1.0 {
            return false;
        }
        log(format!(
            "trainer script: finder {} started at_s={w:.1} (for {})",
            STAGE_NAMES[i], step.text
        ));
        if let Err(e) = model.set(STAGE_ROWS[i], "run") {
            log(format!(
                "trainer script: finder {} failed ({e:?})",
                STAGE_NAMES[i]
            ));
            self.tried.push(i);
            return false;
        }
        self.finder = Some((i, w));
        false
    }
}

/// Whether a step's time has come.
fn due(step: &Step, now: Now) -> bool {
    match step.when {
        When::World(s) => now.world.is_some_and(|w| w >= s),
        When::Launch(s) => now.launch >= s,
        When::Every(_) => true,
    }
}

/// Whether two headings are within 2 degrees of each other, around the circle.
pub fn near_deg(a: f32, b: f32) -> bool {
    let d = (a - b).rem_euclid(360.0);
    d.min(360.0 - d) <= 2.0
}

/// Reads back what an action set: what it reads, or why it failed.
fn check(action: &Action, call: &mut Native, world: &mut dyn World) -> Result<String, String> {
    if direct(action) {
        return super::cheat::take_result().unwrap_or_else(|| Err("no direct result in time".into()));
    }
    if matches!(action, Action::Extra(_)) {
        return super::cheat::take_result().unwrap_or_else(|| Err("no result in time".into()));
    }
    if matches!(action, Action::Ped(false) | Action::Vehicle(_)) && super::vmcall::installed() {
        return super::spawn::take_result().unwrap_or_else(|| Err("no spawn result in time".into()));
    }
    match action {
        Action::Teleport { heading, .. } => {
            let (aim, now) = world.landed().ok_or(
                "no position read back: the teleport did not run (no player or no teleport native)",
            )?;
            let off = dist(now, aim);
            let heading = match heading {
                None => String::new(),
                Some(want) => {
                    let line = world.ped_line().unwrap_or_default();
                    match world.heading(call) {
                        Some(h) if near_deg(h, *want) => format!("; heading reads {h:.1}"),
                        Some(h) => {
                            return Err(format!(
                                "landed {}, {off:.2} m off; heading reads {h:.1}, not {want}",
                                xyz(now)
                            ));
                        }
                        None => format!(
                            "; heading not set: {}",
                            if line.is_empty() {
                                format!("not found: {}", STAGE_WHAT[6])
                            } else {
                                line
                            }
                        ),
                    }
                }
            };
            if off <= TP_NEAR {
                Ok(format!("landed {}, {off:.2} m off{heading}", xyz(now)))
            } else {
                Err(format!("landed {}, {off:.2} m from {}", xyz(now), xyz(aim)))
            }
        }
        Action::Jump(_) => {
            let said = world.jump_said();
            let (aim, now) = world
                .landed()
                .ok_or_else(|| format!("no landing read back: {said}"))?;
            let off = dist(now, aim);
            if off <= TP_NEAR {
                Ok(format!("landed {}, {off:.2} m off; {said}", xyz(now)))
            } else {
                Err(format!("landed {}, {off:.2} m from {}; {said}", xyz(now), xyz(aim)))
            }
        }
        Action::Marker(_) => match super::jump::waypoint(call) {
            Some(at) => Ok(format!("marker reads {}", xyz(at))),
            None => Err(format!("no marker reads back; {}", world.jump_said())),
        },
        Action::Direct(row, v) => match super::cheat::ready() {
            Some(true) => Ok(format!("{row}={v}; {}", super::cheat::note())),
            Some(false) => Err(format!("{row}: not in this build")),
            None => Err(format!("{row}: the image check has not run")),
        },
        Action::SaveSpot(n) => teleport::saved(*n)
            .map(|at| format!("spot {n} at {}", xyz(at)))
            .ok_or_else(|| format!("spot {n} still empty")),
        Action::Time(h, m) => {
            let t = clock::now(call).ok_or("clock not readable")?;
            let want = i64::from(*h) * 60 + i64::from(*m);
            let read = format!("reads {:02}:{:02}", t / 60, t % 60);
            let diff = (t - want).rem_euclid(1440).min((want - t).rem_euclid(1440));
            if diff <= 1 {
                Ok(format!("{read}, frozen={}", u8::from(world.paused())))
            } else {
                Err(read)
            }
        }
        Action::Freeze(b) => {
            if world.paused() == *b {
                Ok(format!("frozen={}", u8::from(*b)))
            } else {
                Err(format!("frozen={}", u8::from(world.paused())))
            }
        }
        Action::Weather(w) => {
            let now = call(weather::NATIVE_WEATHER_NEXT, &[])
                .ok_or("weather getter not in this build")?;
            let name = weather::name(now[0] as u32);
            if w == "next" || name == *w {
                Ok(format!("reads {name}"))
            } else {
                Err(format!("reads {name}"))
            }
        }
        Action::Vehicle(v) if v.starts_with('#') => match world.spawn_line() {
            Some(l) if l.starts_with("vehicle spawned") => Ok(l),
            Some(l) => Err(l),
            None => Err("no spawn yet".into()),
        },
        Action::Vehicle(_) => match world.spawn_line() {
            Some(l) if l.starts_with("vehicle spawned") => {
                let seat = world
                    .ped_line()
                    .unwrap_or_else(|| "not seated: no seat result".into());
                match world.in_vehicle(call) {
                    Some((name, _)) => Ok(format!("{l}; in {name}: {seat}")),
                    None => Err(format!("{l}; {seat}")),
                }
            }
            Some(l) => Err(l),
            None => Err("no spawn result in time".into()),
        },
        Action::Heading(want) => {
            let line = world.ped_line().unwrap_or_default();
            match world.heading(call) {
                Some(h) if near_deg(h, *want) => Ok(format!("reads {h:.1}")),
                Some(h) => Err(format!("reads {h:.1}; {line}")),
                None => Err(format!("heading not readable; {line}")),
            }
        }
        Action::Weapon(_) => {
            let line = world.ped_line().ok_or("no give result in time")?;
            if line.starts_with("weapons given") {
                Ok(line)
            } else {
                Err(line)
            }
        }
        Action::Invincible(b) => match world.invincible() {
            Some(on) if on == *b => Ok(format!("invincible={}", u8::from(on))),
            Some(on) => Err(format!("invincible={}", u8::from(on))),
            None => Err(format!("not found: {}", STAGE_WHAT[5])),
        },
        Action::Wanted(n) => match world.wanted(call) {
            Some(v) if v == i32::from(*n) => Ok(format!("reads {v}")),
            Some(v) => Err(format!("reads {v}")),
            None => Err("wanted level not readable (Find stats paired no getter)".into()),
        },
        Action::HealthFull => {
            let ped = player(call).ok_or("no player")?;
            let h = call(NATIVE_HEALTH, &ped).ok_or("health getter not in this build")?[0] as u32
                as i32;
            let m = call(NATIVE_MAX_HEALTH, &ped).ok_or("max health getter not in this build")?[0]
                as u32 as i32;
            if h >= m && m > 0 {
                Ok(format!("reads {h}/{m}"))
            } else {
                Err(format!("reads {h}/{m}"))
            }
        }
        Action::Where => {
            let at = player(call)
                .and_then(|p| coords(call, p))
                .ok_or("no player position")?;
            Ok(format!("pos={}", xyz(at)))
        }
        Action::Call(_) | Action::Dump | Action::Models | Action::Types => match super::rawcall::take_line() {
            Some(l) if l.contains("no call") || l.contains("no value") => Err(l),
            Some(l) => Ok(l),
            None if !super::rawcall::allowed() => Err(format!("runs only with {}=1", super::rawcall::VAR)),
            None => Err("not run yet".into()),
        },
        Action::Ped(true) => match super::pedspawn::found() {
            Some(f) => Ok(format!("found {:#018x} with {:#010x}", f.create, f.model)),
            None => Err(super::pedspawn::find_get()),
        },
        Action::Ped(false) => match super::pedspawn::take_spawn_line() {
            Some(l) if l.starts_with("ped spawned") => Ok(l),
            Some(l) => Err(l),
            None => Err(super::pedspawn::spawn_get()),
        },
        Action::SpotSave => match world.spot_written() {
            Some(Ok(line)) => Ok(line),
            Some(Err(e)) => Err(e),
            None => Err("no spot written in time".into()),
        },
        Action::Cam(step) => match (world.cam_line(), step) {
            (Some(r), _) => r,
            (None, super::campin::Step::Off) => Ok("nothing was pinned".into()),
            (None, _) => Err("no camera line in time".into()),
        },
        Action::Extra(_) => super::cheat::take_result().unwrap_or_else(|| Err("no result in time".into())),
        Action::State | Action::Exit | Action::Placeholder(_) | Action::Camera(_) => {
            Err("nothing to check".into())
        }
    }
}

static RUNNER: LazyLock<Mutex<Option<(Runner, super::model::Trainer)>>> =
    LazyLock::new(|| Mutex::new(None));

static EXIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// (serve) Steps given while the script runs, for the game thread to take in ([`Runner::append`]).
static PUSHED: Mutex<Vec<Step>> = Mutex::new(Vec::new());

/// (serve, `crate::serve`) Adds `script`'s steps to the running script; the number of steps.
pub fn push(script: &str) -> Result<usize, String> {
    let steps = parse(script)?;
    let n = steps.len();
    PUSHED.lock().unwrap_or_else(|e| e.into_inner()).extend(steps);
    Ok(n)
}

/// (serve) Ends the title as an `exit` step does.
pub fn request_exit() {
    EXIT.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether the script reached an `exit` step: the input module ends the title on its next call.
pub fn exit_requested() -> bool {
    EXIT.load(std::sync::atomic::Ordering::Relaxed)
}

/// Parses the script at start and logs it (or why it was refused).
pub fn init() {
    let Ok(v) = std::env::var(VAR) else { return };
    if v.trim().is_empty() {
        return;
    }
    match parse(&v) {
        Ok(steps) => {
            tracing::info!("trainer script: {} steps from {VAR}", steps.len());
            for s in steps.iter().filter(|s| s.text.starts_with("spot=")) {
                if let Action::Teleport { to, heading } = &s.action {
                    tracing::info!(
                        "trainer script: {} -> teleport to {to:?} heading {heading:?} (the spot's heading, else its camera yaw; the camera itself is not set: no camera native)",
                        s.text
                    );
                }
            }
            let t = super::model::Trainer::new(super::model::OPTIONS, &super::QUEUE);
            let mut runner = Runner::new(steps);
            runner.probe = probe_wanted();
            *RUNNER.lock().unwrap_or_else(|e| e.into_inner()) = Some((runner, t));
        }
        Err(e) => tracing::warn!("trainer script: {VAR} refused ({e}); nothing runs"),
    }
}

/// The game-thread step; one lock while a script runs, nothing without one.
pub fn tick(call: &mut Native) {
    static ON: LazyLock<bool> =
        LazyLock::new(|| std::env::var(VAR).is_ok_and(|v| !v.trim().is_empty()));
    if !*ON {
        return;
    }
    let mut guard = RUNNER.lock().unwrap_or_else(|e| e.into_inner());
    let Some((runner, trainer)) = guard.as_mut() else {
        return;
    };
    let ms = crate::host::now_ms();
    let now = Now {
        world: crate::load_rate::world_ms().map(|w| ms.saturating_sub(w) as f64 / 1000.0),
        launch: ms as f64 / 1000.0,
    };
    runner.probe = probe_wanted();
    let pushed = std::mem::take(&mut *PUSHED.lock().unwrap_or_else(|e| e.into_inner()));
    if !pushed.is_empty() {
        runner.append(pushed, now);
    }
    runner.tick(now, trainer, call, &mut Live, &mut |l| {
        tracing::info!("{l}")
    });
    if runner.exit {
        EXIT.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests;
