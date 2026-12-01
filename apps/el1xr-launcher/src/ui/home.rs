//! Home: one decision. Play, a status line, how it should look, ray tracing.

use el1xr_launcher::config::{Preset, RayTracing};
use el1xr_launcher::process;
use el1xr_launcher::system::Level;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnimationExt, AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, Styled, div, px, rgba,
};

use super::motion::{FAST, anim};
use super::widgets::{act, choice_rows, clickable, hover_fill, link, switch};
use super::{Launcher, RunKind, Section, View, theme};
use theme::{R_LG, S1, S2, S3, S4, S5, S6, S7};

pub fn render(l: &mut Launcher, cx: &mut Context<Launcher>) -> Div {
    div()
        .size_full()
        .flex()
        .flex_row()
        .gap(px(S5))
        .px(px(S6))
        .pb(px(S6))
        .pt(px(S2))
        .child(hero(l, cx))
        .child(side(l, cx))
}

fn hero(l: &mut Launcher, cx: &mut Context<Launcher>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .relative()
        .overflow_hidden()
        .rounded(px(R_LG))
        .bg(theme::surface())
        .shadow(theme::elevation())
        .child(sunset())
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .justify_end()
                .p(px(S7))
                .child(div().text_size(px(theme::T_SMALL)).text_color(theme::muted()).child("Xbox Series build 1.0.2.1"))
                .child(
                    div()
                        .pt(px(S1))
                        .text_size(px(theme::T_H1))
                        .font_weight(FontWeight::BOLD)
                        .line_height(px(52.))
                        .child("Grand Theft Auto VI"),
                )
                .child(div().pt(px(S2)).text_size(px(theme::T_LEAD)).text_color(theme::muted()).child("Played on this PC with El1xr"))
                .child(div().pt(px(S6)).flex().flex_row().items_center().gap(px(S5)).child(play_button(l, cx)).child(status(l, cx))),
        )
}

/// The mark's sun, large and quiet, setting on a horizon in the hero's upper right.
fn sunset() -> Div {
    let size = 300.;
    let mut sun = div().absolute().inset_0().rounded_full().bg(rgba(0xff8a4c30));
    // Bands cut through the lower half, thicker toward the horizon, then the horizon itself.
    for (y, h) in [(0.58, 0.016), (0.665, 0.026), (0.74, 0.036)] {
        sun = sun.child(div().absolute().left_0().right_0().top(px(size * y)).h(px(size * h)).bg(theme::surface()));
    }
    sun = sun.child(div().absolute().left_0().right_0().top(px(size * 0.81)).bottom_0().bg(theme::surface()));
    let horizon = div().absolute().left(px(-40.)).right(px(-40.)).top(px(size * 0.81 + 10.)).h(px(2.)).rounded(px(1.)).bg(rgba(0xf4f1fa2e));
    div().absolute().top(px(32.)).right(px(80.)).size(px(size)).child(sun).child(horizon)
}

/// Preparing shaders, building, starting or running, from the run's kind and the script's last lines.
fn phase(l: &Launcher) -> Option<String> {
    let run = l.running.as_ref()?;
    if l.run_kind == RunKind::Prepare {
        return Some(process::prepare_progress(&l.tail));
    }
    let last = l.tail.join("\n");
    Some(if last.contains("Compiling") || last.contains("Building VIctory") {
        "Building El1xr".into()
    } else if last.contains("Precompiling") || last.contains("Warming") {
        process::prepare_progress(&l.tail)
    } else if run.started.elapsed().as_secs() < 20 {
        "Starting".into()
    } else {
        "Running".into()
    })
}

