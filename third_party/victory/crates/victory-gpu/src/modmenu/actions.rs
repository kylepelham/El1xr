//! (El1xr) Weapon, ammo and vehicle actions for the trainer menu (`VICTORY_TRAINER_EXTRAS=1`,
//! script `extra=<word>`), on top of [`super::survey`]'s lists:
//! - `give <WEAPON_NAME|0xhash> [count]`: the game's own give (`VI_GIVE_ITEM_TO_PED_ASYNC`) through
//!   its script wrapper in module `native` ([`super::vmcall::GIVE`], needs `VICTORY_TRAINER_VMCALL=1`),
//!   with the item block scripts fill: item +0x10, count +0x18, -1 +0x1C, reason `0xE4DF46D5`
//!   +0x24, flag +0x28 (layout from scripthook-vi's trainer, see THIRD_PARTY.md);
//! - `drop`: drops the weapon in hand (frees a slot before a give replaces it);
//! - `inventory`: the carried weapons of the last survey's list, the one in hand, the count;
//! - `swap <weapon>`: drop the weapon in hand, give, equip 2.5 s later (a full carry slot replaced);
//! - `fill clip` (refill the weapon in hand), `infinite clip|ammo on|off`, `ammo max` (the surveyed
//!   weapon in hand's default ammo type raised to its cap);
//! - `engine on|off`: the last spawned vehicle's engine; `replace spawn on|off`: the next cheat
//!   spawn removes the previous one (the game's own behaviour when the last handle is kept).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

use super::cheat;
use super::survey::{self, GET_CARRIED_WEAPONS, HAS_PED_GOT_WEAPON};
use super::teleport::{Native, player};
use super::vmcall::{self, GIVE, Job as VmJob};

pub const DROP_WEAPON: u64 = 0x1afd_2c98_310b_39a2;
pub const REFILL_CURRENT: u64 = 0x543f_aa0b_f5d5_4848;
pub const INFINITE_CLIP: u64 = 0x4943_58be_0455_e1f9;
pub const INFINITE_ALL: u64 = 0xb974_9640_0434_a90c;
pub const DEFAULT_AMMO_TYPE: u64 = 0x70ce_ed7d_1368_efe5;
pub const AMMO_BY_TYPE: u64 = 0xaa86_b93e_c62d_dfce;
pub const SET_AMMO_BY_TYPE: u64 = 0xee18_9281_a02e_1e0f;
pub const DEFAULT_UNARMED: u64 = 0x12d1_91de_f700_ef66;
pub const BEST_WEAPON: u64 = 0x7477_751d_7b7c_1671;
/// More than any ammo type holds: the native stops at the type's maximum.
pub const AMMO_MAX: u64 = 9999;
/// How long after a swap's give its equip runs (the give is async).
pub const SWAP_EQUIP_AFTER: Duration = Duration::from_millis(2500);
pub const ENGINE_ON: u64 = 0x3465_d187_49b3_05eb;
/// The give's reason and the item block's fixed words, as scripts fill them.
pub const GIVE_REASON: u64 = 0xe4df_46d5;
pub const ALL_ONES: u64 = 0xffff_ffff;

static REPLACE: AtomicBool = AtomicBool::new(false);

/// Whether the next cheat spawn replaces the previous one ([`cheat`] then keeps its handle).
pub fn replace_spawn() -> bool {
    REPLACE.load(Relaxed)
}

#[derive(Clone, Debug, PartialEq)]
enum Job {
    Give(u32, u32),
    /// Drop the weapon in hand (when it is a surveyed weapon), give, then equip.
    Swap(u32, u32),
    Drop,
    Inventory,
    Refill,
    InfiniteClip(bool),
    InfiniteAll(bool),
    AmmoMax,
    Engine(bool),
    Road,
    Flip,
    /// Health to 0: a test of what survives the player's death (a swap in flight).
    Kill,
}

