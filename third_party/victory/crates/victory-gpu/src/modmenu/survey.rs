//! (El1xr) What the game says about weapons and vehicles, asked at runtime through its own query
//! natives (`VICTORY_TRAINER_EXTRAS=1`, trainer script `extra=survey weapons|vehicles`), plus
//! the per-weapon and player calls built on the answers: equip, armour, invisible.
//!
//! - Weapons: every candidate name ([`weapon_candidates`]: the nativedb weapon names, `WEAPON_<KIND>`
//!   for each kind a `WEAPONSPEC_<KIND>_DEFAULT` names, GTA V's classic names) is hashed (joaat)
//!   and asked IS_WEAPON_VALID; a valid one gets its group (GET_WEAPONTYPE_GROUP) and whether the
//!   player carries it (HAS_PED_GOT_WEAPON). With the weapon in hand (GET_CURRENT_PED_WEAPON) and
//!   the carried count (`_GET_CARRIED_WEAPONS`), written to `trainer_weapons.txt`.
//! - Vehicles: each listed model's class (GET_VEHICLE_CLASS_FROM_NAME) and the game's display
//!   label (GET_DISPLAY_NAME_FROM_VEHICLE_MODEL), written to `trainer_vehicle_classes.txt`.
//!
//! Queries run [`PER_TICK`] at a time on the input thread, through the native table's handlers.

use std::sync::Mutex;

use super::cheat::{self, joaat};
use super::names;
use super::teleport::{Native, player};

pub const IS_WEAPON_VALID: u64 = 0xa30c_cb4c_6c83_8ee9;
pub const GET_WEAPONTYPE_GROUP: u64 = 0xae66_00da_1235_eb35;
pub const HAS_PED_GOT_WEAPON: u64 = 0x770b_d743_7213_4fd0;
pub const GET_CURRENT_PED_WEAPON: u64 = 0x465f_e2ab_c578_1bb4;
pub const GET_CARRIED_WEAPONS: u64 = 0xd809_b4ab_263b_9f59;
pub const SET_CURRENT_PED_WEAPON: u64 = 0xab68_83f3_5209_6d4d;
pub const VEHICLE_CLASS_FROM_NAME: u64 = 0x295d_8be7_a354_5c70;
pub const DISPLAY_NAME_FROM_MODEL: u64 = 0x18e4_8fd3_0685_e9fa;
pub const SET_PED_ARMOUR: u64 = 0x3447_39aa_f8f2_9535;
pub const SET_ENTITY_VISIBLE: u64 = 0x37b2_7ed0_e86b_4b03;
pub const FULL_ARMOUR: u64 = 100;
pub const PER_TICK: usize = 64;
pub const WEAPONS_FILE: &str = "trainer_weapons.txt";
pub const CLASSES_FILE: &str = "trainer_vehicle_classes.txt";

const WEAPON_NAMES: &str = include_str!("names/weapons.txt");
/// GTA V's names: the first guess at how this game names its weapon types.
pub const CLASSIC: [&str; 24] = [
    "WEAPON_UNARMED",
    "WEAPON_KNIFE",
    "WEAPON_BAT",
    "WEAPON_PISTOL",
    "WEAPON_COMBATPISTOL",
    "WEAPON_PISTOL50",
    "WEAPON_REVOLVER",
    "WEAPON_MICROSMG",
    "WEAPON_SMG",
    "WEAPON_ASSAULTSMG",
    "WEAPON_ASSAULTRIFLE",
    "WEAPON_CARBINERIFLE",
    "WEAPON_ADVANCEDRIFLE",
    "WEAPON_MG",
    "WEAPON_COMBATMG",
    "WEAPON_PUMPSHOTGUN",
    "WEAPON_SAWNOFFSHOTGUN",
    "WEAPON_SNIPERRIFLE",
    "WEAPON_HEAVYSNIPER",
    "WEAPON_RPG",
    "WEAPON_GRENADELAUNCHER",
    "WEAPON_GRENADE",
    "WEAPON_MOLOTOV",
    "WEAPON_STUNGUN",
];

/// What the game counts as weapons but a menu does not offer: the animals' attacks.
pub const ANIMALS: [&str; 13] = [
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
    "SNAPPING_TURTLE",
    "WOLF",
];

/// Whether `name` (`WEAPON_<KIND>` or `WEAPONSPEC_<KIND>_<VARIANT>`) is an animal's.
pub fn is_animal(name: &str) -> bool {
    let kind = name
        .strip_prefix("WEAPONSPEC_")
        .or_else(|| name.strip_prefix("WEAPON_"))
        .unwrap_or(name);
    ANIMALS.iter().any(|a| {
        kind.strip_prefix(a)
            .is_some_and(|r| r.is_empty() || r.starts_with('_'))
    })
}

