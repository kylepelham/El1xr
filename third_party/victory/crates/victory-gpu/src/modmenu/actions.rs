//! (El1xr) Weapon, ammo and vehicle actions for the trainer menu (`VICTORY_TRAINER_EXTRAS=1`,
//! script `extra=<word>`), on top of [`super::survey`]'s lists:
//! - `give <WEAPON_NAME|0xhash> [count]`: the game's own give (`VI_GIVE_ITEM_TO_PED_ASYNC`) through
//!   its script wrapper in module `native` ([`super::vmcall::GIVE`], needs `VICTORY_TRAINER_VMCALL=1`),
//!   with the item block scripts fill: item +0x10, count +0x18, -1 +0x1C, reason `0xE4DF46D5`
//!   +0x24, flag +0x28 (layout from scripthook-vi's trainer, see THIRD_PARTY.md);
//! - `drop`: drops the weapon in hand (frees a slot before a give replaces it);
//! - `inventory`: the carried weapons of the last survey's list, the one in hand, the count;
//! - `ammo max`, `fill clip`: ammo of the weapon in hand's type raised to its maximum, its clip filled;
//! - `engine on|off`: the last spawned vehicle's engine; `replace spawn on|off`: the next cheat
//!   spawn removes the previous one (the game's own behaviour when the last handle is kept).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use super::cheat;
use super::survey::{self, GET_CARRIED_WEAPONS, HAS_PED_GOT_WEAPON};
use super::teleport::{Native, player};
use super::vmcall::{self, GIVE, Job as VmJob};

pub const DROP_WEAPON: u64 = 0x1afd_2c98_310b_39a2;
pub const AMMO_TYPE_FROM_WEAPON: u64 = 0xcd94_608b_8015_2c74;
pub const SET_AMMO_BY_TYPE: u64 = 0xee18_9281_a02e_1e0f;
pub const MAX_AMMO_IN_CLIP: u64 = 0x1576_9d05_5c72_3003;
pub const SET_AMMO_IN_CLIP: u64 = 0x29a3_4b68_232d_56cb;
pub const ENGINE_ON: u64 = 0x3465_d187_49b3_05eb;
/// The give's reason and the item block's fixed words, as scripts fill them.
pub const GIVE_REASON: u64 = 0xe4df_46d5;
pub const ALL_ONES: u64 = 0xffff_ffff;
/// More than any ammo type holds: the native caps it at the type's maximum.
pub const AMMO_MAX: u64 = 9999;

static REPLACE: AtomicBool = AtomicBool::new(false);

/// Whether the next cheat spawn replaces the previous one ([`cheat`] then keeps its handle).
pub fn replace_spawn() -> bool {
    REPLACE.load(Relaxed)
}

#[derive(Clone, Debug, PartialEq)]
enum Job {
    Give(u32, u32),
    Drop,
    Inventory,
    AmmoMax,
    FillClip,
    Engine(bool),
}

static JOB: Mutex<Option<Job>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `name` or `0xhash`, with an optional count (default 1).
pub fn item(v: &str) -> Option<(u32, u32)> {
    let mut it = v.split_whitespace();
    let n = it.next()?;
    if n.starts_with("0x") && u32::from_str_radix(&n[2..], 16).is_err() {
        return None;
    }
    let h = survey::resolve(&survey::weapons(), n);
    let count = it.next().map_or(Some(1), |c| c.parse().ok())?;
    Some((h, count))
}

/// The nine cells the give wrapper takes: the ped, the 48-byte item block, no cancel token.
pub fn give_args(ped: [u64; 2], item: u32, count: u32) -> Vec<u64> {
    vec![
        ped[0],
        ped[1],
        0,
        0,
        u64::from(item),
        u64::from(count) | ALL_ONES << 32,
        GIVE_REASON << 32,
        1,
        0,
    ]
}

/// Words from [`cheat::extra`]; whether `t` was one. `raw` keeps the name's case for `give`.
pub fn word(t: &str, raw: &str) -> bool {
    let job = match t {
        "drop" | "drop weapon" => Job::Drop,
        "inventory" => Job::Inventory,
        "ammo max" | "max ammo" => Job::AmmoMax,
        "fill clip" => Job::FillClip,
        "engine on" => Job::Engine(true),
        "engine off" => Job::Engine(false),
        "replace spawn on" | "replace spawn off" => {
            let on = t.ends_with("on");
            REPLACE.store(on, Relaxed);
            cheat::report(true, &format!("replace spawn {on}"));
            return true;
        }
        _ if t.starts_with("give ") => match item(raw.trim().get(5..).unwrap_or("").trim()) {
            Some((h, c)) => Job::Give(h, c),
            None => {
                cheat::report(
                    false,
                    &format!("{raw}: want give <WEAPON_NAME|0xhash> [count]"),
                );
                return true;
            }
        },
        _ => return false,
    };
    *lock(&JOB) = Some(job);
    true
}

fn yes(r: Option<[u64; 4]>) -> bool {
    r.is_some_and(|r| r[0] & 0xff != 0)
}

