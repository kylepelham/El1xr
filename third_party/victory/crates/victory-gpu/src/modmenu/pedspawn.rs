//! (El1xr) Spawn ped: Find ped ([`PedFind`]) names the title's create native for a model and a
//! position in game, Spawn ped ([`spawn_set`]) uses it, and Ped model ([`pick_set`]) steps through
//! the title's models.
//!
//! Offline (1.0.2.1), two natives build an entity from a model hash and a position through one
//! path (`+0x4487380`): the model must be in the model registry ([`REGISTRY_PTR_RVA`], checked by
//! `+0x4a56a0`), a 16-byte value in slots 0-1 must be zero, and the new entity comes back as a
//! handle. [`CREATE`] lists them with the slot of the model and of the position (two slots, packed
//! as [`pack`] does), the heading in the slot after. The finder keeps the first (native, model)
//! whose new handle reads back within [`NEAR`] m of the spot, as Find vehicle does.
//!
//! The models: [`REGISTRY_PTR_RVA`] holds a pointer to the registry; its sorted (name hash u32,
//! index u16) pairs sit at +0xb0 with their u16 count at +0xb8 (`+0x3d5620` binary-searches them).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed};

use super::teleport::{Native, coords, dist, pack, player, show};
use super::vehicle::{Read, label as hash_label, live_read};

pub const REGISTRY_PTR_RVA: usize = 0xab8_3d78;
pub const PAIRS: usize = 0xb0;
pub const PAIRS_COUNT: usize = 0xb8;
pub const MAX_MODELS: usize = 65_535;
/// (native, argument slots, the model's slot, the position's first slot).
pub const CREATE: &[(u64, u8, u8, u8)] = &[
    (0xbe24_a75e_6b48_ba31, 9, 2, 3),
    (0x658b_f9b2_86b5_4ec8, 11, 4, 5),
];
/// Where a ped stands: this far from the player (the vehicle's 4 m is on the other side).
pub const AHEAD: [f32; 3] = [-3.0, 0.0, 0.0];
pub const NEAR: f32 = 5.0;
/// How many models Find ped tries: registry models the archetype store holds loaded now. A model
/// that is not loaded faulted inside the create (`+0x1b258e5`, part 20d) with a title lock held, and
/// the title's hang watchdog ended the run 30 s later; a model not in the registry gives no entity.
pub const TRY: usize = 12;
pub const LOADED_TRY: usize = 30;
/// Find ped runs only with this set to 1: it calls create natives not confirmed in game.
pub const VAR: &str = "VICTORY_TRAINER_PED";

fn le(read: Read, at: usize, n: usize) -> Option<u64> {
    let b = read(at, n)?;
    (b.len() == n).then(|| b.iter().rev().fold(0u64, |v, &x| v << 8 | u64::from(x)))
}

/// The registry's model hashes, checked sorted and non-zero.
pub fn read_models(read: Read, base: usize) -> Result<Vec<u32>, String> {
    let obj = le(read, base + REGISTRY_PTR_RVA, 8).ok_or("registry pointer not readable")? as usize;
    if obj == 0 {
        return Err("no registry yet".into());
    }
    let count = le(read, obj + PAIRS_COUNT, 2).ok_or("count not readable")? as usize;
    if count == 0 {
        return Err("empty (not loaded yet)".into());
    }
    let at = le(read, obj + PAIRS, 8).ok_or("pairs pointer not readable")? as usize;
    let raw = read(at, count.min(MAX_MODELS) * 8).ok_or("pairs not readable")?;
    let out: Vec<u32> = raw
        .chunks_exact(8)
        .map(|p| u32::from_le_bytes(p[..4].try_into().expect("4 bytes")))
        .collect();
    if out.contains(&0) || out.windows(2).any(|w| w[0] >= w[1]) {
        return Err("not sorted by hash: not the registry".into());
    }
    Ok(out)
}

static MODELS: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static WANTED: AtomicBool = AtomicBool::new(false);
static PICK: AtomicU32 = AtomicU32::new(0);
static PICK_AT: AtomicUsize = AtomicUsize::new(0);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether anything asked for the models (the game thread reads them only then).
pub fn wanted() -> bool {
    WANTED.load(Relaxed)
}

