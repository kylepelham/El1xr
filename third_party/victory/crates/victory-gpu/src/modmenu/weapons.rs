//! (El1xr) Weapons through the game's own inventory functions, the way a pickup adds one
//! (`VICTORY_TRAINER_EXTRAS=1` with `VICTORY_TRAINER_DIRECT=1`; words `give`, `swap`, `equip`,
//! `inventory`, `weapons`):
//! - the weapon list is the item-definition registry's weapon items (type `joaat("weapon")`), each
//!   with the game's own label;
//! - give: find the weapon info, ask the inventory whether it can take it (no: full, or the game
//!   refuses here, e.g. in Jason's neighbourhood), then add it with a pickup's request;
//! - equip: the ped's equip component takes an equip request for the inventory item;
//! - swap: when the inventory cannot take the weapon, a carried one is equipped and dropped first.
//!
//! Addresses and structure offsets for Xbox `game_scarlett_master.exe` 1.0.2.1 (PE timestamp
//! `0x6AF783D4`) are from VIper's map (Ancient-Souzou/Whiplash-Contribution `3776744b22`,
//! `viper-layout/src/game.rs`, LGPL-2.1) as cold-project-vi `475d0da1` (GPL-3.0) uses them; see
//! THIRD_PARTY.md. Each function's first bytes are compared before any call.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::cheat::{self, joaat};
use super::teleport::{Native, player};
use super::vehicle::{Read, live_read};
use super::vmcall::call;

pub const LOCAL_PLAYER_PED: usize = 0xab5_6e38;
pub const ENTITY_ID: usize = 0x9c;
pub const INVENTORY_GET: usize = 0x50a_b0d0;
pub const INVENTORY_QUERY: usize = 0x190;
pub const WEAPON_INFO_FIND: usize = 0x8_1790;
pub const CAN_ADD_WEAPON: usize = 0x2ec_72c0;
pub const ADD_WEAPON: usize = 0x2ee_4c60;
pub const FIND_ITEM_BY_DEF: usize = 0x1ae_eb20;
pub const EQUIP_COMPONENT: usize = 0x50e_1520;
pub const EQUIP_REQUEST: usize = 0x53_2b80;
pub const WEAPON_MGR_COMPONENT: usize = 0x4f3_a1d0;
pub const ITEMDEF_REGISTRY: usize = 0xabb_75a0;
pub const ITEMDEF_NAME_LABEL: usize = 0x306_1ef0;
pub const TEXT_GET_STRING: usize = 0x10f_bf80;
pub const MAKE_REF: usize = 0x2a_6520;
pub const SET_WEAPONS_ENABLED: usize = 0x4aa_44c0;

/// The first bytes of each function called (the build check).
pub const PROLOGUES: [(usize, &[u8]); 12] = [
    (
        INVENTORY_GET,
        &[
            0x48, 0x83, 0xec, 0x28, 0xe8, 0x17, 0x00, 0x00, 0x00, 0x48, 0x85, 0xc0,
        ],
    ),
    (
        WEAPON_INFO_FIND,
        &[
            0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x28,
        ],
    ),
    (
        CAN_ADD_WEAPON,
        &[
            0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x48,
        ],
    ),
    (
        ADD_WEAPON,
        &[
            0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81,
            0xec, 0xd8,
        ],
    ),
    (
        FIND_ITEM_BY_DEF,
        &[
            0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xec, 0xd0, 0x00, 0x00, 0x00,
        ],
    ),
    (
        EQUIP_COMPONENT,
        &[
            0x89, 0xc8, 0x25, 0x00, 0x00, 0x3e, 0x00, 0x3d, 0x00, 0x00, 0x06, 0x00,
        ],
    ),
    (
        EQUIP_REQUEST,
        &[0x48, 0x83, 0xec, 0x68, 0xc4, 0xc1, 0x7c, 0x10, 0x01],
    ),
    (
        WEAPON_MGR_COMPONENT,
        &[
            0x89, 0xc8, 0x25, 0x00, 0x00, 0x3e, 0x00, 0x3d, 0x00, 0x00, 0x06, 0x00,
        ],
    ),
    (
        ITEMDEF_NAME_LABEL,
        &[0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x44, 0x89, 0xc3],
    ),
    (
        TEXT_GET_STRING,
        &[0x48, 0x83, 0xec, 0x28, 0x41, 0x89, 0xd0, 0x89, 0xca],
    ),
    (
        MAKE_REF,
        &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x38],
    ),
    (
        SET_WEAPONS_ENABLED,
        &[
            0x53, 0x48, 0x83, 0xec, 0x30, 0x48, 0x8b, 0x01, 0x48, 0x8b, 0x49, 0x08,
        ],
    ),
];

/// Item definitions: the table at +0x58, its u16 count at +0x60, 104-byte records from +8;
/// in a record the item hash at +0x08 and its type at +0x10.
pub const REG_TABLE: usize = 0x58;
pub const REG_COUNT: usize = 0x60;
pub const REC: usize = 104;
pub const REC_FIRST: usize = 8;
pub const REC_HASH: usize = 0x08;
pub const REC_TYPE: usize = 0x10;
pub const ITEM_TYPE_WEAPON: u32 = 0xe68a_4a98;
/// Weapon items the game keeps out of reach.
pub const HIDDEN: [u32; 3] = [0x86c4_f67d, 0x0621_0773, 0x3858_6be1];
/// The add request (0x88 bytes): weapon +0x64, source +0x70 (a pickup), ammo +0x74, slot +0x78
/// (none asked).
pub const REQ_LEN: usize = 0x88;
pub const REQ_HASH: usize = 0x64;
pub const REQ_SOURCE: usize = 0x70;
pub const SOURCE_PICKUP: u32 = 0xbc93_f7c8;
pub const REQ_AMMO: usize = 0x74;
pub const REQ_SLOT: usize = 0x78;
pub const NO_SLOT: u32 = 0xa121_2100;
pub const CALLBACK_LEN: usize = 0x70;
pub const AMMO: u32 = 9999;
/// Equip request (0x30 bytes): mode, 3, two flags at +0x0d; mode 1 when the weapon manager's
/// byte +0x49 has 0x10, else 2. The inventory item's key is at item +0x20.
pub const EQUIP_LEN: usize = 0x30;
pub const MGR_EQUIP_MODE: usize = 0x49;
pub const MGR_ENABLED: usize = 0x1454;
pub const ITEM_KEY: usize = 0x20;
/// The inventory's item groups: container +0x10, count +0x60, groups +0x68 (400 bytes each:
/// 16 control bytes, then 16 entries of 24 with the item at +16), item definition at item +0x38.
pub const INV_CONTAINER: usize = 0x10;
pub const GROUP_COUNT: usize = 0x60;
pub const GROUPS: usize = 0x68;
pub const GROUP: usize = 400;
pub const ITEM_DEF: usize = 0x38;

