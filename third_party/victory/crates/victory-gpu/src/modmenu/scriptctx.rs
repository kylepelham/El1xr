//! (El1xr) A script thread for the natives that need one. The title's create natives register the
//! new entity with the running script's handler: `+0xa54d90` reads this thread's script context
//! (thread block `+0x1478`, then `+8`, the script thread), looks the thread up by its id
//! (`+0x348`) in the thread map and returns its handler (`+0x378`). Called from the game-thread
//! hook, outside any script, the handler is null and the native faults just after it built the
//! entity (`+0x4c206d4`, part 20a). [`with`] lends such a native a live script thread for the
//! call: the oldest one with a handler, so the entity lives as long as that script does.
//!
//! Every offset is pinned for 1.0.2.1 ([`super::pins`]) and checked against the code that uses it
//! before the first use ([`check`]); on a mismatch nothing is lent and the native runs as before.

use std::sync::OnceLock;

use super::vehicle::{Read, live_read};

/// `+0x4f61f00` reads the script context: the thread block (`gs:[0x58]`, then slot 0, which the
/// loader turns into a call to a thunk for the image's own slot), then `[block + 0x1478]`.
pub const CONTEXT_READ: usize = 0x4f6_1f00;
pub const CONTEXT_AT: usize = 0x1478;
/// What follows the block load at [`CONTEXT_READ`] + 9: `mov rax, [rax]; mov rdx, [rax+0x1478]`.
pub const CONTEXT_CODE: [u8; 10] = [0x48, 0x8b, 0x00, 0x48, 0x8b, 0x90, 0x78, 0x14, 0x00, 0x00];
/// The thread map (`+0x4f61f30`): u32 capacity (a power of two) and a pointer to 16-byte entries
/// (u32 id, u64 thread).
pub const MAP_CAPACITY: usize = 0x98c_1840;
pub const MAP_ENTRIES: usize = 0x98c_1848;
pub const THREAD_STATE: usize = 0x344;
pub const THREAD_ID: usize = 0x348;
pub const THREAD_HANDLER: usize = 0x378;
/// A thread's state when it is gone (`+0x4f61e80` skips it).
pub const KILLED: u8 = 7;
/// `+0x4f61e80` then asks the thread's vtable `+0x58` whether it may act, unless that is the
/// default `mov al, 1; ret` at [`ALWAYS`]; thread 2's override said no (part 20e), so only threads
/// with the default are lent.
pub const VT_MAY_ACT: usize = 0x58;
pub const ALWAYS: usize = 0x4870;
/// The async natives (the creates that return a Task) call the context's vtable `+0x20` for the
/// running program (`+0x4bec3c2`; it faulted reading 0x20 from our vtable-less context, part
/// 26a). The lent context gets a vtable whose every slot is the title's own `mov rax, [rcx+0x38];
/// ret` ([`GETTER`]), and its +0x38 a zeroed program: an empty type table, used only for
/// non-negative type handles. A negative (built-in) type handle never reads it.
pub const GETTER: usize = 0xc3f00;
pub const CTX_SLOTS: usize = 0x40;
pub const PROGRAM_SLOTS: usize = 0x60;
pub const MAX_THREADS: usize = 1 << 16;

fn le(read: Read, at: usize, n: usize) -> Option<u64> {
    let b = read(at, n)?;
    (b.len() == n).then(|| b.iter().rev().fold(0u64, |v, &x| v << 8 | u64::from(x)))
}

