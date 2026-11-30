//! (hotswap #457) `VICTORY_HOT_CODE=1` (read at start, off by default): the shader translator
//! loaded anew while the title runs. `VICTORY_HOT_CODE_DLL` (Live) names a translator DLL built
//! apart (`cargo build --profile hot-dll -p victory-shader-hot`, `target/hot-dll/victory_shader_hot.dll`);
//! empty or `0`: the translator built into the executable.
//!
//! Set, the DLL is copied aside (`hot_loaded/` beside it, so the next build can overwrite it),
//! loaded, and watched: each time the file changes (a rebuild), the new build is loaded the same
//! way. Every load becomes the translator of a new hot generation (`crate::hot_shaders`, its
//! overlay names the DLL's fingerprint, which is in the shader cache key): each pipeline's
//! variant is translated by it on the hot threads, compared with the launch translation and
//! swapped in at a draw once made. A DLL is never unloaded (pipelines and twins made by it may
//! still be referenced); going back to `0` or to an earlier build swaps at once.
//!
//! The boundary is `victory_shader::emit::hot_abi`: shader bytes and options in, the shader
//! cache's encoding of the translation out. Nothing else of the process goes through it.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime};

use victory_shader::emit::hot_abi::{self, Facts, Options, Out};
use victory_shader::emit::{HostShader, PixelMask};

/// The overlay entry naming the hot translator (its id), in `crate::hot_shaders`' overlay.
pub(crate) const TRANSLATOR: &str = "@hot_translator";
const SWITCH: &str = "VICTORY_HOT_CODE_DLL";

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_HOT_CODE").is_ok_and(|v| v.trim() == "1"))
}

/// A loaded translator DLL: kept for the life of the process.
pub(crate) struct Dll {
    /// Its fingerprint's hash, 16 hex digits: the overlay value and the cache key.
    id: String,
    copy: PathBuf,
    translate: hot_abi::TranslateFn,
    free: hot_abi::FreeFn,
}

impl Dll {
    /// `container` translated by this DLL under `options`.
    pub(crate) fn translate(
        &self,
        container: &[u8],
        options: &Options,
    ) -> Result<HostShader, String> {
        let options = options.encode();
        let mut out = Out::EMPTY;
        // SAFETY: the export's signature (checked by its ABI at load); the buffers live across
        // the call; `out` is freed by the DLL that filled it.
        let (code, bytes) = unsafe {
            let code = (self.translate)(
                container.as_ptr(),
                container.len(),
                options.as_ptr(),
                options.len(),
                &mut out,
            );
            let bytes = out.to_vec();
            (self.free)(&mut out);
            (code, bytes)
        };
        if code != 0 {
            return Err(String::from_utf8_lossy(&bytes).into_owned());
        }
        hot_abi::wire::decode(&bytes).ok_or_else(|| {
            format!(
                "hot translator {}: a translation that does not decode",
                self.id
            )
        })
    }
}

/// Every DLL loaded, by content: never unloaded.
static LOADED: Mutex<Vec<(blake3::Hash, &'static Dll)>> = Mutex::new(Vec::new());
/// The DLL translations take from now on (`None`: the built-in translator).
static CURRENT: RwLock<Option<&'static Dll>> = RwLock::new(None);
/// The path `VICTORY_HOT_CODE_DLL` names now, watched.
static WATCHED: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Registers the switch and starts the watcher. Once, at start.
pub(crate) fn start() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        if !on() {
            return;
        }
        victory_core::settings::on_change("VICTORY_HOT_CODE_DLL", changed);
        if let Err(e) = std::thread::Builder::new()
            .name("victory-hot-code".into())
            .spawn(watch)
        {
            tracing::warn!(error = %e, "hot code: the watcher could not be started");
        }
        tracing::info!(
            dll = ?victory_core::settings::live_var("VICTORY_HOT_CODE_DLL"),
            "hot code: the shader translator can be loaded anew while the title runs (VICTORY_HOT_CODE=1; VICTORY_HOT_CODE_DLL names the DLL)"
        );
        changed(SWITCH);
    });
}

