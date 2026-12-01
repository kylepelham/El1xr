//! (El1xr) `VICTORY_TRAINER_DIRECT=1` (default off): the trainer's vehicle spawn, weapon give,
//! god mode, wanted level and heal through the title's own cheat and inventory functions, called
//! on the title thread that reads input. Ported from MandyMenu (tsuremen2/MandyMenu, GPL-3.0,
//! author Tsuremen, `crates/victory-hle/src/modules/spawn.rs`), which follows XeMo's published
//! PS5 research; every address re-checked against our 1.0.2.1 image (see THIRD_PARTY.md).
//!
//! - Vehicle: REQUEST_MODEL's handler, a fixed [`LOAD_TIME`] to stream it in, then the cheat
//!   spawn (`+0x3011d30`, a 64-bit model key). The spawn deletes the vehicle the last one made
//!   (handle at `+0x6a93230`), so that handle is cleared first. The spawn's own callback stores
//!   the new vehicle's handle there: once it does, the vehicle is looked up (`+0x4dd0bd0`),
//!   given a script reference (`+0x2a6520`) and, when asked, the player is put in the driver's
//!   seat (SET_PED_INTO_VEHICLE, seat -1);
//! - weapon: the inventory give (`+0x4dd290`) the give natives reach, under the script lock,
//!   with the inventory's id swapped for the offline one its check accepts (`0xc0000001`) and
//!   put back by the give's first callback before the item is made;
//! - god mode / wanted / heal: SET_ENTITY_INVINCIBLE's and the wanted natives' handlers on the
//!   player's reference (`+0x5172940`), and the heal cheat (`+0x30119e0`).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::vehicle::{Read, live_read};
use super::vmcall::call;

pub const VAR: &str = "VICTORY_TRAINER_DIRECT";

pub const CHEAT_TABLE: usize = 0x63b_6d10;
/// Cheat table slots and the handlers they must point at (the image check).
pub const CHEAT_SLOTS: [(usize, usize); 5] = [
    (2, CHEAT_HEAL),
    (4, CHEAT_WANTED_DOWN),
    (6, CHEAT_WEATHER),
    (8, 0x301_3300),
    (15, 0x301_3470),
];
pub const SPAWN_VEHICLE: usize = 0x301_1d30;
pub const LAST_SPAWNED: usize = 0x6a9_3230;
pub const NO_HANDLE: u32 = 0x1_ffff;
pub const CHEAT_HEAL: usize = 0x301_19e0;
pub const CHEAT_WANTED_DOWN: usize = 0x301_1c00;
pub const PLAYER_REF: usize = 0x517_2940;
pub const PLAYER_PED: usize = 0xab5_6e38;
pub const SET_ENTITY_INVINCIBLE: usize = 0x3c1_4370;
pub const SET_PLAYER_WANTED_LEVEL: usize = 0x3e9_1db0;
pub const SET_MAX_WANTED_LEVEL: usize = 0x3e9_0b70;
pub const REQUEST_MODEL: usize = 0x446_1060;
pub const SET_PED_INTO_VEHICLE: usize = 0x4bf_8ea0;
pub const HANDLE_LOOKUP: usize = 0x4dd_0bd0;
pub const MAKE_REF: usize = 0x2a_6520;
pub const ENTITY_HANDLE: usize = 0x9c;
pub const GIVE: usize = 0x4d_d290;
pub const GIVE_FAILED: usize = 0xab3_cd80;
pub const GIVE_TABLE: usize = 0xaa5_52a8;
pub const INVENTORY_OF: usize = 0x50a_b0d0;
pub const INVENTORY_ID_OK: usize = 0x4d_d0a0;
pub const OFFLINE_ID: u32 = 0xc000_0001;
pub const SCRIPT_LOCK: usize = 0xaad_44e0;
pub const LOCK: usize = 0x4b40;
pub const UNLOCK: usize = 0x4d9_dab0;
pub const DRIVER: u64 = u64::MAX;
pub const LOAD_TIME: Duration = Duration::from_secs(3);
pub const SPAWN_WAIT: Duration = Duration::from_secs(10);

/// The first bytes of each function called, as in 1.0.2.1.
pub const REFILL_AMMO: usize = 0x4a8_ca20;
pub const INFINITE_AMMO_ALL: usize = 0x4a9_0bd0;
pub const INFINITE_CLIP: usize = 0x4a9_0c30;
pub const IS_PED_ARMED: usize = 0x4a8_9230;
/// IS_PED_ARMED's flags: any gun, melee or thrown.
pub const ARMED_ANY: u64 = 7;

pub const IS_MODEL_A_VEHICLE: usize = 0x446_0540;
pub const HAS_MODEL_LOADED: usize = 0x446_95e0;
pub const CLEAR_PLAYER_WANTED_LEVEL: usize = 0x3e8_3400;
pub const VEHICLE_PED_IS_USING: usize = 0x4bf_5050;
pub const SET_VEHICLE_FIXED: usize = 0x4a9_3300;
pub const MOVE_RATE: usize = 0x4bd_6370;
pub const CLEAR_MOVE_RATE: usize = 0x4bc_8270;
pub const CHEAT_WEATHER: usize = 0x301_1cb0;
/// How long the spawn waits for HAS_MODEL_LOADED before it spawns anyway. Called outside a
/// script, the model request does not show as loaded (r31: 12 s at the house and never true),
/// while the cheat spawn streams the model itself (r27e spawned after the fixed [`LOAD_TIME`]).
pub const LOAD_MAX: Duration = Duration::from_secs(6);

/// What a loading vehicle does now: wait, or spawn (saying whether the model showed as loaded).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadStep {
    Wait,
    Spawn { loaded: bool },
}

pub fn load_step(elapsed: Duration, loaded: impl FnOnce() -> bool) -> LoadStep {
    if elapsed < LOAD_TIME {
        return LoadStep::Wait;
    }
    match loaded() {
        true => LoadStep::Spawn { loaded: true },
        false if elapsed >= LOAD_MAX => LoadStep::Spawn { loaded: false },
        false => LoadStep::Wait,
    }
}
/// Fast run's move rate, and how often never wanted clears the wanted level (ticks).
pub const FAST_RATE: f32 = 1.45;
pub const NEVER_WANTED_TICKS: u32 = 15;
pub const MAX_WANTED: u64 = 5;
pub const EXTRAS_VAR: &str = "VICTORY_TRAINER_EXTRAS";

