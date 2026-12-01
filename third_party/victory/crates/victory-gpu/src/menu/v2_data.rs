//! (El1xr) What the F8 menu v2 ([`super::v2`]) lists and keeps: the vehicle and weapon catalogue
//! and the player's carried weapons, from the game side (`crate::modmenu`), and the player's own
//! favourites, recent spawns and spawn options, kept in
//! `%LOCALAPPDATA%\victory\trainer_menu.txt`.
//!
//! The catalogue comes from the game side's survey ([`crate::modmenu::survey`], ordered and named
//! by [`super::v2_catalog`]): this launch's lists, else its cache files from an earlier launch.
//! With neither, opening Vehicles or Weapons asks for a survey once (it takes about a second)
//! and lists vehicles by name meanwhile.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard};

use super::v2_catalog as cat;
use crate::modmenu::{cheat, survey};

/// One vehicle as the menu lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Vehicle {
    /// The model name the spawn row takes.
    pub model: &'static str,
    pub name: String,
    /// The `GET_VEHICLE_CLASS` id, once surveyed.
    pub class: Option<u32>,
}

/// One weapon the menu lists.
#[derive(Clone, Debug, PartialEq)]
pub struct Weapon {
    /// The game's name (`WEAPONSPEC_PISTOL_MILITARY_DEFAULT`), what `give` and `equip` take.
    pub game: String,
    pub hash: u32,
    /// The game's own label ("Girardi ES9") when its item list has one, else a plain name.
    pub name: String,
    /// Index into [`cat::GROUPS`].
    pub group: usize,
    pub carried: bool,
}

/// Whether giving weapons works in this build: modmenu's weapons v3 (the game's inventory
/// functions) gave and equipped in game in r32 and r33 (prison, dock). The game refuses weapons
/// in Jason's neighbourhood; the toast says so.
pub const GIVE_WORKS: bool = true;

/// How many items the player may carry, Unarmed and tools included: modmenu r33 measured the
/// 10th refused.
pub const CARRY_LIMIT: Option<u64> = Some(9);

/// One weapon item of the game's registry (modmenu's `weapons` word): carried or not.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub hash: u32,
    pub label: String,
    pub carried: bool,
}

/// The game's weapon items: this launch's list, else the cache file of an earlier one.
pub fn items() -> Vec<Item> {
    let live = if cfg!(test) { Vec::new() } else { crate::modmenu::weapons::items() };
    if !live.is_empty() {
        return live
            .into_iter()
            .map(|i| Item { hash: i.hash, label: i.label, carried: i.carried })
            .collect();
    }
    cache_text(crate::modmenu::weapons::ITEMS_FILE)
        .unwrap_or_default()
        .lines()
        .filter_map(cat::parse_item_line)
        .map(|(hash, carried, label)| Item { hash, label, carried })
        .collect()
}

/// What the player carries, as the game's item list last read it: weapons first, tools, then
/// Unarmed last.
pub fn carried_items() -> Vec<Item> {
    let mut v: Vec<Item> = items().into_iter().filter(|i| i.carried).collect();
    let arms: std::collections::HashSet<u32> = weapons().into_iter().map(|w| w.hash).collect();
    v.sort_by_key(|i| (i.label == "Unarmed", !arms.contains(&i.hash), i.label.clone()));
    v.dedup_by_key(|i| i.hash);
    v
}

/// Whether the player carries as many items as the game allows.
pub fn full() -> bool {
    CARRY_LIMIT.is_some_and(|l| carried_items().len() as u64 >= l)
}

/// Asks the game for its weapon list with carried marks (modmenu's `weapons`, about a frame).
pub fn read_weapons() {
    if cheat::extras_enabled() {
        cheat::extra("weapons");
    }
}

#[cfg(test)]
thread_local! {
    /// Tests' stand-in for the cache files: (vehicle classes, weapons).
    pub static TEST_CACHE: std::cell::RefCell<(String, String, String)> = const {
        std::cell::RefCell::new((String::new(), String::new(), String::new()))
    };
}

fn cache_text(file: &str) -> Option<String> {
    if cfg!(test) {
        return test_cache(file);
    }
    let dir = crate::modmenu::found::file()?.parent()?.to_path_buf();
    std::fs::read_to_string(dir.join(file)).ok()
}

#[cfg(test)]
fn test_cache(file: &str) -> Option<String> {
    Some(TEST_CACHE.with(|c| {
        let c = c.borrow();
        match file {
            survey::CLASSES_FILE => c.0.clone(),
            crate::modmenu::weapons::ITEMS_FILE => c.2.clone(),
            _ => c.1.clone(),
        }
    }))
}

