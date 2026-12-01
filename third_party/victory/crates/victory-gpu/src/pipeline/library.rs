//! Compiled host pipelines kept on disk, and the title pipelines worth
//! starting early (decision 0007, "Pipeline cache").
//!
//! 1. Every host pipeline goes into the host's pipeline library, named by
//!    a hash of all that its host description holds (the translated
//!    shaders' code, which changes when a translation does, our root
//!    signature, the graphics state). The library is saved under the cache
//!    folder; the host refuses a library of another adapter or driver, and
//!    an entry whose description differs, so neither is ever used.
//! 2. The title pipelines a run drew or dispatched with are listed by a key
//!    known when the title creates them (their shader containers and
//!    graphics state); the next run hands those to the workers at
//!    creation, during loading.
//!
//! Library calls overlap: the host documents the library as safe to use
//! from several threads ("The pipeline library is thread-safe to use, and
//! will internally synchronize as necessary", `CreatePipelineLibrary`,
//! Thread Safety), with one exception kept here: two loads of the same
//! pipeline are made one after the other ([`same_name`]). Under one lock of
//! ours for every call, the eight workers made pipelines one at a time:
//! 87 to 96 of 110 looks at each worker found it waiting for that lock
//! (run 49), and an earlier run's 2,300 pipelines, all in the library, were
//! still being loaded 46 s into the opening cutscene.
//! `VICTORY_LIBRARY_LOCK=1`: one call at a time, as before.
//!
//! The library's file is mapped, not read into memory ([`Blob`]): the host
//! keeps pointing into the bytes it was made from for as long as it lives,
//! and read into a buffer they were 1,352 MB of the process's own memory
//! for the whole run (run 60), all of it in physical memory. Mapped, the
//! pages are the file's: only those the host reads are in memory, and the
//! system can drop them without writing them anywhere. A save writes the
//! new library through a mapping of the new file in the same way (a buffer
//! of the library's size was made, filled and written out at each save).
//! `VICTORY_LIBRARY_MAP=0`: read and written through buffers, as before.
//!
//! The mapped file's handle stays open for as long as the mapping lives
//! ([`holds`]). A save renames the new library over the file this run has
//! mapped, and with the handle closed Windows then gives up the old file's
//! contents: every page of the mapping that is not in memory at that
//! moment, or leaves memory later (the trim below, or Windows taking pages
//! back), reads as zeros from then on. The host's library reads such pages
//! as stored pipelines; the driver, handed a pipeline of zeros, removes the
//! device with DXGI_ERROR_DRIVER_INTERNAL_ERROR (runs 72, 73 and 82, each
//! within 5 ms of the first library call after a save and a trim; and the
//! library run 77 saved from such pages was refused by run 78). Measured
//! with a 64 MB file written past the system's cache, mapped and replaced:
//! 16,352 of 16,384 pages read zeros with the handle closed, none with it
//! open (the test below). `VICTORY_LIBRARY_HANDLE=0`: closed, as before.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::collections::HashSet;
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard, OnceLock, RwLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{HSTRING, Interface, PCWSTR};

static DIR: OnceLock<PathBuf> = OnceLock::new();

/// The folder the library is kept in, if one was given.
pub(crate) fn dir() -> Option<&'static std::path::Path> {
    DIR.get().map(PathBuf::as_path)
}

/// Keeps the pipeline library and the early list in `dir` from now on.
pub fn use_pipeline_cache(dir: PathBuf) {
    let _ = DIR.set(super::samplers::cache_dir(dir));
}

/// Host pipelines created, loaded from the library, and title pipelines
/// started at creation, since the start.
pub(crate) static MADE: AtomicU64 = AtomicU64::new(0);
pub(crate) static LOADED: AtomicU64 = AtomicU64::new(0);
pub(crate) static EARLY: AtomicU64 = AtomicU64::new(0);
/// For the memory lines: the bytes of the library's file, kept in memory
/// while the library lives, and the bytes the last save wrote (a buffer of
/// that size is made, filled and written every time pipelines were added,
/// at most every 20 s).
pub(crate) static BLOB: AtomicU64 = AtomicU64::new(0);
pub(crate) static SAVED: AtomicU64 = AtomicU64::new(0);

/// When this run last serialized the whole pipeline library (`crate::host::now_ms`;
/// 0 until the first write, so the interval counts from process start).
static WRITTEN_AT: AtomicU64 = AtomicU64::new(0);

/// (realblastex/flamingo 2925971c) Whether a periodic save writes the whole
/// multi-GB pipeline library (`now`: clean-exit flush; `added`: new pipelines
/// stored since the last library write; `since_ms`: elapsed ms since the last
/// write). Batches by count (64 new pipelines) or time (10 minutes), while
/// always flushing any pending pipelines on clean exit (`now == true`).
fn library_due(now: bool, added: u64, since_ms: u64) -> bool {
    const MANY: u64 = 64;
    const WAIT_MS: u64 = 10 * 60 * 1000;
    added > 0 && (now || added >= MANY || since_ms >= WAIT_MS)
}

/// `VICTORY_LIBRARY_SAVE_BATCH=1` (live, off by default): batch full pipeline
/// library disk writes by count (64) or interval (10 min), flushing on exit.
fn save_batch_on() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_LIBRARY_SAVE_BATCH");
    ON.get_bool()
}

/// Whether the library's file is mapped ([`Blob`]) and saved through a
/// mapping. On by default; `VICTORY_LIBRARY_MAP=0` uses buffers, as before.
pub(crate) fn is_mapped() -> bool {
    mapped()
}

fn mapped() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_LIBRARY_MAP").is_none_or(|v| v != "0"))
}

/// Whether the mapped library file's handle is kept open while it is
/// mapped (see the module's notes: without it a save in the same run turns
/// the mapping's pages into zeros as they leave memory). On by default;
/// `VICTORY_LIBRARY_HANDLE=0` closes it after mapping, as before.
fn holds() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_LIBRARY_HANDLE").is_none_or(|v| v != "0"))
}

/// A whole file mapped into memory: read-only (the library's file) or
/// writable (the file a save fills). Unmapped when dropped.
struct Mapped {
    at: windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
    /// The file, for a mapping made by [`Mapped::open`] ([`holds`]): open
    /// until after the view is unmapped, so that the file a rename took
    /// the name from keeps its contents for the view.
    _file: Option<std::fs::File>,
}