pub const PROLOGUES: [(usize, &[u8]); 25] = [
    (
        IS_MODEL_A_VEHICLE,
        &[0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x83, 0x79, 0x10, 0x00],
    ),
    (
        HAS_MODEL_LOADED,
        &[0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x83, 0x79, 0x10, 0x00],
    ),
    (
        CLEAR_PLAYER_WANTED_LEVEL,
        &[0x56, 0x48, 0x83, 0xec, 0x30, 0x83, 0x79, 0x10, 0x00],
    ),
    (
        VEHICLE_PED_IS_USING,
        &[0x56, 0x57, 0x48, 0x83, 0xec, 0x38, 0x83, 0x79, 0x10, 0x00],
    ),
    (
        SET_VEHICLE_FIXED,
        &[0x56, 0x57, 0x48, 0x83, 0xec, 0x38, 0x83, 0x79, 0x10, 0x00],
    ),
    (
        MOVE_RATE,
        &[0x56, 0x48, 0x83, 0xec, 0x40, 0xc5, 0xf8, 0x29, 0x74, 0x24],
    ),
    (
        CLEAR_MOVE_RATE,
        &[0x56, 0x48, 0x83, 0xec, 0x30, 0x83, 0x79, 0x10, 0x00],
    ),
    (
        REFILL_AMMO,
        &[0x56, 0x48, 0x83, 0xec, 0x30, 0x83, 0x79, 0x10, 0x00],
    ),
    (
        INFINITE_AMMO_ALL,
        &[0x56, 0x57, 0x48, 0x83, 0xec, 0x38, 0x83, 0x79, 0x10, 0x00],
    ),
    (
        INFINITE_CLIP,
        &[0x56, 0x57, 0x48, 0x83, 0xec, 0x38, 0x83, 0x79, 0x10, 0x00],
    ),
    (
        IS_PED_ARMED,
        &[0x56, 0x57, 0x48, 0x83, 0xec, 0x38, 0x83, 0x79, 0x10, 0x00],
    ),
    (
        SET_PED_INTO_VEHICLE,
        &[0x56, 0x48, 0x83, 0xec, 0x40, 0x83, 0x79, 0x10, 0x00],
    ),
    (
        SPAWN_VEHICLE,
        &[0x56, 0x48, 0x81, 0xec, 0xe0, 0x07, 0x00, 0x00],
    ),
    (CHEAT_HEAL, &[0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20]),
    (PLAYER_REF, &[0xc5, 0xf8, 0x57, 0xc0, 0x48, 0x89, 0xca]),
    (
        SET_ENTITY_INVINCIBLE,
        &[0x56, 0x57, 0x48, 0x83, 0xec, 0x38, 0x83, 0x79, 0x10, 0x00],
    ),
    (
        SET_PLAYER_WANTED_LEVEL,
        &[0x56, 0x48, 0x83, 0xec, 0x30, 0x83, 0x79, 0x10, 0x00],
    ),
    (
        SET_MAX_WANTED_LEVEL,
        &[0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x83, 0x79, 0x10, 0x00],
    ),
    (
        REQUEST_MODEL,
        &[0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x83, 0x79, 0x10, 0x00],
    ),
    (HANDLE_LOOKUP, &[0x89, 0xc8, 0x25, 0xff, 0xff, 0x01, 0x00]),
    (
        MAKE_REF,
        &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x38],
    ),
    (
        GIVE,
        &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54],
    ),
    (INVENTORY_OF, &[0x48, 0x83, 0xec, 0x28, 0xe8]),
    (
        INVENTORY_ID_OK,
        &[0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 0x01],
    ),
    (LOCK, &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53]),
];

/// The standard weapon presets (scripthook-vi nativedb `weapons.tsv`, CC BY 4.0): what the
/// Give weapon row takes by a word of its name.
pub const WEAPONS: [(&str, u32); 39] = [
    ("PISTOL_SERVICE", 0x6ad6_a697),
    ("PISTOL_CIVILIAN", 0xf98c_69fc),
    ("PISTOL_MILITARY", 0x5694_2ded),
    ("PISTOL_POLYMER", 0x25df_60b3),
    ("PISTOL_TACTICAL", 0xf54d_c2ea),
    ("REVOLVER_CIVILIAN", 0x4d96_2bb7),
    ("REVOLVER_COMPACT", 0xee6e_6e53),
    ("REVOLVER_HEAVY", 0x985d_9d85),
    ("SMG_ASSAULT", 0x24de_69e6),
    ("SMG_COMPACT", 0x10a5_12dc),
    ("SMG_MICRO", 0x09c2_3e69),
    ("SMG_TACTICAL", 0xb457_ddec),
    ("SHOTGUN_PUMPACTION", 0x097f_53ad),
    ("SHOTGUN_ASSAULT", 0xa506_58fc),
    ("SHOTGUN_DOUBLEBARREL", 0xcd59_c008),
    ("SHOTGUN_DOUBLE", 0x3e1d_1cf3),
    ("SHOTGUN_SEMIAUTO", 0x09ba_c92d),
    ("AUTORIFLE_CARBINE", 0xae11_dba5),
    ("AUTORIFLE_ASSAULT", 0xba18_80ba),
    ("AUTORIFLE_BULLPUP", 0x98ae_91c3),
    ("TACRIFLE_CARBINE", 0x5f99_671c),
    ("SNIPER_COUNTRY", 0x4161_4431),
    ("HEAVY_COMBATMG", 0x6367_19b7),
    ("HEAVY_GPMG", 0xbe77_6f6a),
    ("LAUNCHED_RPG", 0x48f1_a820),
    ("LAUNCHED_GRENADE", 0x087c_514f),
    ("LAUNCHED_COMPACTGL", 0xe079_f2a8),
    ("LAUNCHED_SPEARGUN", 0x85e9_9abe),
    ("THROWN_BOMB", 0xed91_b978),
    ("THROWN_FLASHBANG", 0xe3de_6b57),
    ("SPECIAL_STUNGUN", 0xa8dd_9075),
    ("MELEE_BATON", 0xcc57_d712),
    ("MELEE_CLUB", 0xa9b2_c65a),
    ("MELEE_KNUCKLE", 0xad58_b854),
    ("MELEE_MACHETE", 0x7582_8886),
    ("MELEE_POOLCUE", 0x523c_8dc6),
    ("SPORTS_GOLF_PUTTER", 0x2279_60ec),
    ("TOOL_FLASHLIGHT", 0xc508_a0ca),
    ("TOOL_FUELCAN", 0x3ad8_6e4d),
];
/// The give table holds loadouts, not weapons (27f: 569 items, 150 of them named `lo_*` by the
/// shipped scripts' hash literals, no weapon name among them). Give weapon's words, each the
/// mission default loadout the story scripts give the player (all in the 1.0.2.1 give table).
pub const LOADOUTS: [(&str, &str); 10] = [
    ("pistol", "lo_mission_default_pistol"),
    ("revolver", "lo_mission_default_revolver_civilian"),
    ("compact", "lo_mission_default_revolver_compact"),
    ("smg", "lo_mission_default_smg_tactical"),
    ("micro", "lo_mission_default_smg_micro"),
    ("shotgun", "lo_mission_default_shotgun_pump"),
    ("carbine", "lo_mission_default_carbine"),
    ("rifle", "lo_mission_default_assault"),
    ("sniper", "lo_coa_ship_sniper"),
    ("rocket", "lo_coa_helis_rocket"),
];
/// `all`: one after another, the pistol last so it is in hand.
pub const ALL_LOADOUTS: [&str; 5] = ["rocket", "sniper", "shotgun", "carbine", "pistol"];

/// What Give weapon "all" gives: one of each kind a player carries.
pub const ALL: [&str; 6] = [
    "PISTOL_SERVICE",
    "SMG_TACTICAL",
    "SHOTGUN_PUMPACTION",
    "AUTORIFLE_CARBINE",
    "SNIPER_COUNTRY",
    "LAUNCHED_RPG",
];

