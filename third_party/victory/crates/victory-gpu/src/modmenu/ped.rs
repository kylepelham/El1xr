//! (El1xr) Heading, weapons and the vehicle seat: three natives the trainer had no hash for, each
//! with an in-game finder over candidates picked offline by shape ([`candidates::SEAT`],
//! [`candidates::WEAPON_GIVE`]; the heading pair among the stats finder's own entity setters and
//! getters), the rows that use what they find, and the reads the trainer script's `state` line takes.
//!
//! - Find heading: the pair finder sets 137 through each float entity setter on the player and keeps
//!   the (setter, getter) pairs that read 137 back; then sets 400 through each pair's setter and
//!   keeps the first whose getter reads 40 (a heading wraps at 360, other floats do not).
//! - Find weapon: calls each give candidate as (player, `WEAPON_PISTOL`, 250 rounds, not hidden,
//!   in hand) and keeps the first under which an entity getter on the player turns to that hash:
//!   the getter is the selected-weapon read.
//! - Find seat: spawns a vehicle through Spawn vehicle when the trainer has none, then calls each
//!   seat candidate as (player, vehicle, -1, the driver's seat), waits [`SEAT_WAIT`] ticks and keeps
//!   the first under which the player stands within [`SEATED_M`] of the vehicle; after each miss the
//!   teleport native puts the player back where they stood.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use super::candidates;
use super::stats::{PairFind, Target, setter_args};
use super::teleport::{self, Native, coords, dist, player, show};
use super::vehicle;
use super::weather::joaat;

/// What Find heading sets first, then the wrap check's value and what it must read.
pub const HEADING_VALUE: i32 = 137;
pub const WRAP_SET: i32 = 400;
pub const WRAP_READ: f32 = 40.0;
/// The weapon Find weapon gives.
pub const TEST_WEAPON: &str = "WEAPON_PISTOL";
pub const AMMO: u64 = 250;
/// Ticks a seat try waits before reading where the player is, and how near counts as seated.
pub const SEAT_WAIT: u32 = 3;
pub const SEATED_M: f32 = 2.5;
/// Ticks Find seat waits for its own vehicle spawn.
pub const SPAWN_WAIT: u32 = 600;

/// `weapon=all`: RAGE weapon names (GTA V's); the give logs which the title took.
pub const WEAPONS: &[&str] = &[
    "WEAPON_PISTOL",
    "WEAPON_COMBATPISTOL",
    "WEAPON_SMG",
    "WEAPON_MICROSMG",
    "WEAPON_ASSAULTRIFLE",
    "WEAPON_CARBINERIFLE",
    "WEAPON_PUMPSHOTGUN",
    "WEAPON_SNIPERRIFLE",
    "WEAPON_GRENADE",
    "WEAPON_KNIFE",
    "WEAPON_BAT",
];

/// A weapon's hash from its name (`pistol` and `WEAPON_PISTOL` alike) or `0x` hash.
pub fn weapon_hash(v: &str) -> Option<u32> {
    let v = v.trim();
    if v.is_empty() {
        return None;
    }
    if let Some(h) = v.strip_prefix("0x") {
        return u32::from_str_radix(&h.replace('_', ""), 16).ok();
    }
    let up = v.to_ascii_uppercase();
    Some(joaat(&if up.starts_with("WEAPON_") {
        up
    } else {
        format!("WEAPON_{up}")
    }))
}