/// The image's thread-block slot from [`CONTEXT_READ`]'s bytes: 0 when the load is unpatched,
/// else the slot the loader's thunk (`mov rax, gs:[0x58]; lea rax, [rax + slot*8]; ret`) adds.
pub fn slot(read: Read, at: usize) -> Option<u32> {
    let code = read(at, 9)?;
    if code == [0x65, 0x48, 0x8b, 0x04, 0x25, 0x58, 0, 0, 0] {
        return Some(0);
    }
    if code[0] != 0xe8 || code[5..9] != [0x0f, 0x1f, 0x40, 0x00] {
        return None;
    }
    let rel = i64::from(i32::from_le_bytes(code[1..5].try_into().ok()?));
    let thunk = (at as i64 + 5 + rel) as usize;
    let t = read(thunk, 17)?;
    if t[..9] != [0x65, 0x48, 0x8b, 0x04, 0x25, 0x58, 0, 0, 0]
        || t[9..12] != [0x48, 0x8d, 0x80]
        || t[16] != 0xc3
    {
        return None;
    }
    let disp = u32::from_le_bytes(t[12..16].try_into().ok()?);
    (disp % 8 == 0).then_some(disp / 8)
}

/// Checks [`CONTEXT_READ`] reads the context as pinned; the image's thread-block slot.
pub fn check(read: Read, base: usize) -> Result<u32, String> {
    let at = base + CONTEXT_READ;
    let s = slot(read, at).ok_or("the context read's block load is not as pinned")?;
    if read(at + 9, CONTEXT_CODE.len()).as_deref() != Some(&CONTEXT_CODE[..]) {
        return Err("the context read's offset is not as pinned".into());
    }
    Ok(s)
}

/// The oldest live script thread with a handler: (id, thread).
pub fn borrow(read: Read, base: usize) -> Option<(u32, usize)> {
    let cap = le(read, base + MAP_CAPACITY, 4)? as usize;
    if cap == 0 || cap > MAX_THREADS || !cap.is_power_of_two() {
        return None;
    }
    let entries = le(read, base + MAP_ENTRIES, 8)? as usize;
    let raw = read(entries, cap * 16)?;
    raw.chunks_exact(16)
        .filter_map(|e| {
            let id = u32::from_le_bytes(e[..4].try_into().ok()?);
            let t = u64::from_le_bytes(e[8..16].try_into().ok()?) as usize;
            (id != 0 && t != 0).then_some((id, t))
        })
        .filter(|&(id, t)| {
            le(read, t + THREAD_ID, 4) == Some(u64::from(id))
                && le(read, t + THREAD_STATE, 1).is_some_and(|s| s as u8 != KILLED)
                && le(read, t + THREAD_HANDLER, 8).is_some_and(|h| h != 0)
                && le(read, t, 8)
                    .and_then(|vt| le(read, vt as usize + VT_MAY_ACT, 8))
                    .is_some_and(|f| f as usize == base + ALWAYS)
        })
        .min_by_key(|e| e.0)
}

static SLOT: OnceLock<Result<u32, String>> = OnceLock::new();

/// This title thread's engine block (the image's TLS slot, checked once).
///
/// # Safety
/// On a title thread.
pub unsafe fn thread_block(base: usize) -> Result<usize, String> {
    let slot = SLOT.get_or_init(|| {
        let r = check(&live_read, base);
        match &r {
            Ok(s) => tracing::info!("mod menu: script context: thread block slot {s}"),
            Err(e) => tracing::info!("mod menu: script context not lent: {e}"),
        }
        r
    });
    let slot = slot.clone()?;
    let tls: *const usize;
    // SAFETY: reads this thread's TEB TLS array pointer.
    unsafe { std::arch::asm!("mov {}, gs:[0x58]", out(reg) tls, options(nostack, readonly)) };
    // SAFETY: the caller's contract: a title thread, whose array holds the image's block.
    let block = unsafe { tls.add(slot as usize).read() };
    if block == 0 {
        return Err(format!("no thread block in slot {slot}"));
    }
    Ok(block)
}

