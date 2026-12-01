//! The console's DirectStorage (`XCRDAPI.dll`): a factory that opens files
//! and creates request queues and status arrays the title polls. Its
//! interfaces have grown since 2020 (new interface ids, new slots); the
//! slots here are the ones the title calls, read from its call
//! sites. Slots nobody has needed yet log their offset.
//!
//! Submitted requests of every queue run on one pool of workers, as the
//! console's hardware runs them: in parallel, started in queue order,
//! queues served by weighted round robin over their priorities (about 10x
//! per level, counted in bytes), with at most the staging buffer's worth of
//! compressed source in flight. Each request reads its source (a file or
//! memory), inflates zlib data and/or unpacks BCPack data, and writes the
//! destination (an address, or physical pages). Completion is what stays
//! in order: a status entry is written once every request enqueued before
//! it on its queue has finished, with the first failure (in queue order)
//! since the previous status entry, or success.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ffi::{CStr, c_char, c_void};
use std::os::windows::fs::FileExt;
use std::os::windows::io::FromRawHandle;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};

use victory_formats::bcpack::{self, Tables};

use super::xasync::{E_INVALIDARG, E_NOTIMPL, E_PENDING};
use super::xgameruntime::{Guid, HRESULT, Methods, Object, S_OK, add_ref, missing, put};
use crate::{HleModule, hle_export};

mod auto_submit;
mod file_hold;
mod hold_barrier;
mod poll_wait;
mod scratch;
mod timing;
use timing::{Phase, mark};

/// The factory interface the title asks for.
const FACTORY: Guid = Guid::new(
    0x6295_9d11,
    0xd45f,
    0x4884,
    [0xa0, 0xa3, 0xf7, 0x86, 0x2e, 0xa2, 0x43, 0xae],
);
const E_NOINTERFACE: HRESULT = 0x8000_4002_u32 as i32;
const E_OUTOFMEMORY: HRESULT = 0x8007_000E_u32 as i32;
/// `HRESULT_FROM_WIN32(ERROR_HANDLE_EOF)`: the source ends early.
const END_OF_FILE: HRESULT = 0x8007_0026_u32 as i32;
/// `HRESULT_FROM_WIN32(ERROR_INVALID_DATA)`: a bad compressed stream.
const INVALID_DATA: HRESULT = 0x8007_000D_u32 as i32;

type Out = *mut *mut c_void;

static FACTORY_OBJECT: Object = Object::new("dstorage factory", &FACTORY_VTABLE);

pub extern "system" fn DStorageGetFactory(iid: *const Guid, out: Out) -> HRESULT {
    // SAFETY: the title passes a GUID (null tolerated).
    match unsafe { iid.as_ref() } {
        Some(&iid) if iid == FACTORY => {
            put(out, std::ptr::from_ref(&FACTORY_OBJECT).cast_mut().cast())
        }
        iid => {
            tracing::warn!(iid = ?iid.map(Guid::to_string), "DStorageGetFactory: unknown interface");
            E_NOINTERFACE
        }
    }
}

/// One of our objects with state: the runtime's object header (method
/// table first), a reference count, then `T`.
#[repr(C)]
struct Instance<T> {
    base: Object,
    refs: AtomicU32,
    state: T,
}

impl<T> Instance<T> {
    fn create(base: Object, state: T) -> *mut c_void {
        victory_core::quickresume::table_handed_out(base.vtable());
        Box::into_raw(Box::new(Instance {
            base,
            refs: AtomicU32::new(1),
            state,
        }))
        .cast()
    }
}

extern "system" fn add_ref_instance<T>(this: *const Instance<T>) -> u32 {
    // SAFETY: an instance we created and the title still holds.
    unsafe { &*this }.refs.fetch_add(1, Ordering::Relaxed) + 1
}

extern "system" fn release<T>(this: *mut Instance<T>) -> u32 {
    // SAFETY: as above.
    let left = unsafe { &*this }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        // SAFETY: the last reference; created by `Instance::create`.
        drop(unsafe { Box::from_raw(this) });
    }
    left
}

fn iid_text(iid: *const Guid) -> String {
    // SAFETY: the title passes a GUID (null tolerated).
    unsafe { iid.as_ref() }.map_or_else(|| "null".into(), Guid::to_string)
}

/// `HRESULT_FROM_WIN32` of a host error.
fn from_win32(error: &std::io::Error) -> HRESULT {
    error
        .raw_os_error()
        .map_or(E_INVALIDARG, |e| (0x8007_0000 | (e as u32 & 0xffff)) as i32)
}

// The factory.

type Factory = *const Object;

/// Opens `path` for reading; the file object owns the handle.
extern "system" fn open_file(_: Factory, path: *const u16, iid: *const Guid, out: Out) -> HRESULT {
    const GENERIC_READ: u32 = 0x8000_0000;
    const FILE_SHARE_READ: u32 = 1;
    const OPEN_EXISTING: u32 = 3;
    if path.is_null() {
        return E_INVALIDARG;
    }
    // Goes through `files`, so paths on our virtual drives work too.
    let handle = super::files::CreateFileW(
        path,
        GENERIC_READ,
        FILE_SHARE_READ,
        std::ptr::null(),
        OPEN_EXISTING,
        0,
        std::ptr::null_mut(),
    );
    // SAFETY: the title passes a NUL-terminated path.
    let name = unsafe {
        let len = (0..).take_while(|&i| *path.add(i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(path, len))
    };
    if handle as isize == -1 {
        let error = std::io::Error::last_os_error();
        tracing::warn!(path = name, %error, "dstorage: opening a file failed");
        return from_win32(&error);
    }
    let kept = name.clone();
    tracing::info!(path = name, iid = iid_text(iid), "dstorage: file opened");
    // SAFETY: a handle we just opened and nobody else owns.
    let file = unsafe { std::fs::File::from_raw_handle(handle) };
    let file = Instance::create(Object::new("dstorage file", &FILE_VTABLE), File { file, more: Mutex::new(Vec::new()) });
    // Only the walls trace reads the list, so it isn't kept without it.
    if walls_trace() > 0 {
        WALLS_FILES.lock().unwrap_or_else(|e| e.into_inner()).push((file as usize, kept));
    }
    put(out, file)
}

/// `(capacity, name, iid, out)`.
extern "system" fn create_status_array(
    _: Factory,
    capacity: u32,
    name: *const c_char,
    iid: *const Guid,
    out: Out,
) -> HRESULT {
    tracing::info!(
        capacity,
        name = text(name),
        iid = iid_text(iid),
        "dstorage: status array"
    );
    let entries = (0..capacity).map(|_| AtomicI32::new(S_OK)).collect();
    let array = Instance::create(
        Object::new("dstorage status array", &STATUS_VTABLE),
        StatusArray { entries },
    );
    put(out, array)
}

/// The queue's description: as in 2020 (source type, capacity, priority,
/// name), plus DSTORAGE_QUEUE_DESC1's options, which the title sets to 1
/// ([`AUTO_SUBMIT_DISABLED`]).
#[repr(C)]
struct QueueDesc {
    source_type: u64,
    capacity: u16,
    priority: i8,
    name: *const c_char,
    options: u64,
}

/// Queue option: the queue never submits itself; its reads start at the
/// title's Submit (darkworldhm, fxceless #575).
const AUTO_SUBMIT_DISABLED: u64 = 1;

extern "system" fn create_queue(
    _: Factory,
    desc: *const QueueDesc,
    iid: *const Guid,
    out: Out,
) -> HRESULT {
    // SAFETY: the title passes its description (null tolerated).
    let Some(desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    let name = text(desc.name);
    tracing::info!(
        source = desc.source_type,
        capacity = desc.capacity,
        priority = desc.priority,
        name,
        options = desc.options,
        iid = iid_text(iid),
        "dstorage: queue"
    );
    let Some(scheduler) = scheduler() else {
        return E_OUTOFMEMORY;
    };
    let mut lanes = scheduler.lock();
    let id = lanes.next_id;
    lanes.next_id += 1;
    let lane = Lane::new(desc.priority, desc.capacity);
    lanes.lanes.insert(id, lane);
    drop(lanes);
    put(
        out,
        Instance::create(
            Object::new("dstorage queue", &QUEUE_VTABLE),
            Queue {
                id,
                submits_itself: auto_submit::submits_itself(desc.options),
            },
        ),
    )
}

/// The title asks for 32 MiB and stops if this fails.
extern "system" fn set_staging_buffer_size(_: Factory, size: u32) -> HRESULT {
    let limit = staging_limit(u64::from(size));
    tracing::info!(size, limit, "dstorage: staging buffer size (and the limit here, VICTORY_DSTORAGE_STAGING_MB)");
    if let Some(scheduler) = scheduler() {
        scheduler.lock().staging = limit;
    }
    S_OK
}

/// The compressed source in flight here for a staging buffer of `title`
/// bytes: at least `VICTORY_DSTORAGE_STAGING_MB` MiB (unset or 0: the
/// title's, as the console; at most 2048). The console's decompression
/// unit is done with its staging quickly; here a worker of ours inflates
/// and unpacks each request and holds its staging much longer, so with the
/// title's 32 MiB few requests run at once while textures wait (CCS03: one
/// of 24 workers busy on average in a cutscene's first seconds). The
/// staging is only compressed source in this process's memory.
fn staging_limit(title: u64) -> u64 {
    static MB: OnceLock<u64> = OnceLock::new();
    let mb = *MB.get_or_init(|| {
        std::env::var("VICTORY_DSTORAGE_STAGING_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0)
    });
    staging_at_least(title, mb)
}

/// (hitchfree, MiniVI #249) `VICTORY_DSTORAGE_BCPACK_CAP=N` (0, the default: no cap): at most
/// N BCPack reads decode at once. A BCPack decode is CPU work of tens of milliseconds; with all
/// workers on them, small plain reads (geometry, interiors) wait behind them and the decodes
/// take cores the frame wants. The workers left over take the other reads.
fn bcpack_cap() -> usize {
    let cap = bcpack_cap_of(std::env::var("VICTORY_DSTORAGE_BCPACK_CAP").ok().as_deref());
    if cap != usize::MAX {
        tracing::info!(cap, "dstorage: BCPack decodes capped (VICTORY_DSTORAGE_BCPACK_CAP)");
    }
    cap
}

fn bcpack_cap_of(value: Option<&str>) -> usize {
    match value.and_then(|v| v.trim().parse::<usize>().ok()) {
        Some(n) if n > 0 => n,
        _ => usize::MAX,
    }
}

/// [`staging_limit`] for `mb` MiB, kept to 2048.
fn staging_at_least(title: u64, mb: u64) -> u64 {
    title.max(mb.min(2048) << 20)
}

fn text(name: *const c_char) -> String {
    if name.is_null() {
        return String::new();
    }
    // SAFETY: a NUL-terminated name from the title.
    unsafe { CStr::from_ptr(name) }
        .to_string_lossy()
        .into_owned()
}

static FACTORY_VTABLE: Methods<16> = Methods([
    missing::<0> as *const (),
    add_ref as *const (),
    add_ref as *const (),
    missing::<3> as *const (),            // 0x18 (2020: queue creation)
    open_file as *const (),               // 0x20
    create_status_array as *const (),     // 0x28
    missing::<6> as *const (),            // 0x30 (2020: CPU affinity)
    missing::<7> as *const (),            // 0x38 (2020: debug flags)
    set_staging_buffer_size as *const (), // 0x40
    missing::<9> as *const (),
    create_queue as *const (), // 0x50
    missing::<11> as *const (),
    missing::<12> as *const (),
    missing::<13> as *const (),
    missing::<14> as *const (),
    missing::<15> as *const (),
]);

// Files.

struct File {
    file: std::fs::File,
    /// (Neptune) More handles of the same file, each with a file object of its own
    /// ([`reopened`]), for the workers to read through at the same time.
    more: Mutex<Vec<std::fs::File>>,
}

/// (Neptune) Whether each worker reads a file through a handle of its own
/// (`VICTORY_DSTORAGE_OWN_HANDLES=0`: all through the one the file was opened with, as
/// before).
///
/// Windows runs the reads of one file object one after the other when it was not opened for
/// overlapped reads: in a load eight or nine workers stood in line behind one read at a
/// time, 7,750 reads a second at 130 microseconds each, on NVMe drives that serve many at
/// once.
fn own_handles() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_DSTORAGE_OWN_HANDLES").is_none_or(|v| v != "0"))
}

/// Another handle of `file`, with a file object of its own.
fn reopened(file: &std::fs::File) -> Option<std::fs::File> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::ReOpenFile;
    const GENERIC_READ: u32 = 0x8000_0000;
    const FILE_SHARE_READ: u32 = 1;
    // SAFETY: a live handle of ours; the new one is owned by the `File` made of it.
    let handle = unsafe { ReOpenFile(file.as_raw_handle(), GENERIC_READ, FILE_SHARE_READ, 0) };
    if handle as isize == -1 || handle.is_null() {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                error = %std::io::Error::last_os_error(),
                "dstorage: a file could not be opened once more; its reads go one after the other"
            );
        }
        return None;
    }
    // SAFETY: a handle just opened that nobody else owns.
    Some(unsafe { std::fs::File::from_raw_handle(handle) })
}

static FILE_VTABLE: Methods<8> = Methods([
    missing::<0> as *const (),
    add_ref_instance::<File> as *const (),
    release::<File> as *const (),
    missing::<3> as *const (),
    missing::<4> as *const (),
    missing::<5> as *const (),
    missing::<6> as *const (),
    missing::<7> as *const (),
]);

