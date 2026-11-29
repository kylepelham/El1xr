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
const PLAYER: u8 = 0;
const WORLD: u8 = 1;
const TELEPORT: u8 = 2;
const VEHICLES: u8 = 3;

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

/// The frame-rate cap row shows with `VICTORY_TRAINER_FPS_CAP=1`.
fn fps_cap_shown(_: &dyn MenuModel) -> bool {
    crate::modmenu::fps::enabled()
}

/// The cap as a player reads it: `30 fps`, `Unlocked`.
fn fps_cap_value(model: &dyn MenuModel) -> String {
    match model.get(crate::modmenu::fps::ROW).as_deref().map(str::trim) {
        Some("unlocked") => "Unlocked".into(),
        Some(v) if crate::modmenu::fps::parse(v).is_some() => format!("{v} fps"),
        _ => "-".into(),
    }
}

/// The next cap up or down, stopping at the ends.
fn fps_cap_next(model: &dyn MenuModel, dir: i32) -> Option<(String, String)> {
    let list = crate::modmenu::fps::CHOICES;
    let now = model.get(crate::modmenu::fps::ROW).unwrap_or_default();
    let at = list.iter().position(|c| *c == now.trim()).unwrap_or(0) as i32;
    let next = *list.get(usize::try_from(at + dir).ok()?)?;
    let shown = if next == "unlocked" { "unlocked".to_string() } else { format!("{next} fps") };
    Some((next.to_string(), format!("Frame-rate cap: {shown}")))
}

/// Every row, in order per tab. Rows whose trainer rows are not set up stay hidden.
pub const ENTRIES: &[Entry] = &[
    Entry {
        help: Some("Keeps you from being hurt."),
        ..entry(
            PLAYER,
            "God mode",
            |m| on_off(m, "MOD_GOD_MODE"),
            Do::Toggle("MOD_GOD_MODE"),
            &["MOD_HEALTH_REFILL"],
        )
    },
    entry(
        PLAYER,
        "Refill health",
        none,
        Do::Press {
            set: "MOD_HEALTH_REFILL",
            value: "refill",
            toast: "Health refilled",
        },
        &["MOD_HEALTH_REFILL"],
    ),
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
    entry(
        PLAYER,
        "Wanted level",
        wanted_value,
        Do::Step {
            set: "MOD_WANTED_LEVEL",
            next: wanted_next,
        },
        &["MOD_WANTED_LEVEL"],
    ),
    entry(
        PLAYER,
        "Clear wanted level",
        none,
        Do::Press {
            set: "MOD_WANTED_CLEAR",
            value: "clear",
            toast: "Wanted level cleared",
        },
        &["MOD_WANTED_CLEAR"],
    ),
    Entry {
        help: Some("The police never come after you while this is on."),
        ..entry(
            PLAYER,
            "Never wanted",
            |m| on_off(m, "MOD_NEVER_WANTED"),
            Do::Toggle("MOD_NEVER_WANTED"),
            &["MOD_WANTED_CLEAR"],
        )
    },
    entry(
        PLAYER,
        "Give all weapons",
        none,
        Do::Press {
            set: "MOD_WEAPON_GIVE",
            value: "all",
            toast: "Weapons given",
        },
        &["MOD_WEAPON_GIVE"],
    ),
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
    Entry {
        when: Some(fps_cap_shown),
        help: Some("The game's frame rate. Game time keeps real time at every cap."),
        ..entry(
            WORLD,
            "Frame-rate cap",
            fps_cap_value,
            Do::Step {
                set: crate::modmenu::fps::ROW,
                next: fps_cap_next,
            },
            &[],
        )
    },
    Entry {
        when: Some(|_| crate::look::enabled(crate::look::Effect::Flare)),
        help: Some("Glare streaks and ghosts around bright lights."),
        ..entry(
            WORLD,
            "Lens flare",
            |m| on_off(m, crate::look::Effect::Flare.row()),
            Do::Toggle(crate::look::Effect::Flare.row()),
            &[],
        )
    },
    Entry {
        when: Some(|_| crate::look::enabled(crate::look::Effect::Dof)),
        help: Some("Focus blur in cutscenes and when aiming."),
        ..entry(
            WORLD,
            "Depth of field",
            |m| on_off(m, crate::look::Effect::Dof.row()),
            Do::Toggle(crate::look::Effect::Dof.row()),
            &[],
        )
    },
    Entry {
        when: Some(|_| crate::look::enabled(crate::look::Effect::Vignette)),
        help: Some("The darkened edges of the picture."),
        ..entry(
            WORLD,
            "Vignette",
            |m| on_off(m, crate::look::Effect::Vignette.row()),
            Do::Toggle(crate::look::Effect::Vignette.row()),
            &[],
        )
    },
    entry(TELEPORT, "Position", position_value, Do::Show, &[]),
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
    Entry {
        help: Some("Puts the vehicle a few metres in front of you."),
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

/// Whether `e` shows now.
pub fn shows(model: &dyn MenuModel, e: &Entry) -> bool {
    e.needs.iter().all(|n| ready(model, n)) && e.when.is_none_or(|w| w(model))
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
fn run(model: &mut dyn MenuModel, e: &Entry, dir: i32, enter: bool) -> Option<String> {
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
    /// set up or not; a row that is not set up is hidden.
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
                    [
                        Tab::Trainer(WORLD),
                        Tab::Trainer(TELEPORT),
                        Tab::Trainer(ADVANCED)
                    ],
                    "nothing set up: no Player or Vehicles tab"
                );
                let world: Vec<&str> = rows(&m, WORLD).iter().map(|e| e.label).collect();
                assert_eq!(
                    world,
                    ["Time", "Freeze time"],
                    "no Weather row before its setter is found"
                );
                let tp: Vec<&str> = rows(&m, TELEPORT).iter().map(|e| e.label).collect();
                assert_eq!(
                    tp,
                    ["Position", "Save spot 1", "Save spot 2", "Save spot 3"]
                );
            }
        }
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
        let wanted = ENTRIES.iter().find(|e| e.label == "Wanted level").unwrap();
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
        assert_eq!(menu.selected, 1, "Position is not selectable");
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