/// Every name tried, without repeats (by hash).
pub fn weapon_candidates() -> Vec<String> {
    let mut v: Vec<String> = CLASSIC.iter().map(|s| s.to_string()).collect();
    for n in WEAPON_NAMES
        .lines()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        v.push(n.to_string());
        if let Some(kind) = n
            .strip_prefix("WEAPONSPEC_")
            .and_then(|k| k.strip_suffix("_DEFAULT"))
        {
            v.push(format!("WEAPON_{kind}"));
            v.push(kind.to_string());
        }
    }
    let mut seen = std::collections::HashSet::new();
    v.retain(|n| seen.insert(joaat(n)));
    v
}

/// A weapon type the game says is valid.
#[derive(Clone, Debug, PartialEq)]
pub struct Weapon {
    pub hash: u32,
    pub name: String,
    pub group: u32,
    pub carried: bool,
}

/// A listed vehicle's class and the game's display label.
#[derive(Clone, Debug, PartialEq)]
pub struct VehicleInfo {
    pub key: u64,
    pub model: &'static str,
    pub class: u32,
    pub label: String,
}

/// GTA V's class names by number: this game's numbers are read, the names are a guess until the
/// survey's lists confirm them.
pub const CLASS_NAMES: [&str; 23] = [
    "Compact",
    "Sedan",
    "SUV",
    "Coupe",
    "Muscle",
    "Sports Classic",
    "Sports",
    "Super",
    "Motorcycle",
    "Off-road",
    "Industrial",
    "Utility",
    "Van",
    "Bicycle",
    "Boat",
    "Helicopter",
    "Plane",
    "Service",
    "Emergency",
    "Military",
    "Commercial",
    "Train",
    "Open Wheel",
];

pub fn class_name(c: u32) -> String {
    CLASS_NAMES
        .get(c as usize)
        .map_or_else(|| format!("Class {c}"), |s| s.to_string())
}

#[derive(Debug)]
enum Job {
    Weapons {
        names: Vec<String>,
        at: usize,
        valid: Vec<Weapon>,
    },
    Vehicles {
        at: usize,
        out: Vec<VehicleInfo>,
    },
    Equip(String),
    Armour,
    Invisible(bool),
}

struct State {
    job: Option<Job>,
    weapons: Vec<Weapon>,
    vehicles: Vec<VehicleInfo>,
    /// The weapon in hand and the carried count at the last weapon survey or equip.
    in_hand: Option<u32>,
    carried: Option<u64>,
}

static STATE: Mutex<State> = Mutex::new(State {
    job: None,
    weapons: Vec::new(),
    vehicles: Vec::new(),
    in_hand: None,
    carried: None,
});

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn start(j: Job) {
    let mut s = lock(&STATE);
    if s.job.is_some() {
        drop(s);
        return cheat::report(false, "a survey is still running");
    }
    s.job = Some(j);
}

/// Words from [`cheat::extra`]: `survey weapons`, `survey vehicles`, `equip <name>`, `armour`,
/// `invisible on|off`. Whether the word was one of these.
pub fn word(t: &str) -> bool {
    match t {
        "survey weapons" => start(Job::Weapons {
            names: weapon_candidates(),
            at: 0,
            valid: Vec::new(),
        }),
        "survey vehicles" => start(Job::Vehicles {
            at: 0,
            out: Vec::new(),
        }),
        "armour" | "armor" => start(Job::Armour),
        "invisible on" | "invisible" => start(Job::Invisible(true)),
        "invisible off" | "visible" => start(Job::Invisible(false)),
        _ => match t.strip_prefix("equip ") {
            Some(n) => start(Job::Equip(n.trim().to_string())),
            None => return false,
        },
    }
    true
}

/// The valid weapons the last survey found (modux: the Weapons menu's list).
pub fn weapons() -> Vec<Weapon> {
    lock(&STATE).weapons.clone()
}

/// The listed vehicles with their class and label, once surveyed (modux: Vehicles by class).
pub fn vehicles() -> Vec<VehicleInfo> {
    lock(&STATE).vehicles.clone()
}

/// The weapon in hand and how many weapons the player carries, as last read.
pub fn inventory() -> (Option<u32>, Option<u64>) {
    let s = lock(&STATE);
    (s.in_hand, s.carried)
}

fn cache(file: &str, text: &str) -> String {
    let path = super::rawcall::cache_file().map(|p| p.with_file_name(file));
    let wrote = path
        .as_ref()
        .is_some_and(|p| std::fs::write(p, text).is_ok());
    format!(
        "{} {}",
        if wrote {
            "written to"
        } else {
            "not written to"
        },
        path.map_or("?".into(), |p| p.display().to_string())
    )
}

