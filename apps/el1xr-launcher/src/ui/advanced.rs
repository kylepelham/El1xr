//! Advanced: every switch of the settings registry by group, its plain name,
//! one line, and a control for its kind. Changed values go to `-Override`.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use victory_core::settings::{Info, Kind};

use el1xr_launcher::switches;
use el1xr_launcher::textedit::TextEdit;

use super::widgets::{act, clickable, group, link, stepper, switch};
use super::{Edit, Launcher, theme};
use theme::{R_SM, S2, S3, S4};

pub fn render(l: &mut Launcher, window: &mut Window, cx: &mut Context<Launcher>) -> AnyElement {
    let source = l.install.as_ref().is_some_and(|i| i.is_source());
    let expert = l.cfg.show_expert && source;
    let mut tabs = div().flex().flex_row().flex_wrap().gap(px(S2));
    for g in switches::groups() {
        if switches::in_group(g, expert).is_empty() {
            continue;
        }
        let on = l.group == g;
        tabs = tabs.child(
            clickable(SharedString::from(format!("grp-{g}")), cx, act(move |l, _| {
                l.group = g;
                l.edit = None;
            }))
            .px(px(S3))
            .py(px(6.))
            .rounded(px(R_SM))
            .when(on, |d| d.bg(theme::chosen()).text_color(theme::text()).font_weight(FontWeight::SEMIBOLD))
            .when(!on, |d| d.text_color(theme::muted()).hover(|s| s.bg(theme::hover()).text_color(theme::text())))
            .child(g),
        );
    }
    let mut top = div().flex().flex_row().items_center().gap(px(S4)).pb(px(S4));
    top = top.child(div().flex_1().text_size(px(theme::T_SMALL)).text_color(theme::muted()).child("Changed values win over everything else"));
    if source {
        top = top.child(div().text_size(px(theme::T_SMALL)).text_color(theme::muted()).child("Expert")).child(switch(
            l,
            "expert",
            l.cfg.show_expert,
            cx,
            |l, on| {
                l.cfg.show_expert = on;
                l.save();
            },
        ));
    }
    top = top.child(link("reset-adv", "Reset all", cx, act(|l, _| {
        l.cfg.overrides.clear();
        l.edit = None;
        l.save();
    })));
    let rows: Vec<AnyElement> = switches::in_group(l.group, expert).into_iter().map(|info| row(l, info, window, cx)).collect();
    div().flex().flex_col().child(top).child(tabs).child(div().h(px(S4))).child(group(rows)).into_any_element()
}

/// The value the game gets: the player's, else the launcher's, else the code's.
fn value(l: &Launcher, info: &Info) -> (String, bool) {
    if let Some(v) = l.cfg.overrides.get(info.name) {
        return (v.clone(), true);
    }
    (l.baseline.get(info.name).cloned().unwrap_or_else(|| info.default.to_string()), false)
}

fn put(l: &mut Launcher, name: &'static str, v: String) {
    l.cfg.overrides.insert(name.to_string(), v);
    l.save();
}

fn row(l: &mut Launcher, info: &'static Info, window: &mut Window, cx: &mut Context<Launcher>) -> AnyElement {
    let (current, changed) = value(l, info);
    let name = info.name;
    let control: AnyElement = match info.kind {
        Kind::Bool => switch(l, &format!("b-{name}"), current == "1", cx, move |l, on| put(l, name, if on { "1" } else { "0" }.into()))
            .into_any_element(),
        Kind::Text => text_field(l, name, &current, changed, window, cx).into_any_element(),
        kind => {
            let (a, b) = (current.clone(), current.clone());
            let shown = if current.is_empty() { "unset".to_string() } else { current.clone() };
            stepper(
                l,
                &format!("s-{name}"),
                shown,
                changed,
                cx,
                act(move |l, _| {
                    if let Some(v) = switches::step(kind, &a, -1) {
                        put(l, name, v);
                    }
                }),
                act(move |l, _| {
                    if let Some(v) = switches::step(kind, &b, 1) {
                        put(l, name, v);
                    }
                }),
            )
            .into_any_element()
        }
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(S4))
        .py(px(S3))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(div().child(info.label))
                .child(div().text_size(px(theme::T_SMALL)).text_color(theme::muted()).truncate().child(switches::line(info))),
        )
        .child(control)
        .child(div().w(px(44.)).flex().justify_end().when(changed, |d| {
            d.child(link(SharedString::from(format!("reset-{name}")), "Reset", cx, act(move |l, _| {
                l.cfg.overrides.remove(name);
                l.save();
            })))
        }))
        .into_any_element()
}