pub fn models() -> Vec<u32> {
    lock(&MODELS).clone()
}

/// Game ticks between reads: soon while empty, then once a minute.
pub fn refresh_every() -> usize {
    if lock(&MODELS).is_empty() { 30 } else { 1800 }
}

/// Takes a registry read (the game thread, while [`wanted`]); logs when it changes.
pub fn refresh(read: Read, base: usize) {
    static LAST_ERR: Mutex<String> = Mutex::new(String::new());
    match read_models(read, base) {
        Ok(models) => {
            let mut m = lock(&MODELS);
            if *m != models {
                let first: Vec<String> = models
                    .iter()
                    .take(8)
                    .map(|h| format!("{h:#010x}"))
                    .collect();
                tracing::info!(
                    "mod menu: ped models {} from the title's model registry: {} ...",
                    models.len(),
                    first.join(" ")
                );
                *m = models;
            }
        }
        Err(e) => {
            let mut last = lock(&LAST_ERR);
            if *last != e {
                tracing::info!("mod menu: ped model registry not read: {e}");
                *last = e;
            }
        }
    }
}

/// The game thread's read, while asked for.
pub fn tick_read(ticks: usize, base: usize) {
    if wanted() && ticks % refresh_every() == 0 {
        refresh(&live_read, base);
    }
}

/// What Find ped found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub create: u64,
    pub slots: usize,
    pub model_slot: usize,
    pub pos_slot: usize,
    pub model: u32,
}

static FOUND: Mutex<Option<Found>> = Mutex::new(None);
static LAST: Mutex<String> = Mutex::new(String::new());
static SPAWNED: Mutex<Option<(u32, [u64; 2])>> = Mutex::new(None);

pub fn found() -> Option<Found> {
    *lock(&FOUND)
}

pub fn set_found(f: Found) {
    *lock(&FOUND) = Some(f);
}

/// The create native by hash from [`CREATE`] (the finds cache and the build pins keep the hash).
pub fn found_of(create: u64, model: u32) -> Option<Found> {
    CREATE
        .iter()
        .find(|c| c.0 == create)
        .map(|&(h, n, m, p)| Found {
            create: h,
            slots: usize::from(n),
            model_slot: usize::from(m),
            pos_slot: usize::from(p),
            model,
        })
}

pub fn spawned() -> Option<(u32, [u64; 2])> {
    *lock(&SPAWNED)
}

fn ahead(at: [f32; 3]) -> [f32; 3] {
    [at[0] + AHEAD[0], at[1] + AHEAD[1], at[2] + AHEAD[2]]
}

/// The create call's slots: zeros, the model, the position (the heading after it stays 0).
pub fn create_args(f: &Found, model: u32, at: [f32; 3]) -> Vec<u64> {
    let mut a = vec![0u64; f.slots];
    a[f.model_slot] = u64::from(model);
    a[f.pos_slot..f.pos_slot + 2].copy_from_slice(&pack(at));
    a
}

fn try_create(
    call: &mut Native,
    f: &Found,
    model: u32,
    at: [f32; 3],
) -> Result<([u64; 2], [f32; 3]), String> {
    let Some([lo, hi, ..]) = call(f.create, &create_args(f, model, at)) else {
        return Err("no call (faulted or not in this build)".into());
    };
    if lo | hi == 0 {
        return Err("no entity".into());
    }
    let pos = coords(call, [lo, hi]).ok_or("no position")?;
    if dist(pos, at) <= NEAR {
        Ok(([lo, hi], pos))
    } else {
        Err(format!(
            "entity at {} ({:.1} m off)",
            show(pos),
            dist(pos, at)
        ))
    }
}

/// The models Find ped tries: `env` (`VICTORY_MOD_MENU_PED_MODELS`) first, then up to
/// [`LOADED_TRY`] of the registry's models (`all`) that are `loaded`, spread over them.
pub fn try_models(env: Option<&str>, loaded: &[u32], all: &[u32]) -> Vec<u32> {
    let mut out: Vec<u32> = env
        .unwrap_or("")
        .split(',')
        .filter_map(super::vehicle::model_hash)
        .collect();
    let both: Vec<u32> = all.iter().copied().filter(|h| loaded.contains(h)).collect();
    let step = both.len().div_ceil(LOADED_TRY).max(1);
    for &h in both.iter().step_by(step).take(LOADED_TRY) {
        if !out.contains(&h) {
            out.push(h);
        }
    }
    out
}

