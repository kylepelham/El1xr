//! (quickresume #533, P1a) `VICTORY_QUICKRESUME_DOORS=1` (restart-only, off by default): every
//! address of ours the title is given for a call goes through a door instead: a 16-byte
//! `jmp [rip+disp32]` in pages of our own whose 8-byte slot holds the function. An engine reload
//! points the slots at the new engine's functions ([`repoint`]); the title keeps the door
//! addresses it was given. One door per function, so the same function always has the same
//! address (the title may compare them).
//!
//! Served: the import tables of the title's images (`LoadedImage::bind_imports`, our imports
//! only), `GetProcAddress` on our modules (`victory_hle::modules::kernel`), and the function
//! tables of the objects we hand out ([`crate::door_tables`]).
//!
//! A door is a jump, not a call: it adds no frame, so stack walks and unwinding are unchanged
//! and the cost is one indirect jump per call.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

#[cfg(windows)]
use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
#[cfg(windows)]
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_READWRITE, VirtualAlloc, VirtualProtect,
};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// The switch, read once (doors are handed out at binding, before title code runs).
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_QUICKRESUME_DOORS").is_some_and(|v| v == "1"))
}

const DOOR: usize = 16;
/// Doors per chunk; a chunk is their code, then their slots.
const PER_CHUNK: usize = 2048;
const CODE: usize = PER_CHUNK * DOOR;
const CHUNK: usize = CODE + PER_CHUNK * 8;

struct Doors {
    /// Function to its door.
    by_target: BTreeMap<usize, usize>,
    chunks: Vec<usize>,
    /// Doors used in the last chunk.
    used: usize,
}

static DOORS: Mutex<Doors> = Mutex::new(Doors {
    by_target: BTreeMap::new(),
    chunks: Vec::new(),
    used: PER_CHUNK,
});

fn doors() -> std::sync::MutexGuard<'static, Doors> {
    DOORS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The door to `target` when the switch is on, else `target` itself.
pub fn door(target: usize) -> usize {
    if on() && target != 0 {
        make(target).unwrap_or(target)
    } else {
        target
    }
}

/// Doors made so far.
pub fn count() -> usize {
    doors().by_target.len()
}

/// The door to `target`, made if it has none.
pub(crate) fn make(target: usize) -> Option<usize> {
    let mut doors = doors();
    if let Some(&at) = doors.by_target.get(&target) {
        return Some(at);
    }
    if doors.used == PER_CHUNK {
        let chunk = chunk()?;
        doors.chunks.push(chunk);
        doors.used = 0;
    }
    let base = *doors.chunks.last()?;
    let at = base + doors.used * DOOR;
    slot(base, doors.used).store(target as u64, Ordering::Release);
    doors.used += 1;
    doors.by_target.insert(target, at);
    Some(at)
}

/// Points `door` (one [`make`] or [`door`] handed out) at `target`. False if it is no door.
pub fn repoint(door: usize, target: usize) -> bool {
    let mut doors = doors();
    let Some(&base) = doors
        .chunks
        .iter()
        .find(|&&base| (base..base + CODE).contains(&door))
    else {
        return false;
    };
    let index = (door - base) / DOOR;
    let old = slot(base, index).swap(target as u64, Ordering::AcqRel) as usize;
    doors.by_target.remove(&old);
    doors.by_target.insert(target, door);
    true
}

/// Points `door` at `target` without a lock or an allocation (safe while other threads are
/// held): the slot is found from the door's own `jmp [rip+disp32]`. False if `door` does not
/// start with that jump. The function-to-door map is not updated; call [`repoint`] after.
///
/// # Safety
/// `door` must be a door [`make`] handed out (or readable code of 6 bytes).
pub unsafe fn retarget(door: usize, target: usize) -> bool {
    // SAFETY: the caller hands a door: 6 readable bytes of code.
    let code = unsafe { std::slice::from_raw_parts(door as *const u8, 6) };
    if code[..2] != [0xff, 0x25] {
        return false;
    }
    let disp = i32::from_le_bytes([code[2], code[3], code[4], code[5]]) as isize;
    let slot = (door as isize + 6 + disp) as *const AtomicU64;
    // SAFETY: the door's slot, 8-byte aligned in a chunk that is never freed.
    unsafe { &*slot }.store(target as u64, Ordering::Release);
    true
}

/// Where `door` leads now, if it is a door.
pub fn target(door: usize) -> Option<usize> {
    let doors = doors();
    let &base = doors
        .chunks
        .iter()
        .find(|&&base| (base..base + CODE).contains(&door))?;
    Some(slot(base, (door - base) / DOOR).load(Ordering::Acquire) as usize)
}

fn slot(base: usize, index: usize) -> &'static AtomicU64 {
    // SAFETY: the slot area of a chunk that is never freed, 8-byte aligned.
    unsafe { &*((base + CODE + index * 8) as *const AtomicU64) }
}

#[cfg(not(windows))]
fn chunk() -> Option<usize> {
    None
}

/// A chunk with every door's jump written and its code made executable; slots zero.
#[cfg(windows)]
fn chunk() -> Option<usize> {
    // SAFETY: a fresh private allocation of our own.
    let base = unsafe {
        VirtualAlloc(
            std::ptr::null(),
            CHUNK,
            MEM_RESERVE | MEM_COMMIT,
            PAGE_READWRITE,
        )
    } as usize;
    if base == 0 {
        return None;
    }
    for i in 0..PER_CHUNK {
        let at = base + i * DOOR;
        // `jmp [rip+disp32]`: FF 25, the slot's distance from the end of the instruction.
        let disp = (base + CODE + i * 8) as i64 - (at + 6) as i64;
        let mut code = [0xccu8; DOOR];
        code[0] = 0xff;
        code[1] = 0x25;
        code[2..6].copy_from_slice(&(disp as i32).to_le_bytes());
        // SAFETY: inside the chunk's code area, writable until protected below.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), at as *mut u8, DOOR) };
    }
    let mut old = 0;
    // SAFETY: the chunk's code area, written above.
    unsafe {
        if VirtualProtect(base as *const _, CODE, PAGE_EXECUTE_READ, &mut old) == 0 {
            return None;
        }
        FlushInstructionCache(GetCurrentProcess(), base as *const _, CODE);
    }
    Some(base)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    extern "system" fn add(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> u64 {
        a + b + c + d + e + f
    }
    extern "system" fn mul(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> u64 {
        a * b * c * d * e * f
    }
    type Six = extern "system" fn(u64, u64, u64, u64, u64, u64) -> u64;

    #[test]
    fn a_door_calls_its_function_with_stack_arguments_and_follows_a_repoint() {
        let at = make(add as *const () as usize).unwrap();
        assert_eq!(
            make(add as *const () as usize),
            Some(at),
            "one door per function"
        );
        // SAFETY: a door to a function of this type.
        let call: Six = unsafe { std::mem::transmute(at) };
        assert_eq!(call(1, 2, 3, 4, 5, 6), 21);
        assert!(repoint(at, mul as *const () as usize));
        assert_eq!(call(1, 2, 3, 4, 5, 6), 720);
        assert_eq!(target(at), Some(mul as *const () as usize));
        assert!(!repoint(
            add as *const () as usize,
            mul as *const () as usize
        ));
        // SAFETY: a door from `make`.
        assert!(unsafe { retarget(at, add as *const () as usize) });
        assert_eq!(call(1, 2, 3, 4, 5, 6), 21);
    }

    #[test]
    fn off_hands_out_the_function_itself() {
        if on() {
            return;
        }
        assert_eq!(door(add as *const () as usize), add as *const () as usize);
    }
}
