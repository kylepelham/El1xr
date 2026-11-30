//! (El1xr) The trainer as F8 opens it: tabs a player understands (Player, World, Teleport,
//! Vehicles), one line a row ([`super::compact`]), only what works now. Each row is an [`Entry`]
//! in [`ENTRIES`] over the trainer's own rows (`crate::modmenu::model::OPTIONS`): what it shows,
//! what it does, and which trainer rows must be set up for it to show at all. A new action is a
//! new entry. The full trainer (finders, status, every option) is under Advanced.

use super::compact::{Control, Line};
use super::model::MenuModel;
use super::state::{Action, Menu, Tab};

/// The tabs' titles, Advanced last.
pub const TITLES: [&str; 5] = ["Player", "World", "Teleport", "Vehicles", "Advanced"];
/// [`Tab::Trainer`]'s index of the Advanced entry.
pub const ADVANCED: u8 = 4;
pub(super) const PLAYER: u8 = 0;
pub(super) const WORLD: u8 = 1;
pub(super) const TELEPORT: u8 = 2;
pub(super) const VEHICLES: u8 = 3;

/// What a row does.
#[derive(Clone, Copy)]
pub enum Do {
    /// Left and right: `next` gives the value to write to trainer row `set` for a step `dir`
    /// from what shows now, and the text the toast names.
    Step {
        set: &'static str,
        next: fn(&dyn MenuModel, i32) -> Option<(String, String)>,
    },
    /// Flips an on/off trainer row.
    Toggle(&'static str),
    /// Writes `value` to trainer row `set` once, then says `toast`.
    Press {
        set: &'static str,
        value: &'static str,
        toast: &'static str,
    },
    /// Shows a value only.
    Show,
    /// Opens the full trainer.
    OpenAdvanced,
}

/// One row of the trainer as a player sees it.
#[derive(Clone, Copy)]
pub struct Entry {
    pub tab: u8,
    pub label: &'static str,
    /// The value at the right (empty for a plain action).
    pub value: fn(&dyn MenuModel) -> String,
    pub act: Do,
    /// Trainer rows that must be set up (their value does not say "not found") for the row to
    /// show; `@seat` is the seat native.
    pub needs: &'static [&'static str],
    /// Shows only while this holds (a spot to go to is saved).
    pub when: Option<fn(&dyn MenuModel) -> bool>,
    /// The footer's line when the row is not obvious.
    pub help: Option<&'static str>,
    /// While `needs` are not set up, the row shows this instead of hiding (what to run first).
    pub setup: Option<&'static str>,
}

const fn entry(
    tab: u8,
    label: &'static str,
    value: fn(&dyn MenuModel) -> String,
    act: Do,
    needs: &'static [&'static str],
) -> Entry {
    Entry {
        tab,
        label,
        value,
        act,
        needs,
        when: None,
        help: None,
        setup: None,
    }
}

fn none(_: &dyn MenuModel) -> String {
    String::new()
}

fn on_off(model: &dyn MenuModel, name: &str) -> String {
    match model.get(name).as_deref().map(str::trim) {
        Some("on") => "On".into(),
        _ => "Off".into(),
    }
}

/// The game clock as `hh:mm`: the time read, else the hour and minute read, else `--:--`.
pub fn time_value(model: &dyn MenuModel) -> String {
    if let Some(t) = model.get("MOD_CLOCK_TIME")
        && crate::modmenu::model::parse_hhmm(&t).is_some()
    {
        return t.trim().to_string();
    }
    let int = |n: &str| model.get(n).and_then(|v| v.trim().parse::<u8>().ok());
    match (int("MOD_CLOCK_HOUR"), int("MOD_CLOCK_MINUTE")) {
        (Some(h), Some(m)) if h < 24 && m < 60 => format!("{h:02}:{m:02}"),
        _ => "--:--".into(),
    }
}

/// One hour later or earlier, on the hour.
fn time_next(model: &dyn MenuModel, dir: i32) -> Option<(String, String)> {
    let shown = time_value(model);
    let hour = crate::modmenu::model::parse_hhmm(&shown).map_or(12, |(h, _)| i32::from(h));
    let next = (hour + dir).rem_euclid(24);
    Some((next.to_string(), format!("Time set to {next:02}:00")))
}

/// A weather type's name as a player reads it.
pub fn weather_name(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || !raw.chars().all(|c| c.is_ascii_uppercase() || c == '_') {
        return None;
    }
    let known = [
        ("EXTRASUNNY", "Extra sunny"),
        ("XMAS", "Christmas"),
        ("HEATWAVE", "Heat wave"),
    ];
    if let Some((_, nice)) = known.iter().find(|(k, _)| *k == raw) {
        return Some((*nice).to_string());
    }
    let lower = raw.replace('_', " ").to_ascii_lowercase();
    let mut c = lower.chars();
    Some(
        c.next()
            .map(|f| f.to_uppercase().chain(c).collect())
            .unwrap_or_default(),
    )
}

/// The weather the game shows now (the type it is moving to), or `-` while it reads.
fn weather_value(model: &dyn MenuModel) -> String {
    model
        .get("MOD_WEATHER_NOW")
        .and_then(|w| weather_name(&w))
        .unwrap_or_else(|| "-".into())
}

/// The weather types to step through, in the trainer's order.
fn weathers() -> &'static [&'static str] {
    let all = crate::modmenu::weather::CHOICES;
    all.strip_prefix(&["next"]).unwrap_or(all)
}

fn weather_next(model: &dyn MenuModel, dir: i32) -> Option<(String, String)> {
    let list = weathers();
    let now = model.get("MOD_WEATHER_NOW").unwrap_or_default();
    let n = list.len() as i32;
    let at = list
        .iter()
        .position(|w| *w == now.trim())
        .map_or(if dir > 0 { -1 } else { 0 }, |i| i as i32);
    let next = list[(at + dir).rem_euclid(n) as usize];
    Some((
        next.to_string(),
        format!("Weather: {}", weather_name(next).unwrap_or_default()),
    ))
}