/// Find ped's state, one try per game tick.
pub struct PedFind {
    env: Option<String>,
    waited: u32,
    models: Option<Vec<u32>>,
    m: usize,
    c: usize,
    pub found: Option<Found>,
    pub done: bool,
}

/// Game ticks Find ped waits for the registry.
pub const WAIT: u32 = 90;

impl PedFind {
    pub fn new(env: Option<String>) -> Self {
        WANTED.store(true, Relaxed);
        Self {
            env,
            waited: 0,
            models: None,
            m: 0,
            c: 0,
            found: None,
            done: false,
        }
    }

    pub fn status(&self) -> String {
        match (&self.models, self.found, self.done) {
            (_, Some(f), _) => format!("found {:#018x} with {:#010x}", f.create, f.model),
            (None, ..) => "reading the title's model registry".into(),
            (Some(m), None, true) => format!("none of {} models spawned", m.len()),
            (Some(m), None, false) => format!("model {}/{}", self.m + 1, m.len()),
        }
    }

    pub fn tick(&mut self, call: &mut Native, log: &mut dyn FnMut(String)) {
        if self.done {
            return;
        }
        let models = match &self.models {
            Some(m) => m.clone(),
            None => {
                let all = models();
                if all.is_empty() && self.waited < WAIT && self.env.is_none() {
                    self.waited += 1;
                    return;
                }
                let loaded: Vec<u32> = super::image_base()
                    .and_then(|b| super::vehicle::store_entries(&live_read, b).ok())
                    .map(|e| e.into_iter().filter(|e| e.1).map(|e| e.0).collect())
                    .unwrap_or_default();
                let m = try_models(self.env.as_deref(), &loaded, &all);
                log(format!(
                    "ped find: {} models ({} loaded now, {} in the title's registry)",
                    m.len(),
                    loaded.len(),
                    all.len()
                ));
                self.models = Some(m.clone());
                m
            }
        };
        let Some(&model) = models.get(self.m) else {
            log(format!(
                "ped find done: none of {} models spawned",
                models.len()
            ));
            self.done = true;
            return;
        };
        let Some(&(h, ..)) = CREATE.get(self.c) else {
            self.m += 1;
            self.c = 0;
            return;
        };
        self.c += 1;
        let Some(f) = found_of(h, model) else { return };
        let Some(at) = player(call).and_then(|p| coords(call, p)).map(ahead) else {
            return;
        };
        super::found::trying(Some(h));
        match try_create(call, &f, model, at) {
            Ok((e, pos)) => {
                log(format!(
                    "ped find found create {h:#018x} model {model:#010x}: entity {:016x}{:016x} at {}",
                    e[1],
                    e[0],
                    show(pos)
                ));
                *lock(&SPAWNED) = Some((model, e));
                self.found = Some(f);
                set_found(f);
                self.done = true;
            }
            Err(e) => log(format!("ped find no {h:#018x} model {model:#010x}: {e}")),
        }
        if self.done || self.m + 1 >= models.len() && self.c >= CREATE.len() {
            super::found::trying(None);
        }
    }
}

static FIND: Mutex<Option<PedFind>> = Mutex::new(None);

fn allowed() -> bool {
    std::env::var(VAR).is_ok_and(|v| v.trim() == "1")
}

pub fn find_set(v: &str) {
    if !allowed() {
        return;
    }
    *lock(&FIND) =
        (v == "run").then(|| PedFind::new(std::env::var("VICTORY_MOD_MENU_PED_MODELS").ok()));
}

pub fn find_get() -> String {
    if !allowed() {
        return format!("off: runs only with {VAR}=1 (it may hang the game)");
    }
    lock(&FIND)
        .as_ref()
        .map_or_else(|| "off".into(), PedFind::status)
}

/// Whether Find ped has finished or was never started.
pub fn find_done() -> bool {
    lock(&FIND).as_ref().is_none_or(|f| f.done)
}