// Status arrays.

struct StatusArray {
    entries: Box<[AtomicI32]>,
}

type Array = *mut Instance<StatusArray>;

/// The result of the requests before entry `index`: pending, the first
/// failure, or success.
extern "system" fn status_result(this: Array, index: u32) -> HRESULT {
    // SAFETY: an array we created and the title still holds.
    let entries = &unsafe { &*this }.state.entries;
    entries
        .get(index as usize)
        .map_or(E_INVALIDARG, |e| e.load(Ordering::Acquire))
}

/// The title polls this (entry 0, a `Sleep(1)` loop) and never
/// reads the result itself.
///
/// `VICTORY_DSTORAGE_POLL_WAIT`: a poll in that loop waits for the entry
/// ([`poll_wait`]).
extern "system" fn is_complete(this: Array, index: u32) -> bool {
    if poll_wait::mode().is_none() {
        return status_result(this, index) != E_PENDING;
    }
    // SAFETY: an array we created and the title still holds.
    let entries = &unsafe { &*this }.state.entries;
    let Some(entry) = entries.get(index as usize) else {
        return true;
    };
    poll_wait::poll(this as usize, index, entry, |e| e.load(Ordering::Acquire) == E_PENDING)
}

static STATUS_VTABLE: Methods<5> = Methods([
    missing::<0> as *const (),
    add_ref_instance::<StatusArray> as *const (),
    release::<StatusArray> as *const (),
    is_complete as *const (),   // 0x18
    status_result as *const (), // 0x20
]);

// Queues.

/// A queue object: its lane in the scheduler.
struct Queue {
    id: u64,
    /// Whether the queue submits itself once half full: always, unless
    /// `VICTORY_DSTORAGE_AUTO_SUBMIT=title` and the title asked for
    /// [`AUTO_SUBMIT_DISABLED`] ([`auto_submit`]).
    submits_itself: bool,
}

impl Drop for Queue {
    fn drop(&mut self) {
        close_lane(self.id);
    }
}

type QueueRef = *const Instance<Queue>;

/// Every queue's requests, run by a pool of workers.
struct Scheduler {
    lanes: Mutex<Lanes>,
    /// Requests to start, or staging space freed.
    work: Condvar,
    /// A request finished (for full queues and `close`).
    finished: Condvar,
}

/// Priority weights per class (low, normal, high and real-time), as the
/// console's: about 10x per level, counted against request sizes.
const COST: [u64; 3] = [100, 10, 1];
/// The console's default staging buffer.
const STAGING: u64 = 32 << 20;

struct Lanes {
    lanes: HashMap<u64, Lane>,
    next_id: u64,
    /// Submission order over all queues.
    next_seq: u64,
    /// Bytes of staging held by running requests, and the limit.
    staged: u64,
    staging: u64,
    /// A start waited for staging space (or the BCPack cap) since the last finish.
    starved: bool,
    /// BCPack reads running, the most that may (`VICTORY_DSTORAGE_BCPACK_CAP`; `usize::MAX`:
    /// no cap), and starts that passed a BCPack read over for the cap since the debug line.
    bcpack_running: usize,
    bcpack_cap: usize,
    bcpack_waits: u64,
    /// Weighted round robin: each class's virtual time (bytes × cost), and
    /// the time of the last start; within a class, the lane clock of the
    /// last start.
    clock: [u64; 3],
    now: u64,
    lane_now: [u64; 3],
    /// Since the last debug summary: requests, bytes written, time spent
    /// running them.
    done: (u64, u64, std::time::Duration),
    refused: u64,
    /// BCPack bytes written and time spent on them.
    bcpack: (u64, std::time::Duration),
    since: Option<std::time::Instant>,
}

/// A queue's requests in the scheduler.
struct Lane {
    class: usize,
    capacity: usize,
    /// Bytes started, for round robin among the lanes of a class.
    clock: u64,
    /// Enqueued, not yet submitted.
    unsubmitted: Vec<Command>,
    /// Left out when the queue submitted itself, until the title's Submit:
    /// reads into physical pages and the status entries behind them.
    held: Vec<Command>,
    /// Submitted, by sequence number: reads not started, status entries
    /// not written, reads running, and failures not yet reported.
    reads: VecDeque<(u64, Request, file_hold::FileHold)>,
    statuses: VecDeque<(u64, Status)>,
    running: BTreeSet<u64>,
    failures: BTreeMap<u64, HRESULT>,
    closed: bool,
}

// SAFETY: requests point into title memory and our own objects, which stay
// valid until the title has seen them complete; status arrays count their
// references atomically.
unsafe impl Send for Lane {}

/// A read a worker runs.
struct Job {
    lane: u64,
    seq: u64,
    request: Request,
    staging: u64,
    /// The read's reference on its file (`VICTORY_DSTORAGE_FILE_REF=1`).
    file: file_hold::FileHold,
}

// SAFETY: as for `Lane`.
unsafe impl Send for Job {}

/// The scheduler, with its workers started on first use; `None` if not
/// even one worker could start.
fn scheduler() -> Option<&'static Scheduler> {
    static SCHEDULER: OnceLock<Option<Scheduler>> = OnceLock::new();
    static STARTED: std::sync::Once = std::sync::Once::new();
    let scheduler = SCHEDULER
        .get_or_init(|| {
            Some(Scheduler {
                lanes: Mutex::new(Lanes {
                    lanes: HashMap::new(),
                    next_id: 0,
                    next_seq: 0,
                    staged: 0,
                    staging: staging_limit(STAGING),
                    starved: false,
                    bcpack_running: 0,
                    bcpack_cap: bcpack_cap(),
                    bcpack_waits: 0,
                    clock: [0; 3],
                    now: 0,
                    lane_now: [0; 3],
                    done: Default::default(),
                    refused: 0,
                    bcpack: Default::default(),
                    since: None,
                }),
                work: Condvar::new(),
                finished: Condvar::new(),
            })
        })
        .as_ref()?;
    STARTED.call_once(|| {
        let workers = victory_gpu::priority::dstorage_workers();
        let started = (0..workers)
            .filter(|i| {
                std::thread::Builder::new()
                    .name(format!("dstorage {i}"))
                    .spawn(|| {
                        if victory_gpu::ccd_place_active() {
                            victory_gpu::keep_off_the_frames_cores("dstorage");
                        } else {
                            victory_gpu::topology::pin_background("dstorage");
                        }
                        victory_gpu::priority::dstorage_worker();
                        work(scheduler);
                    })
                    .is_ok()
            })
            .count();
        tracing::info!(
            workers = started,
            priority = ?victory_gpu::priority::dstorage_priority(),
            "dstorage: workers (VICTORY_DSTORAGE_WORKERS, VICTORY_DSTORAGE_PRIORITY)"
        );
    });
    Some(scheduler)
}

impl Scheduler {
    fn lock(&self) -> MutexGuard<'_, Lanes> {
        self.lanes.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The walls trace (`VICTORY_WALLS_TRACE`): 0 or unset: off; 1: a line for
/// every read request that fails, with its file; 2: for every request (the
/// list of a launch's reads, by file and offset, is what a launch with the
/// first room's walls and one without are compared by).
fn walls_trace() -> u8 {
    static ON: OnceLock<u8> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("VICTORY_WALLS_TRACE").ok().and_then(|v| v.trim().parse::<u8>().ok()).unwrap_or(0)
    })
}

/// The files opened, by the address of our file object, with their paths
/// (for the walls trace: a request names its file by that address).
static WALLS_FILES: Mutex<Vec<(usize, String)>> = Mutex::new(Vec::new());

/// The walls trace's line for a request that is done.
fn walls_request(request: &Request, result: &Result<(), HRESULT>, started: std::time::Instant) {
    let level = walls_trace();
    if level == 0 || (level == 1 && result.is_ok()) {
        return;
    }
    let file = if request.options & MEMORY_SOURCE != 0 {
        "memory".to_string()
    } else {
        let files = WALLS_FILES.lock().unwrap_or_else(|e| e.into_inner());
        let source = request.source as usize;
        // From the back: an address used again names the file opened last.
        files.iter().rev().find(|f| f.0 == source).map_or_else(|| "?".to_string(), |f| f.1.clone())
    };
    let hr = match result {
        Ok(()) => 0,
        Err(hr) => *hr as u32,
    };
    tracing::info!(
        file,
        offset = request.offset,
        source_size = request.source_size,
        destination_size = request.destination_size,
        to_pages = request.options & PAGE_DESTINATION != 0,
        options = format_args!("{:#x}", request.options),
        ms = started.elapsed().as_millis() as u64,
        ok = result.is_ok(),
        hr = format_args!("{hr:#010x}"),
        "walls trace: a read request is done"
    );
}

/// (bootfast) `VICTORY_DSTORAGE_LINE_S=<1..5>` (live): the `dstorage: last` line sums up
/// this many seconds instead of 5, so gpud's streaming settle after a teleport sees the
/// reads stop within a second or two rather than a 5 s window later.
fn line_secs() -> u64 {
    static SECS: victory_core::settings::Live =
        victory_core::settings::Live::new("VICTORY_DSTORAGE_LINE_S", line_secs_of);
    SECS.get()
}

fn line_secs_of(value: Option<&str>) -> u64 {
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|s| (1..=5).contains(s))
        .unwrap_or(5)
}

/// A worker: runs the next read of the most deserving queue.
fn work(scheduler: &'static Scheduler) {
    let mut lanes = scheduler.lock();
    loop {
        let Some(mut job) = lanes.start() else {
            lanes = scheduler.work.wait(lanes).unwrap_or_else(|e| e.into_inner());
            continue;
        };
        drop(lanes);
        victory_gpu::priority::dstorage_read();
        timing::begin(job.seq);
        let started = std::time::Instant::now();
        let result = execute(&job.request);
        walls_request(&job.request, &result, started);
        // (darkworldhm) The file is let go before the title can see the read done.
        drop(std::mem::take(&mut job.file));
        mark(Phase::Other);
        lanes = scheduler.lock();
        lanes.finish(&job, result);
        lanes.count(&job, started);
        if std::mem::take(&mut lanes.starved) {
            scheduler.work.notify_all();
        }
        scheduler.finished.notify_all();
        mark(Phase::Finish);
        timing::end(job.request.destination_size, job.request.options);
    }
}

