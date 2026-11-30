//! Settings, Folders and PC: the folders and what this PC needs. Source: an El1xr checkout's options.

use std::path::{Path, PathBuf};

use el1xr_launcher::install::Install;
use el1xr_launcher::probe;
use el1xr_launcher::source::{self, Build};
use el1xr_launcher::system::{self, Finding, Level};
use gpui::prelude::FluentBuilder;
use gpui::{AnyElement, ClipboardItem, Context, Div, IntoElement, ParentElement, SharedString, Styled, div, px};

use super::widgets::{act, button, group, link, section_title, setting, status_word, switch};
use super::{Launcher, log_dir, theme};
use theme::{S2, S3, S4};

pub fn cache_dir(l: &Launcher) -> PathBuf {
    l.cfg.cache_dir.clone().unwrap_or_else(|| {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default().join("victory").join("cache")
    })
}

pub fn findings(l: &Launcher) -> Option<Vec<Finding>> {
    let pc = l.pc.as_ref()?;
    let victory_dir = l.install.as_ref().map(Install::built_exe).and_then(|e| e.parent().map(PathBuf::from));
    Some(system::findings(&system::Pc {
        card: l.card(),
        memory: pc.memory,
        cache_free_mb: probe::free_disk_mb(&cache_dir(l)),
        tdr_delay: pc.tdr,
        dxil: probe::dxil_found(victory_dir.as_deref()),
    }))
}

pub fn folder_rows(l: &mut Launcher, cx: &mut Context<Launcher>) -> Vec<AnyElement> {
    let game = l.cfg.game_dir.as_ref().map_or("Not found".to_string(), |p| p.display().to_string());
    let game_help = match l.game_ok() {
        Ok(()) => game,
        Err(e) => format!("{e}: {game}"),
    };
    let el1xr = l.install.as_ref().map_or("Not found: the folder with victory.exe".to_string(), |i| i.dir().display().to_string());
    vec![
        setting("Game folder", game_help, button(l, "pick-game", "Change", cx, act(|l, cx| l.choose_folder(cx, |l, p, _| l.cfg.game_dir = Some(p))))),
        setting(
            "El1xr folder",
            el1xr,
            button(l, "pick-el1xr", "Change", cx, act(|l, cx| {
                l.choose_folder(cx, |l, p, cx| {
                    l.cfg.el1xr_dir = Some(p);
                    l.find_install(cx);
                })
            })),
        ),
    ]
}

pub fn render(l: &mut Launcher, cx: &mut Context<Launcher>) -> AnyElement {
    let mut rows = folder_rows(l, cx);
    let cache = cache_dir(l);
    let custom = l.cfg.cache_dir.is_some();
    rows.push(setting(
        "Shader cache",
        cache.display().to_string(),
        div()
            .flex()
            .flex_row()
            .gap(px(S2))
            .when(custom, |d| d.child(button(l, "cache-default", "Default", cx, act(|l, _| {
                l.cfg.cache_dir = None;
                l.save();
            }))))
            .child(button(l, "pick-cache", "Change", cx, act(|l, cx| l.choose_folder(cx, |l, p, _| l.cfg.cache_dir = Some(p))))),
    ));
    div()
        .flex()
        .flex_col()
        .child(group(rows))
        .child(section_title("This PC"))
        .child(checks(l, cx))
        .into_any_element()
}

pub fn checks(l: &mut Launcher, cx: &mut Context<Launcher>) -> Div {
    let Some(found) = findings(l) else {
        return div().text_color(theme::muted()).child("Reading this PC");
    };
    let mut rows = Vec::new();
    for (i, f) in found.into_iter().enumerate() {
        let (word, color) = match f.level {
            Level::Ok => ("OK", theme::ok()),
            Level::Warn => ("Check", theme::warn()),
            Level::Bad => ("Fix", theme::bad()),
        };
        let tdr = f.what.starts_with("GPU timeout") && f.level != Level::Ok;
        let mut line = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(S4))
            .py(px(S3))
            .child(status_word(word, color))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(div().child(f.what))
                    .when(!f.fix.is_empty(), |d| d.child(div().text_size(px(theme::T_SMALL)).text_color(theme::muted()).child(f.fix))),
            );
        if tdr {
            line = line.child(button(l, &format!("tdr-{i}"), "Copy command", cx, act(|l, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(system::TDR_COMMAND.to_string()));
                l.note = Some("Copied: paste it into an administrator PowerShell, then restart".into());
            })));
        }
        rows.push(line.into_any_element());
    }
    group(rows)
}

pub fn source(l: &mut Launcher, cx: &mut Context<Launcher>) -> AnyElement {
    let Some(root) = l.install.as_ref().map(|i| i.dir().to_path_buf()) else { return div().into_any_element() };
    let branch: AnyElement = match &l.branches {
        None => link("load-branches", "Show branches", cx, act(|l, _| {
            let root = l.install.as_ref().map(|i| i.dir().to_path_buf()).unwrap_or_default();
            l.branches = Some(source::branches(&root));
        }))
        .into_any_element(),
        Some(Err(e)) => div().max_w(px(360.)).text_color(theme::warn()).child(e.clone()).into_any_element(),
        Some(Ok((current, all))) => {
            let mut d = div().flex().flex_row().flex_wrap().justify_end().max_w(px(420.)).gap(px(S3)).child(div().text_color(theme::accent()).child(current.clone()));
            for b in all.iter().filter(|b| *b != current).take(10) {
                let (b2, root2) = (b.clone(), root.clone());
                d = d.child(link(SharedString::from(format!("br-{b}")), b.clone(), cx, act(move |l, _| {
                    l.note = source::switch(&root2, &b2).err();
                    l.branches = Some(source::branches(&root2));
                })));
            }
            d.into_any_element()
        }
    };
    let building = l.build.as_ref().is_some_and(Build::running);
    let summary = l.build.as_ref().map(|b| b.progress.summary()).unwrap_or_else(|| "cargo build --release".into());
    let build = if building {
        button(l, "stop-build", "Stop", cx, act(|l, _| {
            if let Some(b) = l.build.as_mut() {
                b.stop();
            }
        }))
    } else {
        let root2 = root.clone();
        button(l, "build", "Build now", cx, act(move |l, _| start_build(l, &root2)))
    };
    group(vec![
        setting("Branch", "Switching needs a clean checkout", branch),
        setting("Build", summary, build),
        setting("Build before playing", "Picks up a pull", switch(l, "s-build", l.cfg.build_on_launch, cx, |l, on| {
            l.cfg.build_on_launch = on;
            l.save();
        })),
        setting("Prepare shaders first", "About 8 minutes, once", switch(l, "s-pre", l.cfg.precompile, cx, |l, on| {
            l.cfg.precompile = on;
            l.save();
        })),
    ])
    .into_any_element()
}

fn start_build(l: &mut Launcher, root: &Path) {
    if l.running.is_some() {
        l.note = Some("Stop the game first".into());
        return;
    }
    let _ = std::fs::create_dir_all(log_dir());
    match Build::start(root, log_dir().join("build.log")) {
        Ok(b) => l.build = Some(b),
        Err(e) => l.note = Some(format!("Could not start cargo: {e}")),
    }
}