impl Mapped {
    /// Maps `file` (`len` bytes, not zero) for reading, or for reading and
    /// writing.
    fn map(file: &std::fs::File, len: usize, write: bool) -> Option<Mapped> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MapViewOfFile, PAGE_READONLY, PAGE_READWRITE,
        };
        if len == 0 {
            return None;
        }
        // SAFETY: a file we hold open; the view keeps the file's pages
        // after the mapping object and the file are closed.
        let at = unsafe {
            let mapping = CreateFileMappingW(
                file.as_raw_handle(),
                std::ptr::null(),
                if write { PAGE_READWRITE } else { PAGE_READONLY },
                0,
                0,
                std::ptr::null(),
            );
            if mapping.is_null() {
                return None;
            }
            let at = MapViewOfFile(mapping, if write { FILE_MAP_WRITE } else { FILE_MAP_READ }, 0, 0, 0);
            CloseHandle(mapping);
            at
        };
        (!at.Value.is_null()).then_some(Mapped { at, len, _file: None })
    }

    /// The file at `path`, mapped for reading; `None` if it is not there,
    /// is empty or cannot be mapped.
    fn open(path: &std::path::Path) -> Option<Mapped> {
        Mapped::open_holding(path, holds())
    }

    /// As [`Mapped::open`]; `hold` says whether the file stays open with
    /// the mapping.
    fn open_holding(path: &std::path::Path, hold: bool) -> Option<Mapped> {
        // Opened as the standard library opens a file to read: others may
        // read, write, rename and delete it meanwhile, so a save still
        // renames the new library over this one.
        let file = std::fs::File::open(path).ok()?;
        let len = usize::try_from(file.metadata().ok()?.len()).ok()?;
        let mut mapped = Mapped::map(&file, len, false)?;
        if hold {
            mapped._file = Some(file);
        }
        Some(mapped)
    }

    /// A new file of `len` bytes at `path` (replacing what is there),
    /// mapped for writing.
    fn create(path: &std::path::Path, len: usize) -> Option<Mapped> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)
            .ok()?;
        file.set_len(len as u64).ok()?;
        Mapped::map(&file, len, true)
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: the view holds `len` readable bytes until dropped.
        unsafe { std::slice::from_raw_parts(self.at.Value.cast(), self.len) }
    }

    /// Only for a view made by [`Mapped::create`].
    fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: a writable view of `len` bytes, ours alone.
        unsafe { std::slice::from_raw_parts_mut(self.at.Value.cast(), self.len) }
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: our view.
        unsafe { windows_sys::Win32::System::Memory::UnmapViewOfFile(self.at) };
    }
}

/// The bytes a library is made from: the host reads them for as long as
/// the library lives, so they are kept beside it.
enum Blob {
    /// No file (an empty library).
    None,
    /// The file read into memory (`VICTORY_LIBRARY_MAP=0`, tests, or a file
    /// that could not be mapped).
    Held(Vec<u8>),
    /// The file itself, mapped.
    Mapped(Mapped),
}

impl Blob {
    /// The library file in `dir`: a library a save left beside it
    /// ([`NEXT_FILE`]) takes its place first.
    fn of(dir: &std::path::Path) -> Blob {
        let path = dir.join(LIBRARY_FILE);
        let next = dir.join(NEXT_FILE);
        if next.exists() && std::fs::rename(&next, &path).is_err() {
            tracing::warn!("the host pipeline library saved last could not take the old one's place");
        }
        if mapped()
            && let Some(file) = Mapped::open(&path)
        {
            return Blob::Mapped(file);
        }
        match std::fs::read(&path) {
            Ok(bytes) if !bytes.is_empty() => Blob::Held(bytes),
            _ => Blob::None,
        }
    }

    fn bytes(&self) -> &[u8] {
        match self {
            Blob::None => &[],
            Blob::Held(bytes) => bytes,
            Blob::Mapped(file) => file.bytes(),
        }
    }
}

