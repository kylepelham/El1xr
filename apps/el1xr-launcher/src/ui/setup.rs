//! Setup: the folders, what the PC needs, and source mode.

use std::path::PathBuf;

use el1xr_launcher::install::Install;
use el1xr_launcher::probe;
use el1xr_launcher::source::{self, Build};
use el1xr_launcher::system::{self, Level};
use gpui::prelude::FluentBuilder;
use gpui::{ClipboardItem, Context, Div, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div, px};
use gpui::InteractiveElement;

use super::play::{folders, path_line};
use super::widgets::{act, button, button_off, check, heading, link, row};
use super::{Launcher, log_dir, theme};

pub fn render(l: &mut Launcher, cx: &mut Context<Launcher>) -> impl IntoElement {
    let cache = cache_dir(l);
    let mut page = div().id("setup").size_full().overflow_y_scroll().flex().flex_col().px(px(28.)).py(px(8.));
    page = page.child(div().max_w(px(820.)).child(folders(l, cx))).child(div().max_w(px(820.)).child(row(
        "Cache folder",
        "Translated shaders, about 1 GB, more with the driver's own cache.",
        path_line(
            cache.display().to_string(),
            div().flex().flex_row().gap(px(8.)).child(button("pick-cache", "Choose", cx, act(|l, cx| {
                l.choose_folder(cx, |l, p, _| l.cfg.cache_dir = Some(p))
            }))).when(l.cfg.cache_dir.is_some(), |d| {
                d.child(button("default-cache", "Default", cx, act(|l, _| {
                    l.cfg.cache_dir = None;
                    l.save();
                })))
            }),
        ),
    )));
    page = page.child(heading("This PC")).child(checks(l, &cache, cx));
    if let Some(Install::Source { root }) = l.install.clone() {
        page = page.child(source_mode(l, root, cx));
    }
    page
}

pub fn cache_dir(l: &Launcher) -> PathBuf {
    l.cfg.cache_dir.clone().unwrap_or_else(|| {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default().join("victory").join("cache")
    })
}

fn checks(l: &mut Launcher, cache: &std::path::Path, cx: &mut Context<Launcher>) -> Div {
    let Some(pc) = l.pc.clone() else {
        return div().text_color(theme::muted()).child("Reading this PC...");
    };
    let victory_dir = l.install.as_ref().map(|i| i.built_exe()).and_then(|e| e.parent().map(PathBuf::from));
    let found = system::findings(&system::Pc {
        card: l.card(),
        memory: pc.memory,
        cache_free_mb: probe::free_disk_mb(cache),
        tdr_delay: pc.tdr,
        dxil: probe::dxil_found(victory_dir.as_deref()),
    });
    let mut list = div().flex().flex_col().max_w(px(820.));
    for (i, f) in found.into_iter().enumerate() {
        let (word, color) = match f.level {
            Level::Ok => ("OK", theme::ok()),
            Level::Warn => ("Check", theme::warn()),
            Level::Bad => ("Fix", theme::bad()),
        };
        let tdr = f.what.starts_with("GPU timeout") && f.level != Level::Ok;
        let mut text = div().flex().flex_col().flex_1().gap(px(3.)).child(div().child(f.what));
        if !f.fix.is_empty() {
            text = text.child(div().text_size(px(12.5)).text_color(theme::muted()).child(f.fix));
        }
        let mut line = div()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(16.))
            .py(px(8.))
            .child(div().w(px(56.)).flex_none().text_color(color).child(word))
            .child(text);
        if tdr {
            line = line.child(button(SharedString::from(format!("tdr-{i}")), "Copy command", cx, act(|l, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(system::TDR_COMMAND.to_string()));
                l.note = Some("Copied. Paste it into PowerShell opened as administrator, then restart Windows.".into());
            })));
        }
        list = list.child(line);
    }
    list
}

fn source_mode(l: &mut Launcher, root: PathBuf, cx: &mut Context<Launcher>) -> Div {
    let mut part = div().flex().flex_col().max_w(px(820.)).child(heading("Source"));
    let branch_line = match &l.branches {
        None => div().child(link("load-branches", "Show branches", cx, act(move |l, _| {
            l.branches = Some(source::branches(&l.install.as_ref().map(|i| i.dir().to_path_buf()).unwrap_or_default()));
        }))),
        Some(Err(e)) => div().text_color(theme::warn()).child(e.clone()),
        Some(Ok((current, all))) => {
            let mut d = div().flex().flex_row().flex_wrap().gap(px(14.)).child(div().text_color(theme::accent()).child(current.clone()));
            for b in all.iter().filter(|b| *b != current).take(12) {
                let (b2, root2) = (b.clone(), root.clone());
                d = d.child(link(SharedString::from(format!("br-{b}")), b.clone(), cx, act(move |l, _| {
                    l.note = source::switch(&root2, &b2).err();
                    l.branches = Some(source::branches(&root2));
                })));
            }
            d
        }
    };
    part = part.child(row("Branch", "Switching needs a checkout without changes.", branch_line));
    let building = l.build.as_ref().is_some_and(Build::running);
    let summary = l.build.as_ref().map(|b| b.progress.summary()).unwrap_or_default();
    let build_button = if building {
        button("stop-build", "Stop build", cx, act(|l, _| {
            if let Some(b) = l.build.as_mut() {
                b.stop();
            }
        }))
    } else if l.running.is_some() {
        div().id("no-build").child(button_off("Build now"))
    } else {
        let root2 = root.clone();
        button("build", "Build now", cx, act(move |l, _| {
            let log = log_dir().join("build.log");
            let _ = std::fs::create_dir_all(log_dir());
            match Build::start(&root2, log) {
                Ok(b) => l.build = Some(b),
                Err(e) => l.note = Some(format!("Could not start cargo: {e}")),
            }
        }))
    };
    part = part.child(row(
        "Build",
        summary,
        div().flex().flex_row().items_center().gap(px(16.)).child(build_button),
    ));
    part.child(row(
        "At launch",
        "Building at launch picks up a pull; off runs the build you have.",
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(check("build-launch", "Build before playing", l.cfg.build_on_launch, cx, act(|l, _| {
                l.cfg.build_on_launch = !l.cfg.build_on_launch;
                l.save();
            })))
            .child(check("precompile", "Prepare shaders before playing (about 8 minutes)", l.cfg.precompile, cx, act(|l, _| {
                l.cfg.precompile = !l.cfg.precompile;
                l.save();
            }))),
    ))
}
