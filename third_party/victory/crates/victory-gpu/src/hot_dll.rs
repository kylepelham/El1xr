//! (hotswap #457) What the hot DLLs share (`crate::hot_code`, the translator; `crate::hot_menu`,
//! the menu layer): the switch value naming a DLL, copying it aside and loading the copy (never
//! unloaded, so a rebuild can overwrite the original while code of the old one may still run),
//! and the watcher that sees a rebuild once its file has settled.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// The path a DLL switch's value names (`None`: empty or `0`, no DLL).
pub(crate) fn parse(value: Option<&str>) -> Option<PathBuf> {
    let value = value
        .map(str::trim)
        .filter(|v| !v.is_empty() && *v != "0")?;
    Some(PathBuf::from(value))
}

/// The file's bytes and their hash (a DLL is known by its content).
pub(crate) fn content(path: &Path) -> Result<(Vec<u8>, blake3::Hash), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read: {e}"))?;
    let hash = blake3::hash(&bytes);
    Ok((bytes, hash))
}

/// A loaded copy of a DLL, kept for the life of the process.
pub(crate) struct Module {
    pub copy: PathBuf,
    handle: windows_sys::Win32::Foundation::HMODULE,
}

// SAFETY: a module handle is a process-wide value; the module is never freed.
unsafe impl Send for Module {}
// SAFETY: as above.
unsafe impl Sync for Module {}

/// An export's address, to be transmuted to its signature.
pub(crate) type Export = unsafe extern "system" fn() -> isize;

impl Module {
    pub(crate) fn export(&self, name: &str) -> Result<Export, String> {
        use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
        let c: Vec<u8> = name.bytes().chain([0]).collect();
        // SAFETY: a loaded module and a NUL-terminated name.
        unsafe { GetProcAddress(self.handle, c.as_ptr()) }
            .ok_or_else(|| format!("no export {name}"))
    }
}

/// Writes `bytes` (the content of `path`) to `hot_loaded/<stem>-<content>.dll` beside it and
/// loads that copy.
pub(crate) fn map(path: &Path, bytes: &[u8], content: &blake3::Hash) -> Result<Module, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
    let dir = path.parent().unwrap_or(Path::new(".")).join("hot_loaded");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let stem = path
        .file_stem()
        .map_or("hot".into(), |s| s.to_string_lossy());
    let copy = dir.join(format!("{stem}-{}.dll", &content.to_hex()[..16]));
    if !copy.is_file() {
        std::fs::write(&copy, bytes).map_err(|e| format!("{}: {e}", copy.display()))?;
    }
    let wide: Vec<u16> = copy.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a full path; the module is kept loaded for the process.
    let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
    if handle.is_null() {
        return Err(format!("{} would not load", copy.display()));
    }
    Ok(Module { copy, handle })
}

/// Starts a thread that polls the file `watched` names every 250 ms and calls `rebuilt` with the
/// path and its time once a change has settled (the same size and time twice). A change of the
/// path itself is the switch's (loaded by its hook), not a rebuild.
pub(crate) fn watch(
    thread: &str,
    watched: &'static Mutex<Option<PathBuf>>,
    rebuilt: fn(&Path, SystemTime),
) {
    let spawned = std::thread::Builder::new()
        .name(thread.into())
        .spawn(move || {
            let mut seen = Seen::default();
            loop {
                std::thread::sleep(Duration::from_millis(250));
                let Some(path) = watched.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
                    seen = Seen::default();
                    continue;
                };
                let stamp = std::fs::metadata(&path)
                    .ok()
                    .map(|m| (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len()));
                if let Some(time) = seen.look(path.clone(), stamp) {
                    rebuilt(&path, time);
                }
            }
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, thread, "hot dll: the watcher could not be started");
    }
}

/// The watcher's memory: the file as last loaded and a change waiting to settle.
#[derive(Default)]
struct Seen {
    loaded: Option<(PathBuf, (SystemTime, u64))>,
    pending: Option<(SystemTime, u64)>,
}

impl Seen {
    /// The time of a rebuild to load now, given what `path` looks like (`None`: unreadable).
    fn look(&mut self, path: PathBuf, stamp: Option<(SystemTime, u64)>) -> Option<SystemTime> {
        let stamp = stamp?;
        match &self.loaded {
            Some((p, s)) if *p == path && *s == stamp => {
                self.pending = None;
                return None;
            }
            Some((p, _)) if *p == path => {}
            _ => {
                self.loaded = Some((path, stamp));
                self.pending = None;
                return None;
            }
        }
        if self.pending != Some(stamp) {
            self.pending = Some(stamp);
            return None;
        }
        self.pending = None;
        self.loaded = Some((path, stamp));
        Some(stamp.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_names_a_dll_or_none() {
        assert_eq!(parse(None), None);
        assert_eq!(parse(Some("")), None);
        assert_eq!(parse(Some(" 0 ")), None);
        assert_eq!(parse(Some("E:/t/x.dll")), Some(PathBuf::from("E:/t/x.dll")));
    }

    /// A new path is the switch's load; a change of the same file is a rebuild once it has stayed
    /// the same for two looks.
    #[test]
    fn a_rebuild_is_seen_once_it_settles() {
        let t = |s| (SystemTime::UNIX_EPOCH + Duration::from_secs(s), 10);
        let a = PathBuf::from("a.dll");
        let mut seen = Seen::default();
        assert_eq!(
            seen.look(a.clone(), Some(t(1))),
            None,
            "the switch loaded it"
        );
        assert_eq!(seen.look(a.clone(), Some(t(1))), None);
        assert_eq!(seen.look(a.clone(), None), None, "being written");
        assert_eq!(
            seen.look(a.clone(), Some(t(2))),
            None,
            "changed: wait one look"
        );
        assert_eq!(
            seen.look(a.clone(), Some(t(2))),
            Some(t(2).0),
            "settled: load"
        );
        assert_eq!(seen.look(a.clone(), Some(t(2))), None, "once");
        assert_eq!(
            seen.look(PathBuf::from("b.dll"), Some(t(3))),
            None,
            "another path: the switch's"
        );
        assert_eq!(seen.look(PathBuf::from("b.dll"), Some(t(3))), None);
    }
}
