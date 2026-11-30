//! Play: the folders when they are missing, the preset, ray tracing and Play.

use el1xr_launcher::config::{Preset, RayTracing};
use gpui::prelude::FluentBuilder;
use gpui::{Context, Div, IntoElement, ParentElement, Styled, div, px};

use super::widgets::{act, button, heading, primary, row, segmented};
use super::{Launcher, Tab, theme};

pub fn render(l: &mut Launcher, cx: &mut Context<Launcher>) -> Div {
    let mut page = div().flex().flex_col().px(px(28.)).py(px(8.)).max_w(px(820.));
    if l.game_ok().is_err() || l.install.is_none() {
        page = page.child(folders(l, cx));
    }
    page = page.child(heading("Preset")).child(presets(l, cx)).child(heading("Ray tracing")).child(ray_tracing(l, cx));
    page.child(play_bar(l, cx))
}

/// The two folders the game needs, with what is wrong in plain words.
pub fn folders(l: &mut Launcher, cx: &mut Context<Launcher>) -> Div {
    let game_help = match l.game_ok() {
        Ok(()) => String::new(),
        Err(e) => e,
    };
    let game = l.cfg.game_dir.as_ref().map_or("Not chosen".to_string(), |p| p.display().to_string());
    let el1xr = l.install.as_ref().map_or("Not chosen".to_string(), |i| i.dir().display().to_string());
    let el1xr_help = match &l.install {
        None => "The folder with victory.exe, or an El1xr source checkout.".to_string(),
        Some(i) if i.is_source() => "Source checkout.".to_string(),
        Some(_) => String::new(),
    };
    div()
        .flex()
        .flex_col()
        .child(heading("Folders"))
        .child(row(
            "Game folder",
            game_help,
            path_line(game, button("pick-game", "Choose", cx, act(|l, cx| l.choose_folder(cx, |l, p, _| l.cfg.game_dir = Some(p))))),
        ))
        .child(row(
            "El1xr folder",
            el1xr_help,
            path_line(
                el1xr,
                button(
                    "pick-el1xr",
                    "Choose",
                    cx,
                    act(|l, cx| {
                        l.choose_folder(cx, |l, p, cx| {
                            l.cfg.el1xr_dir = Some(p);
                            l.find_install(cx);
                        })
                    }),
                ),
            ),
        ))
}

pub fn path_line(path: String, button: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_row()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(12.))
        .child(div().flex_1().min_w_0().truncate().text_color(theme::text()).child(path))
        .child(button)
}

fn presets(l: &mut Launcher, cx: &mut Context<Launcher>) -> Div {
    let dlss = l.card().is_some_and(|c| c.dlss());
    let options = Preset::ALL
        .iter()
        .map(|&p| {
            (
                p.label().to_string(),
                l.cfg.preset == p,
                act(move |l, _| {
                    l.cfg.apply_preset(p, dlss);
                    l.save();
                }),
            )
        })
        .collect();
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(div().flex().flex_row().child(segmented("preset", options, cx)))
        .child(div().text_size(px(12.5)).text_color(theme::muted()).child(l.cfg.preset.help()))
}

fn ray_tracing(l: &mut Launcher, cx: &mut Context<Launcher>) -> Div {
    let hardware = l.card().is_some_and(|c| c.hardware_rt());
    let mut modes = vec![RayTracing::Off, RayTracing::Software];
    if hardware {
        modes.push(RayTracing::Hardware);
    }
    let options = modes
        .into_iter()
        .map(|m| {
            let label = if m == RayTracing::Hardware { "Hardware (experimental)".to_string() } else { m.label().to_string() };
            (
                label,
                l.cfg.ray_tracing == m,
                act(move |l, _| {
                    l.cfg.ray_tracing = m;
                    l.save();
                }),
            )
        })
        .collect();
    let help = match l.cfg.ray_tracing {
        RayTracing::Off => "Light from a fast stand-in. The safest choice.",
        RayTracing::Software => "The console's own ray tracing, run in software: better reflections, fewer frames.",
        RayTracing::Hardware => "Your card's ray tracing (DXR). Still being worked on.",
    };
    let note = if l.pc.is_some() && !hardware { " Hardware needs a card with DXR 1.1." } else { "" };
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(div().flex().flex_row().child(segmented("rt", options, cx)))
        .child(div().text_size(px(12.5)).text_color(theme::muted()).child(format!("{help}{note}")))
}

fn play_bar(l: &mut Launcher, cx: &mut Context<Launcher>) -> Div {
    let running = l.running.is_some();
    let ready = l.game_ok().is_ok() && l.install.is_some();
    let action = if running {
        primary("stop", "Stop", cx, act(|l, _| l.stop()))
    } else {
        primary("play", "Play", cx, act(|l, cx| l.play(cx))).when(!ready, |d| d.opacity(0.45))
    };
    let mut status = div().flex().flex_col().gap(px(3.)).flex_1().min_w_0();
    if running {
        for line in &l.tail {
            status = status.child(
                div().font_family(theme::MONO).text_size(px(12.)).text_color(theme::muted()).truncate().child(line.clone()),
            );
        }
    } else if let Some(ended) = &l.ended {
        status = status.child(div().text_color(theme::muted()).child(ended.clone()));
    } else if l.tab == Tab::Play {
        let line = summary(l);
        status = status.child(div().text_color(theme::muted()).child(line));
    }
    div()
        .mt(px(28.))
        .pt(px(18.))
        .border_t_1()
        .border_color(theme::line())
        .flex()
        .flex_row()
        .items_center()
        .gap(px(20.))
        .child(status)
        .child(action)
}

/// One line saying what Play will do.
fn summary(l: &Launcher) -> String {
    let plan = l.plan();
    let mut parts = vec![l.cfg.preset.label().to_string(), format!("ray tracing {}", l.cfg.ray_tracing.label().to_lowercase())];
    if let Some(u) = plan.overrides.get("VICTORY_UPSCALE") {
        parts.push(if u == "dlss" { "DLSS".into() } else { "simple upscale".into() });
    }
    if let Some(i) = plan.args.iter().position(|a| a == "-FrameGenMult") {
        parts.push(format!("frame generation {}x", plan.args[i + 1]));
    }
    let mut line = parts.join(", ");
    if let Some(n) = plan.notes.first() {
        line.push_str(". ");
        line.push_str(n);
    }
    line
}
