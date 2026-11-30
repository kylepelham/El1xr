//! (El1xr) `VICTORY_TRAINER_VMCALL=1` (default off; its steps need `VICTORY_TRAINER_RAW=1`):
//! runs trainer work on a script thread, right after the game's own outermost script call on
//! that thread returns, the way the game's scripts create peds. Natives called from the
//! game-input hook instead can hang the game thread until the watchdog ends the run
//! (`GET_ENTITY_MODEL`, `_GET_PARTNER_PED`, part 26d), and the create natives that return a
//! `Task<T>` fault there without a task type of a calling program (part 26c).
//!
//! [`install`] puts a jump at the start of the title's script call (`+0x3de1f10`) to a thunk of
//! ours near the image: it calls the original and then [`after_call`] with the script thread.
//! There, when a job waits and the call was the outermost (call depth `+0x60` back at 0):
//! - `%offset`: a script function of the game's module `native` (`0x48391b87`, imported by the
//!   thread's root program `+0x20`; `+0x18247` creates a ped and passes its own task type) is
//!   called on that thread under script heap 2 (`+0x644b10` / `+0x644920`: the task's pooled type
//!   has no region in heap 0), the thread marked running (`+0x10` = 1); the task it returns is
//!   pinned with a strong handle (`+0x381a110`, released by `+0x205d410`; the native registers it
//!   only weakly and the runtime would free it on the next tick). A task already done with no
//!   entity was refused (no owning script on that thread): it is retried on later calls;
//! - `^hash`: a native, with that script thread as the running one.
//!
//! [`poll`] (game-input hook) reads the task: status `+0x12` (5 = done) and the entity at
//! `+0x28` (16 bytes, the two slots natives take). Every address is pinned for 1.0.2.1 and its
//! bytes checked before the hook goes in. Ideas from modpapi/scripthook-vi docs/TRAINER.md
//! section 5; none of its code.

use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use super::scriptctx::{self, ALWAYS, CONTEXT_AT, KILLED, THREAD_STATE as INST_STATE, VT_MAY_ACT};
use super::vehicle::{Read, live_read};

pub const VAR: &str = "VICTORY_TRAINER_VMCALL";