fn carried(call: &mut Native, p: [u64; 2]) -> Vec<String> {
    survey::weapons()
        .iter()
        .filter(|w| {
            yes(call(
                HAS_PED_GOT_WEAPON,
                &[p[0], p[1], u64::from(w.hash), 0, 0],
            ))
        })
        .map(|w| w.name.clone())
        .collect()
}

/// The game-thread step.
pub fn tick(call: &mut Native) {
    if !cheat::extras_enabled() {
        return;
    }
    let Some(job) = lock(&JOB).take() else { return };
    let Some(p) = player(call) else {
        *lock(&JOB) = Some(job);
        return;
    };
    let hand = survey::in_hand(call, p);
    let (ok, line) = match job {
        Job::Give(h, count) => match vmcall::queue(VmJob::Script {
            offset: GIVE,
            args: give_args(p, h, count),
        }) {
            Ok(()) => (
                true,
                format!(
                    "give {h:#010x} x{count}: queued for the game's give wrapper (valid {})",
                    yes(call(survey::IS_WEAPON_VALID, &[u64::from(h)]))
                ),
            ),
            Err(e) => (false, format!("give {h:#010x}: not queued ({e})")),
        },
        Job::Drop => {
            let r = call(DROP_WEAPON, &[p[0], p[1], 1, 0, 0, 0]);
            (
                r.is_some(),
                format!(
                    "drop {hand:x?}: {}",
                    if r.is_some() { "ran" } else { "not called" }
                ),
            )
        }
        Job::Inventory => {
            let names = carried(call, p);
            let count = call(GET_CARRIED_WEAPONS, &[p[0], p[1]]).map(|r| r[0]);
            (
                !survey::weapons().is_empty(),
                format!(
                    "inventory: in hand {hand:x?}, carried count {count:?}, carried {names:?}{}",
                    if survey::weapons().is_empty() {
                        " (run survey weapons first)"
                    } else {
                        ""
                    }
                ),
            )
        }
        Job::AmmoMax => match hand {
            Some(h) => {
                let t =
                    call(AMMO_TYPE_FROM_WEAPON, &[p[0], p[1], u64::from(h)]).map(|r| r[0] as u32);
                let r = t
                    .and_then(|t| call(SET_AMMO_BY_TYPE, &[p[0], p[1], u64::from(t), AMMO_MAX, 0]));
                (
                    r.is_some(),
                    format!(
                        "ammo max for {h:#010x}: type {t:x?}, {}",
                        if r.is_some() { "set" } else { "not set" }
                    ),
                )
            }
            None => (false, "ammo max: no weapon in hand read".into()),
        },
        Job::FillClip => match hand {
            Some(h) => {
                let n = call(MAX_AMMO_IN_CLIP, &[p[0], p[1], u64::from(h)]).map(|r| r[0] as u32);
                let r = n.and_then(|n| {
                    call(SET_AMMO_IN_CLIP, &[p[0], p[1], u64::from(h), u64::from(n)])
                });
                (
                    r.is_some(),
                    format!(
                        "fill clip {h:#010x}: clip {n:?}, {}",
                        if r.is_some() { "set" } else { "not set" }
                    ),
                )
            }
            None => (false, "fill clip: no weapon in hand read".into()),
        },
        Job::Engine(on) => match cheat::last_vehicle() {
            Some(v) => {
                let r = call(ENGINE_ON, &[v[0], v[1], u64::from(on), 1, 0]);
                (
                    r.is_some(),
                    format!(
                        "engine {on} on {:#x}: {}",
                        v[0],
                        if r.is_some() { "set" } else { "not called" }
                    ),
                )
            }
            None => (false, "engine: no vehicle spawned here yet".into()),
        },
    };
    tracing::info!("mod menu: {line}");
    cheat::report(ok, &line);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modmenu::cheat::joaat;

    #[test]
    fn items_parse_with_an_optional_count() {
        assert_eq!(item("WEAPON_PISTOL"), Some((joaat("weapon_pistol"), 1)));
        assert_eq!(item("0x1b06d571 3"), Some((0x1b06_d571, 3)));
        assert_eq!(item("WEAPON_PISTOL x"), None);
        assert_eq!(item(""), None);
    }

    #[test]
    fn the_give_block_is_laid_out_as_scripts_fill_it() {
        let a = give_args([0x11, 0x22], 0xaabb_ccdd, 2);
        assert_eq!(a.len(), vmcall::GIVE_CELLS);
        assert_eq!(&a[..2], &[0x11, 0x22]);
        assert_eq!(a[4], 0xaabb_ccdd);
        assert_eq!(a[5], 0xffff_ffff_0000_0002);
        assert_eq!(a[6], 0xe4df_46d5_0000_0000);
        assert_eq!(a[7], 1);
        assert_eq!(a[8], 0);
    }

    #[test]
    fn other_words_are_left_alone() {
        assert!(!word("repair", "repair"));
        assert!(!word("survey weapons", "survey weapons"));
    }
}
