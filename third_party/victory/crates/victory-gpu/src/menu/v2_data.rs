//! (El1xr) What the F8 menu v2 ([`super::v2`]) lists and keeps: the vehicle and weapon catalogue
//! and the player's carried weapons, from the game side (`crate::modmenu`), and the player's own
//! favourites, recent spawns and spawn options, kept in
//! `%LOCALAPPDATA%\victory\trainer_menu.txt`.
//!
//! The catalogue is the interface agreed with the game side (modmenu ADDENDUM, 2026-11-30):
//! vehicles with their display name and GTA class id (`GET_VEHICLE_CLASS`), individual weapons by
//! group, and the carried inventory with its limit. Until that lands, vehicles come from the named
//! list with no class, weapons from the mission loadouts the game gives today, and the carried
//! weapons are unknown; the menu says so instead of guessing.

use std::sync::{Mutex, MutexGuard};

/// The GTA vehicle classes by `GET_VEHICLE_CLASS` id, in the game's order.
pub const CLASSES: [&str; 23] = [
    "Compacts",
    "Sedans",
    "SUVs",
    "Coupes",
    "Muscle",
    "Sports classics",
    "Sports",
    "Super",
    "Motorcycles",
    "Off-road",
    "Industrial",
    "Utility",
    "Vans",
    "Bicycles",
    "Boats",
    "Helicopters",
    "Planes",
    "Service",
    "Emergency",
    "Military",
    "Commercial",
    "Trains",
    "Open wheel",
];

/// The weapon groups in the order the menu lists them.
pub const GROUPS: [&str; 8] = [
    "Pistols",
    "SMGs",
    "Rifles",
    "Shotguns",
    "Snipers",
    "Heavy",
    "Melee",
    "Throwables",
];

/// One vehicle as the menu lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Vehicle {
    /// The model name the spawn row takes.
    pub model: &'static str,
    pub name: String,
    /// Index into [`CLASSES`], when the game side knows it.
    pub class: Option<u8>,
}

/// One weapon the menu can give.
#[derive(Clone, Debug, PartialEq)]
pub struct Weapon {
    /// What the give row takes (`MOD_DIRECT_WEAPON`).
    pub word: &'static str,
    pub name: &'static str,
    /// Index into [`GROUPS`].
    pub group: u8,
}

/// Every vehicle, sorted by name.
pub fn vehicles() -> Vec<Vehicle> {
    crate::modmenu::names::vehicles()
        .iter()
        .map(|n| Vehicle {
            model: n.model,
            name: n.label.clone(),
            class: None,
        })
        .collect()
}

/// The classes with a vehicle, in [`CLASSES`] order, with their counts.
pub fn classes(list: &[Vehicle]) -> Vec<(u8, usize)> {
    (0..CLASSES.len() as u8)
        .map(|c| (c, list.iter().filter(|v| v.class == Some(c)).count()))
        .filter(|&(_, n)| n > 0)
        .collect()
}

/// The weapons the game can give today: its mission loadouts, one a weapon kind.
pub fn weapons() -> Vec<Weapon> {
    const NAMES: [(&str, &str, u8); 10] = [
        ("pistol", "Pistol", 0),
        ("revolver", "Revolver", 0),
        ("compact", "Compact revolver", 0),
        ("smg", "Tactical SMG", 1),
        ("micro", "Micro SMG", 1),
        ("carbine", "Carbine rifle", 2),
        ("rifle", "Assault rifle", 2),
        ("shotgun", "Pump shotgun", 3),
        ("sniper", "Sniper rifle", 4),
        ("rocket", "Rocket launcher", 5),
    ];
    NAMES
        .iter()
        .filter(|(w, ..)| crate::modmenu::cheat::LOADOUTS.iter().any(|(k, _)| k == w))
        .map(|&(word, name, group)| Weapon { word, name, group })
        .collect()
}

/// What the player carries, when the game side can read it: names and the carry limit.
pub fn carried() -> Option<(Vec<String>, Option<u8>)> {
    None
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
                _ => {}
            }
        }
        p
    }

    pub fn format(&self) -> String {
        let mut out = vec![format!("inside {}", u8::from(self.inside))];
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
    fn weapons_have_groups_and_classes_list_only_filled_ones() {
        let w = weapons();
        assert!(w.iter().all(|w| usize::from(w.group) < GROUPS.len()));
        assert!(w.iter().any(|w| w.word == "pistol"));
        let list = vec![
            Vehicle {
                model: "a",
                name: "A".into(),
                class: Some(7),
            },
            Vehicle {
                model: "b",
                name: "B".into(),
                class: Some(7),
            },
            Vehicle {
                model: "c",
                name: "C".into(),
                class: Some(0),
            },
            Vehicle {
                model: "d",
                name: "D".into(),
                class: None,
            },
        ];
        assert_eq!(classes(&list), vec![(0, 1), (7, 2)]);
    }
}