/// A one-line text value: click to edit; arrows, Home/End, Shift to select, Ctrl+A/C/X/V; Enter keeps, Escape drops.
fn text_field(l: &mut Launcher, name: &'static str, current: &str, changed: bool, window: &mut Window, cx: &mut Context<Launcher>) -> Div {
    let editing = l.edit.as_ref().filter(|e| e.name == name).map(|e| e.text.clone());
    let focus = l.focus.clone();
    let start = current.to_string();
    let mut field = div()
        .id(SharedString::from(format!("t-{name}")))
        .w(px(240.))
        .h(px(30.))
        .px(px(S2))
        .flex()
        .flex_row()
        .items_center()
        .overflow_hidden()
        .rounded(px(R_SM))
        .bg(if editing.is_some() { theme::bg() } else { theme::hover() })
        .font_family(theme::MONO)
        .text_size(px(12.5))
        .cursor_text()
        .on_click(cx.listener(move |this, _, window, cx| {
            if this.edit.as_ref().is_none_or(|e| e.name != name) {
                this.edit = Some(Edit { name, text: TextEdit::new(&start) });
            }
            focus.focus(window);
            cx.notify();
        }));
    field = match editing {
        Some(t) => {
            let r = t.selection();
            let caret = || div().w(px(1.5)).h(px(16.)).bg(theme::accent());
            let (a, b, c) = (t.text[..r.start].to_string(), t.text[r.clone()].to_string(), t.text[r.end..].to_string());
            let at_start = t.cursor == r.start;
            field
                .border_1()
                .border_color(theme::accent())
                .child(div().whitespace_nowrap().text_color(theme::text()).child(a))
                .when(at_start, |d| d.child(caret()))
                .when(!b.is_empty(), |d| d.child(div().whitespace_nowrap().bg(theme::accent_soft()).text_color(theme::text()).child(b)))
                .when(!at_start, |d| d.child(caret()))
                .child(div().whitespace_nowrap().text_color(theme::text()).child(c))
                .track_focus(&l.focus)
                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                    on_key(this, ev, cx);
                    cx.notify();
                }))
        }
        None => field
            .text_color(if changed { theme::accent() } else { theme::text() })
            .child(div().whitespace_nowrap().child(if current.is_empty() { "unset".to_string() } else { current.to_string() })),
    };
    if l.edit.as_ref().is_some_and(|e| e.name == name) && !l.focus.is_focused(window) {
        l.focus.focus(window);
    }
    div().child(field)
}

fn on_key(l: &mut Launcher, ev: &KeyDownEvent, cx: &mut Context<Launcher>) {
    let Some(edit) = l.edit.as_mut() else { return };
    let ks = &ev.keystroke;
    let (ctrl, shift) = (ks.modifiers.control, ks.modifiers.shift);
    let t = &mut edit.text;
    match ks.key.as_str() {
        "enter" => {
            let (name, text) = (edit.name, t.text.trim().to_string());
            l.edit = None;
            put(l, name, text);
        }
        "escape" => l.edit = None,
        "backspace" => t.backspace(),
        "delete" => t.delete(),
        "left" => t.left(shift),
        "right" => t.right(shift),
        "home" => t.home(shift),
        "end" => t.end(shift),
        "a" if ctrl => t.select_all(),
        "c" if ctrl => cx.write_to_clipboard(gpui::ClipboardItem::new_string(t.selected().to_string())),
        "x" if ctrl => cx.write_to_clipboard(gpui::ClipboardItem::new_string(t.cut())),
        "v" if ctrl => {
            if let Some(s) = cx.read_from_clipboard().and_then(|c| c.text()) {
                t.insert(s.lines().next().unwrap_or(""));
            }
        }
        _ => {
            if !ctrl && let Some(ch) = &ks.key_char {
                t.insert(ch);
            }
        }
    }
}
