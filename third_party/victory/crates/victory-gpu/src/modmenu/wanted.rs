//! (El1xr) Never wanted through the player's wanted component (`VICTORY_TRAINER_NEVER_FLAG=1`, with
//! the trainer's never wanted on): the component's "ignore crimes" flag set, the level cleared with
//! the game's clear-for-player and the cap held at 0, applied again with the trainer's hold (about
//! twice a second, reading the player ped each time, so a new ped after a death or a switch is
//! covered). Off: the flag cleared and the cap back to the trainer's 5.
//!
//! Addresses and offsets for Xbox `game_scarlett_master.exe` 1.0.2.1 from VIper's map
//! (Ancient-Souzou/Whiplash-Contribution `3776744b22`, LGPL-2.1) as cold-project-vi `a3142a4b`
//! (GPL-3.0) uses them; see THIRD_PARTY.md. The first bytes of each are compared before a call.

use super::vehicle::{Read, live_read};
use super::vmcall::call;
use super::weapons::{ENTITY_ID, LOCAL_PLAYER_PED};

pub const VAR: &str = "VICTORY_TRAINER_NEVER_FLAG";
pub const WANTED_COMPONENT: usize = 0xd0_1e10;
pub const CLEAR_FOR_PLAYER: usize = 0x3eb_8530;
pub const SET_MAX_LEVEL: usize = 0x582_f080;
pub const MAX_LEVEL: usize = 0xa02_06cc;
pub const FLAGS: usize = 0x14;
pub const IGNORE_CRIMES: u32 = 0x20;
pub const LEVEL: usize = 0x5f2c;
/// The cap put back when never wanted lets go: the trainer's own ([`super::cheat::MAX_WANTED`]).
pub const MAX: u64 = super::cheat::MAX_WANTED;

pub const PROLOGUES: [(usize, &[u8]); 3] = [
    (
        WANTED_COMPONENT,
        &[
            0x89, 0xc8, 0x25, 0x00, 0x00, 0x3e, 0x00, 0x3d, 0x00, 0x00, 0x06, 0x00, 0x75, 0x23,
        ],
    ),
    (
        CLEAR_FOR_PLAYER,
        &[
            0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x85, 0xc9, 0x74, 0x42, 0x8b, 0xb9, 0x9c,
        ],
    ),
    (
        SET_MAX_LEVEL,
        &[
            0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x89, 0x0d, 0x40, 0x16, 0x7f, 0x04,
        ],
    ),
];

pub fn on() -> bool {
    victory_core::settings::live_var("VICTORY_TRAINER_NEVER_FLAG").is_some_and(|v| v.trim() == "1")
}

fn le(read: Read, at: usize, n: usize) -> Option<u64> {
    let b = read(at, n)?;
    (b.len() == n).then(|| b.iter().rev().fold(0u64, |v, &x| v << 8 | u64::from(x)))
}

pub fn check(read: Read, base: usize) -> Result<(), String> {
    for (rva, code) in PROLOGUES {
        if read(base + rva, code.len()).as_deref() != Some(code) {
            return Err(format!("+{rva:#x} is not as pinned"));
        }
    }
    Ok(())
}

/// The flags word with ignore-crimes set or cleared, or `None` when it already is.
pub fn flags(f: u32, never: bool) -> Option<u32> {
    let want = if never {
        f | IGNORE_CRIMES
    } else {
        f & !IGNORE_CRIMES
    };
    (want != f).then_some(want)
}

/// Holds never wanted on (or lets it go): what it changed, or why not.
///
/// # Safety
/// The image of the supported build; on the title thread that reads input.
pub unsafe fn apply(base: usize, never: bool) -> Result<String, String> {
    check(&live_read, base)?;
    let ped = le(&live_read, base + LOCAL_PLAYER_PED, 8).unwrap_or(0) as usize;
    if ped < 0x1_0000 {
        return Err("no player ped".into());
    }
    let id = le(&live_read, ped + ENTITY_ID, 4).unwrap_or(0);
    let mut did = Vec::new();
    // SAFETY: the caller's contract; checked functions.
    unsafe {
        let cap = le(&live_read, base + MAX_LEVEL, 4).unwrap_or(0);
        if never && cap != 0 {
            call(base + SET_MAX_LEVEL, &[0])?;
            did.push(format!("cap {cap} -> 0"));
        } else if !never && cap != MAX {
            call(base + SET_MAX_LEVEL, &[MAX])?;
            did.push(format!("cap {cap} -> {MAX}"));
        }
        let w = call(base + WANTED_COMPONENT, &[id])? as usize;
        if w == 0 {
            return Err(format!("no wanted component for entity {id:#x}"));
        }
        let level = le(&live_read, w + LEVEL, 4).unwrap_or(0);
        if never && level > 0 {
            call(base + CLEAR_FOR_PLAYER, &[ped as u64])?;
            did.push(format!("level {level} cleared"));
        }
        if let Some(f) = le(&live_read, w + FLAGS, 4).map(|f| f as u32)
            && let Some(n) = flags(f, never)
        {
            ((w + FLAGS) as *mut u32).write_volatile(n);
            did.push(format!("flags {f:#x} -> {n:#x}"));
        }
    }
    Ok(did.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flag_is_set_and_cleared_only_when_it_changes() {
        assert_eq!(flags(0x1, true), Some(0x21));
        assert_eq!(flags(0x21, true), None);
        assert_eq!(flags(0x21, false), Some(0x1));
        assert_eq!(flags(0x1, false), None);
        assert!(check(&|_, n| Some(vec![0; n]), 0x1000).is_err());
    }
}