pub const UNARMED: u32 = 0x5595_784f;
/// What this trainer gave this session, oldest first (a swap drops the newest of these when no
/// carried weapon shares the new one's group).
static GIVEN: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// The carry class of a weapon group: the game keeps a few of each (measured: two sidearms;
/// r32/r33/smoke refused a third pistol or a micro SMG with two pistols carried).
pub fn class(group: u32) -> &'static str {
    match group {
        0x18d5_fa97 | 0xbe5b_8969 | 0xc6e9_a5c5 => "sidearm",
        0x39d5_c192 | 0x3343_1399 | 0xb7bb_d827 | 0x451b_04bc | 0xa27a_4f9f | 0x9928_27f7 => {
            "long gun"
        }
        0xd493_21d4 => "melee",
        0x5c4c_5883 => "thrown",
        _ => "other",
    }
}

/// The weapon a swap drops for `new` (group `g`): a carried one of the same group, else of the
/// same carry class; the newest given here first, else the last carried. Never `new`, Unarmed or
/// a tool (class "other").
pub fn pick_victim(carried: &[(u32, u32)], g: u32, given: &[u32], new: u32) -> Option<u32> {
    let ok = |&&(h, cg): &&(u32, u32)| h != new && h != UNARMED && class(cg) != "other";
    let pick = |want: &dyn Fn(u32) -> bool| {
        let c: Vec<u32> = carried
            .iter()
            .filter(ok)
            .filter(|(_, cg)| want(*cg))
            .map(|(h, _)| *h)
            .collect();
        given
            .iter()
            .rev()
            .find(|h| c.contains(h))
            .or(c.last())
            .copied()
    };
    pick(&|cg| cg == g).or_else(|| pick(&|cg| class(cg) == class(g)))
}

/// Per carry class, how many weapons were carried when the game refused one more (the limit as
/// measured this session).
static LIMITS: Mutex<Vec<(&'static str, usize)>> = Mutex::new(Vec::new());

/// Each carry class with the weapons carried in it now and its measured limit, if one was hit.
pub fn class_counts(items: &[Item]) -> Vec<(&'static str, usize, Option<usize>)> {
    let limits = lock(&LIMITS).clone();
    ["sidearm", "long gun", "melee", "thrown"]
        .into_iter()
        .map(|c| {
            let n = items
                .iter()
                .filter(|i| i.carried && class(i.group) == c)
                .count();
            (c, n, limits.iter().find(|l| l.0 == c).map(|l| l.1))
        })
        .collect()
}

fn note_limit(c: &'static str, n: usize) {
    let mut l = lock(&LIMITS);
    l.retain(|x| x.0 != c);
    l.push((c, n));
}

/// A weapons step longer than this is logged (it holds the title thread).
pub const SLOW: Duration = Duration::from_millis(20);
/// How often waiting jobs are stepped (each step walks the inventory once).
pub const RETRY_EVERY: Duration = Duration::from_millis(150);
pub const EQUIP_TRIES: Duration = Duration::from_secs(4);
pub const DROP_WAIT: Duration = Duration::from_millis(1500);
/// How long after [`DROP_WAIT`] a swap waits for the drawn weapon to reach the hand.
pub const DRAW_MAX: Duration = Duration::from_secs(4);
/// After the drop, the game settles this long before the give ...
pub const SETTLE: Duration = Duration::from_millis(1500);
/// ... and waits at most this much more for the dropped weapon to leave the inventory.
pub const GONE_MAX: Duration = Duration::from_secs(3);
pub const DROP_WEAPON: u64 = 0x1afd_2c98_310b_39a2;

/// A weapon item of the registry.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub hash: u32,
    pub label: String,
    pub carried: bool,
    /// GET_WEAPONTYPE_GROUP of the item (0 until read).
    pub group: u32,
}

#[derive(Clone, Debug, PartialEq)]
enum Job {
    List,
    Give {
        hash: u32,
        equip: bool,
        replace: bool,
    },
    Equip {
        hash: u32,
        until: Instant,
    },
    /// A swap: the victim was equipped at `at`; drop it, then give `hash`.
    /// `bound`: the player ped and inventory at the swap's start; another one ends the swap.
    Drop {
        victim: u32,
        hash: u32,
        at: Instant,
        bound: (usize, usize),
    },
    /// A swap after its drop: give `hash` once `victim` has left the inventory and the game has
    /// settled (from `at`), to the same player still able to take it.
    After {
        victim: u32,
        hash: u32,
        at: Instant,
        bound: (usize, usize),
    },
    Inventory,
}

struct State {
    checked: Option<Result<usize, String>>,
    /// Jobs, and whether each is quiet (led to by another: logged, not reported).
    jobs: Vec<(Job, bool)>,
    items: Vec<Item>,
    /// When the jobs were last stepped.
    stepped: Option<Instant>,
}