/// Runs `f` with a live script thread as this thread's script context (or the one it has); `Err`
/// without calling `f` when there is none to give it: the create natives fault half way without
/// one and leave a half-built entity that crashes another thread later (part 20a/b).
/// `base`: the mapped title image.
///
/// # Safety
/// On a title thread (its thread block is the image's TLS slot), from the game-thread hook.
pub unsafe fn with<R>(base: usize, f: impl FnOnce() -> R) -> Result<R, String> {
    // SAFETY: the caller's contract.
    let block = unsafe { thread_block(base) }?;
    let at = (block + CONTEXT_AT) as *mut usize;
    // SAFETY: the block is this thread's own and holds the context pointer at CONTEXT_AT.
    let old = unsafe { at.read() };
    if old != 0 {
        return in_script(old).map(|()| f());
    }
    let Some((id, thread)) = borrow(&live_read, base) else {
        return Err(map_status(base));
    };
    static LENT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !LENT.swap(true, std::sync::atomic::Ordering::Relaxed) {
        tracing::info!("mod menu: script context: lending script thread {id} ({thread:#x})");
    }
    let program = [0usize; PROGRAM_SLOTS];
    let vtable = [base + GETTER; 32];
    let mut ctx = [0usize; CTX_SLOTS];
    ctx[0] = vtable.as_ptr() as usize;
    ctx[1] = thread;
    ctx[7] = program.as_ptr() as usize;
    // SAFETY: as above; `ctx` outlives the call and the pointer is put back before it returns.
    unsafe { at.write(ctx.as_ptr() as usize) };
    let r = f();
    // SAFETY: as above.
    unsafe { at.write(old) };
    Ok(r)
}

/// Whether the context this thread already has names a script thread with a handler.
fn in_script(ctx: usize) -> Result<(), String> {
    let t = le(&live_read, ctx + 8, 8).ok_or("the thread's context is not readable")? as usize;
    match le(&live_read, t + THREAD_HANDLER, 8) {
        Some(h) if t != 0 && h != 0 => Ok(()),
        _ => Err(format!("the thread's own context ({ctx:#x}, thread {t:#x}) has no handler")),
    }
}

