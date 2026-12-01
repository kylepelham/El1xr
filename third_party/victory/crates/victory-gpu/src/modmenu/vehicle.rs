//! (El1xr) Vehicle spawn: Find vehicle ([`VehicleFind`]) names the request, loaded and create
//! natives in game, and the Spawn row ([`spawn_set`]) uses them.
//!
//! Offline (1.0.2.1) the candidates are the natives that reach the title's model lookup by name
//! hash (`+0x4f1f810`, a hash map of 16-byte entries): [`REQUEST`] take a hash and return nothing
//! (`REQUEST_MODEL`-like), [`LOADED`] take a hash and return one slot (`HAS_MODEL_LOADED`-like),
//! [`CREATE`] take a hash and a position and return an entity handle.
//!
//! The models are the title's own: its vehicle registry ([`REGISTRY_RVA`], read live on the game
//! thread like the weather table, [`read_registry`]) holds every vehicle model's name hash, sorted;
//! the two create natives that take a vehicle model binary-search it (`+0x17896e0`). Each hash is
//! also looked up in the title's model map ([`in_map`]); the ones it holds come first. No model
//! names are in the title, so a hash shows as a name only when it is the hash of a GTA V name in
//! [`MODELS`] or [`NAMES`], else as `0x...`. `VICTORY_MOD_MENU_VEHICLE_MODELS=<name or hash
//! hex>,...` comes before them all; the GTA V guesses come last.
//!
//! Per model: each request candidate is called and the loaded candidates are read for up to
//! [`LOAD_TICKS`]; the first that flips one from 0 to 1 names both. Then each create candidate is
//! called with the model and a spot [`AHEAD`] from the player; it is the one when the handle it
//! returns reads back (through the confirmed coords native) within [`NEAR`] m of the spot. A model
//! that loads through no request is still tried with the create candidates (it may be resident).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed};

use super::teleport::{Native, coords, dist, pack, player, show};
use super::weather::joaat;

/// The vehicle registry on 1.0.2.1: a pointer to an array of entry pointers at `+0x856e208`, its
/// u16 count at `+0x856e210` (`+0x333b250` appends and sorts it); each entry holds its model's
/// name hash at [`ENTRY_HASH`].
pub const REGISTRY_RVA: usize = 0x856_e208;
pub const REGISTRY_COUNT_RVA: usize = 0x856_e210;
pub const ENTRY_HASH: usize = 8;
pub const MAX_REGISTRY: usize = 8192;
/// The model map (`+0x4f1f810`): its capacity (a power of two) at `+0xab5d228`, a pointer to
/// 16-byte entries (hash, then the model's pointer at +8) at `+0xab5d230`, open addressing from a
/// murmur3 finaliser of the hash ([`map_slot`]).
pub const MAP_CAP_RVA: usize = 0xab5_d228;
pub const MAP_RVA: usize = 0xab5_d230;
pub const MAX_MAP: u32 = 1 << 22;
/// How many registry models Find vehicle tries (spread over the registry).
pub const REAL_TRY: usize = 24;
/// GTA V model guesses tried when the title's registry is empty.
pub const GUESS_TRY: usize = 3;
/// Game ticks Find vehicle waits for the registry before it goes on with the guesses.
pub const REAL_WAIT: u32 = 90;

/// Reads `len` bytes at an address, or `None` when they are not readable.
pub type Read<'a> = &'a dyn Fn(usize, usize) -> Option<Vec<u8>>;

fn le(read: Read, at: usize, n: usize) -> Option<u64> {
    let b = read(at, n)?;
    (b.len() == n).then(|| b.iter().rev().fold(0u64, |v, &x| v << 8 | u64::from(x)))
}

/// The registry's model hashes, checked: a count in range, no null entry, sorted (what the
/// title's binary search needs; anything else is not the registry).
pub fn read_registry(read: Read, base: usize) -> Result<Vec<u32>, String> {
    let count = le(read, base + REGISTRY_COUNT_RVA, 2).ok_or("count not readable")? as usize;
    if count == 0 {
        return Err("empty (not loaded yet)".into());
    }
    if count > MAX_REGISTRY {
        return Err(format!("count {count} out of range"));
    }
    let data = le(read, base + REGISTRY_RVA, 8).ok_or("array not readable")? as usize;
    let ptrs = read(data, count * 8).ok_or("entries not readable")?;
    let mut out = Vec::with_capacity(count);
    for p in ptrs.chunks_exact(8) {
        let p = u64::from_le_bytes(p.try_into().expect("8 bytes")) as usize;
        if p == 0 {
            return Err("null entry".into());
        }
        let h = le(read, p + ENTRY_HASH, 4).ok_or("entry not readable")? as u32;
        out.push(h);
    }
    if out.contains(&0) || out.windows(2).any(|w| w[0] > w[1]) {
        return Err("not sorted by hash: not the registry".into());
    }
    out.dedup();
    Ok(out)
}

/// The title's model lookup (`+0x17896e0`) searches an archetype store first and the list at
/// [`REGISTRY_RVA`] only after it: a pointer at `+0x856e320` to a header with a u32 count at +0x14
/// and a pointer at +0x18 to u32 offsets from the base pointer at `+0xab83ec0`; each entry has its
/// name hash at +0x20, a loaded byte at +0x19 and its model at +0x10. Part AF box 6 read the list
/// empty at the prison start; this names what the store holds there, for the next launch to decide
/// which table Find vehicle reads.
pub const STORE_RVA: usize = 0x856_e320;
pub const STORE_BASE_RVA: usize = 0xab8_3ec0;
/// The vehicle store: the create (`+0x4c204a0`) and the vehicle factory (`+0x3341ca0`) both search
/// it first (same layout and base as [`STORE_RVA`]) and translate a loaded entry's key through its
/// model (+0x10, then +0x10) before the general lookup. Its keys are the names scripts pass. The
/// general store holds every kind of model, and the factory does not check the type: a non-vehicle
/// model gave an entity that never showed (parts 20f, 21g-i).
pub const VEHICLE_STORE_RVA: usize = 0xaae_38b8;
/// Vehicles Spawn prefers when the vehicle store holds them loaded (joaat names the code uses).
pub const PREFERRED: &[&str] = &["police", "taxi"];

/// What the archetype store holds: its count and how many of its entries are loaded.
pub fn primary_store(read: Read, base: usize) -> String {
    let go = || -> Option<String> {
        let hdr = le(read, base + STORE_RVA, 8)? as usize;
        if hdr == 0 {
            return Some("archetype store at +0x856e320: none".into());
        }
        let count = le(read, hdr + 0x14, 4)? as usize;
        let offs = le(read, hdr + 0x18, 8)? as usize;
        let b = le(read, base + STORE_BASE_RVA, 8)? as usize;
        let n = count.min(MAX_REGISTRY * 8);
        let raw = read(offs, n * 4)?;
        let mut loaded = 0;
        for o in raw.chunks_exact(4).take(4096) {
            let o = u32::from_le_bytes(o.try_into().ok()?) as usize;
            if o != 0 && read(b + o + 0x19, 1)?.first() == Some(&1) {
                loaded += 1;
            }
        }
        Some(format!(
            "archetype store at +0x856e320: {count} entries, {loaded} of the first {} loaded",
            n.min(4096)
        ))
    };
    go().unwrap_or_else(|| "archetype store at +0x856e320: not readable".into())
}

