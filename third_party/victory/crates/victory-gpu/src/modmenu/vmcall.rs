//! (El1xr) `VICTORY_TRAINER_VMCALL=1` (default off, needs `VICTORY_TRAINER_RAW=1`): calls a
//! script function of the game's module `native` through the title's own script call, the way
//! the game's scripts create peds. The create natives return a `Task<T>`; called directly from
//! outside a script they need a task type of the calling program and fault without one (part
//! 26c). The module's wrapper (`native` +0x18247 for peds) passes its own closed task type.
//!
//! The steps, every address pinned for 1.0.2.1 and checked against the code before the first use
//! (ideas from modpapi/scripthook-vi docs/TRAINER.md section 5; none of its code):
//! 1. a script thread: the instance this title thread keeps in its engine block (`+0xf80`, one
//!    per kind), else the oldest live one ([`super::scriptctx::borrow`]); its story thread is
//!    instance `+0x388`, idle when its call depth (`+0x60`) is 0 and it is not running;
//! 2. the module: the instance's program (`+0x380`) imports `native` (name `0x48391b87`);
//! 3. script heap 2 entered around the call (`+0x644b10` / `+0x644920`): the task's pooled type
//!    has a region only in heaps 1 and 2, and heap 1 crashed the game in their runs;
//! 4. the thread marked running (`+0x10` = 1), then script call (`+0x3de1f10`);
//! 5. the task pinned with a strong handle (`+0x381a110`, released by `+0x205d410`): the native
//!    registers it in the weak handle table, and the runtime frees it on the next tick;
//! 6. each tick the task's status (`+0x12`: 3 working, 5 done) and the entity it made (`+0x28`,
//!    a 16-byte reference, the two slots natives take).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::scriptctx::{self, CONTEXT_AT};
use super::vehicle::{Read, live_read};

pub const VAR: &str = "VICTORY_TRAINER_VMCALL";

pub const SCRIPT_CALL: usize = 0x3de_1f10;
pub const HEAP_ENTER: usize = 0x64_4b10;
pub const HEAP_LEAVE: usize = 0x64_4920;
pub const PIN: usize = 0x381_a110;
pub const UNPIN: usize = 0x205_d410;
/// The first bytes of each function above, as pinned.
pub const PROLOGUES: [(usize, [u8; 12]); 5] = [
    (
        SCRIPT_CALL,
        [
            0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83,
        ],
    ),
    (
        HEAP_ENTER,
        [
            0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53,
        ],
    ),
    (
        HEAP_LEAVE,
        [
            0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec,
        ],
    ),
    (
        PIN,
        [
            0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec,
        ],
    ),
    (
        UNPIN,
        [
            0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec,
        ],
    ),
];
pub const TASK_HEAP: u32 = 2;

pub const NATIVE_MODULE: u32 = 0x4839_1b87;
pub const PED_WRAPPER: u32 = 0x1_8247;
/// The ped wrapper's bytecode (35 bytes): copies 13 cells, adds its task type, calls the create.
pub const PED_WRAPPER_CODE: [u8; 35] = [
    0x37, 0xab, 0x95, 0x7a, 0x08, 0xb0, 0x17, 0xe0, 0x5e, 0xa4, 0xeb, 0x85, 0xc2, 0x1c, 0xe0, 0xab,
    0x9d, 0xaa, 0x66, 0x33, 0x47, 0x96, 0x6d, 0xa7, 0xb6, 0x1f, 0xcd, 0x35, 0xa8, 0x8b, 0x22, 0x47,
    0xb5, 0x8d, 0xe6,
];

pub const BLOCK_INSTANCES: usize = 0xf80;
pub const BLOCK_KINDS: usize = 8;
pub const INST_PROGRAM: usize = 0x380;
pub const INST_THREAD: usize = 0x388;
pub const THREAD_OWNER: usize = 0x08;
pub const THREAD_STATE: usize = 0x10;
pub const THREAD_DEPTH: usize = 0x60;
pub const RUNNING: u8 = 1;
pub const PROGRAM_NAME: usize = 0x10;
pub const PROGRAM_VERSION: usize = 0x18;
pub const VERSION: u64 = 111;
pub const PROGRAM_CODE: usize = 0xe8;
pub const IMPORT_COUNT: usize = 0x144;
pub const IMPORTS: usize = 0x148;
pub const IMPORT: usize = 24;
pub const MAX_IMPORTS: usize = 4096;
pub const TASK_STATUS: usize = 0x12;
pub const TASK_RESULT: usize = 0x28;
pub const DONE: u8 = 5;
pub const WATCH: Duration = Duration::from_secs(90);

