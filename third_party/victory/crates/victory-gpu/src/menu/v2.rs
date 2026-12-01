//! (El1xr) The F8 trainer as a menu of categories, `VICTORY_MENU_V2=1` (Live, default off): a
//! short top list (Player, Vehicles, Weapons, Teleport, World, Peds, Settings), each a submenu,
//! laid out like the GTA V trainers players know (Menyoo, Enhanced Native Trainer, Simple Trainer;
//! `modux/dev/menu_research.md`). Back goes up one level and each level keeps its cursor.
//!
//! Vehicles: Search (type on the keyboard), Favourites (X on a pad, F on the keyboard, kept on
//! disk), Recently spawned, Spawn options, then the GTA classes once the game side names them
//! ([`super::v2_data`]; until then one list by name). Weapons: what the player carries, ammo, then
//! one weapon at a time by group. Teleport: the map marker first, then places, spots. Rows that
//! already exist in the player view ([`super::trainer_quick::ENTRIES`]) are reused as they are, so
//! their readiness, values and toasts stay one code path. Every press ends in a toast.
//!
//! Keys: arrows move and change, Enter selects, Esc or Backspace goes back (closes at the top),
//! Page Up / Page Down (or Q / E) jump ten rows, / starts a search. Pad: d-pad, A select, B back,
//! LB / RB jump ten rows, X favourite. While the menu is open the title gets no input.

use std::collections::HashMap;

use super::compact::{Control, Line};
use super::model::MenuModel;
use super::state::{Action, Menu};
use super::trainer_quick::{self as quick, ENTRIES, Entry};
use super::v2_catalog as cat;
use super::v2_data as data;

pub const VAR: &str = "VICTORY_MENU_V2";

/// Whether the menu v2 is on (Live).
pub fn enabled() -> bool {
    victory_core::settings::live_var("VICTORY_MENU_V2").is_some_and(|v| v.trim() == "1")
}