/// The archetype store's entries: (name hash, loaded). An entry is loaded when its byte at +0x19
/// is 1 and its model at +0x10 is set: the title's lookup (`+0x17896e0`) and the create natives
/// take exactly those, so a loaded model spawns at once with no request.
pub fn store_entries(read: Read, base: usize) -> Result<Vec<(u32, bool)>, String> {
    store_entries_at(read, base, STORE_RVA)
}

/// The vehicle store's entries ([`VEHICLE_STORE_RVA`]): (vehicle name hash, loaded).
pub fn vehicle_entries(read: Read, base: usize) -> Result<Vec<(u32, bool)>, String> {
    store_entries_at(read, base, VEHICLE_STORE_RVA)
}

/// A store's entries at `store_rva` (a pointer to its header).
pub fn store_entries_at(read: Read, base: usize, store_rva: usize) -> Result<Vec<(u32, bool)>, String> {
    let hdr = le(read, base + store_rva, 8).ok_or("store pointer not readable")? as usize;
    if hdr == 0 {
        return Err("no archetype store".into());
    }
    let count = le(read, hdr + 0x14, 4).ok_or("store count not readable")? as usize;
    if count == 0 || count > MAX_REGISTRY {
        return Err(format!("archetype store count {count} out of range"));
    }
    let offs = le(read, hdr + 0x18, 8).ok_or("store offsets not readable")? as usize;
    let b = le(read, base + STORE_BASE_RVA, 8).ok_or("store base not readable")? as usize;
    let raw = read(offs, count * 4).ok_or("store offsets not readable")?;
    let mut out = Vec::with_capacity(count);
    for o in raw.chunks_exact(4) {
        let o = u32::from_le_bytes(o.try_into().expect("4 bytes")) as usize;
        if o == 0 {
            continue;
        }
        let e = read(b + o + 0x10, 0x14).ok_or("store entry not readable")?;
        let model = u64::from_le_bytes(e[0..8].try_into().expect("8 bytes"));
        let hash = u32::from_le_bytes(e[0x10..0x14].try_into().expect("4 bytes"));
        if hash != 0 {
            out.push((hash, e[9] == 1 && model != 0));
        }
    }
    if out.is_empty() {
        return Err("archetype store holds no model".into());
    }
    Ok(out)
}

/// Whether the archetype store holds `hash` loaded (`None`: not readable or not in it).
pub fn store_loaded(read: Read, base: usize, hash: u32) -> Option<bool> {
    store_entries(read, base)
        .ok()?
        .into_iter()
        .find(|e| e.0 == hash)
        .map(|e| e.1)
}

/// The vehicle store's models, the loaded ones first; how many are loaded.
pub fn store_models(read: Read, base: usize) -> Result<(Vec<u32>, usize), String> {
    let all = vehicle_entries(read, base)?;
    let mut models: Vec<u32> = all.iter().filter(|e| e.1).map(|e| e.0).collect();
    let loaded = models.len();
    models.extend(all.iter().filter(|e| !e.1).map(|e| e.0));
    models.dedup();
    Ok((models, loaded))
}

/// The model map's first slot for `hash` (the title's own mix, `+0x4f1f828`).
pub const fn map_slot(hash: u32, mask: u32) -> u32 {
    let mut e = (hash ^ (hash >> 16)).wrapping_mul(0x85eb_ca6b);
    e = (e ^ (e >> 13)).wrapping_mul(0xc2b2_ae35);
    (e ^ (e >> 16)) & mask
}

/// Whether the model map holds `hash` with a model behind it (`None`: the map is not readable).
pub fn in_map(read: Read, base: usize, hash: u32) -> Option<bool> {
    let cap = le(read, base + MAP_CAP_RVA, 4)? as u32;
    if cap == 0 || cap > MAX_MAP || !cap.is_power_of_two() {
        return None;
    }
    let entries = le(read, base + MAP_RVA, 8)? as usize;
    let mask = cap - 1;
    let mut i = map_slot(hash, mask);
    for _ in 0..cap {
        let at = entries + i as usize * 16;
        match le(read, at, 4)? as u32 {
            0 => return Some(false),
            h if h == hash => return Some(le(read, at + 8, 8)? != 0),
            _ => i = (i + 1) & mask,
        }
    }
    Some(false)
}

/// The registry's models, those in the model map first; how many come first because they are
/// loaded (0 for the registry list); a line saying what was read. With the registry list empty
/// (every 1.0.2.1 run so far), the archetype store's models, the loaded ones first.
pub fn real_models(read: Read, base: usize) -> Result<(Vec<u32>, usize, String), String> {
    let all = match read_registry(read, base) {
        Ok(all) => all,
        Err(e) => {
            let (models, loaded) =
                store_models(read, base).map_err(|s| format!("{e}; {s}; {}", primary_store(read, base)))?;
            let first: Vec<String> = models.iter().take(8).map(|&h| label(h)).collect();
            let line = format!(
                "vehicle models {} from the title's archetype store ({loaded} loaded now; registry list {e}): {} ...",
                models.len(),
                first.join(" ")
            );
            return Ok((models, loaded, line));
        }
    };
    let (mut mapped, rest): (Vec<u32>, Vec<u32>) = all
        .iter()
        .partition(|&&h| in_map(read, base, h) == Some(true));
    let n = mapped.len();
    mapped.extend(rest);
    let named = mapped.iter().filter(|&&h| known(h).is_some()).count();
    let first: Vec<String> = mapped.iter().take(8).map(|&h| label(h)).collect();
    let line = format!(
        "vehicle models {} from the title's registry ({n} in the model map, {named} named): {} ...",
        mapped.len(),
        first.join(" ")
    );
    Ok((mapped, 0, line))
}