impl Lanes {
    /// Counts a finished request; every 5 s (or [`line_secs`]) a line sums them up.
    fn count(&mut self, job: &Job, started: std::time::Instant) {
        let (requests, bytes, busy) = &mut self.done;
        *requests += 1;
        *bytes += u64::from(job.request.destination_size);
        *busy += started.elapsed();
        SLOWEST.fetch_max(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        if job.request.options & BCPACK != 0 {
            self.bcpack.0 += u64::from(job.request.destination_size);
            self.bcpack.1 += started.elapsed();
        }
        let since = *self.since.get_or_insert(started);
        let elapsed = since.elapsed();
        if elapsed.as_secs() >= line_secs() {
            let waiting: usize = self.lanes.values().map(|l| l.reads.len()).sum();
            let reading = READING.swap(0, Ordering::Relaxed) as f64 / 1e9;
            // (Neptune) Said at info: whether loading waits for the disk, for zlib, for
            // BCPack or for none of them is read from these lines.
            let inflating = INFLATING.swap(0, Ordering::Relaxed) as f64 / 1e9;
            let slowest = SLOWEST.swap(0, Ordering::Relaxed) as f64 / 1e6;
            tracing::info!(
                requests = *requests,
                mb_per_s = format_args!("{:.1}", *bytes as f64 / elapsed.as_secs_f64() / 1e6),
                busy_workers = format_args!("{:.2}", busy.as_secs_f64() / elapsed.as_secs_f64()),
                reading_workers = format_args!("{:.2}", reading / elapsed.as_secs_f64()),
                zlib_workers = format_args!("{:.2}", inflating / elapsed.as_secs_f64()),
                slowest_ms = format_args!("{:.0}", slowest),
                arrays_as_enqueued = STALE[0].swap(0, Ordering::Relaxed),
                arrays_filled_late = STALE[1].swap(0, Ordering::Relaxed),
                arrays_waited_ms = STALE[2].swap(0, Ordering::Relaxed) / 1000,
                arrays_trusted = TRUSTED.swap(0, Ordering::Relaxed),
                staging_waits = std::mem::take(&mut self.refused),
                bcpack_mb = self.bcpack.0 / 1_000_000,
                bcpack_cap_waits = std::mem::take(&mut self.bcpack_waits),
                bcpack_workers = format_args!("{:.2}", self.bcpack.1.as_secs_f64() / elapsed.as_secs_f64()),
                waiting,
                "dstorage: last {:.1} s",
                elapsed.as_secs_f64()
            );
            self.done = Default::default();
            self.bcpack = Default::default();
            self.since = None;
        }
    }

    /// Starts the next read of the class with the least virtual time, from
    /// its lane that has started the fewest bytes, if the staging buffer
    /// has room for it (or nothing else holds any). With the BCPack cap
    /// reached, lanes whose next read is BCPack are passed over.
    fn start(&mut self) -> Option<Job> {
        let capped = self.bcpack_running >= self.bcpack_cap;
        let ready = |l: &Lane| l.reads.front().is_some_and(|(_, r, _)| !capped || r.options & BCPACK == 0);
        let busy = || self.lanes.iter().filter(|(_, l)| ready(l));
        let Some((_, class)) = busy().map(|(_, l)| (self.clock[l.class], l.class)).min() else {
            if capped && self.lanes.values().any(|l| !l.reads.is_empty()) {
                self.starved = true;
                self.bcpack_waits += 1;
            }
            return None;
        };
        let (_, _, id) = busy()
            .filter(|(_, l)| l.class == class)
            .filter_map(|(&id, l)| Some((l.clock, l.reads.front()?.0, id)))
            .min()?;
        let lane = self.lanes.get_mut(&id)?;
        let &(seq, request, _) = lane.reads.front()?;
        let staging = staging_bytes(&request);
        if self.staged > 0 && self.staged + staging > self.staging {
            self.starved = true;
            self.refused += 1;
            return None;
        }
        let (_, _, file) = lane.reads.pop_front()?;
        lane.running.insert(seq);
        self.staged += staging;
        if request.options & BCPACK != 0 {
            self.bcpack_running += 1;
        }
        let size = u64::from(request.destination_size.max(request.source_size)).max(1);
        self.now = self.clock[class];
        self.clock[class] += size * COST[class];
        self.lane_now[class] = lane.clock;
        lane.clock += size;
        Some(Job {
            lane: id,
            seq,
            request,
            staging,
            file,
        })
    }

    fn finish(&mut self, job: &Job, result: Result<(), HRESULT>) {
        self.staged -= job.staging;
        if job.request.options & BCPACK != 0 {
            self.bcpack_running -= 1;
        }
        if let Some(lane) = self.lanes.get_mut(&job.lane) {
            lane.running.remove(&job.seq);
            if let Err(hr) = result {
                lane.failures.insert(job.seq, hr);
            }
            lane.flush();
        }
    }

    /// Moves a queue's enqueued commands to the workers (the title's
    /// Submit).
    fn submit(&mut self, id: u64) {
        self.submit_as(id, true);
    }

    /// As [`Lanes::submit`]; `explicit` false when a half-full queue submits
    /// itself, which leaves reads into physical pages for the title's
    /// Submit: their page lists point into the title's page table, which
    /// the title fills for the batch in its own submit path, right
    /// before Submit (`sub_1400e88f0`), so until then they name no page or a
    /// page that now holds something else. A status entry behind a held
    /// read waits with it.
    fn submit_as(&mut self, id: u64, explicit: bool) {
        let Some(class) = self.lanes.get(&id).map(|l| l.class) else {
            return;
        };
        // A class that had nothing waiting starts from now, not from the
        // credit it left behind.
        if !self
            .lanes
            .values()
            .any(|l| l.class == class && !l.reads.is_empty())
        {
            self.clock[class] = self.clock[class].max(self.now);
        }
        let Some(lane) = self.lanes.get_mut(&id) else {
            return;
        };
        if lane.reads.is_empty() {
            lane.clock = lane.clock.max(self.lane_now[class]);
        }
        let barrier_on = !explicit && hold_barrier::on();
        let mut has_held_status = !explicit && lane.held.iter().any(|c| matches!(c, Command::Status(_)));
        let mut commands = if explicit { std::mem::take(&mut lane.held) } else { Vec::new() };
        commands.append(&mut lane.unsubmitted);
        for command in commands {
            let hold = !explicit
                && match &command {
                    Command::Read(r, _) => hold_barrier::should_hold(
                        r.options & PAGE_DESTINATION != 0,
                        false,
                        !lane.held.is_empty(),
                        has_held_status,
                        barrier_on,
                    ),
                    Command::Status(_) => hold_barrier::should_hold(
                        false,
                        true,
                        !lane.held.is_empty(),
                        has_held_status,
                        barrier_on,
                    ),
                };
            if hold {
                if matches!(command, Command::Status(_)) {
                    has_held_status = true;
                }
                lane.held.push(command);
                continue;
            }
            let seq = self.next_seq;
            self.next_seq += 1;
            match command {
                Command::Read(request, file) => {
                    if timing::on() {
                        timing::submitted([seq]);
                    }
                    lane.reads.push_back((seq, request, file))
                }
                Command::Status(status) => lane.statuses.push_back((seq, status)),
            }
        }
        lane.flush();
    }
}

impl Lane {
    fn new(priority: i8, capacity: u16) -> Lane {
        Lane {
            class: priority.clamp(-1, 1).wrapping_add(1) as usize,
            capacity: usize::from(capacity),
            clock: 0,
            unsubmitted: Vec::new(),
            held: Vec::new(),
            reads: VecDeque::new(),
            statuses: VecDeque::new(),
            running: BTreeSet::new(),
            failures: BTreeMap::new(),
            closed: false,
        }
    }

    /// Requests and status entries held, submitted or not.
    fn entries(&self) -> usize {
        self.unsubmitted.len()
            + self.held.len()
            + self.reads.len()
            + self.statuses.len()
            + self.running.len()
    }

    /// Writes the status entries whose earlier reads have all finished.
    fn flush(&mut self) {
        while let Some(&(seq, _)) = self.statuses.front() {
            let waiting = self.reads.front().map(|r| r.0);
            if waiting.into_iter().chain(self.running.first().copied()).any(|s| s < seq) {
                return;
            }
            let Some((_, status)) = self.statuses.pop_front() else {
                return;
            };
            let later = self.failures.split_off(&seq);
            let first = std::mem::replace(&mut self.failures, later)
                .into_values()
                .next();
            status
                .entry()
                .store(first.unwrap_or(S_OK), Ordering::Release);
            poll_wait::written(status.array as usize, status.index);
        }
    }
}

/// Staging bytes a request holds while it runs: what it buffers between
/// the file and the destination. Raw reads go straight to their
/// destination, memory sources need none (as on the console).
fn staging_bytes(request: &Request) -> u64 {
    let buffered = request.options & (ZLIB | BCPACK | PAGE_DESTINATION) != 0;
    if buffered && request.options & MEMORY_SOURCE == 0 {
        u64::from(request.source_size)
    } else {
        0
    }
}

/// Ends a queue: what was not started is dropped, and this waits for the
/// reads already running (they write title memory).
fn close_lane(id: u64) {
    let Some(scheduler) = scheduler() else {
        return;
    };
    let mut lanes = scheduler.lock();
    let Some(lane) = lanes.lanes.get_mut(&id) else {
        return;
    };
    lane.closed = true;
    lane.unsubmitted.clear();
    lane.held.clear();
    lane.reads.clear();
    lane.statuses.clear(); // releases their arrays
    while lanes.lanes.get(&id).is_some_and(|l| !l.running.is_empty()) {
        lanes = scheduler
            .finished
            .wait(lanes)
            .unwrap_or_else(|e| e.into_inner());
    }
    lanes.lanes.remove(&id);
    scheduler.finished.notify_all();
}

/// A read request as the title builds it, 0x48 bytes.
#[repr(C)]
#[derive(Clone, Copy)]
struct Request {
    options: u64,
    /// An address, or with `PAGE_DESTINATION` an array of 64 KiB page
    /// numbers.
    destination: *mut c_void,
    /// With `PAGE_DESTINATION`, the low 16 bits are where in the first page
    /// the destination starts.
    page_offset: u64,
    destination_size: u32,
    /// Our file object, or with `MEMORY_SOURCE` an address.
    source: *const c_void,
    offset: u64,
    source_size: u32,
    /// Compressed size between two decompression stages; unused here.
    intermediate_size: u32,
    /// Matched by cancellation; the title leaves it 0.
    tag: u64,
    name: *const c_char,
}

// Request options.
/// Inflate zlib (RFC 1950) data.
const ZLIB: u64 = 1;
/// Bits 1-4: decode BCPack data of this BC format number (0: none).
const BCPACK: u64 = 0xf << 1;
const PAGE_DESTINATION: u64 = 1 << 21;
const MEMORY_SOURCE: u64 = 1 << 22;
// Bits 5-20 select a further transform, bit 23 a source in physical pages;
// The title's packages need neither, so requests with them fail.

const PAGE: usize = 64 * 1024;

enum Command {
    /// A read, with its reference on its file (`VICTORY_DSTORAGE_FILE_REF=1`).
    Read(Request, file_hold::FileHold),
    Status(Status),
}


/// A status entry to write, holding a reference on its array.
struct Status {
    array: Array,
    index: u32,
}

impl Drop for Status {
    fn drop(&mut self) {
        release(self.array);
    }
}

impl Status {
    fn entry(&self) -> &AtomicI32 {
        // SAFETY: we hold a reference; the index was checked when enqueued.
        &unsafe { &*self.array }.state.entries[self.index as usize]
    }
}

extern "system" fn enqueue_request(this: QueueRef, request: *const Request) {
    // SAFETY: the title passes its request (null tolerated).
    let Some(&request) = (unsafe { request.as_ref() }) else {
        return;
    };
    as_enqueued(&request);
    let file = file_hold::FileHold::new(&request);
    queue(this, Command::Read(request, file));
}

extern "system" fn enqueue_status(this: QueueRef, array: Array, index: u32) {
    // SAFETY: the title passes an array we created (null tolerated).
    let Some(entries) = (unsafe { array.as_ref() }).map(|a| &a.state.entries) else {
        return;
    };
    let Some(entry) = entries.get(index as usize) else {
        tracing::warn!(index, "dstorage: status entry out of range");
        return;
    };
    entry.store(E_PENDING, Ordering::Release);
    add_ref_instance(array);
    queue(this, Command::Status(Status { array, index }));
}

/// Adds a command to the queue; blocks while the queue is full, and
/// submits on its own once half of it is enqueued, as the console does.
fn queue(this: QueueRef, command: Command) {
    // SAFETY: a queue we created and the title still holds.
    let state = &unsafe { &*this }.state;
    let (id, submits_itself) = (state.id, state.submits_itself);
    let Some(scheduler) = scheduler() else {
        return;
    };
    let mut lanes = scheduler.lock();
    loop {
        let Some(lane) = lanes.lanes.get(&id).filter(|l| !l.closed) else {
            return; // closed: dropped (a status releases its array)
        };
        // One slot stays free, as the console's count of empty slots says.
        if lane.entries() + 1 < lane.capacity.max(2) {
            break;
        }
        // Full with reads held for a Submit the title cannot make while it
        // waits here: they go now, page lists as they are. (A queue that
        // does not submit itself, `VICTORY_DSTORAGE_AUTO_SUBMIT=title`: its
        // unsubmitted commands too, or nothing would ever free a slot.)
        if !lane.held.is_empty() || (!submits_itself && !lane.unsubmitted.is_empty()) {
            static WARNED: AtomicBool = AtomicBool::new(false);
            if !WARNED.swap(true, Ordering::Relaxed) {
                tracing::warn!("dstorage: a full queue's reads into physical pages start before the title's Submit");
            }
            lanes.submit(id);
            scheduler.work.notify_all();
        }
        lanes = scheduler
            .finished
            .wait(lanes)
            .unwrap_or_else(|e| e.into_inner());
    }
    let Some(lane) = lanes.lanes.get_mut(&id) else {
        return;
    };
    lane.unsubmitted.push(command);
    if !submits_itself {
        auto_submit::left_for_the_title();
    } else if lane.unsubmitted.len() >= (lane.capacity / 2).max(1) {
        let capacity = lane.capacity;
        let before = waiting_reads(&lanes);
        lanes.submit_as(id, false);
        wake(scheduler, waiting_reads(&lanes).saturating_sub(before));
        let held = lanes.lanes.get(&id).map_or(0, |l| l.held.len());
        let n = AUTO_SUBMITS.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            tracing::info!(
                n,
                capacity,
                held,
                "dstorage: a queue half full submitted itself; reads into physical pages wait for the title's Submit"
            );
        }
    }
}

extern "system" fn submit(this: QueueRef) {
    // SAFETY: as above.
    let id = unsafe { &*this }.state.id;
    let Some(scheduler) = scheduler() else {
        return;
    };
    let mut lanes = scheduler.lock();
    let pending = lanes.lanes.get(&id).map_or(0, |l| l.unsubmitted.len() + l.held.len());
    tracing::debug!(commands = pending, "dstorage: submit");
    let before = waiting_reads(&lanes);
    lanes.submit(id);
    wake(scheduler, waiting_reads(&lanes).saturating_sub(before));
}

/// Reads submitted and not started, over all queues.
fn waiting_reads(lanes: &Lanes) -> usize {
    lanes.lanes.values().map(|l| l.reads.len()).sum()
}

/// (bootfast) `VICTORY_DSTORAGE_WAKE_FEW=1`: after a Submit that gave the
/// workers `added` reads, wakes that many of them (one each), not all 32:
/// every Submit woke every idle worker, which all queued for the scheduler's
/// one lock and most of which found nothing to start (thousands of Submits
/// a second while loading). Off: all, as before.
fn wake(scheduler: &Scheduler, added: usize) {
    static FEW: OnceLock<bool> = OnceLock::new();
    if !*FEW.get_or_init(|| std::env::var_os("VICTORY_DSTORAGE_WAKE_FEW").is_some_and(|v| v == "1")) {
        scheduler.work.notify_all();
        return;
    }
    for _ in 0..wakes(added) {
        scheduler.work.notify_one();
    }
}

/// How many workers [`wake`] wakes for `added` reads: one each, at most as
/// many as there can be workers.
fn wakes(added: usize) -> usize {
    added.min(64)
}

/// Ends the queue whatever its reference count: what was not started never
/// completes, and this returns once the reads already running have
/// finished. The title calls this, not `Release`.
extern "system" fn close(this: QueueRef) {
    // SAFETY: as above.
    close_lane(unsafe { &*this }.state.id);
}