fn play_button(l: &mut Launcher, cx: &mut Context<Launcher>) -> AnyElement {
    let base = div().w(px(220.)).h(px(58.)).rounded(px(theme::R_MD)).flex().items_center().justify_center().relative().overflow_hidden();
    let label = |text: &'static str, color: gpui::Rgba| div().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).text_color(color).child(text);
    if let Some(p) = phase(l) {
        let working = p != "Running";
        let el = clickable("stop", cx, act(|l, _| l.stop()))
            .w(px(220.))
            .h(px(58.))
            .rounded(px(theme::R_MD))
            .flex()
            .items_center()
            .justify_center()
            .relative()
            .overflow_hidden()
            .shadow(theme::lift())
            .child(label("Stop", theme::text()))
            .when(working, |d| d.child(shimmer()));
        return hover_fill(l, "stop".into(), theme::chosen(), theme::hover(), el, cx);
    }
    if !l.others.is_empty() {
        // A game this app did not start (play.cmd, or one left over): Play would start a second one.
        let el = clickable("stop-others", cx, act(|l, _| l.stop_others()))
            .w(px(220.))
            .h(px(58.))
            .rounded(px(theme::R_MD))
            .flex()
            .items_center()
            .justify_center()
            .shadow(theme::lift())
            .child(label("Stop", theme::text()));
        return hover_fill(l, "stop-others".into(), theme::chosen(), theme::hover(), el, cx);
    }
    if l.missing().is_some() {
        return base.bg(theme::raised()).child(label("Play", theme::faint())).into_any_element();
    }
    let pressed = l.motion.pressed;
    let el = clickable("play", cx, act(|l, _| {
        l.motion.pressed = false;
        l.play();
    }))
    .w(px(220.))
    .h(px(58.))
    .rounded(px(theme::R_MD))
    .flex()
    .items_center()
    .justify_center()
    .shadow(theme::lift())
    .when(pressed, |d| d.mt(px(2.)).mb(px(-2.)))
    .on_mouse_down(MouseButton::Left, cx.listener(|l, _, _, cx| {
        l.motion.pressed = true;
        cx.notify();
    }))
    .on_mouse_up_out(MouseButton::Left, cx.listener(|l, _, _, cx| {
        l.motion.pressed = false;
        cx.notify();
    }))
    .child(label("Play", theme::on_accent()));
    let (base_c, over) = if pressed { (theme::accent_press(), theme::accent_press()) } else { (theme::accent(), theme::accent_hover()) };
    hover_fill(l, "play".into(), base_c, over, el, cx)
}

/// A light band crossing the button while the game starts.
fn shimmer() -> impl IntoElement {
    div()
        .absolute()
        .bottom_0()
        .left_0()
        .right_0()
        .h(px(3.))
        .bg(theme::raised())
        .child(div().absolute().top_0().bottom_0().w(px(70.)).rounded(px(2.)).bg(theme::accent()).with_animation(
            "shimmer",
            gpui::Animation::new(std::time::Duration::from_millis(1100)).repeat().with_easing(gpui::ease_in_out),
            |el, t| el.left(px(-70. + t * 290.)),
        ))
}

fn status(l: &mut Launcher, cx: &mut Context<Launcher>) -> Div {
    let (text, color): (String, gpui::Rgba) = if let Some(p) = phase(l) {
        let s = l.running.as_ref().map_or(0, |r| r.started.elapsed().as_secs());
        (format!("{p}  {}:{:02}", s / 60, s % 60), theme::text())
    } else if !l.others.is_empty() {
        ("El1xr is already running".into(), theme::text())
    } else if let Some(m) = l.missing() {
        (m, theme::warn())
    } else if let Some(n) = l.note.clone() {
        (n, theme::warn())
    } else if let Some(e) = l.ended.clone() {
        (e, theme::muted())
    } else {
        ("Ready".into(), theme::muted())
    };
    let key = SharedString::from(format!("status-{}", text.split("  ").next().unwrap_or("")));
    let mut col = div().flex().flex_col().gap(px(S1)).min_w_0().child(
        div().text_size(px(theme::T_LEAD)).text_color(color).child(text).with_animation(key, anim(FAST), |el, t| el.opacity(t)),
    );
    if l.missing().is_some() {
        col = col.child(link("fix", "Fix it", cx, act(|l, _| {
            l.step = 0;
            l.go(View::FirstRun);
        })));
    } else if l.running.is_some() && l.run_kind == RunKind::Prepare {
        col = col.child(div().text_size(px(theme::T_SMALL)).text_color(theme::faint()).child("Once per version, about 10 minutes"));
    } else if let Some(line) = l.tail.last().filter(|_| l.running.is_some()) {
        col = col.child(div().max_w(px(420.)).truncate().font_family(theme::MONO).text_size(px(12.)).text_color(theme::faint()).child(line.clone()));
    }
    col
}

