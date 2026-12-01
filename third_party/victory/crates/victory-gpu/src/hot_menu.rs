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
use std::time::SystemTime;

use victory_menu_abi::{self as abi, Frame, Input, Out};

pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_HOT_MENU").is_ok_and(|v| v.trim() == "1"))
}

struct Dll {
    id: String,
    frame: abi::FrameFn,
    view: Option<abi::ViewFn>,
    key: Option<abi::KeyFn>,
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
        crate::hot_dll::watch("victory-hot-menu", &WATCHED, rebuilt);
        tracing::info!("hot menu: the menu's hot layer can be loaded anew while the title runs (VICTORY_HOT_MENU=1; VICTORY_HOT_MENU_DLL names the DLL)");
        changed("VICTORY_HOT_MENU_DLL");
    });
}

fn changed(_: &str) {
    let path = crate::hot_dll::parse(victory_core::settings::live_var("VICTORY_HOT_MENU_DLL").as_deref());
    *WATCHED.lock().unwrap_or_else(|e| e.into_inner()) = path.clone();
    match path {
        None => {
            *CURRENT.write().unwrap_or_else(|e| e.into_inner()) = None;
            tracing::info!("hot menu: no hot layer");
        }
        Some(path) => load_and_use(&path, None),
    }
}

/// The watcher saw a rebuild of the watched DLL (`crate::hot_dll::watch`).
fn rebuilt(path: &Path, built: SystemTime) {
    load_and_use(path, Some(built));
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
    let (bytes, content) = crate::hot_dll::content(path)?;
    let mut loaded = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, dll)) = loaded.iter().find(|(c, _)| *c == content) {
        return Ok(dll);
    }
    let module = crate::hot_dll::map(path, &bytes, &content)?;
    // SAFETY: the exports have the signatures of `victory_menu_abi` (checked by its ABI first).
    let (abi_fn, frame, free) = unsafe {
        (
            std::mem::transmute::<_, abi::AbiFn>(module.export(abi::EXPORT_ABI)?),
            std::mem::transmute::<_, abi::FrameFn>(module.export(abi::EXPORT_FRAME)?),
            std::mem::transmute::<_, abi::FreeFn>(module.export(abi::EXPORT_FREE)?),
        )
    };
    // SAFETY: as above.
    let theirs = unsafe { abi_fn() };
    if theirs != abi::ABI {
        return Err(format!("ABI {theirs}, this executable's is {}", abi::ABI));
    }
    // An optional export: a layer without views leaves every page as built in.
    // SAFETY: as above.
    let view = module
        .export(abi::EXPORT_VIEW)
        .ok()
        .map(|f| unsafe { std::mem::transmute::<_, abi::ViewFn>(f) });
    let id = content.to_hex()[..16].to_owned();
    // SAFETY: as above.
    let key = module
        .export(abi::EXPORT_KEY)
        .ok()
        .map(|f| unsafe { std::mem::transmute::<_, abi::KeyFn>(f) });
    let dll: &'static Dll = Box::leak(Box::new(Dll {
        id,
        frame,
        view,
        key,
        free,
    }));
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
                abi::Item::Text { text, .. } | abi::Item::Header { text, .. } => Some(text.as_str()),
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

/// Whether the current layer lays out pages (`menu::v2::hot_view`).
pub(crate) fn has_view() -> bool {
    on() && (*CURRENT.read().unwrap_or_else(|e| e.into_inner())).is_some_and(|d| d.view.is_some())
}

/// Whether the current layer takes the menu's keys (`menu::v2::hot_view::key`).
pub(crate) fn has_key() -> bool {
    on() && (*CURRENT.read().unwrap_or_else(|e| e.into_inner())).is_some_and(|d| d.key.is_some())
}