/// Reads, inflates and/or unpacks, and writes one request.
fn execute(request: &Request) -> Result<(), HRESULT> {
    let options = request.options;
    let fail = |hr: HRESULT, why: &str| {
        tracing::warn!(
            options = format_args!("{options:#x}"),
            offset = request.offset,
            source_size = request.source_size,
            destination_size = request.destination_size,
            intermediate_size = request.intermediate_size,
            tag = request.tag,
            name = text(request.name),
            hr = format_args!("{:#010x}", hr as u32),
            "dstorage: request failed: {why}"
        );
        hr
    };
    if options & !(ZLIB | BCPACK | PAGE_DESTINATION | MEMORY_SOURCE) != 0 {
        return Err(fail(E_NOTIMPL, "unsupported options"));
    }
    if request.source.is_null() || request.destination.is_null() {
        return Err(fail(E_INVALIDARG, "no source or destination"));
    }
    let bc = ((options & BCPACK) >> 1) as u8;
    let size = request.destination_size as usize;
    if options & (ZLIB | BCPACK) == 0 {
        if request.source_size > request.destination_size {
            return Err(fail(E_INVALIDARG, "source larger than destination"));
        }
        let size = request.source_size as usize;
        // A file read into a title address is the kernel's write, and the
        // kernel does not fault into the GPU side's guard: a block guarded
        // again between `kernel_will_write` and the read (the guard over all
        // the views of a page protects other views from other threads) made
        // the read fail with ERROR_INVALID_USER_BUFFER, and the title stops
        // at the failed request (runs amd-C and amd-C2, seconds after the
        // world's first frame). It is read beside and copied in: our copy
        // faults into the guard like the title's own writes.
        let bounce = options & (PAGE_DESTINATION | MEMORY_SOURCE) == 0;
        return into_destination(request, size, |out| {
            if !bounce {
                return read_into(request, out).map(|()| size);
            }
            let mut data = scratch::take(scratch::Slot::Bounce, size);
            mark(Phase::Other);
            let read = read_into(request, &mut data);
            if read.is_ok() {
                out.copy_from_slice(&data);
                mark(Phase::Copy);
            }
            scratch::give(scratch::Slot::Bounce, data);
            read.map(|()| size)
        })
        .map_err(|hr| fail(hr, "copying"));
    }
    let tables = if bc != 0 { Some(bcpack_tables()?) } else { None };
    let source = read_source(request).map_err(|hr| fail(hr, "reading the source"))?;
    // The console's order: zlib first, then BCPack.
    let (source, slot) = if bc != 0 && options & ZLIB != 0 {
        let mut packed = scratch::take(scratch::Slot::Packed, request.intermediate_size as usize);
        mark(Phase::Other);
        let inflated = inflate(&source, &mut packed);
        mark(Phase::Zlib);
        if let Cow::Owned(bytes) = source {
            // The compressed bytes aren't needed past here: not held while BCPack unpacks.
            scratch::give(scratch::Slot::Source, bytes);
        }
        let n = match inflated {
            Ok(n) => n,
            Err(hr) => {
                scratch::give(scratch::Slot::Packed, packed);
                return Err(fail(hr, "zlib"));
            }
        };
        packed.truncate(n);
        (Cow::Owned(packed), scratch::Slot::Packed)
    } else {
        (source, scratch::Slot::Source)
    };
    let done = into_destination(request, size, |out| match tables {
        Some(tables) => {
            let decoded = bcpack::decode(bc, &source, out, tables)
                .map(|()| out.len())
                .map_err(|e| fail(INVALID_DATA, &e.to_string()));
            mark(Phase::Bcpack);
            decoded
        }
        None => {
            let inflated = inflate(&source, out).map_err(|hr| fail(hr, "zlib"));
            mark(Phase::Zlib);
            inflated
        }
    });
    if let Cow::Owned(bytes) = source {
        scratch::give(slot, bytes);
    }
    done?;
    tracing::trace!(
        options = format_args!("{options:#x}"),
        offset = request.offset,
        size,
        "dstorage: request done"
    );
    Ok(())
}

/// Inflates a zlib stream into `out`, returning the bytes written. A stream
/// that ends short of `out` passes: the title's chunks fill it exactly, and
/// nothing says that is required.
fn inflate(source: &[u8], out: &mut [u8]) -> Result<usize, HRESULT> {
    let began = std::time::Instant::now();
    let result = inflate_stream(source, out);
    INFLATING.fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
    result
}

fn inflate_stream(source: &[u8], out: &mut [u8]) -> Result<usize, HRESULT> {
    thread_local! {
        static INFLATE: std::cell::RefCell<zlib_rs::Inflate> =
            std::cell::RefCell::new(zlib_rs::Inflate::new(true, 15));
    }
    INFLATE.with_borrow_mut(|state| {
        state.reset(true);
        // `Inflate::decompress` cannot distinguish a valid empty stream from
        // an insufficient buffer when `avail_out == 0`, so use a 1-byte scratch
        // destination and verify `written <= out_len` afterward.
        let out_len = out.len();
        let mut scratch = [0u8; 1];
        let dest = if out_len == 0 { &mut scratch[..] } else { out };
        let (mut in_pos, mut out_pos) = (0usize, 0usize);
        let status = loop {
            match state.decompress(
                &source[in_pos..],
                &mut dest[out_pos..],
                zlib_rs::InflateFlush::NoFlush,
            ) {
                Ok(zlib_rs::Status::StreamEnd) => break Ok(zlib_rs::Status::StreamEnd),
                Ok(zlib_rs::Status::Ok) => {
                    let next_in = state.total_in() as usize;
                    let next_out = state.total_out() as usize;
                    if next_in == in_pos && next_out == out_pos {
                        break Ok(zlib_rs::Status::BufError);
                    }
                    in_pos = next_in;
                    out_pos = next_out;
                }
                other => break other,
            }
        };
        let written = state.total_out() as usize;
        match status {
            Ok(zlib_rs::Status::StreamEnd) if written <= out_len => Ok(written),
            other => {
                tracing::debug!(?other, "dstorage: zlib stream");
                Err(INVALID_DATA)
            }
        }
    })
}

/// The BCPack format's constant tables, parsed once for the process. If
/// they do not parse every BCPack request fails: one warning, then debug.
fn bcpack_tables() -> Result<&'static Tables, HRESULT> {
    static TABLES: OnceLock<Result<Tables, String>> = OnceLock::new();
    static WARNED: AtomicBool = AtomicBool::new(false);
    match TABLES.get_or_init(load_bcpack_tables) {
        Ok(tables) => Ok(tables),
        Err(why) if !WARNED.swap(true, Ordering::Relaxed) => {
            tracing::warn!("dstorage: BCPack requests fail: {why} (more at debug)");
            Err(E_NOTIMPL)
        }
        Err(_) => {
            tracing::debug!("dstorage: BCPack request failed: no tables");
            Err(E_NOTIMPL)
        }
    }
}

/// The tables VIctory ships with; `VICTORY_BCPACK_BC7_FIX=1` reads their
/// BC7 dictionary with all 32 index slots in order.
#[cfg(not(test))]
fn load_bcpack_tables() -> Result<Tables, String> {
    let fix = bcpack::bc7_fix_from_env();
    if fix {
        tracing::info!("dstorage: BCPack BC7 dictionary read with all 32 index slots (VICTORY_BCPACK_BC7_FIX=1)");
    }
    Tables::builtin_with(fix).map_err(|e| format!("the built-in BCPack tables: {e}"))
}

/// Tests decode streams made against tables of their own, from this folder.
#[cfg(test)]
static BCPACK_DIR: OnceLock<std::path::PathBuf> = OnceLock::new();

#[cfg(test)]
fn use_bcpack_tables(dir: std::path::PathBuf) {
    let _ = BCPACK_DIR.set(dir);
}

#[cfg(test)]
fn load_bcpack_tables() -> Result<Tables, String> {
    let dir = BCPACK_DIR.get().ok_or("no folder set for the test tables")?;
    let bytes = std::fs::read(dir.join("tables.bin")).map_err(|e| e.to_string())?;
    Tables::parse_with(&bytes, bcpack::bc7_fix_from_env()).map_err(|e| e.to_string())
}

/// A compressed request's source: borrowed from memory, or read from the
/// file.
fn read_source(request: &Request) -> Result<Cow<'static, [u8]>, HRESULT> {
    let size = request.source_size as usize;
    if request.options & MEMORY_SOURCE != 0 {
        // SAFETY: the title's source holds `size` bytes until completion.
        let bytes = unsafe { std::slice::from_raw_parts(request.source.cast(), size) };
        return Ok(Cow::Borrowed(bytes));
    }
    let mut bytes = scratch::take(scratch::Slot::Source, size);
    mark(Phase::Other);
    if let Err(hr) = read_into(request, &mut bytes) {
        scratch::give(scratch::Slot::Source, bytes);
        return Err(hr);
    }
    Ok(Cow::Owned(bytes))
}

/// Nanoseconds workers spent reading files, for the debug summary.
static READING: AtomicU64 = AtomicU64::new(0);
/// (Neptune) Nanoseconds workers spent inflating zlib streams, and the longest request, since
/// the last summary.
static INFLATING: AtomicU64 = AtomicU64::new(0);
static SLOWEST: AtomicU64 = AtomicU64::new(0);

/// Fills `out` (the source size) from the request's file or memory.
fn read_into(request: &Request, out: &mut [u8]) -> Result<(), HRESULT> {
    if request.options & MEMORY_SOURCE != 0 {
        // SAFETY: the title's source holds `out.len()` bytes until completion.
        out.copy_from_slice(unsafe { std::slice::from_raw_parts(request.source.cast(), out.len()) });
        mark(Phase::Read);
        return Ok(());
    }
    // SAFETY: a file object we created; the title keeps it open (or, with
    // `VICTORY_DSTORAGE_FILE_REF=1`, the read holds a reference on it).
    let state = &unsafe { &*request.source.cast::<Instance<File>>() }.state;
    // (Neptune) Through a handle of this read's own, so that it does not wait for the
    // other workers' reads of the same file.
    let own = if own_handles() {
        let spare = state.more.lock().unwrap_or_else(|e| e.into_inner()).pop();
        spare.or_else(|| reopened(&state.file))
    } else {
        None
    };
    let file = own.as_ref().unwrap_or(&state.file);
    let started = std::time::Instant::now();
    let mut done = 0;
    let result = loop {
        if done == out.len() {
            break Ok(());
        }
        match file.seek_read(&mut out[done..], request.offset + done as u64) {
            Ok(0) => break Err(END_OF_FILE),
            Ok(n) => done += n,
            Err(error) => break Err(from_win32(&error)),
        }
    };
    READING.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
    if let Some(own) = own {
        state.more.lock().unwrap_or_else(|e| e.into_inner()).push(own);
    }
    mark(Phase::Read);
    result
}