/// The Ped model row: `prev`/`next` through the registry (the first press picks the first).
pub const PICK_CHOICES: &[&str] = super::vehicle::PICK_CHOICES;

pub fn pick_set(v: &str) {
    WANTED.store(true, Relaxed);
    let all = models();
    if all.is_empty() {
        return;
    }
    let at =
        super::vehicle::step_pick(PICK_AT.load(Relaxed), all.len(), PICK.load(Relaxed) != 0, v);
    PICK_AT.store(at, Relaxed);
    PICK.store(all[at], Relaxed);
}

pub fn pick_get() -> String {
    WANTED.store(true, Relaxed);
    let n = lock(&MODELS).len();
    match PICK.load(Relaxed) {
        0 if n == 0 => "registry not read yet".into(),
        0 => format!("{n} models: press to pick (else the found one)"),
        m => format!("{} ({}/{n})", hash_label(m), PICK_AT.load(Relaxed) + 1),
    }
}

static SPAWN_WANT: AtomicBool = AtomicBool::new(false);
static SPAWN_NEW: AtomicBool = AtomicBool::new(false);
pub const SPAWN_CHOICES: &[&str] = &["spawn"];

pub fn spawn_set(_: &str) {
    if found().is_none() {
        *lock(&LAST) = "ped spawn not found yet: run Find ped".into();
        return;
    }
    SPAWN_WANT.store(true, Relaxed);
}

pub fn spawn_get() -> String {
    let last = lock(&LAST);
    if !last.is_empty() {
        return last.clone();
    }
    match found() {
        Some(f) => format!("{:#010x} via {:#018x}", f.model, f.create),
        None => "not found yet: run Find ped".into(),
    }
}

/// Whether a spawn finished since the last call, and its line (the trainer script's check).
pub fn take_spawn_line() -> Option<String> {
    SPAWN_NEW.swap(false, Relaxed).then(|| lock(&LAST).clone())
}