/// The mapped library file's view (address, bytes; 0: not mapped), when a
/// pipeline was last loaded from the library (`crate::host::now_ms`), and
/// whether the view's pages were let go since ([`trim`]).
static VIEW: [std::sync::atomic::AtomicUsize; 2] = [const { std::sync::atomic::AtomicUsize::new(0) }; 2];
static LOADED_AT: AtomicU64 = AtomicU64::new(0);
static TRIMMED: AtomicBool = AtomicBool::new(false);
/// The bytes of the view let go so far, for the memory line.
pub(crate) static TRIMMED_BYTES: AtomicU64 = AtomicU64::new(0);
/// When the view's pages were last let go (`crate::host::now_ms`), and how
/// often and when a save of this run last renamed a new library over the
/// mapped file: for [`removal_note`].
static TRIMMED_AT: AtomicU64 = AtomicU64::new(0);
static REPLACED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The library calls running now: thread, what (load, make, store,
/// serialise), the pipeline, and since when (`crate::host::now_us`).
static CALLS: Mutex<Vec<(u32, &'static str, String, u64)>> = Mutex::new(Vec::new());

thread_local! {
    /// The pipeline this thread is making (its shaders), for [`CALLS`].
    static LABEL: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Names the pipeline this thread makes next.
pub(crate) fn label(text: String) {
    LABEL.with(|l| *l.borrow_mut() = text);
}

/// A library call of this thread, listed in [`CALLS`] until dropped.
struct Call(u32, u64);

fn call(what: &'static str, name: &str) -> Call {
    let (thread, since) = (crate::host::thread_id(), crate::host::now_us());
    let label = LABEL.with(|l| l.borrow().clone());
    CALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((thread, what, format!("{name} {label}"), since));
    Call(thread, since)
}

impl Drop for Call {
    fn drop(&mut self) {
        CALLS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| (c.0, c.3) != (self.0, self.1));
    }
}

/// For the report when the host device is removed: the library calls
/// running at that moment, whether this run replaced the mapped file and
/// let its pages go, and how many pages of the mapping read as zeros now.
/// A library holds no page of zeros (the 259 MB one of run 83 has no run of
/// 2,048 zero bytes): each such page is one whose contents were lost (see
/// the module's notes), and a pipeline stored there is what the driver was
/// handed.
pub(crate) fn removal_note() -> String {
    use std::fmt::Write;
    let now = crate::host::now_us();
    let mut text = String::from("pipeline library: ");
    {
        let calls = CALLS.lock().unwrap_or_else(|e| e.into_inner());
        if calls.is_empty() {
            text.push_str("no call running");
        }
        for (i, (thread, what, name, since)) in calls.iter().enumerate() {
            let _ = write!(
                text,
                "{}{what} of {name} running for {:.1} ms on thread {thread}",
                if i == 0 { "" } else { ", " },
                now.saturating_sub(*since) as f64 / 1000.0
            );
        }
    }
    let (at, len) = (VIEW[0].load(Ordering::Relaxed), VIEW[1].load(Ordering::Relaxed));
    if at == 0 {
        text.push_str("; its file is not mapped");
        return text;
    }
    let ago = |ms: u64| crate::host::now_ms().saturating_sub(ms) as f64 / 1000.0;
    let _ = write!(
        text,
        "; its file is mapped ({len} bytes), the handle {}",
        if holds() { "kept open" } else { "closed (VICTORY_LIBRARY_HANDLE=0)" }
    );
    match REPLACED[0].load(Ordering::Relaxed) {
        0 => text.push_str("; this run has not replaced the file"),
        n => {
            let _ = write!(
                text,
                "; this run replaced the file under the mapping {n} times, last {:.1} s ago",
                ago(REPLACED[1].load(Ordering::Relaxed))
            );
        }
    }
    if TRIMMED_BYTES.load(Ordering::Relaxed) > 0 {
        let _ = write!(text, "; its pages were last let go {:.1} s ago", ago(TRIMMED_AT.load(Ordering::Relaxed)));
    }
    // Within two seconds: pages not in memory come from the disk.
    let started = std::time::Instant::now();
    // SAFETY: the view lives as long as the library, which is never dropped.
    let bytes = unsafe { std::slice::from_raw_parts(at as *const u8, len) };
    let (mut zero, mut looked, mut first) = (0u64, 0u64, None);
    for (n, page) in bytes.chunks(4096).enumerate() {
        if n % 4096 == 0 && started.elapsed() > std::time::Duration::from_secs(2) {
            break;
        }
        looked += 1;
        if page.iter().all(|&b| b == 0) {
            zero += 1;
            if first.is_none() {
                first = Some(n);
            }
        }
    }
    let _ = write!(text, "; {zero} of the {looked} pages looked at read as zeros now");
    if let Some(first) = first {
        let _ = write!(text, " (the first is page {first}): the library's contents were lost there");
    }
    text
}

/// Lets the mapped library file's pages go from the process's memory once
/// no pipeline has been loaded for ten seconds. The host reads nearly the
/// whole file while the early pipelines load (run 65: all 1,490 MB of it
/// were in the process's memory a minute in, and 1,300 MB still at the
/// end, on a PC with 2 GB free); after that it reads the file again only
/// when a new pipeline loads. Pages let go stay in Windows' file cache
/// while nothing else wants the memory, and come back on the next read.
/// Called once a second by the sweep; does its work on a thread of its own
/// (hundreds of thousands of pages), once after each burst of loads.
/// `VICTORY_LIBRARY_TRIM=0`: the pages stay until Windows takes them.
pub(crate) fn trim() {
    static ON: OnceLock<bool> = OnceLock::new();
    let (at, len) = (VIEW[0].load(Ordering::Relaxed), VIEW[1].load(Ordering::Relaxed));
    if at == 0
        || TRIMMED.load(Ordering::Relaxed)
        || !*ON.get_or_init(|| std::env::var_os("VICTORY_LIBRARY_TRIM").is_none_or(|v| v != "0"))
    {
        return;
    }
    let quiet_ms = crate::host::ram_idle_ms(crate::host::available_physical_ram());
    if crate::host::now_ms() < LOADED_AT.load(Ordering::Relaxed) + quiet_ms
        || TRIMMED.swap(true, Ordering::Relaxed)
    {
        return;
    }
    let work = move || {
        // SAFETY: the view lives as long as the library, which is never
        // dropped. Unlocking pages that are not locked fails, as expected,
        // and takes them out of the working set: the documented way to let
        // pages of a mapped file go.
        unsafe { windows_sys::Win32::System::Memory::VirtualUnlock(at as *const _, len) };
        TRIMMED_BYTES.fetch_add(len as u64, Ordering::Relaxed);
        TRIMMED_AT.store(crate::host::now_ms(), Ordering::Relaxed);
        crate::host::trail(|| format!("pipeline library: the mapped file's pages let go from memory ({len} bytes)"));
    };
    if std::thread::Builder::new().name("victory-library-trim".into()).spawn(move || {
        crate::topology::pin_background("victory-library-trim");
        work();
    }).is_err() {
        TRIMMED.store(false, Ordering::Relaxed);
    }
}

struct Library {
    library: ID3D12PipelineLibrary1,
    /// The blob the library was made from: it must outlive the library.
    _blob: Blob,
    /// Pipelines stored since the last save.
    added: AtomicU64,
    /// Stores share it and a save takes it alone: the size the library
    /// asks for must still be its size when it is written out.
    saving: RwLock<()>,
}

// SAFETY: D3D12 objects are free-threaded, and the library synchronises
// its own calls (see the module's notes); what it does not, two loads of
// one name, is serialised by `same_name`.
unsafe impl Send for Library {}
// SAFETY: as above; the other fields are an atomic and a lock.
unsafe impl Sync for Library {}

/// Held by a load of the pipeline named `name`: loads of the same name
/// wait for each other (the host's one exception to the library's thread
/// safety: such a load may change that pipeline's entry). Names share 64
/// locks, so two different names seldom wait. With
/// `VICTORY_LIBRARY_NAME_LOCK=1` (fxceless #1442) only loads of the very
/// same name wait ([`exact_name`]): two names on one of the 64 locks no
/// longer wait for each other's driver call, which can take seconds.
fn same_name(name: &str) -> NameLoad<'_> {
    static ON: OnceLock<bool> = OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("VICTORY_LIBRARY_NAME_LOCK").is_some_and(|v| v == "1")) {
        NameLoad::Exact(exact_name(name))
    } else {
        NameLoad::Striped(striped_name(name))
    }
}

/// What [`same_name`] holds until the load is done.
#[allow(dead_code)]
enum NameLoad<'a> {
    Striped(MutexGuard<'static, ()>),
    Exact(ExactLoad<'a>),
}

/// One of 64 locks, by the name's hash.
fn striped_name(name: &str) -> MutexGuard<'static, ()> {
    static LOADING: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];
    let at = name.bytes().fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(usize::from(b)));
    LOADING[at % LOADING.len()].lock().unwrap_or_else(|e| e.into_inner())
}

/// The names with a load running now ([`exact_name`]).
static EXACT_LOADING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
static EXACT_DONE: Condvar = Condvar::new();

/// A load of the name it holds, in [`EXACT_LOADING`] until dropped.
struct ExactLoad<'a>(&'a str);

impl Drop for ExactLoad<'_> {
    fn drop(&mut self) {
        EXACT_LOADING.lock().unwrap_or_else(|e| e.into_inner()).remove(self.0);
        EXACT_DONE.notify_all();
    }
}

/// Waits while a load of `name` runs, then marks it running; the set's
/// lock is not held during the host's call.
fn exact_name(name: &str) -> ExactLoad<'_> {
    let loading = EXACT_LOADING.lock().unwrap_or_else(|e| e.into_inner());
    let mut loading = EXACT_DONE
        .wait_while(loading, |loading| loading.contains(name))
        .unwrap_or_else(|e| e.into_inner());
    loading.insert(name.to_owned());
    ExactLoad(name)
}

/// With `VICTORY_LIBRARY_LOCK=1`: held by every library call, as before.
fn one_call() -> Option<MutexGuard<'static, ()>> {
    static ON: OnceLock<bool> = OnceLock::new();
    static CALLING: Mutex<()> = Mutex::new(());
    ON.get_or_init(|| std::env::var_os("VICTORY_LIBRARY_LOCK").is_some_and(|v| v == "1"))
        .then(|| CALLING.lock().unwrap_or_else(|e| e.into_inner()))
}

const LIBRARY_FILE: &str = "host-pipelines.bin";
/// A saved library that could not replace [`LIBRARY_FILE`] while this run
/// had it mapped (a system that refuses to replace a mapped file): the next
/// start renames it over the library first ([`Blob::of`]).
const NEXT_FILE: &str = "host-pipelines.next";
const EARLY_FILE: &str = "early-pipelines.txt";
/// Title pipelines listed for an early start, at most.
const EARLY_MAX: usize = 8192;

static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();

/// (`VICTORY_LIBRARY_BESIDE`, [`super::library_beside`]) Opens the library
/// on a thread of its own now (called as the host device is made; the
/// thread waits for it), if a folder for it was given.
pub(crate) fn open_soon() {
    if !super::library_beside::on() || DIR.get().is_none() || LIBRARY.get().is_some() {
        return;
    }
    let spawned = std::thread::Builder::new().name("victory-library-open".into()).spawn(|| {
        let began = std::time::Instant::now();
        let _ = library();
        tracing::info!(
            ms = began.elapsed().as_millis() as u64,
            made_beside = super::library_beside::made(),
            "host pipeline library opened ahead (VICTORY_LIBRARY_BESIDE): pipelines waited for meanwhile made beside it"
        );
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "no thread to open the host pipeline library ahead");
    }
}

