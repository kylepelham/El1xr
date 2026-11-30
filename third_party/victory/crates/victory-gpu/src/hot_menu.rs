//! (hotswap #457) `VICTORY_HOT_MENU=1` (read at start, off by default): the mod menu's hot layer,
//! a DLL loaded anew while the title runs. `VICTORY_HOT_MENU_DLL` (Live) names it
//! (`cargo build --profile hot-dll -p victory-menu-hot`, `target/hot-dll/victory_menu_hot.dll`);
//! empty or `0`: no hot layer.
//!
//! This is the shell. The DLL is copied aside (`hot_loaded/`, so the next build can overwrite
//! it), loaded (never unloaded) and watched; each rebuild is loaded the same way and takes over at
//! the menu's next paint. Each paint the shell hands the DLL an `Input` and the state the last
//! call left (state survives a reload), and gets back a draw list (laid over the menu by
//! `menu::hot_layer`), native calls (queued as the trainer's `call=` steps, so they run on the
//! game thread through its guards, and only with `VICTORY_TRAINER_RAW=1`) and the new state.
//! The ABI is `victory_menu_abi`'s; the DLL never touches the process.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, SystemTime};

use victory_menu_abi::{self as abi, Frame, Input, Out};

pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_HOT_MENU").is_ok_and(|v| v.trim() == "1"))
}

struct Dll {
    id: String,
    frame: abi::FrameFn,
    free: abi::FreeFn,
}

/// Every DLL loaded, by content: never unloaded.
static LOADED: Mutex<Vec<(blake3::Hash, &'static Dll)>> = Mutex::new(Vec::new());
static CURRENT: RwLock<Option<&'static Dll>> = RwLock::new(None);
static WATCHED: Mutex<Option<PathBuf>> = Mutex::new(None);
/// The state the last frame handed back, the loads so far and the paints asked for.
static STATE: Mutex<(Vec<u8>, u32, u64)> = Mutex::new((Vec::new(), 0, 0));
/// The DLL whose first frame was logged.
static LOGGED: Mutex<Option<String>> = Mutex::new(None);

/// Registers the switch and starts the watcher. Once, when the menu starts.
pub(crate) fn start() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        if !on() {
            return;
        }
        victory_core::settings::on_change("VICTORY_HOT_MENU_DLL", changed);
        if let Err(e) = std::thread::Builder::new()
            .name("victory-hot-menu".into())
            .spawn(watch)
        {
            tracing::warn!(error = %e, "hot menu: the watcher could not be started");
        }
        tracing::info!("hot menu: the menu's hot layer can be loaded anew while the title runs (VICTORY_HOT_MENU=1; VICTORY_HOT_MENU_DLL names the DLL)");
        changed("VICTORY_HOT_MENU_DLL");
    });
}

fn parse(value: Option<&str>) -> Option<PathBuf> {
    let value = value
        .map(str::trim)
        .filter(|v| !v.is_empty() && *v != "0")?;
    Some(PathBuf::from(value))
}

fn changed(_: &str) {
    let path = parse(victory_core::settings::live_var("VICTORY_HOT_MENU_DLL").as_deref());
    *WATCHED.lock().unwrap_or_else(|e| e.into_inner()) = path.clone();
    match path {
        None => {
            *CURRENT.write().unwrap_or_else(|e| e.into_inner()) = None;
            tracing::info!("hot menu: no hot layer");
        }
        Some(path) => load_and_use(&path, None),
    }
}

fn watch() {
    let mut seen: Option<(PathBuf, SystemTime, u64)> = None;
    let mut pending: Option<(SystemTime, u64)> = None;
    loop {
        std::thread::sleep(Duration::from_millis(250));
        let Some(path) = WATCHED.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
            seen = None;
            continue;
        };
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        let stamp = (
            meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            meta.len(),
        );
        match &seen {
            Some((p, t, n)) if *p == path && (*t, *n) == stamp => {
                pending = None;
                continue;
            }
            Some((p, ..)) if *p == path => {}
            _ => {
                seen = Some((path, stamp.0, stamp.1));
                continue;
            }
        }
        if pending != Some(stamp) {
            pending = Some(stamp);
            continue;
        }
        pending = None;
        seen = Some((path.clone(), stamp.0, stamp.1));
        load_and_use(&path, Some(stamp.0));
    }
}

fn load_and_use(path: &Path, built: Option<SystemTime>) {
    match load(path) {
        Ok(dll) => {
            *CURRENT.write().unwrap_or_else(|e| e.into_inner()) = Some(dll);
            STATE.lock().unwrap_or_else(|e| e.into_inner()).1 += 1;
            let since_build_ms = built
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .map(|d| d.as_millis() as u64);
            tracing::info!(dll = %path.display(), id = dll.id, since_build_ms, "hot menu: layer loaded; it draws from the next paint");
        }
        Err(e) => {
            tracing::warn!(dll = %path.display(), error = %e, "hot menu: the layer is not loaded; the one before stays")
        }
    }
}