/// GTA V vehicle names besides [`MODELS`], for labels only.
pub const NAMES: &[&str] = &[
    "akuma",
    "alpha",
    "baller",
    "bati",
    "bison",
    "bobcatxl",
    "buccaneer",
    "burrito",
    "bus",
    "carbonizzare",
    "cavalcade",
    "cheetah",
    "coach",
    "comet2",
    "coquette",
    "dilettante",
    "double",
    "dubsta",
    "elegy2",
    "entityxf",
    "exemplar",
    "felon",
    "feltzer2",
    "fq2",
    "fugitive",
    "futo",
    "granger",
    "gresley",
    "habanero",
    "hexer",
    "hotknife",
    "huntley",
    "intruder",
    "jackal",
    "kuruma",
    "landstalker",
    "manana",
    "mesa",
    "minivan",
    "monroe",
    "ninef",
    "oracle",
    "patriot",
    "pcj",
    "penumbra",
    "peyote",
    "phoenix",
    "picador",
    "police2",
    "police3",
    "policeb",
    "premier",
    "primo",
    "radi",
    "rancherxl",
    "rapidgt",
    "regina",
    "rocoto",
    "ruiner",
    "sabregt",
    "sadler",
    "sandking",
    "schafter2",
    "schwarzer",
    "seminole",
    "sentinel",
    "serrano",
    "stanier",
    "stinger",
    "stratum",
    "sultanrs",
    "superd",
    "surano",
    "surge",
    "tailgater",
    "turismor",
    "vacca",
    "vader",
    "vigero",
    "voltic",
    "voodoo2",
    "zentorno",
    "zion",
];

/// The GTA V name whose hash is `hash`, if any.
pub fn known(hash: u32) -> Option<&'static str> {
    MODELS
        .iter()
        .chain(NAMES)
        .find(|n| joaat(n) == hash)
        .copied()
}

/// A model as the menu shows it: its name when known, else its hash.
pub fn label(hash: u32) -> String {
    known(hash).map_or_else(|| format!("{hash:#010x}"), str::to_string)
}

static REAL: Mutex<Vec<u32>> = Mutex::new(Vec::new());
/// How many of [`REAL`]'s first models were loaded when it was read.
static REAL_LOADED: AtomicUsize = AtomicUsize::new(0);
static REAL_WANTED: AtomicBool = AtomicBool::new(false);
/// The model the Spawn row uses (0: the one Find vehicle found).
static PICK: AtomicU32 = AtomicU32::new(0);
/// `#N` picks: the vehicle store's entry N, plus one (0: none).
static PICK_INDEX: AtomicUsize = AtomicUsize::new(0);
/// Spawns so far: each one stands [`ROW_M`] to the side of the last, so a row of them is told apart.
static SPAWNS: AtomicUsize = AtomicUsize::new(0);
pub const ROW_M: f32 = 5.0;
static PICK_AT: AtomicUsize = AtomicUsize::new(0);

pub fn real() -> Vec<u32> {
    lock(&REAL).clone()
}

/// Whether anything asked for the registry (the game thread reads it only then).
pub fn real_wanted() -> bool {
    REAL_WANTED.load(Relaxed)
}

pub fn want_real() {
    REAL_WANTED.store(true, Relaxed);
}

/// Game ticks between registry reads: soon while it is empty, then once a minute (a read costs
/// a page query per entry).
pub fn refresh_every() -> usize {
    if lock(&REAL).is_empty() { 30 } else { 1800 }
}

/// Takes a registry read (the game thread, while [`real_wanted`]); logs when it changes.
pub fn refresh_real(read: impl FnOnce() -> Result<(Vec<u32>, usize, String), String>) {
    static LAST_ERR: Mutex<String> = Mutex::new(String::new());
    match read() {
        Ok((models, loaded, line)) => {
            let mut real = lock(&REAL);
            REAL_LOADED.store(loaded, Relaxed);
            if *real != models {
                tracing::info!("mod menu: {line}");
                *real = models;
            }
        }
        Err(e) => {
            let mut last = lock(&LAST_ERR);
            if *last != e {
                tracing::info!("mod menu: vehicle registry not read: {e}");
                *last = e;
            }
        }
    }
}

/// Reads `len` bytes of this process at `at` when they are committed and readable.
pub fn live_read(at: usize, len: usize) -> Option<Vec<u8>> {
    // A pointer field read as data can be anything (0xffff_ffff_ffff_ffff ended part 26b); only
    // user-space ranges that do not wrap are asked about.
    if at == 0 || at.checked_add(len).is_none_or(|e| e > 0x7fff_ffff_ffff) || !super::weather::readable(at, len) {
        return None;
    }
    let mut v = vec![0u8; len];
    // SAFETY: checked committed and readable just above; the title only appends to these.
    unsafe { std::ptr::copy_nonoverlapping(at as *const u8, v.as_mut_ptr(), len) };
    Some(v)
}

/// The Vehicle model row's steps. `prev` twice: a choice steps from the first entry when the
/// value shown (the model) is not a choice, so right gives `next` and left `prev`.
pub const PICK_CHOICES: &[&str] = &["prev", "next", "prev"];

pub fn pick_set(v: &str) {
    want_real();
    let real = real();
    if real.is_empty() {
        return;
    }
    let at = step_pick(PICK_AT.load(Relaxed), real.len(), PICK.load(Relaxed) != 0, v);
    PICK_AT.store(at, Relaxed);
    PICK.store(real[at], Relaxed);
}

/// The registry index a press of the Vehicle model row picks: the first on the first press.
pub fn step_pick(at: usize, n: usize, picked: bool, v: &str) -> usize {
    match (picked, v) {
        (false, _) => 0,
        (true, "next") => (at + 1) % n,
        _ => (at + n - 1) % n,
    }
}

/// Vehicle by name: picks a model by name or `0x` hash for Spawn vehicle (the trainer script's
/// `vehicle=`); any hash is taken, the spawn says whether the title has it. `found`: the model
/// Find vehicle proved.
pub fn name_set(v: &str) {
    if let Some(n) = v.trim().strip_prefix('#').and_then(|n| n.parse::<usize>().ok()) {
        PICK.store(0, Relaxed);
        PICK_INDEX.store(n + 1, Relaxed);
    } else if v.trim().eq_ignore_ascii_case("found") {
        PICK.store(0, Relaxed);
        PICK_INDEX.store(0, Relaxed);
    } else if let Some(m) = model_hash(v) {
        PICK.store(m, Relaxed);
        PICK_INDEX.store(0, Relaxed);
    }
}

/// The store entry an `#N` pick names (its key), when it is loaded.
fn indexed() -> Option<u32> {
    let n = PICK_INDEX.load(Relaxed).checked_sub(1)?;
    let all = vehicle_entries(&live_read, super::image_base()?).ok()?;
    let e = all.get(n)?;
    tracing::info!("mod menu: vehicle store #{n}: key {:#010x} loaded {}", e.0, e.1);
    e.1.then_some(e.0)
}

/// `at` moved sideways (across `forward`, level) for the `k`th spawn: 0, +1, -1, +2, -2 rows.
pub fn row(at: [f32; 3], forward: Option<[f32; 3]>, k: usize) -> [f32; 3] {
    let side = match k % 5 {
        0 => 0.0,
        1 => 1.0,
        2 => -1.0,
        3 => 2.0,
        _ => -2.0,
    } * ROW_M;
    let [x, y] = match forward {
        Some([x, y, _]) if (x * x + y * y).sqrt() > 1e-3 => {
            let n = (x * x + y * y).sqrt();
            [x / n, y / n]
        }
        _ => [1.0, 0.0],
    };
    [at[0] - y * side, at[1] + x * side, at[2]]
}