#[cfg(not(test))]
fn test_cache(_: &str) -> Option<String> {
    None
}

/// Asks for a survey once a launch, when the extras run.
fn ask_survey(what: &'static str, asked: &AtomicBool) {
    if cheat::extras_enabled() && !asked.swap(true, Relaxed) {
        cheat::extra(what);
    }
}

static ASKED_VEHICLES: AtomicBool = AtomicBool::new(false);
static ASKED_WEAPONS: AtomicBool = AtomicBool::new(false);

/// Every vehicle with its class when known, by name.
pub fn vehicles() -> Vec<Vehicle> {
    let mut classes: std::collections::HashMap<u64, u32> = survey::vehicles()
        .iter()
        .filter(|v| v.class != u32::MAX)
        .map(|v| (v.key, v.class))
        .collect();
    if classes.is_empty() {
        classes = cache_text(survey::CLASSES_FILE)
            .unwrap_or_default()
            .lines()
            .filter_map(cat::parse_class_line)
            .map(|(k, c, _)| (k, c))
            .collect();
    }
    if classes.is_empty() {
        ask_survey("survey vehicles", &ASKED_VEHICLES);
    }
    crate::modmenu::names::vehicles()
        .iter()
        .map(|n| Vehicle {
            model: n.model,
            name: n.label.clone(),
            class: classes.get(&n.key).copied(),
        })
        .collect()
}

/// The classes with a vehicle, most played first, with their counts.
pub fn classes(list: &[Vehicle]) -> Vec<(u32, usize)> {
    cat::classes(&list.iter().map(|v| v.class).collect::<Vec<_>>())
}

/// A class's title; a class the menu has no name for takes its one model's name.
pub fn class_title(c: u32, list: &[Vehicle]) -> String {
    if let Some(n) = cat::class_name(c) {
        return n.to_string();
    }
    let members: Vec<&Vehicle> = list.iter().filter(|v| v.class == Some(c)).collect();
    match members.as_slice() {
        [one] => one.name.clone(),
        _ => format!("Other ({})", members.len()),
    }
}

/// The vehicles of class `c`, popular first.
pub fn in_class(c: u32) -> Vec<Vehicle> {
    let mut v: Vec<Vehicle> = vehicles().into_iter().filter(|v| v.class == Some(c)).collect();
    cat::popular_first(&mut v, |x| (x.model, x.name.as_str()));
    v
}

/// The weapons the survey found, animals left out, by group then name.
pub fn weapons() -> Vec<Weapon> {
    let mut raw: Vec<(String, bool, u32)> = survey::weapons()
        .into_iter()
        .map(|w| (w.name, w.carried, w.hash))
        .collect();
    if raw.is_empty() {
        raw = cache_text(survey::WEAPONS_FILE)
            .unwrap_or_default()
            .lines()
            .filter_map(cat::parse_weapon_line)
            .map(|(h, c, n)| (n, c, h))
            .collect();
    }
    let labels: std::collections::HashMap<u32, Item> =
        items().into_iter().map(|i| (i.hash, i)).collect();
    if raw.is_empty() {
        ask_survey("survey weapons", &ASKED_WEAPONS);
    }
    let names: Vec<&str> = raw.iter().map(|(n, ..)| n.as_str()).collect();
    let offered = cat::offered(&names);
    let mut out: Vec<Weapon> = raw
        .iter()
        .filter(|(n, ..)| offered.contains(&n.as_str()))
        .filter_map(|(n, carried, hash)| {
            let item = labels.get(hash);
            cat::plain(n).map(|(group, plain)| Weapon {
                game: n.clone(),
                hash: *hash,
                name: item
                    .map(|i| i.label.clone())
                    .filter(|l| cat::real_label(l))
                    .unwrap_or(plain),
                group,
                carried: item.map_or(*carried, |i| i.carried),
            })
        })
        .collect();
    out.sort_by(|a, b| (a.group, &a.name, !a.carried).cmp(&(b.group, &b.name, !b.carried)));
    out.dedup_by(|b, a| a.group == b.group && a.name == b.name);
    out
}

/// The word that gives `game` (modmenu's weapons v3): `give` (it equips once given), or `swap`
/// to replace a carried one when the player chose to (GTA V's replace slot).
pub fn give_word(game: &str, replace: bool) -> String {
    format!("{} {game}", if replace { "swap" } else { "give" })
}

/// How many recent spawns are kept.
pub const RECENT: usize = 10;

