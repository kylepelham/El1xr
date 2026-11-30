//! The few controls the launcher uses: flat buttons, a segmented choice, a
//! row with a label and a one-line help, a stepper and a check.

use gpui::prelude::FluentBuilder;
use gpui::{ClickEvent, Context, Div, ElementId, FontWeight, IntoElement, ParentElement, SharedString, Stateful, Styled, div, px};
use gpui::{InteractiveElement, StatefulInteractiveElement};

use super::Launcher;
use super::theme;

pub type Action = std::rc::Rc<dyn Fn(&mut Launcher, &mut Context<Launcher>)>;

pub fn act(f: impl Fn(&mut Launcher, &mut Context<Launcher>) + 'static) -> Action {
    std::rc::Rc::new(f)
}

fn clickable(id: impl Into<ElementId>, cx: &mut Context<Launcher>, f: Action) -> Stateful<Div> {
    div().id(id.into()).cursor_pointer().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
        f(this, cx);
        cx.notify();
    }))
}

/// A plain bordered button.
pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>, cx: &mut Context<Launcher>, f: Action) -> Stateful<Div> {
    clickable(id, cx, f)
        .px_3()
        .py(px(5.))
        .rounded(px(3.))
        .border_1()
        .border_color(theme::line())
        .text_color(theme::text())
        .hover(|s| s.bg(theme::hover()))
        .child(label.into())
}

/// A button that does nothing, shown greyed.
pub fn button_off(label: impl Into<SharedString>) -> Div {
    div().px_3().py(px(5.)).rounded(px(3.)).border_1().border_color(theme::line()).text_color(theme::faint()).child(label.into())
}

/// The one filled button: Play or Stop.
pub fn primary(id: impl Into<ElementId>, label: impl Into<SharedString>, cx: &mut Context<Launcher>, f: Action) -> Stateful<Div> {
    clickable(id, cx, f)
        .px(px(28.))
        .py(px(10.))
        .rounded(px(3.))
        .bg(theme::accent())
        .text_color(theme::on_accent())
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(16.))
        .hover(|s| s.opacity(0.9))
        .child(label.into())
}

/// A text link: muted until hovered.
pub fn link(id: impl Into<ElementId>, label: impl Into<SharedString>, cx: &mut Context<Launcher>, f: Action) -> Stateful<Div> {
    clickable(id, cx, f).text_color(theme::muted()).hover(|s| s.text_color(theme::text())).child(label.into())
}

/// One choice among a few, side by side; the chosen one has a quiet background and the accent underline.
pub fn segmented(id: &str, options: Vec<(String, bool, Action)>, cx: &mut Context<Launcher>) -> Div {
    let mut row = div().flex().flex_row().border_1().border_color(theme::line()).rounded(px(3.));
    for (i, (label, chosen, f)) in options.into_iter().enumerate() {
        let cell = clickable(SharedString::from(format!("{id}-{i}")), cx, f)
            .px_4()
            .py(px(6.))
            .border_b_2()
            .when(chosen, |d| d.bg(theme::selected()).text_color(theme::text()).border_color(theme::accent()))
            .when(!chosen, |d| d.text_color(theme::muted()).border_color(gpui::transparent_black()).hover(|s| s.bg(theme::hover())))
            .child(label);
        row = row.child(cell);
    }
    row
}

/// A labelled setting: name on the left, control on the right, help in muted text below the control.
pub fn row(label: impl Into<SharedString>, help: impl Into<SharedString>, control: impl IntoElement) -> Div {
    let help: SharedString = help.into();
    div()
        .flex()
        .flex_row()
        .items_start()
        .py(px(10.))
        .child(div().w(px(170.)).flex_none().pt(px(6.)).text_color(theme::text()).child(label.into()))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .flex_1()
                .min_w_0()
                .child(div().flex().flex_row().child(control))
                .when(!help.is_empty(), |d| d.child(div().text_size(px(12.5)).text_color(theme::muted()).child(help))),
        )
}

/// A check: "[x] label".
pub fn check(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool, cx: &mut Context<Launcher>, f: Action) -> Stateful<Div> {
    let mark = div()
        .size(px(14.))
        .rounded(px(2.))
        .border_1()
        .border_color(theme::muted())
        .when(on, |d| d.bg(theme::muted()));
    clickable(id, cx, f)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .text_color(theme::text())
        .child(mark)
        .child(label.into())
}

/// "-  value  +".
pub fn stepper(id: &str, value: impl Into<SharedString>, changed: bool, cx: &mut Context<Launcher>, down: Action, up: Action) -> Div {
    let value = div()
        .min_w(px(64.))
        .px_2()
        .flex()
        .justify_center()
        .text_color(if changed { theme::accent() } else { theme::text() })
        .child(value.into());
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .child(small_button(SharedString::from(format!("{id}-down")), "-", cx, down))
        .child(value)
        .child(small_button(SharedString::from(format!("{id}-up")), "+", cx, up))
}

fn small_button(id: impl Into<ElementId>, label: &'static str, cx: &mut Context<Launcher>, f: Action) -> Stateful<Div> {
    clickable(id, cx, f)
        .w(px(26.))
        .h(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .border_1()
        .border_color(theme::line())
        .text_color(theme::muted())
        .hover(|s| s.bg(theme::hover()).text_color(theme::text()))
        .child(label)
}

/// A section title.
pub fn heading(text: impl Into<SharedString>) -> Div {
    div().pt(px(18.)).pb(px(4.)).text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(theme::muted()).child(text.into())
}
