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
use super::v2_data as data;

pub const VAR: &str = "VICTORY_MENU_V2";

/// Whether the menu v2 is on (Live).
pub fn enabled() -> bool {
    victory_core::settings::live_var("VICTORY_MENU_V2").is_some_and(|v| v.trim() == "1")
}

/// How many rows Page Up / Page Down move.
pub const PAGE: usize = 10;
/// How many search results show.
pub const RESULTS: usize = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Page {
    Root,
    Player,
    Vehicles,
    Class(u8),
    AllVehicles,
    Favourites,
    Recent,
    Search,
    SpawnOptions,
    Weapons,
    Group(u8),
    Teleport,
    Places,
    World,
    Peds,
    Settings,
}

impl Page {
    pub fn title(self) -> &'static str {
        match self {
            Page::Root => "Menu",
            Page::Player => "Player",
            Page::Vehicles => "Vehicles",
            Page::Class(c) => data::CLASSES[usize::from(c) % data::CLASSES.len()],
            Page::AllVehicles => "All vehicles",
            Page::Favourites => "Favourites",
            Page::Recent => "Recently spawned",
            Page::Search => "Search",
            Page::SpawnOptions => "Spawn options",
            Page::Weapons => "Weapons",
            Page::Group(g) => data::GROUPS[usize::from(g) % data::GROUPS.len()],
            Page::Teleport => "Teleport",
            Page::Places => "Places",
            Page::World => "World",
            Page::Peds => "Peds",
            Page::Settings => "Settings",
        }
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
        word: &'static str,
        name: &'static str,
    },
    Place(&'static crate::modmenu::places::Place),
    ToggleInside,
    /// Says `why` (a row that cannot work yet, or a readout).
    Say(String),
    Show,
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
            Row::open(Page::Weapons, "", "Pick a weapon by type; ammo."),
            Row::open(Page::Teleport, "", "Map marker, places and saved spots."),
            Row::open(Page::World, "", "Time of day and weather."),
            Row::open(Page::Peds, "", "Put a person next to you."),
            Row::open(Page::Settings, "", "Controls and the full trainer."),
        ],
        Page::Player => entries(model, PLAYER, &WEAPON_ROWS),
        Page::Weapons => {
            let carried = match data::carried() {
                Some((names, Some(limit))) => {
                    format!("{} of {limit}: {}", names.len(), names.join(", "))
                }
                Some((names, None)) => names.join(", "),
                None => "Not readable yet".into(),
            };
            let mut v = vec![Row::new(
                "Carrying",
                carried,
                "The game lets you carry a few weapons; a new one takes a slot.",
                Act::Show,
            )];
            v.extend(
                ["Refill ammo", "Infinite ammo"]
                    .iter()
                    .filter_map(|l| entry(model, PLAYER, l))
                    .map(|e| entry_row(model, e)),
            );
            let weapons = data::weapons();
            for g in 0..data::GROUPS.len() as u8 {
                let n = weapons.iter().filter(|w| w.group == g).count();
                if n > 0 {
                    v.push(Row::open(
                        Page::Group(g),
                        n.to_string(),
                        "Each weapon in this group.",
                    ));
                }
            }
            v
        }
        Page::Group(g) => data::weapons()
            .into_iter()
            .filter(|w| w.group == g)
            .map(|w| {
                Row::new(
                    w.name,
                    "",
                    "Enter gives it and puts it in your hands.",
                    Act::Give {
                        word: w.word,
                        name: w.name,
                    },
                )
            })
            .collect(),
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
                    if p.inside { "Inside" } else { "Beside" },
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
            vehicle_rows(
                data::vehicles().into_iter().filter(|v| v.class == Some(c)),
                &favs,
            )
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
                let hits = data::vehicles()
                    .into_iter()
                    .filter(|v| v.name.to_ascii_lowercase().contains(&q) || v.model.contains(&q))
                    .take(RESULTS);
                v.extend(vehicle_rows(hits, &favs));
            }
            v
        }
        Page::SpawnOptions => vec![Row::new(
            "Spawn inside",
            if data::prefs().inside { "On" } else { "Off" },
            "On: you are put in the driver's seat. Off: it spawns in front of you.",
            Act::ToggleInside,
        )],
        Page::Teleport => {
            let mut v: Vec<Row> = entry(model, TELEPORT, "To map marker")
                .map(|e| entry_row(model, e))
                .into_iter()
                .collect();
            if ready(model, "MOD_TP_PLACE_GO") {
                v.push(Row::open(Page::Places, "", "Named places."));
            }
            v.extend(entries(
                model,
                TELEPORT,
                &["To map marker", "Place", "Go to place"],
            ));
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
    out
}

/// A row as a compact line.
pub fn line(r: &Row) -> Line {
    let (control, left, right) = match &r.act {
        Act::Entry(_) => r.shape.unwrap_or((Control::Info, false, false)),
        Act::ToggleInside => (Control::Step, r.value == "On", r.value != "On"),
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
        let titles: Vec<&str> = self.stack.iter().skip(1).map(|(p, _)| p.title()).collect();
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
                    Act::ToggleInside => {
                        let mut p = data::prefs();
                        let want = if enter { !p.inside } else { dir > 0 };
                        if want == p.inside {
                            return false;
                        }
                        p.inside = want;
                        data::keep(&p);
                        menu.status =
                            Some(format!("Spawn inside {}", if want { "on" } else { "off" }));
                    }
                    _ if action == Action::Left => return self.back(menu),
                    _ if !enter => return false,
                    Act::Spawn { model: m, name } => menu.status = Some(spawn(model, m, name)),
                    Act::Give { word, name } => menu.status = Some(give(model, word, name)),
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
    format!("Spawning {name}")
}

/// Gives the weapon `word`; the toast.
fn give(model: &mut dyn MenuModel, word: &str, name: &str) -> String {
    if !ready(model, "MOD_DIRECT_GIVE") {
        return "Giving weapons is not available yet".into();
    }
    if model.set("MOD_DIRECT_WEAPON", word).is_err()
        || model.set("MOD_DIRECT_GIVE", "give").is_err()
    {
        return format!("Could not give the {name}");
    }
    format!("Giving the {name}")
}

#[cfg(test)]
mod tests;