/// The player's own lists and options.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prefs {
    pub favourites: Vec<String>,
    /// Most recent first.
    pub recent: Vec<String>,
    /// Spawn inside the vehicle (default on).
    pub inside: bool,
    /// The next spawn removes the previous one.
    pub replace: bool,
    /// Start the engine after a spawn.
    pub engine: bool,
    loaded: bool,
}

impl Prefs {
    pub fn parse(text: &str) -> Prefs {
        let mut p = Prefs {
            inside: true,
            loaded: true,
            ..Prefs::default()
        };
        for line in text.lines() {
            match line.trim().split_once(' ') {
                Some(("fav", m)) if !p.favourites.iter().any(|f| f == m) => {
                    p.favourites.push(m.to_string());
                }
                Some(("recent", m)) if p.recent.len() < RECENT => p.recent.push(m.to_string()),
                Some(("inside", v)) => p.inside = v.trim() != "0",
                Some(("replace", v)) => p.replace = v.trim() == "1",
                Some(("engine", v)) => p.engine = v.trim() == "1",
                _ => {}
            }
        }
        p
    }

    pub fn format(&self) -> String {
        let mut out = vec![
            format!("inside {}", u8::from(self.inside)),
            format!("replace {}", u8::from(self.replace)),
            format!("engine {}", u8::from(self.engine)),
        ];
        out.extend(self.favourites.iter().map(|f| format!("fav {f}")));
        out.extend(self.recent.iter().map(|r| format!("recent {r}")));
        out.join("\n")
    }

    /// Stars or unstars `model`; whether it is a favourite now.
    pub fn toggle_favourite(&mut self, model: &str) -> bool {
        if let Some(i) = self.favourites.iter().position(|f| f == model) {
            self.favourites.remove(i);
            false
        } else {
            self.favourites.push(model.to_string());
            true
        }
    }

    pub fn spawned(&mut self, model: &str) {
        self.recent.retain(|r| r != model);
        self.recent.insert(0, model.to_string());
        self.recent.truncate(RECENT);
    }
}

static PREFS: Mutex<Prefs> = Mutex::new(Prefs {
    favourites: Vec::new(),
    recent: Vec::new(),
    inside: true,
    replace: false,
    engine: false,
    loaded: false,
});

fn file() -> Option<std::path::PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|b| {
        std::path::PathBuf::from(b)
            .join("victory")
            .join("trainer_menu.txt")
    })
}

/// The prefs, read from the file the first time.
pub fn prefs() -> MutexGuard<'static, Prefs> {
    let mut p = PREFS.lock().unwrap_or_else(|e| e.into_inner());
    if !p.loaded {
        let text = file()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .unwrap_or_default();
        *p = Prefs::parse(&text);
    }
    p
}

/// Writes the prefs back.
pub fn keep(p: &Prefs) {
    if cfg!(test) {
        return;
    }
    let Some(f) = file() else { return };
    let r = f
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&f, p.format()));
    if let Err(e) = r {
        tracing::warn!("menu: favourites not kept in {} ({e})", f.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefs_round_trip_and_keep_ten_recent() {
        let mut p = Prefs::parse("");
        assert!(p.inside, "spawn inside by default");
        assert!(p.toggle_favourite("sultan"));
        assert!(p.toggle_favourite("airtug"));
        assert!(!p.toggle_favourite("sultan"));
        for i in 0..12 {
            p.spawned(&format!("car{i}"));
        }
        p.spawned("car5");
        assert_eq!(p.recent.len(), RECENT);
        assert_eq!(p.recent[0], "car5");
        p.inside = false;
        let q = Prefs::parse(&p.format());
        assert_eq!(
            (q.favourites, q.recent, q.inside),
            (p.favourites, p.recent, false)
        );
    }

    #[test]
    fn classes_have_titles_and_give_takes_a_slot_at_the_limit() {
        let v = |model: &'static str, class| Vehicle {
            model,
            name: model.to_uppercase(),
            class,
        };
        let list = vec![v("a", Some(7)), v("b", Some(7)), v("c", Some(28)), v("d", None)];
        assert_eq!(classes(&list), vec![(7, 2), (28, 1)]);
        assert_eq!(class_title(7, &list), "Super");
        assert_eq!(class_title(28, &list), "C", "named by its one model");
        assert_eq!(give_word("WEAPON_SMG_MICRO", false), "give WEAPON_SMG_MICRO", "give equips too");
        assert_eq!(give_word("X", true), "swap X", "modmenu's swap is the replace slot");
    }
}