pub fn in_hand(call: &mut Native, p: [u64; 2]) -> Option<u32> {
    let mut out = [0u32; 4];
    call(
        GET_CURRENT_PED_WEAPON,
        &[p[0], p[1], out.as_mut_ptr() as u64, 0, 0],
    )?;
    // SAFETY: ours and alive; the native wrote through the pointer.
    Some(unsafe { std::ptr::read_volatile(out.as_ptr()) })
}

/// A weapon by name, `0xhash`, or `?PART`: the first surveyed weapon not carried whose name
/// holds PART (any case), else the first that does.
pub fn resolve(list: &[Weapon], v: &str) -> u32 {
    if let Some(part) = v.strip_prefix('?') {
        let part = part.to_ascii_uppercase();
        let hit = |w: &&Weapon| w.name.to_ascii_uppercase().contains(&part);
        if let Some(w) = list
            .iter()
            .filter(hit)
            .find(|w| !w.carried)
            .or_else(|| list.iter().find(hit))
        {
            return w.hash;
        }
    }
    v.strip_prefix("0x")
        .and_then(|h| u32::from_str_radix(h, 16).ok())
        .unwrap_or_else(|| joaat(v))
}

/// Reads a NUL-terminated label the game returned, at most 64 bytes.
fn label(at: u64) -> String {
    if at < 0x10000 {
        return String::new();
    }
    super::vehicle::live_read(at as usize, 64)
        .map(|b| {
            b.iter()
                .take_while(|&&c| c != 0)
                .map(|&c| c as char)
                .collect()
        })
        .unwrap_or_default()
}