/// The current layer's layout of a page (`None`: no layer, no view, a page it leaves as built
/// in, or a layout naming rows the page does not have, logged).
pub(crate) fn view(input: &abi::ViewIn) -> Option<abi::ViewOut> {
    let dll = (*CURRENT.read().unwrap_or_else(|e| e.into_inner()))?;
    let f = dll.view?;
    let bytes = input.encode();
    let mut out = Out::EMPTY;
    // SAFETY: as in `call`.
    let (code, bytes) = unsafe {
        let code = f(bytes.as_ptr(), bytes.len(), &mut out);
        let bytes = out.to_vec();
        (dll.free)(&mut out);
        (code, bytes)
    };
    let view = match code {
        0 => abi::ViewOut::decode(&bytes)
            .filter(|v| {
                v.rows.iter().all(|r| match r {
                    abi::RowOut::Keep { index, .. } => (*index as usize) < input.rows.len(),
                    abi::RowOut::Info { .. } => true,
                })
            })
            .ok_or_else(|| "a view that does not decode or names rows the page lacks".to_owned()),
        abi::VIEW_BUILT_IN => return None,
        _ => Err(String::from_utf8_lossy(&bytes).into_owned()),
    };
    let mut logged = VIEWS_LOGGED.lock().unwrap_or_else(|e| e.into_inner());
    let first = !logged.iter().any(|(id, page)| *id == dll.id && *page == input.page);
    if first {
        logged.push((dll.id.clone(), input.page.clone()));
    }
    match view {
        Ok(view) => {
            if first {
                let labels: Vec<String> = view
                    .rows
                    .iter()
                    .map(|r| match r {
                        abi::RowOut::Keep { index, label, .. } => {
                            label.clone().unwrap_or_else(|| input.rows[*index as usize].label.clone())
                        }
                        abi::RowOut::Info { label, .. } => label.clone(),
                    })
                    .collect();
                tracing::info!(id = dll.id, page = input.page, ?labels, "hot menu: page laid out by the layer");
            }
            Some(view)
        }
        Err(e) => {
            if first {
                tracing::warn!(id = dll.id, page = input.page, error = %e, "hot menu: the layer's view failed; the page stays as built in");
            }
            None
        }
    }
}

/// The layer's key state (its page memory), handed to each key and replaced by each answer the
/// shell applies; it survives a reload, as the frame state does.
static KEY_STATE: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// Whether an answer fits the page `input` describes (rows that exist, are selectable, open a
/// page or act; a search only while typing).
fn fits(input: &abi::KeyIn, action: &abi::Action) -> bool {
    let row = |i: u32, kind: Option<abi::Kind>| {
        input
            .rows
            .get(i as usize)
            .is_some_and(|&(selectable, k)| selectable && kind.is_none_or(|want| k == want))
    };
    match action {
        abi::Action::Cursor(i) => row(*i, None),
        abi::Action::Open { row: i, .. } => row(*i, Some(abi::Kind::Open)),
        abi::Action::Act(i) => row(*i, Some(abi::Kind::Act)),
        abi::Action::Back { .. } => true,
        abi::Action::Search(_) => input.typing,
    }
}

/// The current layer's answer to a menu key (`None`: no layer, no key export, a key it leaves to
/// the built-in menu, or an answer that does not fit the page, logged). The key state goes in
/// here; `applied` stores the answer's.
pub(crate) fn key(input: &mut abi::KeyIn) -> Option<abi::KeyOut> {
    if !on() {
        return None;
    }
    let dll = (*CURRENT.read().unwrap_or_else(|e| e.into_inner()))?;
    let f = dll.key?;
    input.state = KEY_STATE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let bytes = input.encode();
    let mut out = Out::EMPTY;
    // SAFETY: as in `call`.
    let (code, bytes) = unsafe {
        let code = f(bytes.as_ptr(), bytes.len(), &mut out);
        let bytes = out.to_vec();
        (dll.free)(&mut out);
        (code, bytes)
    };
    match code {
        0 => {}
        abi::KEY_BUILT_IN => return None,
        _ => {
            tracing::warn!(id = dll.id, error = %String::from_utf8_lossy(&bytes), "hot menu: the layer's key failed; the built-in menu handles it");
            return None;
        }
    }
    let answer = abi::KeyOut::decode(&bytes).filter(|o| fits(input, &o.action));
    match &answer {
        Some(o) => tracing::info!(id = dll.id, page = input.page, key = ?input.key, from = input.cursor, action = ?o.action, "hot menu: key handled by the layer"),
        None => tracing::warn!(id = dll.id, page = input.page, key = ?input.key, "hot menu: the layer's key answer does not fit the page; the built-in menu handles it"),
    }
    answer
}

