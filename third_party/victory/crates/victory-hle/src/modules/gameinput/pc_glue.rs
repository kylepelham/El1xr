//! (El1xr, #428) The PC controls' glue ([`super::pc_controls`]): the bindings file, the context
//! tracker, mouse look and the proof script, turned into the stand-in pad each poll. The switch,
//! the mouse speed and invert, and the proof script are live settings.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex};

use victory_core::settings::Live;
use victory_gpu::modmenu::pc_context;

use super::pc_controls::{
    Config, Context, DEFAULT_TEXT, Look, MenuGuard, MouseCarry, Script, Scripted, Tracker, VK_LMB,
    VK_MMB, VK_RMB, VK_X1, VK_X2,
};
use super::{KeyState, Mouse, PadState};

/// `VICTORY_PC_CONTROLS=1` (live): a change is logged once.
pub(super) fn on() -> bool {
    static ON: Live = Live::flag("VICTORY_PC_CONTROLS");
    static WAS: AtomicBool = AtomicBool::new(false);
    let on = ON.get_bool();
    if WAS.swap(on, Relaxed) != on {
        if on {
            tracing::info!(
                "PC controls on (VICTORY_PC_CONTROLS=1): bindings per context, linear mouse look (click or F2 / ~ takes the mouse)"
            );
        } else {
            tracing::info!("PC controls off (VICTORY_PC_CONTROLS)");
        }
    }
    on
}

/// `VICTORY_PC_MOUSE_SENS` (live): the mouse look speed, times the bindings' degrees per count;
/// 1 when unset or not a number in 0.1..10.
fn sens() -> f32 {
    static SENS: Live = Live::new("VICTORY_PC_MOUSE_SENS", |v| {
        let s = v
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|s| (0.1..=10.0).contains(s))
            .unwrap_or(1.0);
        s.to_bits()
    });
    SENS.get_f64() as f32
}

/// `VICTORY_PC_MENU_GUARD=1` (live): [`MenuGuard`].
fn menu_guard() -> bool {
    static ON: Live = Live::flag("VICTORY_PC_MENU_GUARD");
    ON.get_bool()
}

/// `VICTORY_PC_HIDE_BOUND=1` (live): the title's own keyboard device does not get the keys the
/// bindings use, so a key does only what `controls.txt` says (the title also reads the keyboard
/// and may act on some keys itself, as upstream's #3801 saw with Space and Tab).
fn hide_bound() -> bool {
    static ON: Live = Live::flag("VICTORY_PC_HIDE_BOUND");
    ON.get_bool()
}

/// `VICTORY_PC_INVERT_Y=1` (live): mouse up looks down (on top of the bindings' `invert_y`).
fn invert() -> bool {
    static INVERT: Live = Live::flag("VICTORY_PC_INVERT_Y");
    INVERT.get_bool()
}

fn config() -> Config {
    let Some(dir) = std::env::var_os("LOCALAPPDATA") else {
        return Config::default();
    };
    let path = std::path::Path::new(&dir)
        .join("victory")
        .join("controls.txt");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) if !super::pc_controls::outdated(&t) => t,
        Ok(t) => {
            let bak = path.with_extension("txt.bak");
            let wrote = std::fs::write(&bak, t).and_then(|()| std::fs::write(&path, DEFAULT_TEXT));
            tracing::info!(path = %path.display(), bak = %bak.display(), ok = wrote.is_ok(), "PC controls: controls.txt from an older version set aside; wrote the current defaults");
            DEFAULT_TEXT.to_owned()
        }
        Err(_) => {
            let wrote = std::fs::create_dir_all(path.parent().unwrap_or(&path))
                .and_then(|()| std::fs::write(&path, DEFAULT_TEXT));
            tracing::info!(path = %path.display(), ok = wrote.is_ok(), "PC controls: wrote the default bindings");
            DEFAULT_TEXT.to_owned()
        }
    };
    let (config, bad) = Config::parse(&text);
    for line in bad {
        tracing::warn!(
            line,
            "PC controls: a line of controls.txt that does not parse is left out"
        );
    }
    tracing::info!(path = %path.display(), binds = config.binds.len(), "PC controls: bindings read");
    config
}

/// The proof script now in effect: its text, its spans, the world second it counts from (the
/// first world frame after it was set) and the snaps taken.
#[derive(Default)]
struct Scripting {
    text: String,
    script: Script,
    base: Option<f64>,
    snapped: u64,
}