/// The game-thread step: Find ped, then the Spawn row; one atomic load each while idle.
pub fn tick(call: &mut Native) {
    if let Some(f) = lock(&FIND).as_mut().filter(|f| !f.done) {
        f.tick(call, &mut |l| tracing::info!("mod menu: {l}"));
    }
    if !SPAWN_WANT.swap(false, Relaxed) {
        return;
    }
    let Some(f) = found() else { return };
    let model = match PICK.load(Relaxed) {
        0 => f.model,
        m => m,
    };
    let loaded = super::image_base()
        .and_then(|b| super::vehicle::store_loaded(&live_read, b, model))
        .unwrap_or(cfg!(test));
    let line = match player(call).and_then(|p| coords(call, p)).map(ahead) {
        _ if !loaded => format!("ped spawn: {model:#010x} is not loaded nearby; pick another"),
        Some(at) => match try_create(call, &f, model, at) {
            Ok((e, pos)) => {
                *lock(&SPAWNED) = Some((model, e));
                format!(
                    "ped spawned {model:#010x} {:016x}{:016x} at {} ({:.1} m from the spot)",
                    e[1],
                    e[0],
                    show(pos),
                    dist(pos, at)
                )
            }
            Err(e) => format!("ped spawn failed: {e}"),
        },
        None => "ped spawn: no player".into(),
    };
    tracing::info!("mod menu: {line}");
    *lock(&LAST) = line;
    SPAWN_NEW.store(true, Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modmenu::model::{NATIVE_GET_ENTITY_COORDS, NATIVE_PLAYER_PED_ID};
    use crate::modmenu::teleport::unpack;

    const BASE: usize = 0x1_0000_0000;

    fn registry(hashes: &[u32]) -> impl Fn(usize, usize) -> Option<Vec<u8>> {
        let mut pairs = Vec::new();
        for (i, h) in hashes.iter().enumerate() {
            pairs.extend(h.to_le_bytes());
            pairs.extend((i as u32 + 1).to_le_bytes());
        }
        let n = hashes.len() as u16;
        move |at: usize, len: usize| {
            let region: (usize, Vec<u8>) = match at {
                a if a == BASE + REGISTRY_PTR_RVA => (a, 0x5000u64.to_le_bytes().to_vec()),
                a if a == 0x5000 + PAIRS => (a, 0x6000u64.to_le_bytes().to_vec()),
                a if a == 0x5000 + PAIRS_COUNT => (a, n.to_le_bytes().to_vec()),
                0x6000 => (0x6000, pairs.clone()),
                _ => return None,
            };
            region
                .1
                .get(at - region.0..at - region.0 + len)
                .map(<[u8]>::to_vec)
        }
    }

    #[test]
    fn the_registry_is_read_checked() {
        let r = registry(&[0x10, 0x20, 0x30]);
        assert_eq!(read_models(&r, BASE), Ok(vec![0x10, 0x20, 0x30]));
        let r = registry(&[0x20, 0x10]);
        assert!(read_models(&r, BASE).unwrap_err().contains("not sorted"));
        let r = registry(&[]);
        assert_eq!(read_models(&r, BASE), Err("empty (not loaded yet)".into()));
        assert!(read_models(&|_, _| None, BASE).is_err());
        let all: Vec<u32> = (1..=120).collect();
        let m = try_models(Some("0xdead_beef"), &[7, 500, 11], &all);
        assert_eq!(m, vec![0xdead_beef, 7, 11], "only registry models that are loaded");
        let loaded: Vec<u32> = (1..=120).rev().collect();
        let m = try_models(None, &loaded, &all);
        assert_eq!(m.len(), LOADED_TRY);
        assert_eq!(&m[..3], &[1, 5, 9]);
    }

    #[test]
    fn the_args_put_the_model_and_the_position_in_their_slots() {
        let f = found_of(CREATE[0].0, 0x77).unwrap();
        let a = create_args(&f, 0x99, [1.0, 2.0, 3.0]);
        assert_eq!(a.len(), 9);
        assert_eq!((a[0], a[1], a[2]), (0, 0, 0x99));
        assert_eq!(unpack([a[3], a[4], 0, 0]), [1.0, 2.0, 3.0]);
        assert!(a[5..].iter().all(|&v| v == 0));
        let f = found_of(CREATE[1].0, 0).unwrap();
        let a = create_args(&f, 0x99, [1.0, 2.0, 3.0]);
        assert_eq!((a.len(), a[4]), (11, 0x99));
        assert_eq!(found_of(0x1234, 0), None);
    }

    /// `CREATE[1]` spawns model `good` where it is asked; `CREATE[0]` gives no entity.
    #[test]
    fn find_ped_keeps_the_native_whose_entity_reads_back_at_the_spot() {
        let good = 0x5555u32;
        let mut spawned: Vec<[f32; 3]> = Vec::new();
        let mut call = |h: u64, a: &[u64]| -> Option<[u64; 4]> {
            match h {
                NATIVE_PLAYER_PED_ID => Some([1, 2, 0, 0]),
                NATIVE_GET_ENTITY_COORDS => {
                    let at = if a[0] == 1 {
                        [10.0, 20.0, 1.0]
                    } else {
                        spawned[(a[0] - 100) as usize]
                    };
                    let [x, y] = pack(at);
                    Some([x, y, 0, 0])
                }
                _ if h == CREATE[1].0 && a[4] as u32 == good => {
                    spawned.push(unpack([a[5], a[6], 0, 0]));
                    Some([99 + spawned.len() as u64, 3, 0, 0])
                }
                _ => Some([0; 4]),
            }
        };
        let mut f = PedFind::new(Some(format!("0x1111,{good:#x}")));
        f.waited = WAIT;
        let mut lines = Vec::new();
        for _ in 0..20 {
            f.tick(&mut call, &mut |l| lines.push(l));
        }
        let found = f.found.unwrap_or_else(|| panic!("{lines:?}"));
        assert_eq!((found.create, found.model), (CREATE[1].0, good));
        assert!(
            lines
                .iter()
                .any(|l| l.contains("model 0x00001111: no entity")),
            "{lines:?}"
        );
        set_found(found);
        spawn_set("spawn");
        tick(&mut call);
        assert!(
            spawn_get().starts_with("ped spawned 0x00005555"),
            "{}",
            spawn_get()
        );
        assert_eq!(spawned.len(), 2);
    }
}