static STATE: Mutex<State> = Mutex::new(State {
    checked: None,
    jobs: Vec::new(),
    items: Vec::new(),
    stepped: None,
});

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn le(read: Read, at: usize, n: usize) -> Option<u64> {
    let b = read(at, n)?;
    (b.len() == n).then(|| b.iter().rev().fold(0u64, |v, &x| v << 8 | u64::from(x)))
}

fn plausible(p: usize) -> bool {
    (0x1_0000..0x7fff_ffff_0000).contains(&p) && p & 7 == 0
}

/// Whether every function starts as pinned.
pub fn check(read: Read, base: usize) -> Result<(), String> {
    for (rva, code) in PROLOGUES {
        if read(base + rva, code.len()).as_deref() != Some(code) {
            return Err(format!("+{rva:#x} is not as pinned"));
        }
    }
    Ok(())
}

/// The weapon items the game has, the label of each, carried or not (after `weapons`).
pub fn items() -> Vec<Item> {
    lock(&STATE).items.clone()
}

/// Resolves a word to a weapon hash against `items`: `0xhash`, `?PART` (a label or name holding
/// PART, preferring one not carried, or carried when `carried`), or a name (joaat).
pub fn resolve(items: &[Item], v: &str, carried: bool) -> Option<u32> {
    if let Some(h) = v.strip_prefix("0x") {
        return u32::from_str_radix(h, 16).ok();
    }
    if let Some(part) = v.strip_prefix('?') {
        let part = part.to_ascii_lowercase().replace('_', " ");
        let hit = |i: &&Item| i.label.to_ascii_lowercase().contains(&part);
        return items
            .iter()
            .filter(hit)
            .find(|i| i.carried == carried)
            .or_else(|| items.iter().find(hit))
            .map(|i| i.hash);
    }
    if v.is_empty() {
        return None;
    }
    let h = joaat(v);
    let alt = other_family(v).map(|a| joaat(&a));
    Some(match alt {
        Some(a) if !items.iter().any(|i| i.hash == h) && items.iter().any(|i| i.hash == a) => a,
        _ => h,
    })
}

/// `WEAPONSPEC_<KIND>_DEFAULT` for `WEAPON_<KIND>` and back (any case).
pub fn other_family(v: &str) -> Option<String> {
    let u = v.to_ascii_uppercase();
    if let Some(kind) = u.strip_prefix("WEAPONSPEC_") {
        return kind.strip_suffix("_DEFAULT").map(|k| format!("WEAPON_{k}"));
    }
    u.strip_prefix("WEAPON_")
        .map(|k| format!("WEAPONSPEC_{k}_DEFAULT"))
}

/// Words from [`cheat::extra`]; whether `t` was one (`raw` keeps the name's case).
pub fn word(t: &str, raw: &str) -> bool {
    let arg = |n: usize| raw.trim().get(n..).unwrap_or("").trim().to_string();
    let items = items();
    let job = match t {
        "weapons" | "weapon list" => Job::List,
        "inventory" => Job::Inventory,
        _ if t.starts_with("give ") || t.starts_with("swap ") => {
            let replace = t.starts_with("swap ");
            if replace
                && (swapping(&lock(&STATE).jobs)
                    || SWAP_BUSY.load(std::sync::atomic::Ordering::Relaxed))
            {
                cheat::report(false, &format!("{raw}: a swap is in progress"));
                return true;
            }
            match resolve(&items, &arg(5), false) {
                Some(hash) => Job::Give {
                    hash,
                    equip: true,
                    replace,
                },
                None => {
                    cheat::report(
                        false,
                        &format!("{raw}: want give|swap <WEAPON_NAME|0xhash|?label>"),
                    );
                    return true;
                }
            }
        }
        _ if t.starts_with("equip ") => match resolve(&items, &arg(6), true) {
            Some(hash) => Job::Equip {
                hash,
                until: Instant::now() + EQUIP_TRIES,
            },
            None => {
                cheat::report(
                    false,
                    &format!("{raw}: want equip <WEAPON_NAME|0xhash|?label>"),
                );
                return true;
            }
        },
        _ => return false,
    };
    let mut s = lock(&STATE);
    // A menu asks for the list or the inventory again while the last ask waits: one is enough.
    if matches!(job, Job::List | Job::Inventory) && s.jobs.iter().any(|(j, _)| *j == job) {
        return true;
    }
    s.jobs.push((job, false));
    true
}

/// The player ped, its entity id and its inventory query block.
fn player_inv(base: usize) -> Result<(usize, u32, usize), String> {
    let ped = le(&live_read, base + LOCAL_PLAYER_PED, 8).unwrap_or(0) as usize;
    if !plausible(ped) {
        return Err("no player ped".into());
    }
    let id = le(&live_read, ped + ENTITY_ID, 4).unwrap_or(0) as u32;
    // SAFETY: a checked function of the image, on the title thread.
    let inv = unsafe { call(base + INVENTORY_GET, &[u64::from(id)]) }? as usize;
    if !plausible(inv) {
        return Err(format!("no inventory for entity {id:#x}"));
    }
    Ok((ped, id, inv + INVENTORY_QUERY))
}