fn le(read: Read, at: usize, n: usize) -> Option<u64> {
    let b = read(at, n)?;
    (b.len() == n).then(|| b.iter().rev().fold(0u64, |v, &x| v << 8 | u64::from(x)))
}

pub fn enabled() -> bool {
    std::env::var(VAR).is_ok_and(|v| v.trim() == "1")
}

/// Whether every pinned function starts as pinned.
pub fn check(read: Read, base: usize) -> Result<(), String> {
    for (rva, code) in PROLOGUES {
        if read(base + rva, code.len()).as_deref() != Some(&code[..]) {
            return Err(format!("+{rva:#x} is not as pinned"));
        }
    }
    Ok(())
}

/// A program at `p`: its name, when it has the layout pinned.
pub fn program_name(read: Read, p: usize) -> Option<u32> {
    (le(read, p + PROGRAM_VERSION, 2)? == VERSION).then_some(le(read, p + PROGRAM_NAME, 4)? as u32)
}

/// The program `name` as `program` imports it (itself, or one of its import entries).
pub fn import(read: Read, program: usize, name: u32) -> Option<usize> {
    if program_name(read, program)? == name {
        return Some(program);
    }
    let n = le(read, program + IMPORT_COUNT, 4)? as usize;
    let t = le(read, program + IMPORTS, 8)? as usize;
    if n == 0 || n > MAX_IMPORTS {
        return None;
    }
    let raw = read(t, n * IMPORT)?;
    raw.chunks_exact(IMPORT).skip(1).find_map(|e| {
        let h = u32::from_le_bytes(e[8..12].try_into().ok()?);
        let p = u64::from_le_bytes(e[..8].try_into().ok()?) as usize;
        (h == name && program_name(read, p) == Some(name)).then_some(p)
    })
}

/// A script thread to call on: (instance, thread, program), idle, its owner the instance.
pub fn thread_of(read: Read, instance: usize) -> Option<(usize, usize, usize)> {
    let thread = le(read, instance + INST_THREAD, 8)? as usize;
    let program = le(read, instance + INST_PROGRAM, 8)? as usize;
    (thread != 0
        && le(read, thread + THREAD_OWNER, 8)? as usize == instance
        && le(read, thread + THREAD_DEPTH, 4)? == 0
        && le(read, thread + THREAD_STATE, 1)? as u8 != RUNNING
        && program_name(read, program).is_some())
    .then_some((instance, thread, program))
}

/// The instances this title thread keeps in its engine block.
pub fn own_instances(read: Read, block: usize) -> Vec<usize> {
    (0..BLOCK_KINDS)
        .filter_map(|k| le(read, block + BLOCK_INSTANCES + 8 * k, 8))
        .map(|i| i as usize)
        .filter(|&i| i != 0)
        .collect()
}

/// A finished or running request: its task, pin and the thread it ran on.
struct Watch {
    task: usize,
    thread: usize,
    holder: Box<[u32; 4]>,
    pinned: bool,
    since: Instant,
    last: Option<(u8, [u64; 2])>,
}

static WATCH_NOW: Mutex<Option<Watch>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[repr(C)]
struct Packet {
    f: usize,
    a: [u64; 6],
    ret: u64,
}

std::arch::global_asm!(
    ".text",
    ".globl victory_mm_call6",
    ".p2align 4",
    // rcx: a Packet. Calls f(a0..a5) and stores rax in ret.
    "victory_mm_call6:",
    "push rbx",
    "sub rsp, 0x40",
    "mov rbx, rcx",
    "mov rax, [rbx + 0x28]",
    "mov [rsp + 0x20], rax",
    "mov rax, [rbx + 0x30]",
    "mov [rsp + 0x28], rax",
    "mov rcx, [rbx + 0x08]",
    "mov rdx, [rbx + 0x10]",
    "mov r8, [rbx + 0x18]",
    "mov r9, [rbx + 0x20]",
    "call qword ptr [rbx]",
    "mov [rbx + 0x38], rax",
    "add rsp, 0x40",
    "pop rbx",
    "ret",
);