/// Runs `fill` on the destination's first `len` bytes; `fill` returns how
/// many it produced. GPU-visible destinations are host memory like the
/// rest (GPU address = CPU address), so an address is written in place;
/// physical pages are too when they are consecutive pages of one
/// allocation, and otherwise go through a buffer.
fn into_destination(
    request: &Request,
    len: usize,
    fill: impl FnOnce(&mut [u8]) -> Result<usize, HRESULT>,
) -> Result<(), HRESULT> {
    mark(Phase::Other);
    if request.options & PAGE_DESTINATION == 0 {
        // Opens the guarded blocks and tells the GPU side a placed texture
        // there changes. `fill` writes from user mode (a file read is read
        // beside first, see `execute`), so a block guarded again meanwhile
        // faults into the guard instead of failing the write.
        victory_gpu::kernel_will_write(request.destination as usize, len);
        mark(Phase::Dest);
        // SAFETY: the title's destination holds `destination_size` bytes, at
        // least `len`, and nothing else writes it until completion.
        let out = unsafe { std::slice::from_raw_parts_mut(request.destination.cast::<u8>(), len) };
        let filled = fill(out).map(drop);
        // Said again now that the bytes are there (upstream's c75fdba holds
        // the blocks open over the read and marks them once more at its
        // end): a copy or a texture pass that took the memory while the
        // read was under way took what was there before. Counted; acted on
        // only with `VICTORY_PAGE_WRITES=all`.
        victory_gpu::title_memory_written(request.destination as usize, len, false);
        mark(Phase::Notify);
        return filled;
    }
    let offset = (request.page_offset & 0xffff) as usize;
    let pages = &filled(request.destination.cast(), (offset + len).div_ceil(PAGE))[..];
    // (bootfast) `VICTORY_DSTORAGE_ONE_LOOK=1`: the page table looked at
    // once before the write and once after (`xmem::one_look`).
    if super::xmem::one_look::on() {
        if let Some(mut window) = super::xmem::one_look::page_window(pages, offset, len) {
            mark(Phase::Dest);
            let filled = fill(window.bytes()).map(drop);
            super::xmem::one_look::done(window, pages, offset, len);
            mark(Phase::Notify);
            return filled;
        }
    } else if let Some(mut window) = super::xmem::page_window(pages, offset, len) {
        // Consecutive pages of one allocation (the usual case): written in
        // place through one view.
        mark(Phase::Dest);
        let filled = fill(window.bytes()).map(drop);
        drop(window);
        // The title maps pages where the card reads them and has them
        // filled afterwards: the GPU side's copies of those addresses
        // learn of the bytes only from this (upstream c75fdba, fork PR
        // #571). After a decode that failed part way too: what it wrote
        // is there.
        super::xmem::pages_written(pages, offset, len);
        mark(Phase::Notify);
        return filled;
    }
    mark(Phase::Dest);
    let mut data = scratch::take(scratch::Slot::Bounce, len);
    mark(Phase::Other);
    let n = match fill(&mut data) {
        Ok(n) => n,
        Err(hr) => {
            scratch::give(scratch::Slot::Bounce, data);
            return Err(hr);
        }
    };
    // A page the title has just made, or a view the host refuses for a
    // moment, comes right a little later: the write is tried again before
    // the request fails (`VICTORY_DSTORAGE_RETRIES`, 12 tries, about 0.9 s
    // in all; 0: not tried again, as before). Runs 175-178 lost 12 to 446
    // reads a launch here, all in one second of the loading; the one build
    // that tried again (run 165) lost none of 13.
    static RETRIES: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    let retries = *RETRIES.get_or_init(|| {
        std::env::var("VICTORY_DSTORAGE_RETRIES").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(12)
    });
    // Since the start: writes that succeeded on a later try, and writes
    // given up.
    static RETRIED: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
    let mut written = super::xmem::write_physical(pages, offset, &data[..n]);
    let mut tries = 0u32;
    while !written && tries < retries {
        std::thread::sleep(std::time::Duration::from_millis((2u64 << tries.min(6)).min(128)));
        tries += 1;
        written = super::xmem::write_physical(pages, offset, &data[..n]);
    }
    mark(Phase::Copy);
    scratch::give(scratch::Slot::Bounce, data);
    if written {
        if tries > 0 {
            let on_a_retry = RETRIED[0].fetch_add(1, Ordering::Relaxed) + 1;
            tracing::info!(
                offset,
                len,
                tries,
                on_a_retry,
                given_up = RETRIED[1].load(Ordering::Relaxed),
                "dstorage: a destination's physical pages written after a retry"
            );
        }
        // As above, after the write that succeeded.
        super::xmem::pages_written(pages, offset, n);
        mark(Phase::Notify);
        Ok(())
    } else {
        let given_up = RETRIED[1].fetch_add(1, Ordering::Relaxed) + 1;
        tracing::warn!(
            known = super::xmem::pages_known(pages, offset, len),
            tries,
            given_up,
            on_a_retry = RETRIED[0].load(Ordering::Relaxed),
            "dstorage: retries used up (VICTORY_DSTORAGE_RETRIES)"
        );
        // Said aloud: the title never reads a request's result
        // (it only polls for completion), so a destination left unwritten
        // is a model or texture that silently holds whatever its pages
        // held before.
        tracing::warn!(
            offset,
            len,
            pages = pages.len(),
            first = format_args!("{:#x}", pages.first().copied().unwrap_or(0)),
            options = format_args!("{:#x}", request.options),
            "dstorage: a destination's physical pages could not be written (unknown page or a host failure); its request fails"
        );
        Err(E_INVALIDARG)
    }
}

/// (Neptune) What the page arrays of the requests not yet run held when they were enqueued,
/// by the array's address, in the order of the requests ([`as_enqueued`]).
static ENQUEUED: Mutex<Option<HashMap<usize, VecDeque<Vec<usize>>>>> = Mutex::new(None);

/// (Neptune) What each page array held when a request last ran with it, by the array's
/// address: an array that holds that still at the next request's enqueue has not been
/// touched since, and only such a one is waited for ([`filled`]). An array the title filled
/// before it enqueued holds other numbers than its last use's and is taken at once: waiting
/// for every array that was the same at enqueue and at the run held a seventh of all
/// requests for 20 ms each (32,389 of 243,651 in a launch, of which three were the stale
/// ones), and the load took 20 s longer.
static LAST_RUN: Mutex<Option<HashMap<usize, Vec<usize>>>> = Mutex::new(None);

/// (Neptune) By array: how many requests in a row ran with the pages of the one before after
/// the whole wait had passed and the array stood unchanged. From [`SAME_TRUSTED`] on the
/// array is one the title reads into the same pages with every time (its buffers for what it
/// streams: half of all requests, 22,497 of 135,639 in run ve139, a third of the workers'
/// time spent waiting on them), and is not waited for any more. A request with other pages
/// starts the count again.
static SAME_RUNS: Mutex<Option<HashMap<usize, u32>>> = Mutex::new(None);
const SAME_TRUSTED: u32 = 3;

/// (Neptune) Requests not waited for because their array is trusted ([`SAME_RUNS`]).
static TRUSTED: AtomicU64 = AtomicU64::new(0);

fn same_runs(array: usize, set: Option<u32>) -> u32 {
    let mut all = SAME_RUNS.lock().unwrap_or_else(|e| e.into_inner());
    let runs = all.get_or_insert_with(HashMap::new).entry(array).or_insert(0);
    match set {
        Some(0) => *runs = 0,
        Some(_) => *runs = runs.saturating_add(1),
        None => {}
    }
    *runs
}

/// Since the last summary: requests whose page array still held, when they ran, the numbers
/// it had at enqueue (its last use's); of them, those whose array changed while the request
/// waited for it; and the microseconds waited in all.
static STALE: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// (Neptune) Notes what the page array of `request` holds as it is enqueued.
///
/// The title fills the array after it has enqueued the request. Until it has, the array
/// holds zeros, which [`filled`] waits for, or the numbers of its last use, which nothing
/// told apart from this request's own: the request then wrote its bytes into the pages of
/// the texture or model read there before, and the pages it was meant for kept what they
/// held (a texture of coloured noise on one character's arms, another's face). The faster
/// the workers reach a request the more often: with a handle of their own for each read
/// they found the array still zero 16 times in a launch, from none to two before.
/// `VICTORY_DSTORAGE_STALE_MS=0`: not noted, as before.
fn as_enqueued(request: &Request) {
    if request.options & PAGE_DESTINATION == 0 || request.destination.is_null() || stale_wait().is_zero() {
        return;
    }
    let offset = (request.page_offset & 0xffff) as usize;
    let n = (offset + request.destination_size as usize).div_ceil(PAGE);
    let array = request.destination.cast::<usize>();
    // SAFETY: the title passes a page number per 64 KiB of destination.
    let now: Vec<usize> = (0..n).map(|i| unsafe { array.add(i).read_volatile() }).collect();
    let mut all = ENQUEUED.lock().unwrap_or_else(|e| e.into_inner());
    all.get_or_insert_with(HashMap::new).entry(array as usize).or_default().push_back(now);
}