/// Whether the library is to be opened and is not open yet.
pub(crate) fn opening() -> bool {
    DIR.get().is_some() && LIBRARY.get().is_none()
}

fn library() -> Option<&'static Library> {
    LIBRARY
        .get_or_init(|| {
            let device = crate::host::host()?.device.cast::<ID3D12Device1>().ok()?;
            // A library filled before static samplers were made in a kept
            // order (`super::samplers`) holds pipelines of any order: a
            // pipeline loaded from it may sample with other samplers than
            // its root signature names (fxceless issue #1459). It is let go once.
            if let Some(d) = DIR.get()
                && super::samplers::on()
                && !super::samplers::listed_at_start(d)
            {
                unlisted(d);
            }
            if let (Some(d), Some(cap)) = (DIR.get(), super::library_cap::cap()) {
                super::library_cap::at_open(d, &[LIBRARY_FILE, NEXT_FILE], cap);
            }
            let opening = std::time::Instant::now();
            let blob = DIR.get().map_or(Blob::None, |d| Blob::of(d));
            let library = open(&device, blob);
            super::boot_waits::opened(opening.elapsed());
            if library.is_none() {
                tracing::warn!("no host pipeline library: pipelines are not kept");
            }
            library
        })
        .as_ref()
}

/// Removes the library in `dir`, and one a save left beside it: they were
/// filled with no list of static samplers beside them.
fn unlisted(dir: &std::path::Path) {
    for name in [LIBRARY_FILE, NEXT_FILE] {
        let path = dir.join(name);
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        match std::fs::remove_file(&path) {
            Ok(()) => tracing::info!(
                file = name,
                mb = meta.len() >> 20,
                "the host pipeline library of before the static samplers' kept order is let go: its pipelines are made again"
            ),
            Err(e) => tracing::warn!(error = %e, file = name, "an old host pipeline library could not be removed; it is used as it is"),
        }
    }
}

/// The library in `blob`, or an empty one if the host rejects the blob (an
/// adapter or driver change, damage).
fn open(device: &ID3D12Device1, blob: Blob) -> Option<Library> {
    let make = |bytes: &[u8]| -> windows::core::Result<ID3D12PipelineLibrary1> {
        // SAFETY: the bytes outlive the library (kept beside it).
        unsafe {
            if bytes.is_empty() {
                let mut raw: *mut std::ffi::c_void = std::ptr::null_mut();
                (windows::core::Interface::vtable(device).CreatePipelineLibrary)(
                    windows::core::Interface::as_raw(device),
                    std::ptr::null(),
                    0,
                    &<ID3D12PipelineLibrary as windows::core::Interface>::IID,
                    &mut raw,
                )
                .ok()?;
                <ID3D12PipelineLibrary as windows::core::Interface>::from_raw(raw).cast()
            } else {
                device.CreatePipelineLibrary::<ID3D12PipelineLibrary>(bytes)?.cast()
            }
        }
    };
    if !blob.bytes().is_empty() {
        match make(blob.bytes()) {
            Ok(library) => {
                let bytes = blob.bytes().len();
                BLOB.store(bytes as u64, Ordering::Relaxed);
                tracing::info!(bytes, mapped = matches!(blob, Blob::Mapped(_)), "host pipeline library loaded");
                if let Blob::Mapped(file) = &blob {
                    VIEW[1].store(file.len, Ordering::Relaxed);
                    VIEW[0].store(file.at.Value as usize, Ordering::Relaxed);
                    LOADED_AT.store(crate::host::now_ms(), Ordering::Relaxed);
                    if prefetch_on() {
                        prefetch(file.at.Value as usize, file.len);
                    }
                }
                return Some(Library {
                    library,
                    _blob: blob,
                    added: AtomicU64::new(0),
                    saving: RwLock::new(()),
                });
            }
            Err(e) => tracing::info!(error = %e, "host pipeline library rejected; starting an empty one"),
        }
    } else {
        tracing::info!("no host pipeline library yet; starting an empty one");
    }
    // The rejected bytes are let go (a mapped file is unmapped) before the
    // empty library is made: nothing reads them any more.
    drop(blob);
    let library = make(&[]).ok()?;
    Some(Library {
        library,
        _blob: Blob::None,
        added: AtomicU64::new(0),
        saving: RwLock::new(()),
    })
}

/// (avatarmanz #443) Whether the mapped library's file is read ahead of
/// the loads, once, at its opening ([`prefetch`]). Off by default;
/// `VICTORY_LIBRARY_PREFETCH=1`.
fn prefetch_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_LIBRARY_PREFETCH").is_some_and(|v| v == "1"))
}

/// Free physical memory below which the read ahead stops.
const PREFETCH_MIN_FREE: u64 = 6 << 30;
/// Read ahead in parts of this size, between which the free memory is
/// looked at again.
const PREFETCH_PART: usize = 64 << 20;

/// The next part to read ahead of `len` bytes, `done` of them read, with
/// `free` bytes of physical memory free: `None` once all is read or memory
/// is short.
fn prefetch_part(done: usize, len: usize, free: Option<u64>) -> Option<usize> {
    if done >= len || free.is_some_and(|f| f < PREFETCH_MIN_FREE) {
        return None;
    }
    Some(PREFETCH_PART.min(len - done))
}

/// Reads the mapped library's file (`len` bytes at `at`) into memory on a
/// thread of its own, in the background mode (lowest CPU, I/O and memory
/// priority), before the early pipelines' loads fault its pages in one at a
/// time. The pages go to Windows' file cache (standby, at low memory
/// priority), not to the process's working set (`PrefetchVirtualMemory`,
/// Remarks): a load then finds them there. It costs up to the file's size
/// of the file cache, which Windows gives to whatever wants memory first,
/// and a read of the whole file while the title loads; it stops when less
/// than [`PREFETCH_MIN_FREE`] is free.
fn prefetch(at: usize, len: usize) {
    let work = move || {
        use windows_sys::Win32::System::Memory::{PrefetchVirtualMemory, WIN32_MEMORY_RANGE_ENTRY};
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcess, GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
        };
        // SAFETY: a plain call on our own thread.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
        let began = std::time::Instant::now();
        let mut done = 0usize;
        let mut free = crate::host::available_physical_ram();
        while let Some(part) = prefetch_part(done, len, free) {
            let range = WIN32_MEMORY_RANGE_ENTRY { VirtualAddress: (at + done) as *mut _, NumberOfBytes: part };
            // SAFETY: a range of the view, which lives as long as the
            // library (never dropped).
            if unsafe { PrefetchVirtualMemory(GetCurrentProcess(), 1, &range, 0) } == 0 {
                break;
            }
            done += part;
            free = crate::host::available_physical_ram();
        }
        tracing::info!(
            bytes = done,
            of = len,
            ms = began.elapsed().as_millis() as u64,
            free_at_end = free,
            "host pipeline library read ahead (VICTORY_LIBRARY_PREFETCH)"
        );
    };
    if let Err(e) = std::thread::Builder::new().name("victory-library-prefetch".into()).spawn(work) {
        tracing::warn!(error = %e, "no thread to read the host pipeline library ahead");
    }
}

