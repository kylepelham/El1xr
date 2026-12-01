//! (El1xr) The menu v2's catalogue from the game side's survey ([`crate::modmenu::survey`]):
//! vehicles by GTA class with the most played classes and models first, and weapons by group
//! with plain names (`WEAPONSPEC_PISTOL_MILITARY_BURST` -> `Military pistol (burst)`).
//!
//! The survey's lists live in memory once it ran this launch, and in its cache files in
//! `%LOCALAPPDATA%\victory` (`trainer_vehicle_classes.txt`: `key class model label`;
//! `trainer_weapons.txt`: `hash group carried name`) from an earlier one. Animals and bare hands
//! are left out of the weapons. Pure functions here; [`super::v2_data`] feeds them.

/// Classes in the order the menu lists them: the ones players open most first. Numbers are
/// `GET_VEHICLE_CLASS` ids (GTA V's, measured the same in this game; 28 and 29 are new).
pub const CLASS_ORDER: [u32; 24] = [
    7, 6, 4, 8, 5, 3, 29, 9, 2, 1, 0, 15, 16, 14, 18, 19, 12, 11, 10, 20, 17, 13, 21, 22,
];

/// A class's name; 29 holds pickups only (declasse500, ganado, riata...).
pub fn class_name(c: u32) -> Option<&'static str> {
    const NAMES: [&str; 23] = [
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
    match c {
        29 => Some("Pickups"),
        _ => NAMES.get(c as usize).copied(),
    }
}

/// Models players reach for first (GTA V favourites that are in this game), each class's own
/// listed first in this order; the rest follow by name.
pub const POPULAR: &[&str] = &[
    "tempesta",
    "italirsx",
    "zorrusso",
    "emerus",
    "thrax",
    "furia",
    "vitello",
    "comet7",
    "elegy",
    "banshee",
    "sultan",
    "carbonizzare",
    "coquette4",
    "coquette",
    "growler",
    "neon",
    "paragon",
    "futo",
    "buffalo",
    "schafter3",
    "dominator",
    "gauntlet4",
    "ruiner",
    "phoenix",
    "buccaneer",
    "slamvan",
    "chino",
    "carbonrs",
    "double",
    "nightblade2",
    "sanchez",
    "manchez",
    "fcr",
    "lectro",
    "esskey",
    "infernus2",
    "cheetah2",
    "coquette2",
    "stanier55",
    "buzzard",
    "cargobob",
    "supervolito",
    "maverick",
    "swift",
    "valkyrie",
    "seasparrow",
    "volatus",
    "jet",
    "shamal",
    "dodo",
    "mallard",
    "duster",
    "speeder700gt",
    "squalo",
    "seashark",
    "dinghy",
    "tao",
    "marquis",
    "sandkingxt",
    "bison",
    "rebel",
    "caracara4x4",
    "kamacho",
    "riot",
    "ambulance",
];

fn rank(model: &str) -> usize {
    POPULAR
        .iter()
        .position(|p| *p == model)
        .unwrap_or(POPULAR.len())
}

/// One surveyed vehicle line: (key, class, model).
pub fn parse_class_line(line: &str) -> Option<(u64, u32, String)> {
    let mut f = line.split_whitespace();
    let key = u64::from_str_radix(f.next()?, 16).ok()?;
    let class = f.next()?.parse().ok()?;
    Some((key, class, f.next()?.to_string()))
}

/// The classes with vehicles, in [`CLASS_ORDER`] (then any other id), with their counts.
pub fn classes(of: &[Option<u32>]) -> Vec<(u32, usize)> {
    let mut ids: Vec<u32> = of.iter().flatten().copied().collect();
    ids.sort_by_key(|c| {
        (
            CLASS_ORDER
                .iter()
                .position(|o| o == c)
                .unwrap_or(CLASS_ORDER.len()),
            *c,
        )
    });
    ids.dedup();
    ids.into_iter()
        .map(|c| (c, of.iter().filter(|x| **x == Some(c)).count()))
        .collect()
}

/// Sorts `(model, label)` popular first, then by label.
pub fn popular_first<T>(items: &mut [T], key: impl Fn(&T) -> (&str, &str)) {
    items.sort_by(|a, b| {
        let (ma, la) = key(a);
        let (mb, lb) = key(b);
        (rank(ma), la.to_ascii_lowercase()).cmp(&(rank(mb), lb.to_ascii_lowercase()))
    });
}