/// How many rows Page Up / Page Down move.
pub const PAGE: usize = 10;
/// The footer's (control, what it does) pairs in the menu v2.
pub fn hints(
    device: super::input::Device,
    hotkey: &str,
    typing: bool,
    enter: &'static str,
) -> Vec<(String, &'static str)> {
    let list: &[(&str, &'static str)] = match (device, typing) {
        (super::input::Device::Keys, true) => &[("Type", "search"), ("\u{2191}\u{2193}", "select"), ("Enter", "spawn"), ("Esc", "back")],
        (super::input::Device::Keys, false) => &[
            ("\u{2191}\u{2193}", "select"),
            ("Enter", "open"),
            ("Esc", "back"),
            ("F", "favourite"),
            ("/", "search"),
        ],
        (super::input::Device::Pad, _) => &[
            ("D-pad", "select"),
            ("A", "open"),
            ("B", "back"),
            ("X", "favourite"),
            ("LB RB", "page"),
        ],
    };
    let mut v: Vec<(String, &'static str)> = list
        .iter()
        .filter(|&&(_, w)| w != "favourite" || enter == "spawn")
        .map(|&(c, w)| (c.to_string(), if w == "open" { enter } else { w }))
        .collect();
    if device == super::input::Device::Keys {
        v.push((hotkey.to_string(), "close"));
    }
    v
}

/// Seconds after a spawn the engine is started (the spawn waits for its model first).
pub const ENGINE_AFTER_S: u64 = 6;
/// How many search results show.
pub const RESULTS: usize = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Page {
    Root,
    Player,
    Vehicles,
    Class(u32),
    AllVehicles,
    Favourites,
    Recent,
    Search,
    SpawnOptions,
    Weapons,
    Group(usize),
    Carrying,
    Teleport,
    Places,
    Spots,
    /// The carry limit is reached: which way to take the weapon with this hash.
    Full(u32),
    World,
    Peds,
    Settings,
}

impl Page {
    pub fn title(self) -> String {
        self.name().map_or_else(
            || match self {
                Page::Class(c) => data::class_title(c, &data::vehicles()),
                Page::Group(g) => cat::GROUPS[g % cat::GROUPS.len()].0.to_string(),
                _ => String::new(),
            },
            str::to_string,
        )
    }

    fn name(self) -> Option<&'static str> {
        Some(match self {
            Page::Root => "Menu",
            Page::Player => "Player",
            Page::Vehicles => "Vehicles",
            Page::AllVehicles => "All vehicles",
            Page::Favourites => "Favourites",
            Page::Recent => "Recently spawned",
            Page::Search => "Search",
            Page::SpawnOptions => "Spawn options",
            Page::Weapons => "Weapons",
            Page::Carrying => "Carrying",
            Page::Class(_) | Page::Group(_) => return None,
            Page::Teleport => "Teleport",
            Page::Places => "Places",
            Page::Spots => "Saved spots",
            Page::Full(_) => "Your weapons are full",
            Page::World => "World",
            Page::Peds => "Peds",
            Page::Settings => "Settings",
        })
    }
}

/// What a row does.
#[derive(Clone)]
pub enum Act {
    Open(Page),
    Entry(&'static Entry),
    Spawn {
        model: &'static str,
        name: String,
    },
    Give {
        game: String,
        name: String,
    },
    /// Puts a carried weapon in the player's hands.
    Equip {
        game: String,
        name: String,
    },
    /// Gives a weapon in place of a carried one of its kind (modmenu's `swap`).
    Swap {
        game: String,
        name: String,
    },
    /// Sends a game-side word (`road`) and says `toast`.
    Word {
        word: &'static str,
        toast: &'static str,
    },
    /// Turns a Live switch on or off (`VICTORY_TRAINER_PLACE`).
    Switch(&'static str),
    Back,
    Place(&'static crate::modmenu::places::Place),
    Toggle(Opt),
    /// Reads what the player carries again.
    Refresh,
    /// Says `why` (a row that cannot work yet, or a readout).
    Say(String),
    Show,
}

/// A spawn option row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Opt {
    Inside,
    Replace,
    Engine,
}

impl Opt {
    fn get(self, p: &data::Prefs) -> bool {
        match self {
            Opt::Inside => p.inside,
            Opt::Replace => p.replace,
            Opt::Engine => p.engine,
        }
    }

    fn set(self, p: &mut data::Prefs, on: bool) {
        match self {
            Opt::Inside => p.inside = on,
            Opt::Replace => {
                p.replace = on;
                if crate::modmenu::cheat::extras_enabled() {
                    crate::modmenu::cheat::extra(if on { "replace spawn on" } else { "replace spawn off" });
                }
            }
            Opt::Engine => p.engine = on,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Opt::Inside => "Spawn inside",
            Opt::Replace => "Replace previous spawn",
            Opt::Engine => "Engine on after spawn",
        }
    }
}

/// One row as the menu draws and runs it.
#[derive(Clone)]
pub struct Row {
    pub label: String,
    pub value: String,
    pub help: String,
    pub act: Act,
    /// An entry row's control and arrows, as the player view draws it.
    shape: Option<(Control, bool, bool)>,
}

impl Row {
    fn new(
        label: impl Into<String>,
        value: impl Into<String>,
        help: impl Into<String>,
        act: Act,
    ) -> Self {
        Row {
            label: label.into(),
            value: value.into(),
            help: help.into(),
            act,
            shape: None,
        }
    }

    fn open(page: Page, value: impl Into<String>, help: &str) -> Self {
        Row::new(page.title(), value, help, Act::Open(page))
    }
}

/// The weapon rows the Weapons page has, not the Player page.
const WEAPON_ROWS: [&str; 5] = [
    "Weapon",
    "Give weapon",
    "Refill ammo",
    "Infinite ammo",
    "Give all weapons",
];
const PED_ROWS: [&str; 2] = ["Ped", "Spawn ped"];

fn ready(model: &dyn MenuModel, name: &str) -> bool {
    model
        .get(name)
        .is_some_and(|v| !v.contains("not found") && !v.contains("not in this build"))
}

/// The first shown entry of `tab` called `label`.
fn entry(model: &dyn MenuModel, tab: u8, label: &str) -> Option<&'static Entry> {
    ENTRIES
        .iter()
        .find(|e| e.tab == tab && e.label == label && quick::shows(model, e))
}

fn entry_row(model: &dyn MenuModel, e: &'static Entry) -> Row {
    let l = quick::line(model, e);
    let help = if quick::set_up(model, e) {
        e.help.unwrap_or("")
    } else {
        e.setup.unwrap_or("")
    };
    Row {
        shape: Some((l.control, l.left, l.right)),
        ..Row::new(l.label, l.value, help, Act::Entry(e))
    }
}

fn entries(model: &dyn MenuModel, tab: u8, skip: &[&str]) -> Vec<Row> {
    quick::rows(model, tab)
        .into_iter()
        .filter(|e| !skip.contains(&e.label))
        .map(|e| entry_row(model, e))
        .collect()
}

fn is_spot(r: &Row) -> bool {
    r.label.contains("spot")
}

const PLACE: &str = "VICTORY_TRAINER_PLACE";

fn on_off(model: &dyn MenuModel, var: &str) -> &'static str {
    if model.get(var).is_some_and(|v| v.trim() == "1") { "On" } else { "Off" }
}

const NOT_YET: &str = "Not available in this game build yet";

fn vehicle_rows(list: impl IntoIterator<Item = data::Vehicle>, favs: &[String]) -> Vec<Row> {
    list.into_iter()
        .map(|v| {
            let fav = favs.iter().any(|f| f == v.model);
            Row::new(
                v.name.clone(),
                if fav { "Favourite" } else { "" },
                "Enter spawns it. X on a pad or F on the keyboard marks a favourite.",
                Act::Spawn {
                    model: v.model,
                    name: v.name,
                },
            )
        })
        .collect()
}

fn by_model(all: &[data::Vehicle], models: &[String]) -> Vec<data::Vehicle> {
    models
        .iter()
        .filter_map(|m| all.iter().find(|v| v.model == m))
        .cloned()
        .collect()
}

/// The rows of `page`.
pub fn rows(model: &dyn MenuModel, page: Page, search: &str) -> Vec<Row> {
    use quick::{PLAYER, TELEPORT, VEHICLES, WORLD};
    let mut out = match page {
        Page::Root => vec![
            Row::open(Page::Player, "", "God mode, health, wanted level, running."),
            Row::open(
                Page::Vehicles,
                "",
                "Spawn a vehicle by class, search or favourites.",
            ),
            Row::open(Page::Weapons, "", "What you carry, and any weapon by type; ammo."),
            Row::open(Page::Teleport, "", "Map marker, nearest road, places and saved spots."),
            Row::open(Page::World, "", "Time of day and weather."),
            Row::open(Page::Peds, "", "Put a person next to you."),
            Row::open(Page::Settings, "", "Controls and the full trainer."),
        ],
        Page::Player => entries(model, PLAYER, &WEAPON_ROWS),
        Page::Weapons => {
            let n = data::carried_items().len();
            let carried = match (n, data::CARRY_LIMIT) {
                (0, _) => "Not read yet".into(),
                (n, Some(l)) => format!("{n} of {l}"),
                (n, None) => n.to_string(),
            };
            let mut v = vec![Row::open(
                Page::Carrying,
                carried,
                "What you carry. The game allows 9, counting Unarmed and tools.",
            )];
            v.extend(
                ["Refill ammo", "Infinite ammo"]
                    .iter()
                    .filter_map(|l| entry(model, PLAYER, l))
                    .map(|e| entry_row(model, e)),
            );
            let weapons = data::weapons();
            for g in 0..cat::GROUPS.len() {
                let n = weapons.iter().filter(|w| w.group == g).count();
                if n > 0 {
                    v.push(Row::open(Page::Group(g), n.to_string(), "Each weapon of this kind."));
                }
            }
            v
        }
        Page::Carrying => {
            let mut v: Vec<Row> = data::carried_items()
                .into_iter()
                .map(|i| {
                    let game = format!("0x{:08x}", i.hash);
                    let help = if i.label == "Unarmed" {
                        "Enter puts your weapon away."
                    } else {
                        "Enter puts it in your hands (not in a vehicle)."
                    };
                    Row::new(i.label.clone(), "", help, Act::Equip { game, name: i.label })
                })
                .collect();
            v.push(Row::new(
                "Read again",
                "",
                "Reads what you carry from the game (about a second).",
                Act::Refresh,
            ));
            v
        }
        Page::Group(g) => {
            let mut v = Vec::new();
            if !data::GIVE_WORKS {
                v.push(Row::new(
                    "Giving weapons is not working yet",
                    "",
                    "This list shows what the game has and what you carry.",
                    Act::Say("Giving weapons does not work in this game build yet".into()),
                ));
            }
            let full = data::full();
            v.extend(data::weapons().into_iter().filter(|w| w.group == g).map(|w| {
                Row::new(
                    w.name.clone(),
                    if w.carried { "Carrying" } else { "" },
                    if !data::GIVE_WORKS {
                        "Giving weapons does not work in this game build yet."
                    } else if w.carried {
                        "You carry it: Enter puts it in your hands."
                    } else if full {
                        "Your 9 slots are full: Enter asks which one to replace."
                    } else {
                        "Enter gives it and puts it in your hands."
                    },
                    Act::Give {
                        game: w.game,
                        name: w.name,
                    },
                )
            }));
            v
        }
        Page::Vehicles => {
            let all = data::vehicles();
            let p = data::prefs();
            let mut v = vec![
                Row::open(Page::Search, search, "Type part of a name on the keyboard."),
                Row::open(
                    Page::Favourites,
                    p.favourites.len().to_string(),
                    "The vehicles you marked.",
                ),
                Row::open(
                    Page::Recent,
                    p.recent.len().to_string(),
                    "The last ten you spawned.",
                ),
                Row::open(
                    Page::SpawnOptions,
                    if p.inside { "Inside" } else { "In front" },
                    "Where you end up when a vehicle spawns.",
                ),
            ];
            drop(p);
            let classes = data::classes(&all);
            if classes.is_empty() {
                v.push(Row::open(
                    Page::AllVehicles,
                    all.len().to_string(),
                    "Every vehicle by name.",
                ));
            } else {
                v.extend(classes.into_iter().map(|(c, n)| {
                    Row::open(Page::Class(c), n.to_string(), "Vehicles of this class.")
                }));
            }
            v.extend(
                ["Get in vehicle", "Repair vehicle"]
                    .iter()
                    .filter_map(|l| entry(model, VEHICLES, l))
                    .map(|e| entry_row(model, e)),
            );
            v
        }
        Page::Class(c) => {
            let favs = data::prefs().favourites.clone();
            vehicle_rows(data::in_class(c), &favs)
        }
        Page::AllVehicles => {
            let favs = data::prefs().favourites.clone();
            vehicle_rows(data::vehicles(), &favs)
        }
        Page::Favourites | Page::Recent => {
            let p = data::prefs().clone();
            let list = if page == Page::Favourites {
                &p.favourites
            } else {
                &p.recent
            };
            vehicle_rows(by_model(&data::vehicles(), list), &p.favourites)
        }
        Page::Search => {
            let favs = data::prefs().favourites.clone();
            let q = search.to_ascii_lowercase();
            let mut v = vec![Row::new(
                "Search",
                format!("{search}_"),
                "Type part of a name; Backspace deletes, Esc goes back.",
                Act::Say("Type part of a vehicle name on the keyboard".into()),
            )];
            if !q.is_empty() {
                // A word starting with the text first (`air`: Airtug before Wheelchair).
                let starts = |v: &data::Vehicle| {
                    v.model.starts_with(&q)
                        || v.name.to_ascii_lowercase().split([' ', '-']).any(|w| w.starts_with(&q))
                };
                let mut hits: Vec<data::Vehicle> = data::vehicles()
                    .into_iter()
                    .filter(|v| v.name.to_ascii_lowercase().contains(&q) || v.model.contains(&q))
                    .collect();
                hits.sort_by_key(|v| !starts(v));
                hits.truncate(RESULTS);
                v.extend(vehicle_rows(hits, &favs));
            }
            v
        }
        Page::SpawnOptions => {
            let p = data::prefs().clone();
            let extras = crate::modmenu::cheat::extras_enabled();
            [
                (Opt::Inside, "On: you are put in the driver's seat. Off: it spawns in front of you."),
                (Opt::Replace, "On: a new spawn removes the one you spawned before."),
                (Opt::Engine, "On: the engine is running when the vehicle appears."),
            ]
            .into_iter()
            .filter(|(o, _)| *o == Opt::Inside || extras)
            .map(|(o, help)| {
                Row::new(o.label(), if o.get(&p) { "On" } else { "Off" }, help, Act::Toggle(o))
            })
            .chain((model.infos().iter().any(|i| i.name == PLACE) || model.get(PLACE).is_some()).then(|| {
                Row::new(
                    "Place on land",
                    on_off(model, PLACE),
                    "On: a new vehicle goes on dry land beside you or on the nearest road, wheels down.",
                    Act::Switch(PLACE),
                )
            }))
            .collect()
        }
        Page::Teleport => {
            let mut v: Vec<Row> = entry(model, TELEPORT, "To map marker")
                .map(|e| entry_row(model, e))
                .into_iter()
                .collect();
            if crate::modmenu::cheat::extras_enabled() {
                v.push(Row::new(
                    "Nearest road",
                    "",
                    "Puts you on the nearest dry road.",
                    Act::Word { word: "road", toast: "Going to the nearest road" },
                ));
            }
            if ready(model, "MOD_TP_PLACE_GO") {
                v.push(Row::open(Page::Places, "", "Named places."));
            }
            let rest =
                entries(model, TELEPORT, &["To map marker", "Place", "Go to place", "Last jump"]);
            let mut spots = rest.iter().any(is_spot).then(|| {
                Row::open(Page::Spots, "", "Save where you stand; go back there later.")
            });
            for r in rest.into_iter().filter(|r| !is_spot(r)) {
                if r.label == "Position" {
                    v.extend(spots.take());
                }
                v.push(r);
            }
            v.extend(spots);
            v
        }
        Page::Spots => {
            let (mut go, save): (Vec<Row>, Vec<Row>) = entries(model, TELEPORT, &[])
                .into_iter()
                .filter(is_spot)
                .partition(|r| r.label.starts_with("Go"));
            go.extend(save);
            go
        }
        Page::Full(hash) => {
            let name = data::weapons()
                .into_iter()
                .find(|w| w.hash == hash)
                .map_or_else(|| format!("0x{hash:08x}"), |w| w.name);
            let mut v = vec![
                Row::new(
                    format!("Replace one with the {name}"),
                    "",
                    "Drops a weapon of the same kind, else the last one the trainer gave you, then gives this one.",
                    Act::Swap { game: format!("0x{hash:08x}"), name: name.clone() },
                ),
                Row::new("Keep what I carry", "", "Goes back to the list.", Act::Back),
            ];
            v.extend(data::carried_items().into_iter().map(|i| {
                Row::new(i.label, "Carrying", "", Act::Show)
            }));
            v
        }
        Page::Places => crate::modmenu::places::with_coords()
            .map(|p| Row::new(p.label, "", "Enter takes you there.", Act::Place(p)))
            .collect(),
        Page::World => entries(model, WORLD, &PED_ROWS),
        Page::Peds => PED_ROWS
            .iter()
            .filter_map(|l| entry(model, WORLD, l))
            .map(|e| entry_row(model, e))
            .collect(),
        Page::Settings => {
            let mut v = vec![
                Row::new(
                    "Open or close",
                    "F8, or hold LS + RS",
                    "The menu's own keys.",
                    Act::Show,
                ),
                Row::new(
                    "Move and change",
                    "Arrows or d-pad",
                    "Enter or A selects, Esc or B goes back.",
                    Act::Show,
                ),
            ];
            v.extend(
                ENTRIES
                    .iter()
                    .filter(|e| matches!(e.act, quick::Do::OpenAdvanced))
                    .map(|e| entry_row(model, e)),
            );
            v
        }
    };
    if out.is_empty() {
        out.push(Row::new(
            "Nothing here yet",
            "",
            NOT_YET,
            Act::Say(NOT_YET.into()),
        ));
    }
    #[cfg(windows)]
    let out = hot_view::lay_out(page, out);
    out
}

/// A row as a compact line.
pub fn line(r: &Row) -> Line {
    let (control, left, right) = match &r.act {
        Act::Entry(_) => r.shape.unwrap_or((Control::Info, false, false)),
        Act::Toggle(_) | Act::Switch(_) => (Control::Step, r.value == "On", r.value != "On"),
        Act::Show => (Control::Info, false, false),
        _ => (Control::Press, false, false),
    };
    Line {
        label: r.label.clone(),
        value: r.value.clone(),
        control,
        left,
        right,
        restart: false,
    }
}

/// Where the player is in the menu: the pages above, each with its cursor, and the search.
#[derive(Clone, Debug)]
pub struct Nav {
    stack: Vec<(Page, usize)>,
    memory: HashMap<Page, usize>,
    pub search: String,
}

impl Default for Nav {
    fn default() -> Self {
        Nav {
            stack: vec![(Page::Root, 0)],
            memory: HashMap::new(),
            search: String::new(),
        }
    }
}

impl Nav {
    pub fn page(&self) -> Page {
        self.stack.last().map_or(Page::Root, |s| s.0)
    }

    /// `Vehicles / Sports`: where the menu is.
    pub fn crumb(&self) -> String {
        let titles: Vec<String> = self.stack.iter().skip(1).map(|(p, _)| p.title()).collect();
        if titles.is_empty() {
            "Menu".into()
        } else {
            titles.join(" / ")
        }
    }

    /// Whether typed keys go into the search.
    pub fn typing(&self) -> bool {
        self.page() == Page::Search
    }

    pub fn rows(&self, model: &dyn MenuModel) -> Vec<Row> {
        rows(model, self.page(), &self.search)
    }

    pub fn lines(&self, model: &dyn MenuModel) -> Vec<Line> {
        self.rows(model).iter().map(line).collect()
    }

    /// What Enter (A) does on the selected row, for the footer.
    pub fn enter_word(&self, model: &dyn MenuModel, selected: usize) -> &'static str {
        let rows = self.rows(model);
        let Some(row) = rows.get(selected) else { return "open" };
        match &row.act {
            Act::Spawn { .. } => "spawn",
            Act::Give { .. } if row.value == "Carrying" => "equip",
            Act::Give { .. } if data::full() => "replace",
            Act::Give { .. } => "give",
            Act::Equip { .. } => "equip",
            Act::Swap { .. } => "replace",
            Act::Place(_) | Act::Word { .. } => "go",
            Act::Back => "back",
            Act::Toggle(_) | Act::Switch(_) => "switch",
            Act::Entry(_) if line(row).control == Control::Step => {
                if matches!(row.value.as_str(), "On" | "Off") { "switch" } else { "change" }
            }
            Act::Entry(_) | Act::Refresh | Act::Say(_) => "use",
            _ => "open",
        }
    }

    pub fn help(&self, model: &dyn MenuModel, selected: usize) -> Option<String> {
        self.rows(model)
            .get(selected)
            .map(|r| r.help.clone())
            .filter(|h| !h.is_empty())
    }

    fn push(&mut self, menu: &mut Menu, page: Page) {
        if let Some(top) = self.stack.last_mut() {
            top.1 = menu.selected;
        }
        self.memory.insert(self.page(), menu.selected);
        self.stack.push((page, 0));
        if matches!(page, Page::Weapons | Page::Carrying) {
            data::read_weapons();
        }
        menu.selected = self.memory.get(&page).copied().unwrap_or(0);
        menu.scroll = 0;
    }

    /// Up one level; `false` at the top.
    fn back(&mut self, menu: &mut Menu) -> bool {
        if self.stack.len() <= 1 {
            return false;
        }
        self.memory.insert(self.page(), menu.selected);
        self.stack.pop();
        menu.selected = self.stack.last().map_or(0, |s| s.1);
        menu.scroll = 0;
        true
    }

    /// One action; whether anything drawn changed.
    pub fn act(&mut self, menu: &mut Menu, model: &mut dyn MenuModel, action: Action) -> bool {
        let rows = self.rows(model);
        let n = rows.len();
        if n > 0 && menu.selected >= n {
            menu.selected = n - 1;
        }
        let selectable = |i: usize| line(&rows[i]).selectable();
        match action {
            Action::Toggle => menu.open = false,
            Action::Close => {
                if !self.back(menu) {
                    menu.open = false;
                }
            }
            Action::SearchBackspace if self.typing() => {
                self.search.pop();
            }
            Action::SearchBackspace => {
                if !self.back(menu) {
                    menu.open = false;
                }
            }
            Action::SearchChar(c) if self.typing() => {
                if self.search.len() < 24 {
                    self.search.push(c);
                }
                menu.selected = 0;
            }
            Action::FocusSearch => {
                if !self.typing() {
                    if self.page() != Page::Vehicles {
                        self.stack.truncate(1);
                        self.push(menu, Page::Vehicles);
                    }
                    self.push(menu, Page::Search);
                }
            }
            Action::Up | Action::Down => {
                if n == 0 {
                    return false;
                }
                #[cfg(windows)]
                if let Some(i) = hot_view::cursor(self, &rows, menu.selected, action == Action::Up) {
                    if i == menu.selected {
                        return false;
                    }
                    menu.selected = i;
                    self.fix_cursor(menu, model);
                    return true;
                }
                let step = if action == Action::Up { n - 1 } else { 1 };
                let mut i = menu.selected;
                for _ in 0..n {
                    i = (i + step) % n;
                    if selectable(i) {
                        break;
                    }
                }
                if i == menu.selected {
                    return false;
                }
                menu.selected = i;
            }
            Action::PrevTab | Action::NextTab => {
                if n == 0 {
                    return false;
                }
                menu.selected = if action == Action::NextTab {
                    (menu.selected + PAGE).min(n - 1)
                } else {
                    menu.selected.saturating_sub(PAGE)
                };
            }
            Action::SelectRow(r) if r < n && selectable(r) => menu.selected = r,
            Action::ResetRow => {
                let Some(Row {
                    act: Act::Spawn { model: m, name },
                    ..
                }) = rows.get(menu.selected)
                else {
                    return false;
                };
                let mut p = data::prefs();
                let on = p.toggle_favourite(m);
                data::keep(&p);
                menu.status = Some(if on {
                    format!("{name} added to favourites")
                } else {
                    format!("{name} removed from favourites")
                });
            }
            Action::Left | Action::Right | Action::Activate => {
                let Some(row) = rows.get(menu.selected) else {
                    return false;
                };
                let dir = if action == Action::Left { -1 } else { 1 };
                let enter = action == Action::Activate;
                match &row.act {
                    Act::Open(p) if action != Action::Left => self.push(menu, *p),
                    Act::Entry(e) if matches!(e.act, quick::Do::OpenAdvanced) => {
                        if !enter {
                            return false;
                        }
                        menu.advanced = true;
                        menu.status = None;
                        let first = super::state::tabs(model, menu.expert)
                            .first()
                            .copied()
                            .unwrap_or(super::state::Tab::DISPLAY);
                        menu.select_tab(model, first);
                    }
                    Act::Entry(e) => match quick::run(model, e, dir, enter) {
                        Some(t) => menu.status = (!t.is_empty()).then_some(t),
                        None if enter && !quick::set_up(model, e) => {
                            menu.status = Some(e.setup.unwrap_or(NOT_YET).to_string());
                        }
                        None if action == Action::Left => return self.back(menu),
                        None => return false,
                    },
                    Act::Toggle(o) => {
                        let mut p = data::prefs();
                        let want = if enter { !o.get(&p) } else { dir > 0 };
                        if want == o.get(&p) {
                            return false;
                        }
                        o.set(&mut p, want);
                        data::keep(&p);
                        menu.status =
                            Some(format!("{} {}", o.label(), if want { "on" } else { "off" }));
                    }
                    Act::Switch(var) => {
                        let want = if enter { on_off(model, var) == "Off" } else { dir > 0 };
                        if want == (on_off(model, var) == "On") {
                            return false;
                        }
                        let ok = model.set(var, if want { "1" } else { "0" }).is_ok();
                        menu.status = Some(match (ok, want) {
                            (false, _) => format!("{} could not change", row.label),
                            (true, w) => format!("{} {}", row.label, if w { "on" } else { "off" }),
                        });
                    }
                    _ if action == Action::Left => return self.back(menu),
                    _ if !enter => return false,
                    Act::Spawn { model: m, name } => menu.status = Some(spawn(model, m, name)),
                    Act::Give { game, name } => {
                        let w = data::weapons().into_iter().find(|w| &w.game == game);
                        match w {
                            Some(w) if w.carried => menu.status = Some(equip(game, name)),
                            Some(w) if data::GIVE_WORKS && data::full() => {
                                self.push(menu, Page::Full(w.hash));
                            }
                            _ => menu.status = Some(give(game, name, false)),
                        }
                    }
                    Act::Swap { game, name } => {
                        menu.status = Some(give(game, name, true));
                        self.back(menu);
                    }
                    Act::Back => {
                        self.back(menu);
                    }
                    Act::Word { word, toast } => {
                        crate::modmenu::cheat::extra(word);
                        super::v2_feedback::arm();
                        menu.status = Some((*toast).to_string());
                    }
                    Act::Equip { game, name } => menu.status = Some(equip(game, name)),
                    Act::Refresh => {
                        data::read_weapons();
                        menu.status = Some("Reading what you carry".into());
                    }
                    Act::Place(p) => {
                        let ok = model.set("MOD_TP_PLACE", p.name).is_ok()
                            && model.set("MOD_TP_PLACE_GO", "go").is_ok();
                        menu.status = Some(if ok {
                            format!("Going to {}", p.label)
                        } else {
                            "Teleport is not available yet".into()
                        });
                    }
                    Act::Say(why) => menu.status = Some(why.clone()),
                    Act::Open(_) | Act::Show => return false,
                }
            }
            _ => return false,
        }
        self.fix_cursor(menu, model);
        true
    }

    /// Keeps the cursor on a row that can be selected (a page may open on a readout).
    fn fix_cursor(&self, menu: &mut Menu, model: &dyn MenuModel) {
        if !menu.open || menu.advanced {
            return;
        }
        let lines = self.lines(model);
        if lines.get(menu.selected).is_none_or(|l| !l.selectable()) {
            menu.selected = lines.iter().position(Line::selectable).unwrap_or(0);
        }
    }
}