/// A pipeline's name in the library: the hash of what its host
/// description holds.
pub(crate) fn name(kind: &str, root: &[u8], code: &[&[u8]], state: &str) -> String {
    let mut h = blake3::Hasher::new();
    for part in [kind.as_bytes(), root].into_iter().chain(code.iter().copied()).chain([state.as_bytes()]) {
        h.update(&(part.len() as u64).to_le_bytes());
        h.update(part);
    }
    h.finalize().to_hex()[..32].to_owned()
}

/// The pipeline named `name`: loaded from the library by `load` if it is
/// there with the same description, else made by `create` and stored.
pub(crate) fn pipeline(
    name: &str,
    load: impl FnOnce(&ID3D12PipelineLibrary1, PCWSTR) -> windows::core::Result<ID3D12PipelineState>,
    create: impl FnOnce() -> windows::core::Result<ID3D12PipelineState>,
) -> windows::core::Result<ID3D12PipelineState> {
    let wide = HSTRING::from(name);
    // A compile: draws waiting for it may stop (`make::compile_begins`).
    let create = || {
        super::make::compile_begins();
        create()
    };
    if super::library_beside::around(LIBRARY.get().is_some()) {
        MADE.fetch_add(1, Ordering::Relaxed);
        return create();
    }
    let open_part = super::boot_waits::part(super::boot_waits::OPEN);
    let Some(library) = library() else {
        MADE.fetch_add(1, Ordering::Relaxed);
        return create();
    };
    drop(open_part);
    let began = std::time::Instant::now();
    let loaded = {
        let _part = super::boot_waits::part(super::boot_waits::LOAD);
        let _all = one_call();
        let _one = same_name(name);
        let _call = call("load", name);
        load(&library.library, PCWSTR(wide.as_ptr()))
    };
    // The load read the library's file (see `trim`).
    LOADED_AT.store(crate::host::now_ms(), Ordering::Relaxed);
    TRIMMED.store(false, Ordering::Relaxed);
    let refused = match loaded {
        Ok(pso) => {
            LOADED.fetch_add(1, Ordering::Relaxed);
            crate::host::trail(|| {
                let label = LABEL.with(|l| l.borrow().clone());
                format!("pipeline library: loaded {label} in {:.1} ms", began.elapsed().as_secs_f64() * 1e3)
            });
            return Ok(pso);
        }
        Err(e) => e,
    };
    // Compiled outside any lock: compiles take up to seconds.
    let pso = {
        let _part = super::boot_waits::part(super::boot_waits::CREATE);
        let _call = call("make", name);
        create()?
    };
    MADE.fetch_add(1, Ordering::Relaxed);
    crate::host::trail(|| {
        let label = LABEL.with(|l| l.borrow().clone());
        format!(
            "pipeline library: made {label} in {:.1} ms (the library did not load it: {refused})",
            began.elapsed().as_secs_f64() * 1e3
        )
    });
    let _all = one_call();
    match library.saving.try_read() {
        Ok(_stores) => store(library, &wide, &pso),
        Err(std::sync::TryLockError::Poisoned(e)) => {
            let _stores = e.into_inner();
            store(library, &wide, &pso);
        }
        // A save is serialising the library (seconds, for 1.2 GB): the
        // pipeline goes to its draws now and into the library after the
        // save (the worker waited out the save, and its draws were dropped
        // meanwhile).
        Err(std::sync::TryLockError::WouldBlock) => {
            lock_unstored().0.push((wide, pso.clone()));
        }
    }
    Ok(pso)
}

fn store(library: &Library, name: &HSTRING, pso: &ID3D12PipelineState) {
    if super::library_cap::past() {
        return;
    }
    let _call = call("store", &name.to_string());
    // SAFETY: a live pipeline; a name already stored (a description that
    // differs) is refused, which leaves the library as it was.
    match unsafe { library.library.StorePipeline(PCWSTR(name.as_ptr()), pso) } {
        Ok(()) => {
            library.added.fetch_add(1, Ordering::Relaxed);
        }
        Err(e) => {
            if STORE_REFUSED.fetch_add(1, Ordering::Relaxed) < 4 {
                tracing::info!(error = %e, %name, "host pipeline library refused to store a pipeline");
            }
        }
    }
}

/// Pipelines the library refused to store (a run that made 257 saved none).
static STORE_REFUSED: AtomicU64 = AtomicU64::new(0);

/// Pipelines made while a save held the library, to store after it.
struct Unstored(Vec<(HSTRING, ID3D12PipelineState)>);
// SAFETY: D3D12 pipeline states are free-threaded.
unsafe impl Send for Unstored {}

fn lock_unstored() -> MutexGuard<'static, Unstored> {
    static UNSTORED: Mutex<Unstored> = Mutex::new(Unstored(Vec::new()));
    UNSTORED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Stores the pipelines made during a save.
fn store_unstored(library: &Library) {
    let unstored = std::mem::take(&mut lock_unstored().0);
    if unstored.is_empty() {
        return;
    }
    let _all = one_call();
    let _stores = library.saving.read().unwrap_or_else(|e| e.into_inner());
    for (name, pso) in &unstored {
        store(library, name, pso);
    }
}