fn side(l: &mut Launcher, cx: &mut Context<Launcher>) -> Div {
    let presets: Vec<(String, String)> = Preset::ALL.iter().map(|p| (p.label().to_string(), p.help().to_string())).collect();
    let chosen = Preset::ALL.iter().position(|p| *p == l.cfg.preset).unwrap_or(1);
    let dlss = l.card().is_some_and(|c| c.dlss());
    let look = card("Look").child(choice_rows(l, "look", &presets, chosen, 60., cx, move |l, i| {
        l.cfg.apply_preset(Preset::ALL[i], dlss);
        l.save();
    }));
    let rt_on = l.cfg.ray_tracing != RayTracing::Off;
    let rt = card("Ray tracing").child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .px(px(S4))
            .pb(px(S3))
            .child(div().flex_1().text_size(px(theme::T_SMALL)).text_color(theme::muted()).child("Better light, fewer frames"))
            .child(switch(l, "rt", rt_on, cx, |l, on| {
                l.cfg.ray_tracing = if on { RayTracing::Software } else { RayTracing::Off };
                l.save();
            })),
    );
    div().w(px(340.)).flex_none().flex().flex_col().gap(px(S4)).child(look).child(rt).child(pc_card(l, cx))
}

fn card(title: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .p(px(S2))
        .rounded(px(R_LG))
        .bg(theme::surface())
        .shadow(theme::elevation())
        .child(div().px(px(S4)).pt(px(S3)).pb(px(S3)).text_size(px(theme::T_SMALL)).font_weight(FontWeight::SEMIBOLD).text_color(theme::faint()).child(title))
}

fn pc_card(l: &mut Launcher, cx: &mut Context<Launcher>) -> AnyElement {
    let alerts = l.pc.as_ref().map(|pc| el1xr_launcher::system::memory_alerts(pc.memory)).unwrap_or_default();
    let (title, line, color) = match &l.pc {
        None => ("Reading this PC".to_string(), String::new(), theme::muted()),
        Some(pc) => {
            let found = l.findings.clone().unwrap_or_default();
            let worst = found.iter().map(|f| f.level).max_by_key(|lv| match lv {
                Level::Ok => 0,
                Level::Warn => 1,
                Level::Bad => 2,
            });
            let card = l.card().map_or("No graphics card".to_string(), |c| c.name.replace("NVIDIA GeForce ", ""));
            let ram = format!("{} GB RAM", pc.memory.ram_mb.div_ceil(1024));
            let (word, color) = match worst {
                Some(Level::Bad) => ("Needs a fix", theme::bad()),
                Some(Level::Warn) => ("Worth a look", theme::warn()),
                _ => ("Good to go", theme::ok()),
            };
            (card, format!("{ram}   {word}"), color)
        }
    };
    let el = clickable("pc-card", cx, act(|l, _| {
        l.section = Section::Pc;
        l.go(View::Settings);
    }))
    .flex()
    .flex_col()
    .gap(px(2.))
    .p(px(S5))
    .rounded(px(R_LG))
    .shadow(theme::elevation())
    .child(div().text_size(px(theme::T_SMALL)).font_weight(FontWeight::SEMIBOLD).text_color(theme::faint()).pb(px(S2)).child("This PC"))
    .child(div().text_color(theme::text()).child(title))
    .child(div().text_size(px(theme::T_SMALL)).text_color(color).child(line))
    .children(alerts.into_iter().map(|a| div().text_size(px(theme::T_SMALL)).text_color(theme::bad()).child(a)));
    hover_fill(l, "pc-card".into(), theme::surface(), theme::raised(), el, cx)
}