/// The registry's weapon items with their labels (carried filled in later).
fn registry(base: usize) -> Vec<Item> {
    let read: Read = &live_read;
    let Some(reg) = le(read, base + ITEMDEF_REGISTRY, 8)
        .map(|r| r as usize)
        .filter(|&r| plausible(r))
    else {
        return Vec::new();
    };
    let (Some(table), Some(n)) = (le(read, reg + REG_TABLE, 8), le(read, reg + REG_COUNT, 2))
    else {
        return Vec::new();
    };
    let n = n as usize;
    let Some(all) = (table != 0)
        .then(|| read(table as usize, REC * n))
        .flatten()
    else {
        return Vec::new();
    };
    let u32_at = |o: usize| u32::from_le_bytes(all[o..o + 4].try_into().unwrap_or_default());
    let mut out = Vec::new();
    for i in 0..n {
        let rec = REC * i + REC_FIRST;
        if rec + REC_TYPE + 4 > all.len() || u32_at(rec + REC_TYPE) != ITEM_TYPE_WEAPON {
            continue;
        }
        let hash = u32_at(rec + REC_HASH);
        // SAFETY: checked functions, on the title thread; the label is written to our stack.
        let label = unsafe {
            if HIDDEN.contains(&hash)
                || call(base + WEAPON_INFO_FIND, &[u64::from(hash)]).unwrap_or(0) == 0
            {
                continue;
            }
            let mut l = hash;
            let _ = call(
                base + ITEMDEF_NAME_LABEL,
                &[u64::from(hash), (&raw mut l) as u64, 0],
            );
            text(base, l)
        };
        out.push(Item {
            hash,
            label: label.unwrap_or_else(|| format!("WEAPON {hash:08X}")),
            carried: false,
            group: 0,
        });
    }
    out
}