impl Scripting {
    /// What runs now: the live `VICTORY_PC_SCRIPT` (parsed again when it changes), timed from the
    /// world frame it was first seen at; `None` before the world.
    fn now(&mut self) -> Option<f64> {
        let text = victory_core::settings::live_var("VICTORY_PC_SCRIPT").unwrap_or_default();
        if text != self.text {
            let (script, bad) = Script::parse(&text);
            for entry in bad {
                tracing::warn!(entry, "PC script: an entry that does not parse is left out");
            }
            if !script.0.is_empty() {
                tracing::info!(
                    spans = script.0.len(),
                    "PC script: VICTORY_PC_SCRIPT holds keys and mouse moves (diag), from now"
                );
            }
            *self = Scripting {
                text,
                script,
                ..Scripting::default()
            };
        }
        if self.script.0.is_empty() {
            return None;
        }
        let world = pc_context::world_secs()?;
        Some(world - *self.base.get_or_insert(world))
    }
}

struct Pc {
    config: Config,
    tracker: Tracker,
    look: Look,
    scripting: Scripting,
    scripted_mouse: MouseCarry,
    guard: MenuGuard,
}

static PC: LazyLock<Mutex<Pc>> = LazyLock::new(|| {
    Mutex::new(Pc {
        config: config(),
        tracker: Tracker::default(),
        look: Look::default(),
        scripting: Scripting::default(),
        scripted_mouse: MouseCarry::default(),
        guard: MenuGuard::default(),
    })
});

fn key(vk: u8) -> KeyState {
    KeyState {
        virtual_key: vk,
        ..Default::default()
    }
}

/// The stand-in pad from the keys held, the mouse and its counts since the last poll; scripted
/// keys are added to `keys` (the keyboard device) as well. `now` is seconds since input started.
pub(super) fn pad(
    keys: &mut Vec<KeyState>,
    mouse: Mouse,
    counts: (i32, i32),
    now: f64,
) -> PadState {
    let mut pc = super::lock(&PC);
    let Pc {
        config,
        tracker,
        look,
        scripting,
        scripted_mouse,
        guard,
    } = &mut *pc;
    let mut held: Vec<u8> = keys.iter().map(|k| k.virtual_key).collect();
    for (down, vk) in [
        (mouse.left, VK_LMB),
        (mouse.right, VK_RMB),
        (mouse.middle, VK_MMB),
        (mouse.x1, VK_X1),
        (mouse.x2, VK_X2),
    ] {
        if down {
            held.push(vk);
        }
    }
    if menu_guard() {
        let left_out = guard.filter(victory_gpu::menu::blocked(), &mut held);
        keys.retain(|k| !left_out.contains(&k.virtual_key));
    }
    if hide_bound() {
        keys.retain(|k| !config.uses(k.virtual_key));
    }
    let (mut dx, mut dy) = counts;
    let (mut rx, mut ry) = (None, None);
    let mut mouse_per_s = None;
    if let Some(t) = scripting.now() {
        let mut snap = false;
        for (i, s) in scripting.script.at(t) {
            match *s {
                Scripted::Key(vk) => {
                    held.push(vk);
                    keys.push(key(vk));
                }
                Scripted::KeyboardOnly(vk) => keys.push(key(vk)),
                Scripted::Mouse(x, y) => mouse_per_s = Some((x, y)),
                Scripted::RightX(v) => rx = Some(v),
                Scripted::RightY(v) => ry = Some(v),
                Scripted::Snap if i < 64 && scripting.snapped & 1 << i == 0 => {
                    scripting.snapped |= 1 << i;
                    snap = true;
                }
                Scripted::Snap => {}
            }
        }
        if snap {
            let asked = pc_context::snap();
            tracing::info!(script_s = t, asked = ?asked, "PC script: snap");
        }
    }
    let (sx, sy) = scripted_mouse.counts(now, mouse_per_s);
    (dx, dy) = (dx + sx, dy + sy);
    let pos = pc_context::player_pos();
    let seated = pc_context::seated();
    if let Some(line) = tracker.update(config, now, &held, pos, seated) {
        tracing::info!(pos = ?pos, "PC controls: {line}");
    }
    let mut pad = super::pc_controls::pad(config, tracker.context, &held);
    let mut look_settings = config.look.clone();
    look_settings.deg_per_count *= sens();
    look_settings.invert_y ^= invert();
    let (lx, ly) = look.stick(&look_settings, now, dx, dy);
    pad.right_x = rx.unwrap_or((pad.right_x + lx).clamp(-1.0, 1.0));
    pad.right_y = ry.unwrap_or((pad.right_y + ly).clamp(-1.0, 1.0));
    pc_context::note_sent(
        pad.right_x,
        pad.right_y,
        tracker.context == Context::Vehicle,
        dx,
        dy,
        pad.buttons,
        [pad.left_x, pad.left_y, pad.left_trigger, pad.right_trigger],
    );
    pad
}