/// Writes the library and the early list if pipelines were added since the
/// last save and `SAVE_EVERY` has passed (or `now`).
pub(crate) fn save(now: bool) {
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    const SAVE_EVERY: std::time::Duration = std::time::Duration::from_secs(20);
    let (Some(dir), Some(library)) = (DIR.get(), library()) else { return };
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if !now && last.is_some_and(|t| t.elapsed() < SAVE_EVERY) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    if let Err(e) = std::fs::create_dir_all(dir) {
        tracing::warn!(error = %e, "host pipeline library not saved");
        return;
    }
    super::recipe::save(dir);
    store_unstored(library);
    let tmp = dir.join(LIBRARY_FILE).with_extension("tmp");
    // The bytes of the library written to `tmp`; 0 when no pipeline was
    // added: the library on disk is then what it was, and only the early
    // list is written (a title pipeline first drawn with wrote all 1,352 MB
    // of the library again: run 60's second save).
    let bytes = {
        let _all = one_call();
        // No store between asking the size and writing; loads go on.
        let _alone = library.saving.write().unwrap_or_else(|e| e.into_inner());
        let added = library.added.load(Ordering::Relaxed);
        let since = crate::host::now_ms().saturating_sub(WRITTEN_AT.load(Ordering::Relaxed));
        let due = if save_batch_on() {
            library_due(now, added, since)
        } else {
            added > 0
        };
        let used_changed = used().as_mut().is_some_and(|e| std::mem::take(&mut e.changed));
        if !used_changed && !due {
            return;
        }
        // SAFETY: a plain query.
        let size_now = || unsafe { library.library.GetSerializedSize() } as u64;
        if !due {
            0
        } else if super::library_cap::at_save_now(dir, size_now) {
            0
        } else {
            // SAFETY: a plain query.
            let size = unsafe { library.library.GetSerializedSize() };
            let _call = call("serialise", "the whole library");
            if let Err(e) = serialise(&library.library, &tmp, size) {
                tracing::warn!(error = %e, "host pipeline library not serialised");
                let _ = std::fs::remove_file(&tmp);
                return;
            }
            library.added.store(0, Ordering::Relaxed);
            WRITTEN_AT.store(crate::host::now_ms(), Ordering::Relaxed);
            SAVED.store(size as u64, Ordering::Relaxed);
            size
        }
    };
    store_unstored(library);
    // With what earlier runs listed: a run that asks for no title pipeline
    // (`victory warm`) wrote an empty list over theirs, and the next world
    // began with every pipeline still to be asked for.
    let used: Vec<String> = used().iter().flat_map(|e| e.lines()).map(str::to_owned).collect();
    let library_written = if bytes > 0 { replace_library(dir, &tmp) } else { Ok(()) };
    if bytes > 0 && library_written.is_ok() {
        // In place unless the system refused and the new one waits beside it.
        let in_place = !dir.join(NEXT_FILE).exists();
        if in_place && VIEW[0].load(Ordering::Relaxed) != 0 {
            REPLACED[1].store(crate::host::now_ms(), Ordering::Relaxed);
            REPLACED[0].fetch_add(1, Ordering::Relaxed);
        }
        crate::host::trail(|| {
            format!(
                "pipeline library: saved {bytes} bytes, {}",
                if in_place { "renamed over the library's file" } else { "left beside the library's file for the next start" }
            )
        });
    }
    let written = library_written
        .and_then(|()| write_atomically(&dir.join(EARLY_FILE), used.join("\n").as_bytes()));
    match written {
        Ok(()) => tracing::info!(
            bytes,
            early = used.len(),
            made = MADE.load(Ordering::Relaxed),
            loaded = LOADED.load(Ordering::Relaxed),
            started_early = EARLY.load(Ordering::Relaxed),
            store_refused = STORE_REFUSED.load(Ordering::Relaxed),
            "host pipeline library saved"
        ),
        Err(e) => tracing::warn!(error = %e, "host pipeline library not saved"),
    }
    super::eager::log();
    super::pso_canon::log();
}

/// Writes the library's `size` serialised bytes to the file `tmp`: through
/// a mapping of that file, so that the bytes are the file's pages and not
/// 1.3 GB more of the process's own memory for the seconds a save takes;
/// through a buffer where the file cannot be mapped (and with
/// `VICTORY_LIBRARY_MAP=0`).
fn serialise(library: &ID3D12PipelineLibrary1, tmp: &std::path::Path, size: usize) -> std::io::Result<()> {
    let failed = |e: windows::core::Error| std::io::Error::other(e.to_string());
    if mapped()
        && let Some(mut file) = Mapped::create(tmp, size)
    {
        // SAFETY: a buffer of the size the library asks for.
        return unsafe { library.Serialize(file.bytes_mut()) }.map_err(failed);
    }
    if mapped() {
        let why = std::io::Error::last_os_error();
        tracing::warn!(bytes = size, error = %why, "the new host pipeline library's file could not be made and mapped: written through a buffer");
    }
    let mut bytes = zeroed(size)?;
    // SAFETY: a buffer of the size the library asks for.
    unsafe { library.Serialize(&mut bytes) }.map_err(failed)?;
    std::fs::write(tmp, &bytes)
}

/// (lowmem #463) `size` zeroed bytes, or an error when the heap has no
/// block that large: a save is then skipped, where `vec![0; size]` ended the
/// process (`memory allocation of 711260526 bytes failed` on a 31 GB PC).
fn zeroed(size: usize) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size).map_err(|e| {
        std::io::Error::new(std::io::ErrorKind::OutOfMemory, format!("no buffer of {size} bytes for the library: {e}"))
    })?;
    bytes.resize(size, 0);
    Ok(bytes)
}

/// Renames the written library `tmp` over the library's file in `dir`. This
/// run may have that file mapped: Windows 11 replaces a mapped file, and
/// the mapping goes on reading the old one for as long as a handle on it
/// is open ([`holds`]; with none, only the pages in memory at that moment
/// stay: the rest read as zeros). Where a system refuses, the new library
/// is left beside it as [`NEXT_FILE`] for the next start. A [`NEXT_FILE`] an
/// earlier save of this run left is removed once a later one is renamed in
/// place: [`Blob::of`] would otherwise put that older library over the newer
/// one at the next start, and every pipeline saved since would be made again.
fn replace_library(dir: &std::path::Path, tmp: &std::path::Path) -> std::io::Result<()> {
    if std::fs::rename(tmp, dir.join(LIBRARY_FILE)).is_err() {
        return std::fs::rename(tmp, dir.join(NEXT_FILE));
    }
    let next = dir.join(NEXT_FILE);
    if next.exists()
        && let Err(e) = std::fs::remove_file(&next)
    {
        tracing::warn!(error = %e, "an older host pipeline library left beside the library could not be removed: the next start takes it");
    }
    Ok(())
}

/// Writes `bytes` to a temporary file beside `path`, then renames it over
/// `path`: a reader never sees a part.
fn write_atomically(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// Title pipeline keys requested by draws or dispatches (this run and the
/// last), in the order to make them early ([`super::early`]).
static USED: Mutex<Option<super::early::Early>> = Mutex::new(None);

fn used() -> std::sync::MutexGuard<'static, Option<super::early::Early>> {
    let mut used = USED.lock().unwrap_or_else(|e| e.into_inner());
    if used.is_none() {
        let listed = DIR
            .get()
            .and_then(|d| std::fs::read_to_string(d.join(EARLY_FILE)).ok())
            .unwrap_or_default();
        let early = super::early::Early::read(&listed, EARLY_MAX);
        tracing::info!(pipelines = early.len(), "title pipelines to start early");
        *used = Some(early);
    }
    used
}

/// The rank to make the title pipeline with `key` early at (lowest first),
/// if it was requested in this or an earlier run.
pub(crate) fn wanted_early(key: &str) -> Option<u32> {
    used().as_ref().and_then(|e| e.rank(key))
}