/// How long a request waits for a page array that still holds what it held at enqueue
/// (`VICTORY_DSTORAGE_STALE_MS`, default 0 since half-full auto-submits hold
/// `PAGE_DESTINATION` reads until the title's explicit `Submit`).
fn stale_wait() -> std::time::Duration {
    static MS: OnceLock<u64> = OnceLock::new();
    std::time::Duration::from_millis(*MS.get_or_init(|| {
        // 0: `submit_as(id, false)` holds `PAGE_DESTINATION` reads until the title's
        // explicit `Submit()`, which runs after the title fills its page arrays.
        // Previously 10 ms to mitigate half-full auto-submits racing the title's page
        // table writes, which caused false-positive waits on reused page arrays.
        std::env::var("VICTORY_DSTORAGE_STALE_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0)
    }))
}

/// The page numbers of a destination. The title fills the array after it
/// enqueued the request (a copy taken then holds zeros, or the numbers of
/// the array's last use), so it is read when the request runs; a number
/// that is still zero then is waited for, a tenth of a second at most.
fn filled(array: *const usize, n: usize) -> Vec<usize> {
    static LATE: AtomicU64 = AtomicU64::new(0);
    let read = || -> Vec<usize> {
        // SAFETY: the title passes a page number per 64 KiB of destination
        // and keeps the array until the request completes; it may write it
        // from another thread meanwhile.
        (0..n).map(|i| unsafe { array.add(i).read_volatile() }).collect()
    };
    let mut pages = read();
    if !stale_wait().is_zero() {
        // (Neptune) What the array held when this request was enqueued ([`as_enqueued`]): while
        // it holds that still, and that is not zeros, the title has not filled it for this
        // request yet (or asks for the same pages again, which a short wait does not harm).
        let before = {
            let mut all = ENQUEUED.lock().unwrap_or_else(|e| e.into_inner());
            let found = all.as_mut().and_then(|all| {
                let line = all.get_mut(&(array as usize))?;
                let before = line.pop_front();
                if line.is_empty() {
                    all.remove(&(array as usize));
                }
                before
            });
            found
        };
        let untouched = {
            let last = LAST_RUN.lock().unwrap_or_else(|e| e.into_inner());
            last.as_ref()
                .and_then(|last| last.get(&(array as usize)))
                .is_some_and(|last| last.len() >= n && last[..n] == pages[..])
        };
        if !untouched {
            same_runs(array as usize, Some(0));
        }
        if let Some(before) = before
            && untouched
            && before.iter().any(|&p| p != 0)
            && !pages.contains(&0)
            && before.len() >= n
            && before[..n] == pages[..]
        {
            if same_runs(array as usize, None) >= SAME_TRUSTED {
                TRUSTED.fetch_add(1, Ordering::Relaxed);
            } else {
                STALE[0].fetch_add(1, Ordering::Relaxed);
                let began = std::time::Instant::now();
                let most = stale_wait();
                while before[..n] == pages[..] && began.elapsed() < most {
                    std::thread::sleep(std::time::Duration::from_micros(250));
                    pages = read();
                }
                STALE[2].fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
                if before[..n] != pages[..] {
                    STALE[1].fetch_add(1, Ordering::Relaxed);
                    same_runs(array as usize, Some(0));
                } else {
                    same_runs(array as usize, Some(1));
                }
            }
        }
    }
    if !pages.contains(&0) {
        if !stale_wait().is_zero() {
            let mut last = LAST_RUN.lock().unwrap_or_else(|e| e.into_inner());
            last.get_or_insert_with(HashMap::new).insert(array as usize, pages.clone());
        }
        return pages;
    }
    let began = std::time::Instant::now();
    let most = std::time::Duration::from_millis(100);
    // Polls at least once, even when this thread was descheduled past the whole wait.
    loop {
        std::thread::sleep(std::time::Duration::from_millis(2));
        #[cfg(test)]
        WHILE_WAITING.with(|title| {
            if let Some(title) = title.borrow_mut().as_mut() {
                title();
            }
        });
        pages = read();
        if !pages.contains(&0) || began.elapsed() >= most {
            break;
        }
    }
    let late = LATE.fetch_add(1, Ordering::Relaxed) + 1;
    if late <= 8 || late.is_power_of_two() {
        tracing::warn!(
            requests = late,
            pages = n,
            waited_ms = began.elapsed().as_millis() as u64,
            filled = !pages.contains(&0),
            "dstorage: a request ran before its page array was filled"
        );
    }
    if !stale_wait().is_zero() {
        let mut last = LAST_RUN.lock().unwrap_or_else(|e| e.into_inner());
        last.get_or_insert_with(HashMap::new).insert(array as usize, pages.clone());
    }
    pages
}

#[cfg(test)]
thread_local! {
    /// Runs on each poll while [`filled`] waits for a page number: a test's title, filling
    /// its array only once the wait has begun.
    static WHILE_WAITING: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
}

/// Queues that submitted themselves, half full (diagnostics).
static AUTO_SUBMITS: AtomicU32 = AtomicU32::new(0);

/// Slots by the 2020 order, which the argument shapes at
/// the title's call sites match (0x18, 0x20, 0x30 and 0x40 are called).
static QUEUE_VTABLE: Methods<12> = Methods([
    missing::<0> as *const (),
    add_ref_instance::<Queue> as *const (),
    release::<Queue> as *const (),
    enqueue_request as *const (), // 0x18
    enqueue_status as *const (),  // 0x20
    missing::<5> as *const (),    // 0x28 (2020: fence signal)
    submit as *const (),          // 0x30
    missing::<7> as *const (),    // 0x38 (2020: cancel by tag)
    close as *const (),           // 0x40
    missing::<9> as *const (),    // 0x48 (2020: error event)
    missing::<10> as *const (),   // 0x50 (2020: error record)
    missing::<11> as *const (),   // 0x58 (2020: queue info)
]);

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "dstorage",
        dlls: &["xcrdapi.dll"],
        exports: vec![hle_export!(DStorageGetFactory)],
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_staging_limit_is_at_least_the_switchs() {
        let mib = 1u64 << 20;
        assert_eq!(super::staging_at_least(32 * mib, 0), 32 * mib, "unset: the title's");
        assert_eq!(super::staging_at_least(32 * mib, 256), 256 * mib);
        assert_eq!(super::staging_at_least(32 * mib, 16), 32 * mib, "never below the title's");
        assert_eq!(super::staging_at_least(32 * mib, 1 << 40), 2048 * mib, "at most 2048 MiB");
        assert_eq!(super::staging_at_least(u64::MAX, 256), u64::MAX);
    }

    use std::os::windows::ffi::OsStrExt;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::modules::xgameruntime::method;

    /// (bootfast) The line's window: 5 s unless set to 1-5 s, and live.
    #[test]
    fn the_line_window_is_five_seconds_unless_set_live() {
        assert_eq!(line_secs_of(None), 5);
        assert_eq!(line_secs_of(Some("1")), 1);
        assert_eq!(line_secs_of(Some(" 2 ")), 2);
        assert_eq!(line_secs_of(Some("0")), 5, "0 would sum up every read");
        assert_eq!(line_secs_of(Some("9")), 5);
        assert_eq!(line_secs_of(Some("x")), 5);
        victory_core::settings::check_live("VICTORY_DSTORAGE_LINE_S", "1", line_secs, 5, 1);
    }

    /// (bootfast) One worker woken per read a Submit added, none for none.
    #[test]
    fn a_submit_wakes_a_worker_per_read() {
        assert_eq!(wakes(0), 0);
        assert_eq!(wakes(3), 3);
        assert_eq!(wakes(10_000), 64);
    }

    fn call<F: Copy>(object: *mut c_void, slot: usize) -> F {
        // SAFETY: every object here starts with the runtime header.
        method(unsafe { &*object.cast::<Object>() }, slot)
    }

    fn factory() -> *mut c_void {
        let mut factory = std::ptr::null_mut();
        assert_eq!(DStorageGetFactory(&FACTORY, &mut factory), S_OK);
        factory
    }

    fn open(path: &std::path::Path) -> *mut c_void {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let open: extern "system" fn(*mut c_void, *const u16, *const Guid, Out) -> HRESULT =
            call(factory(), 0x20);
        let mut file = std::ptr::null_mut();
        assert_eq!(
            open(factory(), wide.as_ptr(), std::ptr::null(), &mut file),
            S_OK
        );
        file
    }

    fn status_array(capacity: u32) -> *mut c_void {
        let create: extern "system" fn(
            *mut c_void,
            u32,
            *const c_char,
            *const Guid,
            Out,
        ) -> HRESULT = call(factory(), 0x28);
        let mut array = std::ptr::null_mut();
        let name = c"test".as_ptr();
        assert_eq!(
            create(factory(), capacity, name, std::ptr::null(), &mut array),
            S_OK
        );
        array
    }

    fn new_queue(source_type: u64) -> *mut c_void {
        let create: extern "system" fn(*mut c_void, *const QueueDesc, *const Guid, Out) -> HRESULT =
            call(factory(), 0x50);
        let desc = QueueDesc {
            source_type,
            capacity: 0x80,
            priority: 0,
            name: c"test".as_ptr(),
            options: 1,
        };
        let mut queue = std::ptr::null_mut();
        assert_eq!(create(factory(), &desc, std::ptr::null(), &mut queue), S_OK);
        queue
    }

    fn request(
        options: u64,
        destination: *mut c_void,
        destination_size: usize,
        source: *const c_void,
        offset: u64,
        source_size: usize,
    ) -> Request {
        Request {
            options,
            destination,
            page_offset: 0,
            destination_size: destination_size as u32,
            source,
            offset,
            source_size: source_size as u32,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        }
    }

    fn enqueue(queue: *mut c_void, request: &Request) {
        let f: extern "system" fn(*mut c_void, *const Request) = call(queue, 0x18);
        f(queue, request);
    }

    fn enqueue_status(queue: *mut c_void, array: *mut c_void, index: u32) {
        let f: extern "system" fn(*mut c_void, *mut c_void, u32) = call(queue, 0x20);
        f(queue, array, index);
    }

    fn void(object: *mut c_void, slot: usize) {
        let f: extern "system" fn(*mut c_void) = call(object, slot);
        f(object);
    }

    fn result(array: *mut c_void, index: u32) -> HRESULT {
        let f: extern "system" fn(*mut c_void, u32) -> HRESULT = call(array, 0x20);
        f(array, index)
    }

    /// Polls as the title does, then returns the entry's result.
    fn wait(array: *mut c_void, index: u32) -> HRESULT {
        let done: extern "system" fn(*mut c_void, u32) -> bool = call(array, 0x18);
        let start = Instant::now();
        while !done(array, index) {
            assert!(start.elapsed() < Duration::from_secs(10), "never completed");
            std::thread::sleep(Duration::from_millis(1));
        }
        result(array, index)
    }

    fn file_with(bytes: &[u8]) -> (tempfile::TempDir, *mut c_void) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.bin");
        std::fs::write(&path, bytes).unwrap();
        let file = open(&path);
        (dir, file)
    }

    fn pattern(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 7 + i / 251) as u8).collect()
    }

    #[test]
    fn a_page_array_filled_late_is_waited_for() {
        let array: &'static [std::sync::atomic::AtomicUsize] = Box::leak(Box::new([std::sync::atomic::AtomicUsize::new(7), std::sync::atomic::AtomicUsize::new(0)]));
        // The title fills the array once the request is waiting on it, from its first poll:
        // the wait, not the scheduler, decides whether the page is seen.
        let polls = std::rc::Rc::new(std::cell::Cell::new(0));
        let counted = std::rc::Rc::clone(&polls);
        WHILE_WAITING.with(|title| {
            *title.borrow_mut() = Some(Box::new(move || {
                counted.set(counted.get() + 1);
                if counted.get() == 1 {
                    array[1].store(8, Ordering::Release);
                }
            }))
        });
        assert_eq!(filled(array.as_ptr().cast(), 2), [7, 8]);
        assert_eq!(polls.get(), 1, "the wait ends on the poll that sees the page");
        // One never filled is given up on.
        array[0].store(0, Ordering::Release);
        assert_eq!(filled(array.as_ptr().cast(), 2), [0, 8]);
        assert!(polls.get() > 1, "the never-filled page was polled for");
        WHILE_WAITING.with(|title| title.borrow_mut().take());
    }

    #[test]
    fn request_layout_is_the_titles() {
        assert_eq!(size_of::<Request>(), 0x48);
        assert_eq!(std::mem::offset_of!(Request, destination_size), 0x18);
        assert_eq!(std::mem::offset_of!(Request, source), 0x20);
        assert_eq!(std::mem::offset_of!(Request, source_size), 0x30);
        assert_eq!(std::mem::offset_of!(Request, name), 0x40);
        assert_eq!(std::mem::offset_of!(QueueDesc, options), 0x18);
    }

    fn compress_zlib(plain: &[u8]) -> Vec<u8> {
        let mut buf = vec![0u8; zlib_rs::compress_bound(plain.len())];
        let (packed, rc) =
            zlib_rs::compress_slice(&mut buf, plain, zlib_rs::DeflateConfig::new(6));
        assert_eq!(rc, zlib_rs::ReturnCode::Ok);
        packed.to_vec()
    }

    #[test]
    fn raw_and_zlib_reads_from_a_file() {
        let plain = pattern(300_000);
        let packed = compress_zlib(&plain);
        let mut contents = plain.clone();
        contents.extend_from_slice(&packed);
        let (_dir, file) = file_with(&contents);
        let (queue, array) = (new_queue(0), status_array(1));

        let mut raw = vec![0u8; 1000];
        let mut inflated = vec![0u8; plain.len()];
        let at = |b: &mut Vec<u8>| b.as_mut_ptr().cast();
        enqueue(queue, &request(0, at(&mut raw), 1000, file, 5000, 1000));
        let offset = plain.len() as u64;
        let zlib = request(
            ZLIB,
            at(&mut inflated),
            plain.len(),
            file,
            offset,
            packed.len(),
        );
        enqueue(queue, &zlib);
        enqueue_status(queue, array, 0);
        assert_eq!(result(array, 0), E_PENDING, "pending until done");
        void(queue, 0x30);
        assert_eq!(wait(array, 0), S_OK);
        assert_eq!(raw, plain[5000..6000]);
        assert_eq!(inflated, plain);
        void(queue, 0x40);
    }

    #[test]
    fn memory_sources_inflate_too() {
        let plain = pattern(70_000);
        let packed = compress_zlib(&plain);
        let (queue, array) = (new_queue(1), status_array(1));
        let mut out = vec![0u8; plain.len()];
        let options = ZLIB | MEMORY_SOURCE;
        let r = request(
            options,
            out.as_mut_ptr().cast(),
            out.len(),
            packed.as_ptr().cast(),
            0,
            packed.len(),
        );
        enqueue(queue, &r);
        enqueue_status(queue, array, 0);
        void(queue, 0x30);
        assert_eq!(wait(array, 0), S_OK);
        assert_eq!(out, plain);
    }

    #[test]
    fn statuses_complete_in_order_with_the_first_failure() {
        let contents = pattern(4096);
        let (_dir, file) = file_with(&contents);
        let (queue, array) = (new_queue(0), status_array(3));
        // Requests in flight together run in any order, so none of them
        // shares a destination (failed ones leave theirs undefined).
        let mut buffers = [[0u8; 16]; 5];
        let [failed, failed_too, out, other, bcpack] = buffers.each_mut().map(|b| b.as_mut_ptr().cast());

        // Segment 0: a read past the end, then a bad stream; the first wins.
        enqueue(queue, &request(0, failed, 16, file, 4090, 16));
        enqueue(queue, &request(ZLIB, failed_too, 16, file, 0, 16));
        enqueue_status(queue, array, 0);
        // Segment 1: two reads.
        enqueue(queue, &request(0, other, 16, file, 0, 16));
        enqueue(queue, &request(0, out, 16, file, 100, 16));
        enqueue_status(queue, array, 1);
        void(queue, 0x30);
        // Segment 2: a BCPack request (BC7) whose stream is empty fails.
        with_test_tables();
        enqueue(queue, &request(7 << 1, bcpack, 16, file, 0, 0));
        enqueue_status(queue, array, 2);
        void(queue, 0x30);

        assert_eq!(wait(array, 2), INVALID_DATA);
        assert_eq!(result(array, 0), END_OF_FILE);
        assert_eq!(result(array, 1), S_OK);
        assert_eq!(buffers[2], contents[100..116]);
        assert_eq!(buffers[3], contents[..16]);
    }

    #[test]
    fn half_a_queue_submits_itself() {
        let (_dir, file) = file_with(&pattern(64));
        let create: extern "system" fn(*mut c_void, *const QueueDesc, *const Guid, Out) -> HRESULT =
            call(factory(), 0x50);
        let desc = QueueDesc {
            source_type: 0,
            capacity: 4,
            priority: 1,
            name: c"small".as_ptr(),
            options: 1,
        };
        let mut queue = std::ptr::null_mut();
        assert_eq!(create(factory(), &desc, std::ptr::null(), &mut queue), S_OK);
        let array = status_array(1);
        let mut out = [0u8; 16];
        enqueue(queue, &request(0, out.as_mut_ptr().cast(), 16, file, 8, 16));
        enqueue_status(queue, array, 0); // the second of four: no submit needed
        assert_eq!(wait(array, 0), S_OK);
        assert_eq!(out, pattern(64)[8..24]);
    }

    /// Lanes without workers: what `start` picks, and when statuses land.
    fn lanes(staging: u64) -> Lanes {
        Lanes {
            lanes: HashMap::new(),
            next_id: 0,
            next_seq: 0,
            staged: 0,
            staging,
            starved: false,
            bcpack_running: 0,
            bcpack_cap: usize::MAX,
            bcpack_waits: 0,
            clock: [0; 3],
            now: 0,
            lane_now: [0; 3],
            done: Default::default(),
            refused: 0,
            bcpack: Default::default(),
            since: None,
        }
    }

    fn read(lanes: &mut Lanes, id: u64, options: u64, size: u32) {
        let mut r = request(options, std::ptr::null_mut(), 0, std::ptr::null(), 0, 0);
        (r.destination_size, r.source_size) = (size, size);
        let lane = lanes.lanes.get_mut(&id).unwrap();
        lane.unsubmitted.push(Command::Read(r, file_hold::FileHold::default()));
    }

    #[test]
    fn the_bcpack_cap_is_off_unless_asked() {
        assert_eq!(bcpack_cap_of(None), usize::MAX);
        assert_eq!(bcpack_cap_of(Some("0")), usize::MAX);
        assert_eq!(bcpack_cap_of(Some("x")), usize::MAX);
        assert_eq!(bcpack_cap_of(Some(" 4 ")), 4);
    }

    #[test]
    fn plain_reads_pass_bcpack_reads_held_by_the_cap() {
        let mut l = lanes(STAGING);
        l.bcpack_cap = 1;
        l.lanes.insert(0, Lane::new(1, 64));
        l.lanes.insert(1, Lane::new(1, 64));
        read(&mut l, 0, BCPACK, 100);
        read(&mut l, 0, BCPACK, 100);
        read(&mut l, 1, 0, 100);
        l.submit(0);
        l.submit(1);
        let first = l.start().unwrap();
        assert_eq!((first.lane, first.request.options & BCPACK != 0), (0, true));
        let plain = l.start().unwrap();
        assert_eq!((plain.lane, plain.request.options & BCPACK), (1, 0));
        assert!(l.start().is_none(), "the second BCPack read waits for the first");
        assert!(l.starved);
        assert_eq!(l.bcpack_waits, 1);
        l.finish(&plain, Ok(()));
        assert!(l.start().is_none());
        l.finish(&first, Ok(()));
        let second = l.start().unwrap();
        assert_eq!((second.lane, l.bcpack_running), (0, 1));
        l.finish(&second, Ok(()));
        assert_eq!(l.bcpack_running, 0);
    }

    #[test]
    fn without_the_cap_bcpack_reads_start_as_before() {
        let mut l = lanes(STAGING);
        l.lanes.insert(0, Lane::new(1, 64));
        for _ in 0..3 {
            read(&mut l, 0, BCPACK, 100);
        }
        l.submit(0);
        let jobs: Vec<Job> = (0..3).map(|_| l.start().unwrap()).collect();
        assert_eq!(l.bcpack_running, 3);
        assert_eq!(l.bcpack_waits, 0);
        jobs.iter().for_each(|j| l.finish(j, Ok(())));
        assert_eq!(l.bcpack_running, 0);
    }

    #[test]
    fn priorities_share_by_bytes_about_tenfold() {
        let mut l = lanes(STAGING);
        l.lanes.insert(0, Lane::new(0, 4096));
        l.lanes.insert(1, Lane::new(1, 4096));
        l.lanes.insert(2, Lane::new(2, 4096)); // real-time: as high
        for _ in 0..400 {
            for id in 0..3 {
                read(&mut l, id, 0, 4096);
            }
        }
        (0..3).for_each(|id| l.submit(id));
        let mut started = [0u32; 3];
        for _ in 0..330 {
            let job = l.start().unwrap();
            started[job.lane as usize] += 1;
            l.finish(&job, Ok(()));
        }
        // Normal gets about a tenth of what high and real-time get together.
        assert_eq!(started[1] + started[2], 300, "{started:?}");
        assert_eq!(started[0], 30, "{started:?}");
        assert!(started[1].abs_diff(started[2]) <= 1, "{started:?}");
    }

    #[test]
    fn staging_bounds_compressed_bytes_in_flight() {
        let mut l = lanes(100);
        l.lanes.insert(0, Lane::new(0, 64));
        read(&mut l, 0, ZLIB, 60);
        read(&mut l, 0, ZLIB, 60);
        read(&mut l, 0, 0, 1000); // raw: straight to its destination
        l.submit(0);
        let first = l.start().unwrap();
        assert!(l.start().is_none(), "60 + 60 > 100");
        l.finish(&first, Ok(()));
        let second = l.start().unwrap();
        let raw = l.start().unwrap();
        assert_eq!((second.staging, raw.staging), (60, 0));
        // Alone, a request larger than the buffer still runs.
        read(&mut l, 0, ZLIB, 500);
        l.submit(0);
        assert!(l.start().is_none());
        l.finish(&second, Ok(()));
        assert!(l.start().is_some());
    }

    #[test]
    fn a_status_waits_for_every_earlier_read() {
        let mut l = lanes(STAGING);
        l.lanes.insert(0, Lane::new(0, 64));
        let array = status_array(2).cast::<Instance<StatusArray>>();
        let status = |index| {
            add_ref_instance(array);
            Command::Status(Status { array, index })
        };
        read(&mut l, 0, 0, 16);
        read(&mut l, 0, 0, 16);
        l.lanes.get_mut(&0).unwrap().unsubmitted.push(status(0));
        read(&mut l, 0, 0, 16);
        l.lanes.get_mut(&0).unwrap().unsubmitted.push(status(1));
        // SAFETY: an array we created.
        for entry in unsafe { &(*array).state.entries }.iter() {
            entry.store(E_PENDING, Ordering::Release);
        }
        l.submit(0);
        let jobs: Vec<Job> = (0..3).map(|_| l.start().unwrap()).collect();
        // The last read and the first finish; the second then fails.
        l.finish(&jobs[2], Ok(()));
        l.finish(&jobs[0], Ok(()));
        let results = || (result(array.cast(), 0), result(array.cast(), 1));
        assert_eq!(results(), (E_PENDING, E_PENDING));
        l.finish(&jobs[1], Err(INVALID_DATA));
        assert_eq!(results(), (INVALID_DATA, S_OK));
    }

    #[test]
    fn zlib_then_bcpack() {
        with_test_tables();
        let packed = compress_zlib(&BC4_STREAM);
        let (_dir, file) = file_with(&packed);
        let (queue, array) = (new_queue(0), status_array(1));
        let mut out = [0u8; 16];
        let options = ZLIB | 4 << 1;
        let mut r = request(options, out.as_mut_ptr().cast(), 16, file, 0, packed.len());
        r.intermediate_size = BC4_STREAM.len() as u32;
        enqueue(queue, &r);
        enqueue_status(queue, array, 0);
        void(queue, 0x30);
        assert_eq!(wait(array, 0), S_OK);
        assert_eq!(out, bc4_blocks());
    }

    /// BCPack tables we made (uniform models; BC4 index pairs: low 3 bits,
    /// next 3 bits), in a folder kept for the test process.
    fn with_test_tables() {
        static DIR: OnceLock<()> = OnceLock::new();
        DIR.get_or_init(|| {
            let mut t = Vec::new();
            for m in 0..128 {
                let g = m / 16;
                for b in 0..9 {
                    let f: u16 = if b < g + 2 { 1 << (15 - g) } else { 0 };
                    t.extend_from_slice(&f.to_le_bytes());
                }
            }
            t.extend([0; 256 + 64 + 256]);
            t.extend((0..64u8).map(|v| (v & 7) | (v >> 3) << 4));
            t.resize(bcpack::TABLES_SIZE, 0);
            let dir = tempfile::tempdir().unwrap().keep();
            std::fs::write(dir.join("tables.bin"), t).unwrap();
            use_bcpack_tables(dir);
        });
    }

    /// Two BC4 blocks from the format's test encoder: endpoints 10, -3 with
    /// indices p -> p & 7, then the same block plus 1 everywhere.
    const BC4_STREAM: [u8; 88] = [
        0, 0, 0, 0, 0, 0, 0, 0, 5, 5, 5, 5, 4, 4, 4, 4, 1, 1, 1, 1, 0x10, 0x10, 0x10, 0x10, 2, 1,
        0, 0, 0, 0, 0, 0, 0, 0, 0x14, 5, 0x20, 0x68, 0xb0, 0xf8, 3, 3, 2, 2, 0x24, 0x24, 0x24,
        0x24, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 4, 4, 4, 0x10, 0x10, 0x10, 0x10, 0, 0, 0, 0,
        0x20, 0x68, 0xb0, 0xf8, 0x24, 0x24, 0x24, 0x24, 0, 0, 0, 0, 0, 0, 0, 0,
    ];

    /// What `BC4_STREAM` unpacks to.
    fn bc4_blocks() -> [u8; 16] {
        let code = [0u64, 2, 3, 4, 5, 6, 7, 1];
        let block = |e0: u64, e1: u64, add: usize| {
            let bits = (0..16).fold(0, |a, p| a | code[(p + add) & 7] << (16 + 3 * p));
            (e0 | e1 << 8 | bits).to_le_bytes()
        };
        let mut out = [0; 16];
        out[..8].copy_from_slice(&block(138, 125, 0));
        out[8..].copy_from_slice(&block(139, 126, 1));
        out
    }

    #[test]
    fn bcpack_requests_unpack_into_the_destination() {
        with_test_tables();
        let mut contents = pattern(100);
        contents.extend_from_slice(&BC4_STREAM);
        let (_dir, file) = file_with(&contents);
        let (queue, array) = (new_queue(0), status_array(1));
        let mut out = [0u8; 16];
        enqueue(queue, &request(4 << 1, out.as_mut_ptr().cast(), 16, file, 100, 88));
        enqueue_status(queue, array, 0);
        void(queue, 0x30);
        assert_eq!(wait(array, 0), S_OK);
        assert_eq!(out, bc4_blocks());
    }

    #[test]
    fn a_closed_queue_completes_nothing() {
        let (_dir, file) = file_with(&pattern(64));
        let (queue, array) = (new_queue(0), status_array(1));
        let mut out = [0u8; 16];
        enqueue(queue, &request(0, out.as_mut_ptr().cast(), 16, file, 0, 16));
        enqueue_status(queue, array, 0);
        void(queue, 0x40);
        void(queue, 0x30);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(result(array, 0), E_PENDING);
        assert_eq!(out, [0; 16]);
    }

    #[test]
    fn physical_page_destinations() {
        use crate::modules::xmem;
        let mut pages = [0usize; 2];
        let mut n = 2;
        assert_eq!(
            xmem::XMemAllocatePhysicalPages(0, &mut n, pages.as_mut_ptr()),
            1
        );
        // Where the title would see them: a reservation of 64 KiB pages.
        let mapped = xmem::XMemVirtualAlloc(
            std::ptr::null_mut(),
            2 * PAGE,
            0x2000 | 0x2040_0000, // reserve, 64 KiB pages
            0,
            0x04,
        );
        assert!(!mapped.is_null());
        assert_eq!(
            xmem::XMemMapPhysicalPages(mapped, 2, pages.as_ptr()),
            mapped
        );

        let plain = pattern(100);
        let (queue, array) = (new_queue(1), status_array(1));
        let mut r = request(
            PAGE_DESTINATION | MEMORY_SOURCE,
            pages.as_mut_ptr().cast(),
            plain.len(),
            plain.as_ptr().cast(),
            0,
            plain.len(),
        );
        r.page_offset = (PAGE - 40) as u64; // across the page boundary
        enqueue(queue, &r);
        enqueue_status(queue, array, 0);
        void(queue, 0x30);
        assert_eq!(wait(array, 0), S_OK);
        // SAFETY: both pages are mapped read-write.
        let seen = unsafe { std::slice::from_raw_parts(mapped.cast::<u8>().add(PAGE - 40), 100) };
        assert_eq!(seen, plain);
    }

    #[test]
    fn a_queue_that_submits_itself_holds_reads_into_pages() {
        let mut l = lanes(STAGING);
        l.lanes.insert(0, Lane::new(0, 64));
        let array = status_array(1).cast::<Instance<StatusArray>>();
        read(&mut l, 0, PAGE_DESTINATION, 16);
        read(&mut l, 0, 0, 16);
        add_ref_instance(array);
        l.lanes.get_mut(&0).unwrap().unsubmitted.push(Command::Status(Status { array, index: 0 }));
        l.submit_as(0, false);
        // Only the plain read starts; the status waits behind the held one.
        let plain = l.start().unwrap();
        assert_eq!(plain.request.options, 0);
        assert!(l.start().is_none());
        l.finish(&plain, Ok(()));
        assert_eq!(l.lanes[&0].held.len(), 2);
        l.submit(0);
        let paged = l.start().unwrap();
        assert_eq!(paged.request.options, PAGE_DESTINATION);
        assert!(l.lanes[&0].held.is_empty());
        assert!(!l.lanes[&0].statuses.is_empty());
        l.finish(&paged, Ok(()));
        assert!(l.lanes[&0].statuses.is_empty());
    }

    #[test]
    fn a_page_list_the_title_changes_before_its_submit() {
        use crate::modules::xmem;
        let (mut given, mut pages) = (2usize, [0usize; 2]);
        assert_eq!(
            xmem::XMemAllocatePhysicalPages(0, &mut given, pages.as_mut_ptr()),
            1
        );
        let mapped = xmem::XMemVirtualAlloc(
            std::ptr::null_mut(),
            2 * PAGE,
            0x2000 | 0x2040_0000, // reserve, 64 KiB pages
            0,
            0x04,
        );
        assert!(!mapped.is_null());
        assert_eq!(xmem::XMemMapPhysicalPages(mapped, 2, pages.as_ptr()), mapped);
        // The title's page table: still the page's previous owner when the
        // request is enqueued, the right page by its Submit.
        let mut list = [pages[0]];
        let plain = pattern(4096);
        let create: extern "system" fn(*mut c_void, *const QueueDesc, *const Guid, Out) -> HRESULT =
            call(factory(), 0x50);
        let desc = QueueDesc {
            source_type: 0,
            capacity: 4,
            priority: 1,
            name: c"pages".as_ptr(),
            options: 1,
        };
        let mut queue = std::ptr::null_mut();
        assert_eq!(create(factory(), &desc, std::ptr::null(), &mut queue), S_OK);
        let array = status_array(1);
        let r = request(
            PAGE_DESTINATION | MEMORY_SOURCE,
            list.as_mut_ptr().cast(),
            plain.len(),
            plain.as_ptr().cast(),
            0,
            plain.len(),
        );
        enqueue(queue, &r);
        let mut out = [0u8; 16];
        enqueue(queue, &request(MEMORY_SOURCE, out.as_mut_ptr().cast(), 16, plain.as_ptr().cast(), 0, 16));
        // Half of four: the queue submitted itself. Time for a read started
        // then to land in the old page.
        std::thread::sleep(std::time::Duration::from_millis(50));
        // SAFETY: the list outlives the request, which reads it when it runs.
        unsafe { std::ptr::write_volatile(list.as_mut_ptr(), pages[1]) };
        enqueue_status(queue, array, 0);
        void(queue, 0x30);
        assert_eq!(wait(array, 0), S_OK);
        assert_eq!(out, plain[..16]);
        // SAFETY: both pages are mapped read-write.
        let (first, second) = unsafe {
            (
                std::slice::from_raw_parts(mapped.cast::<u8>(), plain.len()),
                std::slice::from_raw_parts(mapped.cast::<u8>().add(PAGE), plain.len()),
            )
        };
        assert_eq!(second, plain);
        assert!(first.iter().all(|&b| b == 0), "the old page was written");
    }

    #[test]
    fn zlib_into_pages_in_place_and_across_allocations() {
        use crate::modules::xmem;
        let allocate = |n: usize| {
            let (mut pages, mut given) = (vec![0usize; n], n);
            assert_eq!(
                xmem::XMemAllocatePhysicalPages(0, &mut given, pages.as_mut_ptr()),
                1
            );
            pages
        };
        let (a, b) = (allocate(3), allocate(1));
        let plain = pattern(2 * PAGE + 100);
        let packed = compress_zlib(&plain);
        // One allocation's pages in order (one window), then pages of two
        // (through a buffer), both from 50 bytes into the first.
        let mut destinations = [a.clone(), vec![a[0], a[1], b[0]]];
        let (queue, array) = (new_queue(1), status_array(1));
        for pages in &mut destinations {
            let mut r = request(
                ZLIB | PAGE_DESTINATION | MEMORY_SOURCE,
                pages.as_mut_ptr().cast(),
                plain.len(),
                packed.as_ptr().cast(),
                0,
                packed.len(),
            );
            r.page_offset = 50;
            enqueue(queue, &r);
        }
        enqueue_status(queue, array, 0);
        void(queue, 0x30);
        assert_eq!(wait(array, 0), S_OK);
        for pages in &destinations {
            let mapped = xmem::XMemVirtualAlloc(
                std::ptr::null_mut(),
                3 * PAGE,
                0x2000 | 0x2040_0000, // reserve, 64 KiB pages
                0,
                0x04,
            );
            assert!(!mapped.is_null());
            assert_eq!(
                xmem::XMemMapPhysicalPages(mapped, 3, pages.as_ptr()),
                mapped
            );
            // SAFETY: all three pages are mapped read-write.
            let seen = unsafe { std::slice::from_raw_parts(mapped.cast::<u8>(), 3 * PAGE) };
            assert!(seen[..50].iter().all(|&b| b == 0));
            assert_eq!(seen[50..50 + plain.len()], plain);
            assert_eq!(
                xmem::XMemMapPhysicalPages(mapped, 3, std::ptr::null()),
                mapped
            );
        }
        assert_eq!(xmem::XMemFreePhysicalPages(3, a.as_ptr()), 1);
        assert_eq!(xmem::XMemFreePhysicalPages(1, b.as_ptr()), 1);
    }

    #[test]
    fn zlib_inflate_handles_short_exact_empty_and_bad_streams() {
        let plain = pattern(65_537);
        let packed = compress_zlib(&plain);

        // Exact fit.
        let mut exact = vec![0u8; plain.len()];
        assert_eq!(inflate(&packed, &mut exact), Ok(plain.len()));
        assert_eq!(exact, plain);

        // Short stream into a larger buffer passes and returns bytes written;
        // guard bytes outside the slice passed to `inflate` stay untouched.
        let mut larger = vec![0xAA; plain.len() + 64];
        assert_eq!(
            inflate(&packed, &mut larger[..plain.len() + 32]),
            Ok(plain.len())
        );
        assert_eq!(&larger[..plain.len()], &plain[..]);
        assert!(larger[plain.len() + 32..].iter().all(|&b| b == 0xAA));

        // Empty valid stream passes for empty or non-empty destinations.
        let empty = compress_zlib(&[]);
        assert_eq!(inflate(&empty, &mut []), Ok(0));
        let mut scratch = [0x55u8; 4];
        assert_eq!(inflate(&empty, &mut scratch), Ok(0));

        // Oversized stream (destination too small, including empty) fails.
        let mut small = vec![0u8; plain.len() - 1];
        assert_eq!(inflate(&packed, &mut small), Err(INVALID_DATA));
        assert_eq!(inflate(&packed, &mut []), Err(INVALID_DATA));

        // Truncated stream (missing trailer or payload bytes) fails.
        let mut out = vec![0u8; plain.len()];
        assert_eq!(
            inflate(&packed[..packed.len() - 1], &mut out),
            Err(INVALID_DATA)
        );
        assert_eq!(
            inflate(&packed[..packed.len() / 2], &mut out),
            Err(INVALID_DATA)
        );
        assert_eq!(inflate(&[], &mut out), Err(INVALID_DATA));

        // Corrupt Adler-32 trailer fails.
        let mut bad_adler = packed.clone();
        *bad_adler.last_mut().unwrap() ^= 1;
        assert_eq!(inflate(&bad_adler, &mut out), Err(INVALID_DATA));

        // Corrupt header/payload fails, and subsequent valid inflate on the
        // same thread still succeeds (verifies thread-local state reset).
        let mut bad_body = packed.clone();
        bad_body[2] ^= 0xFF;
        assert_eq!(inflate(&bad_body, &mut out), Err(INVALID_DATA));
        assert_eq!(inflate(&packed, &mut out), Ok(plain.len()));
        assert_eq!(out, plain);
    }


    /// (darkworldhm, fxceless #621) `VICTORY_DSTORAGE_FILE_REF=1`: the title
    /// releases its file right after enqueueing; the read still runs on it.
    #[test]
    fn a_file_released_after_enqueue_stays_open_until_its_read_is_done() {
        file_hold::FORCE.store(true, Ordering::Relaxed);
        let plain = pattern(4096);
        let (_dir, file) = file_with(&plain);
        let (queue, array) = (new_queue(0), status_array(1));
        let mut out = vec![0u8; 512];
        enqueue(
            queue,
            &request(0, out.as_mut_ptr().cast(), out.len(), file, 128, out.len()),
        );
        let release: extern "system" fn(*mut c_void) -> u32 = call(file, 0x10);
        assert_eq!(release(file), 1, "the queued read holds the file");
        enqueue_status(queue, array, 0);
        void(queue, 0x30);
        assert_eq!(wait(array, 0), S_OK);
        assert_eq!(out, plain[128..640]);
        void(queue, 0x40);
    }

    /// The same: a read the queue drops unstarted lets its file go.
    #[test]
    fn closing_a_queue_lets_go_of_its_unstarted_reads_files() {
        file_hold::FORCE.store(true, Ordering::Relaxed);
        let (_dir, file) = file_with(&pattern(256));
        let queue = new_queue(0);
        let mut out = [0u8; 64];
        enqueue(
            queue,
            &request(0, out.as_mut_ptr().cast(), out.len(), file, 0, out.len()),
        );
        let add: extern "system" fn(*mut c_void) -> u32 = call(file, 0x08);
        let release: extern "system" fn(*mut c_void) -> u32 = call(file, 0x10);
        assert_eq!(add(file), 3, "the title's, the read's and this one");
        assert_eq!(release(file), 2);
        void(queue, 0x40);
        assert_eq!(release(file), 0, "the read let its reference go");
    }

    /// Concurrency stress test under `VICTORY_DSTORAGE_POLL_WAIT=1` and
    /// `VICTORY_DSTORAGE_STAGING_MB=256`: 4 concurrent queues across all
    /// priorities running mixed raw, zlib, memory-source and physical-page
    /// reads with reused status entries and error segments. Proves:
    /// - zero lost wakeups / hangs under `DSTORAGE_POLL_WAIT=1`,
    /// - every destination byte is visible as soon as `IsComplete()` returns true,
    /// - strict status ordering and failure attribution,
    /// - staging accounting (`Lanes::staged`) stays bounded and drains to 0.
    #[test]
    fn concurrent_queues_poll_wait_and_256mb_staging_stress() {
        const TEST: &str = "modules::dstorage::tests::concurrent_queues_poll_wait_and_256mb_staging_stress";
        if std::env::var_os("VICTORY_DSTORAGE_POLL_WAIT").as_deref() != Some(std::ffi::OsStr::new("1"))
            || std::env::var_os("VICTORY_DSTORAGE_STAGING_MB").as_deref() != Some(std::ffi::OsStr::new("256"))
        {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([TEST, "--exact", "--test-threads=1"])
                .env("VICTORY_DSTORAGE_POLL_WAIT", "1")
                .env("VICTORY_DSTORAGE_STAGING_MB", "256")
                .output()
                .unwrap();
            let out = String::from_utf8_lossy(&output.stdout);
            let err = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "stress child failed:\nstdout: {out}\nstderr: {err}");
            assert!(out.contains("1 passed"), "stress child output:\n{out}");
            return;
        }

        // Verify staging limit picked up 256 MiB.
        assert_eq!(staging_limit(STAGING), 256 << 20);
        let set_staging: extern "system" fn(*mut c_void, u32) -> HRESULT = call(factory(), 0x40);
        assert_eq!(set_staging(factory(), STAGING as u32), S_OK);
        assert_eq!(scheduler().unwrap().lock().staging, 256 << 20);

        let raw_chunk = pattern(32 * 1024);
        let zlib_plain = pattern(48 * 1024);
        let zlib_packed = compress_zlib(&zlib_plain);
        let mut contents = raw_chunk.clone();
        let zlib_off = contents.len() as u64;
        contents.extend_from_slice(&zlib_packed);
        let file_len = contents.len() as u64;
        let (_dir, file) = file_with(&contents);
        let file_addr = file as usize;

        let create_q = |priority: i8| -> *mut c_void {
            let create: extern "system" fn(*mut c_void, *const QueueDesc, *const Guid, Out) -> HRESULT =
                call(factory(), 0x50);
            let desc = QueueDesc {
                source_type: 0,
                capacity: 64,
                priority,
                name: c"stress".as_ptr(),
                options: AUTO_SUBMIT_DISABLED,
            };
            let mut q = std::ptr::null_mut();
            assert_eq!(create(factory(), &desc, std::ptr::null(), &mut q), S_OK);
            q
        };

        let raw_ref = &raw_chunk;
        let zlib_plain_ref = &zlib_plain;
        let zlib_packed_ref = &zlib_packed;
        std::thread::scope(|s| {
            for (t, prio) in [-1i8, 0, 1, 2].into_iter().enumerate() {
                s.spawn(move || {
                    use crate::modules::xmem;
                    let queue = create_q(prio);
                    let array = status_array(4);
                    let file_ptr = file_addr as *const c_void;

                    // One physical page per thread for PAGE_DESTINATION reads.
                    let mut pages = [0usize; 1];
                    let mut n = 1usize;
                    assert_eq!(xmem::XMemAllocatePhysicalPages(0, &mut n, pages.as_mut_ptr()), 1);
                    let mapped = xmem::XMemVirtualAlloc(
                        std::ptr::null_mut(),
                        PAGE,
                        0x2000 | 0x2040_0000,
                        0,
                        0x04,
                    );
                    assert!(!mapped.is_null());
                    assert_eq!(xmem::XMemMapPhysicalPages(mapped, 1, pages.as_ptr()), mapped);

                    let done_fn: extern "system" fn(*mut c_void, u32) -> bool = call(array, 0x18);
                    let poll_tight = |idx: u32| -> HRESULT {
                        let start = Instant::now();
                        while !done_fn(array, idx) {
                            assert!(start.elapsed() < Duration::from_secs(10), "t={t} idx={idx} lost wakeup/hang");
                            std::thread::yield_now();
                        }
                        result(array, idx)
                    };

                    for round in 0..20usize {
                        let mut out_raw = vec![0xAAu8; raw_ref.len()];
                        let mut out_zlib = vec![0x55u8; zlib_plain_ref.len()];
                        let mut out_mem = vec![0x33u8; zlib_plain_ref.len()];
                        let mut out_eof = [0u8; 32];
                        let slot_ok = (round % 2) as u32;
                        let slot_err = 2 + (round % 2) as u32;

                        // Segment A: raw file read + zlib file read + mem zlib + physical-page zlib.
                        enqueue(queue, &request(0, out_raw.as_mut_ptr().cast(), out_raw.len(), file_ptr, 0, raw_ref.len()));
                        enqueue(queue, &request(ZLIB, out_zlib.as_mut_ptr().cast(), out_zlib.len(), file_ptr, zlib_off, zlib_packed_ref.len()));
                        enqueue(queue, &request(ZLIB | MEMORY_SOURCE, out_mem.as_mut_ptr().cast(), out_mem.len(), zlib_packed_ref.as_ptr().cast(), 0, zlib_packed_ref.len()));
                        let mut page_req = request(
                            ZLIB | PAGE_DESTINATION,
                            pages.as_mut_ptr().cast(),
                            zlib_plain_ref.len(),
                            file_ptr,
                            zlib_off,
                            zlib_packed_ref.len(),
                        );
                        page_req.page_offset = 128;
                        enqueue(queue, &page_req);
                        enqueue_status(queue, array, slot_ok);

                        // Segment B: intentional EOF read after segment A.
                        enqueue(queue, &request(0, out_eof.as_mut_ptr().cast(), out_eof.len(), file_ptr, file_len - 4, 32));
                        enqueue_status(queue, array, slot_err);

                        void(queue, 0x30); // Submit

                        assert_eq!(poll_tight(slot_ok), S_OK, "t={t} round={round} segment A");
                        assert_eq!(out_raw, *raw_ref, "t={t} round={round} raw bytes visible");
                        assert_eq!(out_zlib, *zlib_plain_ref, "t={t} round={round} zlib bytes visible");
                        assert_eq!(out_mem, *zlib_plain_ref, "t={t} round={round} mem bytes visible");
                        // SAFETY: mapped read-write physical page.
                        let page_seen = unsafe { std::slice::from_raw_parts(mapped.cast::<u8>().add(128), zlib_plain_ref.len()) };
                        assert_eq!(page_seen, &zlib_plain_ref[..], "t={t} round={round} physical page bytes visible");

                        assert_eq!(poll_tight(slot_err), END_OF_FILE, "t={t} round={round} segment B");
                    }

                    void(queue, 0x40); // Close
                    assert_eq!(xmem::XMemMapPhysicalPages(mapped, 1, std::ptr::null()), mapped);
                    assert_eq!(xmem::XMemFreePhysicalPages(1, pages.as_ptr()), 1);
                });
            }
        });
        assert_eq!(scheduler().unwrap().lock().staged, 0, "all staging bytes returned");
    }
}