/// The game's text for `label`.
///
/// # Safety
/// The checked image, on the title thread.
unsafe fn text(base: usize, label: u32) -> Option<String> {
    let p = unsafe { call(base + TEXT_GET_STRING, &[u64::from(label), 1]) }.ok()? as usize;
    if p < 0x1_0000 {
        return None;
    }
    let b = [96usize, 48, 24, 12]
        .into_iter()
        .find_map(|n| live_read(p, n))?;
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    let s: String = String::from_utf8_lossy(&b[..end])
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// The most item groups walked (r32: walking every group once per weapon item froze the game).
pub const MAX_GROUPS: u64 = 512;

/// The inventory's items by weapon hash, from one walk of its item groups (`None`: no groups to
/// walk, ask the game per weapon instead).
fn walk(inv: usize) -> Option<std::collections::HashMap<u32, usize>> {
    let read: Read = &live_read;
    let c = le(read, inv - INVENTORY_QUERY + INV_CONTAINER, 8)
        .map(|c| c as usize)
        .filter(|&c| plausible(c))?;
    let n = le(read, c + GROUP_COUNT, 4).filter(|n| (1..=MAX_GROUPS).contains(n))? as usize;
    let groups = le(read, c + GROUPS, 8)
        .map(|g| g as usize)
        .filter(|&g| plausible(g))?;
    let all = read(groups, n * GROUP)?;
    let mut out = std::collections::HashMap::new();
    for g in all.chunks_exact(GROUP) {
        for j in 0..16 {
            if g[j] >= 0x80 {
                continue;
            }
            let o = 16 + j * 24 + 16;
            let item = u64::from_le_bytes(g[o..o + 8].try_into().unwrap_or_default()) as usize;
            if plausible(item)
                && let Some(def) = le(read, item + ITEM_DEF, 8)
                    .map(|d| d as usize)
                    .filter(|&d| plausible(d))
                && let Some(h) = le(read, def + REC_HASH, 4)
            {
                out.insert(h as u32, item);
            }
        }
    }
    Some(out)
}

/// The inventory item of weapon `hash`, or 0: from `held` (one walk), else the game's find.
///
/// # Safety
/// The checked image, on the title thread; `inv` a live inventory query block.
unsafe fn find_item(
    base: usize,
    inv: usize,
    held: Option<&std::collections::HashMap<u32, usize>>,
    hash: u32,
) -> usize {
    if let Some(h) = held {
        return h.get(&hash).copied().unwrap_or(0);
    }
    let (mut slot, mut mode) = (-1i32, -1i32);
    // SAFETY: the caller's contract; the outputs are ours.
    unsafe {
        call(
            base + FIND_ITEM_BY_DEF,
            &[
                inv as u64,
                (&raw const hash) as u64,
                (&raw mut slot) as u64,
                (&raw mut mode) as u64,
            ],
        )
    }
    .unwrap_or(0) as usize
}

/// Whether the inventory can take weapon `hash` now (false: unknown weapon, full, or refused here).
///
/// # Safety
/// The checked image, on the title thread.
unsafe fn can_take(base: usize, inv: usize, hash: u32) -> Result<bool, String> {
    let info = unsafe { call(base + WEAPON_INFO_FIND, &[u64::from(hash)]) }?;
    if info == 0 {
        return Err(format!("{hash:#010x} has no weapon info"));
    }
    Ok(unsafe { call(base + CAN_ADD_WEAPON, &[inv as u64, info, 0]) }? & 0xff != 0)
}

/// Adds weapon `hash` with [`AMMO`] rounds the way a pickup does; the transaction (0: refused).
///
/// # Safety
/// The checked image, on the title thread.
unsafe fn add(base: usize, inv: usize, hash: u32) -> Result<u32, String> {
    unsafe { add_in(base, inv, hash, NO_SLOT) }
}

/// [`add`] into slot `slot` ([`NO_SLOT`]: the game picks one).
///
/// # Safety
/// The checked image, on the title thread.
unsafe fn add_in(base: usize, inv: usize, hash: u32, slot: u32) -> Result<u32, String> {
    let mut req = [0u8; REQ_LEN];
    req[REQ_HASH..REQ_HASH + 4].copy_from_slice(&hash.to_le_bytes());
    req[REQ_SOURCE..REQ_SOURCE + 4].copy_from_slice(&SOURCE_PICKUP.to_le_bytes());
    req[REQ_AMMO..REQ_AMMO + 4].copy_from_slice(&AMMO.to_le_bytes());
    req[REQ_SLOT..REQ_SLOT + 4].copy_from_slice(&slot.to_le_bytes());
    let mut cb = [0u8; CALLBACK_LEN];
    let mut txn = 0u32;
    unsafe {
        call(
            base + ADD_WEAPON,
            &[
                inv as u64,
                (&raw mut txn) as u64,
                req.as_ptr() as u64,
                cb.as_mut_ptr() as u64,
            ],
        )
    }?;
    Ok(txn)
}

/// Turns the ped's weapons on where a script turned them off.
///
/// # Safety
/// The checked image, on the title thread.
unsafe fn allow(base: usize, ped: usize, id: u32) -> String {
    let wm = unsafe { call(base + WEAPON_MGR_COMPONENT, &[u64::from(id)]) }.unwrap_or(0) as usize;
    if wm != 0 && le(&live_read, wm + MGR_ENABLED, 1).is_some_and(|b| b & 0x20 != 0) {
        return String::new();
    }
    let mut h = [0u64; 2];
    let _ = unsafe { call(base + MAKE_REF, &[ped as u64, h.as_mut_ptr() as u64, 2]) };
    if h[0] == 0 {
        return "; weapons off, no reference to turn them on".into();
    }
    let r = unsafe { call(base + SET_WEAPONS_ENABLED, &[h.as_ptr() as u64, 1]) };
    format!("; weapons were off, turned on {:?}", r.map(|_| ()))
}

/// Asks the ped's equip component to put `item` in the right hand.
///
/// # Safety
/// The checked image, on the title thread; `item` a live inventory item.
unsafe fn draw(base: usize, id: u32, item: usize) -> Result<bool, String> {
    let equip = unsafe { call(base + EQUIP_COMPONENT, &[u64::from(id)]) }? as usize;
    let wm = unsafe { call(base + WEAPON_MGR_COMPONENT, &[u64::from(id)]) }? as usize;
    if equip == 0 || wm == 0 {
        return Err("no equip component".into());
    }
    let mut req = [0u8; EQUIP_LEN];
    let mode: u32 = if le(&live_read, wm + MGR_EQUIP_MODE, 1).is_some_and(|m| m & 0x10 != 0) {
        1
    } else {
        2
    };
    req[0..4].copy_from_slice(&mode.to_le_bytes());
    req[4..8].copy_from_slice(&3u32.to_le_bytes());
    req[0x0d] = 1;
    req[0x0e] = 1;
    Ok(unsafe {
        call(
            base + EQUIP_REQUEST,
            &[
                (equip + 0x10) as u64,
                (item + ITEM_KEY) as u64,
                0,
                req.as_mut_ptr() as u64,
            ],
        )
    }? & 0xff
        != 0)
}

fn name(items: &[Item], h: u32) -> String {
    items.iter().find(|i| i.hash == h).map_or_else(
        || format!("{h:#010x}"),
        |i| format!("{} ({h:#010x})", i.label),
    )
}

/// One job's step: `Some(line)` when it ends, with whether it worked; jobs it leads to in `next`.
///
/// # Safety
/// The checked image, on the title thread.
unsafe fn step(
    base: usize,
    job: Job,
    items: &mut Vec<Item>,
    native: &mut Native,
    next: &mut Vec<(Job, bool)>,
) -> Option<(bool, String)> {
    let (ped, id, inv) = match player_inv(base) {
        Ok(p) => p,
        Err(e) => return Some((false, format!("weapons: {e}"))),
    };
    if items.is_empty() && job != Job::List {
        *items = registry(base);
    }
    for i in items.iter_mut().filter(|i| i.group == 0) {
        // 0 (no group) is stored as u32::MAX so it is not asked again every step.
        i.group = native(super::survey::GET_WEAPONTYPE_GROUP, &[u64::from(i.hash)])
            .map(|r| r[0] as u32)
            .filter(|&g| g != 0)
            .unwrap_or(u32::MAX);
    }
    let held = walk(inv);
    // Without a walk, carried marks would cost a game call per weapon item: left as they were.
    if let Some(h) = &held {
        for i in items.iter_mut() {
            i.carried = h.contains_key(&i.hash);
        }
    }
    let carried: Vec<&Item> = items.iter().filter(|i| i.carried).collect();
    match job {
        Job::List => {
            *items = registry(base);
            if let Some(h) = &held {
                for i in items.iter_mut() {
                    i.carried = h.contains_key(&i.hash);
                }
            }
            let text: String = items
                .iter()
                .map(|i| format!("{:08x} {} {}\n", i.hash, u8::from(i.carried), i.label))
                .collect();
            let path = super::rawcall::cache_file().map(|p| p.with_file_name(ITEMS_FILE));
            let wrote = path
                .as_ref()
                .is_some_and(|p| std::fs::write(p, &text).is_ok());
            let c: Vec<&str> = items
                .iter()
                .filter(|i| i.carried)
                .map(|i| i.label.as_str())
                .collect();
            Some((
                !items.is_empty(),
                format!(
                    "weapons: {} weapon items, carried {c:?}; {} {ITEMS_FILE}",
                    items.len(),
                    if wrote { "written" } else { "not written" }
                ),
            ))
        }
        Job::Inventory => {
            let c: Vec<String> = carried.iter().map(|i| name(items, i.hash)).collect();
            let Some(p) = player(native) else {
                return Some((false, "weapons: no player reference".into()));
            };
            let hand = super::survey::in_hand(native, p);
            Some((
                true,
                format!(
                    "inventory: {} carried {c:?}; in hand {}; by class {:?}",
                    c.len(),
                    hand.map_or("?".into(), |h| name(items, h)),
                    class_counts(items)
                ),
            ))
        }
        Job::Give {
            hash,
            equip,
            replace,
        } => {
            let allowed = unsafe { allow(base, ped, id) };
            let why = match unsafe { can_take(base, inv, hash) } {
                Err(e) => {
                    return Some((false, format!("give {}: {e}{allowed}", name(items, hash))));
                }
                Ok(false) => "the inventory cannot take it (full, or refused here)".to_string(),
                Ok(true) => match unsafe { add(base, inv, hash) } {
                    Ok(t) if t != 0 => {
                        lock(&GIVEN).push(hash);
                        if equip {
                            next.push((
                                Job::Equip {
                                    hash,
                                    until: Instant::now() + EQUIP_TRIES,
                                },
                                false,
                            ));
                        }
                        return Some((
                            true,
                            format!(
                                "give {}: transaction {t:#x}{}{allowed}",
                                name(items, hash),
                                if equip { ", equip queued" } else { "" }
                            ),
                        ));
                    }
                    // r32: the 9th weapon (Wortham W-10) passed the check and the add made nothing.
                    r => format!("the add made no transaction ({r:x?})"),
                },
            };
            if !replace {
                return Some((
                    false,
                    format!(
                        "give {}: {why}; carried {}{allowed}",
                        name(items, hash),
                        carried.len()
                    ),
                ));
            }
            let group_of = |h: u32| items.iter().find(|i| i.hash == h).map_or(0, |i| i.group);
            let g = group_of(hash);
            let cls = class(g);
            let carried_g: Vec<(u32, u32)> = carried.iter().map(|i| (i.hash, i.group)).collect();
            let in_class = carried_g
                .iter()
                .filter(|(h, cg)| *h != hash && class(*cg) == cls)
                .count();
            if cls != "other" {
                note_limit(cls, in_class);
            }
            let refused = format!(
                "give {}: {why}; carried {} ({in_class} {cls})",
                name(items, hash),
                carried.len()
            );
            if !replace {
                return Some((false, format!("{refused}{allowed}")));
            }
            let given = lock(&GIVEN).clone();
            let Some(victim) = pick_victim(&carried_g, g, &given, hash) else {
                return Some((
                    false,
                    format!("swap: {refused}, and no carried {cls} to replace{allowed}"),
                ));
            };
            // r36/r36c: remove-by-GUID, the inventory drop and a give into the victim's slot all
            // returned 0; draw, drop once in hand, settle, then give is the one path proven (and
            // the review asked that nothing else remove the weapon in hand without the settle).
            let item = unsafe { find_item(base, inv, held.as_ref(), victim) };
            if item == 0 {
                return Some((
                    false,
                    format!(
                        "swap {}: {} not found in the inventory",
                        name(items, hash),
                        name(items, victim)
                    ),
                ));
            }
            let how = "draw and drop";
            // Else draw the victim and drop it, then give.
            let r = unsafe { draw(base, id, item) };
            next.push((
                Job::Drop {
                    victim,
                    hash,
                    at: Instant::now() + DROP_WAIT,
                    bound: (ped, inv),
                },
                false,
            ));
            Some((
                true,
                format!(
                    "swap {}: {why}; replacing {} ({how}): drawing it ({r:?}){allowed}",
                    name(items, hash),
                    name(items, victim)
                ),
            ))
        }
        Job::Equip { hash, until } => {
            let item = unsafe { find_item(base, inv, held.as_ref(), hash) };
            if item == 0 {
                if Instant::now() < until {
                    next.push((Job::Equip { hash, until }, true));
                    return None;
                }
                return Some((
                    false,
                    format!("equip {}: not in the inventory", name(items, hash)),
                ));
            }
            let r = unsafe { draw(base, id, item) };
            Some((
                matches!(r, Ok(true)),
                format!("equip {}: item {item:#x}, request {r:?}", name(items, hash)),
            ))
        }
        Job::After {
            victim,
            hash,
            at,
            bound,
        } => {
            let gone = held.as_ref().is_some_and(|h| !h.contains_key(&victim));
            let state = fit(native, (ped, inv), bound);
            match after_step(Instant::now(), at, gone, state) {
                AfterStep::Wait => {
                    next.push((
                        Job::After {
                            victim,
                            hash,
                            at,
                            bound,
                        },
                        true,
                    ));
                    None
                }
                AfterStep::Abort(why) => Some((
                    false,
                    format!("swap {}: {why}: nothing given", name(items, hash)),
                )),
                AfterStep::Give => {
                    // Given here, to the bound player, not through a queued Give a tick later.
                    let ok = unsafe { can_take(base, inv, hash) };
                    let t = match ok {
                        Ok(true) => unsafe { add(base, inv, hash) },
                        Ok(false) => Err("the inventory still cannot take it".into()),
                        Err(e) => Err(e),
                    };
                    let given = matches!(t, Ok(t) if t != 0);
                    if given {
                        lock(&GIVEN).push(hash);
                        next.push((
                            Job::Equip {
                                hash,
                                until: Instant::now() + EQUIP_TRIES,
                            },
                            false,
                        ));
                    }
                    Some((
                        given,
                        format!(
                            "swap {}: given after the drop, transaction {t:x?}",
                            name(items, hash)
                        ),
                    ))
                }
            }
        }
        Job::Drop {
            victim,
            hash,
            at,
            bound,
        } => {
            if Instant::now() < at {
                next.push((
                    Job::Drop {
                        victim,
                        hash,
                        at,
                        bound,
                    },
                    true,
                ));
                return None;
            }
            if let Err(why) = fit(native, (ped, inv), bound) {
                return Some((
                    false,
                    format!(
                        "swap {}: {why}: nothing dropped, nothing given",
                        name(items, hash)
                    ),
                ));
            }
            let p = match player(native) {
                Some(p) => p,
                None => return Some((false, "weapons: no player reference".into())),
            };
            let hand = super::survey::in_hand(native, p);
            // r36b: the drop ran before the drawn weapon reached the hand, the new weapon was
            // given and equipped at once, and the game died on a null read 1.7 s later. Drop only
            // what is in hand; give only after it has gone and the game has settled.
            if hand != Some(victim) {
                if Instant::now() < at + DRAW_MAX {
                    next.push((
                        Job::Drop {
                            victim,
                            hash,
                            at,
                            bound,
                        },
                        true,
                    ));
                    return None;
                }
                return Some((
                    false,
                    format!(
                        "swap {}: {} never came to hand (in hand {}): nothing dropped, nothing given",
                        name(items, hash),
                        name(items, victim),
                        hand.map_or("?".into(), |h| name(items, h))
                    ),
                ));
            }
            let r = native(DROP_WEAPON, &[p[0], p[1], 1, 0, 0, 0]);
            next.push((
                Job::After {
                    victim,
                    hash,
                    at: Instant::now() + SETTLE,
                    bound,
                },
                false,
            ));
            Some((
                r.is_some(),
                format!(
                    "swap: dropped {} (in hand {}): {}",
                    name(items, victim),
                    hand.map_or("?".into(), |h| name(items, h)),
                    if r.is_some() { "ran" } else { "not called" }
                ),
            ))
        }
    }
}

pub const IS_ENTITY_DEAD: u64 = 0x18af_b445_82a4_e077;
pub const IN_ANY_VEHICLE: u64 = 0xe2da_35f4_6685_4298;
pub const SWITCH_IN_PROGRESS: u64 = 0xad68_86e2_12df_34e0;
pub const LOADING_SCREEN: u64 = 0x6f9a_64f3_8e2b_40a7;

/// Whether a swap's later steps may touch the player: the same ped and inventory as at its start,
/// alive, on foot, no character switch or loading screen.
fn fit(
    native: &mut Native,
    now: (usize, usize),
    bound: (usize, usize),
) -> Result<(), &'static str> {
    if now != bound {
        return Err("the player changed (death, respawn or load)");
    }
    let Some(p) = player(native) else {
        return Err("no player reference");
    };
    let yes = |r: Option<[u64; 4]>| r.is_some_and(|r| r[0] & 0xff != 0);
    if yes(native(IS_ENTITY_DEAD, &[p[0], p[1]])) {
        return Err("the player is dead");
    }
    if yes(native(IN_ANY_VEHICLE, &[p[0], p[1], 0, 0, 0])) {
        return Err("the player is in a vehicle");
    }
    if yes(native(SWITCH_IN_PROGRESS, &[])) || yes(native(LOADING_SCREEN, &[])) {
        return Err("a switch or loading screen is on");
    }
    Ok(())
}