unsafe extern "C" {
    fn victory_mm_call6();
}

/// Calls the title function at `f` with up to six arguments under the fault guard.
///
/// # Safety
/// `f` is a function of the mapped title taking these arguments, on a title thread.
unsafe fn call(f: usize, args: &[u64]) -> Result<u64, String> {
    let mut p = Packet {
        f,
        a: [0; 6],
        ret: 0,
    };
    p.a[..args.len()].copy_from_slice(args);
    let shim = victory_mm_call6 as *const () as usize;
    // SAFETY: the caller's contract; the shim reads the packet and calls `f`.
    unsafe { super::guard::call(shim, (&raw mut p).cast()) }
        .map_err(|e| e.describe(super::image_base().unwrap_or(0)))?;
    Ok(p.ret)
}

/// Runs `f` with `thread` as this title thread's running script thread.
///
/// # Safety
/// On a title thread; `block` is its engine block.
unsafe fn as_script<R>(block: usize, thread: usize, f: impl FnOnce() -> R) -> R {
    let at = (block + CONTEXT_AT) as *mut usize;
    // SAFETY: the caller's contract: the block is this thread's own.
    let old = unsafe { at.read() };
    // SAFETY: as above; put back before returning.
    unsafe { at.write(thread) };
    let r = f();
    // SAFETY: as above.
    unsafe { at.write(old) };
    r
}

/// Calls `native` + `offset` with `args` on an idle script thread under heap 2 and pins the task
/// it returns; a line for the log. The task is watched by [`tick`].
///
/// # Safety
/// From the game-thread hook (a title thread), `base` the mapped title image.
pub unsafe fn spawn(base: usize, offset: u32, args: &[u64]) -> String {
    let read: Read = &live_read;
    if let Err(e) = check(read, base) {
        return format!("vm call: not called: {e}");
    }
    if lock(&WATCH_NOW).is_some() {
        return "vm call: not called: a task is still watched".into();
    }
    // SAFETY: the caller's contract.
    let block = match unsafe { scriptctx::thread_block(base) } {
        Ok(b) => b,
        Err(e) => return format!("vm call: not called: {e}"),
    };
    if le(read, block + CONTEXT_AT, 8) != Some(0) {
        return "vm call: not called: this thread is inside a script".into();
    }
    let own = own_instances(read, block);
    let picked = own
        .iter()
        .find_map(|&i| thread_of(read, i).map(|t| (t, "this thread's")));
    let picked = picked.or_else(|| {
        scriptctx::borrow(read, base)
            .and_then(|(_, i)| thread_of(read, i).map(|t| (t, "a borrowed")))
    });
    let Some(((instance, thread, program), whose)) = picked else {
        return format!(
            "vm call: not called: no idle script thread (this thread's instances {own:x?})"
        );
    };
    let Some(module) = import(read, program, NATIVE_MODULE) else {
        return format!(
            "vm call: not called: program {:#x} ({:#010x?}) does not import native",
            program,
            program_name(read, program)
        );
    };
    let code = le(read, module + PROGRAM_CODE, 8).unwrap_or(0) as usize;
    if offset == PED_WRAPPER
        && read(code + offset as usize, PED_WRAPPER_CODE.len()).as_deref()
            != Some(&PED_WRAPPER_CODE[..])
    {
        return format!(
            "vm call: not called: the ped wrapper is not as pinned ({:02x?})",
            read(code + offset as usize, PED_WRAPPER_CODE.len())
        );
    }
    let who = format!(
        "{whose} instance {instance:#x} thread {thread:#x} program {:#010x} module {module:#x}",
        program_name(read, program).unwrap_or(0)
    );
    let mut saved = [0u32; 16];
    let fref: [u64; 2] = [u64::from(offset), module as u64];
    let mut ret = [0u64; 2];
    let state = (thread + THREAD_STATE) as *mut u8;
    // SAFETY: the caller's contract; the pinned functions were checked above, the thread is
    // idle and owned by an instance, and the heap is left on every path once entered.
    let r = unsafe {
        call(
            base + HEAP_ENTER,
            &[saved.as_mut_ptr() as u64, u64::from(TASK_HEAP)],
        )
        .and_then(|_| {
            let old = state.read();
            state.write(RUNNING);
            let r = call(
                base + SCRIPT_CALL,
                &[
                    thread as u64,
                    fref.as_ptr() as u64,
                    args.len() as u64,
                    args.as_ptr() as u64,
                    ret.as_mut_ptr() as u64,
                    1,
                ],
            );
            state.write(old);
            let left = call(base + HEAP_LEAVE, &[saved.as_mut_ptr() as u64]);
            r.and(left.map(|_| ()))
        })
    };
    if let Err(e) = r {
        return format!("vm call {offset:#x} on {who}: faulted ({e})");
    }
    let task = ret[0] as usize;
    if task == 0 {
        return format!("vm call {offset:#x} on {who}: no task came back");
    }
    let mut w = Watch {
        task,
        thread,
        holder: Box::new([0; 4]),
        pinned: false,
        since: Instant::now(),
        last: None,
    };
    let hp = w.holder.as_mut_ptr() as u64;
    // SAFETY: as above; the holder lives in the watch until it is unpinned.
    let pin = unsafe { as_script(block, thread, || call(base + PIN, &[hp, task as u64])) };
    w.pinned = pin.is_ok() && w.holder[0] & 0xf == 2;
    let line = format!(
        "vm call {offset:#x} on {who}: task {task:#x} status {:?}, pin {} (holder {:08x?})",
        le(read, task + TASK_STATUS, 1),
        match &pin {
            Ok(_) if w.pinned => "ok".to_string(),
            Ok(_) => "refused".to_string(),
            Err(e) => format!("faulted ({e})"),
        },
        *w.holder
    );
    *lock(&WATCH_NOW) = Some(w);
    line
}