/// `x y z` as `x, y, z`; `-` while it reads.
pub fn position_value(model: &dyn MenuModel) -> String {
    let raw = model.get("MOD_PLAYER_COORDS").unwrap_or_default();
    let parts: Vec<&str> = raw.split_whitespace().collect();
    if parts.len() == 3 && parts.iter().all(|p| p.parse::<f32>().is_ok()) {
        parts.join(", ")
    } else {
        "-".into()
    }
}

fn int_of(model: &dyn MenuModel, name: &str) -> Option<i32> {
    model.get(name).and_then(|v| v.trim().parse::<i32>().ok())
}

/// The wanted level: read, else the last one set, else 0.
fn wanted_value(model: &dyn MenuModel) -> String {
    let level = int_of(model, "MOD_WANTED_NOW")
        .or_else(|| int_of(model, "MOD_WANTED_LEVEL"))
        .unwrap_or(0);
    level.clamp(0, 5).to_string()
}

fn wanted_next(model: &dyn MenuModel, dir: i32) -> Option<(String, String)> {
    let now: i32 = wanted_value(model).parse().unwrap_or(0);
    let next = now + dir;
    (0..=5)
        .contains(&next)
        .then(|| (next.to_string(), format!("Wanted level {next}")))
}

/// Whether the direct Player rows run (`VICTORY_TRAINER_DIRECT`); the finder-based ones hide.
fn no_direct(model: &dyn MenuModel) -> bool {
    !ready(model, "MOD_DIRECT_GOD")
}

/// The picked loadout by word, as the row shows it.
fn weapon_value(model: &dyn MenuModel) -> String {
    let w = model.get("MOD_DIRECT_WEAPON").unwrap_or_default();
    let mut c = w.chars();
    c.next().map_or(w.clone(), |f| f.to_uppercase().chain(c).collect())
}

/// The next loadout word, no wrap.
fn weapon_next(model: &dyn MenuModel, dir: i32) -> Option<(String, String)> {
    let all: Vec<&str> = crate::modmenu::direct::weapon_words().collect();
    let now = model.get("MOD_DIRECT_WEAPON").unwrap_or_default();
    let at = all.iter().position(|w| *w == now).unwrap_or(0) as i32;
    let next = all.get(usize::try_from(at + dir).ok()?)?;
    Some((next.to_string(), format!("Weapon: {next}")))
}

/// The picked ped, `Default` before one is picked (Spawn ped's default model).
fn ped_value(model: &dyn MenuModel) -> String {
    let raw = model.get("MOD_PED_MODEL").unwrap_or_default();
    let plain = super::trainer_view::plain_value("MOD_PED_MODEL", &raw);
    if plain.contains("press to pick") || plain.contains("Reading") {
        "Default".into()
    } else {
        plain
    }
}

fn direct_wanted(model: &dyn MenuModel) -> String {
    int_of(model, "MOD_DIRECT_WANTED").unwrap_or(0).clamp(0, 5).to_string()
}

fn direct_wanted_next(model: &dyn MenuModel, dir: i32) -> Option<(String, String)> {
    let next = int_of(model, "MOD_DIRECT_WANTED").unwrap_or(0) + dir;
    (0..=5)
        .contains(&next)
        .then(|| (next.to_string(), format!("Wanted level {next}")))
}

/// The picked vehicle by name, `Any` before one is picked.
fn vehicle_value(model: &dyn MenuModel) -> String {
    let raw = model.get("MOD_VEHICLE_MODEL").unwrap_or_default();
    let plain = super::trainer_view::plain_value("MOD_VEHICLE_MODEL", &raw);
    if plain.contains("press to pick") || plain.contains("Reading") {
        "Any".into()
    } else {
        plain
    }
}

fn vehicle_next(_: &dyn MenuModel, dir: i32) -> Option<(String, String)> {
    let v = if dir < 0 { "prev" } else { "next" };
    Some((v.into(), String::new()))
}

fn spot(model: &dyn MenuModel, n: usize) -> Option<String> {
    let name = ["MOD_TP_SAVE_1", "MOD_TP_SAVE_2", "MOD_TP_SAVE_3"][n - 1];
    let raw = model.get(name).unwrap_or_default();
    (!raw.trim().is_empty() && raw.trim() != "empty").then_some(raw)
}

fn spot_state(model: &dyn MenuModel, n: usize) -> String {
    if spot(model, n).is_some() {
        "Saved".into()
    } else {
        "Empty".into()
    }
}

macro_rules! spot_fns {
    ($($n:literal: $state:ident $saved:ident),*) => {$(
        fn $state(model: &dyn MenuModel) -> String {
            spot_state(model, $n)
        }
        fn $saved(model: &dyn MenuModel) -> bool {
            spot(model, $n).is_some()
        }
    )*};
}
spot_fns!(1: spot_1 saved_1, 2: spot_2 saved_2, 3: spot_3 saved_3);

const TP: &[&str] = &["MOD_TP_NATIVE"];

/// The picked place's name as the tab shows it.
fn place_value(model: &dyn MenuModel) -> String {
    let name = model.get("MOD_TP_PLACE").unwrap_or_default();
    crate::modmenu::places::find(&name).map_or(name, |p| p.label.to_string())
}

/// The next place with coordinates, `dir` steps from the picked one (no wrap).
fn place_next(model: &dyn MenuModel, dir: i32) -> Option<(String, String)> {
    let all: Vec<_> = crate::modmenu::places::with_coords().collect();
    let now = model.get("MOD_TP_PLACE").unwrap_or_default();
    let at = all.iter().position(|p| p.name == now).unwrap_or(0) as i32;
    let next = all.get(usize::try_from(at + dir).ok()?)?;
    Some((next.name.to_string(), format!("Place: {}", next.label)))
}

