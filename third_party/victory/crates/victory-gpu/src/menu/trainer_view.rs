//! (El1xr) The plain trainer, `VICTORY_MOD_MENU_PLAYER=1` (live, default off): the F8 trainer
//! drawn like the player menu, with short labels, one plain sentence a row, no hash codes, and
//! the finders grouped under one Set up tab. Only what is shown changes: [`Plain`] wraps the
//! trainer's model, hands every read, change and save to it unchanged, and with the switch on
//! gives the rows their plain labels and the finders their own tab.

use super::model::{Applied, Apply, Info, MenuModel, Preset, SetError};

/// `VICTORY_MOD_MENU_PLAYER=1`.
pub fn enabled() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_MOD_MENU_PLAYER");
    ON.get_bool()
}

/// The finders' tab.
pub const SET_UP: &str = "Set up";

/// The line over the Set up tab's rows.
pub const SET_UP_LINE: &str = "Run these once. They find the game functions the other tabs need and save \
     them for later starts. Find invincible lifts the player and drops them a few metres.";

/// The finders, in the Set up tab's order.
pub const SET_UP_ROWS: &[&str] = &[
    "MOD_FIND_ALL",
    "MOD_TP_FIND",
    "MOD_FIND_STATS",
    "MOD_GOD_FIND",
    "MOD_WEATHER_FIND",
    "MOD_VEHICLE_FIND",
    "MOD_PED_FIND",
    "MOD_CLOCK_FIND",
    "MOD_HEADING_FIND",
    "MOD_WEAPON_FIND",
    "MOD_SEAT_FIND",
];