/// The watched task's progress: a line when it changed, and the entity once it is made. Ends the
/// watch (and unpins) when the task is done or after [`WATCH`].
///
/// # Safety
/// From the game-thread hook, `base` the mapped title image.
pub unsafe fn tick(base: usize) -> (Option<String>, Option<[u64; 2]>) {
    let read: Read = &live_read;
    let mut g = lock(&WATCH_NOW);
    let Some(w) = g.as_mut() else {
        return (None, None);
    };
    let status = le(read, w.task + TASK_STATUS, 1).map(|s| s as u8);
    let made = [
        le(read, w.task + TASK_RESULT, 8).unwrap_or(0),
        le(read, w.task + TASK_RESULT + 8, 8).unwrap_or(0),
    ];
    let now = status.map(|s| (s, made));
    let mut line = None;
    if now != w.last {
        w.last = now;
        line = Some(format!(
            "vm task {:#x} after {} ms: status {status:?}, entity {:#x} {:#x}",
            w.task,
            w.since.elapsed().as_millis(),
            made[0],
            made[1]
        ));
    }
    let entity = (made[0] != 0 && status == Some(DONE)).then_some(made);
    if status == Some(DONE) || status.is_none() || w.since.elapsed() > WATCH {
        if w.pinned {
            let hp = w.holder.as_mut_ptr() as u64;
            // SAFETY: the caller's contract; the holder was filled by the pin.
            let r = unsafe {
                scriptctx::thread_block(base)
                    .and_then(|block| as_script(block, w.thread, || call(base + UNPIN, &[hp])))
            };
            let l = format!("vm task {:#x} unpinned: {:?}", w.task, r.map(|_| ()));
            line = Some(line.map_or(l.clone(), |x| format!("{x}; {l}")));
        }
        *g = None;
    }
    (line, entity)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn mem(m: &HashMap<usize, u8>) -> impl Fn(usize, usize) -> Option<Vec<u8>> + '_ {
        move |at, n| (at..at + n).map(|a| m.get(&a).copied()).collect()
    }

    fn put(m: &mut HashMap<usize, u8>, at: usize, v: u64, n: usize) {
        for i in 0..n {
            m.insert(at + i, (v >> (8 * i)) as u8);
        }
    }

    fn program(m: &mut HashMap<usize, u8>, at: usize, name: u32, imports: &[(u32, usize)]) {
        put(m, at + PROGRAM_VERSION, VERSION, 2);
        put(m, at + PROGRAM_NAME, u64::from(name), 4);
        let t = at + 0x1000;
        put(m, at + IMPORT_COUNT, imports.len() as u64 + 1, 4);
        put(m, at + IMPORTS, t as u64, 8);
        put(m, t, at as u64, 8);
        put(m, t + 8, u64::from(name), 8);
        put(m, t + 16, 0, 8);
        for (k, &(h, p)) in imports.iter().enumerate() {
            let e = t + IMPORT * (k + 1);
            put(m, e, p as u64, 8);
            put(m, e + 8, u64::from(h), 8);
            put(m, e + 16, 0, 8);
        }
    }

    #[test]
    fn the_native_module_is_found_through_the_imports() {
        let mut m = HashMap::new();
        program(
            &mut m,
            0x10_000,
            0x1111,
            &[(0x2222, 0x30_000), (NATIVE_MODULE, 0x20_000)],
        );
        program(&mut m, 0x20_000, NATIVE_MODULE, &[]);
        program(&mut m, 0x30_000, 0x2222, &[]);
        let r = mem(&m);
        assert_eq!(import(&r, 0x10_000, NATIVE_MODULE), Some(0x20_000));
        assert_eq!(
            import(&r, 0x20_000, NATIVE_MODULE),
            Some(0x20_000),
            "itself"
        );
        assert_eq!(import(&r, 0x30_000, NATIVE_MODULE), None);
        drop(r);
        put(&mut m, 0x20_000 + PROGRAM_VERSION, 110, 2);
        assert_eq!(
            import(&mem(&m), 0x10_000, NATIVE_MODULE),
            None,
            "not a program"
        );
    }

    #[test]
    fn only_an_idle_thread_its_instance_owns_is_used() {
        let mut m = HashMap::new();
        let (inst, thread, prog) = (0x40_000, 0x50_000, 0x10_000);
        program(&mut m, prog, 0x1111, &[]);
        put(&mut m, inst + INST_THREAD, thread as u64, 8);
        put(&mut m, inst + INST_PROGRAM, prog as u64, 8);
        put(&mut m, thread + THREAD_OWNER, inst as u64, 8);
        put(&mut m, thread + THREAD_DEPTH, 0, 4);
        put(&mut m, thread + THREAD_STATE, 2, 1);
        assert_eq!(thread_of(&mem(&m), inst), Some((inst, thread, prog)));
        put(&mut m, thread + THREAD_STATE, u64::from(RUNNING), 1);
        assert_eq!(thread_of(&mem(&m), inst), None, "running");
        put(&mut m, thread + THREAD_STATE, 2, 1);
        put(&mut m, thread + THREAD_DEPTH, 1, 4);
        assert_eq!(thread_of(&mem(&m), inst), None, "inside a call");
        put(&mut m, thread + THREAD_DEPTH, 0, 4);
        put(&mut m, thread + THREAD_OWNER, 0x1234, 8);
        assert_eq!(thread_of(&mem(&m), inst), None, "another owner");
    }

    #[test]
    fn own_instances_skip_empty_kinds() {
        let mut m = HashMap::new();
        for k in 0..BLOCK_KINDS {
            put(
                &mut m,
                0x1000 + BLOCK_INSTANCES + 8 * k,
                if k == 2 { 0x40_000 } else { 0 },
                8,
            );
        }
        assert_eq!(own_instances(&mem(&m), 0x1000), vec![0x40_000]);
    }

    extern "C" fn add6(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> u64 {
        a + 2 * b + 3 * c + 4 * d + 5 * e + 6 * f
    }

    #[test]
    fn the_shim_passes_six_arguments() {
        // SAFETY: a plain function taking six integers.
        let r = unsafe { call(add6 as *const () as usize, &[1, 2, 3, 4, 5, 6]) };
        assert_eq!(r, Ok(1 + 4 + 9 + 16 + 25 + 36));
    }
}