/// The weapon groups the menu shows, each with the name prefixes it takes.
pub const GROUPS: [(&str, &[&str]); 11] = [
    ("Pistols", &["PISTOL"]),
    ("Revolvers", &["REVOLVER"]),
    ("SMGs", &["SMG"]),
    ("Rifles", &["AUTORIFLE", "TACRIFLE"]),
    ("Shotguns", &["SHOTGUN"]),
    ("Sniper rifles", &["SNIPER"]),
    ("Machine guns", &["HEAVY"]),
    ("Launchers", &["LAUNCHED"]),
    ("Throwables", &["THROWN"]),
    ("Melee", &["MELEE", "SPORTS"]),
    ("Tools", &["TOOL"]),
];

/// Names that are animals or bare hands, never offered.
const NOT_WEAPONS: [&str; 14] = [
    "UNARMED",
    "ALLIGATOR",
    "ANIMAL",
    "BEAR",
    "COUGAR",
    "COYOTE",
    "DEER",
    "FOX",
    "HORSE",
    "MUSKRAT",
    "SHARK",
    "SNAKE",
    "SNAPPING",
    "WOLF",
];

/// A weapon name split: (group index, kind words, variant words); `None` for animals and
/// anything outside [`GROUPS`].
pub fn split(name: &str) -> Option<(usize, Vec<String>, Option<String>)> {
    let (spec, rest) = match name.strip_prefix("WEAPONSPEC_") {
        Some(r) => (true, r),
        None => (false, name.strip_prefix("WEAPON_")?),
    };
    let parts: Vec<&str> = rest.split('_').collect();
    let prefix = *parts.first()?;
    if NOT_WEAPONS.contains(&prefix) {
        return None;
    }
    let group = GROUPS.iter().position(|(_, p)| p.contains(&prefix))?;
    let mut words: Vec<String> = parts[1..].iter().map(|s| s.to_string()).collect();
    let variant = if spec && words.len() > 1 {
        words.pop().filter(|v| v != "DEFAULT")
    } else {
        None
    };
    if spec && words.len() == 1 && parts.len() == 2 {
        return None;
    }
    Some((group, words, variant))
}

fn word(w: &str) -> String {
    match w {
        "PUMPACTION" => "pump-action".into(),
        "FIFTYCAL" => ".50 cal".into(),
        "COMBATPDW" => "combat PDW".into(),
        "COMBATMG" => "combat MG".into(),
        "GPMG" => "GPMG".into(),
        "RPG" => "RPG".into(),
        "SBS" => "SBS".into(),
        "COMPACTGL" => "compact grenade launcher".into(),
        "ADV" => "advanced".into(),
        "EDC" => "EDC".into(),
        "MALLETHAMMER" => "mallet".into(),
        "TOOLHAMMER" => "tool hammer".into(),
        "TORQUEWRENCH" => "torque wrench".into(),
        "POOLCUE" => "pool cue".into(),
        "DETECTOR" => "metal detector".into(),
        w if w.len() == 3 && w.starts_with('0') => w[1..].to_string(),
        w => w.to_ascii_lowercase(),
    }
}

/// The noun a group's kind words take after them (`Military` + `pistol`).
fn noun(prefix_group: usize, first: &str) -> &'static str {
    match (GROUPS[prefix_group].0, first) {
        ("Pistols", _) => " pistol",
        ("Revolvers", _) => " revolver",
        ("SMGs", _) => " SMG",
        ("Rifles", "CARBINE") => " rifle",
        ("Rifles", _) => " rifle",
        ("Shotguns", _) => " shotgun",
        ("Sniper rifles", _) => " sniper rifle",
        ("Launchers", "GRENADE") => " launcher",
        _ => "",
    }
}

/// The plain name of a weapon: `WEAPON_AUTORIFLE_ASSAULT` -> `Assault rifle`,
/// `WEAPONSPEC_MELEE_KNIFE_SWITCHBLADE` -> `Knife (switchblade)`.
pub fn plain(name: &str) -> Option<(usize, String)> {
    let (g, words, variant) = split(name)?;
    let base: Vec<String> = words.iter().map(|w| word(w)).collect();
    let mut s = format!(
        "{}{}",
        base.join(" "),
        noun(g, words.first().map_or("", String::as_str))
    );
    if let Some(v) = variant {
        s = format!("{s} ({})", word(&v));
    }
    let mut c = s.trim().chars();
    let s: String = c
        .next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default();
    (!s.is_empty()).then_some((g, s))
}

/// One surveyed weapon line: (hash, carried, name).
pub fn parse_weapon_line(line: &str) -> Option<(u32, bool, String)> {
    let mut f = line.split_whitespace();
    let hash = u32::from_str_radix(f.next()?, 16).ok()?;
    let _group = f.next()?;
    let carried = f.next()? == "1";
    Some((hash, carried, f.next()?.to_string()))
}

/// One line of the game's weapon item list: (hash, carried, label).
pub fn parse_item_line(line: &str) -> Option<(u32, bool, String)> {
    let (hash, rest) = line.trim().split_once(' ')?;
    let (carried, label) = rest.split_once(' ')?;
    let label = label.trim();
    Some((u32::from_str_radix(hash, 16).ok()?, carried == "1", label.to_string()))
        .filter(|_| !label.is_empty())
}