/// What a swap's last step does now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AfterStep {
    Wait,
    Give,
    Abort(String),
}

/// The give comes only after the settle (`at`), once the dropped weapon is gone, to a fit player;
/// a player no longer fit ends the swap at once, a weapon not gone [`GONE_MAX`] after `at` too.
pub fn after_step(now: Instant, at: Instant, gone: bool, fit: Result<(), &str>) -> AfterStep {
    if let Err(e) = fit {
        return AfterStep::Abort(e.to_string());
    }
    if now < at {
        return AfterStep::Wait;
    }
    match (gone, now < at + GONE_MAX) {
        (true, _) => AfterStep::Give,
        (false, true) => AfterStep::Wait,
        (false, false) => AfterStep::Abort("the dropped weapon is still carried".into()),
    }
}

/// Whether a swap is asked or under way among `jobs`.
fn swapping<'a>(jobs: impl IntoIterator<Item = &'a (Job, bool)>) -> bool {
    jobs.into_iter().any(|(j, _)| {
        matches!(
            j,
            Job::Give { replace: true, .. } | Job::Drop { .. } | Job::After { .. }
        )
    })
}

/// A swap is being stepped (its jobs are out of the queue during [`tick`]).
static SWAP_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub const ITEMS_FILE: &str = "trainer_weapon_items.txt";