/// A draw or dispatch requested the title pipeline with `key`.
pub(crate) fn note_used(key: &str) {
    if let Some(early) = used().as_mut() {
        early.note(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (realblastex/flamingo 2925971c) 150 pipelines at start, then one every 40 s
    /// for 28 minutes, with save requested after each (at most every 20 s) and a
    /// clean-exit flush: unbatched writes the whole library 43 times; batched writes 4.
    #[test]
    fn the_library_is_written_in_batches() {
        assert!(!library_due(true, 0, 0), "nothing added: nothing to write");
        assert!(library_due(true, 1, 0), "clean exit flushes pending pipelines");
        assert!(!library_due(false, 63, 599_999));
        assert!(library_due(false, 64, 0));
        assert!(library_due(false, 1, 600_000));
        let mut events = vec![(60_000u64, 150u64)];
        events.extend((1..=42).map(|i| (60_000 + i * 40_000, 1)));
        let writes = |batch: bool| {
            let (mut writes, mut added, mut written_at, mut asked_at) = (0, 0, 0, 0);
            for &(at, n) in &events {
                added += n;
                if asked_at != 0 && at < asked_at + 20_000 {
                    continue;
                }
                asked_at = at;
                let due = if batch {
                    library_due(false, added, at - written_at)
                } else {
                    added > 0
                };
                if due {
                    (writes, added, written_at) = (writes + 1, 0, at);
                }
            }
            writes + u32::from(library_due(true, added, 0))
        };
        assert_eq!((writes(false), writes(true)), (43, 4));
    }

    #[test]
    fn a_library_buffer_the_heap_cannot_give_is_an_error() {
        let refused = zeroed(isize::MAX as usize).unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::OutOfMemory);
        assert_eq!(zeroed(3).unwrap(), [0, 0, 0]);
    }

    #[test]
    fn save_batch_switch_is_live_and_defaults_off() {
        victory_core::settings::check_live(
            "VICTORY_LIBRARY_SAVE_BATCH",
            "1",
            save_batch_on,
            false,
            true,
        );
    }

    /// (avatarmanz #443) The read ahead goes in parts, the last one short,
    /// and stops when memory is short (a free amount not known does not
    /// stop it).
    #[test]
    fn the_read_ahead_goes_in_parts_while_memory_is_free() {
        let plenty = Some(PREFETCH_MIN_FREE);
        let len = 2 * PREFETCH_PART + 5;
        assert_eq!(prefetch_part(0, len, plenty), Some(PREFETCH_PART));
        assert_eq!(prefetch_part(PREFETCH_PART, len, None), Some(PREFETCH_PART));
        assert_eq!(prefetch_part(2 * PREFETCH_PART, len, plenty), Some(5));
        assert_eq!(prefetch_part(len, len, plenty), None);
        assert_eq!(prefetch_part(0, len, Some(PREFETCH_MIN_FREE - 1)), None);
        assert_eq!(prefetch_part(0, 0, plenty), None);
    }

    /// (fxceless #1442) Two names on one of the 64 striped locks do not
    /// wait for each other with the exact-name lock.
    #[test]
    fn distinct_names_do_not_wait_with_the_exact_lock() {
        use std::sync::mpsc;
        use std::time::Duration;
        // These two names fall on the same striped lock.
        let (a, b) = ("00000000000000000000000000000000", "00000000000000000000000000000022");
        let stripe = |n: &str| n.bytes().fold(0usize, |h, c| h.wrapping_mul(31).wrapping_add(usize::from(c))) % 64;
        assert_eq!(stripe(a), stripe(b));
        let first = exact_name(a);
        let (loaded, finished) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let _second = exact_name(b);
            loaded.send(()).unwrap();
        });
        let result = finished.recv_timeout(Duration::from_secs(2));
        drop(first);
        worker.join().unwrap();
        assert!(result.is_ok(), "loading another name must not wait for the first");
    }

    /// A second load of the same name waits until the first is done.
    #[test]
    fn the_same_name_waits_with_the_exact_lock() {
        use std::sync::mpsc;
        use std::time::Duration;
        const NAME: &str = "11111111111111111111111111111111";
        let first = exact_name(NAME);
        let (trying, started) = mpsc::channel();
        let (loaded, finished) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            trying.send(()).unwrap();
            let _second = exact_name(NAME);
            loaded.send(()).unwrap();
        });
        started.recv().unwrap();
        let result = finished.recv_timeout(Duration::from_millis(50));
        drop(first);
        worker.join().unwrap();
        assert_eq!(result, Err(mpsc::RecvTimeoutError::Timeout));
        finished.try_recv().unwrap();
    }

    #[test]
    fn names_change_with_what_goes_into_the_pipeline() {
        let a = name("graphics", b"root", &[b"vs", b"ps"], "state");
        assert_eq!(a, name("graphics", b"root", &[b"vs", b"ps"], "state"));
        assert_ne!(a, name("graphics", b"root", &[b"vs", b"ps2"], "state"));
        assert_ne!(a, name("graphics", b"root", &[b"vs", b"ps"], "state2"));
        assert_ne!(a, name("graphics", b"root2", &[b"vs", b"ps"], "state"));
        assert_ne!(a, name("mesh", b"root", &[b"vs", b"ps"], "state"));
        // Parts do not run into each other.
        assert_ne!(a, name("graphics", b"root", &[b"vsp", b"s"], "state"));
    }

    /// Microbench (`LIB_BENCH_DIR=<pipeline cache dir> cargo test -p victory-gpu --lib
    /// library_open_bench -- --ignored --nocapture`, under the `gpu` lock): how long the
    /// host takes to open the title's mapped library (`CreatePipelineLibrary`), with its
    /// file's pages in the file cache or not read yet.
    #[test]
    #[ignore]
    fn library_open_bench() {
        let Some(dir) = std::env::var_os("LIB_BENCH_DIR") else { return };
        let device = crate::host::host().and_then(|h| h.device.cast::<ID3D12Device1>().ok()).expect("a device");
        for round in 0..3 {
            let blob = Blob::of(std::path::Path::new(&dir));
            let bytes = blob.bytes().len();
            let t = std::time::Instant::now();
            let library = open(&device, blob).expect("a library");
            let ms = t.elapsed().as_secs_f64() * 1e3;
            // SAFETY: a plain query on a live library.
            let size = unsafe { library.library.GetSerializedSize() };
            eprintln!("library_open_bench round {round}: {bytes} bytes opened in {ms:.0} ms (serialised {size})");
        }
    }

    /// Before/after microbench of `VICTORY_LIBRARY_BESIDE` (run alone, under the `gpu`
    /// lock: `VICTORY_LIBRARY_BESIDE=1 LIB_BENCH_DIR=<dir holding host-pipelines.bin> cargo
    /// test -p victory-gpu --lib library_beside_bench -- --ignored --nocapture`): while the
    /// title's library opens on another thread, a pipeline a draw waits for (made around
    /// it) and one nothing waits for (loaded through it, as every pipeline was before).
    #[test]
    #[ignore]
    fn library_beside_bench() {
        let Some(dir) = std::env::var_os("LIB_BENCH_DIR") else { return };
        let device = crate::host::host().map(|h| h.device.clone()).expect("a device");
        let code = crate::host::compile(
            "RWByteAddressBuffer o : register(u0); [RootSignature(\"UAV(u0)\")] [numthreads(1,1,1)] void main(uint i : SV_DispatchThreadID) { o.Store(i * 4, i); }",
            windows::core::s!("main"),
            windows::core::s!("cs_5_1"),
        )
        .expect("compiled");
        // SAFETY: plain object creation; the code outlives the calls.
        let root: ID3D12RootSignature = unsafe { device.CreateRootSignature(0, &code) }.expect("root");
        let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            // SAFETY: the root signature outlives the description's uses.
            pRootSignature: unsafe { std::mem::transmute_copy(&root) },
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        };
        // SAFETY: the description's parts are alive.
        let create = || unsafe { device.CreateComputePipelineState::<ID3D12PipelineState>(&desc) };
        let load = |l: &ID3D12PipelineLibrary1, n: PCWSTR| unsafe { l.LoadComputePipeline(n, &desc) };
        let _ = DIR.set(std::path::PathBuf::from(dir));
        let began = std::time::Instant::now();
        let opener = std::thread::spawn(move || {
            let _ = library();
            began.elapsed().as_secs_f64() * 1e3
        });
        std::thread::sleep(std::time::Duration::from_millis(20));
        let t = std::time::Instant::now();
        super::super::library_beside::needed(true, || pipeline("library_beside_bench_after", load, create)).expect("after");
        let after = t.elapsed().as_secs_f64() * 1e3;
        let t = std::time::Instant::now();
        pipeline("library_beside_bench_before", load, create).expect("before");
        let before = t.elapsed().as_secs_f64() * 1e3;
        let opened = opener.join().unwrap();
        eprintln!(
            "library_beside_bench: library opened in {opened:.0} ms; a waited-for pipeline made beside it in {after:.1} ms; one made through it in {before:.0} ms"
        );
        assert!(after < before);
    }

    #[test]
    fn a_rejected_blob_gives_an_empty_library() {
        let Some(device) = crate::host::host().and_then(|h| h.device.cast::<ID3D12Device1>().ok()) else {
            return; // no host GPU here
        };
        let library = open(&device, Blob::Held(b"not a pipeline library".repeat(16))).expect("an empty library");
        // SAFETY: a plain query on a live library.
        assert!(unsafe { library.library.GetSerializedSize() } > 0);
        assert!(matches!(library._blob, Blob::None));
    }

    /// No blob: the empty library is asked for with a null pointer (vkd3d-proton
    /// refuses the dangling pointer of an empty slice).
    #[test]
    fn no_blob_gives_an_empty_library() {
        let Some(device) = crate::host::host().and_then(|h| h.device.cast::<ID3D12Device1>().ok()) else {
            return; // no host GPU here
        };
        let library = open(&device, Blob::None).expect("an empty library");
        // SAFETY: a plain query on a live library.
        assert!(unsafe { library.library.GetSerializedSize() } > 0);
    }

    /// A mapped file reads as the file's bytes, a file written through a
    /// mapping holds what was written, and the library's file can be
    /// replaced while it is mapped (or the new one waits as the next).
    #[test]
    fn the_library_file_is_mapped_and_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(LIBRARY_FILE);
        assert!(matches!(Blob::of(dir.path()), Blob::None), "no file yet");
        std::fs::write(&path, b"").unwrap();
        assert!(matches!(Blob::of(dir.path()), Blob::None), "an empty file");
        let old: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
        std::fs::write(&path, &old).unwrap();
        let blob = Blob::of(dir.path());
        assert!(matches!(blob, Blob::Mapped(_)) || !mapped());
        assert_eq!(blob.bytes(), &old[..]);
        // A save while the old file is mapped.
        let tmp = path.with_extension("tmp");
        let new: Vec<u8> = (0..300_000u32).map(|i| (i * 7) as u8).collect();
        {
            let mut file = Mapped::create(&tmp, new.len()).expect("a new file, mapped");
            file.bytes_mut().copy_from_slice(&new);
        }
        assert_eq!(std::fs::read(&tmp).unwrap(), new);
        replace_library(dir.path(), &tmp).unwrap();
        assert!(!tmp.exists());
        // The mapping still reads the old library.
        assert_eq!(blob.bytes(), &old[..]);
        drop(blob);
        // The next start reads the new one, wherever the save left it.
        assert_eq!(Blob::of(dir.path()).bytes(), &new[..]);
        assert!(!dir.path().join(NEXT_FILE).exists());
    }

    /// A save refused in place leaves its library beside the file; a later
    /// save of the run renamed in place removes that older one, and the next
    /// start reads the newest library (audit round 3 #17).
    #[test]
    fn a_later_save_in_place_removes_the_library_left_beside() {
        let dir = tempfile::tempdir().unwrap();
        let (path, next) = (dir.path().join(LIBRARY_FILE), dir.path().join(NEXT_FILE));
        std::fs::write(&path, b"first").unwrap();
        // What a save the system refused in place left.
        std::fs::write(&next, b"second").unwrap();
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, b"third").unwrap();
        replace_library(dir.path(), &tmp).unwrap();
        assert!(!tmp.exists());
        assert!(!next.exists(), "the older library beside is removed");
        assert_eq!(std::fs::read(&path).unwrap(), b"third");
        assert_eq!(Blob::of(dir.path()).bytes(), b"third");
    }

    /// Nothing else beside the library is touched by a save in place.
    #[test]
    fn a_save_in_place_leaves_the_other_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(LIBRARY_FILE);
        let other = dir.path().join(EARLY_FILE);
        std::fs::write(&other, b"keys").unwrap();
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, b"lib").unwrap();
        replace_library(dir.path(), &tmp).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"lib");
        assert_eq!(std::fs::read(&other).unwrap(), b"keys");
    }

    /// The bytes at `at` of the pattern the test below writes.
    fn pattern(at: usize, out: &mut [u8]) {
        for (i, word) in out.chunks_exact_mut(4).enumerate() {
            let v = ((at / 4 + i) as u32).wrapping_mul(2_654_435_761).wrapping_add(1);
            word.copy_from_slice(&v.to_le_bytes());
        }
    }

    /// A file of `len` bytes (whole MiB) of [`pattern`], written past the
    /// system's cache: none of its pages is in memory afterwards. False
    /// where the folder's file system does not take such writes.
    fn write_uncached(path: &std::path::Path, len: usize) -> bool {
        use std::io::Write;
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH
        const UNCACHED: u32 = 0x2000_0000 | 0x8000_0000;
        const CHUNK: usize = 1 << 20;
        let Ok(mut file) = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .custom_flags(UNCACHED)
            .open(path)
        else {
            return false;
        };
        // Such writes want a buffer on a sector boundary.
        let mut store = vec![0u8; CHUNK + 4096];
        let start = store.as_ptr().align_offset(4096);
        for at in (0..len).step_by(CHUNK) {
            let chunk = &mut store[start..start + CHUNK];
            pattern(at, chunk);
            if file.write_all(chunk).is_err() {
                return false;
            }
        }
        true
    }

    /// The device loss of runs 72, 73 and 82: the library's file is
    /// replaced while it is mapped, and pages of the mapping that were not
    /// in memory then are read afterwards (in the runs: pages the trim let
    /// go and Windows gave to something else). With the file's handle kept
    /// open they still read as the old file. (With it closed, as before,
    /// all but the first few read as zeros on the PC this was found on.)
    #[test]
    fn a_replaced_library_file_still_reads_from_the_disk() {
        const LEN: usize = 8 << 20;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(LIBRARY_FILE);
        if !write_uncached(&path, LEN) {
            return; // no uncached writes here: nothing to show
        }
        let mapped = Mapped::open_holding(&path, true).expect("the file, mapped");
        // A save: the new library, renamed over the mapped one.
        let tmp = path.with_extension("tmp");
        {
            let mut file = Mapped::create(&tmp, LEN).expect("a new file, mapped");
            file.bytes_mut().fill(0xEE);
        }
        replace_library(dir.path(), &tmp).unwrap();
        // Every page of the old mapping, read for the first time now.
        let mut expected = vec![0u8; 4096];
        for (page, bytes) in mapped.bytes().chunks(4096).enumerate() {
            pattern(page * 4096, &mut expected);
            assert!(bytes == &expected[..], "page {page} of the replaced library no longer reads as the old file");
        }
    }
}