pub fn name_get() -> String {
    match PICK.load(Relaxed) {
        0 => "name or 0x hash".into(),
        m => label(m),
    }
}

/// The last vehicle Spawn vehicle made: model and entity handle. Taken by the trainer script's
/// check; [`spawned`] keeps it for the state line.
static SPAWNED: Mutex<Option<(u32, [u64; 2])>> = Mutex::new(None);
static SPAWN_NEW: AtomicBool = AtomicBool::new(false);

pub fn spawning() -> bool {
    SPAWNING.load(Relaxed)
}

pub fn spawned() -> Option<(u32, [u64; 2])> {
    *lock(&SPAWNED)
}

/// Whether a spawn finished since the last call, and its log line.
pub fn take_spawn_line() -> Option<String> {
    SPAWN_NEW.swap(false, Relaxed).then(|| lock(&LAST).clone())
}

pub fn pick_get() -> String {
    want_real();
    let real = lock(&REAL);
    match PICK.load(Relaxed) {
        0 if real.is_empty() => "registry not read yet".into(),
        0 => format!("{} models: press to pick (else the found one)", real.len()),
        m => format!(
            "{} ({}/{})",
            label(m),
            PICK_AT.load(Relaxed) + 1,
            real.len()
        ),
    }
}

/// The model the Spawn row spawns: the picked one, else the one Find vehicle found while it is
/// loaded, else the first model the archetype store holds loaded now (0: none known).
fn spawn_model(f: &Found) -> u32 {
    if PICK_INDEX.load(Relaxed) != 0 {
        return indexed().unwrap_or(0);
    }
    match PICK.load(Relaxed) {
        0 if f.model != 0 && loaded_now(f.model) != Some(false) => f.model,
        0 => first_loaded().unwrap_or(f.model),
        m => m,
    }
}

/// Whether the archetype store holds `model` loaded now (`None`: no title image, or not in it).
fn loaded_now(model: u32) -> Option<bool> {
    let all = vehicle_entries(&live_read, super::image_base()?).ok()?;
    all.into_iter().find(|e| e.0 == model).map(|e| e.1)
}

/// The vehicle Spawn uses with none picked: a [`PREFERRED`] one loaded now, else the first loaded.
fn first_loaded() -> Option<u32> {
    pick_loaded(&vehicle_entries(&live_read, super::image_base()?).ok()?)
}

pub fn pick_loaded(all: &[(u32, bool)]) -> Option<u32> {
    PREFERRED
        .iter()
        .map(|n| joaat(n))
        .find(|h| all.contains(&(*h, true)))
        .or_else(|| all.iter().find(|e| e.1).map(|e| e.0))
}

pub const REQUEST: &[(u64, u8)] = &[
    (0xddea_d184_3b42_ba2c, 2),
    (0xfd5d_0406_e0a8_1c8a, 2),
    (0xb075_52fe_99d2_dbbd, 2),
    (0xd914_996c_7138_7ff6, 2),
    (0xe630_4994_2b4f_0b55, 2),
    (0xc38b_72a5_4503_65b5, 2),
    (0xaff5_9058_e307_8cb7, 2),
];

pub const LOADED: &[u64] = &[
    0x5336_7505_dc19_7c72,
    0x8f09_3a0f_1346_1ec2,
    0x8d0c_84ee_e94b_8c82,
    0x17fa_81cf_6b91_7402,
    0x0915_253d_05ec_4541,
    0x729b_f23d_f0f3_5d0d,
    0x9a14_672a_29c1_b934,
];

/// (hash, argument slots): the model in slot 0, the position in slots 1-2, zeros after.
pub const CREATE: &[(u64, u8)] = &[
    (0x4549_74ad_8f84_0a43, 3),
    (0xc22a_05a7_045f_73af, 12),
    (0x81f5_6748_76e7_fb8d, 14),
];

pub const MODELS: &[&str] = &[
    "sultan",
    "blista",
    "asea",
    "faggio",
    "bmx",
    "police",
    "taxi",
    "issi2",
    "dominator",
    "infernus",
    "banshee",
    "buffalo",
    "washington",
    "emperor",
    "rebel",
    "sanchez",
    "tornado",
    "adder",
];

pub const LOAD_TICKS: u32 = 60;
pub const AHEAD: [f32; 3] = [4.0, 0.0, 0.5];
pub const NEAR: f32 = 5.0;
/// With the camera read (`VICTORY_TRAINER_CAMERA=1`), Spawn puts the vehicle this far from the
/// player along where the camera looks, level: in view.
pub const VIEW_AHEAD_M: f32 = 6.0;
/// The game ticks after a create at which the new entity's position is logged again.
pub const FOLLOW_TICKS: [u32; 5] = [1, 5, 30, 90, 300];
static FOLLOW: Mutex<Option<([u64; 2], u32)>> = Mutex::new(None);

/// `at` moved [`VIEW_AHEAD_M`] along `forward` made level (none, or straight up: [`AHEAD`]).
pub fn in_view(at: [f32; 3], forward: Option<[f32; 3]>) -> [f32; 3] {
    match forward {
        Some([x, y, _]) if (x * x + y * y).sqrt() > 1e-3 => {
            let n = (x * x + y * y).sqrt();
            [at[0] + x / n * VIEW_AHEAD_M, at[1] + y / n * VIEW_AHEAD_M, at[2] + AHEAD[2]]
        }
        _ => [at[0] + AHEAD[0], at[1] + AHEAD[1], at[2] + AHEAD[2]],
    }
}

pub fn camera_forward() -> Option<[f32; 3]> {
    if !crate::camera::on() {
        return None;
    }
    crate::camera::latest().and_then(|c| c.camera).map(|c| c.forward)
}

/// Logs the last created entity's position at [`FOLLOW_TICKS`] after its create.
fn follow(call: &mut Native) {
    let mut f = lock(&FOLLOW);
    let Some((h, t)) = f.as_mut() else { return };
    *t += 1;
    if FOLLOW_TICKS.contains(t) {
        let pos = coords(call, *h).map_or_else(|| "no position".into(), show);
        tracing::info!("mod menu: vehicle follow: tick {t}: {:016x}{:016x} at {pos}", h[1], h[0]);
    }
    if *t >= FOLLOW_TICKS[FOLLOW_TICKS.len() - 1] {
        *f = None;
    }
}