fn last_jump(model: &dyn MenuModel) -> String {
    model.get("MOD_TP_JUMP").unwrap_or_default()
}

/// Every row, in order per tab. Rows whose trainer rows are not set up stay hidden.
pub const ENTRIES: &[Entry] = &[
    Entry {
        help: Some("Keeps you from being hurt."),
        ..entry(
            PLAYER,
            "God mode",
            |m| on_off(m, "MOD_DIRECT_GOD"),
            Do::Toggle("MOD_DIRECT_GOD"),
            &["MOD_DIRECT_GOD"],
        )
    },
    entry(
        PLAYER,
        "Refill health",
        none,
        Do::Press {
            set: "MOD_DIRECT_HEAL",
            value: "refill",
            toast: "Health refilled",
        },
        &["MOD_DIRECT_HEAL"],
    ),
    entry(
        PLAYER,
        "Wanted level",
        direct_wanted,
        Do::Step {
            set: "MOD_DIRECT_WANTED",
            next: direct_wanted_next,
        },
        &["MOD_DIRECT_WANTED"],
    ),
    entry(
        PLAYER,
        "Clear wanted level",
        none,
        Do::Press {
            set: "MOD_DIRECT_WANTED",
            value: "0",
            toast: "Wanted level cleared",
        },
        &["MOD_DIRECT_WANTED"],
    ),
    Entry {
        help: Some("The police never come after you while this is on."),
        ..entry(
            PLAYER,
            "Never wanted",
            |m| on_off(m, "MOD_DIRECT_NEVER"),
            Do::Toggle("MOD_DIRECT_NEVER"),
            &["MOD_DIRECT_NEVER"],
        )
    },
    Entry {
        help: Some("Left and right pick the weapon; Give weapon below gives it."),
        ..entry(
            PLAYER,
            "Weapon",
            weapon_value,
            Do::Step {
                set: "MOD_DIRECT_WEAPON",
                next: weapon_next,
            },
            &["MOD_DIRECT_WEAPON"],
        )
    },
    entry(
        PLAYER,
        "Give weapon",
        weapon_value,
        Do::Press {
            set: "MOD_DIRECT_GIVE",
            value: "give",
            toast: "Weapon given",
        },
        &["MOD_DIRECT_GIVE"],
    ),
    entry(
        PLAYER,
        "Refill ammo",
        none,
        Do::Press {
            set: "MOD_DIRECT_AMMO",
            value: "refill",
            toast: "Ammo refilled",
        },
        &["MOD_DIRECT_AMMO"],
    ),
    Entry {
        help: Some("Your weapons never run out or reload while this is on."),
        ..entry(
            PLAYER,
            "Infinite ammo",
            |m| on_off(m, "MOD_DIRECT_INFINITE"),
            Do::Toggle("MOD_DIRECT_INFINITE"),
            &["MOD_DIRECT_INFINITE"],
        )
    },
    entry(
        PLAYER,
        "Fast run",
        |m| on_off(m, "MOD_DIRECT_FAST"),
        Do::Toggle("MOD_DIRECT_FAST"),
        &["MOD_DIRECT_FAST"],
    ),
    Entry {
        help: Some("Keeps you from being hurt."),
        when: Some(no_direct),
        ..entry(
            PLAYER,
            "God mode",
            |m| on_off(m, "MOD_GOD_MODE"),
            Do::Toggle("MOD_GOD_MODE"),
            &["MOD_HEALTH_REFILL"],
        )
    },
    Entry {
        when: Some(no_direct),
        ..entry(
            PLAYER,
            "Refill health",
            none,
            Do::Press {
                set: "MOD_HEALTH_REFILL",
                value: "refill",
                toast: "Health refilled",
            },
            &["MOD_HEALTH_REFILL"],
        )
    },
    entry(
        PLAYER,
        "Refill armour",
        none,
        Do::Press {
            set: "MOD_ARMOUR_REFILL",
            value: "refill",
            toast: "Armour refilled",
        },
        &["MOD_ARMOUR_REFILL"],
    ),
    Entry {
        when: Some(no_direct),
        ..entry(
            PLAYER,
            "Wanted level",
            wanted_value,
            Do::Step {
                set: "MOD_WANTED_LEVEL",
                next: wanted_next,
            },
            &["MOD_WANTED_LEVEL"],
        )
    },
    Entry {
        when: Some(no_direct),
        ..entry(
            PLAYER,
            "Clear wanted level",
            none,
            Do::Press {
                set: "MOD_WANTED_CLEAR",
                value: "clear",
                toast: "Wanted level cleared",
            },
            &["MOD_WANTED_CLEAR"],
        )
    },
    Entry {
        help: Some("The police never come after you while this is on."),
        when: Some(no_direct),
        ..entry(
            PLAYER,
            "Never wanted",
            |m| on_off(m, "MOD_NEVER_WANTED"),
            Do::Toggle("MOD_NEVER_WANTED"),
            &["MOD_WANTED_CLEAR"],
        )
    },
    Entry {
        setup: Some("Needs Find weapon (Advanced)"),
        when: Some(no_direct),
        ..entry(
            PLAYER,
            "Give all weapons",
            none,
            Do::Press {
                set: "MOD_WEAPON_GIVE",
                value: "all",
                toast: "Weapons given",
            },
            &["MOD_WEAPON_GIVE"],
        )
    },
    Entry {
        help: Some("Missions may set their own time; Freeze time keeps it."),
        ..entry(
            WORLD,
            "Time",
            time_value,
            Do::Step {
                set: "MOD_CLOCK_SET_HOUR",
                next: time_next,
            },
            &[],
        )
    },
    entry(
        WORLD,
        "Freeze time",
        |m| on_off(m, "MOD_CLOCK_FREEZE"),
        Do::Toggle("MOD_CLOCK_FREEZE"),
        &[],
    ),
    entry(
        WORLD,
        "Weather",
        weather_value,
        Do::Step {
            set: "MOD_WEATHER",
            next: weather_next,
        },
        &["MOD_WEATHER"],
    ),
    entry(
        WORLD,
        "Next weather",
        none,
        Do::Press {
            set: "MOD_DIRECT_WEATHER",
            value: "next",
            toast: "Weather changing",
        },
        &["MOD_DIRECT_WEATHER"],
    ),
    Entry {
        help: Some("Left and right pick who Spawn ped puts next to you."),
        ..entry(
            WORLD,
            "Ped",
            ped_value,
            Do::Step {
                set: "MOD_PED_MODEL",
                next: vehicle_next,
            },
            &["MOD_PED_SPAWN"],
        )
    },
    Entry {
        help: Some("Puts a person a few metres from you."),
        setup: Some("Needs Find ped (Advanced)"),
        ..entry(
            WORLD,
            "Spawn ped",
            none,
            Do::Press {
                set: "MOD_PED_SPAWN",
                value: "spawn",
                toast: "Ped spawned",
            },
            &["MOD_PED_SPAWN"],
        )
    },
    Entry {
        help: Some("Set a marker on the map first; you land on the ground there."),
        ..entry(
            TELEPORT,
            "To map marker",
            none,
            Do::Press {
                set: "MOD_TP_WAYPOINT",
                value: "go",
                toast: "Going to the map marker",
            },
            &["MOD_TP_WAYPOINT", "MOD_TP_NATIVE"],
        )
    },
    entry(
        TELEPORT,
        "Place",
        place_value,
        Do::Step {
            set: "MOD_TP_PLACE",
            next: place_next,
        },
        &["MOD_TP_PLACE", "MOD_TP_NATIVE"],
    ),
    entry(
        TELEPORT,
        "Go to place",
        place_value,
        Do::Press {
            set: "MOD_TP_PLACE_GO",
            value: "go",
            toast: "Going there",
        },
        &["MOD_TP_PLACE_GO", "MOD_TP_NATIVE"],
    ),
    Entry {
        help: Some("Puts you in the last vehicle you used, or beside it."),
        ..entry(
            TELEPORT,
            "Into last vehicle",
            none,
            Do::Press {
                set: "MOD_TP_VEHICLE",
                value: "go",
                toast: "Going to your last vehicle",
            },
            &["MOD_TP_VEHICLE", "MOD_TP_NATIVE"],
        )
    },
    entry(
        TELEPORT,
        "Save spot 1",
        spot_1,
        Do::Press {
            set: "MOD_TP_SAVE_1",
            value: "save",
            toast: "Spot 1 saved",
        },
        &[],
    ),
    entry(
        TELEPORT,
        "Save spot 2",
        spot_2,
        Do::Press {
            set: "MOD_TP_SAVE_2",
            value: "save",
            toast: "Spot 2 saved",
        },
        &[],
    ),
    entry(
        TELEPORT,
        "Save spot 3",
        spot_3,
        Do::Press {
            set: "MOD_TP_SAVE_3",
            value: "save",
            toast: "Spot 3 saved",
        },
        &[],
    ),
    Entry {
        when: Some(saved_1),
        ..entry(
            TELEPORT,
            "Go to spot 1",
            none,
            Do::Press {
                set: "MOD_TP_GOTO_1",
                value: "go",
                toast: "Moved to spot 1",
            },
            TP,
        )
    },
    Entry {
        when: Some(saved_2),
        ..entry(
            TELEPORT,
            "Go to spot 2",
            none,
            Do::Press {
                set: "MOD_TP_GOTO_2",
                value: "go",
                toast: "Moved to spot 2",
            },
            TP,
        )
    },
    Entry {
        when: Some(saved_3),
        ..entry(
            TELEPORT,
            "Go to spot 3",
            none,
            Do::Press {
                set: "MOD_TP_GOTO_3",
                value: "go",
                toast: "Moved to spot 3",
            },
            TP,
        )
    },
    entry(
        VEHICLES,
        "Vehicle",
        vehicle_value,
        Do::Step {
            set: "MOD_VEHICLE_MODEL",
            next: vehicle_next,
        },
        &["MOD_VEHICLE_SPAWN"],
    ),
    entry(TELEPORT, "Position", position_value, Do::Show, &[]),
    entry(TELEPORT, "Last jump", last_jump, Do::Show, &["MOD_TP_JUMP"]),
    Entry {
        help: Some("Puts the vehicle a few metres in front of you."),
        setup: Some("Needs Find vehicle (Advanced)"),
        ..entry(
            VEHICLES,
            "Spawn vehicle",
            none,
            Do::Press {
                set: "MOD_VEHICLE_SPAWN",
                value: "spawn",
                toast: "Vehicle spawned",
            },
            &["MOD_VEHICLE_SPAWN"],
        )
    },
    Entry {
        help: Some("Puts you in the last vehicle spawned."),
        setup: Some("Needs Find seat (Advanced)"),
        ..entry(
            VEHICLES,
            "Get in vehicle",
            none,
            Do::Press {
                set: "MOD_SEAT",
                value: "seat",
                toast: "In the vehicle",
            },
            &["MOD_VEHICLE_SPAWN", "@seat"],
        )
    },
    Entry {
        help: Some("Fixes the vehicle you are in, else the last one spawned."),
        ..entry(
            VEHICLES,
            "Repair vehicle",
            none,
            Do::Press {
                set: "MOD_DIRECT_REPAIR",
                value: "repair",
                toast: "Vehicle repaired",
            },
            &["MOD_DIRECT_REPAIR"],
        )
    },
    Entry {
        help: Some("Set up, status and every trainer option. Esc comes back here."),
        ..entry(
            ADVANCED,
            "Open the full trainer",
            none,
            Do::OpenAdvanced,
            &[],
        )
    },
];