/// (row, label, sentence) of every trainer row.
pub const COPY: &[(&str, &str, &str)] = &[
    ("MOD_CLOCK_HOUR", "Hour", "The hour on the in-game clock."),
    (
        "MOD_CLOCK_MINUTE",
        "Minute",
        "The minute on the in-game clock.",
    ),
    (
        "MOD_CLOCK_SET_HOUR",
        "Set hour",
        "Sets the clock to this hour once. Missions may change it back.",
    ),
    (
        "MOD_CLOCK_HOLD",
        "Hold hour",
        "Keeps the clock at this hour until you turn it off.",
    ),
    (
        "MOD_CLOCK_TIME",
        "Time",
        "The in-game time in hours and minutes.",
    ),
    (
        "MOD_CLOCK_SET_TIME",
        "Set time",
        "Sets the clock to this time once, written as hh:mm.",
    ),
    (
        "MOD_CLOCK_FREEZE",
        "Freeze clock",
        "Stops the clock where it is, so the sun stands still.",
    ),
    (
        "MOD_WEATHER_NOW",
        "Weather now",
        "The weather the game is moving to.",
    ),
    (
        "MOD_WEATHER",
        "Weather",
        "Changes the weather to the one you pick.",
    ),
    (
        "MOD_PLAYER_COORDS",
        "Position",
        "Where the player stands on the map, and how high.",
    ),
    (
        "MOD_PLAYER_PED",
        "Player",
        "Shows the trainer can see the player.",
    ),
    ("MOD_HEALTH", "Health", "The player's health now."),
    (
        "MOD_HEALTH_MAX",
        "Max health",
        "The most health the player can have.",
    ),
    (
        "MOD_HEALTH_REFILL",
        "Refill health",
        "Fills the player's health to the maximum.",
    ),
    (
        "MOD_GOD_MODE",
        "God mode",
        "Keeps the player from being hurt.",
    ),
    (
        "MOD_ARMOUR_REFILL",
        "Refill armour",
        "Gives the player full armour.",
    ),
    (
        "MOD_WANTED_CLEAR",
        "Clear wanted level",
        "Makes the police stop looking for you.",
    ),
    (
        "MOD_NEVER_WANTED",
        "Never wanted",
        "The police never come after you while this is on.",
    ),
    (
        "MOD_WANTED_NOW",
        "Wanted level",
        "How many stars the player has now.",
    ),
    (
        "MOD_WANTED_LEVEL",
        "Set wanted level",
        "Sets the stars once, from 0 to 5.",
    ),
    (
        "MOD_WANTED_HOLD",
        "Hold wanted level",
        "Keeps the stars at this level until you turn it off.",
    ),
    (
        "MOD_VEHICLE_SPAWN",
        "Spawn vehicle",
        "Puts the picked vehicle a few metres in front of the player.",
    ),
    (
        "MOD_VEHICLE_MODEL",
        "Vehicle",
        "Picks the vehicle to spawn. Left and right step through them.",
    ),
    (
        "MOD_VEHICLE_NAME",
        "Vehicle by name",
        "Picks the vehicle to spawn by its name.",
    ),
    (
        "MOD_RAW_CALL",
        "Raw call",
        "For testing only.",
    ),
    (
        "MOD_PED_SPAWN",
        "Spawn ped",
        "Puts a person a few metres from the player.",
    ),
    (
        "MOD_PED_MODEL",
        "Ped model",
        "Picks the person to spawn. Left and right step through them.",
    ),
    (
        "MOD_PED_FIND",
        "Find ped",
        "Finds how to spawn people: puts one next to you.",
    ),
    (
        "MOD_FIND_ALL",
        "Find all",
        "Runs every step below in turn and saves what they find.",
    ),
    (
        "MOD_TP_FIND",
        "Find teleport",
        "Finds how to move the player: moves you 3 m and back.",
    ),
    (
        "MOD_FIND_STATS",
        "Find health and wanted",
        "Finds how to set health, armour and the wanted level.",
    ),
    (
        "MOD_GOD_FIND",
        "Find invincible",
        "Finds god mode by dropping the player a few metres.",
    ),
    (
        "MOD_WEATHER_FIND",
        "Find weather",
        "Finds how to change the weather, then puts it back.",
    ),
    (
        "MOD_VEHICLE_FIND",
        "Find vehicle",
        "Finds how to spawn vehicles.",
    ),
    (
        "MOD_CLOCK_FIND",
        "Find clock pause",
        "Finds how to stop the clock.",
    ),
    (
        "MOD_HEADING_FIND",
        "Find heading",
        "Finds how to turn the player and read where they face.",
    ),
    (
        "MOD_WEAPON_FIND",
        "Find weapon",
        "Finds how to give weapons: hands you a pistol.",
    ),
    (
        "MOD_SEAT_FIND",
        "Find seat",
        "Finds how to put you in a vehicle; may spawn one.",
    ),
    (
        "MOD_HEADING",
        "Heading",
        "Turns you to face this many degrees.",
    ),
    (
        "MOD_WEAPON_GIVE",
        "Give weapon",
        "Gives you a weapon by name, or all of them.",
    ),
    (
        "MOD_SEAT",
        "Get in vehicle",
        "Puts you in the last vehicle spawned.",
    ),
    (
        "MOD_TP_NATIVE",
        "Teleport",
        "Whether teleport is set up. Find teleport on Set up does it.",
    ),
    ("MOD_DIRECT_GOD", "God mode", "Keeps you from being hurt."),
    ("MOD_DIRECT_HEAL", "Refill health", "Fills your health."),
    (
        "MOD_DIRECT_WANTED",
        "Wanted level",
        "Sets how many stars the police give you.",
    ),
    ("MOD_DIRECT_WEAPON", "Weapon", "The weapon Give weapon gives."),
    ("MOD_DIRECT_GIVE", "Give weapon", "Gives you the weapon picked above."),
    ("MOD_DIRECT_AMMO", "Refill ammo", "Fills the ammo of the weapon in your hand."),
    (
        "MOD_DIRECT_INFINITE",
        "Infinite ammo",
        "Your weapons never run out or reload while this is on.",
    ),
    ("MOD_DIRECT_FAST", "Fast run", "You run faster while this is on."),
    (
        "MOD_DIRECT_REPAIR",
        "Repair vehicle",
        "Fixes the vehicle you are in, else the last one spawned.",
    ),
    ("MOD_DIRECT_WEATHER", "Next weather", "Moves the weather on to the next kind."),
    (
        "MOD_DIRECT_NEVER",
        "Never wanted",
        "The police never come after you while this is on.",
    ),
    (
        "MOD_TP_JUMP",
        "Last jump",
        "What the last map marker, place, spot or vehicle jump did.",
    ),
    (
        "MOD_TP_WAYPOINT",
        "To map marker",
        "Takes you to the marker you set on the map, on the ground.",
    ),
    (
        "MOD_TP_PLACE",
        "Place",
        "The place Go to place takes you to.",
    ),
    (
        "MOD_TP_PLACE_GO",
        "Go to place",
        "Takes you to the place picked above.",
    ),
    (
        "MOD_TP_VEHICLE",
        "Into last vehicle",
        "Puts you in the last vehicle you used, or beside it.",
    ),
    (
        "MOD_TP_MARKER",
        "Set map marker",
        "Puts the map marker at the x,y,z written here.",
    ),
    (
        "MOD_TP_TO",
        "Teleport to",
        "Moves the player to the x,y,z written here.",
    ),
    (
        "MOD_TP_WHERE",
        "Where am I",
        "Writes where you stand to the log.",
    ),
    (
        "MOD_TP_LAST",
        "Last teleport",
        "What the last save or jump did.",
    ),
    (
        "MOD_SPOT_SAVE",
        "Save this spot",
        "Writes where you stand and the camera view to spots.txt.",
    ),
    (
        "MOD_SPOT_CAMERA",
        "Saved camera",
        "The camera of the last spot you saved.",
    ),
    (
        "MOD_SPOT_GO",
        "Go to saved spot",
        "Takes you back to a saved spot: its number, or last.",
    ),
    (
        "MOD_TP_SAVE_1",
        "Save spot 1",
        "Remembers where you stand as spot 1.",
    ),
    (
        "MOD_TP_SAVE_2",
        "Save spot 2",
        "Remembers where you stand as spot 2.",
    ),
    (
        "MOD_TP_SAVE_3",
        "Save spot 3",
        "Remembers where you stand as spot 3.",
    ),
    (
        "MOD_TP_GOTO_1",
        "Go to spot 1",
        "Moves the player to spot 1.",
    ),
    (
        "MOD_TP_GOTO_2",
        "Go to spot 2",
        "Moves the player to spot 2.",
    ),
    (
        "MOD_TP_GOTO_3",
        "Go to spot 3",
        "Moves the player to spot 3.",
    ),
    (
        "MOD_WORKING",
        "Working options",
        "How many options a game run has confirmed.",
    ),
    (
        "MOD_NATIVES",
        "Game functions",
        "How many game functions the trainer found at start.",
    ),
    (
        "MOD_TITLE_FPS",
        "Game frame rate",
        "The game's own frame rate: proves the trainer can reach it.",
    ),
    (
        "MOD_GET_SWEEP",
        "Getter sweep",
        "Logs values for mapping new options. Not needed for play.",
    ),
];