/// A weapon hash's name when it is one of [`WEAPONS`], else its hex.
pub fn weapon_name(h: u32) -> String {
    WEAPONS
        .iter()
        .find(|w| joaat(w) == h)
        .map_or_else(|| format!("{h:#010x}"), |w| w.to_string())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Heading: (setter, slots, float, getter).
static HEADING: Mutex<Option<(u64, usize, bool, u64)>> = Mutex::new(None);
/// Weapons: (give, selected-weapon getter).
static WEAPON: Mutex<Option<(u64, u64)>> = Mutex::new(None);
static SEAT: Mutex<Option<u64>> = Mutex::new(None);

pub fn heading_found() -> Option<(u64, usize, bool, u64)> {
    *lock(&HEADING)
}
pub fn weapon_found() -> Option<(u64, u64)> {
    *lock(&WEAPON)
}
pub fn seat_found() -> Option<u64> {
    *lock(&SEAT)
}
pub fn set_heading_found(s: u64, n: usize, f: bool, g: u64) {
    *lock(&HEADING) = Some((s, n, f, g));
}
pub fn set_weapon_found(give: u64, getter: u64) {
    *lock(&WEAPON) = Some((give, getter));
}
pub fn set_seat_found(h: u64) {
    *lock(&SEAT) = Some(h);
}

fn callable(h: u64) -> bool {
    super::may_call(h)
}

/// Whether a read after setting [`WRAP_SET`] is [`WRAP_READ`] in any 360-degree form (40, -320).
pub fn wraps_to_40(v: f32) -> bool {
    v.is_finite() && (v.rem_euclid(360.0) - WRAP_READ).abs() <= 1.0 && v.abs() < 360.0
}

/// Find heading.
pub struct HeadingFind {
    pairs: PairFind,
    wrap: usize,
    pub done: bool,
}

impl HeadingFind {
    pub fn new() -> Self {
        let setters = candidates::ENTITY_SETTERS
            .iter()
            .filter(|c| c.2 && callable(c.0))
            .map(|&(h, s, f)| (h, usize::from(s), f))
            .collect();
        let getters = candidates::ENTITY_GETTERS
            .iter()
            .copied()
            .filter(|&g| callable(g))
            .collect();
        Self {
            pairs: PairFind::new(Target::Ped, setters, getters, HEADING_VALUE),
            wrap: 0,
            done: false,
        }
    }

    pub fn status(&self) -> String {
        match (self.done, heading_found()) {
            (true, Some((s, _, _, g))) => format!("found {s:#018x} / {g:#018x}"),
            (true, None) => "found nothing".into(),
            _ if !self.pairs.done => self.pairs.status(),
            _ => format!("wrap check {}/{}", self.wrap + 1, self.pairs.pairs.len()),
        }
    }

    pub fn tick(&mut self, call: &mut Native, log: &mut dyn FnMut(String)) {
        if self.done {
            return;
        }
        if !self.pairs.done {
            self.pairs.tick(call, log);
            return;
        }
        let Some(&(s, g)) = self.pairs.pairs.get(self.wrap) else {
            log("heading find done: no pair wraps at 360".into());
            self.done = true;
            return;
        };
        self.wrap += 1;
        let Some(ped) = player(call) else { return };
        let Some((_, slots, float, _)) = self.pairs.setter(|a, b| a == s && b == g) else {
            return;
        };
        super::found::trying(Some(s));
        call(s, &setter_args(&ped, WRAP_SET, slots, float));
        let read = call(g, &ped).map(|r| f32::from_bits(r[0] as u32));
        let wraps = read.is_some_and(wraps_to_40);
        log(format!(
            "heading find wrap {s:#018x} / {g:#018x}: set {WRAP_SET}, reads {read:?}{}",
            if wraps { ": the heading" } else { "" }
        ));
        if wraps {
            set_heading_found(s, slots, float, g);
            self.done = true;
        }
    }
}

impl Default for HeadingFind {
    fn default() -> Self {
        Self::new()
    }
}

/// Find weapon.
pub struct WeaponFind {
    gives: Vec<u64>,
    getters: Vec<u64>,
    idx: usize,
    pub done: bool,
}

impl WeaponFind {
    pub fn new() -> Self {
        Self {
            gives: candidates::WEAPON_GIVE
                .iter()
                .copied()
                .filter(|&h| callable(h))
                .collect(),
            getters: candidates::ENTITY_GETTERS
                .iter()
                .copied()
                .filter(|&g| callable(g))
                .collect(),
            idx: 0,
            done: false,
        }
    }

    pub fn status(&self) -> String {
        match (self.done, weapon_found()) {
            (true, Some((h, g))) => format!("found {h:#018x} / {g:#018x}"),
            (true, None) => "found nothing".into(),
            _ => format!("try {}/{}", self.idx + 1, self.gives.len()),
        }
    }

    pub fn tick(&mut self, call: &mut Native, log: &mut dyn FnMut(String)) {
        if self.done {
            return;
        }
        let Some(&give) = self.gives.get(self.idx) else {
            log(format!("weapon find done: no candidate gave {TEST_WEAPON}"));
            self.done = true;
            return;
        };
        let Some(ped) = player(call) else { return };
        self.idx += 1;
        let want = joaat(TEST_WEAPON);
        let read = |call: &mut Native, g: u64| call(g, &ped).map(|r| r[0] as u32);
        let before: Vec<Option<u32>> = self.getters.iter().map(|&g| read(call, g)).collect();
        if self.idx == 1 {
            let unarmed = joaat("WEAPON_UNARMED");
            let reads: Vec<String> = self
                .getters
                .iter()
                .zip(&before)
                .filter(|(_, b)| **b == Some(unarmed))
                .map(|(g, _)| format!("{g:#018x}"))
                .collect();
            log(format!(
                "weapon find: getters reading WEAPON_UNARMED ({unarmed:#010x}) before: {}",
                if reads.is_empty() { "none".into() } else { reads.join(" ") }
            ));
        }
        log(format!(
            "weapon find try {}/{} {give:#018x}",
            self.idx,
            self.gives.len()
        ));
        super::found::trying(Some(give));
        call(give, &give_args(ped, want));
        for (&g, b) in self.getters.iter().zip(before) {
            let a = read(call, g);
            if a == Some(want) && b != Some(want) {
                log(format!(
                    "weapon find found give {give:#018x} getter {g:#018x}: {b:?} -> {want:#010x}"
                ));
                set_weapon_found(give, g);
                self.done = true;
                return;
            }
        }
    }
}

impl Default for WeaponFind {
    fn default() -> Self {
        Self::new()
    }
}

/// (ped, weapon, ammo, hidden 0, in hand 1).
pub fn give_args(ped: [u64; 2], weapon: u32) -> Vec<u64> {
    vec![ped[0], ped[1], u64::from(weapon), AMMO, 0, 1]
}

/// (ped, vehicle, seat -1).
pub fn seat_args(ped: [u64; 2], veh: [u64; 2]) -> Vec<u64> {
    vec![ped[0], ped[1], veh[0], veh[1], u64::from(-1i32 as u32)]
}

/// Find seat.
pub struct SeatFind {
    seats: Vec<u64>,
    idx: usize,
    /// The try in progress: where the player stood, ticks waited.
    trying: Option<([f32; 3], u32)>,
    spawn_wait: Option<u32>,
    pub done: bool,
}

impl SeatFind {
    pub fn new() -> Self {
        Self {
            seats: candidates::SEAT
                .iter()
                .copied()
                .filter(|&h| callable(h))
                .collect(),
            idx: 0,
            trying: None,
            spawn_wait: None,
            done: false,
        }
    }

    pub fn status(&self) -> String {
        match (self.done, seat_found()) {
            (true, Some(h)) => format!("found {h:#018x}"),
            (true, None) => "found nothing".into(),
            _ if self.spawn_wait.is_some() => "spawning a vehicle".into(),
            _ => format!("try {}/{}", self.idx + 1, self.seats.len()),
        }
    }

    pub fn tick(&mut self, call: &mut Native, log: &mut dyn FnMut(String)) {
        if self.done {
            return;
        }
        let Some((tp, tp_slots)) = teleport::native() else {
            log("seat find: no teleport native to put the player back; run Find teleport".into());
            self.done = true;
            return;
        };
        let Some((_, veh)) = vehicle::spawned() else {
            match &mut self.spawn_wait {
                None => {
                    if vehicle::found().is_none() {
                        log("seat find: no vehicle and no spawn native; run Find vehicle".into());
                        self.done = true;
                        return;
                    }
                    log("seat find: spawning a vehicle to sit in".into());
                    vehicle::spawn_set("spawn");
                    self.spawn_wait = Some(0);
                }
                Some(w) if *w >= SPAWN_WAIT => {
                    log(format!("seat find: no vehicle after {SPAWN_WAIT} ticks"));
                    self.done = true;
                }
                Some(w) => *w += 1,
            }
            return;
        };
        self.spawn_wait = None;
        let Some(ped) = player(call) else { return };
        if let Some((from, waited)) = &mut self.trying {
            if *waited < SEAT_WAIT {
                *waited += 1;
                return;
            }
            let from = *from;
            self.trying = None;
            let seat = self.seats[self.idx];
            self.idx += 1;
            let (Some(at), Some(vpos)) = (coords(call, ped), coords(call, veh)) else {
                return;
            };
            let off = dist(at, vpos);
            if off <= SEATED_M {
                log(format!(
                    "seat find found {seat:#018x}: player {} is {off:.2} m from the vehicle",
                    show(at)
                ));
                set_seat_found(seat);
                self.done = true;
            } else {
                teleport::move_to(call, tp, tp_slots, ped, from);
            }
            return;
        }
        let Some(&seat) = self.seats.get(self.idx) else {
            log("seat find done: no candidate seated the player".into());
            self.done = true;
            return;
        };
        let Some(from) = coords(call, ped) else {
            return;
        };
        log(format!(
            "seat find try {}/{} {seat:#018x}",
            self.idx + 1,
            self.seats.len()
        ));
        super::found::trying(Some(seat));
        call(seat, &seat_args(ped, veh));
        self.trying = Some((from, 0));
    }
}

impl Default for SeatFind {
    fn default() -> Self {
        Self::new()
    }
}

static HEADING_FIND: Mutex<Option<HeadingFind>> = Mutex::new(None);
static WEAPON_FIND: Mutex<Option<WeaponFind>> = Mutex::new(None);
static SEAT_FIND: Mutex<Option<SeatFind>> = Mutex::new(None);

pub fn heading_find_set(v: &str) {
    *lock(&HEADING_FIND) = (v == "run").then(HeadingFind::new);
}
pub fn heading_find_get() -> String {
    lock(&HEADING_FIND)
        .as_ref()
        .map_or_else(|| "off".into(), HeadingFind::status)
}
pub fn weapon_find_set(v: &str) {
    *lock(&WEAPON_FIND) = (v == "run").then(WeaponFind::new);
}
pub fn weapon_find_get() -> String {
    lock(&WEAPON_FIND)
        .as_ref()
        .map_or_else(|| "off".into(), WeaponFind::status)
}
pub fn seat_find_set(v: &str) {
    *lock(&SEAT_FIND) = (v == "run").then(SeatFind::new);
}
pub fn seat_find_get() -> String {
    lock(&SEAT_FIND)
        .as_ref()
        .map_or_else(|| "off".into(), SeatFind::status)
}

/// Whether finder `i` (0 heading, 1 weapon, 2 seat) has finished or was never started.
pub fn find_done(i: usize) -> bool {
    match i {
        0 => lock(&HEADING_FIND).as_ref().is_none_or(|f| f.done),
        1 => lock(&WEAPON_FIND).as_ref().is_none_or(|f| f.done),
        _ => lock(&SEAT_FIND).as_ref().is_none_or(|f| f.done),
    }
}

/// What the rows asked for, done on the game thread.
static HEADING_WANT: Mutex<Option<f32>> = Mutex::new(None);
static WEAPON_WANT: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static SEAT_WANT: AtomicBool = AtomicBool::new(false);
static LAST: Mutex<String> = Mutex::new(String::new());
static DONE_NEW: AtomicBool = AtomicBool::new(false);

fn note(line: String) {
    tracing::info!("mod menu: {line}");
    *lock(&LAST) = line;
    DONE_NEW.store(true, Relaxed);
}

/// The last heading, weapon or seat line, once per action (the trainer script's check).
pub fn take_line() -> Option<String> {
    DONE_NEW.swap(false, Relaxed).then(|| lock(&LAST).clone())
}

pub fn last_get() -> String {
    let l = lock(&LAST);
    if l.is_empty() { "-".into() } else { l.clone() }
}

pub fn heading_set(v: &str) {
    if let Ok(h) = v.trim().parse::<f32>() {
        *lock(&HEADING_WANT) = Some(h);
    }
}
pub fn heading_get() -> String {
    match heading_found() {
        Some(_) => "degrees".into(),
        None => "not found yet: run Find heading".into(),
    }
}

/// `all`, or one name or hash.
pub fn weapon_set(v: &str) {
    let list: Vec<u32> = if v.trim().eq_ignore_ascii_case("all") {
        WEAPONS.iter().map(|w| joaat(w)).collect()
    } else {
        weapon_hash(v).into_iter().collect()
    };
    *lock(&WEAPON_WANT) = list;
}
pub fn weapon_get() -> String {
    match weapon_found() {
        Some(_) => "name, 0x hash or all".into(),
        None => "not found yet: run Find weapon".into(),
    }
}

pub fn seat_set(_: &str) {
    SEAT_WANT.store(true, Relaxed);
}

/// The player's heading through the found getter.
pub fn heading(call: &mut Native, ped: [u64; 2]) -> Option<f32> {
    let (.., g) = heading_found()?;
    call(g, &ped)
        .map(|r| f32::from_bits(r[0] as u32))
        .filter(|v| v.is_finite())
}

/// The weapon in the player's hands through the found getter.
pub fn weapon(call: &mut Native, ped: [u64; 2]) -> Option<u32> {
    let (_, g) = weapon_found()?;
    call(g, &ped).map(|r| r[0] as u32)
}

/// The trainer's spawned vehicle when the player is in it (within [`SEATED_M`]); `None` when they
/// are not, or no vehicle was spawned.
pub fn in_spawned(call: &mut Native, ped: [u64; 2]) -> Option<(u32, [f32; 3])> {
    let (model, veh) = vehicle::spawned()?;
    let v = coords(call, veh)?;
    let p = coords(call, ped)?;
    (dist(p, v) <= SEATED_M).then_some((model, v))
}

/// The game-thread step: the finders, then what the rows asked for.
pub fn tick(call: &mut Native) {
    let mut log = |l: String| tracing::info!("mod menu: {l}");
    let mut ended = false;
    if let Some(f) = lock(&HEADING_FIND).as_mut().filter(|f| !f.done) {
        f.tick(call, &mut log);
        ended |= f.done;
    }
    if let Some(f) = lock(&WEAPON_FIND).as_mut().filter(|f| !f.done) {
        f.tick(call, &mut log);
        ended |= f.done;
    }
    if let Some(f) = lock(&SEAT_FIND).as_mut().filter(|f| !f.done) {
        f.tick(call, &mut log);
        ended |= f.done;
    }
    if ended {
        super::found::trying(None);
    }
    if let Some(h) = lock(&HEADING_WANT).take() {
        let line = match (heading_found(), player(call)) {
            (None, _) => "heading not set: run Find heading".into(),
            (_, None) => "heading not set: no player".into(),
            (Some((s, slots, float, _)), Some(ped)) => {
                call(s, &setter_args(&ped, h.round() as i32, slots, float));
                format!("heading set {h:.0}: reads {:?}", heading(call, ped))
            }
        };
        note(line);
    }
    let want = std::mem::take(&mut *lock(&WEAPON_WANT));
    if !want.is_empty() {
        let line = match (weapon_found(), player(call)) {
            (None, _) => "weapons not given: run Find weapon".into(),
            (_, None) => "weapons not given: no player".into(),
            (Some((give, _)), Some(ped)) => {
                for &w in &want {
                    call(give, &give_args(ped, w));
                }
                let now = weapon(call, ped);
                format!(
                    "weapons given {}: in hand {}",
                    want.iter()
                        .map(|&w| weapon_name(w))
                        .collect::<Vec<_>>()
                        .join(","),
                    now.map_or_else(|| "unreadable".into(), weapon_name)
                )
            }
        };
        note(line);
    }
    if SEAT_WANT.load(Relaxed) && !vehicle::spawning() {
        SEAT_WANT.store(false, Relaxed);
        let line = match (seat_found(), player(call), vehicle::spawned()) {
            (None, ..) => "not seated: run Find seat".into(),
            (_, None, _) => "not seated: no player".into(),
            (_, _, None) => "not seated: no spawned vehicle".into(),
            (Some(seat), Some(ped), Some((model, veh))) => {
                call(seat, &seat_args(ped, veh));
                match (coords(call, ped), coords(call, veh)) {
                    (Some(p), Some(v)) => format!(
                        "seated in {}: player {:.2} m from it",
                        vehicle::label(model),
                        dist(p, v)
                    ),
                    _ => format!(
                        "seat called for {}: position unreadable",
                        vehicle::label(model)
                    ),
                }
            }
        };
        note(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weapons_are_named_both_ways() {
        assert_eq!(weapon_hash("pistol"), Some(joaat("WEAPON_PISTOL")));
        assert_eq!(weapon_hash("weapon_pistol"), Some(joaat("WEAPON_PISTOL")));
        assert_eq!(weapon_hash("0x1b06d571"), Some(0x1b06_d571));
        assert_eq!(weapon_hash(" "), None);
        assert_eq!(weapon_name(joaat("WEAPON_SMG")), "WEAPON_SMG");
        assert_eq!(weapon_name(0x1234), "0x00001234");
        assert_eq!(
            joaat("WEAPON_PISTOL"),
            0x1b06_d571,
            "GTA V's hash for the pistol"
        );
    }

    #[test]
    fn finder_candidates_have_the_shape_and_skip_known_faults() {
        for list in [candidates::SEAT, candidates::WEAPON_GIVE] {
            assert!(!list.is_empty());
            assert!(list.iter().all(|h| !candidates::FAULTS.contains(h)));
            assert!(
                list.iter()
                    .all(|h| !candidates::TELEPORT.iter().any(|t| t.0 == *h))
            );
        }
        assert!(WeaponFind::new().gives.len() == candidates::WEAPON_GIVE.len());
        assert!(HeadingFind::new().pairs.status().starts_with("setter 1/"));
        assert_eq!(seat_args([1, 2], [3, 4]), vec![1, 2, 3, 4, 0xffff_ffff]);
        assert_eq!(give_args([1, 2], 7), vec![1, 2, 7, AMMO, 0, 1]);
        assert!(wraps_to_40(40.2) && wraps_to_40(-320.0));
        assert!(!wraps_to_40(400.0) && !wraps_to_40(137.0) && !wraps_to_40(f32::NAN));
    }

    /// A world where candidate `0x51` gives weapons (getter `0x61` reads the one in hand) and
    /// candidate `0x52` seats the player at the vehicle.
    struct World {
        in_hand: u32,
        player: [f32; 3],
        calls: Vec<u64>,
    }

    impl World {
        fn call(&mut self, h: u64, a: &[u64]) -> Option<[u64; 4]> {
            self.calls.push(h);
            match h {
                super::super::model::NATIVE_PLAYER_PED_ID => Some([5, 6, 0, 0]),
                0x51 => {
                    self.in_hand = a[2] as u32;
                    Some([0; 4])
                }
                0x61 => Some([u64::from(self.in_hand), 0, 0, 0]),
                _ if candidates::FAULTS.contains(&h) => panic!("{h:#x} faults"),
                _ => Some([0; 4]),
            }
        }
    }

    #[test]
    fn the_weapon_finder_keeps_the_give_whose_getter_reads_the_weapon_back() {
        let mut w = World {
            in_hand: 0,
            player: [0.0; 3],
            calls: Vec::new(),
        };
        let mut f = WeaponFind {
            gives: vec![0x50, 0x51, 0x53],
            getters: vec![0x60, 0x61],
            idx: 0,
            done: false,
        };
        let mut log = Vec::new();
        for _ in 0..5 {
            f.tick(&mut |h, a| w.call(h, a), &mut |l| log.push(l));
        }
        assert!(f.done);
        assert_eq!(weapon_found(), Some((0x51, 0x61)));
        assert!(!w.calls.contains(&0x53), "stops at the first");
        assert!(log.iter().any(|l| {
            l.contains("weapon find found give 0x0000000000000051 getter 0x0000000000000061")
        }));
        let _ = w.player;
    }
}