/// Whether trainer row `name` is set up.
fn ready(model: &dyn MenuModel, name: &str) -> bool {
    if name == "@seat" {
        return seat_ready();
    }
    model.get(name).is_some_and(|v| {
        let v = v.to_ascii_lowercase();
        !v.contains("not found") && !v.contains("not in this build")
    })
}

#[cfg(not(test))]
fn seat_ready() -> bool {
    crate::modmenu::ped::seat_found().is_some()
}

#[cfg(test)]
pub(crate) static SEAT_READY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
fn seat_ready() -> bool {
    SEAT_READY.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether `e`'s trainer rows are set up.
pub fn set_up(model: &dyn MenuModel, e: &Entry) -> bool {
    e.needs.iter().all(|n| ready(model, n))
}

/// Whether `e` shows now: set up, or saying what to set up first.
pub fn shows(model: &dyn MenuModel, e: &Entry) -> bool {
    (e.setup.is_some() || set_up(model, e)) && e.when.is_none_or(|w| w(model))
}

/// The rows of tab `tab` that show now.
pub fn rows(model: &dyn MenuModel, tab: u8) -> Vec<&'static Entry> {
    ENTRIES
        .iter()
        .filter(|e| e.tab == tab && shows(model, e))
        .collect()
}

/// The tabs with a row to show, and Advanced.
pub fn tabs(model: &dyn MenuModel) -> Vec<Tab> {
    (0..TITLES.len() as u8)
        .filter(|&t| t == ADVANCED || !rows(model, t).is_empty())
        .map(Tab::Trainer)
        .collect()
}

