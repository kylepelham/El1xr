//! (El1xr) The F8 player view's rows over [`super::cheat`] (`VICTORY_TRAINER_DIRECT=1`), ready
//! at start with no Find step. Each row keeps what it last set, so its value shows that and not
//! the last note of another row.
//!
//! - God mode: SET_ENTITY_INVINCIBLE on the player;
//! - Refill health: the title's heal cheat;
//! - Wanted level n (0 clears it);
//! - Never wanted: [`cheat::never_wanted`] (the level held at 0 while on);
//! - Weapon / Give weapon: the mission loadouts by word ([`cheat::LOADOUTS`], or `all`);
//! - Refill ammo, Infinite ammo.
//!
//! With `VICTORY_TRAINER_EXTRAS=1` too (Live): Fast run, Repair vehicle, Next weather.
//!
//! While a switch is off, or before the image check, a row says why and the player view hides
//! it; on another build it says "not in this build".

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};

use super::cheat;

/// The most wanted the title allows.
pub const MAX_WANTED: u8 = 5;

static GOD: AtomicBool = AtomicBool::new(false);
static NEVER: AtomicBool = AtomicBool::new(false);
static WANTED: AtomicU8 = AtomicU8::new(0);
static INFINITE: AtomicBool = AtomicBool::new(false);
static FAST: AtomicBool = AtomicBool::new(false);
static WEAPON: Mutex<&str> = Mutex::new("pistol");

/// Why the rows cannot run, or `None` when they can.
pub fn why_not() -> Option<String> {
    why_not_of(cheat::enabled(), cheat::ready())
}

/// Why the extras rows cannot run.
pub fn why_not_extras() -> Option<String> {
    why_not().or_else(|| {
        (!cheat::extras_enabled()).then(|| format!("not found: {} is off", cheat::EXTRAS_VAR))
    })
}

fn why_not_of(enabled: bool, ready: Option<bool>) -> Option<String> {
    match (enabled, ready) {
        (false, _) => Some(format!("not found: {} is off", cheat::VAR)),
        (true, Some(false)) => Some("not in this build".into()),
        (true, None) => Some("not found yet: checking the game".into()),
        (true, Some(true)) => None,
    }
}

fn on_off(b: bool) -> String {
    if b { "on".into() } else { "off".into() }
}

fn flag(v: &str) -> Option<bool> {
    match v.trim() {
        "on" | "1" | "true" => Some(true),
        "off" | "0" | "false" => Some(false),
        _ => None,
    }
}

pub fn god_get() -> String {
    why_not().unwrap_or_else(|| on_off(GOD.load(Relaxed)))
}

pub fn god_set(v: &str) {
    if let Some(on) = flag(v) {
        GOD.store(on, Relaxed);
        cheat::god(on);
    }
}

pub fn heal_get() -> String {
    why_not().unwrap_or_else(|| "refill".into())
}

pub fn heal_set(_: &str) {
    cheat::heal();
}

pub fn wanted_get() -> String {
    why_not().unwrap_or_else(|| WANTED.load(Relaxed).to_string())
}

/// A level over 0 lifts Never wanted first, so the level holds.
pub fn wanted_set(v: &str) {
    let Ok(n) = v.trim().parse::<u8>() else {
        return;
    };
    let n = n.min(MAX_WANTED);
    WANTED.store(n, Relaxed);
    if n > 0 && NEVER.swap(false, Relaxed) {
        cheat::never_wanted(false);
    }
    cheat::wanted(u64::from(n));
}

pub fn never_get() -> String {
    why_not().unwrap_or_else(|| on_off(NEVER.load(Relaxed)))
}

pub fn never_set(v: &str) {
    let Some(on) = flag(v) else {
        return;
    };
    NEVER.store(on, Relaxed);
    if on {
        WANTED.store(0, Relaxed);
    }
    cheat::never_wanted(on);
}

/// The loadout words the Weapon row steps through, `all` last.
pub fn weapon_words() -> impl Iterator<Item = &'static str> {
    cheat::LOADOUTS
        .iter()
        .map(|&(w, _)| w)
        .chain(std::iter::once("all"))
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn weapon_get() -> String {
    why_not().unwrap_or_else(|| lock(&WEAPON).to_string())
}

pub fn weapon_set(v: &str) {
    let v = v.trim().to_ascii_lowercase();
    if let Some(w) = weapon_words().find(|w| *w == v) {
        *lock(&WEAPON) = w;
    }
}

pub fn give_get() -> String {
    why_not().unwrap_or_else(|| "give".into())
}

pub fn give_set(_: &str) {
    let w = *lock(&WEAPON);
    cheat::give(w);
}

pub fn ammo_get() -> String {
    why_not().unwrap_or_else(|| "refill".into())
}

pub fn ammo_set(_: &str) {
    cheat::refill_ammo();
}

pub fn infinite_get() -> String {
    why_not().unwrap_or_else(|| on_off(INFINITE.load(Relaxed)))
}

pub fn infinite_set(v: &str) {
    if let Some(on) = flag(v) {
        INFINITE.store(on, Relaxed);
        cheat::infinite_ammo(on);
    }
}

pub fn fast_get() -> String {
    why_not_extras().unwrap_or_else(|| on_off(FAST.load(Relaxed)))
}

pub fn fast_set(v: &str) {
    if let Some(on) = flag(v) {
        FAST.store(on, Relaxed);
        cheat::fast_run(on);
    }
}

pub fn repair_get() -> String {
    why_not_extras().unwrap_or_else(|| "repair".into())
}

pub fn repair_set(_: &str) {
    cheat::repair();
}

pub fn weather_get() -> String {
    why_not_extras().unwrap_or_else(|| "next".into())
}

pub fn weather_set(_: &str) {
    cheat::next_weather();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_say_why_they_cannot_run() {
        assert!(
            why_not_of(false, None)
                .unwrap()
                .contains("VICTORY_TRAINER_DIRECT is off")
        );
        assert!(
            why_not_of(false, Some(true))
                .unwrap()
                .starts_with("not found")
        );
        assert_eq!(
            why_not_of(true, Some(false)).as_deref(),
            Some("not in this build")
        );
        assert!(why_not_of(true, None).unwrap().starts_with("not found yet"));
        assert_eq!(why_not_of(true, Some(true)), None);
    }

    #[test]
    fn rows_keep_what_they_set() {
        wanted_set("9");
        assert_eq!(WANTED.load(Relaxed), MAX_WANTED, "capped");
        never_set("on");
        assert!(NEVER.load(Relaxed));
        assert_eq!(WANTED.load(Relaxed), 0, "never wanted clears the level");
        wanted_set("2");
        assert!(!NEVER.load(Relaxed), "a level lifts never wanted");
        wanted_set("x");
        assert_eq!(WANTED.load(Relaxed), 2, "junk is ignored");
        god_set("on");
        assert!(GOD.load(Relaxed));
        god_set("maybe");
        assert!(GOD.load(Relaxed));
        god_set("off");
        assert!(!GOD.load(Relaxed));
        weapon_set("Carbine");
        assert_eq!(*lock(&WEAPON), "carbine");
        weapon_set("bazooka");
        assert_eq!(*lock(&WEAPON), "carbine", "unknown words are ignored");
    }

    #[test]
    fn the_weapon_list_is_the_loadouts_then_all() {
        let w: Vec<_> = weapon_words().collect();
        assert_eq!(w.first(), Some(&"pistol"));
        assert_eq!(w.last(), Some(&"all"));
        assert_eq!(w.len(), cheat::LOADOUTS.len() + 1);
    }
}