static JOB: Mutex<Option<Job>> = Mutex::new(None);
/// A swap's equip: the weapon and when.
static EQUIP: Mutex<Option<(u32, Instant)>> = Mutex::new(None);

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

pub const SET_ENTITY_HEALTH: u64 = 0x7420_54ea_53d8_9812;

/// Words from [`cheat::extra`]; whether `t` was one. `raw` keeps the name's case for `give`.
pub fn word(t: &str, raw: &str) -> bool {
    let job = match t {
        "drop" | "drop weapon" => Job::Drop,
        "inventory" => Job::Inventory,
        // In game (r30) SET_AMMO_IN_CLIP faulted reading the weapon hash as an address and the
        // script stalled after it: both ammo words stay off until their cells are measured.
        // SET_AMMO_IN_CLIP took its weapon cell as an address (r30 fault): the clip words use
        // natives without a weapon cell; ammo max asks only a surveyed weapon's ammo type.
        "fill clip" | "refill" => Job::Refill,
        "infinite clip on" => Job::InfiniteClip(true),
        "infinite clip off" => Job::InfiniteClip(false),
        "infinite ammo on" => Job::InfiniteAll(true),
        "infinite ammo off" => Job::InfiniteAll(false),
        "ammo max" | "max ammo" => Job::AmmoMax,
        "engine on" => Job::Engine(true),
        "road" | "nearest road" => Job::Road,
        "flip" | "flip vehicle" => Job::Flip,
        "kill" | "kill player" => Job::Kill,
        "engine off" => Job::Engine(false),
        "replace spawn on" | "replace spawn off" => {
            let on = t.ends_with("on");
            REPLACE.store(on, Relaxed);
            cheat::report(true, &format!("replace spawn {on}"));
            return true;
        }
        _ if t.starts_with("swap ") => match item(raw.trim().get(5..).unwrap_or("").trim()) {
            Some((h, c)) => Job::Swap(h, c),
            None => {
                cheat::report(
                    false,
                    &format!("{raw}: want swap <WEAPON_NAME|0xhash|?PART> [count]"),
                );
                return true;
            }
        },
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

fn ran(r: Option<[u64; 4]>) -> &'static str {
    if r.is_some() { "ran" } else { "not called" }
}

fn give(call: &mut Native, p: [u64; 2], h: u32, count: u32) -> (bool, String) {
    let valid = yes(call(survey::IS_WEAPON_VALID, &[u64::from(h)]));
    match vmcall::queue(VmJob::Script {
        offset: GIVE,
        args: give_args(p, h, count),
    }) {
        Ok(()) => (
            true,
            format!("give {h:#010x} x{count}: queued for the game's give wrapper (valid {valid})"),
        ),
        Err(e) => (false, format!("give {h:#010x}: not queued ({e})")),
    }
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
    let due = lock(&EQUIP).take_if(|(_, at)| Instant::now() >= *at);
    if let Some((h, _)) = due
        && let Some(p) = player(call)
    {
        let r = call(
            survey::SET_CURRENT_PED_WEAPON,
            &[p[0], p[1], u64::from(h), 1, 0, 0, 0, 0],
        );
        let carried = yes(call(HAS_PED_GOT_WEAPON, &[p[0], p[1], u64::from(h), 0, 0]));
        tracing::info!(
            "mod menu: swap equip {h:#010x}: carried {carried}, set {}, in hand {:x?}",
            r.is_some(),
            survey::in_hand(call, p)
        );
    }
    let Some(job) = lock(&JOB).take() else { return };
    let Some(p) = player(call) else {
        *lock(&JOB) = Some(job);
        return;
    };
    let hand = survey::in_hand(call, p);
    let list = survey::weapons();
    let known = |h: Option<u32>| {
        h.and_then(|h| list.iter().find(|w| w.hash == h))
            .map(|w| w.name.clone())
    };
    let (ok, line) = match job {
        Job::Give(h, count) => give(call, p, h, count),
        Job::Swap(h, count) => {
            let dropped = match known(hand) {
                Some(n) => {
                    let r = call(DROP_WEAPON, &[p[0], p[1], 1, 0, 0, 0]);
                    format!(
                        "dropped {n} ({})",
                        if r.is_some() { "ran" } else { "not called" }
                    )
                }
                None => format!("nothing dropped (in hand {hand:x?})"),
            };
            let (ok, g) = give(call, p, h, count);
            if ok {
                *lock(&EQUIP) = Some((h, Instant::now() + SWAP_EQUIP_AFTER));
            }
            (
                ok,
                format!("swap: {dropped}; {g}; equip in {SWAP_EQUIP_AFTER:?}"),
            )
        }
        Job::Refill => {
            let r = call(REFILL_CURRENT, &[p[0], p[1]]);
            (
                r.is_some(),
                format!("fill clip of {hand:x?} {:?}: {}", known(hand), ran(r)),
            )
        }
        Job::InfiniteClip(on) => {
            let r = call(INFINITE_CLIP, &[p[0], p[1], u64::from(on)]);
            (r.is_some(), format!("infinite clip {on}: {}", ran(r)))
        }
        Job::InfiniteAll(on) => {
            let r = call(INFINITE_ALL, &[p[0], p[1], u64::from(on)]);
            (r.is_some(), format!("infinite ammo {on}: {}", ran(r)))
        }
        Job::AmmoMax => match (hand, known(hand)) {
            (Some(h), Some(n)) => {
                let t = call(DEFAULT_AMMO_TYPE, &[u64::from(h)]).map_or(0, |r| r[0] as u32);
                if t == 0 {
                    (false, format!("ammo max for {n}: no ammo type"))
                } else {
                    let before =
                        call(AMMO_BY_TYPE, &[p[0], p[1], u64::from(t)]).map(|r| r[0] as u32);
                    let r = call(SET_AMMO_BY_TYPE, &[p[0], p[1], u64::from(t), AMMO_MAX, 0]);
                    let after =
                        call(AMMO_BY_TYPE, &[p[0], p[1], u64::from(t)]).map(|r| r[0] as u32);
                    (
                        r.is_some(),
                        format!("ammo max for {n}: type {t:#010x}, ammo {before:?} -> {after:?}"),
                    )
                }
            }
            _ => (
                false,
                format!("ammo max: the weapon in hand {hand:x?} is not a surveyed weapon"),
            ),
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
        Job::Kill => {
            let r = call(SET_ENTITY_HEALTH, &[p[0], p[1], 0, 0, 0, 0, 0]);
            (
                r.is_some(),
                format!(
                    "kill: health 0 {}",
                    if r.is_some() { "set" } else { "not called" }
                ),
            )
        }
        Job::Inventory => {
            let names = carried(call, p);
            let count = call(GET_CARRIED_WEAPONS, &[p[0], p[1]]).map(|r| r[0]);
            let unarmed = call(DEFAULT_UNARMED, &[p[0], p[1]]).map(|r| r[0] as u32);
            let best = call(BEST_WEAPON, &[p[0], p[1], 0, 0]).map(|r| r[0] as u32);
            (
                !survey::weapons().is_empty(),
                format!(
                    "inventory: in hand {hand:x?} {:?}, unarmed {unarmed:x?}, best {best:x?} {:?}, carried count {count:?}, carried {} {names:?}{}",
                    known(hand),
                    known(best),
                    names.len(),
                    if survey::weapons().is_empty() {
                        " (run survey weapons first)"
                    } else {
                        ""
                    }
                ),
            )
        }
        Job::Road => super::place::to_road(call, p),
        Job::Flip => match cheat::last_vehicle() {
            Some(v) => super::place::flip(call, v),
            None => (false, "flip: no vehicle spawned here yet".into()),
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
        assert!(word("swap x y", "swap x y"));
        assert!(word("give 0xzz", "give 0xzz"));
    }
}
