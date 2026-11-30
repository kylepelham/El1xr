//! If it crashes: where the logs are, copying them, and the three things that fix most crashes.

use el1xr_launcher::process;
use gpui::{ClipboardItem, Context, IntoElement, ParentElement, Styled, div, px};

use super::widgets::{act, button, heading, row};
use super::{Launcher, log_dir, theme};

/// How much of a log the Copy button takes.
const COPY_LINES: usize = 200;

pub fn render(l: &mut Launcher, cx: &mut Context<Launcher>) -> impl IntoElement {
    let crashes = victory_data_dir().join("crashes.log");
    let last = l.last_log.as_ref().map_or("No game started from here yet.".to_string(), |p| p.display().to_string());
    let pictures = l.pc.as_ref().map(|pc| pc.pictures.join("GTA VI"));
    let mut folders = div().flex().flex_row().gap(px(10.)).child(button("open-logs", "Log folder", cx, act(|_, cx| {
        let _ = std::fs::create_dir_all(log_dir());
        cx.open_with_system(&log_dir());
    })));
    if let Some(p) = pictures {
        folders = folders.child(button("open-photos", "Photos", cx, act(move |l, cx| {
            if p.is_dir() {
                cx.open_with_system(&p);
            } else {
                l.note = Some(format!("{} does not exist yet: take a photo in game first.", p.display()));
            }
        })));
    }
    let crashes2 = crashes.clone();
    folders = folders.child(button("open-crashes", "Crash log", cx, act(move |l, cx| {
        if crashes2.is_file() {
            cx.open_with_system(&crashes2);
        } else {
            l.note = Some("No crash log: the game has not reported a crash.".into());
        }
    })));

    let copy = button("copy-log", "Copy log", cx, act(move |l, cx| {
        let Some(path) = l.last_log.clone() else {
            l.note = Some("No log yet.".into());
            return;
        };
        let mut text = format!("El1xr log {}\n", path.display());
        text.push_str(&process::tail(&path, COPY_LINES).join("\n"));
        let crash = process::tail(&crashes, 40);
        if !crash.is_empty() {
            text.push_str("\n\ncrashes.log\n");
            text.push_str(&crash.join("\n"));
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        l.note = Some("The log's last lines are copied. Paste them into an issue on GitHub.".into());
    }));

    let tips = [
        "Restart Windows after a crash, not a shutdown: a lost graphics device needs it.",
        "Out of memory (1455 or 0x8007000E in the log): set a fixed page file of 48 to 64 GB, see Setup.",
        "Still stuck: Copy log and open an issue at github.com/kylepelham/El1xr. Never attach game files.",
    ];
    let mut tip_list = div().flex().flex_col().gap(px(8.)).max_w(px(760.));
    for (i, t) in tips.iter().enumerate() {
        tip_list = tip_list.child(div().flex().flex_row().gap(px(12.)).child(div().w(px(16.)).text_color(theme::muted()).child(format!("{}", i + 1))).child(div().flex_1().child(*t)));
    }

    div()
        .flex()
        .flex_col()
        .px(px(28.))
        .py(px(8.))
        .max_w(px(860.))
        .child(heading("Logs"))
        .child(row("Last game", "Everything the launcher and the game printed.", div().flex().flex_col().gap(px(10.)).child(div().truncate().child(last)).child(copy)))
        .child(row("Folders", "", folders))
        .child(heading("What to try"))
        .child(tip_list)
}

/// `%LOCALAPPDATA%\victory\data`, where the game keeps saves and crashes.log.
fn victory_data_dir() -> std::path::PathBuf {
    std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from).unwrap_or_default().join("victory").join("data")
}