/// The game-thread step (the title thread that reads input).
pub fn tick(native: &mut Native) {
    if !cheat::extras_enabled() {
        return;
    }
    let mut s = lock(&STATE);
    if s.jobs.is_empty() {
        return;
    }
    // Only jobs waiting for their time or retrying (equip, drop, after): no inventory walk more
    // often than every RETRY_EVERY.
    let waiting = s
        .jobs
        .iter()
        .all(|(j, _)| matches!(j, Job::Equip { .. } | Job::Drop { .. } | Job::After { .. }));
    if waiting && s.stepped.is_some_and(|t| t.elapsed() < RETRY_EVERY) {
        return;
    }
    s.stepped = Some(Instant::now());
    let Some(base) = super::image_base() else {
        return;
    };
    let checked = s
        .checked
        .get_or_insert_with(|| {
            let r = check(&live_read, base).map(|()| base);
            match &r {
                Ok(_) => tracing::info!(
                    "mod menu: game inventory calls on (1.0.2.1 functions as pinned)"
                ),
                Err(e) => tracing::warn!("mod menu: game inventory calls off: {e}"),
            }
            r
        })
        .clone();
    let base = match checked {
        Ok(b) => b,
        Err(e) => {
            s.jobs.clear();
            drop(s);
            return cheat::report(false, &format!("weapons: not this game build ({e})"));
        }
    };
    let jobs = std::mem::take(&mut s.jobs);
    SWAP_BUSY.store(swapping(&jobs), std::sync::atomic::Ordering::Relaxed);
    let mut items = std::mem::take(&mut s.items);
    drop(s);
    let mut next = Vec::new();
    let mut lines = Vec::new();
    for (job, quiet) in jobs {
        let now = Instant::now();
        if matches!(&job, Job::Drop { at, .. } | Job::After { at, .. } if now < *at) {
            next.push((job, quiet));
            continue;
        }
        let mut led = Vec::new();
        let t = Instant::now();
        let what = format!("{job:?}");
        // SAFETY: the checked image, on the title thread that reads input.
        if let Some(l) = unsafe { step(base, job, &mut items, native, &mut led) } {
            lines.push((l, quiet));
        }
        if t.elapsed() > SLOW {
            tracing::warn!(
                "mod menu: weapons step {what} took {} ms",
                t.elapsed().as_millis()
            );
        }
        // A job waiting for its time stays as quiet as it was; what it leads to is quiet.
        next.extend(led.into_iter().map(|(j, again)| (j, quiet || !again)));
    }
    let mut s = lock(&STATE);
    s.items = items;
    s.jobs.extend(next);
    SWAP_BUSY.store(swapping(&s.jobs), std::sync::atomic::Ordering::Relaxed);
    drop(s);
    for ((ok, l), quiet) in lines {
        tracing::info!("mod menu: {l}");
        if !quiet {
            cheat::report(ok, &l);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<Item> {
        vec![
            Item {
                hash: 1,
                label: "Military Pistol".into(),
                carried: true,
                group: 0,
            },
            Item {
                hash: 2,
                label: "Service Pistol".into(),
                carried: false,
                group: 0,
            },
            Item {
                hash: 3,
                label: "Pump Shotgun".into(),
                carried: false,
                group: 0,
            },
        ]
    }

    #[test]
    fn words_resolve_by_hash_label_or_name() {
        let i = items();
        assert_eq!(resolve(&i, "0x10", false), Some(0x10));
        assert_eq!(resolve(&i, "?pistol", false), Some(2));
        assert_eq!(resolve(&i, "?pistol", true), Some(1));
        assert_eq!(resolve(&i, "?pump_shotgun", true), Some(3));
        assert_eq!(
            resolve(&i, "WEAPON_PISTOL", false),
            Some(joaat("weapon_pistol"))
        );
        assert_eq!(resolve(&i, "", false), None);
        let spec = vec![Item {
            hash: joaat("WEAPONSPEC_SMG_MICRO_DEFAULT"),
            label: "Micro SMG".into(),
            carried: false,
            group: 0,
        }];
        assert_eq!(
            resolve(&spec, "WEAPON_SMG_MICRO", false),
            Some(spec[0].hash)
        );
        assert_eq!(
            other_family("weaponspec_smg_micro_default").as_deref(),
            Some("WEAPON_SMG_MICRO")
        );
        assert_eq!(other_family("WEAPONSPEC_SMG_MICRO_SHORT"), None);
        assert_eq!(resolve(&i, "0xzz", false), None);
    }

    #[test]
    fn a_swap_replaces_a_weapon_of_the_same_group_else_class_never_unarmed_or_a_tool() {
        const PISTOL: u32 = 0x18d5_fa97;
        const SMG: u32 = 0xc6e9_a5c5;
        const RIFLE: u32 = 0x39d5_c192;
        let carried = [
            (UNARMED, 0xa00f_c1e4),
            (10, PISTOL),
            (11, PISTOL),
            (12, RIFLE),
            (13, 0x1234),
        ];
        // A third pistol: a pistol goes, the newest given first.
        assert_eq!(pick_victim(&carried, PISTOL, &[11], 20), Some(11));
        assert_eq!(pick_victim(&carried, PISTOL, &[], 20), Some(11));
        // A micro SMG with two pistols: a sidearm goes.
        assert_eq!(pick_victim(&carried, SMG, &[10], 20), Some(10));
        // A tool's class is never replaced, nor Unarmed.
        assert_eq!(pick_victim(&carried, 0x1234, &[13], 20), None);
        assert_eq!(class(PISTOL), class(SMG));
        assert_ne!(class(PISTOL), class(RIFLE));
    }

    #[test]
    fn a_swap_gives_only_after_the_settle_to_the_same_live_player() {
        let t0 = Instant::now();
        let at = t0 + SETTLE;
        // Before the settle: wait, even with the weapon gone (a remove that "worked" at once).
        assert_eq!(after_step(t0, at, true, Ok(())), AfterStep::Wait);
        assert_eq!(after_step(at, at, true, Ok(())), AfterStep::Give);
        assert_eq!(after_step(at, at, false, Ok(())), AfterStep::Wait);
        assert!(matches!(
            after_step(at + GONE_MAX, at, false, Ok(())),
            AfterStep::Abort(_)
        ));
        // Died, respawned or loaded mid-swap: nothing given, at once.
        assert!(matches!(
            after_step(
                at,
                at,
                true,
                Err("the player changed (death, respawn or load)")
            ),
            AfterStep::Abort(_)
        ));
        assert!(matches!(
            after_step(t0, at, false, Err("the player is dead")),
            AfterStep::Abort(_)
        ));
    }

    #[test]
    fn a_second_swap_is_refused_while_one_is_queued_or_running() {
        let t = Instant::now();
        let give = |replace| {
            (
                Job::Give {
                    hash: 1,
                    equip: true,
                    replace,
                },
                false,
            )
        };
        assert!(!swapping(&[give(false)]));
        assert!(swapping(&[give(true)]));
        let drop = (
            Job::Drop {
                victim: 1,
                hash: 2,
                at: t,
                bound: (1, 2),
            },
            true,
        );
        let after = (
            Job::After {
                victim: 1,
                hash: 2,
                at: t,
                bound: (1, 2),
            },
            true,
        );
        assert!(swapping(&[drop]) && swapping(&[after]));
        STATE.lock().unwrap().jobs.push(give(true));
        assert!(word("swap 0x10", "swap 0x10"));
        assert_eq!(
            STATE.lock().unwrap().jobs.len(),
            1,
            "the second swap was not queued"
        );
        STATE.lock().unwrap().jobs.clear();
    }

    #[test]
    fn the_add_request_puts_its_words_where_the_game_reads_them() {
        assert!(REQ_HASH + 4 <= REQ_SLOT && REQ_SLOT + 4 <= REQ_LEN);
        assert_eq!(GROUP, 16 + 16 * 24);
        assert!(check(&|_, n| Some(vec![0; n]), 0x1000).is_err());
    }
}