/// The path a value of the switch names (`None`: the built-in translator).
fn parse(value: Option<&str>) -> Option<PathBuf> {
    let value = value
        .map(str::trim)
        .filter(|v| !v.is_empty() && *v != "0")?;
    Some(PathBuf::from(value))
}

fn changed(_: &str) {
    let path = parse(victory_core::settings::live_var("VICTORY_HOT_CODE_DLL").as_deref());
    *WATCHED.lock().unwrap_or_else(|e| e.into_inner()) = path.clone();
    match path {
        None => use_dll(None, "the built-in translator"),
        Some(path) => {
            if let Err(e) = load_and_use(&path, None) {
                tracing::warn!(dll = %path.display(), error = %e, "hot code: the translator DLL is not loaded; translations keep the one before");
            }
        }
    }
}

/// Polls the watched file; a change that has settled (same size and time twice) is loaded.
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
            None => {
                // The load `changed` made.
                seen = Some((path, stamp.0, stamp.1));
                continue;
            }
            Some((p, ..)) if *p != path => {
                seen = Some((path, stamp.0, stamp.1));
                continue;
            }
            _ => {}
        }
        if pending != Some(stamp) {
            pending = Some(stamp);
            continue;
        }
        pending = None;
        seen = Some((path.clone(), stamp.0, stamp.1));
        if let Err(e) = load_and_use(&path, Some(stamp.0)) {
            tracing::warn!(dll = %path.display(), error = %e, "hot code: the rebuilt translator DLL is not loaded; translations keep the one before");
        }
    }
}

fn load_and_use(path: &Path, built: Option<SystemTime>) -> Result<(), String> {
    let began = Instant::now();
    let dll = load(path)?;
    let since_build_ms = built
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .map(|d| d.as_millis() as u64);
    tracing::info!(
        dll = %path.display(),
        copy = %dll.copy.display(),
        id = dll.id,
        load_ms = began.elapsed().as_millis() as u64,
        since_build_ms,
        "hot code: translator loaded"
    );
    use_dll(Some(dll), &dll.id);
    Ok(())
}

fn use_dll(dll: Option<&'static Dll>, what: &str) {
    let before = CURRENT
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .map(|d| d.id.clone());
    *CURRENT.write().unwrap_or_else(|e| e.into_inner()) = dll;
    if before.as_deref() == dll.map(|d| d.id.as_str()) {
        return;
    }
    tracing::info!(
        translator = what,
        "hot code: translations from now on by this translator; each pipeline swaps at a draw once its variant is made"
    );
    crate::hot_shaders::changed(SWITCH);
}

/// Loads `path` (a copy of it), or finds it loaded already by its content.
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
    let stem = path
        .file_stem()
        .map_or("translator".into(), |s| s.to_string_lossy());
    let copy = dir.join(format!("{stem}-{}.dll", &content.to_hex()[..16]));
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
    // SAFETY: the exports have the signatures of `hot_abi` (checked by its ABI first).
    let (abi, fingerprint, translate, free) = unsafe {
        (
            std::mem::transmute::<_, hot_abi::AbiFn>(export(hot_abi::EXPORT_ABI)?),
            std::mem::transmute::<_, hot_abi::FingerprintFn>(export(hot_abi::EXPORT_FINGERPRINT)?),
            std::mem::transmute::<_, hot_abi::TranslateFn>(export(hot_abi::EXPORT_TRANSLATE)?),
            std::mem::transmute::<_, hot_abi::FreeFn>(export(hot_abi::EXPORT_FREE)?),
        )
    };
    // SAFETY: as above.
    let theirs = unsafe { abi() };
    if theirs != hot_abi::ABI {
        return Err(format!(
            "ABI {theirs}, this executable's is {}",
            hot_abi::ABI
        ));
    }
    let options = Options {
        facts: Facts::now(),
        ..Options::default()
    }
    .encode();
    let mut out = Out::EMPTY;
    // SAFETY: as above.
    let fp = unsafe {
        let code = fingerprint(options.as_ptr(), options.len(), &mut out);
        let fp = out.to_vec();
        free(&mut out);
        (code == 0).then_some(fp)
    }
    .ok_or("its fingerprint export failed")?;
    // (the fingerprint names the translator's sources; the content, anything else built in)
    let mut h = blake3::Hasher::new();
    h.update(&fp);
    h.update(content.as_bytes());
    let id = h.finalize().to_hex()[..16].to_owned();
    let dll: &'static Dll = Box::leak(Box::new(Dll {
        id,
        copy,
        translate,
        free,
    }));
    loaded.push((content, dll));
    Ok(dll)
}

