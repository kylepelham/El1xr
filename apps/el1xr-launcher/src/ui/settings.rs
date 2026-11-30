//! Settings: a section list on the left, the section on the right. Nobody has to come here to play.

use el1xr_launcher::config::{Config, RayTracing, RenderQuality, Upscaler, WindowMode};
use el1xr_launcher::install::Install;
use el1xr_launcher::launch::format_amount;
use gpui::{
    AnimationExt, AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use victory_core::settings::{self, Kind};

use super::motion::{MEDIUM, anim};
use super::widgets::{act, choice, choice_rows, clickable, group, hover_fill, icon, link, setting, stepper, switch};
use super::{Launcher, Section, View, advanced, help, pc, theme};
use theme::{R_LG, S2, S3, S4, S5, S6};

const SHARPEN_STEP: f32 = 0.05;

fn sections(l: &Launcher) -> Vec<Section> {
    let mut s = vec![Section::Graphics, Section::Game, Section::Pc];
    if l.install.as_ref().is_some_and(Install::is_source) {
        s.push(Section::Source);
    }
    s.extend([Section::Advanced, Section::Help]);
    s
}

pub fn render(l: &mut Launcher, window: &mut Window, cx: &mut Context<Launcher>) -> Div {
    let list = sections(l);
    let at = list.iter().position(|s| *s == l.section).unwrap_or(0);
    let rows: Vec<(String, String)> = list.iter().map(|s| (s.label().to_string(), String::new())).collect();
    let list2 = list.clone();
    let back = clickable("back", cx, act(|l, _| l.go(View::Home)))
        .h(px(40.))
        .px(px(S4))
        .mb(px(S2))
        .rounded(px(theme::R_MD))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(S3))
        .text_color(theme::muted())
        .hover(|s| s.text_color(theme::text()))
        .child(icon(theme::ICON_BACK, 12., theme::muted()))
        .child("Back");
    let nav = div()
        .w(px(236.))
        .flex_none()
        .flex()
        .flex_col()
        .p(px(S2))
        .rounded(px(R_LG))
        .bg(theme::surface())
        .shadow(theme::elevation())
        .child(hover_fill(l, "back".into(), theme::surface(), theme::hover(), back, cx))
        .child(choice_rows(l, "nav", &rows, at, 42., cx, move |l, i| l.open_section(list2[i])))
        .child(div().flex_1())
        .child(div().px(px(S4)).py(px(S3)).text_size(px(theme::T_SMALL)).text_color(theme::faint()).child(format!("El1xr {}", l.version)));

    let body = match l.section {
        Section::Graphics => graphics(l, cx),
        Section::Game => game(l, cx),
        Section::Pc => pc::render(l, cx),
        Section::Source => pc::source(l, cx),
        Section::Advanced => advanced::render(l, window, cx),
        Section::Help => help::render(l, cx),
    };
    let seq = l.motion.section_seq;
    let content = div()
        .id("section")
        .flex_1()
        .min_w_0()
        .rounded(px(R_LG))
        .bg(theme::surface())
        .shadow(theme::elevation())
        .overflow_y_scroll()
        .child(
            div()
                .flex()
                .flex_col()
                .px(px(40.))
                .py(px(S6))
                .child(div().text_size(px(theme::T_H2)).font_weight(FontWeight::SEMIBOLD).pb(px(S2)).child(l.section.label()))
                .child(body)
                .with_animation(SharedString::from(format!("sec-{seq}")), anim(MEDIUM), |el, t| el.opacity(t).mt(px(10. * (1. - t)))),
        );
    div().size_full().flex().flex_row().gap(px(S5)).px(px(S6)).pb(px(S6)).pt(px(S2)).child(nav).child(content)
}

fn set(l: &mut Launcher, f: impl FnOnce(&mut Config)) {
    f(&mut l.cfg);
    l.save();
}