/// `e` as a compact line.
pub fn line(model: &dyn MenuModel, e: &Entry) -> Line {
    if let Some(setup) = e.setup.filter(|_| !set_up(model, e)) {
        return Line {
            label: e.label.to_string(),
            value: setup.to_string(),
            control: Control::Info,
            left: false,
            right: false,
            restart: false,
        };
    }
    let value = (e.value)(model);
    let (control, left, right) = match e.act {
        Do::Step { next, .. } => (
            Control::Step,
            next(model, -1).is_some(),
            next(model, 1).is_some(),
        ),
        Do::Toggle(_) => (Control::Step, value == "On", value != "On"),
        Do::Press { .. } | Do::OpenAdvanced => (Control::Press, false, false),
        Do::Show => (Control::Info, false, false),
    };
    Line {
        label: e.label.to_string(),
        value,
        control,
        left,
        right,
        restart: false,
    }
}

/// The current tab's lines.
pub fn lines(model: &dyn MenuModel, tab: Tab) -> Vec<Line> {
    let Tab::Trainer(t) = tab else {
        return Vec::new();
    };
    rows(model, t).into_iter().map(|e| line(model, e)).collect()
}

/// Does `e` once in direction `dir` (Enter is right; a toggle flips); the toast to show.
pub(super) fn run(model: &mut dyn MenuModel, e: &Entry, dir: i32, enter: bool) -> Option<String> {
    if !set_up(model, e) {
        return None;
    }
    let failed = || "That did not work right now".to_string();
    match e.act {
        Do::Step { set, next } => {
            let (value, toast) = next(model, dir)?;
            Some(match model.set(set, &value) {
                Ok(_) => toast,
                Err(_) => failed(),
            })
        }
        Do::Toggle(name) => {
            let on = on_off(model, name) == "On";
            let want = if enter { !on } else { dir > 0 };
            if want == on {
                return None;
            }
            Some(match model.set(name, if want { "on" } else { "off" }) {
                Ok(_) => format!("{} {}", e.label, if want { "on" } else { "off" }),
                Err(_) => failed(),
            })
        }
        Do::Press { set, value, toast } if enter => Some(match model.set(set, value) {
            Ok(_) => toast.to_string(),
            Err(_) => failed(),
        }),
        _ => None,
    }
}

fn first_tab(menu: &mut Menu, model: &dyn MenuModel, tab: Tab) {
    menu.tab = tab;
    menu.selected = lines(model, tab)
        .iter()
        .position(Line::selectable)
        .unwrap_or(0);
    menu.scroll = 0;
}

/// One action in the trainer's player view; whether anything drawn changed.
pub fn act(menu: &mut Menu, model: &mut dyn MenuModel, action: Action) -> bool {
    let tabs = tabs(model);
    if !tabs.contains(&menu.tab) {
        first_tab(menu, model, tabs[0]);
    }
    let lines = lines(model, menu.tab);
    let shown = rows(
        model,
        match menu.tab {
            Tab::Trainer(t) => t,
            _ => 0,
        },
    );
    let at = tabs.iter().position(|&t| t == menu.tab).unwrap_or(0);
    match action {
        Action::Toggle | Action::Close => menu.open = false,
        Action::Up => match (0..menu.selected.min(lines.len()))
            .rev()
            .find(|&r| lines[r].selectable())
        {
            Some(r) => menu.selected = r,
            None => return false,
        },
        Action::Down => match (menu.selected + 1..lines.len()).find(|&r| lines[r].selectable()) {
            Some(r) => menu.selected = r,
            None => return false,
        },
        Action::NextTab => first_tab(menu, model, tabs[(at + 1) % tabs.len()]),
        Action::PrevTab => first_tab(menu, model, tabs[(at + tabs.len() - 1) % tabs.len()]),
        Action::SelectTab(t) if t != menu.tab && tabs.contains(&t) => first_tab(menu, model, t),
        Action::SelectRow(r)
            if r != menu.selected && lines.get(r).is_some_and(Line::selectable) =>
        {
            menu.selected = r
        }
        Action::Left | Action::Right | Action::Activate => {
            let Some(&e) = shown.get(menu.selected) else {
                return false;
            };
            if matches!(e.act, Do::OpenAdvanced) {
                if action != Action::Activate {
                    return false;
                }
                menu.advanced = true;
                menu.status = None;
                let first = super::state::tabs(model, menu.expert)
                    .first()
                    .copied()
                    .unwrap_or(Tab::DISPLAY);
                menu.select_tab(model, first);
                return true;
            }
            let dir = if action == Action::Left { -1 } else { 1 };
            let Some(toast) = run(model, e, dir, action == Action::Activate) else {
                return false;
            };
            menu.status = (!toast.is_empty()).then_some(toast);
            // A row that came or went (Go to spot after a save) keeps the selection on this one.
            if let Some(r) = rows(model, e.tab).iter().position(|x| std::ptr::eq(*x, e)) {
                menu.selected = r;
            }
        }
        _ => return false,
    }
    true
}