/// Spawns `m` (in it, when Spawn inside is on); the toast.
fn spawn(model: &mut dyn MenuModel, m: &str, name: &str) -> String {
    if !ready(model, "MOD_VEHICLE_SPAWN") {
        return "Vehicle spawning is not available yet".into();
    }
    if data::prefs().replace && crate::modmenu::cheat::extras_enabled() {
        crate::modmenu::cheat::extra("replace spawn on");
    }
    if model.set("MOD_VEHICLE_NAME", m).is_err() || model.set("MOD_VEHICLE_SPAWN", "spawn").is_err()
    {
        return format!("Could not spawn {name}");
    }
    let mut p = data::prefs();
    p.spawned(m);
    data::keep(&p);
    if p.inside && ready(model, "MOD_SEAT") {
        let _ = model.set("MOD_SEAT", "seat");
    }
    if p.engine && crate::modmenu::cheat::extras_enabled() && !cfg!(test) {
        // The spawn loads its model first (a few seconds); the engine word acts on the last one.
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(ENGINE_AFTER_S));
            crate::modmenu::cheat::extra("engine on");
        });
    }
    super::v2_feedback::arm();
    format!("Spawning {name}")
}

/// Gives the weapon `game` and equips it (`replace`: in place of a carried one); the toast.
fn give(game: &str, name: &str, replace: bool) -> String {
    use crate::modmenu::cheat;
    if !data::GIVE_WORKS {
        return "Giving weapons does not work in this game build yet".into();
    }
    if !cheat::extras_enabled() {
        return "Giving weapons is not available yet".into();
    }
    cheat::extra(&data::give_word(game, replace));
    super::v2_feedback::arm();
    if replace { format!("Making room for the {name}") } else { format!("Giving the {name}") }
}

/// Puts the carried weapon `game` in the player's hands; the toast.
fn equip(game: &str, name: &str) -> String {
    if !crate::modmenu::cheat::extras_enabled() {
        return "Taking out weapons is not available yet".into();
    }
    crate::modmenu::cheat::extra(&format!("equip {game}"));
    super::v2_feedback::arm();
    if name == "Unarmed" { "Putting your weapon away".into() } else { format!("Taking out the {name}") }
}

#[cfg(windows)]
mod hot_view;
#[cfg(test)]
mod tests;