pub const SCRIPT_CALL: usize = 0x3de_1f10;
/// The script call's prologue: `push r15; push r14; push r12; push rsi` (moved to the
/// trampoline), then `push rdi; push rbp; push rbx; sub rsp, 0x30`.
pub const SCRIPT_CALL_HEAD: [u8; 14] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x30,
];
pub const MOVED: usize = 7;
pub const HEAP_ENTER: usize = 0x64_4b10;
pub const HEAP_LEAVE: usize = 0x64_4920;
pub const PIN: usize = 0x381_a110;
pub const UNPIN: usize = 0x205_d410;
/// The first bytes of the functions called, as pinned.
pub const PROLOGUES: [(usize, [u8; 8]); 4] = [
    (HEAP_ENTER, [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54]),
    (HEAP_LEAVE, [0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57]),
    (PIN, [0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57]),
    (UNPIN, [0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57]),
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

/// `%ffffff01`: the vehicle create, through a wrapper made from the ped wrapper with two
/// operands changed: its task type (`Task<Vehicle>`, `0xafa` in module `native`) and the native
/// it calls (`_CREATE_VEHICLE_FROM_SETUP_ASYNC`, handler `+0x4a80260`, 14 cells). The VM runs
/// code at a 32-bit offset after the program's code, so the copy goes in the zero tail of the
/// writable view that holds the module ([`wrapper_spot`]).
pub const VEHICLE: u32 = 0xffff_ff01;
pub const VEHICLE_TASK_TYPE: u32 = 0xafa;
pub const VEHICLE_NATIVE: u32 = 0x4a8_0260;
/// `%ffffff02`: the game's own wrapper of `VI_GIVE_ITEM_TO_PED_ASYNC` (handler `+0x4a87f20`):
/// found in module `native` by its native call ([`super::wrapper`]), then called with
/// [`GIVE_CELLS`] cells. A give is never retried: a task done at once may be a give that took.
pub const GIVE: u32 = 0xffff_ff02;
pub const GIVE_NATIVE: u32 = 0x4a8_7f20;
pub const GIVE_CELLS: usize = 9;
/// How much of module `native`'s code the scan reads, in chunks.
pub const SCAN_MAX: usize = 16 << 20;
pub const SCAN_CHUNK: usize = 1 << 16;
pub const PAGE: usize = 0x1000;
pub const PROGRAM_DATA: usize = 0xf0;
/// The wrapper's two operands (byte offsets of their instructions) and what they hold in the
/// ped wrapper: its task type and `_0x84FAC91ED5FE7B56` (`+0x4bc8cf0`).
pub const TYPE_OPERAND: usize = 19;
pub const NATIVE_OPERAND: usize = 25;
pub const PED_TASK_TYPE: u32 = 0x517;
pub const PED_NATIVE: u32 = 0x4bc_8cf0;
/// The operand key of the first block and the per-byte multiplier (`+0x6178ee0`, `+0x615957c`).
pub const KEY_A: [u8; 8] = [0x85, 0x94, 0xa7, 0xb6, 0xc1, 0xd0, 0xe3, 0xf2];
pub const MUL: u8 = 0x6d;
/// The zero bytes the tail must have after the program's last byte, and where in it the copy
/// goes (from the view's end).
pub const TAIL_ZEROS: usize = 0x1000;
pub const WRAPPER_AT_END: usize = 0x80;

pub fn decode_operand(code: &[u8], at: usize) -> u32 {
    (0..4).fold(0, |v, i| {
        v | u32::from((code[at + 2 + i] ^ KEY_A[i]).wrapping_mul(MUL)) << (8 * i)
    })
}

fn inverse(m: u8) -> u8 {
    (1..=255u8)
        .step_by(2)
        .find(|&x| x.wrapping_mul(m) == 1)
        .unwrap_or(1)
}

pub fn encode_operand(code: &mut [u8], at: usize, value: u32) {
    let inv = inverse(MUL);
    for i in 0..4 {
        code[at + 2 + i] = ((value >> (8 * i)) as u8).wrapping_mul(inv) ^ KEY_A[i];
    }
}

/// The vehicle wrapper from the ped wrapper's bytes, when they are as pinned.
pub fn vehicle_wrapper(ped: &[u8]) -> Option<[u8; 35]> {
    let mut w: [u8; 35] = ped.try_into().ok()?;
    if w != PED_WRAPPER_CODE
        || decode_operand(&w, TYPE_OPERAND) != PED_TASK_TYPE
        || decode_operand(&w, NATIVE_OPERAND) != PED_NATIVE
    {
        return None;
    }
    encode_operand(&mut w, TYPE_OPERAND, VEHICLE_TASK_TYPE);
    encode_operand(&mut w, NATIVE_OPERAND, VEHICLE_NATIVE);
    Some(w)
}

/// Where the vehicle wrapper goes: the last bytes of the view `(start, len)` holding `code`,
/// when the view is writable, ends at least [`TAIL_ZEROS`] zero bytes after `last_used`, and is
/// after `code` within a 32-bit offset. `tail`: the view's last [`TAIL_ZEROS`] bytes.
pub fn wrapper_spot(
    code: usize,
    last_used: usize,
    view: (usize, usize),
    writable: bool,
    tail: &[u8],
) -> Option<usize> {
    let end = view.0.checked_add(view.1)?;
    let at = end.checked_sub(WRAPPER_AT_END)?;
    (writable
        && at > code
        && end.checked_sub(TAIL_ZEROS)? >= last_used
        && tail.len() == TAIL_ZEROS
        && tail.iter().all(|&b| b == 0)
        && at - code <= u32::MAX as usize)
        .then_some(at)
}

pub const THREAD_OWNER: usize = 0x08;
pub const THREAD_STATE: usize = 0x10;
pub const THREAD_ROOT: usize = 0x20;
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
/// Refused creations tried again on later calls, and calls on unusable threads before a job
/// gives up.
pub const TRIES: u32 = 30;
pub const SKIPS: u32 = 20_000;

fn le(read: Read, at: usize, n: usize) -> Option<u64> {
    let b = read(at, n)?;
    (b.len() == n).then(|| b.iter().rev().fold(0u64, |v, &x| v << 8 | u64::from(x)))
}

pub fn enabled() -> bool {
    std::env::var(VAR).is_ok_and(|v| v.trim() == "1")
}

/// Whether the script call and every function called start as pinned.
pub fn check(read: Read, base: usize) -> Result<(), String> {
    if read(base + SCRIPT_CALL, SCRIPT_CALL_HEAD.len()).as_deref() != Some(&SCRIPT_CALL_HEAD[..]) {
        return Err(format!("+{SCRIPT_CALL:#x} is not as pinned"));
    }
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

/// Whether `thread`'s instance may own what a native makes: alive, and its may-act check the
/// title's default (`+0x4f61e80` asks it).
pub fn may_own(read: Read, base: usize, thread: usize) -> bool {
    let Some(inst) = le(read, thread + THREAD_OWNER, 8).map(|i| i as usize) else {
        return false;
    };
    inst != 0
        && le(read, inst + INST_STATE, 1).is_some_and(|s| s as u8 != KILLED)
        && le(read, inst, 8)
            .and_then(|vt| le(read, vt as usize + VT_MAY_ACT, 8))
            .is_some_and(|f| f as usize == base + ALWAYS)
}

/// Whether `thread`'s instance may own what a create native makes: [`may_own`], and it has a
/// script handler (`+0x378`, what `+0xa54d90` returns). The camera create calls the handler's
/// vtable without a null check: on a script without one it faults at `+0xd3b915` holding the
/// camera pool's lock, and the title dies on another thread about 30 s later (gpud 27, 28, 30).
pub fn may_create(read: Read, base: usize, thread: usize) -> bool {
    may_own(read, base, thread)
        && le(read, thread + THREAD_OWNER, 8)
            .and_then(|i| le(read, i as usize + scriptctx::THREAD_HANDLER, 8))
            .is_some_and(|h| h != 0)
}

/// The trampoline (the moved prologue, then a jump back) and the hook, as placed at `at`.
pub fn thunks(at: usize, target: usize, after: usize) -> Option<(Vec<u8>, usize)> {
    let mut t = SCRIPT_CALL_HEAD[..MOVED].to_vec();
    let back = i32::try_from((target + MOVED) as i64 - (at + MOVED + 5) as i64).ok()?;
    t.push(0xe9);
    t.extend(back.to_le_bytes());
    t.resize(32, 0xcc);
    let hook = at + t.len();
    let tramp = i32::try_from(at as i64 - (hook + 0x22) as i64).ok()?;
    let mut h = vec![
        0x53, // push rbx
        0x57, // push rdi
        0x48, 0x83, 0xec, 0x38, // sub rsp, 0x38
        0x48, 0x89, 0xcb, // mov rbx, rcx
        0x48, 0x8b, 0x44, 0x24, 0x70, // mov rax, [rsp+0x70]  (fifth argument)
        0x48, 0x89, 0x44, 0x24, 0x20, // mov [rsp+0x20], rax
        0x48, 0x8b, 0x44, 0x24, 0x78, // mov rax, [rsp+0x78]  (sixth)
        0x48, 0x89, 0x44, 0x24, 0x28, // mov [rsp+0x28], rax
        0xe8, // call trampoline
    ];
    debug_assert_eq!(h.len(), 0x1e);
    h.extend(tramp.to_le_bytes());
    h.extend([
        0x48, 0x89, 0xc7, // mov rdi, rax
        0x48, 0x89, 0xd9, // mov rcx, rbx
        0x48, 0xb8, // mov rax, imm64
    ]);
    h.extend((after as u64).to_le_bytes());
    h.extend([
        0xff, 0xd0, // call rax
        0x48, 0x89, 0xf8, // mov rax, rdi
        0x48, 0x83, 0xc4, 0x38, // add rsp, 0x38
        0x5f, // pop rdi
        0x5b, // pop rbx
        0xc3, // ret
    ]);
    t.extend(h);
    Some((t, hook))
}

/// The 7 bytes put at the script call: a jump to `hook`, then two `nop`s.
pub fn jump(from: usize, hook: usize) -> Option<[u8; MOVED]> {
    let rel = i32::try_from(hook as i64 - (from + 5) as i64).ok()?;
    let r = rel.to_le_bytes();
    Some([0xe9, r[0], r[1], r[2], r[3], 0x90, 0x90])
}

static BASE: AtomicUsize = AtomicUsize::new(0);
static TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
/// Set while a job or an unpin waits: the hook does nothing else.
static WANTED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static INSIDE: Cell<bool> = const { Cell::new(false) };
}

/// Hooks the script call. Logs why not when it cannot.
///
/// # Safety
/// `base..base + size` is the mapped title image and no title thread runs yet.
#[cfg(windows)]
pub unsafe fn install(base: usize, size: usize) -> Result<(), String> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    check(&live_read, base)?;
    let region =
        super::census::near_alloc(base, base + size, 0x1_0000).ok_or("no memory near the image")?;
    let target = base + SCRIPT_CALL;
    let (code, hook) =
        thunks(region, target, after_call as *const () as usize).ok_or("thunk out of reach")?;
    let jmp = jump(target, hook).ok_or("hook out of reach")?;
    // SAFETY: the region is ours; the script call's first bytes were checked above, made
    // writable for the patch and restored, before any title thread runs.
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), region as *mut u8, code.len());
        let mut old = 0u32;
        if VirtualProtect(target as *const _, MOVED, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err("the script call is not writable".into());
        }
        std::ptr::copy_nonoverlapping(jmp.as_ptr(), target as *mut u8, MOVED);
        VirtualProtect(target as *const _, MOVED, old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), std::ptr::null(), 0);
    }
    BASE.store(base, Relaxed);
    TRAMPOLINE.store(region, Relaxed);
    Ok(())
}