/// The loaded archetype store entries grouped by their model's vtable: (vtable rva, count, first
/// hash), most first; `model`'s vtable rva.
pub fn store_kinds(read: Read, base: usize, model: u32) -> Option<(Vec<(usize, usize, u32)>, Option<usize>)> {
    let hdr = le(read, base + STORE_RVA, 8)? as usize;
    let count = (le(read, hdr + 0x14, 4)? as usize).min(MAX_REGISTRY * 8);
    let offs = le(read, hdr + 0x18, 8)? as usize;
    let b = le(read, base + STORE_BASE_RVA, 8)? as usize;
    let raw = read(offs, count * 4)?;
    let mut groups: Vec<(usize, usize, u32)> = Vec::new();
    let mut mine = None;
    for o in raw.chunks_exact(4) {
        let o = u32::from_le_bytes(o.try_into().ok()?) as usize;
        let Some(e) = (o != 0).then(|| read(b + o + 0x10, 0x14)).flatten() else { continue };
        let m = u64::from_le_bytes(e[0..8].try_into().ok()?) as usize;
        let hash = u32::from_le_bytes(e[0x10..0x14].try_into().ok()?);
        if e[9] != 1 || m == 0 {
            continue;
        }
        let Some(vt) = le(read, m, 8) else { continue };
        let vt = (vt as usize).wrapping_sub(base);
        if hash == model {
            mine = Some(vt);
        }
        match groups.iter_mut().find(|g| g.0 == vt) {
            Some(g) => g.1 += 1,
            None => groups.push((vt, 1, hash)),
        }
    }
    groups.sort_by(|a, b| b.1.cmp(&a.1));
    Some((groups, mine))
}

/// A name or a hash in hex (`0x...`).
pub fn model_hash(v: &str) -> Option<u32> {
    let v = v.trim();
    if v.is_empty() {
        return None;
    }
    match v.strip_prefix("0x") {
        Some(h) => u32::from_str_radix(&h.replace('_', ""), 16).ok(),
        None => Some(joaat(v)),
    }
}

/// The models to try: `VICTORY_MOD_MENU_VEHICLE_MODELS` first, then up to [`REAL_TRY`] of the
/// title's models (`real`: its first `loaded` ones, loaded now, before any other; then spread over
/// the rest, those in the model map first), then [`MODELS`].
pub fn models(env: Option<&str>, real: &[u32], loaded: usize) -> Vec<u32> {
    let mut out: Vec<u32> = env
        .unwrap_or("")
        .split(',')
        .filter_map(model_hash)
        .collect();
    let loaded = loaded.min(real.len()).min(REAL_TRY);
    for &h in &real[..loaded] {
        if !out.contains(&h) {
            out.push(h);
        }
    }
    let real = &real[loaded..];
    let step = real.len().div_ceil(REAL_TRY).max(1);
    // With no registry the guesses are GTA V names: part AF box 6 tried all 18 for 135 s and none
    // spawned, so only the first few are tried then.
    let guesses = MODELS
        .iter()
        .take(if real.is_empty() {
            GUESS_TRY
        } else {
            MODELS.len()
        })
        .map(|m| joaat(m));
    for h in real
        .iter()
        .step_by(step)
        .take(REAL_TRY)
        .copied()
        .chain(guesses)
    {
        if !out.contains(&h) {
            out.push(h);
        }
    }
    out
}

/// What Find vehicle found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub create: u64,
    pub slots: usize,
    pub model: u32,
    /// 0: none needed or none found.
    pub request: u64,
    pub loaded: u64,
}

static FOUND: Mutex<Option<Found>> = Mutex::new(None);
static LAST: Mutex<String> = Mutex::new(String::new());

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn found() -> Option<Found> {
    *lock(&FOUND)
}

pub fn set_found(f: Found) {
    *lock(&FOUND) = Some(f);
}

fn ahead(at: [f32; 3]) -> [f32; 3] {
    [at[0] + AHEAD[0], at[1] + AHEAD[1], at[2] + AHEAD[2]]
}

fn create_args(model: u32, slots: usize, at: [f32; 3]) -> Vec<u64> {
    let mut a = vec![0u64; slots.max(3)];
    a[0] = u64::from(model);
    a[1..3].copy_from_slice(&pack(at));
    a
}