fn graphics(l: &mut Launcher, cx: &mut Context<Launcher>) -> AnyElement {
    let card = l.card().cloned();
    let dlss = card.as_ref().is_some_and(|c| c.dlss());
    let hw = card.as_ref().is_some_and(|c| c.hardware_rt());
    let fg_max = card.as_ref().map_or(0, |c| c.frame_gen_max());

    let mut rts = vec![RayTracing::Off, RayTracing::Software];
    if hw {
        rts.push(RayTracing::Hardware);
    }
    let rt_at = rts.iter().position(|r| *r == l.cfg.ray_tracing).unwrap_or(0);
    let rt_labels: Vec<String> = rts.iter().map(|r| r.label().to_string()).collect();
    let rt_help = match l.cfg.ray_tracing {
        RayTracing::Off => "Fast stand-in light",
        RayTracing::Software => "The console's ray tracing, in software",
        RayTracing::Hardware => "Your card's ray tracing. Experimental",
    };
    let rts2 = rts.clone();
    let mut rows = vec![setting("Ray tracing", rt_help, choice(l, "g-rt", &rt_labels, rt_at, 96., cx, move |l, i| set(l, |c| c.ray_tracing = rts2[i])))];

    let mut ups = vec![Upscaler::Game, Upscaler::Stretch];
    if dlss {
        ups.push(Upscaler::Dlss);
    }
    let up_at = ups.iter().position(|u| *u == l.cfg.upscaler).unwrap_or(0);
    let up_labels: Vec<String> = ups.iter().map(|u| u.label().to_string()).collect();
    let ups2 = ups.clone();
    rows.push(setting(
        "Upscaler",
        if dlss { "" } else { "DLSS needs an NVIDIA RTX card" },
        choice(l, "g-up", &up_labels, up_at, 80., cx, move |l, i| set(l, |c| c.upscaler = ups2[i])),
    ));
    if l.cfg.upscaler != Upscaler::Game {
        let modes: Vec<RenderQuality> =
            RenderQuality::ALL.iter().copied().filter(|q| *q != RenderQuality::Dlaa || l.cfg.upscaler == Upscaler::Dlss).collect();
        let at = modes.iter().position(|q| *q == l.cfg.render_quality).unwrap_or(0);
        let labels: Vec<String> = modes.iter().map(|q| q.label().to_string()).collect();
        rows.push(setting("Render size", "Lower is faster and softer", choice(l, "g-rq", &labels, at, 92., cx, move |l, i| {
            set(l, |c| c.render_quality = modes[i])
        })));
    }
    if l.cfg.upscaler == Upscaler::Dlss && dlss {
        let models: Vec<&'static str> = match settings::info("VICTORY_DLSS_PRESET").map(|i| i.kind) {
            Some(Kind::Choice(c)) => c.to_vec(),
            _ => vec!["default"],
        };
        let at = models.iter().position(|m| *m == l.cfg.dlss_model).unwrap_or(0);
        let labels: Vec<String> = models.iter().map(|m| if *m == "default" { "Auto".into() } else { m.to_uppercase() }).collect();
        rows.push(setting("DLSS model", "K is the newest", choice(l, "g-model", &labels, at, 52., cx, move |l, i| {
            set(l, |c| c.dlss_model = models[i].to_string())
        })));
        let sharpen = l.cfg.sharpen;
        rows.push(setting(
            "Sharpening",
            "",
            stepper(
                l,
                "sharpen",
                format_amount(sharpen),
                sharpen > 0.,
                cx,
                act(|l, _| set(l, |c| c.sharpen = (c.sharpen - SHARPEN_STEP).max(0.))),
                act(|l, _| set(l, |c| c.sharpen = (c.sharpen + SHARPEN_STEP).min(1.))),
            ),
        ));
    }
    let fg = if fg_max == 0 {
        setting("Frame generation", "Needs an RTX 40 or 50 card", div().text_color(theme::faint()).child("Not available"))
    } else {
        let mut labels = vec!["Off".to_string()];
        labels.extend((2..=fg_max).map(|n| format!("{n}x")));
        let at = if l.cfg.frame_gen < 2 { 0 } else { (l.cfg.frame_gen - 1) as usize };
        let help = if l.runner().streamline_dir.is_none() && l.cfg.frame_gen >= 2 { "Needs NVIDIA Streamline beside El1xr" } else { "" };
        setting("Frame generation", help, choice(l, "g-fg", &labels, at.min(labels.len() - 1), 56., cx, |l, i| {
            set(l, |c| c.frame_gen = if i == 0 { 0 } else { i as u8 + 1 })
        }))
    };
    rows.push(fg);
    div()
        .flex()
        .flex_col()
        .child(group(rows))
        .child(div().pt(px(S5)).flex().child(link("reset-all", "Reset all settings", cx, act(|l, _| {
            l.cfg.reset_choices();
            l.save();
        }))))
        .into_any_element()
}

fn game(l: &mut Launcher, cx: &mut Context<Launcher>) -> AnyElement {
    let modes = [WindowMode::Game, WindowMode::Borderless, WindowMode::Windowed];
    let at = modes.iter().position(|m| *m == l.cfg.window_mode).unwrap_or(0);
    let labels: Vec<String> = ["As in game", "Borderless", "Windowed"].iter().map(|s| s.to_string()).collect();
    group(vec![
        setting("Window", "", choice(l, "w-mode", &labels, at, 104., cx, move |l, i| set(l, |c| c.window_mode = modes[i]))),
        setting("Skip the intro movie", "", switch(l, "w-intro", l.cfg.skip_intro, cx, |l, on| set(l, |c| c.skip_intro = on))),
        setting("Low memory", "For 32 GB PCs and 12 GB cards", switch(l, "w-low", l.cfg.low_memory, cx, |l, on| set(l, |c| c.low_memory = on))),
    ])
    .into_any_element()
}