#[cfg(not(windows))]
pub unsafe fn install(_: usize, _: usize) -> Result<(), String> {
    Err("needs Windows".into())
}

pub fn installed() -> bool {
    TRAMPOLINE.load(Relaxed) != 0
}

/// Work for the hook.
#[derive(Clone, Debug, PartialEq)]
pub enum Job {
    Script {
        offset: u32,
        args: Vec<u64>,
    },
    Native {
        hash: u64,
        entry: usize,
        args: Vec<u64>,
    },
    /// (camera pin) Natives run one after another on one script thread: (hash, entry, args),
    /// an argument [`FIRST`] taking the handle the first call returned (none when negative).
    /// Stops at the first that is not called; the results go to [`take_batch`].
    Batch(Vec<(u64, usize, Vec<u64>)>),
}

/// A [`Job::Batch`] argument: the first slot the batch's first call returned.
pub const FIRST: u64 = 0x7e57_f125_7000_0001;

static BATCH: Mutex<Option<Vec<Result<[u64; 4], String>>>> = Mutex::new(None);

/// Whether a job is queued and not yet run or dropped.
pub fn pending() -> bool {
    PENDING.try_lock().map_or(true, |p| p.is_some())
}

/// The last [`Job::Batch`]'s results, once.
pub fn take_batch() -> Option<Vec<Result<[u64; 4], String>>> {
    lock(&BATCH).take()
}

struct Pending {
    job: Job,
    tries: u32,
    skips: u32,
}

/// A pinned task the game-input hook watches.
struct Watch {
    task: usize,
    holder: Box<[u32; 4]>,
    since: Instant,
    last: Option<(u8, [u64; 2])>,
    release: bool,
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);
static WATCHED: Mutex<Option<Watch>> = Mutex::new(None);
static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());
static RETURNED: Mutex<Option<[u64; 2]>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn say(line: String) {
    lock(&LINES).push(line);
}

/// Queues `job` for the next outermost script call; refused while one waits or a task is
/// watched.
pub fn queue(job: Job) -> Result<(), String> {
    if !installed() {
        return Err(format!("the script call is not hooked (needs {VAR}=1)"));
    }
    let mut p = lock(&PENDING);
    if p.is_some() || lock(&WATCHED).is_some() {
        return Err("a job or a task is still in hand".into());
    }
    *p = Some(Pending {
        job,
        tries: 0,
        skips: 0,
    });
    WANTED.store(true, Relaxed);
    Ok(())
}