/// Whether an item label is the game's own name, not a stand-in (`WEAPON 117C38E9`).
pub fn real_label(label: &str) -> bool {
    !label.is_empty() && !label.starts_with("WEAPON ")
}

/// Which names the menu offers: the specs (what the player carries), and a type only where no
/// spec of that kind exists.
pub fn offered<'a>(names: &[&'a str]) -> Vec<&'a str> {
    names
        .iter()
        .copied()
        .filter(|n| split(n).is_some())
        .filter(|n| match n.strip_prefix("WEAPON_") {
            Some(kind) => !names.iter().any(|m| {
                m.strip_prefix("WEAPONSPEC_")
                    .is_some_and(|s| s.starts_with(kind) && s[kind.len()..].starts_with('_'))
            }),
            None => true,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weapon_names_read_plainly_and_animals_are_out() {
        let p = |n| plain(n).map(|(g, s)| (GROUPS[g].0, s));
        assert_eq!(
            p("WEAPON_AUTORIFLE_ASSAULT"),
            Some(("Rifles", "Assault rifle".into()))
        );
        assert_eq!(
            p("WEAPONSPEC_PISTOL_MILITARY_DEFAULT"),
            Some(("Pistols", "Military pistol".into()))
        );
        assert_eq!(
            p("WEAPONSPEC_PISTOL_MILITARY_BURST"),
            Some(("Pistols", "Military pistol (burst)".into()))
        );
        assert_eq!(
            p("WEAPONSPEC_MELEE_KNIFE_SWITCHBLADE"),
            Some(("Melee", "Knife (switchblade)".into()))
        );
        assert_eq!(
            p("WEAPONSPEC_MELEE_HAMMER_01A"),
            Some(("Melee", "Hammer (1A)".into()))
        );
        assert_eq!(
            p("WEAPON_SHOTGUN_PUMPACTION"),
            Some(("Shotguns", "Pump-action shotgun".into()))
        );
        assert_eq!(p("WEAPON_SMG_MICRO"), Some(("SMGs", "Micro SMG".into())));
        assert_eq!(p("WEAPON_LAUNCHED_RPG"), Some(("Launchers", "RPG".into())));
        assert_eq!(
            p("WEAPON_THROWN_MOLOTOV"),
            Some(("Throwables", "Molotov".into()))
        );
        for n in [
            "WEAPON_UNARMED",
            "WEAPON_HORSE",
            "WEAPONSPEC_DEER_DEFAULT",
            "WEAPON_SNAKE",
            "JUNK",
        ] {
            assert_eq!(plain(n), None, "{n}");
        }
    }

    #[test]
    fn specs_stand_for_their_kind() {
        let names = [
            "WEAPON_PISTOL_MILITARY",
            "WEAPONSPEC_PISTOL_MILITARY_DEFAULT",
            "WEAPONSPEC_PISTOL_MILITARY_BURST",
            "WEAPON_PISTOL_SERVICE",
            "WEAPON_BEAR",
        ];
        assert_eq!(
            offered(&names),
            [
                "WEAPONSPEC_PISTOL_MILITARY_DEFAULT",
                "WEAPONSPEC_PISTOL_MILITARY_BURST",
                "WEAPON_PISTOL_SERVICE"
            ]
        );
    }

    #[test]
    fn classes_come_most_played_first_and_models_popular_first() {
        let of = [Some(1), Some(7), Some(29), Some(7), None, Some(28), Some(4)];
        assert_eq!(classes(&of), [(7, 2), (4, 1), (29, 1), (1, 1), (28, 1)]);
        assert_eq!(class_name(29), Some("Pickups"));
        assert_eq!(class_name(28), None);
        let mut v = vec![
            ("vitello", "Vitello"),
            ("aaa", "Aaa"),
            ("tempesta", "Tempesta"),
            ("bbb", "Bbb"),
        ];
        popular_first(&mut v, |x| (x.0, x.1));
        assert_eq!(
            v.iter().map(|x| x.0).collect::<Vec<_>>(),
            ["tempesta", "vitello", "aaa", "bbb"]
        );
        assert_eq!(
            parse_class_line("4a107770fe63d53a 6 buffalo "),
            Some((0x4a10_7770_fe63_d53a, 6, "buffalo".into()))
        );
        assert_eq!(
            parse_weapon_line("362c337e 18d5fa97 1 WEAPONSPEC_PISTOL_MILITARY_DEFAULT"),
            Some((
                0x362c_337e,
                true,
                "WEAPONSPEC_PISTOL_MILITARY_DEFAULT".into()
            ))
        );
    }
}