/// The marker of a row no game run has confirmed, in the trainer's own labels.
const UNVERIFIED: &str = " (unverified)";

/// The trainer's model, shown plainly while [`enabled`].
pub struct Plain {
    inner: Box<dyn MenuModel>,
    plain: Vec<Info>,
    untested: Vec<&'static str>,
}

impl Plain {
    pub fn new(inner: Box<dyn MenuModel>) -> Self {
        let infos = inner.infos();
        let setup = |i: &Info| SET_UP_ROWS.contains(&i.name);
        let mut plain: Vec<Info> = infos
            .iter()
            .filter(|i| !setup(i) && i.group != "Status")
            .copied()
            .collect();
        plain.extend(
            SET_UP_ROWS
                .iter()
                .filter_map(|n| infos.iter().find(|i| i.name == *n))
                .map(|i| Info {
                    group: SET_UP,
                    ..*i
                }),
        );
        plain.extend(
            infos
                .iter()
                .filter(|i| !setup(i) && i.group == "Status")
                .copied(),
        );
        for info in &mut plain {
            let copy = COPY.iter().find(|c| c.0 == info.name);
            info.label = copy.map_or(info.label.trim_end_matches(UNVERIFIED), |c| c.1);
            info.help = copy.map_or(info.help, |c| c.2);
        }
        let untested = infos
            .iter()
            .filter(|i| i.label.ends_with(UNVERIFIED))
            .map(|i| i.name)
            .collect();
        Plain {
            inner,
            plain,
            untested,
        }
    }

    /// Whether no game run has confirmed `name` yet.
    pub fn untested(&self, name: &str) -> bool {
        self.untested.contains(&name)
    }
}

