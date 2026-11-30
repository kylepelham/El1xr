//! Graphics: upscaling, DLSS, frame generation, window. Only what the card can do is offered.

use el1xr_launcher::config::{RenderQuality, Upscaler, WindowMode};
use el1xr_launcher::launch::format_amount;
use gpui::{Context, Div, InteractiveElement, IntoElement, StatefulInteractiveElement, ParentElement, SharedString, Styled, div, px};
use victory_core::settings::{self, Kind};

use super::widgets::{act, check, heading, link, row, segmented, stepper};
use super::{Launcher, theme};

const SHARPEN_STEP: f32 = 0.05;

pub fn render(l: &mut Launcher, cx: &mut Context<Launcher>) -> impl IntoElement {
    let card = l.card().cloned();
    let dlss = card.as_ref().is_some_and(|c| c.dlss());
    let fg_max = card.as_ref().map_or(0, |c| c.frame_gen_max());
    let mut page = div().id("graphics").size_full().overflow_y_scroll().flex().flex_col().px(px(28.)).py(px(8.));

    let mut ups = vec![Upscaler::Game, Upscaler::Stretch];
    if dlss {
        ups.push(Upscaler::Dlss);
    }
    let ups = ups
        .into_iter()
        .map(|u| (u.label().to_string(), l.cfg.upscaler == u, act(move |l, _| set(l, |c| c.upscaler = u))))
        .collect();
    let ups_help = if dlss { "Game: the game's own. Simple: a plain stretch. DLSS: NVIDIA's." } else { "DLSS needs an NVIDIA RTX card." };
    page = page.child(heading("Upscaling")).child(row("Upscaler", ups_help, segmented("ups", ups, cx)));

    if l.cfg.upscaler != Upscaler::Game {
        let modes = RenderQuality::ALL
            .iter()
            .filter(|&&q| q != RenderQuality::Dlaa || l.cfg.upscaler == Upscaler::Dlss)
            .map(|&q| (q.label().to_string(), l.cfg.render_quality == q, act(move |l, _| set(l, |c| c.render_quality = q))))
            .collect();
        page = page.child(row("Render size", "Lower renders fewer pixels: more frames, softer picture.", segmented("rq", modes, cx)));
    }
    if l.cfg.upscaler == Upscaler::Dlss && dlss {
        page = page.child(dlss_rows(l, cx));
    }

    page = page.child(heading("Frame generation"));
    if fg_max == 0 {
        page = page.child(row("Frame generation", "Needs an NVIDIA RTX 40 or 50 card.", div().text_color(theme::faint()).child("Not available")));
    } else {
        let mut opts = vec![("Off".to_string(), l.cfg.frame_gen < 2, act(|l, _| set(l, |c| c.frame_gen = 0)))];
        for n in 2..=fg_max {
            opts.push((format!("{n}x"), l.cfg.frame_gen == n, act(move |l, _| set(l, |c| c.frame_gen = n))));
        }
        let streamline = l.runner().streamline_dir.is_some();
        let help = if streamline || l.cfg.frame_gen < 2 {
            "Shows generated frames between real ones. Adds a little input delay."
        } else {
            "Needs NVIDIA's Streamline files (vendor\\streamline\\bin\\x64 beside El1xr)."
        };
        page = page.child(row("Frames shown", help, segmented("fg", opts, cx)));
    }

    let windows = [(WindowMode::Game, "As in game"), (WindowMode::Borderless, "Borderless"), (WindowMode::Windowed, "Windowed")]
        .into_iter()
        .map(|(m, label)| (label.to_string(), l.cfg.window_mode == m, act(move |l, _| set(l, |c| c.window_mode = m))))
        .collect();
    page.child(heading("Window"))
        .child(row("Window", "As in game: what the F9 menu saved, else windowed.", segmented("win", windows, cx)))
        .child(row(
            "Intro",
            "",
            check("intro", "Skip the intro movie", l.cfg.skip_intro, cx, act(|l, _| set(l, |c| c.skip_intro = !c.skip_intro))),
        ))
        .child(
            div().pt(px(22.)).flex().flex_row().child(link("reset-graphics", "Reset everything to defaults", cx, act(|l, _| {
                l.cfg.reset_choices();
                l.save();
            }))),
        )
}

fn set(l: &mut Launcher, f: impl FnOnce(&mut el1xr_launcher::config::Config)) {
    f(&mut l.cfg);
    l.save();
}

fn dlss_rows(l: &mut Launcher, cx: &mut Context<Launcher>) -> Div {
    let models: &[&str] = match settings::info("VICTORY_DLSS_PRESET").map(|i| i.kind) {
        Some(Kind::Choice(c)) => c,
        _ => &["default"],
    };
    let model_opts = models
        .iter()
        .map(|&m| {
            let label = if m == "default" { "Auto".to_string() } else { m.to_uppercase() };
            (label, l.cfg.dlss_model == m, act(move |l, _| set(l, |c| c.dlss_model = m.to_string())))
        })
        .collect();
    let sharpen = l.cfg.sharpen;
    div()
        .flex()
        .flex_col()
        .child(row("DLSS model", "K: newest, best picture. Auto: the driver's choice.", segmented("model", model_opts, cx)))
        .child(row(
            "Sharpening",
            "0 is off. 0.3 is a good start.",
            stepper(
                "sharpen",
                SharedString::from(format_amount(sharpen)),
                sharpen > 0.0,
                cx,
                act(|l, _| set(l, |c| c.sharpen = (c.sharpen - SHARPEN_STEP).max(0.0))),
                act(|l, _| set(l, |c| c.sharpen = (c.sharpen + SHARPEN_STEP).min(1.0))),
            ),
        ))
}
