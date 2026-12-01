//! (El1xr) Spawn vehicle, Spawn ped and Give weapon through [`super::vmcall`] when
//! `VICTORY_TRAINER_VMCALL=1` hooked the script call; the rows keep their earlier paths otherwise.
//!
//! - Spawn vehicle: the game's vehicle create (`%ffffff01`) with the 12-cell setup block the
//!   game's own initializer leaves (model `+0x00`, -1 `+0x1c`, position `+0x20`, heading `+0x30`,
//!   bytes `+0x3a` and `+0x45` = 1, -1.0 `+0x54`), for the model picked in Vehicle model;
//! - Spawn ped: the game's ped wrapper (`native` `+0x18247`) for the model picked in Ped model;
//! - Give weapon: `_GIVE_WEAPON_COLLECTION_TO_PED` (player, collection, type `0x066532dd`), the
//!   synchronous give: a collection replaces what the player carries (a player carries about
//!   two guns), so the row gives one weapon set by name.
//!
//! Each runs on a script thread after its script call; the entity a create makes is followed by
//! the trainer's raw-call log (`vm task ...`).

use std::sync::Mutex;

use super::names::{self, Named};
use super::teleport::{Native, coords, pack, player, show};
use super::vmcall::{self, Job};
use super::{cheat, ped, pedspawn, vehicle};

pub const GIVE_COLLECTION: u64 = 0x338d_a2fb_7665_fb50;
pub const COLLECTION_TYPE: u64 = 0x0665_32dd;
/// The mission default collections the shipped scripts give (scripthook-vi nativedb names).
pub const COLLECTIONS: [(&str, u32); 6] = [
    ("pistol", 0x8db3_5c42),
    ("carbine", 0x17f4_910c),
    ("shotgun", 0x2eb5_fe5b),
    ("smg", 0x6484_b32e),
    ("rifle", 0xb718_0766),
    ("revolver", 0x4bd7_8a34),
];
/// Distances (metres) tried along the camera, then to the sides and behind, for ground near the
/// player's height: a car needs more room than a ped.
pub const CAR_STEPS: [f32; 4] = [6.0, 8.0, 5.0, 10.0];
pub const PED_STEPS: [f32; 4] = [3.0, 4.0, 2.5, 6.0];
/// Ground counts as land when it is this far below or above the player's feet at most (water:
/// the probe meets the sea floor further down).
pub const LAND_BELOW: f32 = 2.5;
pub const LAND_ABOVE: f32 = 1.5;
/// The probe starts this far over the feet: indoors it meets the floor, not the roof.
pub const PROBE_ABOVE: f32 = 1.5;
pub const CAR_LIFT: f32 = 0.6;
pub const PED_LIFT: f32 = 0.2;

/// The first spot with land under it: each distance in `steps` along `dir` (made level and unit),
/// then left, right and behind. `ground(x, y)` probes the ground height there.
pub fn land_spot(
    p: [f32; 3],
    dir: [f32; 2],
    steps: &[f32],
    mut ground: impl FnMut(f32, f32) -> Option<f32>,
) -> Option<[f32; 3]> {
    let n = (dir[0] * dir[0] + dir[1] * dir[1]).sqrt();
    let [dx, dy] = if n > 1e-3 {
        [dir[0] / n, dir[1] / n]
    } else {
        [1.0, 0.0]
    };
    for [ux, uy] in [[dx, dy], [-dy, dx], [dy, -dx], [-dx, -dy]] {
        for &d in steps {
            let (x, y) = (p[0] + ux * d, p[1] + uy * d);
            if let Some(g) = ground(x, y)
                && g >= p[2] - LAND_BELOW
                && g <= p[2] + LAND_ABOVE
            {
                return Some([x, y, g]);
            }
        }
    }
    None
}

/// What Spawn ped makes before a model is picked (spawned in game in part 27a).
pub const DEFAULT_PED: &str = "ie_allam_m_00";

/// Spawns go this far apart along the camera so two in a row do not overlap.
pub const VEHICLE_AHEAD: f32 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Want {
    Vehicle(u64),
    Ped(u64),
    Collection(u32),
}

static WANT: Mutex<Option<Want>> = Mutex::new(None);
static LAST: Mutex<String> = Mutex::new(String::new());
/// The outcome of the last spawn, for the trainer script's check (taken).
static RESULT: Mutex<Option<Result<String, String>>> = Mutex::new(None);