/// The shell applied `answer`: its key state is the layer's from now on.
pub(crate) fn applied(answer: abi::KeyOut) {
    *KEY_STATE.lock().unwrap_or_else(|e| e.into_inner()) = answer.state;
}

/// The (layer, page) pairs whose first layout was logged.
static VIEWS_LOGGED: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

#[cfg(test)]
mod tests {
    use super::*;

    /// The DLL a build of `victory-menu-hot` left (skipped when there is none): loaded once by its
    /// content, and its state carried from one call to the next.
    #[test]
    fn an_answer_must_fit_the_page() {
        let input = abi::KeyIn {
            rows: vec![(true, abi::Kind::Open), (false, abi::Kind::Info), (true, abi::Kind::Act)],
            ..abi::KeyIn::default()
        };
        assert!(fits(&input, &abi::Action::Cursor(2)));
        assert!(!fits(&input, &abi::Action::Cursor(1)), "a readout");
        assert!(!fits(&input, &abi::Action::Cursor(9)));
        assert!(fits(&input, &abi::Action::Open { row: 0, cursor: None }));
        assert!(!fits(&input, &abi::Action::Open { row: 2, cursor: None }), "an action row opens nothing");
        assert!(fits(&input, &abi::Action::Act(2)));
        assert!(!fits(&input, &abi::Action::Act(0)));
        assert!(!fits(&input, &abi::Action::Search("a".into())), "not typing");
        assert!(fits(&input, &abi::Action::Back { cursor: None }));
    }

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
        // Its view lays out Teleport (every row once) and leaves other pages as built in.
        let f = first.view.expect("a view export");
        let page = |name: &str| abi::ViewIn {
            page: name.into(),
            rows: vec![
                abi::RowIn { label: "Places".into(), value: String::new(), help: String::new(), kind: abi::Kind::Open },
                abi::RowIn { label: "To map marker".into(), value: String::new(), help: String::new(), kind: abi::Kind::Act },
            ],
        };
        let ask = |input: &abi::ViewIn| {
            let bytes = input.encode();
            let mut out = Out::EMPTY;
            // SAFETY: as in `call`.
            unsafe {
                let code = f(bytes.as_ptr(), bytes.len(), &mut out);
                let bytes = out.to_vec();
                (first.free)(&mut out);
                (code, bytes)
            }
        };
        let (code, bytes) = ask(&page("Teleport"));
        assert_eq!(code, 0);
        let kept: Vec<u32> = abi::ViewOut::decode(&bytes)
            .expect("a view")
            .rows
            .iter()
            .filter_map(|r| match r {
                abi::RowOut::Keep { index, .. } => Some(*index),
                abi::RowOut::Info { .. } => None,
            })
            .collect();
        assert_eq!(kept, [1, 0]);
        assert_eq!(ask(&page("Settings")).0, abi::VIEW_BUILT_IN);
        // Its key export moves the cursor over selectable rows and leaves Enter built in.
        let k = first.key.expect("a key export");
        let press = |key| {
            let bytes = abi::KeyIn {
                key: Some(key),
                page: "Weapons".into(),
                path: "Weapons".into(),
                depth: 1,
                cursor: 0,
                rows: vec![(true, abi::Kind::Open), (false, abi::Kind::Info), (true, abi::Kind::Act)],
                names: vec!["Carrying".into(), String::new(), "Refill ammo".into()],
                ..abi::KeyIn::default()
            }
            .encode();
            let mut out = Out::EMPTY;
            // SAFETY: as in `call`.
            unsafe {
                let code = k(bytes.as_ptr(), bytes.len(), &mut out);
                let bytes = out.to_vec();
                (first.free)(&mut out);
                (code, abi::KeyOut::decode(&bytes))
            }
        };
        let action = |(code, out): (i32, Option<abi::KeyOut>)| (code, out.map(|o| o.action));
        assert_eq!(action(press(abi::Key::Down)), (0, Some(abi::Action::Cursor(2))));
        assert_eq!(action(press(abi::Key::Enter)), (0, Some(abi::Action::Open { row: 0, cursor: None })));
        assert_eq!(press(abi::Key::Left).0, abi::KEY_BUILT_IN);
    }
}
