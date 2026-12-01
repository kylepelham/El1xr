//! First run: find the game, check the PC, done. Shown again only when something breaks.

use el1xr_launcher::system::Level;
use gpui::prelude::FluentBuilder;
use gpui::{AnimationExt, Context, Div, FontWeight, IntoElement, ParentElement, SharedString, Styled, div, px};

use super::motion::{MEDIUM, anim};
use super::titlebar::mark;
use super::widgets::{act, button, choice_rows, group, primary};
use super::{Launcher, View, pc, theme};
use theme::{R_LG, S3, S4, S5, S6, S7};

const STEPS: [&str; 3] = ["Game folder", "This PC", "Ready"];

fn step_to(l: &mut Launcher, step: usize) {
    l.motion.start_slide("steps".into(), l.step, step);
    l.step = step;
    l.motion.section_seq += 1;
}

pub fn render(l: &mut Launcher, cx: &mut Context<Launcher>) -> Div {
    let rows: Vec<(String, String)> = STEPS.iter().map(|s| (s.to_string(), String::new())).collect();
    let side = div()
        .w(px(300.))
        .flex_none()
        .flex()
        .flex_col()
        .p(px(S5))
        .rounded(px(R_LG))
        .bg(theme::surface())
        .shadow(theme::elevation())
        .child(mark(44.))
        .child(div().pt(px(S5)).text_size(px(theme::T_H2)).font_weight(FontWeight::SEMIBOLD).child("Set up El1xr"))
        .child(div().pt(px(theme::S1)).pb(px(S5)).text_color(theme::muted()).child("Three short steps"))
        .child(choice_rows(l, "steps", &rows, l.step, 44., cx, |_, _| {}));

    let (title, body, next): (&str, gpui::AnyElement, gpui::AnyElement) = match l.step {
        0 => {
            let ok = l.missing().is_none();
            (
                "Where is the game?",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S4))
                    .child(div().text_color(theme::muted()).child("The folder that holds game_scarlett_master.exe."))
                    .child(group(pc::folder_rows(l, cx)))
                    .into_any_element(),
                primary(l, "next-0", "Next", ok, cx, act(|l, _| step_to(l, 1))),
            )
        }
        1 => {
            let bad = pc::findings(l).is_some_and(|f| f.iter().any(|x| x.level == Level::Bad));
            (
                "Checking this PC",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S4))
                    .child(div().text_color(theme::muted()).child(if bad { "Fix the red lines first, or the game may crash." } else { "Looks fine." }))
                    .child(pc::checks(l, cx))
                    .into_any_element(),
                primary(l, "next-1", if bad { "Continue anyway" } else { "Next" }, true, cx, act(|l, _| step_to(l, 2))),
            )
        }
        _ => (
            "Ready to play",
            div()
                .text_color(theme::muted())
                .child("Settings has more options, but nobody needs them to play.")
                .into_any_element(),
            primary(l, "done", "Start", true, cx, act(|l, _| {
                l.cfg.setup_done = true;
                l.save();
                l.go(View::Home);
            })),
        ),
    };
    let back = (l.step > 0).then(|| {
        let s = l.step;
        button(l, "back-step", "Back", cx, act(move |l, _| step_to(l, s - 1)))
    });
    let seq = l.motion.section_seq;
    let main = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .rounded(px(R_LG))
        .bg(theme::surface())
        .shadow(theme::elevation())
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .px(px(S7))
                .pt(px(S7))
                .child(div().text_size(px(30.)).font_weight(FontWeight::SEMIBOLD).pb(px(S4)).child(title))
                .child(body)
                .with_animation(SharedString::from(format!("step-{seq}")), anim(MEDIUM), |el, t| el.opacity(t).ml(px(16. * (1. - t)))),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(S3))
                .px(px(S7))
                .pb(px(S6))
                .pt(px(S4))
                .when_some(back, |d, b| d.child(b))
                .child(next),
        );
    div().size_full().flex().flex_row().gap(px(S5)).px(px(S6)).pb(px(S6)).pt(px(theme::S2)).child(side).child(main)
}