/// What the hook did since the last look, and the two slots a native call returned.
pub fn take() -> (Vec<String>, Option<[u64; 2]>) {
    (std::mem::take(&mut *lock(&LINES)), lock(&RETURNED).take())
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

/// Calls the function at `f` with up to six arguments under the fault guard.
///
/// # Safety
/// `f` is a function of the mapped title taking these arguments, on a title thread.
pub(super) unsafe fn call(f: usize, args: &[u64]) -> Result<u64, String> {
    let mut p = Packet {
        f,
        a: [0; 6],
        ret: 0,
    };
    p.a[..args.len()].copy_from_slice(args);
    let shim = victory_mm_call6 as *const () as usize;
    // SAFETY: the caller's contract; the shim reads the packet and calls `f`.
    unsafe { super::guard::call(shim, (&raw mut p).cast()) }
        .map_err(|e| e.describe(BASE.load(Relaxed)))?;
    Ok(p.ret)
}

/// Runs `f` with `thread` as this title thread's running script thread.
///
/// # Safety
/// On a title thread.
unsafe fn as_script<R>(base: usize, thread: usize, f: impl FnOnce() -> R) -> Result<R, String> {
    // SAFETY: the caller's contract.
    let block = unsafe { scriptctx::thread_block(base) }?;
    let at = (block + CONTEXT_AT) as *mut usize;
    // SAFETY: the block is this thread's own; the value is put back before returning.
    let old = unsafe { at.read() };
    unsafe { at.write(thread) };
    let r = f();
    unsafe { at.write(old) };
    Ok(r)
}

/// Called by the hook after every script call, with its script thread.
extern "C" fn after_call(thread: usize) {
    if !WANTED.load(Relaxed) || INSIDE.get() {
        return;
    }
    let read: Read = &live_read;
    if le(read, thread + THREAD_DEPTH, 4) != Some(0) {
        return;
    }
    INSIDE.set(true);
    let base = BASE.load(Relaxed);
    if let Ok(mut w) = WATCHED.try_lock()
        && w.as_ref().is_some_and(|w| w.release)
        && let Some(mut done) = w.take()
    {
        let hp = done.holder.as_mut_ptr() as u64;
        // SAFETY: the hook runs on a title thread; the holder was filled by the pin.
        let r = unsafe { as_script(base, thread, || call(base + UNPIN, &[hp])) };
        say(format!(
            "vm task {:#x} unpinned: {:?}",
            done.task,
            r.and_then(|r| r).map(|_| ())
        ));
    }
    if let Ok(mut p) = PENDING.try_lock()
        && let Some(job) = p.as_mut()
    {
        // SAFETY: the hook runs on a title thread, after the thread's outermost script call.
        match unsafe { run(base, thread, job) } {
            Step::Wait => {
                job.skips += 1;
                if job.skips > SKIPS {
                    say(format!(
                        "vm job dropped: no usable script thread in {SKIPS} calls"
                    ));
                    *p = None;
                }
            }
            Step::Again => {}
            Step::Done => *p = None,
        }
    }
    let busy = lock(&WATCHED).as_ref().is_some_and(|w| w.release);
    WANTED.store(
        busy || PENDING.try_lock().map_or(true, |p| p.is_some()),
        Relaxed,
    );
    INSIDE.set(false);
}

enum Step {
    /// This thread cannot take the job.
    Wait,
    /// Refused: try again on a later call.
    Again,
    Done,
}

/// # Safety
/// On a title thread, after `thread`'s outermost script call returned.
unsafe fn run(base: usize, thread: usize, p: &mut Pending) -> Step {
    // SAFETY: the caller's contract.
    unsafe { run_with(&live_read, base, thread, p) }
}

/// [`run`] with the title's memory read through `read`.
///
/// # Safety
/// As [`run`].
unsafe fn run_with(read: Read, base: usize, thread: usize, p: &mut Pending) -> Step {
    match &p.job {
        Job::Native { hash, entry, args } => {
            // SAFETY: the caller's contract; the entry is a handler the scan found.
            let r = unsafe { as_script(base, thread, || super::natives::invoke(*entry, args)) };
            let line = match r {
                Ok(Ok(r)) => {
                    if r[0] | r[1] != 0 {
                        *lock(&RETURNED) = Some([r[0], r[1]]);
                    }
                    format!(
                        "call {hash:#018x} args {args:x?} on script thread {thread:#x}: returned {:#x} {:#x} {:#x} {:#x}",
                        r[0], r[1], r[2], r[3]
                    )
                }
                Ok(Err(f)) => {
                    super::add_faulted(*hash);
                    format!(
                        "call {hash:#018x} on script thread {thread:#x}: faulted ({}); not called again",
                        f.describe(base)
                    )
                }
                Err(e) => format!("call {hash:#018x}: not called ({e})"),
            };
            say(line);
            Step::Done
        }
        Job::Batch(calls) => {
            if !may_create(read, base, thread) {
                return Step::Wait;
            }
            let mut out = Vec::new();
            let mut first = None;
            for (hash, entry, args) in calls {
                if args.contains(&FIRST) && first.is_none_or(|f: u64| (f as u32 as i32) < 0) {
                    out.push(Err(format!("{hash:#018x} not called: the first call gave no handle")));
                    break;
                }
                let args: Vec<u64> = args.iter().map(|&a| if a == FIRST { first.unwrap_or(0) } else { a }).collect();
                // SAFETY: the caller's contract; the entry is a handler the scan found.
                match unsafe { as_script(base, thread, || super::natives::invoke(*entry, &args)) } {
                    Ok(Ok(r)) => {
                        first.get_or_insert(r[0]);
                        out.push(Ok(r));
                    }
                    Ok(Err(f)) => {
                        super::add_faulted(*hash);
                        out.push(Err(format!("{hash:#018x} faulted ({})", f.describe(base))));
                        break;
                    }
                    Err(e) => {
                        out.push(Err(format!("{hash:#018x} not called ({e})")));
                        break;
                    }
                }
            }
            *lock(&BATCH) = Some(out);
            Step::Done
        }
        Job::Script { offset, args } => {
            if !may_own(read, base, thread) {
                return Step::Wait;
            }
            let Some(root) = le(read, thread + THREAD_ROOT, 8).map(|r| r as usize) else {
                return Step::Wait;
            };
            let Some(module) = import(read, root, NATIVE_MODULE) else {
                return Step::Wait;
            };
            let once = *offset == GIVE;
            let mut module = module;
            let mut give_at = 0;
            if once {
                match give_wrapper(read, root, args.len()) {
                    Ok((m, o)) => (module, give_at) = (m, o),
                    Err(e) => {
                        say(format!("vm call: give wrapper not used: {e}"));
                        return Step::Done;
                    }
                }
            }
            let code = le(read, module + PROGRAM_CODE, 8).unwrap_or(0) as usize;
            let offset = &if once {
                give_at
            } else if *offset == VEHICLE {
                // SAFETY: the caller's contract.
                match unsafe { place_vehicle_wrapper(read, module, code) } {
                    Ok(o) => o,
                    Err(e) => {
                        say(format!("vm call: vehicle wrapper not placed: {e}"));
                        return Step::Done;
                    }
                }
            } else {
                *offset
            };
            if *offset == PED_WRAPPER
                && read(code + *offset as usize, PED_WRAPPER_CODE.len()).as_deref()
                    != Some(&PED_WRAPPER_CODE[..])
            {
                say(format!(
                    "vm call: not called: the ped wrapper is not as pinned"
                ));
                return Step::Done;
            }
            let who = format!(
                "thread {thread:#x} (program {:#010x}) module {module:#x}",
                program_name(read, root).unwrap_or(0)
            );
            let mut saved = [0u32; 16];
            let fref: [u64; 2] = [u64::from(*offset), module as u64];
            let mut ret = [0u64; 2];
            let tramp = TRAMPOLINE.load(Relaxed);
            let state = (thread + THREAD_STATE) as *mut u8;
            // SAFETY: the caller's contract; the functions were checked when the hook went in,
            // the call depth is 0, and the heap is left on every path once entered.
            let r = unsafe {
                call(
                    base + HEAP_ENTER,
                    &[saved.as_mut_ptr() as u64, u64::from(TASK_HEAP)],
                )
                .and_then(|_| {
                    let old = state.read();
                    state.write(RUNNING);
                    let r = call(
                        tramp,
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
                say(format!("vm call {offset:#x} on {who}: faulted ({e})"));
                return Step::Done;
            }
            let task = ret[0] as usize;
            if task == 0 {
                say(format!("vm call {offset:#x} on {who}: no task came back"));
                return Step::Done;
            }
            let status = le(read, task + TASK_STATUS, 1).map(|s| s as u8);
            let made = le(read, task + TASK_RESULT, 8).unwrap_or(0);
            if once && status == Some(DONE) {
                say(format!(
                    "vm call {offset:#x} on {who}: give task {task:#x} done at once, result {made:#x}"
                ));
                return Step::Done;
            }
            if status == Some(DONE) && made == 0 {
                p.tries += 1;
                if p.tries == 1 || p.tries % 10 == 0 {
                    say(format!(
                        "vm call {offset:#x} on {who}: refused at once (try {})",
                        p.tries
                    ));
                }
                return if p.tries >= TRIES {
                    Step::Done
                } else {
                    Step::Again
                };
            }
            let mut holder = Box::new([0u32; 4]);
            let hp = holder.as_mut_ptr() as u64;
            // SAFETY: as above; the holder lives in the watch until it is unpinned.
            let pin = unsafe { as_script(base, thread, || call(base + PIN, &[hp, task as u64])) };
            let pinned = matches!(pin, Ok(Ok(_))) && holder[0] & 0xf == 2;
            say(format!(
                "vm call {offset:#x} on {who}: task {task:#x} status {status:?}, pin {} (holder {:08x?})",
                match &pin {
                    Ok(Ok(_)) if pinned => "ok".to_string(),
                    Ok(Ok(_)) => "refused".to_string(),
                    Ok(Err(e)) | Err(e) => format!("faulted ({e})"),
                },
                *holder
            ));
            // An unpinned task is only weakly held and freed on a later tick: never read again.
            if pinned {
                *lock(&WATCHED) = Some(Watch {
                    task,
                    holder,
                    since: Instant::now(),
                    last: None,
                    release: false,
                });
            } else {
                say(format!("vm task {task:#x} not pinned: not watched"));
            }
            Step::Done
        }
    }
}

static VEHICLE_AT: AtomicUsize = AtomicUsize::new(0);
/// The give wrapper found: its program's name hash and its offset (0: not yet scanned).
static GIVE_AT: Mutex<Option<(u32, u32)>> = Mutex::new(None);

/// A program's code as far as it reads: up to [`SCAN_MAX`], its data, or the first unreadable chunk.
fn module_code(read: Read, module: usize) -> Vec<u8> {
    let code = le(read, module + PROGRAM_CODE, 8).unwrap_or(0) as usize;
    if code == 0 {
        return Vec::new();
    }
    let data = le(read, module + PROGRAM_DATA, 8).unwrap_or(0) as usize;
    let end = if data > code && data - code <= SCAN_MAX {
        data
    } else {
        code + SCAN_MAX
    };
    let mut out = Vec::new();
    let mut at = code;
    while at < end {
        let n = SCAN_CHUNK.min(end - at);
        match read(at, n) {
            Some(b) => out.extend_from_slice(&b),
            // The last part of a region: read what is left of it page by page.
            None => {
                let mut p = at;
                while p < at + n {
                    match read(p, PAGE) {
                        Some(b) => out.extend_from_slice(&b),
                        None => return out,
                    }
                    p += PAGE;
                }
            }
        }
        at += n;
    }
    out
}

/// The root and every program it imports (each once).
fn programs(read: Read, root: usize) -> Vec<usize> {
    let mut out = vec![root];
    let n = le(read, root + IMPORT_COUNT, 4).unwrap_or(0) as usize;
    let t = le(read, root + IMPORTS, 8).unwrap_or(0) as usize;
    if n == 0 || n > MAX_IMPORTS {
        return out;
    }
    if let Some(raw) = read(t, n * IMPORT) {
        for e in raw.chunks_exact(IMPORT).skip(1) {
            let p = u64::from_le_bytes(e[..8].try_into().unwrap_or_default()) as usize;
            if p != 0 && !out.contains(&p) && program_name(read, p).is_some() {
                out.push(p);
            }
        }
    }
    out
}

/// The give wrapper, scanned once over the root and its imports: its program and offset, for a
/// call with `cells` cells. Every native-call site of the give is logged.
fn give_wrapper(read: Read, root: usize, cells: usize) -> Result<(usize, u32), String> {
    let progs = programs(read, root);
    if let Some((name, off)) = *lock(&GIVE_AT) {
        let m = progs
            .iter()
            .find(|&&p| program_name(read, p) == Some(name))
            .ok_or_else(|| format!("program {name:#010x} is not imported by this thread"))?;
        return Ok((*m, off));
    }
    let mut found = Vec::new();
    let mut total = 0usize;
    for &m in &progs {
        let bytes = module_code(read, m);
        total += bytes.len();
        let name = program_name(read, m).unwrap_or(0);
        let sites = super::wrapper::sites(&bytes, GIVE_NATIVE);
        for &at in sites.iter().take(4) {
            let from = at.saturating_sub(48);
            let to = (at + 16).min(bytes.len());
            say(format!(
                "vm call: give native called in program {name:#010x} at {at:#x}: {:02x?}",
                &bytes[from..to]
            ));
        }
        for f in super::wrapper::find(&bytes, GIVE_NATIVE) {
            found.push((m, name, f));
        }
    }
    say(format!(
        "vm call: give wrapper scan of {} programs, {total:#x} code bytes: {:x?}",
        progs.len(),
        found.iter().map(|(_, n, f)| (*n, *f)).collect::<Vec<_>>()
    ));
    let list: Vec<super::wrapper::Found> = found.iter().map(|f| f.2).collect();
    let f = super::wrapper::pick(&list, cells)?;
    let (m, name, _) = found.iter().find(|x| x.2 == f).ok_or("lost the pick")?;
    *lock(&GIVE_AT) = Some((*name, f.start));
    Ok((*m, f.start))
}

/// Puts the vehicle wrapper after `module`'s code (once) and returns its offset from `code`.
///
/// # Safety
/// `module` is a linked program and `code` its code.
#[cfg(windows)]
unsafe fn place_vehicle_wrapper(read: Read, module: usize, code: usize) -> Result<u32, String> {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE, PAGE_READWRITE, VirtualQuery,
    };
    let ped = read(code + PED_WRAPPER as usize, PED_WRAPPER_CODE.len())
        .ok_or("ped wrapper unreadable")?;
    let w = vehicle_wrapper(&ped).ok_or("the ped wrapper is not as pinned")?;
    let done = VEHICLE_AT.load(Relaxed);
    if done != 0 && read(done, w.len()).as_deref() == Some(&w[..]) {
        return u32::try_from(done - code).map_err(|_| "out of reach".into());
    }
    let n = le(read, module + IMPORT_COUNT, 4).unwrap_or(0) as usize;
    let imports = le(read, module + IMPORTS, 8).unwrap_or(0) as usize;
    let last_used = [
        code,
        imports + n * IMPORT,
        le(read, module + 0xf0, 8).unwrap_or(0) as usize,
    ]
    .into_iter()
    .max()
    .unwrap_or(code);
    // SAFETY: VirtualQuery only fills `info`.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let got = unsafe {
        VirtualQuery(
            last_used as *const _,
            &mut info,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    if got == 0 || info.State != MEM_COMMIT {
        return Err(format!("no committed view at {last_used:#x}"));
    }
    let view = (info.BaseAddress as usize, info.RegionSize);
    let writable = info.Protect & (PAGE_READWRITE | PAGE_EXECUTE_READWRITE) != 0;
    let end = view.0 + view.1;
    let tail = read(end - TAIL_ZEROS, TAIL_ZEROS).unwrap_or_default();
    let at = wrapper_spot(code, last_used, view, writable, &tail).ok_or_else(|| {
        format!(
            "no room: view {:#x}+{:#x} protect {:#x}, code {code:#x}, last used {last_used:#x}, tail zero {}",
            view.0,
            view.1,
            info.Protect,
            tail.iter().all(|&b| b == 0)
        )
    })?;
    // SAFETY: the zero tail of a committed writable view, checked above.
    unsafe { std::ptr::copy_nonoverlapping(w.as_ptr(), at as *mut u8, w.len()) };
    VEHICLE_AT.store(at, Relaxed);
    say(format!(
        "vm call: vehicle wrapper placed at {at:#x} (code {code:#x} + {:#x})",
        at - code
    ));
    u32::try_from(at - code).map_err(|_| "out of reach".into())
}

#[cfg(not(windows))]
unsafe fn place_vehicle_wrapper(_: Read, _: usize, _: usize) -> Result<u32, String> {
    Err("needs Windows".into())
}

/// The watched task's progress (game-input hook): a line when it changed, and the entity once
/// it is made. When the task is done, unreadable or older than [`WATCH`], the hook unpins it.
pub fn poll() -> (Option<String>, Option<[u64; 2]>) {
    let read: Read = &live_read;
    let mut g = lock(&WATCHED);
    let Some(w) = g.as_mut().filter(|w| !w.release) else {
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
        if w.holder[0] == 0 {
            *g = None;
        } else {
            w.release = true;
            WANTED.store(true, Relaxed);
        }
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
        {
            let r = mem(&m);
            assert_eq!(import(&r, 0x10_000, NATIVE_MODULE), Some(0x20_000));
            assert_eq!(
                import(&r, 0x20_000, NATIVE_MODULE),
                Some(0x20_000),
                "itself"
            );
            assert_eq!(import(&r, 0x30_000, NATIVE_MODULE), None);
        }
        put(&mut m, 0x20_000 + PROGRAM_VERSION, 110, 2);
        assert_eq!(
            import(&mem(&m), 0x10_000, NATIVE_MODULE),
            None,
            "not a program"
        );
    }

    #[test]
    fn only_a_live_instance_with_the_default_check_may_own() {
        let mut m = HashMap::new();
        let (base, thread, inst, vt) = (0x1_0000_0000, 0x50_000, 0x40_000, 0x60_000);
        put(&mut m, thread + THREAD_OWNER, inst as u64, 8);
        put(&mut m, inst, vt as u64, 8);
        put(&mut m, inst + INST_STATE, 2, 1);
        put(&mut m, vt + VT_MAY_ACT, (base + ALWAYS) as u64, 8);
        assert!(may_own(&mem(&m), base, thread));
        put(&mut m, inst + INST_STATE, u64::from(KILLED), 1);
        assert!(!may_own(&mem(&m), base, thread), "killed");
        put(&mut m, inst + INST_STATE, 2, 1);
        put(&mut m, vt + VT_MAY_ACT, 0x1234, 8);
        assert!(!may_own(&mem(&m), base, thread), "its own check");
    }

    #[test]
    fn only_a_script_with_a_handler_may_create() {
        let mut m = HashMap::new();
        let (base, thread, inst, vt) = (0x1_0000_0000, 0x50_000, 0x40_000, 0x60_000);
        put(&mut m, thread + THREAD_OWNER, inst as u64, 8);
        put(&mut m, inst, vt as u64, 8);
        put(&mut m, inst + INST_STATE, 2, 1);
        put(&mut m, vt + VT_MAY_ACT, (base + ALWAYS) as u64, 8);
        put(&mut m, inst + scriptctx::THREAD_HANDLER, 0, 8);
        assert!(may_own(&mem(&m), base, thread));
        assert!(!may_create(&mem(&m), base, thread), "no handler: the create would fault");
        put(&mut m, inst + scriptctx::THREAD_HANDLER, 0x7000_0000, 8);
        assert!(may_create(&mem(&m), base, thread));
        put(&mut m, inst + INST_STATE, u64::from(KILLED), 1);
        assert!(!may_create(&mem(&m), base, thread), "killed");
    }

    #[test]
    fn a_batch_waits_for_a_script_with_a_handler_and_calls_nothing_before() {
        let mut m = HashMap::new();
        let (base, thread, inst, vt) = (0x1_0000_0000, 0x50_000, 0x40_000, 0x60_000);
        put(&mut m, thread + THREAD_OWNER, inst as u64, 8);
        put(&mut m, inst, vt as u64, 8);
        put(&mut m, inst + INST_STATE, 2, 1);
        put(&mut m, vt + VT_MAY_ACT, (base + ALWAYS) as u64, 8);
        put(&mut m, inst + scriptctx::THREAD_HANDLER, 0, 8);
        // An entry that would fault if called: the batch must not reach it.
        let mut p = Pending { job: Job::Batch(vec![(0x1234, 1, vec![])]), tries: 0, skips: 0 };
        // SAFETY: the job is refused before any call or thread block read.
        let step = unsafe { run_with(&mem(&m), base, thread, &mut p) };
        assert!(matches!(step, Step::Wait));
        assert_eq!(take_batch(), None);
    }

    #[test]
    fn the_hook_and_trampoline_are_laid_out_as_the_jumps_expect() {
        let (at, target, after) = (
            0x1_4000_0000usize,
            0x1_3000_0000usize,
            0x7ff6_0000_1000usize,
        );
        let (code, hook) = thunks(at, target, after).unwrap();
        assert_eq!(&code[..MOVED], &SCRIPT_CALL_HEAD[..MOVED]);
        assert_eq!(code[MOVED], 0xe9);
        let back = i32::from_le_bytes(code[MOVED + 1..MOVED + 5].try_into().unwrap());
        assert_eq!(
            (at + MOVED + 5) as i64 + i64::from(back),
            (target + MOVED) as i64
        );
        assert_eq!(hook, at + 32);
        let h = &code[32..];
        assert_eq!(h[0x1d], 0xe8);
        let rel = i32::from_le_bytes(h[0x1e..0x22].try_into().unwrap());
        assert_eq!(
            (hook + 0x22) as i64 + i64::from(rel),
            at as i64,
            "calls the trampoline"
        );
        assert_eq!(
            u64::from_le_bytes(h[0x2a..0x32].try_into().unwrap()),
            after as u64
        );
        assert_eq!(*h.last().unwrap(), 0xc3);
        let j = jump(target, hook).unwrap();
        let rel = i32::from_le_bytes(j[1..5].try_into().unwrap());
        assert_eq!((target + 5) as i64 + i64::from(rel), hook as i64);
        assert!(thunks(at, at + (1 << 33), after).is_none(), "out of reach");
    }

    #[test]
    fn the_vehicle_wrapper_changes_only_the_two_operands() {
        assert_eq!(
            decode_operand(&PED_WRAPPER_CODE, TYPE_OPERAND),
            PED_TASK_TYPE
        );
        assert_eq!(
            decode_operand(&PED_WRAPPER_CODE, NATIVE_OPERAND),
            PED_NATIVE
        );
        let v = vehicle_wrapper(&PED_WRAPPER_CODE).unwrap();
        assert_eq!(decode_operand(&v, TYPE_OPERAND), VEHICLE_TASK_TYPE);
        assert_eq!(decode_operand(&v, NATIVE_OPERAND), VEHICLE_NATIVE);
        let changed: Vec<usize> = (0..35).filter(|&i| v[i] != PED_WRAPPER_CODE[i]).collect();
        assert!(
            changed
                .iter()
                .all(|&i| (21..25).contains(&i) || (27..31).contains(&i)),
            "{changed:?}"
        );
        let mut other = PED_WRAPPER_CODE;
        other[0] ^= 1;
        assert_eq!(vehicle_wrapper(&other), None);
    }

    #[test]
    fn the_wrapper_goes_only_in_a_zero_tail_within_reach() {
        let zeros = vec![0u8; TAIL_ZEROS];
        let view = (0x10_0000, 0x10_0000);
        let end = view.0 + view.1;
        assert_eq!(
            wrapper_spot(0x10_1000, 0x18_0000, view, true, &zeros),
            Some(end - WRAPPER_AT_END)
        );
        assert_eq!(
            wrapper_spot(0x10_1000, 0x18_0000, view, false, &zeros),
            None,
            "read-only"
        );
        assert_eq!(
            wrapper_spot(0x10_1000, end - 0x800, view, true, &zeros),
            None,
            "too close to the program"
        );
        let mut dirty = zeros.clone();
        dirty[5] = 1;
        assert_eq!(
            wrapper_spot(0x10_1000, 0x18_0000, view, true, &dirty),
            None,
            "not zero"
        );
        assert_eq!(
            wrapper_spot(0x30_0000, 0x18_0000, view, true, &zeros),
            None,
            "code after the view"
        );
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

    #[test]
    fn the_hook_runs_the_original_and_then_ours() {
        // A stand-in for the script call: the same prologue shape, six arguments, a result.
        static SEEN: AtomicUsize = AtomicUsize::new(0);
        extern "C" fn after(thread: usize) {
            SEEN.store(thread, Relaxed);
        }
        let region = super::super::census::near_alloc(
            add6 as *const () as usize,
            add6 as *const () as usize,
            0x1_0000,
        )
        .unwrap();
        let fake = region + 0x800;
        let body: Vec<u8> = [
            &SCRIPT_CALL_HEAD[..],
            &[
                0x48, 0x8b, 0x84, 0x24, 0x90, 0x00, 0x00, 0x00, // mov rax, [rsp+0x90] (fifth)
                0x48, 0x03, 0x84, 0x24, 0x98, 0x00, 0x00, 0x00, // add rax, [rsp+0x98] (sixth)
                0x48, 0x01, 0xc8, // add rax, rcx
                0x4c, 0x01, 0xc8, // add rax, r9
                0x48, 0x83, 0xc4, 0x30, // add rsp, 0x30
                0x5b, 0x5d, 0x5f, 0x5e, 0x41, 0x5c, 0x41, 0x5e, 0x41, 0x5f, // pops
                0xc3,
            ],
        ]
        .concat();
        let (code, hook) = thunks(region, fake, after as *const () as usize).unwrap();
        // SAFETY: our own executable region.
        unsafe {
            std::ptr::copy_nonoverlapping(code.as_ptr(), region as *mut u8, code.len());
            std::ptr::copy_nonoverlapping(body.as_ptr(), fake as *mut u8, body.len());
            let j = jump(fake, hook).unwrap();
            std::ptr::copy_nonoverlapping(j.as_ptr(), fake as *mut u8, MOVED);
        }
        let f: extern "C" fn(u64, u64, u64, u64, u64, u64) -> u64 =
            // SAFETY: the patched stand-in takes six integers.
            unsafe { std::mem::transmute(fake) };
        assert_eq!(f(1000, 0, 0, 4, 50, 600), 1654);
        assert_eq!(SEEN.load(Relaxed), 1000);
    }
}
