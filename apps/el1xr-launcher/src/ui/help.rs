//! If it crashes: the log, copying it, the folders, and what fixes most crashes.

use el1xr_launcher::{install, process};
use gpui::{AnyElement, ClipboardItem, Context, IntoElement, ParentElement, Styled, div, px};

use super::widgets::{act, button, group, section_title, setting};
use super::{Launcher, log_dir, theme};

/// How much of a log Copy log takes.
const COPY_LINES: usize = 200;

pub fn render(l: &mut Launcher, cx: &mut Context<Launcher>) -> AnyElement {
    let crashes = victory_data_dir().join("crashes.log");
    let last = l.last_log.as_ref().map_or("No game started from here yet".to_string(), |p| p.display().to_string());
    let crashes2 = crashes.clone();
    let copy = button(l, "copy-log", "Copy log", cx, act(move |l, cx| {
        let Some(path) = l.last_log.clone() else {
            l.note = Some("No log yet".into());
            return;
        };
        let mut text = format!("El1xr {} log {}\n", l.version, path.display());
        text.push_str(&process::tail(&path, COPY_LINES).join("\n"));
        let crash = process::tail(&crashes2, 40);
        if !crash.is_empty() {
            text.push_str("\n\ncrashes.log\n");
            text.push_str(&crash.join("\n"));
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        l.note = Some("Log copied: paste it into a GitHub issue".into());
    }));
    let pictures = l.pc.as_ref().map(|pc| pc.pictures.join("GTA VI"));
    let open_logs = button(l, "open-logs", "Open", cx, act(|_, cx| {
        let _ = std::fs::create_dir_all(log_dir());
        cx.open_with_system(&log_dir());
    }));
    let open_photos = button(l, "open-photos", "Open", cx, act(move |l, cx| match &pictures {
        Some(p) if p.is_dir() => cx.open_with_system(p),
        _ => l.note = Some("No photos yet".into()),
    }));
    // F12 screenshots: victory-gpu's screenshot.rs writes %USERPROFILE%\Pictures\Neptune (not the shell's
    // Pictures folder, which OneDrive may move).
    let shots = std::env::var_os("USERPROFILE").map(|p| install::screenshot_dir(std::path::Path::new(&p)));
    let open_shots = button(l, "open-shots", "Open", cx, act(move |l, cx| match &shots {
        Some(p) if p.is_dir() => cx.open_with_system(p),
        _ => l.note = Some("No screenshots yet: F12 in the game takes one".into()),
    }));
    let open_crash = button(l, "open-crashes", "Open", cx, act(move |l, cx| {
        if crashes.is_file() {
            cx.open_with_system(&crashes);
        } else {
            l.note = Some("No crash reported".into());
        }
    }));
    let tips = [
        "Restart Windows after a crash, not a shutdown.",
        "Error 1455 or 0x8007000E: set a fixed 48 to 64 GB page file.",
        "Still stuck: Copy log and open an issue on github.com/kylepelham/El1xr. Never attach game files.",
    ];
    let tip_rows = tips
        .iter()
        .enumerate()
        .map(|(i, t)| {
            div()
                .flex()
                .flex_row()
                .gap(px(theme::S4))
                .py(px(theme::S3))
                .child(div().w(px(16.)).text_color(theme::faint()).child(format!("{}", i + 1)))
                .child(div().flex_1().child(*t))
                .into_any_element()
        })
        .collect();
    div()
        .flex()
        .flex_col()
        .child(group(vec![
            setting("Last game", last, copy),
            setting("Logs", "", open_logs),
            setting("Crash log", "", open_crash),
            setting("Photos", "Photo Studio, Pictures\\GTA VI", open_photos),
            setting("Screenshots", "F12, Pictures\\Neptune", open_shots),
        ]))
        .child(section_title("What to try"))
        .child(group(tip_rows))
        .into_any_element()
}

/// `%LOCALAPPDATA%\victory\data`, where the game keeps saves and crashes.log.
fn victory_data_dir() -> std::path::PathBuf {
    std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from).unwrap_or_default().join("victory").join("data")
}
