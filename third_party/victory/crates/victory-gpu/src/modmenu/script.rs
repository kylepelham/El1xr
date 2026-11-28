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
//! `vehicle=<name, 0x hash or found>` (spawned 4 m away), `invincible=0|1`, `wanted=<0..5>`,
//! `health=full`, `where`, `state`; `weapon=`, `heading=` and `camera=` parse but fail until the
//! trainer has natives for them.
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
use super::{clock, finder, found, god, places, stats, vehicle, weather};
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
    Invincible(bool),
    Wanted(u8),
    HealthFull,
    Heading(f32),
    Camera(String),
    Where,
    State,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    /// The action as written, for the log.
    pub text: String,
    pub action: Action,
    pub when: When,
}

/// Why an action cannot run in this build: no native for it is mapped.
pub const NO_WEAPON: &str =
    "no give-weapon native is mapped in the trainer yet (needs a weapon finder)";
pub const NO_HEADING: &str =
    "no heading setter is mapped in the trainer yet (needs a heading finder)";
pub const NO_CAMERA: &str = "no camera native is mapped in the trainer yet (needs a camera finder)";
const NOT_SEATED: &str = "not seated: no set-into-vehicle native is mapped yet";

/// Find all's stages ([`finder::STAGES`]): the row that starts each and what it finds.
pub const STAGE_ROWS: [&str; 6] = [
    "MOD_TP_FIND",
    "MOD_FIND_STATS",
    "MOD_WEATHER_FIND",
    "MOD_VEHICLE_FIND",
    "MOD_CLOCK_FIND",
    "MOD_GOD_FIND",
];
const STAGE_WHAT: [&str; 6] = [
    "teleport native (Find teleport)",
    "health, armour and wanted setters (Find stats)",
    "weather setter (Find weather)",
    "vehicle spawn natives (Find vehicle)",
    "clock pause native (Find clock pause)",
    "invincible flag (Find invincible)",
];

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
        "where" => none(Action::Where)?,
        "state" => none(Action::State)?,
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
        Action::Teleport { to: [x, y, z], .. } => vec![("MOD_TP_TO", format!("{x},{y},{z}"))],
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
        Action::Vehicle(v) => vec![
            ("MOD_VEHICLE_NAME", v.clone()),
            ("MOD_VEHICLE_SPAWN", "spawn".into()),
        ],
        Action::Invincible(b) => vec![("MOD_GOD_MODE", onoff(*b))],
        Action::Wanted(n) => vec![("MOD_WANTED_LEVEL", n.to_string())],
        Action::HealthFull => vec![("MOD_HEALTH_REFILL", "refill".into())],
        Action::Where => vec![("MOD_TP_WHERE", "log".into())],
        Action::State => Vec::new(),
        Action::Weapon(_) => return Err(NO_WEAPON.into()),
        Action::Heading(_) => return Err(NO_HEADING.into()),
        Action::Camera(_) => return Err(NO_CAMERA.into()),
    })
}

/// The finder stages ([`finder::STAGES`]) an action needs.
pub fn needs(action: &Action) -> &'static [usize] {
    match action {
        Action::Teleport { .. } => &[0],
        Action::Invincible(true) => &[0, 1, 5],
        Action::Wanted(_) | Action::HealthFull => &[1],
        Action::Weather(_) => &[2],
        Action::Vehicle(_) => &[3],
        _ => &[],
    }
}

