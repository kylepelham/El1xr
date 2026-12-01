//! (quickresume #533) `VICTORY_HOT_CPU=1` (restart, off by default): the CPU kernels of
//! `victory_cpu_kernels` (first: the shadow difference bounds) may come from a hot DLL
//! (`victory-cpu-hot`) that `VICTORY_HOT_CPU_DLL` (Live) names: loaded on a change of the switch
//! and again whenever the file is rebuilt (`crate::hot_dll`), so a CPU optimisation built at
//! release optimisation runs in the game seconds after the edit, without a relaunch. Empty or `0`:
//! the built-in kernels. The kernels are pure functions, so a DLL is swapped between any two
//! calls; an old DLL is never unloaded.
//!
//! With the switch on, every 5 s one line `hot cpu: <build>: first N calls, B MB, T ms (X ns/KB);
//! last ...` counts the calls and their time, per kernel, since the line before: the counter an
//! A/B of two builds reads. Off, the kernels are called directly and nothing is counted.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
use std::time::{Instant, SystemTime};

use victory_cpu_kernels as k;

pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_HOT_CPU").is_ok_and(|v| v.trim() == "1"))
}

/// A loaded DLL's exports.
struct Dll {
    label: String,
    first: k::DifferenceFn,
    last: k::DifferenceFn,
}

/// The DLL in use (null: the built-in kernels).
static CURRENT: AtomicPtr<Dll> = AtomicPtr::new(std::ptr::null_mut());
/// Every DLL loaded, by content: never unloaded.
static LOADED: Mutex<Vec<(blake3::Hash, &'static Dll)>> = Mutex::new(Vec::new());
static WATCHED: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Per kernel: calls, bytes, nanoseconds.
static COUNTS: [[AtomicU64; 3]; 2] = [const { [const { AtomicU64::new(0) }; 3] }; 2];

fn current() -> Option<&'static Dll> {
    // SAFETY: null or a leaked `Dll`.
    unsafe { CURRENT.load(Ordering::Acquire).as_ref() }
}

/// Registers the switch, starts the watcher and the counter line. Once; nothing when off.
pub(crate) fn start() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        if !on() {
            return;
        }
        victory_core::settings::on_change("VICTORY_HOT_CPU_DLL", changed);
        crate::hot_dll::watch("victory-hot-cpu", &WATCHED, rebuilt);
        let _ = std::thread::Builder::new()
            .name("victory-hot-cpu-line".into())
            .spawn(|| {
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    say();
                }
            });
        tracing::info!("hot cpu: kernels can be loaded anew while the title runs (VICTORY_HOT_CPU=1; VICTORY_HOT_CPU_DLL names the DLL)");
        changed("VICTORY_HOT_CPU_DLL");
    });
}

fn changed(_: &str) {
    let path =
        crate::hot_dll::parse(victory_core::settings::live_var("VICTORY_HOT_CPU_DLL").as_deref());
    *WATCHED.lock().unwrap_or_else(|e| e.into_inner()) = path.clone();
    match path {
        None => {
            CURRENT.store(std::ptr::null_mut(), Ordering::Release);
            println!("hot cpu: built-in kernels");
        }
        Some(path) => load_and_use(&path, None),
    }
}

fn rebuilt(path: &Path, built: SystemTime) {
    load_and_use(path, Some(built));
}

fn load_and_use(path: &Path, built: Option<SystemTime>) {
    match load(path) {
        Ok(dll) => {
            CURRENT.store(std::ptr::from_ref(dll).cast_mut(), Ordering::Release);
            let since_build_ms = built
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .map_or(-1, |d| d.as_millis() as i64);
            println!(
                "hot cpu: loaded {} ({}), in use from the next call; {since_build_ms} ms after the build",
                dll.label,
                path.display()
            );
        }
        Err(e) => println!(
            "hot cpu: {} not loaded ({e}); the kernels before stay",
            path.display()
        ),
    }
}