fn le(read: Read, at: usize, n: usize) -> Option<u64> {
    let b = read(at, n)?;
    (b.len() == n).then(|| b.iter().rev().fold(0u64, |v, &x| v << 8 | u64::from(x)))
}

/// A Live switch: read on every use, so a live request can turn it on.
pub fn enabled() -> bool {
    victory_core::settings::live_var("VICTORY_TRAINER_DIRECT").is_some_and(|v| v.trim() == "1")
}

/// Whether the image is the one the addresses are for: the cheat table points at the pinned
/// handlers and every function called starts as pinned.
pub fn check(read: Read, base: usize) -> Result<(), String> {
    for (slot, rva) in CHEAT_SLOTS {
        if le(read, base + CHEAT_TABLE + 8 * slot, 8) != Some((base + rva) as u64) {
            return Err(format!(
                "cheat table slot {slot} does not point at +{rva:#x}"
            ));
        }
    }
    for (rva, code) in PROLOGUES {
        if read(base + rva, code.len()).as_deref() != Some(code) {
            return Err(format!("+{rva:#x} is not as pinned"));
        }
    }
    Ok(())
}

/// Weapon presets for a word of their name (`pistol`, `smg_micro`, `rpg`), a `0x` hash or `all`.
pub fn weapons(v: &str) -> Vec<(&'static str, u32)> {
    let v = v.trim();
    if let Some(h) = v.strip_prefix("0x") {
        return u32::from_str_radix(h, 16)
            .map(|h| vec![("", h)])
            .unwrap_or_default();
    }
    let word = v.to_ascii_lowercase().replace([' ', '-'], "_");
    if word == "all" {
        return ALL_LOADOUTS
            .iter()
            .filter_map(|w| LOADOUTS.iter().find(|(k, _)| k == w))
            .map(|&(_, n)| (n, joaat(n)))
            .collect();
    }
    if let Some(&(_, n)) = LOADOUTS.iter().find(|(k, _)| *k == word) {
        return vec![(n, joaat(n))];
    }
    if v.eq_ignore_ascii_case("all") {
        return ALL
            .iter()
            .filter_map(|n| WEAPONS.iter().find(|(w, _)| w == n).copied())
            .collect();
    }
    let want = v.to_ascii_uppercase().replace([' ', '-'], "_");
    WEAPONS
        .iter()
        .find(|(n, _)| {
            *n == want || n.split('_').any(|p| p == want) || n.ends_with(&format!("_{want}"))
        })
        .copied()
        .into_iter()
        .collect()
}

#[derive(Debug)]
enum Phase {
    Idle,
    Loading {
        key: u64,
        label: String,
        seat: bool,
        since: Instant,
    },
    Spawning {
        label: String,
        seat: bool,
        since: Instant,
    },
    /// Made; [`super::place`] is placing it (outside this state's lock) before the seat.
    Placing {
        label: String,
        seat: bool,
        since: Instant,
        handle: u32,
        vehicle: [u64; 2],
        asked: Instant,
    },
}