/// The footer's help line for the selected row.
pub fn help(model: &dyn MenuModel, menu: &Menu) -> Option<&'static str> {
    let Tab::Trainer(t) = menu.tab else {
        return None;
    };
    rows(model, t).get(menu.selected).and_then(|e| e.help)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::compact::debug_word;
    use super::super::model::{Applied, Apply, Info, SetError};
    use super::*;
    use std::collections::HashMap;

    /// The trainer with every row set up (or none): values as the trainer prints them.
    pub(crate) struct Fake {
        pub values: HashMap<&'static str, String>,
        pub sets: Vec<(String, String)>,
    }

    impl Fake {
        pub(crate) fn new(found: bool) -> Fake {
            let mut values = HashMap::new();
            let not_found = "not found yet: run Find stats".to_string();
            let ok = |v: &str| v.to_string();
            for (k, v) in [
                ("MOD_CLOCK_TIME", ok("07:32")),
                ("MOD_CLOCK_HOUR", ok("7")),
                ("MOD_CLOCK_MINUTE", ok("32")),
                ("MOD_CLOCK_FREEZE", ok("off")),
                ("MOD_PLAYER_COORDS", ok("-2350.7 -5527.5 7.0")),
                ("MOD_PLAYER_PED", ok("000200036b0b861487e784be9df5e14d")),
                ("MOD_TP_SAVE_1", ok("-2350.7 -5527.5 7.0")),
                ("MOD_TP_SAVE_2", ok("empty")),
                ("MOD_TP_SAVE_3", ok("empty")),
                ("MOD_GOD_MODE", ok("off")),
                ("MOD_NEVER_WANTED", ok("off")),
            ] {
                values.insert(k, v);
            }
            for (k, v) in [
                ("MOD_HEALTH_REFILL", "refill via 0x00000000deadbeef"),
                ("MOD_ARMOUR_REFILL", "armour 100 via 0x00000000deadbeef"),
                ("MOD_WANTED_CLEAR", "level 0 via 0x00000000deadbeef"),
                ("MOD_WANTED_LEVEL", "0-5 via 0x00000000deadbeef"),
                ("MOD_WANTED_NOW", "2"),
                ("MOD_WEAPON_GIVE", "name, 0x hash or all"),
                ("MOD_WEATHER", "via 0x00000000deadbeef"),
                ("MOD_WEATHER_NOW", "EXTRASUNNY"),
                ("MOD_TP_NATIVE", "0x00000000deadbeef (4 slots)"),
                ("MOD_VEHICLE_SPAWN", "adder via 0x00000000deadbeef"),
                ("MOD_VEHICLE_MODEL", "adder (3/340)"),
            ] {
                values.insert(
                    k,
                    if found {
                        v.to_string()
                    } else {
                        not_found.clone()
                    },
                );
            }
            Fake {
                values,
                sets: Vec::new(),
            }
        }
    }

    impl MenuModel for Fake {
        fn infos(&self) -> &[Info] {
            &[]
        }
        fn get(&self, name: &str) -> Option<String> {
            self.values.get(name).cloned()
        }
        fn launched(&self, name: &str) -> Option<String> {
            self.get(name)
        }
        fn apply_of(&self, _: &str) -> Apply {
            Apply::Live
        }
        fn set(&mut self, name: &str, value: &str) -> Result<Applied, SetError> {
            self.sets.push((name.to_string(), value.to_string()));
            if let Some(k) = ["MOD_GOD_MODE", "MOD_NEVER_WANTED", "MOD_CLOCK_FREEZE"]
                .into_iter()
                .find(|k| *k == name)
            {
                self.values.insert(k, value.to_string());
            }
            if name == "MOD_TP_SAVE_2" {
                self.values.insert("MOD_TP_SAVE_2", "1.0 2.0 3.0".into());
            }
            Ok(Applied::Now)
        }
        fn pending_restart(&self) -> Vec<&'static str> {
            Vec::new()
        }
        fn save(&mut self) -> std::io::Result<()> {
            Ok(())
        }
        fn title(&self) -> &'static str {
            "Trainer"
        }
        fn quick(&self) -> bool {
            true
        }
    }

    /// No player row shows a handle, a pointer, "(unverified)", "not found" or a cut-off value,
    /// set up or not; a row that is not set up is hidden, or says what to run first (spawns,
    /// weapons, seat) and does nothing.
    #[test]
    fn player_rows_hold_no_debug_text() {
        for found in [true, false] {
            let m = Fake::new(found);
            for t in 0..TITLES.len() as u8 {
                for e in rows(&m, t) {
                    let l = line(&m, e);
                    for text in [l.label.as_str(), l.value.as_str(), e.help.unwrap_or("")] {
                        assert_eq!(debug_word(text), None, "{text:?} (found {found})");
                    }
                    assert!(l.label.len() <= 24, "{}", l.label);
                }
            }
            let tabs = tabs(&m);
            if found {
                assert_eq!(tabs, (0..5).map(Tab::Trainer).collect::<Vec<_>>());
            } else {
                assert_eq!(
                    tabs,
                    (0..5).map(Tab::Trainer).collect::<Vec<_>>(),
                    "nothing set up: Player and Vehicles say what to set up"
                );
                let player: Vec<&str> = rows(&m, PLAYER).iter().map(|e| e.label).collect();
                assert_eq!(player, ["Give all weapons"]);
                let vehicles: Vec<(&str, String)> =
                    rows(&m, VEHICLES).iter().map(|e| (e.label, line(&m, e).value)).collect();
                assert_eq!(
                    vehicles,
                    [
                        ("Spawn vehicle", "Needs Find vehicle (Advanced)".to_string()),
                        ("Get in vehicle", "Needs Find seat (Advanced)".to_string())
                    ]
                );
                let mut m2 = Fake::new(false);
                let spawn = rows(&m, VEHICLES)[0];
                assert_eq!(line(&m, spawn).control, Control::Info);
                assert_eq!(run(&mut m2, spawn, 1, true), None, "not set up: does nothing");
                assert!(m2.sets.is_empty());
                let world: Vec<&str> = rows(&m, WORLD).iter().map(|e| e.label).collect();
                assert_eq!(
                    world,
                    ["Time", "Freeze time", "Spawn ped"],
                    "no Weather row before its setter is found"
                );
                let tp: Vec<&str> = rows(&m, TELEPORT).iter().map(|e| e.label).collect();
                assert_eq!(
                    tp,
                    ["Save spot 1", "Save spot 2", "Save spot 3", "Position"]
                );
            }
        }
    }

    /// With the jump rows set up the Teleport tab offers the map marker, the places (stepping
    /// through those with coordinates, no wrap) and the last vehicle, and each press asks once.
    #[test]
    fn teleport_tab_offers_marker_places_and_vehicle() {
        let mut m = Fake::new(true);
        for (k, v) in [
            ("MOD_TP_JUMP", "At Diner"),
            ("MOD_TP_WAYPOINT", "go"),
            ("MOD_TP_PLACE", "house"),
            ("MOD_TP_PLACE_GO", "House"),
            ("MOD_TP_VEHICLE", "go"),
        ] {
            m.values.insert(k, v.to_string());
        }
        let tp: Vec<(String, String)> = lines(&m, Tab::Trainer(TELEPORT))
            .into_iter()
            .map(|l| (l.label, l.value))
            .collect();
        assert_eq!(
            tp[..4],
            [
                ("To map marker".into(), String::new()),
                ("Place".into(), "House".into()),
                ("Go to place".into(), "House".into()),
                ("Into last vehicle".into(), String::new()),
            ]
        );
        assert_eq!(
            tp[tp.len() - 2..],
            [
                ("Position".into(), "-2350.7, -5527.5, 7.0".into()),
                ("Last jump".into(), "At Diner".into()),
            ],
            "the readouts last"
        );
        for e in rows(&m, TELEPORT) {
            let l = line(&m, e);
            assert_eq!(debug_word(&l.value), None, "{}", l.value);
        }
        let place = ENTRIES.iter().find(|e| e.label == "Place").unwrap();
        assert!(!line(&m, place).left, "the first place");
        assert_eq!(run(&mut m, place, 1, false).as_deref(), Some("Place: Canal dock"));
        assert_eq!(m.sets.last().unwrap(), &("MOD_TP_PLACE".into(), "dock".into()));
        let marker = ENTRIES.iter().find(|e| e.label == "To map marker").unwrap();
        assert_eq!(run(&mut m, marker, 1, false), None, "arrows do not fire");
        assert_eq!(
            run(&mut m, marker, 1, true).as_deref(),
            Some("Going to the map marker")
        );
        assert_eq!(m.sets.last().unwrap(), &("MOD_TP_WAYPOINT".into(), "go".into()));
        m.values.insert("MOD_TP_WAYPOINT", "not found: switch off".into());
        assert!(
            !lines(&m, Tab::Trainer(TELEPORT)).iter().any(|l| l.label == "To map marker"),
            "hidden while the switch is off"
        );
    }

    /// With the direct calls up, the Player tab shows their rows once each (the finder rows hide)
    /// and each writes its own row; off, the finder rows are back.
    #[test]
    fn player_tab_uses_the_direct_rows_when_they_run() {
        let mut m = Fake::new(true);
        for (k, v) in [
            ("MOD_DIRECT_GOD", "off"),
            ("MOD_DIRECT_HEAL", "refill"),
            ("MOD_DIRECT_WANTED", "0"),
            ("MOD_DIRECT_NEVER", "off"),
            ("MOD_DIRECT_WEAPON", "pistol"),
            ("MOD_DIRECT_GIVE", "give"),
            ("MOD_DIRECT_AMMO", "refill"),
            ("MOD_DIRECT_INFINITE", "off"),
            ("MOD_DIRECT_FAST", "not found: VICTORY_TRAINER_EXTRAS is off"),
        ] {
            m.values.insert(k, v.to_string());
        }
        let labels: Vec<String> = lines(&m, Tab::Trainer(PLAYER))
            .into_iter()
            .map(|l| l.label)
            .collect();
        assert!(!labels.contains(&"Fast run".to_string()), "extras off: hidden");
        assert!(!labels.contains(&"Give all weapons".to_string()), "the finder row hides");
        for l in [
            "God mode",
            "Refill health",
            "Wanted level",
            "Clear wanted level",
            "Never wanted",
            "Weapon",
            "Give weapon",
            "Refill ammo",
            "Infinite ammo",
        ] {
            assert_eq!(labels.iter().filter(|x| *x == l).count(), 1, "{l} once in {labels:?}");
        }
        let god = rows(&m, PLAYER).into_iter().find(|e| e.label == "God mode").unwrap();
        assert_eq!(god.needs, ["MOD_DIRECT_GOD"]);
        assert_eq!(run(&mut m, god, 1, true).as_deref(), Some("God mode on"));
        assert_eq!(m.sets.last().unwrap(), &("MOD_DIRECT_GOD".into(), "on".into()));
        let wanted = rows(&m, PLAYER).into_iter().find(|e| e.label == "Wanted level").unwrap();
        assert_eq!(run(&mut m, wanted, 1, false).as_deref(), Some("Wanted level 1"));
        assert_eq!(m.sets.last().unwrap(), &("MOD_DIRECT_WANTED".into(), "1".into()));
        let weapon = rows(&m, PLAYER).into_iter().find(|e| e.label == "Weapon").unwrap();
        assert_eq!(line(&m, weapon).value, "Pistol");
        assert_eq!(run(&mut m, weapon, 1, false).as_deref(), Some("Weapon: revolver"));
        assert_eq!(m.sets.last().unwrap(), &("MOD_DIRECT_WEAPON".into(), "revolver".into()));
        assert_eq!(run(&mut m, weapon, -1, false), None, "no wrap before the first");
        let give = rows(&m, PLAYER).into_iter().find(|e| e.label == "Give weapon").unwrap();
        assert_eq!(run(&mut m, give, 1, true).as_deref(), Some("Weapon given"));
        assert_eq!(m.sets.last().unwrap(), &("MOD_DIRECT_GIVE".into(), "give".into()));
        m.values.insert("MOD_DIRECT_GOD", "not found: VICTORY_TRAINER_DIRECT is off".into());
        let god = rows(&m, PLAYER).into_iter().find(|e| e.label == "God mode").unwrap();
        assert_eq!(god.needs, ["MOD_HEALTH_REFILL"], "the finder row is back");
    }

    /// Readouts sit in their controls: the Time row shows the game time and steps the hour, the
    /// Weather row shows the weather and steps it, the Wanted level shows the stars it sets.
    #[test]
    fn readouts_are_their_controls() {
        let mut m = Fake::new(true);
        let time = ENTRIES.iter().find(|e| e.label == "Time").unwrap();
        assert_eq!(line(&m, time).value, "07:32");
        assert_eq!(
            run(&mut m, time, 1, false).as_deref(),
            Some("Time set to 08:00")
        );
        assert_eq!(
            m.sets.last().unwrap(),
            &("MOD_CLOCK_SET_HOUR".to_string(), "8".to_string())
        );
        run(&mut m, time, -1, false);
        assert_eq!(m.sets.last().unwrap().1, "6");
        let weather = ENTRIES.iter().find(|e| e.label == "Weather").unwrap();
        assert_eq!(line(&m, weather).value, "Extra sunny");
        assert_eq!(
            run(&mut m, weather, 1, false).as_deref(),
            Some("Weather: Clear")
        );
        assert_eq!(
            m.sets.last().unwrap(),
            &("MOD_WEATHER".to_string(), "CLEAR".to_string())
        );
        let wanted = ENTRIES
            .iter()
            .find(|e| e.label == "Wanted level" && e.needs == ["MOD_WANTED_LEVEL"])
            .unwrap();
        assert_eq!(line(&m, wanted).value, "2");
        run(&mut m, wanted, 1, false);
        assert_eq!(
            m.sets.last().unwrap(),
            &("MOD_WANTED_LEVEL".to_string(), "3".to_string())
        );
        let pos = ENTRIES.iter().find(|e| e.label == "Position").unwrap();
        assert_eq!(line(&m, pos).value, "-2350.7, -5527.5, 7.0");
        assert_eq!(pos.tab, TELEPORT, "position lives on Teleport only");
        assert_eq!(weather_name("0x1a2b3c4d"), None);
        assert_eq!(weather_name("CLEARING").as_deref(), Some("Clearing"));
    }

    /// Actions are rows you press: Enter runs them once and a toast says so; toggles flip; the
    /// Go to spot row appears once its spot is saved.
    #[test]
    fn actions_press_and_toast() {
        let mut m = Fake::new(true);
        let mut menu = Menu {
            open: true,
            quick: true,
            tab: Tab::Trainer(PLAYER),
            ..Menu::default()
        };
        menu.selected = 1;
        assert!(act(&mut menu, &mut m, Action::Activate));
        assert_eq!(menu.status.as_deref(), Some("Health refilled"));
        assert_eq!(
            m.sets.last().unwrap(),
            &("MOD_HEALTH_REFILL".to_string(), "refill".to_string())
        );
        assert!(
            !act(&mut menu, &mut m, Action::Right),
            "arrows do not fire an action"
        );
        menu.selected = 0;
        assert!(act(&mut menu, &mut m, Action::Activate));
        assert_eq!(
            (menu.status.as_deref(), m.get("MOD_GOD_MODE").as_deref()),
            (Some("God mode on"), Some("on"))
        );
        assert!(!act(&mut menu, &mut m, Action::Right), "already on");
        assert!(act(&mut menu, &mut m, Action::Left));
        assert_eq!(m.get("MOD_GOD_MODE").as_deref(), Some("off"));
        act(&mut menu, &mut m, Action::SelectTab(Tab::Trainer(TELEPORT)));
        let labels = |m: &Fake| {
            lines(m, Tab::Trainer(TELEPORT))
                .into_iter()
                .map(|l| l.label)
                .collect::<Vec<_>>()
        };
        assert!(
            labels(&m).contains(&"Go to spot 1".to_string())
                && !labels(&m).contains(&"Go to spot 2".to_string())
        );
        assert_eq!(menu.selected, 0, "the actions come first; Position is last");
        act(&mut menu, &mut m, Action::Down);
        act(&mut menu, &mut m, Action::Activate);
        assert_eq!(menu.status.as_deref(), Some("Spot 2 saved"));
        assert!(labels(&m).contains(&"Go to spot 2".to_string()));
        assert_eq!(
            lines(&m, Tab::Trainer(TELEPORT))[menu.selected].label,
            "Save spot 2"
        );
        act(&mut menu, &mut m, Action::SelectTab(Tab::Trainer(ADVANCED)));
        assert!(act(&mut menu, &mut m, Action::Activate));
        assert!(menu.advanced);
    }
}