fn load(path: &Path) -> Result<&'static Dll, String> {
    let (bytes, content) = crate::hot_dll::content(path)?;
    let mut loaded = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, dll)) = loaded.iter().find(|(c, _)| *c == content) {
        return Ok(dll);
    }
    let module = crate::hot_dll::map(path, &bytes, &content)?;
    // SAFETY: the exports have the signatures of `victory_cpu_kernels` (its ABI checked first).
    let (abi, label, first, last) = unsafe {
        (
            std::mem::transmute::<crate::hot_dll::Export, k::AbiFn>(module.export(k::EXPORT_ABI)?),
            std::mem::transmute::<crate::hot_dll::Export, k::LabelFn>(
                module.export(k::EXPORT_LABEL)?,
            ),
            std::mem::transmute::<crate::hot_dll::Export, k::DifferenceFn>(
                module.export(k::EXPORT_FIRST_DIFFERENCE)?,
            ),
            std::mem::transmute::<crate::hot_dll::Export, k::DifferenceFn>(
                module.export(k::EXPORT_LAST_DIFFERENCE)?,
            ),
        )
    };
    // SAFETY: as above.
    let theirs = unsafe { abi() };
    if theirs != k::ABI {
        return Err(format!("ABI {theirs}, this executable's is {}", k::ABI));
    }
    let mut name = [0u8; 64];
    // SAFETY: `name` holds 64 bytes.
    let n = unsafe { label(name.as_mut_ptr(), name.len()) }.min(name.len());
    let label = format!(
        "{} {}",
        String::from_utf8_lossy(&name[..n]),
        &content.to_hex()[..8]
    );
    let dll: &'static Dll = Box::leak(Box::new(Dll { label, first, last }));
    loaded.push((content, dll));
    Ok(dll)
}

/// Kernel 0 or 1 of [`COUNTS`], timed when the switch is on.
#[inline]
fn counted(kernel: usize, len: usize, run: impl FnOnce() -> Option<usize>) -> Option<usize> {
    if !on() {
        return run();
    }
    let began = Instant::now();
    let found = run();
    let c = &COUNTS[kernel];
    c[0].fetch_add(1, Ordering::Relaxed);
    c[1].fetch_add(len as u64, Ordering::Relaxed);
    c[2].fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
    found
}

/// Where `a` and `b` first differ within their common length.
pub(crate) fn first_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    let len = a.len().min(b.len());
    counted(0, len, || match current() {
        // SAFETY: both hold `len` bytes; the export's signature (ABI checked at load).
        Some(dll) => k::from_abi(unsafe { (dll.first)(a.as_ptr(), b.as_ptr(), len) }),
        None => k::first_difference(a, b),
    })
}

/// Where `a` and `b` last differ within their common length.
pub(crate) fn last_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    let len = a.len().min(b.len());
    counted(1, len, || match current() {
        // SAFETY: as above.
        Some(dll) => k::from_abi(unsafe { (dll.last)(a.as_ptr(), b.as_ptr(), len) }),
        None => k::last_difference(a, b),
    })
}

fn say() {
    let build = current().map_or("built in".to_string(), |d| d.label.clone());
    let part = |kernel: usize| {
        let [calls, bytes, ns] =
            std::array::from_fn::<u64, 3, _>(|i| COUNTS[kernel][i].swap(0, Ordering::Relaxed));
        format!(
            "{calls} calls, {:.1} MB, {:.2} ms ({:.1} ns/KB)",
            bytes as f64 / 1e6,
            ns as f64 / 1e6,
            if bytes == 0 {
                0.0
            } else {
                ns as f64 * 1024.0 / bytes as f64
            }
        )
    };
    let (first, last) = (part(0), part(1));
    println!("hot cpu: {build}: first {first}; last {last}");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The built-in path answers as the kernels; with the DLL built from the same code the
    /// answers are the same (`victory-cpu-hot`'s test checks its exports against these kernels).
    #[test]
    fn the_built_in_path_answers_as_the_kernels() {
        for len in [0usize, 31, 32, 200, 5000] {
            let a: Vec<u8> = (0..len).map(|i| (i % 253) as u8).collect();
            for at in [None, Some(0), Some(len / 2), Some(len.saturating_sub(1))] {
                let mut b = a.clone();
                if let Some(at) = at.filter(|&at| at < len) {
                    b[at] ^= 0x80;
                }
                assert_eq!(first_difference(&a, &b), k::first_difference(&a, &b));
                assert_eq!(last_difference(&a, &b), k::last_difference(&a, &b));
                assert_eq!(first_difference(&a, &b), at.filter(|&at| at < len));
            }
        }
    }
}