/// Game ticks between the last row set and the read back.
fn settle(action: &Action) -> u32 {
    match action {
        Action::Vehicle(_) => vehicle::LOAD_TICKS * 5,
        Action::Teleport { .. } => 10,
        Action::Invincible(_) => 15,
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
}

/// The live trainer.
pub struct Live;

impl World for Live {
    fn has(&self, stage: usize) -> bool {
        match stage {
            0 => teleport::native().is_some(),
            1 => stats::health_found().is_some() && stats::wanted_found().is_some(),
            2 => weather::found().is_some(),
            3 => vehicle::found().is_some(),
            4 => clock::found().is_some(),
            _ => god::found().is_some(),
        }
    }
    fn stage_done(&self, stage: usize) -> bool {
        finder::stage_done(stage)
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
            ("heading", unknown("heading-getter")),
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
            ("vehicle", unknown("ped-vehicle-getter")),
            ("vehicle_pos", unknown("ped-vehicle-getter")),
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
            ("weapons", unknown("weapon-finder")),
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
    finders: Option<Vec<usize>>,
    finder: Option<(usize, f64)>,
    ran_finders: bool,
    job: Option<Job>,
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
            finders: None,
            finder: None,
            ran_finders: false,
            job: None,
        }
    }

    /// Whether every one-off step has run.
    pub fn done(&self) -> bool {
        self.next >= self.steps.len() && self.job.is_none()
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
            if job.settle > 0 {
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
        let due = match step.when {
            When::World(s) => now.world.is_some_and(|w| w >= s),
            When::Launch(s) => now.launch >= s,
            When::Every(_) => true,
        };
        if !due {
            return;
        }
        if matches!(step.action, Action::State) {
            Self::read_only(step, now, call, world, log);
            self.next += 1;
            return;
        }
        let missing: Vec<&str> = needs(&step.action)
            .iter()
            .filter(|&&i| !world.has(i))
            .map(|&i| STAGE_WHAT[i])
            .collect();
        let rows = match rows(&step.action) {
            Ok(_) if !missing.is_empty() => Err(format!("not found: {}", missing.join(", "))),
            r => r,
        };
        match rows {
            Ok(rows) => {
                if matches!(step.action, Action::Teleport { .. }) {
                    world.landed();
                }
                if matches!(step.action, Action::Vehicle(_)) {
                    world.spawn_line();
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

    /// Runs the finders the steps need and the cache lacks, one at a time, from the world's first
    /// frame; true once none is left.
    fn finders_ready(
        &mut self,
        now: Now,
        model: &mut dyn MenuModel,
        world: &mut dyn World,
        log: &mut dyn FnMut(String),
    ) -> bool {
        let Some(w) = now.world else {
            return self.finders.as_ref().is_some_and(Vec::is_empty);
        };
        let finders = self.finders.get_or_insert_with(|| {
            let mut want: Vec<usize> = self
                .steps
                .iter()
                .flat_map(|s| needs(&s.action))
                .copied()
                .collect();
            want.sort_unstable();
            want.dedup();
            let (have, run): (Vec<usize>, Vec<usize>) =
                want.into_iter().partition(|&i| world.has(i));
            let names = |v: &[usize]| {
                let n: Vec<&str> = v.iter().map(|&i| finder::STAGES[i]).collect();
                if n.is_empty() {
                    "none".to_string()
                } else {
                    n.join(",")
                }
            };
            log(format!(
                "trainer script: finders at_s={w:.1}: cached {}; to run {}",
                names(&have),
                names(&run)
            ));
            run
        });
        if let Some((i, since)) = self.finder {
            let took = w - since;
            if world.stage_done(i) && took > 0.0 {
                log(format!(
                    "trainer script: finder {} done at_s={w:.1} in {took:.1} s ({})",
                    finder::STAGES[i],
                    if world.has(i) {
                        "found"
                    } else {
                        "found nothing"
                    }
                ));
            } else if took > FINDER_TIMEOUT_S {
                log(format!(
                    "trainer script: finder {} failed at_s={w:.1} (not done after {FINDER_TIMEOUT_S} s)",
                    finder::STAGES[i]
                ));
            } else {
                return false;
            }
            self.finder = None;
            finders.retain(|&f| f != i);
            if finders.is_empty() {
                log(format!("trainer script: finds {}", world.save_finds()));
            }
            return false;
        }
        let Some(&i) = finders.first() else {
            return true;
        };
        if !self.ran_finders && w < 1.0 {
            return false;
        }
        self.ran_finders = true;
        log(format!(
            "trainer script: finder {} started at_s={w:.1}",
            finder::STAGES[i]
        ));
        if let Err(e) = model.set(STAGE_ROWS[i], "run") {
            log(format!(
                "trainer script: finder {} failed ({e:?})",
                finder::STAGES[i]
            ));
            finders.remove(0);
            return false;
        }
        self.finder = Some((i, w));
        false
    }
}

/// Reads back what an action set: what it reads, or why it failed.
fn check(action: &Action, call: &mut Native, world: &mut dyn World) -> Result<String, String> {
    match action {
        Action::Teleport { heading, .. } => {
            let (aim, now) = world.landed().ok_or(
                "no position read back: the teleport did not run (no player or no teleport native)",
            )?;
            let off = dist(now, aim);
            let heading = if heading.is_some() {
                format!("; heading not set: {NO_HEADING}")
            } else {
                String::new()
            };
            if off <= TP_NEAR {
                Ok(format!("landed {}, {off:.2} m off{heading}", xyz(now)))
            } else {
                Err(format!("landed {}, {off:.2} m from {}", xyz(now), xyz(aim)))
            }
        }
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
        Action::Vehicle(_) => match world.spawn_line() {
            Some(l) if l.starts_with("vehicle spawned") => Ok(format!("{l}; {NOT_SEATED}")),
            Some(l) => Err(l),
            None => Err("no spawn result in time".into()),
        },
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
        Action::State
        | Action::Placeholder(_)
        | Action::Weapon(_)
        | Action::Heading(_)
        | Action::Camera(_) => Err("nothing to check".into()),
    }
}

static RUNNER: LazyLock<Mutex<Option<(Runner, super::model::Trainer)>>> =
    LazyLock::new(|| Mutex::new(None));

/// Parses the script at start and logs it (or why it was refused).
pub fn init() {
    let Ok(v) = std::env::var(VAR) else { return };
    if v.trim().is_empty() {
        return;
    }
    match parse(&v) {
        Ok(steps) => {
            tracing::info!("trainer script: {} steps from {VAR}", steps.len());
            let t = super::model::Trainer::new(super::model::OPTIONS, &super::QUEUE);
            *RUNNER.lock().unwrap_or_else(|e| e.into_inner()) = Some((Runner::new(steps), t));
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
    runner.tick(now, trainer, call, &mut Live, &mut |l| {
        tracing::info!("{l}")
    });
}

#[cfg(test)]
mod tests;