/// The game-thread step.
pub fn tick(call: &mut Native) {
    if !cheat::extras_enabled() {
        return;
    }
    let mut s = lock(&STATE);
    let Some(job) = s.job.take() else { return };
    let Some(p) = player(call) else {
        s.job = Some(job);
        return;
    };
    let mut line: Option<(bool, String)> = None;
    match job {
        Job::Weapons {
            names,
            mut at,
            mut valid,
        } => {
            for n in names
                .iter()
                .skip(at)
                .take(PER_TICK)
                .filter(|n| !is_animal(n))
            {
                let h = joaat(n);
                if call(IS_WEAPON_VALID, &[u64::from(h)]).is_some_and(|r| r[0] & 0xff != 0) {
                    let group =
                        call(GET_WEAPONTYPE_GROUP, &[u64::from(h)]).map_or(0, |r| r[0] as u32);
                    let carried = call(HAS_PED_GOT_WEAPON, &[p[0], p[1], u64::from(h), 0, 0])
                        .is_some_and(|r| r[0] & 0xff != 0);
                    valid.push(Weapon {
                        hash: h,
                        name: n.clone(),
                        group,
                        carried,
                    });
                }
            }
            at += PER_TICK;
            if at < names.len() {
                s.job = Some(Job::Weapons { names, at, valid });
            } else {
                let hand = in_hand(call, p);
                let count = call(GET_CARRIED_WEAPONS, &[p[0], p[1]]).map(|r| r[0]);
                let text: String = valid
                    .iter()
                    .map(|w| {
                        format!(
                            "{:08x} {:08x} {} {}\n",
                            w.hash,
                            w.group,
                            u8::from(w.carried),
                            w.name
                        )
                    })
                    .collect();
                let carried: Vec<&str> = valid
                    .iter()
                    .filter(|w| w.carried)
                    .map(|w| w.name.as_str())
                    .collect();
                let hand_name =
                    hand.and_then(|h| valid.iter().find(|w| w.hash == h).map(|w| w.name.clone()));
                line = Some((
                    !valid.is_empty(),
                    format!(
                        "weapon survey: {} of {} names valid; carried {carried:?}; in hand {hand:x?} {hand_name:?}; carried count {count:?}; {}",
                        valid.len(),
                        names.len(),
                        cache(WEAPONS_FILE, &text)
                    ),
                ));
                s.weapons = valid;
                s.in_hand = hand;
                s.carried = count;
            }
        }
        Job::Vehicles { mut at, mut out } => {
            for v in names::vehicles().iter().skip(at).take(PER_TICK) {
                let class =
                    call(VEHICLE_CLASS_FROM_NAME, &[v.key]).map_or(u32::MAX, |r| r[0] as u32);
                let l = call(DISPLAY_NAME_FROM_MODEL, &[v.key])
                    .map(|r| label(r[0]))
                    .unwrap_or_default();
                out.push(VehicleInfo {
                    key: v.key,
                    model: v.model,
                    class,
                    label: l,
                });
            }
            at += PER_TICK;
            if at < names::vehicles().len() {
                s.job = Some(Job::Vehicles { at, out });
            } else {
                let mut counts = std::collections::BTreeMap::new();
                for v in &out {
                    *counts.entry(v.class).or_insert(0) += 1;
                }
                let text: String = out
                    .iter()
                    .map(|v| format!("{:016x} {} {} {}\n", v.key, v.class, v.model, v.label))
                    .collect();
                let sample: Vec<String> = counts
                    .keys()
                    .map(|c| {
                        let names: Vec<&str> = out
                            .iter()
                            .filter(|v| v.class == *c)
                            .take(3)
                            .map(|v| v.model)
                            .collect();
                        format!("{c}={}x {names:?}", counts[c])
                    })
                    .collect();
                line = Some((
                    out.iter().any(|v| v.class != u32::MAX),
                    format!(
                        "vehicle survey: {} models; classes {}; {}",
                        out.len(),
                        sample.join(", "),
                        cache(CLASSES_FILE, &text)
                    ),
                ));
                s.vehicles = out;
            }
        }
        Job::Equip(n) => {
            // `?PART`: the first surveyed weapon matching PART that the player carries now.
            let carried_now = n.strip_prefix('?').and_then(|part| {
                let part = part.to_ascii_uppercase();
                s.weapons
                    .iter()
                    .filter(|w| w.name.to_ascii_uppercase().contains(&part))
                    .find(|w| {
                        call(HAS_PED_GOT_WEAPON, &[p[0], p[1], u64::from(w.hash), 0, 0])
                            .is_some_and(|r| r[0] & 0xff != 0)
                    })
                    .map(|w| w.hash)
            });
            let h = carried_now.unwrap_or_else(|| resolve(&s.weapons, &n));
            let valid = call(IS_WEAPON_VALID, &[u64::from(h)]).is_some_and(|r| r[0] & 0xff != 0);
            let had = call(HAS_PED_GOT_WEAPON, &[p[0], p[1], u64::from(h), 0, 0])
                .is_some_and(|r| r[0] & 0xff != 0);
            let r = call(
                SET_CURRENT_PED_WEAPON,
                &[p[0], p[1], u64::from(h), 1, 0, 0, 0, 0],
            );
            let hand = in_hand(call, p);
            s.in_hand = hand;
            line = Some((
                hand == Some(h),
                format!(
                    "equip {n} ({h:#010x}): valid {valid}, carried {had}, set {}, in hand now {hand:x?}",
                    if r.is_some() { "ran" } else { "not called" }
                ),
            ));
        }
        Job::Armour => {
            let r = call(SET_PED_ARMOUR, &[p[0], p[1], FULL_ARMOUR]);
            line = Some((
                r.is_some(),
                format!(
                    "armour {FULL_ARMOUR}: {}",
                    if r.is_some() { "set" } else { "not called" }
                ),
            ));
        }
        Job::Invisible(on) => {
            let r = call(SET_ENTITY_VISIBLE, &[p[0], p[1], u64::from(!on)]);
            line = Some((
                r.is_some(),
                format!(
                    "invisible {on}: {}",
                    if r.is_some() { "set" } else { "not called" }
                ),
            ));
        }
    }
    drop(s);
    if let Some((ok, l)) = line {
        tracing::info!("mod menu: {l}");
        cheat::report(ok, &l);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_are_unique_and_carry_the_classics_and_spec_kinds() {
        let c = weapon_candidates();
        let mut h: Vec<u32> = c.iter().map(|n| joaat(n)).collect();
        h.sort_unstable();
        h.dedup();
        assert_eq!(h.len(), c.len());
        assert!(c.iter().any(|n| n == "WEAPON_UNARMED"));
        assert!(c.iter().any(|n| n == "WEAPON_PISTOL_CIVILIAN"));
        assert!(c.iter().any(|n| n == "PISTOL_CIVILIAN"));
        assert!(c.len() > 700);
        assert!(is_animal("WEAPON_BEAR"));
        assert!(is_animal("WEAPONSPEC_SNAPPING_TURTLE_DEFAULT"));
        assert!(!is_animal("WEAPONSPEC_PISTOL_MILITARY_DEFAULT"));
        assert!(!is_animal("WEAPON_FOXTROT"));
    }

    #[test]
    fn words_start_jobs_and_others_are_left_alone() {
        assert!(!word("repair"));
        assert!(!word("fast run on"));
        assert_eq!(resolve(&[], "0x12345678"), 0x1234_5678);
        let list = [
            Weapon {
                hash: 1,
                name: "WEAPON_PISTOL_A".into(),
                group: 0,
                carried: true,
            },
            Weapon {
                hash: 2,
                name: "WEAPON_PISTOL_B".into(),
                group: 0,
                carried: false,
            },
        ];
        assert_eq!(resolve(&list, "?pistol"), 2);
        assert_eq!(resolve(&list, "?pistol_a"), 1);
        assert_eq!(resolve(&list, "?nothing"), joaat("?nothing"));
        assert_eq!(resolve(&[], "weapon_unarmed"), joaat("WEAPON_UNARMED"));
        assert_eq!(class_name(7), "Super");
        assert_eq!(class_name(40), "Class 40");
    }
}