impl MenuModel for Plain {
    fn infos(&self) -> &[Info] {
        if enabled() {
            &self.plain
        } else {
            self.inner.infos()
        }
    }
    fn get(&self, name: &str) -> Option<String> {
        self.inner.get(name)
    }
    fn launched(&self, name: &str) -> Option<String> {
        self.inner.launched(name)
    }
    fn apply_of(&self, name: &str) -> Apply {
        self.inner.apply_of(name)
    }
    fn set(&mut self, name: &str, value: &str) -> Result<Applied, SetError> {
        self.inner.set(name, value)
    }
    fn pending_restart(&self) -> Vec<&'static str> {
        self.inner.pending_restart()
    }
    fn save(&mut self) -> std::io::Result<()> {
        self.inner.save()
    }
    fn presets(&self) -> &[Preset] {
        self.inner.presets()
    }
    fn detail(&self, name: &str) -> Option<String> {
        if enabled() {
            return COPY.iter().find(|c| c.0 == name).map(|c| c.2.to_string());
        }
        self.inner.detail(name)
    }
    fn effective(&self, name: &str) -> Option<String> {
        self.inner.effective(name)
    }
    fn readout(&self, name: &str) -> Option<String> {
        self.inner.readout(name)
    }
    fn reset_target(&self, name: &str) -> Option<&'static str> {
        self.inner.reset_target(name)
    }
    fn title(&self) -> &'static str {
        self.inner.title()
    }
    fn supports_filter(&self) -> bool {
        self.inner.supports_filter()
    }
    fn supports_player(&self) -> bool {
        self.inner.supports_player()
    }
    fn plain(&self) -> bool {
        enabled()
    }
    fn quick(&self) -> bool {
        true
    }
    fn untested(&self, name: &str) -> bool {
        Plain::untested(self, name)
    }
}

/// A hash or handle as the trainer prints it: `0x` and 8 or more hex digits, or 16 or more.
fn hexy(word: &str) -> bool {
    let w = word.trim_matches(|c: char| matches!(c, '(' | ')' | ',' | ';' | ':'));
    let (prefixed, digits) = match w.strip_prefix("0x") {
        Some(d) => (true, d),
        None => (false, w),
    };
    digits.chars().all(|c| c.is_ascii_hexdigit())
        && (prefixed && digits.len() >= 8 || digits.len() >= 16)
}

/// The longest value shown, in characters: two lines of the value column.
pub const VALUE_CHARS: usize = 44;