fn load(path: &Path) -> Result<&'static Dll, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let bytes = std::fs::read(path).map_err(|e| format!("read: {e}"))?;
    let content = blake3::hash(&bytes);
    let mut loaded = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, dll)) = loaded.iter().find(|(c, _)| *c == content) {
        return Ok(dll);
    }
    let dir = path.parent().unwrap_or(Path::new(".")).join("hot_loaded");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let id = content.to_hex()[..16].to_owned();
    let stem = path
        .file_stem()
        .map_or("menu".into(), |s| s.to_string_lossy());
    let copy = dir.join(format!("{stem}-{id}.dll"));
    if !copy.is_file() {
        std::fs::write(&copy, &bytes).map_err(|e| format!("{}: {e}", copy.display()))?;
    }
    let wide: Vec<u16> = copy.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a full path; the module is kept loaded for the process.
    let module = unsafe { LoadLibraryW(wide.as_ptr()) };
    if module.is_null() {
        return Err(format!("{} would not load", copy.display()));
    }
    let export = |name: &str| {
        let name: Vec<u8> = name.bytes().chain([0]).collect();
        // SAFETY: a loaded module and a NUL-terminated name.
        unsafe { GetProcAddress(module, name.as_ptr()) }
            .ok_or_else(|| format!("no export {}", name.escape_ascii()))
    };
    // SAFETY: the exports have the signatures of `victory_menu_abi` (checked by its ABI first).
    let (abi_fn, frame, free) = unsafe {
        (
            std::mem::transmute::<_, abi::AbiFn>(export(abi::EXPORT_ABI)?),
            std::mem::transmute::<_, abi::FrameFn>(export(abi::EXPORT_FRAME)?),
            std::mem::transmute::<_, abi::FreeFn>(export(abi::EXPORT_FREE)?),
        )
    };
    // SAFETY: as above.
    let theirs = unsafe { abi_fn() };
    if theirs != abi::ABI {
        return Err(format!("ABI {theirs}, this executable's is {}", abi::ABI));
    }
    let dll: &'static Dll = Box::leak(Box::new(Dll { id, frame, free }));
    loaded.push((content, dll));
    Ok(dll)
}

fn call(dll: &Dll, input: &Input, state: &[u8]) -> Result<Frame, String> {
    let input = input.encode();
    let mut out = Out::EMPTY;
    // SAFETY: the export's signature (checked by its ABI at load); the buffers live across the
    // call; `out` is freed by the DLL that filled it.
    let (code, bytes) = unsafe {
        let code = (dll.frame)(
            input.as_ptr(),
            input.len(),
            state.as_ptr(),
            state.len(),
            &mut out,
        );
        let bytes = out.to_vec();
        (dll.free)(&mut out);
        (code, bytes)
    };
    if code != 0 {
        return Err(String::from_utf8_lossy(&bytes).into_owned());
    }
    Frame::decode(&bytes)
        .ok_or_else(|| format!("hot menu {}: a frame that does not decode", dll.id))
}

/// The hot layer's frame for this paint (`None`: off, no DLL, or the DLL failed, logged).
pub(crate) fn frame(title: &str) -> Option<Frame> {
    if !on() {
        return None;
    }
    let dll = (*CURRENT.read().unwrap_or_else(|e| e.into_inner()))?;
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.2 += 1;
    let input = Input {
        paint: state.2,
        pad: crate::menu::pad_held(),
        title: title.to_owned(),
        natives: crate::modmenu::status(),
        loads: state.1,
    };
    let frame = match call(dll, &input, &state.0) {
        Ok(f) => f,
        Err(e) => {
            tracing::warn!(id = dll.id, error = %e, "hot menu: the layer's frame failed; nothing drawn");
            return None;
        }
    };
    state.0 = frame.state.clone();
    drop(state);
    let mut logged = LOGGED.lock().unwrap_or_else(|e| e.into_inner());
    if logged.as_deref() != Some(dll.id.as_str()) {
        *logged = Some(dll.id.clone());
        let text: Vec<&str> = frame
            .items
            .iter()
            .filter_map(|i| match i {
                abi::Item::Text { text, .. } => Some(text.as_str()),
                abi::Item::Fill { .. } => None,
            })
            .collect();
        tracing::info!(
            id = dll.id,
            items = frame.items.len(),
            calls = frame.calls.len(),
            ?text,
            "hot menu: first paint by this layer"
        );
    }
    for c in &frame.calls {
        match crate::modmenu::script::push(&format!("call={c}")) {
            Ok(_) => tracing::info!(call = c, "hot menu: native call queued"),
            Err(e) => tracing::warn!(call = c, error = %e, "hot menu: native call refused"),
        }
    }
    Some(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_names_a_dll_or_none() {
        assert_eq!(parse(None), None);
        assert_eq!(parse(Some(" 0")), None);
        assert_eq!(parse(Some("E:/m.dll")), Some(PathBuf::from("E:/m.dll")));
    }

    /// The DLL a build of `victory-menu-hot` left (skipped when there is none): loaded once by its
    /// content, and its state carried from one call to the next.
    #[test]
    fn a_built_menu_dll_answers_and_keeps_its_state() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        let Some(dll) = ["hot-dll", "release", "debug"]
            .iter()
            .map(|p| root.join(p).join("victory_menu_hot.dll"))
            .find(|p| p.is_file())
        else {
            eprintln!("skipped: no victory_menu_hot.dll");
            return;
        };
        let first = load(&dll).expect("load");
        assert!(std::ptr::eq(first, load(&dll).expect("again")));
        let input = Input {
            loads: 1,
            ..Input::default()
        };
        let a = call(first, &input, &[]).expect("frame");
        let b = call(first, &input, &a.state).expect("frame");
        assert_eq!(a.state, 1u64.to_le_bytes());
        assert_eq!(b.state, 2u64.to_le_bytes());
        assert!(!b.items.is_empty());
        let mut garbage = input.encode();
        garbage[0] ^= 1;
        let mut out = Out::EMPTY;
        // SAFETY: as in `call`.
        let code = unsafe {
            let code = (first.frame)(
                garbage.as_ptr(),
                garbage.len(),
                std::ptr::null(),
                0,
                &mut out,
            );
            (first.free)(&mut out);
            code
        };
        assert_eq!(code, 1);
    }
}
