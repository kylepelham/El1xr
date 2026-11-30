//! (freezeguard #514) The kill key, `VICTORY_FREEZE_GUARD_KEY=<chord>` (default off; the launcher's
//! `-FreezeGuard` sets `ctrl+alt+end`): a global hotkey the watcher holds, so it works while a
//! frozen fullscreen game blocks Alt+Tab. A press saves the evidence and ends the game at once.

use std::sync::mpsc::Sender;

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};

/// A chord: (modifier bits, virtual key).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Chord {
    pub mods: u32,
    pub vk: u32,
}

/// `ctrl+alt+end`, `Ctrl+Shift+F12`, `alt+pause`...: at least one modifier and one key.
pub fn parse(text: &str) -> Option<Chord> {
    let mut mods = 0;
    let mut vk = None;
    for part in text.split('+').map(|p| p.trim().to_ascii_lowercase()) {
        match part.as_str() {
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "alt" => mods |= MOD_ALT,
            "shift" => mods |= MOD_SHIFT,
            "win" => mods |= MOD_WIN,
            key if vk.is_none() => vk = Some(key_code(key)?),
            _ => return None,
        }
    }
    let vk = vk?;
    (mods != 0).then_some(Chord { mods, vk })
}

fn key_code(key: &str) -> Option<u32> {
    let named = match key {
        "end" => 0x23,
        "home" => 0x24,
        "insert" | "ins" => 0x2D,
        "delete" | "del" => 0x2E,
        "pause" | "break" => 0x13,
        "pageup" | "pgup" => 0x21,
        "pagedown" | "pgdn" => 0x22,
        "backspace" => 0x08,
        "scrolllock" => 0x91,
        _ => 0,
    };
    if named != 0 {
        return Some(named);
    }
    if let Some(n) = key.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        return (1..=24).contains(&n).then_some(0x70 + n - 1);
    }
    match key.as_bytes() {
        [c] if c.is_ascii_alphanumeric() => Some(u32::from(c.to_ascii_uppercase())),
        _ => None,
    }
}

/// Holds `chord` on a thread of its own; each press sends `()`. Err when Windows refuses it
/// (another program holds the same chord).
pub fn hold(chord: Chord, pressed: Sender<()>) -> Result<(), String> {
    let (ready, said) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("victory-guard-key".into())
        .spawn(move || {
            // SAFETY: a thread hotkey (no window): WM_HOTKEY comes to this thread's queue.
            if unsafe {
                RegisterHotKey(std::ptr::null_mut(), 1, chord.mods | MOD_NOREPEAT, chord.vk)
            } == 0
            {
                let _ = ready.send(Err(std::io::Error::last_os_error().to_string()));
                return;
            }
            let _ = ready.send(Ok(()));
            let mut msg = MSG::default();
            // SAFETY: this thread's own queue.
            while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
                if msg.message == WM_HOTKEY && pressed.send(()).is_err() {
                    return;
                }
            }
        })
        .map_err(|e| e.to_string())?;
    said.recv().map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_parse_with_their_modifiers() {
        assert_eq!(
            parse("ctrl+alt+end"),
            Some(Chord {
                mods: MOD_CONTROL | MOD_ALT,
                vk: 0x23
            })
        );
        assert_eq!(
            parse(" Ctrl + Shift + F12 "),
            Some(Chord {
                mods: MOD_CONTROL | MOD_SHIFT,
                vk: 0x7B
            })
        );
        assert_eq!(
            parse("alt+k"),
            Some(Chord {
                mods: MOD_ALT,
                vk: u32::from(b'K')
            })
        );
        assert_eq!(
            parse("win+pause"),
            Some(Chord {
                mods: MOD_WIN,
                vk: 0x13
            })
        );
    }

    #[test]
    fn a_chord_needs_one_modifier_and_one_known_key() {
        assert_eq!(parse("end"), None, "no modifier");
        assert_eq!(parse("ctrl+alt"), None, "no key");
        assert_eq!(parse("ctrl+end+home"), None, "two keys");
        assert_eq!(parse("ctrl+f25"), None);
        assert_eq!(parse("ctrl+banana"), None);
        assert_eq!(parse(""), None);
    }
}