/// The hot translator's id the current DLL has (`crate::hot_shaders`' overlay entry).
pub(crate) fn current_id() -> Option<String> {
    CURRENT
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .map(|d| d.id.clone())
}

/// The hot translator DLL this thread's overlay names, if any.
pub(crate) fn translator() -> Option<&'static Dll> {
    let id = key()?;
    LOADED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(_, d)| *d)
        .find(|d| d.id == id)
}

/// The id this thread's overlay names (part of the shader cache key).
pub(crate) fn key() -> Option<String> {
    victory_shader::hot::var(TRANSLATOR).flatten()
}

/// What a translation of `container` by a DLL takes: this executable's host facts, the shader
/// cache's choices for it and the hot switch values (without the translator entry).
pub(crate) fn options(
    container: &[u8],
    strict: bool,
    pairs: bool,
    vt: bool,
    mask: Option<PixelMask>,
) -> Options {
    let overlay = victory_shader::hot::current()
        .map(|o| {
            o.values()
                .iter()
                .filter(|(n, _)| n != TRANSLATOR)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    Options {
        facts: Facts::now(),
        strict,
        pairs,
        vt,
        misses: crate::rt_hit_only::misses(container),
        mask,
        overlay,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_names_a_dll_or_the_built_in_translator() {
        assert_eq!(parse(None), None);
        assert_eq!(parse(Some("")), None);
        assert_eq!(parse(Some(" 0 ")), None);
        assert_eq!(
            parse(Some("E:/t/victory_shader_hot.dll")),
            Some(PathBuf::from("E:/t/victory_shader_hot.dll"))
        );
    }

    /// Only under an overlay naming a translator is a DLL asked for; the options carry the
    /// overlay's switch values without that entry.
    #[test]
    fn the_overlay_names_the_translator_and_the_options_leave_it_out() {
        use std::sync::Arc;
        use victory_shader::hot::Overlay;
        assert_eq!(key(), None);
        assert!(translator().is_none());
        let overlay = Arc::new(Overlay::new(vec![
            (TRANSLATOR.into(), Some("0123456789abcdef".into())),
            ("VICTORY_WAVE_COLLAPSE".into(), Some("1".into())),
        ]));
        victory_shader::hot::with(Some(&overlay), || {
            assert_eq!(key().as_deref(), Some("0123456789abcdef"));
            assert!(translator().is_none(), "no DLL of that id is loaded");
            let o = options(b"container", true, false, true, None);
            assert_eq!(
                o.overlay,
                vec![("VICTORY_WAVE_COLLAPSE".to_owned(), Some("1".to_owned()))]
            );
            assert!(o.strict && o.vt && !o.pairs);
            assert_eq!(o.facts, Facts::now());
        });
        assert_eq!(key(), None);
    }

    /// The DLL a release build of `victory-shader-hot` left (skipped when there is none): loaded
    /// once by its content, its id stable, and an error crossing the boundary as a message.
    #[test]
    fn a_built_translator_dll_loads_once_and_answers_through_the_abi() {
        let dll = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/release/victory_shader_hot.dll");
        if !dll.is_file() {
            eprintln!("skipped: no {}", dll.display());
            return;
        }
        let first = load(&dll).expect("load");
        let again = load(&dll).expect("load again");
        assert!(std::ptr::eq(first, again), "one load per content");
        assert_eq!(first.id.len(), 16);
        let options = Options {
            facts: Facts::now(),
            ..Options::default()
        };
        let err = first.translate(b"not a container", &options).expect_err("garbage");
        assert!(!err.is_empty() && !err.contains("another ABI"), "{err}");
    }
}
