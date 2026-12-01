//! (freezeguard #514) The player is told in a small Windows box, topmost over the game (and in
//! the watcher's console), and answers there. A box the watcher no longer needs (the game came
//! back, or it acted on its own after `VICTORY_FREEZE_GUARD_RESTART_S`) is closed by its title.

use std::sync::mpsc::{Receiver, channel};

use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IDCANCEL, IDNO, IDYES, MB_ICONWARNING, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO,
    MB_YESNOCANCEL, MessageBoxW, PostMessageW, WM_COMMAND,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Answer {
    Yes,
    No,
    /// Cancel, or the box closed.
    Cancel,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Shows a box titled `title` on a thread of its own; the answer comes on the receiver.
/// `cancel`: Yes / No / Cancel, else Yes / No.
pub fn ask(title: &str, text: &str, cancel: bool) -> Receiver<Answer> {
    let (tx, rx) = channel();
    let (title, text) = (wide(title), wide(text));
    let buttons = if cancel { MB_YESNOCANCEL } else { MB_YESNO };
    let spawned = std::thread::Builder::new()
        .name("victory-guard-ask".into())
        .spawn(move || {
            // SAFETY: two NUL-terminated strings that outlive the call.
            let r = unsafe {
                MessageBoxW(
                    std::ptr::null_mut(),
                    text.as_ptr(),
                    title.as_ptr(),
                    buttons | MB_ICONWARNING | MB_TOPMOST | MB_SETFOREGROUND,
                )
            };
            let _ = tx.send(match r {
                IDYES => Answer::Yes,
                IDNO => Answer::No,
                IDCANCEL => Answer::Cancel,
                _ => Answer::Cancel,
            });
        });
    if let Err(e) = spawned {
        say!("freeze guard: no box ({e})");
    }
    rx
}

/// Closes the box titled `title`, if it is up (a Yes / No / Cancel box answers Cancel).
pub fn close(title: &str) {
    press(title, IDCANCEL);
}

/// Presses button `id` (`IDYES`...) of the box titled `title`, if it is up: a Yes / No box takes
/// no close, only a button.
pub fn press(title: &str, id: i32) {
    let class = wide("#32770");
    let title = wide(title);
    // SAFETY: NUL-terminated strings; a null window is skipped.
    let hwnd = unsafe { FindWindowW(class.as_ptr(), title.as_ptr()) };
    if !hwnd.is_null() {
        // SAFETY: a window Windows found.
        unsafe { PostMessageW(hwnd, WM_COMMAND, id as usize, 0) };
    }
}