/// What the plain trainer shows for `name`'s value `raw` (as the full menu would show it):
/// no hash codes (a friendly name, else "Vehicle 12 of 340"), plain words for the finders'
/// states, the first part of a long status.
pub fn plain_value(name: &str, raw: &str) -> String {
    // The full menu capitalises a choice's value: match the trainer's own words.
    let original = raw.trim();
    let mut c = raw.trim().chars();
    let lowered: String = c.next().map(|f| f.to_lowercase().chain(c).collect()).unwrap_or_default();
    let raw = lowered.as_str();
    if raw.contains("not found yet") {
        return "Run Set up first".into();
    }
    if raw == "off" && SET_UP_ROWS.contains(&name) {
        return "Not run".into();
    }
    let special = match name {
        "MOD_VEHICLE_MODEL" => vehicle_pick(raw).map(|v| keep_case(&v, original)),
        "MOD_VEHICLE_SPAWN" => vehicle_spawn(raw),
        "MOD_TP_NATIVE" if raw.split_whitespace().next().is_some_and(hexy) => Some("Ready".into()),
        "MOD_WEATHER_NOW" if hexy(raw) => Some("Unknown weather".into()),
        "MOD_PLAYER_PED" if hexy(raw) => Some("Found".into()),
        _ => None,
    };
    if let Some(v) = special {
        return v;
    }
    let words: Vec<&str> = raw.split_whitespace().collect();
    let mut kept: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < words.len() {
        match words[i] {
            "via" if words.get(i + 1).is_some_and(|w| hexy(w)) => i += 2,
            w if hexy(w) => i += 1,
            w => {
                kept.push(w);
                i += 1;
            }
        }
    }
    let mut v = kept.join(" ");
    if v.is_empty() {
        return if raw.is_empty() {
            "-".into()
        } else {
            "Ready".into()
        };
    }
    if v.chars().count() > VALUE_CHARS
        && let Some(cut) = v
            .char_indices()
            .skip(1)
            .find(|&(_, c)| matches!(c, ';' | ':' | '('))
            .map(|(k, _)| k)
    {
        v.truncate(cut);
        v = v.trim_end().to_string();
    }
    let mut c = v.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// The Vehicle row: `name (12/340)`, a hash name as `Vehicle 12 of 340`.
fn vehicle_pick(raw: &str) -> Option<String> {
    if raw == "registry not read yet" {
        return Some("Reading the vehicle list".into());
    }
    if let Some(n) = raw.split_once(" models:").map(|(n, _)| n) {
        return Some(format!("{n} vehicles: press to pick"));
    }
    let (label, rest) = raw.rsplit_once(" (")?;
    let (at, of) = rest.strip_suffix(')')?.split_once('/')?;
    Some(if hexy(label) {
        format!("Vehicle {at} of {of}")
    } else {
        format!("{label} ({at} of {of})")
    })
}

/// `v` with an upper-case first letter when `original` has one (`HVY Airtug` keeps its case).
fn keep_case(v: &str, original: &str) -> String {
    match (v.chars().next(), original.chars().next()) {
        (Some(a), Some(b)) if b.is_uppercase() && a.to_lowercase().eq(b.to_lowercase()) => {
            format!("{b}{}", &v[a.len_utf8()..])
        }
        _ => v.to_string(),
    }
}

/// The Spawn vehicle row: what was spawned, never its handle or the create native.
fn vehicle_spawn(raw: &str) -> Option<String> {
    if let Some(rest) = raw.strip_prefix("vehicle spawned ") {
        let name = rest.split_whitespace().next().unwrap_or("");
        return Some(if hexy(name) {
            "Spawned".into()
        } else {
            format!("Spawned {name}")
        });
    }
    if raw.starts_with("vehicle spawn failed") {
        return Some("Spawn failed: see the log".into());
    }
    if raw.starts_with("vehicle spawn: no player") {
        return Some("No player yet".into());
    }
    let (label, _) = raw.split_once(" via ")?;
    Some(if hexy(label) {
        "Ready".into()
    } else {
        label.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modmenu::model::{OPTIONS, Trainer};

    fn model() -> Plain {
        Plain::new(Box::new(Trainer::new(OPTIONS, Box::leak(Box::default()))))
    }

    /// Every row has plain copy: no switch names, no hash codes, no tags or ellipsis, short.
    #[test]
    fn every_row_has_plain_copy() {
        for o in OPTIONS {
            let (_, label, sentence) = COPY
                .iter()
                .find(|c| c.0 == o.info.name)
                .unwrap_or_else(|| panic!("{}", o.info.name));
            for t in [*label, *sentence] {
                assert!(
                    t.is_ascii()
                        && !t.contains("VICTORY_")
                        && !t.contains("0x")
                        && !t.contains("..."),
                    "{t}"
                );
                assert!(!t.contains("native") && !t.contains("unverified"), "{t}");
            }
            assert!(
                label.len() <= 24 && sentence.len() <= 76,
                "{label}: {sentence}"
            );
        }
        assert_eq!(COPY.len(), OPTIONS.len());
        assert!(!SET_UP_LINE.contains("..."));
    }

    /// With the switch the finders move to Set up (before Status), labels lose "(unverified)"
    /// and the rest keep their order; off, the trainer's own rows. Changes go to the trainer.
    #[test]
    fn finders_group_under_set_up_and_nothing_else_moves() {
        let _lock = super::super::model::registry_lock();
        let mut m = model();
        assert_eq!(m.infos().len(), OPTIONS.len());
        assert!(
            m.infos().iter().all(|i| i.group != SET_UP),
            "off: the trainer's own tabs"
        );
        victory_core::settings::set("VICTORY_MOD_MENU_PLAYER", "1").unwrap();
        let groups: Vec<&str> = m.infos().iter().fold(Vec::new(), |mut v, i| {
            if !v.contains(&i.group) {
                v.push(i.group);
            }
            v
        });
        assert_eq!(groups, ["World", "Player", "Teleport", SET_UP, "Status"]);
        let setup: Vec<&str> = m
            .infos()
            .iter()
            .filter(|i| i.group == SET_UP)
            .map(|i| i.name)
            .collect();
        assert_eq!(setup, SET_UP_ROWS);
        assert!(m.infos().iter().all(|i| !i.label.contains("unverified")));
        assert!(m.untested("MOD_GOD_MODE") && !m.untested("MOD_CLOCK_HOUR"));
        assert!(m.plain());
        assert_eq!(
            m.detail("MOD_CLOCK_HOUR").as_deref(),
            Some("The hour on the in-game clock.")
        );
        m.set("MOD_CLOCK_HOLD", "3").unwrap();
        assert_eq!(m.get("MOD_CLOCK_HOLD").as_deref(), Some("3"));
        m.set("MOD_CLOCK_HOLD", "off").unwrap();
        victory_core::settings::set("VICTORY_MOD_MENU_PLAYER", "").unwrap();
        assert!(!m.plain());
    }

    #[test]
    fn values_hide_hash_codes() {
        let v = plain_value;
        assert_eq!(
            v("MOD_VEHICLE_MODEL", "0x1a2b3c4d (12/340)"),
            "Vehicle 12 of 340"
        );
        assert_eq!(v("MOD_VEHICLE_MODEL", "adder (3/340)"), "adder (3 of 340)");
        assert_eq!(v("MOD_VEHICLE_MODEL", "HVY Airtug (3/327)"), "HVY Airtug (3 of 327)");
        assert_eq!(
            v(
                "MOD_VEHICLE_MODEL",
                "340 models: press to pick (else the found one)"
            ),
            "340 vehicles: press to pick"
        );
        assert_eq!(
            v("MOD_VEHICLE_MODEL", "registry not read yet"),
            "Reading the vehicle list"
        );
        assert_eq!(
            v("MOD_VEHICLE_SPAWN", "0x1a2b3c4d via 0x00000000deadbeef"),
            "Ready"
        );
        assert_eq!(
            v("MOD_VEHICLE_SPAWN", "adder via 0x00000000deadbeef"),
            "adder"
        );
        assert_eq!(
            v(
                "MOD_VEHICLE_SPAWN",
                "vehicle spawned 0x1a2b3c4d 00000000000000010000000000000002 at 1.0 2.0 3.0 (0.4 m from the spot)"
            ),
            "Spawned"
        );
        assert_eq!(
            v(
                "MOD_VEHICLE_SPAWN",
                "vehicle spawn not found yet: run Find vehicle"
            ),
            "Run Set up first"
        );
        assert_eq!(
            v("MOD_HEALTH_REFILL", "refill via 0x00000000deadbeef"),
            "Refill"
        );
        assert_eq!(v("MOD_WANTED_LEVEL", "0-5 via 0x00000000deadbeef"), "0-5");
        assert_eq!(v("MOD_WEATHER", "via 0x00000000deadbeef"), "Ready");
        assert_eq!(v("MOD_TP_NATIVE", "0x00000000deadbeef (4 slots)"), "Ready");
        assert_eq!(
            v("MOD_TP_NATIVE", "not found yet: run Find teleport"),
            "Run Set up first"
        );
        assert_eq!(
            v("MOD_PLAYER_PED", "00000000000000010000000000000002"),
            "Found"
        );
        assert_eq!(v("MOD_WEATHER_NOW", "0x1a2b3c4d"), "Unknown weather");
        assert_eq!(
            v(
                "MOD_WORKING",
                "7 of 38 confirmed in game; the rest say (unverified)"
            ),
            "7 of 38 confirmed in game"
        );
        assert_eq!(v("MOD_CLOCK_FREEZE", "off"), "Off");
        assert_eq!(v("MOD_TP_FIND", "Off"), "Not run");
        assert_eq!(v("MOD_VEHICLE_MODEL", "Registry not read yet"), "Reading the vehicle list");
        assert_eq!(v("MOD_VEHICLE_SPAWN", "Vehicle spawned sultan 0000000000000001000000000000000a at 1.0 2.0 3.0 (0.4 m from the spot)"), "Spawned sultan");
        assert_eq!(
            v("MOD_PLAYER_COORDS", "-12.5 340.0 31.2"),
            "-12.5 340.0 31.2"
        );
        assert_eq!(v("MOD_TP_LAST", ""), "-");
        for raw in ["teleport 0x00000000deadbeef tried", "ped 3/40; player 0/12"] {
            let out = v("MOD_FIND_STATS", raw);
            assert!(
                !out.contains("0x") && out.chars().count() <= VALUE_CHARS,
                "{out}"
            );
        }
    }
}
