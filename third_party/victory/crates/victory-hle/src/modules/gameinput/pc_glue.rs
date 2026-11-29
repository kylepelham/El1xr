//! (El1xr, #428) The PC controls' glue ([`super::pc_controls`]): the bindings file, the context
//! tracker, mouse look and the proof script, turned into the stand-in pad each poll.

use std::sync::{LazyLock, Mutex};

use super::pc_controls::{
    Config, Context, DEFAULT_TEXT, Look, SCRIPT_VAR, Script, Scripted, Tracker, VAR, VK_LMB,
    VK_MMB, VK_RMB, VK_X1, VK_X2,
};
use super::{KeyState, Mouse, PadState};

/// `VICTORY_PC_CONTROLS=1`.
pub(super) fn on() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| {
        let on = super::env_truthy(std::env::var(VAR).ok().as_deref());
        if on {
            tracing::info!(
                "PC controls on (VICTORY_PC_CONTROLS=1): bindings per context, linear mouse look (click or F2 / ~ takes the mouse)"
            );
        }
        on
    });
    *ON
}

/// `%LOCALAPPDATA%\victory\controls.txt`, written with the defaults when missing.
fn config() -> Config {
    let Some(dir) = std::env::var_os("LOCALAPPDATA") else {
        return Config::default();
    };
    let path = std::path::Path::new(&dir)
        .join("victory")
        .join("controls.txt");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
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

struct Pc {
    config: Config,
    tracker: Tracker,
    look: Look,
    script: Script,
}

static PC: LazyLock<Mutex<Pc>> = LazyLock::new(|| {
    let (script, bad) = Script::parse(&std::env::var(SCRIPT_VAR).unwrap_or_default());
    for entry in bad {
        tracing::warn!(entry, "PC script: an entry that does not parse is left out");
    }
    if !script.0.is_empty() {
        tracing::info!(
            spans = script.0.len(),
            "PC script: VICTORY_PC_SCRIPT holds keys and mouse moves (diag)"
        );
    }
    Mutex::new(Pc {
        config: config(),
        tracker: Tracker::default(),
        look: Look::default(),
        script,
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
        script,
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
    let (mut dx, mut dy) = counts;
    let (mut rx, mut ry) = (None, None);
    if let Some(world) = victory_gpu::modmenu::pc_context::world_secs() {
        for s in script.at(world) {
            match *s {
                Scripted::Key(vk) => {
                    held.push(vk);
                    keys.push(key(vk));
                }
                Scripted::KeyboardOnly(vk) => keys.push(key(vk)),
                Scripted::Mouse(x, y) => (dx, dy) = (dx + x, dy + y),
                Scripted::RightX(v) => rx = Some(v),
                Scripted::RightY(v) => ry = Some(v),
            }
        }
    }
    let pos = victory_gpu::modmenu::pc_context::player_pos();
    if let Some(line) = tracker.update(config, now, &held, pos) {
        tracing::info!(pos = ?pos, "PC controls: {line}");
    }
    let mut pad = super::pc_controls::pad(config, tracker.context, &held);
    let (lx, ly) = look.stick(&config.look, now, dx, dy);
    pad.right_x = rx.unwrap_or((pad.right_x + lx).clamp(-1.0, 1.0));
    pad.right_y = ry.unwrap_or((pad.right_y + ly).clamp(-1.0, 1.0));
    victory_gpu::modmenu::pc_context::note_sent(
        pad.right_x,
        pad.right_y,
        tracker.context == Context::Vehicle,
        dx,
        dy,
    );
    pad
}