#[derive(Debug)]
enum Want {
    Vehicle { key: u64, label: String, seat: bool },
    Seat,
    Weapons(Vec<(&'static str, u32)>),
    Refill,
    Infinite(bool),
    God(bool),
    Wanted(u64),
    Heal,
    Repair,
    NeverWanted(bool),
    FastRun(bool),
    NextWeather,
}

struct State {
    checked: Option<Result<usize, String>>,
    phase: Phase,
    wants: Vec<Want>,
    note: String,
    vehicle: Option<[u64; 2]>,
    /// The outcome of the last request, for the trainer script's check (taken).
    result: Option<Result<String, String>>,
    /// The give table was written to the log and [`GIVE_TABLE_FILE`].
    dumped: bool,
    never_wanted: bool,
    fast_run: bool,
    ticks: u32,
}

static STATE: Mutex<State> = Mutex::new(State {
    checked: None,
    phase: Phase::Idle,
    wants: Vec::new(),
    note: String::new(),
    vehicle: None,
    result: None,
    dumped: false,
    never_wanted: false,
    fast_run: false,
    ticks: 0,
});

fn done(s: &mut State, ok: bool, line: &str) {
    s.result = Some(if ok {
        Ok(line.to_string())
    } else {
        Err(line.to_string())
    });
}

/// Whether the last request has its outcome and nothing else is asked or under way (a vehicle
/// made and seated: the trainer script's vehicle step may end its wait).
pub fn settled() -> bool {
    let s = lock(&STATE);
    s.result.is_some() && s.wants.is_empty() && matches!(s.phase, Phase::Idle)
}

/// The outcome of the last request since it was made, once (the trainer script's check).
pub fn take_result() -> Option<Result<String, String>> {
    lock(&STATE).result.take()
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn want(w: Want) {
    let mut s = lock(&STATE);
    s.result = None;
    s.note = match &w {
        Want::Vehicle { label, .. } => format!("Loading {label}"),
        Want::Weapons(list) if list.is_empty() => "No such weapon".into(),
        Want::Weapons(_) => "Giving".into(),
        _ => "Working".into(),
    };
    s.wants.push(w);
}

/// Spawns `key` ahead of the player; `seat` puts the player in the driver's seat.
pub fn spawn_vehicle(key: u64, label: &str, seat: bool) {
    want(Want::Vehicle {
        key,
        label: label.to_string(),
        seat,
    });
}

/// Puts the player in the driver's seat of the last vehicle spawned here.
pub fn seat() {
    want(Want::Seat);
}

/// A weapon word or hash ([`weapons`]); `ammo` refills the weapon in hand, `infinite` /
/// `infinite off` turns infinite ammo (all weapons, no reloads) on or off.
pub fn give(v: &str) {
    let t = v.trim().to_ascii_lowercase();
    want(match t.as_str() {
        "ammo" | "refill" => Want::Refill,
        "infinite" | "infinite on" | "infinite ammo" => Want::Infinite(true),
        "infinite off" | "finite" => Want::Infinite(false),
        _ => Want::Weapons(weapons(v)),
    });
}

/// Refills the weapon in hand.
pub fn refill_ammo() {
    want(Want::Refill);
}

/// Infinite ammo for every weapon, with no reloads.
pub fn infinite_ammo(on: bool) {
    want(Want::Infinite(on));
}

pub fn god(on: bool) {
    want(Want::God(on));
}

pub fn wanted(level: u64) {
    want(Want::Wanted(level.min(6)));
}

pub fn heal() {
    want(Want::Heal);
}

/// Whether the image check passed (`None` before the first game tick ran it).
pub fn ready() -> Option<bool> {
    lock(&STATE).checked.as_ref().map(Result::is_ok)
}

/// `VICTORY_TRAINER_EXTRAS=1` (Live, with DIRECT): repair, never wanted, fast run, next weather.
pub fn extras_enabled() -> bool {
    enabled()
        && victory_core::settings::live_var("VICTORY_TRAINER_EXTRAS")
            .is_some_and(|v| v.trim() == "1")
}

/// Repairs the vehicle the player is in (or the last one spawned here) and heals the player.
pub fn repair() {
    want(Want::Repair);
}

/// Keeps the wanted level at 0 while on.
pub fn never_wanted(on: bool) {
    want(Want::NeverWanted(on));
}

/// The player runs [`FAST_RATE`] times as fast while on.
pub fn fast_run(on: bool) {
    want(Want::FastRun(on));
}

/// The game's next-weather cheat.
pub fn next_weather() {
    want(Want::NextWeather);
}

pub fn never_wanted_on() -> bool {
    lock(&STATE).never_wanted
}

pub fn fast_run_on() -> bool {
    lock(&STATE).fast_run
}

/// The extras by word (the trainer script's `extra=` step and a menu row): `repair`,
/// `never wanted on|off`, `fast run on|off`, `next weather`.
pub fn extra(v: &str) {
    let t = v.trim().to_ascii_lowercase().replace(['_', '-'], " ");
    if !extras_enabled() {
        return fail(&format!("{t}: needs {EXTRAS_VAR}=1 and {VAR}=1"));
    }
    lock(&STATE).result = None;
    let raw = v.trim();
    if super::weapons::word(&t, raw) {
        return;
    }
    if raw
        .get(..6)
        .is_some_and(|p| p.eq_ignore_ascii_case("equip "))
    {
        super::survey::word(&format!("equip {}", &raw[6..]));
        return;
    }
    if super::actions::word(&t, raw) {
        return;
    }
    match t.as_str() {
        "repair" | "fix" | "fix vehicle" => repair(),
        "never wanted on" | "never wanted" => never_wanted(true),
        "never wanted off" => never_wanted(false),
        "fast run on" | "fast run" => fast_run(true),
        "fast run off" => fast_run(false),
        "next weather" | "weather" => next_weather(),
        w if super::survey::word(w) => {}
        _ => fail(&format!("{t}: want {}", EXTRAS.join(", "))),
    }
}

pub const EXTRAS: &[&str] = &[
    "survey weapons",
    "survey vehicles",
    "inventory",
    "drop",
    "fill clip",
    "ammo max",
    "infinite clip on",
    "infinite clip off",
    "infinite ammo on",
    "infinite ammo off",
    "engine on",
    "road",
    "flip",
    "kill",
    "engine off",
    "replace spawn on",
    "replace spawn off",
    "armour",
    "invisible on",
    "invisible off",
    "repair",
    "never wanted on",
    "never wanted off",
    "fast run on",
    "fast run off",
    "next weather",
];

/// Ends a request at once with `line` (the rows say it, the script's check fails).
/// Ends the current request with `line` (from [`super::survey`]).
pub fn report(ok: bool, line: &str) {
    let mut s = lock(&STATE);
    s.note = line.to_string();
    done(&mut s, ok, line);
}

pub fn fail(line: &str) {
    let mut s = lock(&STATE);
    s.note = line.to_string();
    done(&mut s, false, line);
}

/// What the last request did, for the rows.
pub fn note() -> String {
    lock(&STATE).note.clone()
}

/// The last vehicle spawned here, as a script reference.
pub fn last_vehicle() -> Option<[u64; 2]> {
    lock(&STATE).vehicle
}

/// Calls a native handler of the image with `args`.
///
/// # Safety
/// `base + rva` is a checked handler; on a title thread.
unsafe fn native(base: usize, rva: usize, args: &[u64]) -> Result<[u64; 4], String> {
    // SAFETY: the caller's contract.
    unsafe { super::natives::invoke(base + rva, args) }.map_err(|e| e.describe(base))
}

/// The player's script reference.
///
/// # Safety
/// The checked image; on a title thread.
unsafe fn player_ref(base: usize) -> Result<[u64; 2], String> {
    if le(&live_read, base + PLAYER_PED, 8).unwrap_or(0) == 0 {
        return Err("no player yet".into());
    }
    let mut r = [0u64; 2];
    // SAFETY: the caller's contract; the function fills 16 bytes.
    unsafe { call(base + PLAYER_REF, &[r.as_mut_ptr() as u64]) }?;
    if r[0] == 0 {
        return Err("no player reference".into());
    }
    Ok(r)
}

/// The script reference of the vehicle with `handle`.
///
/// # Safety
/// The checked image; on a title thread.
unsafe fn vehicle_ref(base: usize, handle: u32) -> Result<[u64; 2], String> {
    // SAFETY: the caller's contract.
    let entity = unsafe { call(base + HANDLE_LOOKUP, &[u64::from(handle)]) }? as usize;
    if entity == 0 {
        return Err(format!("handle {handle:#x} names no entity"));
    }
    let mut r = [0u64; 2];
    // SAFETY: as above; the function fills 16 bytes.
    unsafe { call(base + MAKE_REF, &[entity as u64, r.as_mut_ptr() as u64, 2]) }?;
    if r[0] == 0 {
        return Err(format!("no reference for entity {entity:#x}"));
    }
    Ok(r)
}

/// Sets the wanted level. 0 clears it the way the game's scripts do (CLEAR_PLAYER_WANTED_LEVEL,
/// which also takes the stars off the HUD, then the level 0); the cap goes back to
/// [`MAX_WANTED`] unless never wanted holds it at 0.
///
/// # Safety
/// The checked image; on a title thread.
unsafe fn clear_or_set_wanted(
    base: usize,
    p: [u64; 2],
    level: u64,
    never: bool,
) -> Result<(), String> {
    // SAFETY: the caller's contract.
    unsafe {
        let cap = if never { 0 } else { MAX_WANTED.max(level) };
        native(base, SET_MAX_WANTED_LEVEL, &[cap])?;
        if level == 0 {
            native(base, CLEAR_PLAYER_WANTED_LEVEL, &[p[0], p[1]])?;
        }
        native(base, SET_PLAYER_WANTED_LEVEL, &[p[0], p[1], level])?;
    }
    Ok(())
}

/// Whether the player is armed, and the refill of the weapon in hand.
///
/// # Safety
/// The checked image; on a title thread.
unsafe fn armed_and_refill(base: usize) -> (Result<bool, String>, Result<bool, String>) {
    // SAFETY: the caller's contract.
    let p = unsafe { player_ref(base) };
    let armed = p.clone().and_then(|p| unsafe {
        native(base, IS_PED_ARMED, &[p[0], p[1], ARMED_ANY]).map(|r| r[0] & 0xff != 0)
    });
    let refilled = p.and_then(|p| unsafe {
        native(base, REFILL_AMMO, &[p[0], p[1]]).map(|r| r[0] & 0xff != 0)
    });
    (armed, refilled)
}

/// # Safety
/// The checked image; on a title thread.
unsafe fn put_in(base: usize, vehicle: [u64; 2]) -> String {
    // SAFETY: the caller's contract.
    match unsafe { player_ref(base) }.and_then(|p| unsafe {
        native(
            base,
            SET_PED_INTO_VEHICLE,
            &[p[0], p[1], vehicle[0], vehicle[1], DRIVER],
        )
    }) {
        Ok(_) => "in the driver's seat".into(),
        Err(e) => format!("not seated ({e})"),
    }
}

static PUT_BACK: Mutex<(usize, u32)> = Mutex::new((0, 0));

extern "C" fn nothing(_: usize, _: usize, _: usize) -> u64 {
    0
}

extern "C" fn put_id_back(_: usize, _: usize, _: usize) -> u64 {
    let (at, id) = *lock(&PUT_BACK);
    if at != 0 {
        // SAFETY: the address the give took the id from, in the title's inventory.
        unsafe { (at as *mut u32).write(id) };
    }
    0
}

/// The weapon names of scripthook-vi nativedb `weapons.tsv` (CC BY 4.0), `_DESC` rows left out:
/// what the give table's items are named by.
const WEAPON_NAMES: &str = include_str!("names/weapons.txt");
pub const GIVE_TABLE_FILE: &str = "trainer_give_table.txt";

pub fn joaat(s: &str) -> u32 {
    let mut h = 0u32;
    for b in s.bytes() {
        h = h.wrapping_add(u32::from(b.to_ascii_lowercase()));
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

/// Item names a weapon (`PISTOL_SERVICE`) may have in the give table, most likely first.
pub fn candidates(stem: &str) -> Vec<String> {
    let mut v = vec![
        format!("weapon_{}", stem.to_ascii_lowercase()),
        format!("WEAPONSPEC_{stem}_DEFAULT"),
        format!("WEAPONPRESET_{stem}_STANDARD"),
        stem.to_string(),
    ];
    let mid = format!("_{stem}_");
    v.extend(
        WEAPON_NAMES
            .lines()
            .filter(|n| n.contains(&mid))
            .map(str::to_string),
    );
    v
}

/// The give table's item for a weapon, by the first of its [`candidates`] in the table.
pub fn item_for(stem: &str, table: &[u32]) -> Option<(String, u32)> {
    candidates(stem)
        .into_iter()
        .map(|n| (joaat(&n), n))
        .find(|(h, _)| table.contains(h))
        .map(|(h, n)| (n, h))
}

/// Every name the give table's items may have: the weapon names and `weapon_<kind>` for each
/// kind a `WEAPONSPEC_<KIND>_DEFAULT` names.
fn known_names() -> Vec<String> {
    let mut v: Vec<String> = WEAPON_NAMES.lines().map(str::to_string).collect();
    v.extend(
        WEAPON_NAMES
            .lines()
            .filter_map(|n| n.strip_prefix("WEAPONSPEC_")?.strip_suffix("_DEFAULT"))
            .map(|k| format!("weapon_{}", k.to_ascii_lowercase())),
    );
    v
}

/// Writes the give table, named where a name is known, to [`GIVE_TABLE_FILE`]; a line for the log.
fn dump_give_table(table: &[u32]) -> String {
    let names: std::collections::HashMap<u32, String> =
        known_names().into_iter().map(|n| (joaat(&n), n)).collect();
    let text: String = table
        .iter()
        .map(|h| format!("{h:08x} {}\n", names.get(h).map_or("", String::as_str)))
        .collect();
    let named: Vec<&str> = table
        .iter()
        .filter_map(|h| names.get(h).map(String::as_str))
        .collect();
    let file = super::rawcall::cache_file().map(|p| p.with_file_name(GIVE_TABLE_FILE));
    let wrote = file.as_ref().map(|f| std::fs::write(f, &text).is_ok());
    format!(
        "give table: {} items, {} named (written {wrote:?} to {file:?}); named: {}",
        table.len(),
        named.len(),
        named.join(",")
    )
}

/// The hashes of the title's give table.
pub fn give_table(read: Read, base: usize) -> Vec<u32> {
    let rows = le(read, base + GIVE_TABLE, 8).unwrap_or(0) as usize;
    let n = le(read, base + GIVE_TABLE + 8, 2).unwrap_or(0) as usize;
    if rows == 0 || n > 0x10000 {
        return Vec::new();
    }
    (0..n)
        .filter_map(|i| le(read, rows + 24 * i, 4).map(|h| h as u32))
        .collect()
}

/// Gives the player `item`; a word for the log.
///
/// # Safety
/// The checked image; on a title thread.
unsafe fn give_one(base: usize, item: u32) -> String {
    #[repr(C, align(16))]
    struct Block([u8; 0xa0]);
    let read: Read = &live_read;
    let Some(ped) = le(read, base + PLAYER_PED, 8)
        .map(|p| p as usize)
        .filter(|&p| p != 0)
    else {
        return "no player yet".into();
    };
    let Some(handle) = le(read, ped + ENTITY_HANDLE, 4) else {
        return "no player handle".into();
    };
    // SAFETY: the caller's contract; each function is checked.
    unsafe {
        let component = match call(base + INVENTORY_OF, &[handle]) {
            Ok(c) if c != 0 => c as usize,
            Ok(_) => return "no inventory".into(),
            Err(e) => return format!("inventory faulted ({e})"),
        };
        let Some(read_id) = le(read, component, 8).and_then(|vt| le(read, vt as usize + 8, 8))
        else {
            return "inventory unreadable".into();
        };
        let id_ok =
            |c: usize| call(base + INVENTORY_ID_OK, &[c as u64]).is_ok_and(|r| r & 0xff != 0);
        let was_ok = id_ok(component);
        let seen = match call(read_id as usize, &[component as u64]) {
            Ok(v) => v as u32,
            Err(e) => return format!("inventory id faulted ({e})"),
        };
        let places: Vec<usize> = (0..0x200)
            .step_by(4)
            .map(|o| component + o)
            .filter(|&at| le(read, at, 4) == Some(u64::from(seen)))
            .collect();
        let spoof = !was_ok && places.len() == 1;
        if !was_ok && !spoof {
            return format!("inventory id {seen:#x} not found ({} places)", places.len());
        }
        let at = places.first().copied().unwrap_or(0);
        let mut blocks = [Block([0; 0xa0]), Block([0; 0xa0]), Block([0; 0xa0])];
        if spoof {
            *lock(&PUT_BACK) = (at, seen);
            let slots = blocks[0].0.as_mut_ptr().add(0x50) as *mut usize;
            slots.write(nothing as *const () as usize);
            slots.add(1).write(put_id_back as *const () as usize);
            slots.add(2).write(nothing as *const () as usize);
            (at as *mut u32).write(OFFLINE_ID);
            if !id_ok(component) {
                (at as *mut u32).write(seen);
                *lock(&PUT_BACK) = (0, 0);
                return "offline id not accepted".into();
            }
        }
        let mut out = 0u32;
        let lock_at = (base + SCRIPT_LOCK) as u64;
        let r = call(base + LOCK, &[lock_at]).and_then(|_| {
            let r = give_call(base, &mut out, ped, item, &mut blocks);
            let _ = call(base + UNLOCK, &[lock_at]);
            r
        });
        if spoof {
            (at as *mut u32).write(seen);
            *lock(&PUT_BACK) = (0, 0);
        }
        let failed = le(read, base + GIVE_FAILED, 4).unwrap_or(0) as u32;
        match r {
            Err(e) => format!("give faulted ({e})"),
            Ok(()) if out == failed || out == 0 => format!("not given ({out:#x})"),
            Ok(()) => format!(
                "given ({out:#x}{})",
                if spoof { ", offline id" } else { "" }
            ),
        }
    }
}

#[repr(C)]
struct GivePacket {
    f: usize,
    out: *mut u32,
    ped: usize,
    item: u64,
    blocks: [usize; 3],
}

std::arch::global_asm!(
    ".text",
    ".globl victory_mm_give9",
    ".p2align 4",
    // rcx: a GivePacket. Calls f(out, ped, item, 0, 0, 0, b0, b1, b2).
    "victory_mm_give9:",
    "push rbx",
    "sub rsp, 0x50",
    "mov rbx, rcx",
    "mov qword ptr [rsp + 0x20], 0",
    "mov qword ptr [rsp + 0x28], 0",
    "mov rax, [rbx + 0x20]",
    "mov [rsp + 0x30], rax",
    "mov rax, [rbx + 0x28]",
    "mov [rsp + 0x38], rax",
    "mov rax, [rbx + 0x30]",
    "mov [rsp + 0x40], rax",
    "mov rcx, [rbx + 0x08]",
    "mov rdx, [rbx + 0x10]",
    "mov r8, [rbx + 0x18]",
    "xor r9d, r9d",
    "call qword ptr [rbx]",
    "add rsp, 0x50",
    "pop rbx",
    "ret",
);

unsafe extern "C" {
    fn victory_mm_give9();
}

/// # Safety
/// The checked image; on a title thread, with the script lock held.
unsafe fn give_call<B>(
    base: usize,
    out: &mut u32,
    ped: usize,
    item: u32,
    blocks: &mut [B; 3],
) -> Result<(), String> {
    let mut p = GivePacket {
        f: base + GIVE,
        out,
        ped,
        item: u64::from(item),
        blocks: [
            (&raw mut blocks[0]) as usize,
            (&raw mut blocks[1]) as usize,
            (&raw mut blocks[2]) as usize,
        ],
    };
    let shim = victory_mm_give9 as *const () as usize;
    // SAFETY: the caller's contract; the shim reads the packet and calls the give.
    unsafe { super::guard::call(shim, (&raw mut p).cast()) }.map_err(|e| e.describe(base))
}

/// The game-thread step (the title thread that reads input).
/// How long a spawn waits for [`super::place`] (two placements and their upright checks).
pub const PLACE_MAX: Duration = Duration::from_secs(8);

/// A vehicle made (and placed): seats the player when asked and ends the request.
///
/// # Safety
/// On the title thread, the image checked.
#[allow(clippy::too_many_arguments)]
unsafe fn made(
    s: &mut State,
    base: usize,
    label: &str,
    seat: bool,
    since: Instant,
    h: u32,
    v: [u64; 2],
    log: &mut Vec<String>,
) {
    let seated = if seat {
        unsafe { put_in(base, v) }
    } else {
        String::new()
    };
    s.note = format!(
        "Spawned {label}{}",
        if seat {
            format!(", {seated}")
        } else {
            String::new()
        }
    );
    let line = format!(
        "vehicle {label}: made, handle {h:#x}, reference {:#x} {:#x} after {} ms {seated}",
        v[0],
        v[1],
        since.elapsed().as_millis()
    );
    let ok = !seat || line.contains("in the driver's seat");
    done(s, ok, &line);
    log.push(line);
}

pub fn tick() {
    if !enabled() {
        return;
    }
    let Some(base) = super::image_base() else {
        return;
    };
    let mut s = lock(&STATE);
    let checked = s
        .checked
        .get_or_insert_with(|| {
            let r = check(&live_read, base).map(|()| base);
            match &r {
                Ok(_) => tracing::info!(
                    "mod menu: direct calls on ({VAR}=1; MandyMenu's cheat and give functions, give table {} items)",
                    give_table(&live_read, base).len()
                ),
                Err(e) => tracing::warn!("mod menu: direct calls off: {e}"),
            }
            r
        })
        .clone();
    let Ok(base) = checked else {
        if !s.wants.is_empty() {
            s.wants.clear();
            s.note = "Not this game build".into();
        }
        return;
    };
    let mut log = Vec::new();
    // SAFETY: the checked image, on the title thread that reads input.
    unsafe {
        match std::mem::replace(&mut s.phase, Phase::Idle) {
            Phase::Loading {
                key,
                label,
                seat,
                since,
            } if load_step(since.elapsed(), || {
                native(base, HAS_MODEL_LOADED, &[key]).is_ok_and(|r| r[0] & 0xff != 0)
            }) == LoadStep::Wait =>
            {
                s.phase = Phase::Loading {
                    key,
                    label,
                    seat,
                    since,
                };
            }
            Phase::Loading {
                key,
                label,
                seat,
                since,
            } => {
                let loaded = native(base, HAS_MODEL_LOADED, &[key]).is_ok_and(|r| r[0] & 0xff != 0);
                log.push(format!(
                    "vehicle {label}: model {} after {} ms, cheat spawn",
                    if loaded {
                        "loaded"
                    } else {
                        "not shown as loaded (the spawn streams it)"
                    },
                    since.elapsed().as_millis()
                ));
                let at = (base + LAST_SPAWNED) as *mut u32;
                // Kept, the last handle makes the cheat spawn remove that vehicle first.
                if !super::actions::replace_spawn() {
                    at.write(at.read() | NO_HANDLE);
                }
                let r = call(base + SPAWN_VEHICLE, &[key]);
                log.push(format!(
                    "vehicle {label} ({key:#018x}): spawn {:?}",
                    r.map(|_| ())
                ));
                s.phase = Phase::Spawning {
                    label,
                    seat,
                    since: Instant::now(),
                };
            }
            Phase::Spawning { label, seat, since } => {
                let handle = (base + LAST_SPAWNED) as *const u32;
                let h = handle.read();
                if h & NO_HANDLE != NO_HANDLE {
                    match vehicle_ref(base, h) {
                        Ok(v) => {
                            s.vehicle = Some(v);
                            super::rawcall::note(None, Some(v));
                            match (super::place::on(), player_ref(base)) {
                                (true, Ok(p)) => {
                                    super::place::request(p, v);
                                    s.phase = Phase::Placing {
                                        label,
                                        seat,
                                        since,
                                        handle: h,
                                        vehicle: v,
                                        asked: Instant::now(),
                                    };
                                }
                                (on, p) => {
                                    if on && let Err(e) = p {
                                        log.push(format!("vehicle {label}: placement: {e}"));
                                    }
                                    made(&mut s, base, &label, seat, since, h, v, &mut log);
                                }
                            }
                        }
                        Err(e) => {
                            s.note = format!("Spawned {label}");
                            let line = format!("vehicle {label}: made, handle {h:#x}, {e}");
                            done(&mut s, !seat, &line);
                            log.push(line);
                        }
                    }
                } else if since.elapsed() > SPAWN_WAIT {
                    s.note = format!("{label} did not appear");
                    let l = format!("{label} did not appear");
                    done(&mut s, false, &l);
                    log.push(format!(
                        "vehicle {label}: no handle after {} s",
                        SPAWN_WAIT.as_secs()
                    ));
                } else {
                    s.phase = Phase::Spawning { label, seat, since };
                }
            }
            Phase::Placing {
                label,
                seat,
                since,
                handle,
                vehicle,
                asked,
            } => match super::place::take_done(vehicle) {
                Some(l) => {
                    log.push(format!("vehicle {label}: {l}"));
                    made(&mut s, base, &label, seat, since, handle, vehicle, &mut log);
                }
                None if asked.elapsed() > PLACE_MAX => {
                    log.push(format!(
                        "vehicle {label}: placement not done in {} s, seated where it is",
                        PLACE_MAX.as_secs()
                    ));
                    made(&mut s, base, &label, seat, since, handle, vehicle, &mut log);
                }
                None => {
                    s.phase = Phase::Placing {
                        label,
                        seat,
                        since,
                        handle,
                        vehicle,
                        asked,
                    }
                }
            },
            p => s.phase = p,
        }
        let wants = std::mem::take(&mut s.wants);
        for w in wants {
            match w {
                Want::Vehicle { key, label, seat } => {
                    if !matches!(s.phase, Phase::Idle) {
                        s.note = "Still spawning the last one".into();
                        done(&mut s, false, "still spawning the last one");
                        continue;
                    }
                    if !native(base, IS_MODEL_A_VEHICLE, &[key]).is_ok_and(|r| r[0] & 0xff != 0) {
                        let l = format!(
                            "vehicle {label} ({key:#018x}): not a vehicle model in this build, not spawned"
                        );
                        s.note = format!("{label} is not a vehicle here");
                        done(&mut s, false, &l);
                        log.push(l);
                        continue;
                    }
                    let r = native(base, REQUEST_MODEL, &[key, 0]);
                    if let Err(e) = &r {
                        let l =
                            format!("vehicle {label}: model request faulted ({e}), not spawned");
                        done(&mut s, false, &l);
                        log.push(l);
                        continue;
                    }
                    log.push(format!(
                        "vehicle {label} ({key:#018x}): model requested {:?}",
                        r.map(|_| ())
                    ));
                    s.phase = Phase::Loading {
                        key,
                        label,
                        seat,
                        since: Instant::now(),
                    };
                }
                Want::Seat => {
                    let last = s.vehicle;
                    let line = match (&mut s.phase, last) {
                        (
                            Phase::Loading { seat, .. }
                            | Phase::Spawning { seat, .. }
                            | Phase::Placing { seat, .. },
                            _,
                        ) => {
                            *seat = true;
                            "seat once the vehicle is made".into()
                        }
                        (_, Some(v)) => put_in(base, v),
                        (_, None) => "no vehicle spawned yet".into(),
                    };
                    if !line.starts_with("seat once") {
                        let ok = line.starts_with("in the driver");
                        done(&mut s, ok, &line);
                    }
                    s.note = line.clone();
                    log.push(format!("seat: {line}"));
                }
                Want::Weapons(list) => {
                    let table = give_table(&live_read, base);
                    if !s.dumped && !table.is_empty() {
                        s.dumped = true;
                        log.push(dump_give_table(&table));
                    }
                    let mut given = 0;
                    for (name, h) in &list {
                        let item = if name.is_empty() || name.starts_with("lo_") {
                            Some((format!("{h:#010x}"), *h))
                        } else {
                            item_for(name, &table)
                        };
                        let Some((item, ih)) = item else {
                            log.push(format!(
                                "weapon {name}: no item for it in the give table ({} items)",
                                table.len()
                            ));
                            continue;
                        };
                        let r = give_one(base, ih);
                        given += usize::from(r.starts_with("given"));
                        log.push(format!("weapon {name}: item {item} {ih:#010x}: {r}"));
                    }
                    let (armed, refilled) = armed_and_refill(base);
                    log.push(format!(
                        "weapons: armed {armed:?}, ammo refilled {refilled:?}"
                    ));
                    s.note = match list.len() {
                        0 => "No such weapon".into(),
                        n => format!("Gave {given} of {n}"),
                    };
                    let l = format!("weapons given {given} of {}; armed {armed:?}", list.len());
                    done(&mut s, given > 0 && armed == Ok(true), &l);
                }
                Want::Refill => {
                    let (armed, refilled) = armed_and_refill(base);
                    s.note = "Ammo refilled".into();
                    let l = format!("armed {armed:?}, refilled {refilled:?}");
                    done(&mut s, refilled.is_ok(), &l);
                    log.push(format!("ammo: armed {armed:?}, refilled {refilled:?}"));
                }
                Want::Infinite(on) => {
                    let r = player_ref(base).and_then(|p| {
                        native(base, INFINITE_AMMO_ALL, &[p[0], p[1], u64::from(on)])?;
                        native(base, INFINITE_CLIP, &[p[0], p[1], u64::from(on)])
                    });
                    s.note = format!("Infinite ammo {}", if on { "on" } else { "off" });
                    let l = format!("infinite ammo {on}: {:?}", r.as_ref().map(|_| ()));
                    done(&mut s, r.is_ok(), &l);
                    log.push(l);
                }
                Want::God(on) => {
                    let r = player_ref(base).and_then(|p| {
                        native(base, SET_ENTITY_INVINCIBLE, &[p[0], p[1], u64::from(on)])
                    });
                    s.note = format!("God mode {}", if on { "on" } else { "off" });
                    let l = format!("god mode {on}: {:?}", r.as_ref().map(|_| ()));
                    done(&mut s, r.is_ok(), &l);
                    log.push(l);
                }
                Want::Wanted(level) => {
                    let never = s.never_wanted;
                    let r =
                        player_ref(base).and_then(|p| clear_or_set_wanted(base, p, level, never));
                    s.note = format!("Wanted level {level}");
                    let l = format!("wanted {level}: {:?}", r.as_ref().map(|_| ()));
                    done(&mut s, r.is_ok(), &l);
                    log.push(l);
                }
                Want::Repair => {
                    let target = player_ref(base).and_then(|p| {
                        let r = native(base, VEHICLE_PED_IS_USING, &[p[0], p[1], 0])?;
                        Ok(if r[0] | r[1] != 0 {
                            Some([r[0], r[1]])
                        } else {
                            None
                        })
                    });
                    let vehicle = match target {
                        Ok(Some(v)) => Some(("the vehicle in use", v)),
                        _ => s.vehicle.map(|v| ("the last spawned vehicle", v)),
                    };
                    let healed = call(base + CHEAT_HEAL, &[]);
                    let fixed = vehicle
                        .map(|(what, v)| (what, native(base, SET_VEHICLE_FIXED, &[v[0], v[1]])));
                    let l = format!(
                        "repair: heal {:?}, {}",
                        healed.as_ref().map(|_| ()),
                        match &fixed {
                            Some((what, r)) => format!("{what} fixed {:?}", r.as_ref().map(|_| ())),
                            None => "no vehicle to fix".into(),
                        }
                    );
                    let ok = matches!(fixed, Some((_, Ok(_))));
                    s.note = if ok {
                        "Vehicle repaired".into()
                    } else {
                        "No vehicle to repair".into()
                    };
                    done(&mut s, ok, &l);
                    log.push(l);
                }
                Want::NeverWanted(on) => {
                    s.never_wanted = on;
                    let r = player_ref(base).and_then(|p| clear_or_set_wanted(base, p, 0, on));
                    let flag = if super::wanted::on() {
                        format!("; wanted component {:?}", super::wanted::apply(base, on))
                    } else {
                        String::new()
                    };
                    s.note = format!("Never wanted {}", if on { "on" } else { "off" });
                    let l = format!("never wanted {on}: {:?}{flag}", r.as_ref().map(|_| ()));
                    done(&mut s, r.is_ok(), &l);
                    log.push(l);
                }
                Want::FastRun(on) => {
                    s.fast_run = on;
                    let r = player_ref(base).and_then(|p| {
                        if on {
                            native(
                                base,
                                MOVE_RATE,
                                &[p[0], p[1], u64::from(FAST_RATE.to_bits())],
                            )
                        } else {
                            native(base, CLEAR_MOVE_RATE, &[p[0], p[1]])
                        }
                    });
                    s.note = format!("Fast run {}", if on { "on" } else { "off" });
                    let l = format!("fast run {on}: {:?}", r.as_ref().map(|_| ()));
                    done(&mut s, r.is_ok(), &l);
                    log.push(l);
                }
                Want::NextWeather => {
                    let r = call(base + CHEAT_WEATHER, &[]);
                    s.note = "Weather changed".into();
                    let l = format!("next weather: {:?}", r.as_ref().map(|_| ()));
                    done(&mut s, r.is_ok(), &l);
                    log.push(l);
                }
                Want::Heal => {
                    let r = call(base + CHEAT_HEAL, &[]);
                    s.note = "Healed".into();
                    let l = format!("heal: {:?}", r.as_ref().map(|_| ()));
                    done(&mut s, r.is_ok(), &l);
                    log.push(l);
                }
            }
        }
    }
    s.ticks = s.ticks.wrapping_add(1);
    let (never, fast, tick) = (s.never_wanted, s.fast_run, s.ticks);
    drop(s);
    if never || fast {
        // SAFETY: the checked image, on the title thread that reads input.
        unsafe {
            if let Ok(p) = player_ref(base) {
                if never && tick % NEVER_WANTED_TICKS == 0 {
                    let _ = clear_or_set_wanted(base, p, 0, true);
                    if super::wanted::on() {
                        match super::wanted::apply(base, true) {
                            // r33: the game clears the ignore-crimes flag again within a hold
                            // period, so its rewrite alone is not news; a cleared level is.
                            Ok(d) if !d.contains("level") && !d.contains("cap") => {}
                            r => log.push(format!("never wanted hold: {r:?}")),
                        }
                    }
                }
                if fast {
                    let _ = native(
                        base,
                        MOVE_RATE,
                        &[p[0], p[1], u64::from(FAST_RATE.to_bits())],
                    );
                }
            }
        }
    }
    for l in log {
        tracing::info!("mod menu: direct {l}");
        super::rawcall::note(Some(format!("direct {l}")), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vehicle_spawns_once_loaded_or_after_the_wait_even_when_never_shown_loaded() {
        let s = Duration::from_secs;
        assert_eq!(
            load_step(s(1), || panic!("not asked before LOAD_TIME")),
            LoadStep::Wait
        );
        assert_eq!(load_step(s(3), || true), LoadStep::Spawn { loaded: true });
        assert_eq!(load_step(s(4), || false), LoadStep::Wait);
        // r31: HAS_MODEL_LOADED never true outside a script; the spawn must still happen.
        assert_eq!(
            load_step(LOAD_MAX, || false),
            LoadStep::Spawn { loaded: false }
        );
        assert!(LOAD_MAX + SPAWN_WAIT < Duration::from_secs(20));
    }

    #[test]
    fn the_give_table_item_is_the_first_candidate_in_it() {
        assert_eq!(joaat("WEAPONPRESET_PISTOL_SERVICE_STANDARD"), 0x6ad6_a697);
        let spec = joaat("WEAPONSPEC_PISTOL_CIVILIAN_DEFAULT");
        let table = [1, spec, joaat("weapon_pistol_civilian")];
        assert_eq!(
            item_for("PISTOL_CIVILIAN", &table).unwrap().0,
            "weapon_pistol_civilian"
        );
        assert_eq!(
            item_for("PISTOL_CIVILIAN", &[spec]).unwrap(),
            ("WEAPONSPEC_PISTOL_CIVILIAN_DEFAULT".into(), spec)
        );
        assert_eq!(item_for("PISTOL_CIVILIAN", &[1, 2]), None);
        assert!(known_names().iter().any(|n| n == "weapon_melee_bat"));
        assert!(!WEAPON_NAMES.lines().any(|n| n.ends_with("_DESC")));
    }

    #[test]
    fn weapons_by_word_hash_or_all() {
        assert_eq!(
            weapons("pistol"),
            vec![("lo_mission_default_pistol", 0x8db3_5c42)]
        );
        assert_eq!(
            weapons("Carbine"),
            vec![("lo_mission_default_carbine", 0x17f4_910c)]
        );
        assert_eq!(weapons("all").last().unwrap().1, 0x8db3_5c42);
        for (_, n) in LOADOUTS {
            assert!(n.starts_with("lo_"));
        }
        assert_eq!(weapons("smg micro"), vec![("SMG_MICRO", 0x09c2_3e69)]);
        assert_eq!(weapons("RPG"), vec![("LAUNCHED_RPG", 0x48f1_a820)]);
        assert_eq!(weapons("0x25df60b3"), vec![("", 0x25df_60b3)]);
        assert_eq!(weapons("all").len(), ALL_LOADOUTS.len());
        assert!(weapons("bazooka").is_empty());
    }

    #[test]
    fn every_weapon_name_hashes_to_its_preset() {
        fn joaat(s: &str) -> u32 {
            let mut h = 0u32;
            for b in s.bytes() {
                h = h.wrapping_add(u32::from(b.to_ascii_lowercase()));
                h = h.wrapping_add(h << 10);
                h ^= h >> 6;
            }
            h = h.wrapping_add(h << 3);
            h ^= h >> 11;
            h.wrapping_add(h << 15)
        }
        for (n, h) in WEAPONS {
            assert_eq!(joaat(&format!("WEAPONPRESET_{n}_STANDARD")), h, "{n}");
        }
    }

    #[test]
    fn the_image_check_wants_the_cheat_table_and_prologues() {
        use std::collections::HashMap;
        let base = 0x1_4000_0000usize;
        let mut m: HashMap<usize, u8> = HashMap::new();
        for (slot, rva) in CHEAT_SLOTS {
            for (i, b) in ((base + rva) as u64).to_le_bytes().into_iter().enumerate() {
                m.insert(base + CHEAT_TABLE + 8 * slot + i, b);
            }
        }
        for (rva, code) in PROLOGUES {
            for (i, &b) in code.iter().enumerate() {
                m.insert(base + rva + i, b);
            }
        }
        let read = |at: usize, n: usize| {
            (at..at + n)
                .map(|a| m.get(&a).copied())
                .collect::<Option<Vec<u8>>>()
        };
        assert_eq!(check(&read, base), Ok(()));
        m.insert(base + GIVE, 0xcc);
        let read = |at: usize, n: usize| {
            (at..at + n)
                .map(|a| m.get(&a).copied())
                .collect::<Option<Vec<u8>>>()
        };
        assert!(check(&read, base).is_err());
    }
}