/// Why [`borrow`] found no thread: what the map holds.
fn map_status(base: usize) -> String {
    let read: Read = &live_read;
    let cap = le(read, base + MAP_CAPACITY, 4);
    let entries = le(read, base + MAP_ENTRIES, 8);
    let (mut used, mut alive) = (0, 0);
    if let (Some(c), Some(e)) = (cap, entries)
        && c > 0
        && c as usize <= MAX_THREADS
        && let Some(raw) = read(e as usize, c as usize * 16)
    {
        for e in raw.chunks_exact(16) {
            let t = u64::from_le_bytes(e[8..16].try_into().expect("8 bytes")) as usize;
            if t != 0 {
                used += 1;
                if le(read, t + THREAD_HANDLER, 8).is_some_and(|h| h != 0) {
                    alive += 1;
                }
            }
        }
    }
    format!(
        "no script thread to lend (map capacity {cap:?}, entries {entries:#x?}, {used} threads, {alive} with a handler)"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: usize = 0x1_0000_0000;

    fn mem(regions: Vec<(usize, Vec<u8>)>) -> impl Fn(usize, usize) -> Option<Vec<u8>> {
        move |at, len| {
            regions.iter().find_map(|(a, b)| {
                (at >= *a && at + len <= a + b.len()).then(|| b[at - a..at - a + len].to_vec())
            })
        }
    }

    const VT_DEFAULT: usize = 0x70_000;
    const VT_OTHER: usize = 0x70_100;

    fn thread(id: u32, state: u8, handler: u64) -> Vec<u8> {
        let mut t = vec![0u8; 0x380];
        t[..8].copy_from_slice(&(VT_DEFAULT as u64).to_le_bytes());
        t[THREAD_STATE] = state;
        t[THREAD_ID..THREAD_ID + 4].copy_from_slice(&id.to_le_bytes());
        t[THREAD_HANDLER..THREAD_HANDLER + 8].copy_from_slice(&handler.to_le_bytes());
        t
    }

    #[test]
    fn the_slot_is_read_from_the_patched_load_and_its_thunk() {
        let unpatched = [0x65, 0x48, 0x8b, 0x04, 0x25, 0x58, 0, 0, 0];
        let mut code = unpatched.to_vec();
        code.extend(CONTEXT_CODE);
        let r = mem(vec![(BASE + CONTEXT_READ, code.clone())]);
        assert_eq!(check(&r, BASE), Ok(0));
        // The loader's patch: call thunk; nop4. The thunk adds slot 12.
        let at = BASE + CONTEXT_READ;
        let thunk = at - 0x1000;
        let rel = (thunk as i64 - (at as i64 + 5)) as i32;
        let mut patched = vec![0xe8];
        patched.extend(rel.to_le_bytes());
        patched.extend([0x0f, 0x1f, 0x40, 0x00]);
        patched.extend(CONTEXT_CODE);
        let mut t = unpatched.to_vec();
        t.extend([0x48, 0x8d, 0x80]);
        t.extend((12u32 * 8).to_le_bytes());
        t.push(0xc3);
        let r = mem(vec![(at, patched.clone()), (thunk, t)]);
        assert_eq!(check(&r, BASE), Ok(12));
        patched[9 + 6] = 0x80;
        let r = mem(vec![(at, patched)]);
        assert!(check(&r, BASE).is_err());
        assert!(check(&|_, _| None, BASE).is_err());
    }

    #[test]
    fn the_oldest_live_thread_with_a_handler_is_lent() {
        let mut map = vec![0u8; 8 * 16];
        let put = |map: &mut Vec<u8>, i: usize, id: u32, t: u64| {
            map[i * 16..i * 16 + 4].copy_from_slice(&id.to_le_bytes());
            map[i * 16 + 8..i * 16 + 16].copy_from_slice(&t.to_le_bytes());
        };
        put(&mut map, 1, 5, 0x10_000); // no handler
        put(&mut map, 2, 9, 0x20_000); // live
        put(&mut map, 4, 3, 0x30_000); // killed
        put(&mut map, 6, 12, 0x40_000); // live, younger
        put(&mut map, 7, 2, 0x50_000); // its id does not match the thread's
        let mut vts = vec![0u8; 0x200];
        vts[VT_MAY_ACT..VT_MAY_ACT + 8].copy_from_slice(&((BASE + ALWAYS) as u64).to_le_bytes());
        vts[0x100 + VT_MAY_ACT..0x100 + VT_MAY_ACT + 8].copy_from_slice(&0x1234u64.to_le_bytes());
        let r = mem(vec![
            (BASE + MAP_CAPACITY, 8u32.to_le_bytes().to_vec()),
            (BASE + MAP_ENTRIES, 0x9000u64.to_le_bytes().to_vec()),
            (0x9000, map.clone()),
            (VT_DEFAULT, vts.clone()),
            (0x10_000, thread(5, 0, 0)),
            (0x20_000, thread(9, 1, 0x777)),
            (0x30_000, thread(3, KILLED, 0x777)),
            (0x40_000, thread(12, 0, 0x777)),
            (0x50_000, thread(4, 0, 0x777)),
        ]);
        assert_eq!(borrow(&r, BASE), Some((9, 0x20_000)));
        let mut other = thread(9, 1, 0x777);
        other[..8].copy_from_slice(&(VT_OTHER as u64).to_le_bytes());
        let r = mem(vec![
            (BASE + MAP_CAPACITY, 8u32.to_le_bytes().to_vec()),
            (BASE + MAP_ENTRIES, 0x9000u64.to_le_bytes().to_vec()),
            (0x9000, map.clone()),
            (VT_DEFAULT, vts),
            (0x20_000, other),
            (0x40_000, thread(12, 0, 0x777)),
        ]);
        assert_eq!(borrow(&r, BASE), Some((12, 0x40_000)), "9's vtable overrides may-act");
        assert_eq!(borrow(&|_, _| None, BASE), None);
    }
}
