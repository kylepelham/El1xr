//! (quickresume #533, P1b step d) `VICTORY_QUICKRESUME_ENGINE` (restart, off by default): `1`
//! runs `victory_engine.dll` beside victory.exe, a path runs that DLL, instead of this image's
//! own code. victory.exe is then the shell: it keeps the heap, the settings store and the log
//! sink the engine uses (`victory_core::engine_abi`, exported as `victory_shell_abi`), and the
//! engine (`apps/victory-engine`, the same source) does the rest.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use victory_core::engine_abi::{SHELL_SIDE, ShellAbi};

/// What the engine finds the shell by (`victory_core::engine_abi::EXPORT`).
#[unsafe(no_mangle)]
pub extern "C" fn victory_shell_abi() -> *const ShellAbi {
    &SHELL_SIDE
}

/// The engine to run, if one is asked for.
pub(crate) fn asked() -> Option<PathBuf> {
    engine_path(
        std::env::var_os("VICTORY_QUICKRESUME_ENGINE").as_deref(),
        std::env::current_exe().ok().as_deref(),
    )
}

pub(crate) fn engine_path(value: Option<&std::ffi::OsStr>, exe: Option<&Path>) -> Option<PathBuf> {
    match value?.to_str() {
        Some("" | "0") => None,
        Some("1") => Some(exe?.parent()?.join("victory_engine.dll")),
        _ => Some(PathBuf::from(value?)),
    }
}

/// Loads the engine and runs its `main`; the exit code.
pub(crate) fn run(dll: &Path) -> anyhow::Result<i32> {
    unsafe extern "system" {
        fn LoadLibraryW(name: *const u16) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }
    let wide: Vec<u16> = dll.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a NUL-terminated path; the DLL is ours.
    let module = unsafe { LoadLibraryW(wide.as_ptr()) };
    if module.is_null() {
        anyhow::bail!(
            "loading the engine {}: {}",
            dll.display(),
            std::io::Error::last_os_error()
        );
    }
    // SAFETY: a module we loaded; a NUL-terminated name.
    let main = unsafe { GetProcAddress(module, c"victory_engine_main".as_ptr().cast()) };
    if main.is_null() {
        anyhow::bail!("{} has no victory_engine_main", dll.display());
    }
    eprintln!("quickresume engine: running {}", dll.display());
    // SAFETY: the engine's `extern "C" fn() -> i32`.
    let main: extern "C" fn() -> i32 = unsafe { std::mem::transmute(main) };
    Ok(main())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engine_is_beside_the_exe_or_where_asked() {
        let exe = Path::new(r"C:\El1xr\victory.exe");
        assert_eq!(engine_path(None, Some(exe)), None);
        assert_eq!(engine_path(Some(std::ffi::OsStr::new("0")), Some(exe)), None);
        assert_eq!(engine_path(Some(std::ffi::OsStr::new("")), Some(exe)), None);
        assert_eq!(
            engine_path(Some(std::ffi::OsStr::new("1")), Some(exe)),
            Some(PathBuf::from(r"C:\El1xr\victory_engine.dll"))
        );
        assert_eq!(
            engine_path(Some(std::ffi::OsStr::new(r"D:\e.dll")), Some(exe)),
            Some(PathBuf::from(r"D:\e.dll"))
        );
    }
}
