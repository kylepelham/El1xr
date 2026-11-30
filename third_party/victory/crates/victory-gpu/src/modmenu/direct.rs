//! (El1xr) The Player tab's rows over [`super::cheat`] (`VICTORY_TRAINER_DIRECT=1`): God mode,
//! Refill health, Wanted level and Never wanted, ready at start with no Find step. Each row keeps
//! what it last set, so its value shows that and not the last note of another row.
//!
//! - God mode: SET_ENTITY_INVINCIBLE on the player;
//! - Refill health: the title's heal cheat;
//! - Wanted level n: the most wanted the police may reach and the level, both n;
//! - Never wanted: on holds the most wanted at 0 (and clears the level); off puts it back at
//!   [`MAX_WANTED`].
//!
//! While the switch is off, or before the image check, a row says why and the player view hides
//! it; on another build it says "not in this build".

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};

use super::cheat;

/// The most wanted the title allows.
pub const MAX_WANTED: u8 = 5;

static GOD: AtomicBool = AtomicBool::new(false);
static NEVER: AtomicBool = AtomicBool::new(false);
static WANTED: AtomicU8 = AtomicU8::new(0);

/// Why the rows cannot run, or `None` when they can.
pub fn why_not() -> Option<String> {
    why_not_of(cheat::enabled(), cheat::ready())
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

pub fn wanted_set(v: &str) {
    let Ok(n) = v.trim().parse::<u8>() else {
        return;
    };
    let n = n.min(MAX_WANTED);
    WANTED.store(n, Relaxed);
    NEVER.store(n == 0 && NEVER.load(Relaxed), Relaxed);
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
        cheat::wanted(0);
    } else {
        cheat::max_wanted(u64::from(MAX_WANTED));
    }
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
    fn wanted_and_never_wanted_keep_what_they_set() {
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
    }
}