pub fn take_result() -> Option<Result<String, String>> {
    lock(&RESULT).take()
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn on() -> bool {
    vmcall::installed()
}

fn picked(list: &'static [Named], pick: &names::Pick) -> Option<&'static Named> {
    pick.picked(list).map(|(_, e)| e)
}

/// The Vehicle name row (`vehicle=` in the script): picks the named list's entry too.
pub fn vehicle_name_set(v: &str) {
    note_name(v);
    names::vehicle_set(v);
    vehicle::name_set(v);
}

/// A vehicle name the last Vehicle name set did not know: Spawn vehicle refuses until the next
/// known name (it would spawn the previous pick otherwise).
static NAME_MISS: Mutex<Option<String>> = Mutex::new(None);

fn note_name(v: &str) {
    let t = v.trim();
    let known = matches!(t, "prev" | "next") || names::find(names::vehicles(), t).is_some();
    *lock(&NAME_MISS) = (!known).then(|| t.to_string());
}

fn name_miss() -> Option<String> {
    lock(&NAME_MISS).clone()
}

/// The Get in vehicle row.
pub fn seat_set(v: &str) {
    if cheat::enabled() {
        return cheat::seat();
    }
    ped::seat_set(v);
}

pub fn god_set(v: &str) {
    if !cheat::enabled() {
        return super::stats::god_set(v);
    }
    match v.trim() {
        "on" | "1" | "true" => cheat::god(true),
        "off" | "0" | "false" => cheat::god(false),
        _ => {}
    }
}

pub fn god_get() -> String {
    direct_note().unwrap_or_else(super::stats::god_get)
}

pub fn wanted_set(v: &str) {
    if !cheat::enabled() {
        return super::stats::wanted_level_set(v);
    }
    if let Ok(n) = v.trim().parse::<u64>() {
        cheat::wanted(n);
    }
}

pub fn wanted_get() -> String {
    direct_note().unwrap_or_else(super::stats::wanted_level_get)
}

pub fn heal_set(v: &str) {
    if !cheat::enabled() {
        return super::stats::refill_set(v);
    }
    cheat::heal();
}

pub fn heal_get() -> String {
    direct_note().unwrap_or_else(super::stats::refill_get)
}

fn direct_note() -> Option<String> {
    cheat::enabled().then(cheat::note).filter(|n| !n.is_empty())
}

pub fn vehicle_set(v: &str) {
    if let Some(n) = name_miss().filter(|_| cheat::enabled() || on()) {
        let l = format!("no vehicle named {n} in this build (see the Vehicle model list)");
        *lock(&LAST) = l.clone();
        *lock(&RESULT) = Some(Err(l.clone()));
        if cheat::enabled() {
            cheat::fail(&l);
        }
        return;
    }
    if cheat::enabled() {
        *lock(&LAST) = match picked(names::vehicles(), &names::VEHICLE) {
            Some(e) => {
                cheat::spawn_vehicle(e.key, &e.label, false);
                format!("Spawning {}", e.label)
            }
            None => "Pick a model in Vehicle model first".into(),
        };
        return;
    }
    if !on() {
        return vehicle::spawn_set(v);
    }
    *lock(&RESULT) = None;
    *lock(&LAST) = match picked(names::vehicles(), &names::VEHICLE) {
        Some(e) => {
            *lock(&WANT) = Some(Want::Vehicle(e.key));
            format!("Spawning {}", e.label)
        }
        None => "Pick a model in Vehicle model first".into(),
    };
}

pub fn vehicle_get() -> String {
    if let Some(n) = direct_note() {
        return n;
    }
    if !on() {
        return vehicle::spawn_get();
    }
    let last = lock(&LAST).clone();
    if !last.is_empty() {
        return last;
    }
    picked(names::vehicles(), &names::VEHICLE)
        .map_or("Pick a model in Vehicle model first".into(), |e| {
            format!("Spawn {}", e.label)
        })
}

pub fn ped_set(v: &str) {
    if !on() {
        return pedspawn::spawn_set(v);
    }
    *lock(&RESULT) = None;
    if names::PED.picked(names::peds()).is_none() {
        names::PED.set(names::peds(), DEFAULT_PED);
    }
    *lock(&LAST) = match picked(names::peds(), &names::PED) {
        Some(e) => {
            *lock(&WANT) = Some(Want::Ped(e.key));
            format!("Spawning {}", e.label)
        }
        None => "Pick a model in Ped model first".into(),
    };
}

pub fn ped_get() -> String {
    if !on() {
        return pedspawn::spawn_get();
    }
    let last = lock(&LAST).clone();
    if !last.is_empty() {
        return last;
    }
    picked(names::peds(), &names::PED).map_or("Pick a model in Ped model first".into(), |e| {
        format!("Spawn {}", e.label)
    })
}

/// A weapon set by name (`pistol`, `carbine`, ...) or a `0x` collection hash.
pub fn collection(v: &str) -> Option<u32> {
    let v = v.trim();
    if let Some(h) = v.strip_prefix("0x") {
        return u32::from_str_radix(h, 16).ok();
    }
    COLLECTIONS
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(v))
        .map(|&(_, h)| h)
}

pub fn weapon_set(v: &str) {
    if cheat::enabled() {
        return cheat::give(v);
    }
    if !on() {
        return ped::weapon_set(v);
    }
    *lock(&LAST) = match collection(v) {
        Some(c) => {
            *lock(&WANT) = Some(Want::Collection(c));
            format!("Giving {}", v.trim())
        }
        None => format!("{}: want {}", v.trim(), names_list()),
    };
}

fn names_list() -> String {
    COLLECTIONS
        .iter()
        .map(|(n, _)| *n)
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn weapon_get() -> String {
    if cheat::enabled() {
        return direct_note()
            .unwrap_or_else(|| "pistol, smg, shotgun, carbine, rpg, all or 0x hash".into());
    }
    if !on() {
        return ped::weapon_get();
    }
    format!("{} or 0x hash", names_list())
}

/// The arguments of the vehicle create for `model` at `at`.
pub fn vehicle_args(model: u64, at: [f32; 3], heading: f32) -> Vec<u64> {
    let [xy, z] = pack(at);
    vec![
        model,
        0,
        0,
        0xffff_ffff << 32,
        xy,
        z,
        u64::from(heading.to_bits()),
        1 << 16,
        1 << 40,
        0,
        u64::from((-1.0f32).to_bits()) << 32,
        0,
        0,
    ]
}

/// The arguments of the ped wrapper for `model` at `at`.
pub fn ped_args(model: u64, at: [f32; 3], heading: f32) -> Vec<u64> {
    let [xy, z] = pack(at);
    vec![
        model,
        xy,
        z,
        u64::from(heading.to_bits()),
        0,
        0,
        1,
        0,
        0,
        0,
        1,
        0,
        0,
    ]
}

/// The game-thread step: logs what the hook did and the task it watches, then queues the wanted
/// job with the player's position now.
pub fn tick(call: &mut Native) {
    if !on() {
        return;
    }
    let (lines, returned) = vmcall::take();
    for l in lines {
        tracing::info!("mod menu: {l}");
        super::rawcall::note(Some(l), None);
    }
    super::rawcall::note(None, returned);
    let (line, made) = vmcall::poll();
    if let Some(line) = line {
        let at = made.and_then(|e| coords(call, e));
        tracing::info!(
            "mod menu: {line}{}",
            at.map_or_else(String::new, |p| format!(", entity at {}", show(p)))
        );
        if let Some(p) = at {
            *lock(&LAST) = format!("Spawned at {:.0} {:.0} {:.0}", p[0], p[1], p[2]);
            *lock(&RESULT) = Some(Ok(format!("spawned at {}", show(p))));
        }
    }
    super::rawcall::note(None, made);
    let Some(want) = *lock(&WANT) else { return };
    let Some(me) = player(call) else { return };
    let job = match want {
        Want::Collection(c) => super::native_entry(GIVE_COLLECTION).map(|entry| Job::Native {
            hash: GIVE_COLLECTION,
            entry,
            args: vec![me[0], me[1], u64::from(c), COLLECTION_TYPE],
        }),
        Want::Vehicle(m) | Want::Ped(m) => {
            let Some(p) = coords(call, me) else { return };
            let ahead = vehicle::in_view(p, vehicle::camera_forward());
            let dir = [ahead[0] - p[0], ahead[1] - p[1]];
            let car = matches!(want, Want::Vehicle(_));
            let steps: &[f32] = if car { &CAR_STEPS } else { &PED_STEPS };
            let spot = land_spot(p, dir, steps, |x, y| {
                super::jump::ground_z(call, x, y, p[2] + PROBE_ABOVE)
            });
            let at = match spot {
                Some(g) => [g[0], g[1], g[2] + if car { CAR_LIFT } else { PED_LIFT }],
                None if car => [
                    p[0] + dir[0] * VEHICLE_AHEAD,
                    p[1] + dir[1] * VEHICLE_AHEAD,
                    ahead[2],
                ],
                None => ahead,
            };
            tracing::info!(
                "mod menu: spawn spot {} ({})",
                show(at),
                if spot.is_some() {
                    "ground found"
                } else {
                    "no ground near: ahead"
                }
            );
            if car {
                Some(Job::Script {
                    offset: vmcall::VEHICLE,
                    args: vehicle_args(m, at, 0.0),
                })
            } else {
                Some(Job::Script {
                    offset: vmcall::PED_WRAPPER,
                    args: ped_args(m, at, 0.0),
                })
            }
        }
    };
    *lock(&WANT) = None;
    let line = match job
        .ok_or_else(|| "the give native is not in this build".to_string())
        .and_then(vmcall::queue)
    {
        Ok(()) => format!(
            "{want:x?} queued for the next script call at {}",
            coords(call, me).map_or("?".into(), show)
        ),
        Err(e) => format!("{want:x?} not queued: {e}"),
    };
    tracing::info!("mod menu: {line}");
    if line.contains("not queued") {
        *lock(&LAST) = "Busy: try again in a moment".into();
        *lock(&RESULT) = Some(Err(line.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spawn_spot_needs_land_near_the_players_height() {
        let p = [0.0, 0.0, 5.0];
        // Water ahead (the sea floor at -3), land to the left (y > 0).
        let ground = |_x: f32, y: f32| Some(if y > 1.0 { 5.2 } else { -3.0 });
        let at = land_spot(p, [1.0, 0.0], &PED_STEPS, ground).unwrap();
        assert!((at[0]).abs() < 1e-4 && (at[1] - 3.0).abs() < 1e-4, "{at:?}");
        assert!((at[2] - 5.2).abs() < 1e-4);
        assert_eq!(
            land_spot(p, [0.0, 2.0], &CAR_STEPS, |_, _| Some(5.0)),
            Some([0.0, 6.0, 5.0])
        );
        assert_eq!(land_spot(p, [1.0, 0.0], &CAR_STEPS, |_, _| None), None);
        assert_eq!(
            land_spot(p, [1.0, 0.0], &CAR_STEPS, |_, _| Some(9.0)),
            None,
            "a roof above"
        );
    }

    #[test]
    fn an_unknown_vehicle_name_is_remembered_and_a_known_one_clears_it() {
        note_name("sultanx");
        assert_eq!(name_miss().as_deref(), Some("sultanx"));
        note_name("sultan");
        assert_eq!(name_miss(), None);
        note_name("next");
        assert_eq!(name_miss(), None);
    }

    #[test]
    fn extras_refuse_at_once_without_their_switches() {
        cheat::extra("repair");
        let r = cheat::take_result().expect("an answer at once");
        assert!(r.unwrap_err().contains("VICTORY_TRAINER_EXTRAS"));
    }

    #[test]
    fn the_default_ped_is_listed() {
        assert!(names::find(names::peds(), DEFAULT_PED).is_some());
    }

    #[test]
    fn collections_by_name_or_hash() {
        assert_eq!(collection("Pistol"), Some(0x8db3_5c42));
        assert_eq!(collection(" carbine "), Some(0x17f4_910c));
        assert_eq!(collection("0x2eb5fe5b"), Some(0x2eb5_fe5b));
        assert_eq!(collection("bazooka"), None);
    }

    #[test]
    fn create_arguments_are_thirteen_cells_as_the_game_lays_them() {
        let v = vehicle_args(0xf5cc_db99_2ca0_bfd0, [1.0, 2.0, 3.0], 0.0);
        assert_eq!(v.len(), 13);
        assert_eq!(v[0], 0xf5cc_db99_2ca0_bfd0);
        assert_eq!([v[4], v[5]], pack([1.0, 2.0, 3.0]));
        assert_eq!(v[3], 0xffff_ffff_0000_0000);
        assert_eq!(v[10], 0xbf80_0000_0000_0000);
        let p = ped_args(0x6b13_b6b4_3f95_9856, [1.0, 2.0, 3.0], 0.0);
        assert_eq!(p.len(), 13);
        assert_eq!((p[6], p[10]), (1, 1));
    }
}