/// Calls `create` and reads the new entity back: Some((handle, position)) when it stands within
/// [`NEAR`] m of `at`.
fn try_create(
    call: &mut Native,
    create: u64,
    slots: usize,
    model: u32,
    at: [f32; 3],
) -> Result<([u64; 2], [f32; 3]), String> {
    let Some([lo, hi, ..]) = call(create, &create_args(model, slots, at)) else {
        return Err("no call (faulted or not in this build)".into());
    };
    if lo | hi == 0 {
        return Err("no entity".into());
    }
    *lock(&FOLLOW) = Some(([lo, hi], 0));
    let Some(pos) = coords(call, [lo, hi]) else {
        return Err("no position".into());
    };
    if pos == [0.0; 3] {
        // GET_ENTITY_COORDS does not resolve a created entity's handle (it reads 0,0,0 for 300
        // ticks), yet the entity stands where it was asked (part 22b PNGs): a handle is the call
        // having worked.
        return Ok(([lo, hi], at));
    }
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

fn loaded_bits(call: &mut Native, model: u32) -> Vec<bool> {
    LOADED
        .iter()
        .map(|&l| call(l, &[u64::from(model)]).is_some_and(|r| r[0] & 0xff == 1))
        .collect()
}

enum Phase {
    Request {
        r: usize,
        wait: u32,
        before: Vec<bool>,
    },
    Create {
        c: usize,
    },
}

/// Find vehicle's state, one step per game tick.
pub struct VehicleFind {
    models: Vec<u32>,
    /// Waiting for the registry: the setting's models, and ticks waited.
    pending: Option<(Option<String>, u32)>,
    m: usize,
    phase: Phase,
    request: u64,
    loaded: u64,
    pub found: Option<Found>,
    pub done: bool,
}

impl VehicleFind {
    pub fn new(models: Vec<u32>) -> Self {
        Self {
            models,
            pending: None,
            m: 0,
            phase: Phase::Request {
                r: 0,
                wait: 0,
                before: Vec::new(),
            },
            request: 0,
            loaded: 0,
            found: None,
            done: false,
        }
    }

    /// Find vehicle over the title's registry models: waits up to [`REAL_WAIT`] ticks for the
    /// game thread to read the registry, then builds the list ([`models`]).
    pub fn from_title(env: Option<String>) -> Self {
        want_real();
        Self {
            pending: Some((env, 0)),
            ..Self::new(Vec::new())
        }
    }

    pub fn status(&self) -> String {
        if self.pending.is_some() {
            return "reading the title's vehicle registry".into();
        }
        match (self.found, self.done) {
            (Some(f), _) => format!("found {:#018x} with {}", f.create, label(f.model)),
            (None, true) => format!("none of {} models spawned", self.models.len()),
            (None, false) => format!("model {}/{}", self.m + 1, self.models.len()),
        }
    }

    fn next_model(&mut self) {
        self.m += 1;
        self.request = 0;
        self.loaded = 0;
        self.phase = Phase::Request {
            r: 0,
            wait: 0,
            before: Vec::new(),
        };
    }

    pub fn tick(&mut self, call: &mut Native, log: &mut dyn FnMut(String)) {
        if self.done {
            return;
        }
        if let Some((env, waited)) = self.pending.as_mut() {
            let real = real();
            if real.is_empty() && *waited < REAL_WAIT {
                *waited += 1;
                return;
            }
            self.models = models(env.as_deref(), &real, REAL_LOADED.load(Relaxed));
            log(format!(
                "vehicle find: {} models ({} in the title's registry, {} of them tried first after the setting's)",
                self.models.len(),
                real.len(),
                real.len().min(REAL_TRY)
            ));
            self.pending = None;
        }
        let Some(&model) = self.models.get(self.m) else {
            log(format!(
                "vehicle find: none of {} models spawned",
                self.models.len()
            ));
            self.done = true;
            return;
        };
        match &mut self.phase {
            Phase::Request { r, wait, before } => {
                let Some(&(req, slots)) = REQUEST.get(*r) else {
                    self.phase = Phase::Create { c: 0 };
                    return;
                };
                if *wait == 0 {
                    *before = loaded_bits(call, model);
                    log(format!(
                        "vehicle find model {:#010x} request try {}/{} {req:#018x}",
                        model,
                        *r + 1,
                        REQUEST.len()
                    ));
                    let mut a = vec![0u64; usize::from(slots)];
                    a[0] = u64::from(model);
                    if call(req, &a).is_none() {
                        log(format!("vehicle find skip {req:#018x}: no call"));
                        *r += 1;
                        return;
                    }
                }
                *wait += 1;
                let now = loaded_bits(call, model);
                let flipped = before.iter().zip(&now).position(|(b, n)| !*b && *n);
                if let Some(i) = flipped {
                    self.request = req;
                    self.loaded = LOADED[i];
                    log(format!(
                        "vehicle find request {req:#018x} loaded {:#018x} after {} ticks",
                        LOADED[i], wait
                    ));
                    self.phase = Phase::Create { c: 0 };
                } else if *wait >= LOAD_TICKS {
                    *r += 1;
                    *wait = 0;
                }
            }
            Phase::Create { c } => {
                let Some(&(create, slots)) = CREATE.get(*c) else {
                    log(format!(
                        "vehicle find model {model:#010x}: no create native spawned it"
                    ));
                    self.next_model();
                    return;
                };
                let Some(at) = player(call).and_then(|p| coords(call, p)).map(ahead) else {
                    return;
                };
                log(format!(
                    "vehicle find model {model:#010x} create try {}/{} {create:#018x} at {}",
                    *c + 1,
                    CREATE.len(),
                    show(at)
                ));
                match try_create(call, create, usize::from(slots), model, at) {
                    Ok((h, pos)) => {
                        let f = Found {
                            create,
                            slots: usize::from(slots),
                            model,
                            request: self.request,
                            loaded: self.loaded,
                        };
                        log(format!(
                            "vehicle find found create {create:#018x} model {model:#010x} \
                             request {:#018x} loaded {:#018x}: entity {:016x}{:016x} at {}",
                            f.request,
                            f.loaded,
                            h[1],
                            h[0],
                            show(pos)
                        ));
                        self.found = Some(f);
                        self.done = true;
                    }
                    Err(e) => {
                        log(format!("vehicle find no {create:#018x}: {e}"));
                        *c += 1;
                    }
                }
            }
        }
    }
}

/// The Spawn row's job: request, wait for loaded, create ahead of the player.
struct Spawn {
    wait: u32,
}

static SPAWN: Mutex<Option<Spawn>> = Mutex::new(None);
static SPAWNING: AtomicBool = AtomicBool::new(false);

pub const SPAWN_CHOICES: &[&str] = &["spawn"];

pub fn spawn_set(_: &str) {
    if found().is_none() {
        *lock(&LAST) = "vehicle spawn not found yet: run Find vehicle".into();
        return;
    }
    *lock(&SPAWN) = Some(Spawn { wait: 0 });
    SPAWNING.store(true, Relaxed);
}

pub fn spawn_get() -> String {
    let last = lock(&LAST);
    if !last.is_empty() {
        return last.clone();
    }
    match found() {
        Some(f) if spawn_model(&f) == 0 => format!("a loaded model via {:#018x}", f.create),
        Some(f) => format!("{} via {:#018x}", label(spawn_model(&f)), f.create),
        None => "not found yet: run Find vehicle".into(),
    }
}

/// The game-thread step of the Spawn row; one atomic load while idle.
pub fn spawn_tick(call: &mut Native) {
    follow(call);
    if !SPAWNING.load(Relaxed) {
        return;
    }
    let mut job = lock(&SPAWN);
    let (Some(s), Some(f)) = (job.as_mut(), found()) else {
        SPAWNING.store(false, Relaxed);
        return;
    };
    let pick = spawn_model(&f);
    let model = u64::from(pick);
    if pick == 0 {
        let line = "vehicle spawn failed: no vehicle model is loaded nearby (pick one in Vehicle model)";
        tracing::info!("mod menu: {line}");
        *lock(&LAST) = line.into();
        SPAWN_NEW.store(true, Relaxed);
        *job = None;
        SPAWNING.store(false, Relaxed);
        return;
    }
    if s.wait == 0 && f.request != 0 {
        call(f.request, &[model, 0]);
    }
    s.wait += 1;
    let ready = match loaded_now(pick) {
        Some(l) => l,
        None => f.loaded == 0 || call(f.loaded, &[model]).is_some_and(|r| r[0] & 0xff == 1),
    };
    if !ready && s.wait < LOAD_TICKS {
        return;
    }
    if let Some(base) = super::image_base() {
        let line = match vehicle_entries(&live_read, base) {
            Ok(all) => {
                let known: Vec<String> = PREFERRED
                    .iter()
                    .map(|n| {
                        let e = all.iter().find(|e| e.0 == joaat(n));
                        format!("{n}={}", e.map_or("absent", |e| if e.1 { "loaded" } else { "known" }))
                    })
                    .collect();
                format!(
                    "{} entries, {} loaded; {}",
                    all.len(),
                    all.iter().filter(|e| e.1).count(),
                    known.join(" ")
                )
            }
            Err(e) => e,
        };
        tracing::info!("mod menu: vehicle store (+0xaae38b8): {line}");
    }
    if let Some(base) = super::image_base()
        && let Some((kinds, mine)) = store_kinds(&live_read, base, pick)
    {
        let top: Vec<String> =
            kinds.iter().take(8).map(|(v, n, h)| format!("{v:#x}x{n}({h:#010x})")).collect();
        tracing::info!(
            "mod menu: vehicle spawn: model {pick:#010x} vtable {mine:#x?}; loaded store by vtable: {}",
            top.join(" ")
        );
    }
    let fwd = camera_forward();
    let k = SPAWNS.fetch_add(1, Relaxed);
    let line = match player(call).and_then(|p| coords(call, p)).map(|p| row(in_view(p, fwd), fwd, k)) {
        Some(at) => match try_create(call, f.create, f.slots, pick, at) {
            Ok((h, pos)) => {
                *lock(&SPAWNED) = Some((pick, h));
                format!(
                    "vehicle spawned {} {:016x}{:016x} at {} ({:.1} m from the spot)",
                    label(pick),
                    h[1],
                    h[0],
                    show(pos),
                    dist(pos, at)
                )
            }
            Err(e) => format!("vehicle spawn failed: {e}"),
        },
        None => "vehicle spawn: no player".into(),
    };
    tracing::info!("mod menu: {line}");
    *lock(&LAST) = line;
    SPAWN_NEW.store(true, Relaxed);
    *job = None;
    SPAWNING.store(false, Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_reads_refuse_kernel_and_wrapping_ranges() {
        assert_eq!(live_read(usize::MAX, 8), None);
        assert_eq!(live_read(0xffff_8000_0000_0000, 8), None);
        assert_eq!(live_read(0, 8), None);
    }

    #[test]
    fn a_row_of_spawns_steps_sideways() {
        let f = Some([0.0, 1.0, 0.0]);
        assert_eq!(row([0.0, 0.0, 1.0], f, 0), [0.0, 0.0, 1.0]);
        assert_eq!(row([0.0, 0.0, 1.0], f, 1), [-ROW_M, 0.0, 1.0]);
        assert_eq!(row([0.0, 0.0, 1.0], f, 2), [ROW_M, 0.0, 1.0]);
        assert_eq!(row([0.0, 0.0, 1.0], None, 3), [0.0, 2.0 * ROW_M, 1.0]);
    }

    #[test]
    fn spawn_prefers_a_known_vehicle_loaded_now() {
        let police = joaat("police");
        let taxi = joaat("taxi");
        assert_eq!(pick_loaded(&[(7, true), (taxi, true), (police, false)]), Some(taxi));
        assert_eq!(pick_loaded(&[(7, false), (9, true)]), Some(9));
        assert_eq!(pick_loaded(&[(police, true), (taxi, true)]), Some(police));
        assert_eq!(pick_loaded(&[(7, false)]), None);
    }

    #[test]
    fn in_view_goes_level_along_the_camera() {
        let at = in_view([10.0, 20.0, 1.0], Some([0.0, 3.0, -4.0]));
        assert_eq!(at, [10.0, 20.0 + VIEW_AHEAD_M, 1.0 + AHEAD[2]]);
        assert_eq!(in_view([1.0, 1.0, 1.0], None), [5.0, 1.0, 1.5]);
        assert_eq!(in_view([1.0, 1.0, 1.0], Some([0.0, 0.0, 1.0])), [5.0, 1.0, 1.5]);
    }
    use crate::modmenu::model::{NATIVE_GET_ENTITY_COORDS, NATIVE_PLAYER_PED_ID};
    use crate::modmenu::teleport::unpack;

    /// One model (`good`) streams in a few ticks after request `REQUEST[2]` and spawns through
    /// `CREATE[1]`; `CREATE[0]` returns an entity far away.
    struct World {
        good: u32,
        requested_at: Option<u32>,
        tick: u32,
        loaded: bool,
        spawned: Vec<[f32; 3]>,
    }

    impl World {
        fn call(&mut self, h: u64, a: &[u64]) -> Option<[u64; 4]> {
            match h {
                NATIVE_PLAYER_PED_ID => Some([1, 2, 0, 0]),
                NATIVE_GET_ENTITY_COORDS => {
                    let at = match a[0] {
                        1 => [10.0, 20.0, 1.0],
                        9 => [500.0, 0.0, 0.0],
                        i => self.spawned[(i - 100) as usize],
                    };
                    let [x, y] = pack(at);
                    Some([x, y, 0, 0])
                }
                _ if h == REQUEST[2].0 => {
                    if a[0] as u32 == self.good {
                        self.requested_at = Some(self.tick);
                    }
                    Some([0; 4])
                }
                _ if h == LOADED[4] => {
                    Some([u64::from(self.loaded && a[0] as u32 == self.good), 0, 0, 0])
                }
                _ if h == CREATE[0].0 => Some([9, 9, 0, 0]),
                _ if h == CREATE[1].0 => {
                    if !self.loaded || a[0] as u32 != self.good {
                        return Some([0; 4]);
                    }
                    assert_eq!(a.len(), 12);
                    self.spawned.push(unpack([a[1], a[2], 0, 0]));
                    Some([99 + self.spawned.len() as u64, 7, 0, 0])
                }
                _ if REQUEST.iter().any(|r| r.0 == h) || LOADED.contains(&h) => Some([0; 4]),
                _ => None,
            }
        }

        fn frame(&mut self) {
            self.tick += 1;
            if self.requested_at.is_some_and(|t| self.tick >= t + 3) {
                self.loaded = true;
            }
        }
    }

    #[test]
    fn find_vehicle_names_request_loaded_and_create_by_reading_the_entity_back() {
        let good = joaat("sultan");
        let mut w = World {
            good,
            requested_at: None,
            tick: 0,
            loaded: false,
            spawned: Vec::new(),
        };
        let mut f = VehicleFind::new(vec![0x1111, good]);
        let mut lines = Vec::new();
        for _ in 0..2000 {
            f.tick(&mut |h, a| w.call(h, a), &mut |s| lines.push(s));
            w.frame();
            if f.done {
                break;
            }
        }
        let found = f.found.unwrap_or_else(|| panic!("{lines:?}"));
        assert_eq!(
            found,
            Found {
                create: CREATE[1].0,
                slots: 12,
                model: good,
                request: REQUEST[2].0,
                loaded: LOADED[4],
            }
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("model 0x00001111: no create native spawned it"))
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("entity at 500.0 0.0 0.0 (")),
            "far is not it"
        );
        assert!(dist(w.spawned[0], [14.0, 20.0, 1.5]) < 0.01);
        // The Spawn row then goes through what was found.
        set_found(found);
        w.loaded = false;
        w.requested_at = None;
        spawn_set("spawn");
        for _ in 0..20 {
            spawn_tick(&mut |h, a| w.call(h, a));
            w.frame();
        }
        assert_eq!(w.spawned.len(), 2, "{}", spawn_get());
        assert!(
            spawn_get().starts_with("vehicle spawned"),
            "{}",
            spawn_get()
        );
    }

    #[test]
    fn models_come_from_the_setting_first() {
        let m = models(Some("0xDEAD_BEEF, sultan ,"), &[], 0);
        assert_eq!(m[0], 0xdead_beef);
        assert_eq!(m[1], joaat("sultan"));
        assert_eq!(m.iter().filter(|&&h| h == joaat("sultan")).count(), 1);
        assert_eq!(models(None, &[], 0).len(), GUESS_TRY);
        assert_eq!(model_hash("0xzz"), None);
        // The registry's models come after the setting's and before the guesses, spread over it.
        let real: Vec<u32> = (1..=100).map(|i| 0x1000_0000 + i).collect();
        let m = models(Some("0xdead_beef"), &real, 0);
        assert_eq!(m[0], 0xdead_beef);
        assert_eq!(&m[1..4], &[0x1000_0001, 0x1000_0006, 0x1000_000b]);
        assert_eq!(m.len(), 1 + 20 + MODELS.len(), "every 5th of 100: 20, at most REAL_TRY");
        assert_eq!(m[21], joaat(MODELS[0]));
        let many: Vec<u32> = (1..=1000).collect();
        assert_eq!(models(None, &many, 0).len(), REAL_TRY + MODELS.len());
        // Loaded models (the store's first ones) are tried first, in order, before the spread.
        let m = models(None, &real, 3);
        assert_eq!(&m[..4], &[0x1000_0001, 0x1000_0002, 0x1000_0003, 0x1000_0004]);
    }

    /// Memory as the title lays it out: (address, bytes) regions.
    struct Mem(Vec<(usize, Vec<u8>)>);

    impl Mem {
        fn read(&self, at: usize, len: usize) -> Option<Vec<u8>> {
            self.0.iter().find_map(|(a, b)| {
                let off = at.checked_sub(*a)?;
                b.get(off..off + len).map(<[u8]>::to_vec)
            })
        }
        fn put(&mut self, at: usize, bytes: &[u8]) {
            self.0.push((at, bytes.to_vec()));
        }
    }

    const BASE: usize = 0x1_0000_0000;

    /// A registry of `hashes` (in that order) and a model map of capacity 8 holding `mapped`.
    fn title(hashes: &[u32], mapped: &[u32]) -> Mem {
        let mut m = Mem(Vec::new());
        m.put(BASE + REGISTRY_COUNT_RVA, &(hashes.len() as u16).to_le_bytes());
        m.put(BASE + REGISTRY_RVA, &0x2000u64.to_le_bytes());
        let mut ptrs = Vec::new();
        for (i, &h) in hashes.iter().enumerate() {
            let at = 0x3000 + i * 0x100;
            ptrs.extend((at as u64).to_le_bytes());
            let mut e = vec![0u8; 0x10];
            e[ENTRY_HASH..ENTRY_HASH + 4].copy_from_slice(&h.to_le_bytes());
            m.put(at, &e);
        }
        m.put(0x2000, &ptrs);
        m.put(BASE + MAP_CAP_RVA, &8u32.to_le_bytes());
        m.put(BASE + MAP_RVA, &0x4000u64.to_le_bytes());
        let mut map = vec![0u8; 8 * 16];
        for &h in mapped {
            let mut i = map_slot(h, 7) as usize;
            while map[i * 16..i * 16 + 4] != [0; 4] {
                i = (i + 1) & 7;
            }
            map[i * 16..i * 16 + 4].copy_from_slice(&h.to_le_bytes());
            map[i * 16 + 8..i * 16 + 16].copy_from_slice(&0x7777u64.to_le_bytes());
        }
        m.put(0x4000, &map);
        m
    }

    #[test]
    fn the_registry_is_read_checked_and_the_mapped_models_come_first() {
        assert_eq!(map_slot(0x1234_5678, u32::MAX), 0xe37c_d1bc, "murmur3's finaliser");
        let police = joaat("police");
        assert_eq!(police, 0x79fb_b0c5);
        let hashes = [0x0000_0010, 0x0000_0020, police, 0xf000_0000];
        let mem = title(&hashes, &[police, 0xf000_0000, 0x0000_0099]);
        let read = |at, len| mem.read(at, len);
        assert_eq!(read_registry(&read, BASE), Ok(hashes.to_vec()));
        assert_eq!(in_map(&read, BASE, police), Some(true));
        assert_eq!(in_map(&read, BASE, 0x0000_0099), Some(true), "past a collision too");
        assert_eq!(in_map(&read, BASE, 0x20), Some(false));
        let (models, loaded, line) = real_models(&read, BASE).unwrap();
        assert_eq!(loaded, 0, "the registry list gives no loaded count");
        assert_eq!(models, vec![police, 0xf000_0000, 0x10, 0x20]);
        assert!(
            line.starts_with(
                "vehicle models 4 from the title's registry (2 in the model map, 1 named): police 0xf0000000"
            ),
            "{line}"
        );
        assert_eq!(label(0x10), "0x00000010");
        assert_eq!(known(joaat("adder")), Some("adder"));
        // Anything but a sorted, non-null, readable registry is refused.
        let unsorted = title(&[0x20, 0x10], &[]);
        assert_eq!(
            read_registry(&|a, l| unsorted.read(a, l), BASE),
            Err("not sorted by hash: not the registry".into())
        );
        let empty = title(&[], &[]);
        assert_eq!(
            read_registry(&|a, l| empty.read(a, l), BASE),
            Err("empty (not loaded yet)".into())
        );
        assert!(read_registry(&|_, _| None, BASE).is_err());
        assert_eq!(in_map(&|_, _| None, BASE, police), None);
        let mut zero = title(&[0x10], &[]);
        zero.0[0].1 = 9000u16.to_le_bytes().to_vec();
        assert!(read_registry(&|a, l| zero.read(a, l), BASE).unwrap_err().contains("out of range"));
    }

    #[test]
    fn the_model_row_steps_through_the_registry() {
        assert_eq!(step_pick(5, 10, false, "prev"), 0, "the first press picks the first");
        assert_eq!(step_pick(0, 10, true, "next"), 1);
        assert_eq!(step_pick(0, 10, true, "prev"), 9);
        assert_eq!(step_pick(9, 10, true, "next"), 0);
        use crate::menu::state::step_value;
        let kind = crate::menu::model::Kind::Choice(PICK_CHOICES);
        assert_eq!(step_value("MOD_VEHICLE_MODEL", kind, "police (3/9)", 1).as_deref(), Some("next"));
        assert_eq!(step_value("MOD_VEHICLE_MODEL", kind, "police (3/9)", -1).as_deref(), Some("prev"));
    }

    #[test]
    fn find_vehicle_over_the_title_waits_for_the_registry_then_tries_it_first() {
        let mut f = VehicleFind::from_title(Some("0xdead_beef".into()));
        assert_eq!(f.status(), "reading the title's vehicle registry");
        let mut lines = Vec::new();
        for _ in 0..=REAL_WAIT {
            f.tick(&mut |_, _| None, &mut |s| lines.push(s));
        }
        assert!(lines[0].starts_with("vehicle find: "), "{lines:?}");
        assert_eq!(f.models[0], 0xdead_beef);
        assert!(f.models.contains(&joaat("sultan")), "the guesses still come last");
    }
}
