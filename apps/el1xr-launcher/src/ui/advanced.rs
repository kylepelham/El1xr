//! Advanced: every switch of the settings registry by group, its plain name,
//! one line, and a control that fits its kind. Changed values go to `-Override`.

use gpui::prelude::FluentBuilder;
use gpui::{
    Context, Div, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use victory_core::settings::{Info, Kind};

use el1xr_launcher::switches;

use super::widgets::{act, check, link, stepper};
use super::{Edit, Launcher, theme};

pub fn render(l: &mut Launcher, window: &mut Window, cx: &mut Context<Launcher>) -> impl IntoElement {
    let expert = l.cfg.show_expert && l.install.as_ref().is_some_and(|i| i.is_source());
    let mut groups = div().id("groups").flex().flex_col().w(px(180.)).flex_none().py(px(12.)).overflow_y_scroll();
    for group in switches::groups() {
        let count = switches::in_group(group, expert).len();
        if count == 0 {
            continue;
        }
        let on = l.group == group;
        groups = groups.child(
            div()
                .id(SharedString::from(format!("group-{group}")))
                .px(px(28.))
                .py(px(6.))
                .cursor_pointer()
                .when(on, |d| d.bg(theme::selected()).text_color(theme::text()))
                .when(!on, |d| d.text_color(theme::muted()).hover(|s| s.bg(theme::hover())))
                .child(group)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.group = group;
                    this.edit = None;
                    cx.notify();
                })),
        );
    }

    let mut header = div().flex().flex_row().items_center().gap(px(20.)).pb(px(8.));
    header = header.child(
        div().flex_1().text_size(px(12.5)).text_color(theme::muted()).child("Changed values win over the preset and the game's menu."),
    );
    if l.install.as_ref().is_some_and(|i| i.is_source()) {
        header = header.child(check("expert", "Expert switches", l.cfg.show_expert, cx, act(|l, _| {
            l.cfg.show_expert = !l.cfg.show_expert;
            l.save();
        })));
    }
    header = header.child(link("reset-adv", "Reset all", cx, act(|l, _| {
        l.cfg.overrides.clear();
        l.edit = None;
        l.save();
    })));

    let mut list = div().id("switches").flex_1().min_w_0().overflow_y_scroll().px(px(20.)).py(px(12.)).child(header);
    for info in switches::in_group(l.group, expert) {
        list = list.child(switch_row(l, info, window, cx));
    }
    div().size_full().flex().flex_row().child(groups.border_r_1().border_color(theme::line())).child(list)
}

/// The value the game gets: the player's, else the launcher's, else the code's.
fn value(l: &Launcher, info: &Info) -> (String, bool) {
    if let Some(v) = l.cfg.overrides.get(info.name) {
        return (v.clone(), true);
    }
    (l.baseline.get(info.name).cloned().unwrap_or_else(|| info.default.to_string()), false)
}

fn switch_row(l: &mut Launcher, info: &'static Info, window: &mut Window, cx: &mut Context<Launcher>) -> Div {
    let (current, changed) = value(l, info);
    let name = info.name;
    let label = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap(px(2.))
        .child(div().text_color(theme::text()).child(info.label))
        .child(div().text_size(px(12.5)).text_color(theme::muted()).truncate().child(switches::line(info)));
    let control = control(l, info, &current, changed, window, cx);
    let mut right = div().flex().flex_row().items_center().gap(px(12.)).w(px(300.)).flex_none().justify_end().child(control);
    right = right.child(div().w(px(40.)).when(changed, |d| {
        d.child(link(SharedString::from(format!("reset-{name}")), "Reset", cx, act(move |l, _| {
            l.cfg.overrides.remove(name);
            l.save();
        })))
    }));
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(16.))
        .py(px(8.))
        .border_b_1()
        .border_color(theme::panel())
        .child(label)
        .child(right)
}

fn put(l: &mut Launcher, name: &'static str, v: String) {
    l.cfg.overrides.insert(name.to_string(), v);
    l.save();
}

fn control(l: &mut Launcher, info: &'static Info, current: &str, changed: bool, window: &mut Window, cx: &mut Context<Launcher>) -> Div {
    let name = info.name;
    let kind = info.kind;
    match kind {
        Kind::Bool => {
            let on = current == "1";
            div().child(check(SharedString::from(format!("b-{name}")), if on { "On" } else { "Off" }, on, cx, act(move |l, _| {
                put(l, name, if on { "0".into() } else { "1".into() });
            })))
        }
        Kind::Text => text_field(l, name, current, changed, window, cx),
        _ => {
            let from = current.to_string();
            let from2 = from.clone();
            let shown = if current.is_empty() { "unset".to_string() } else { current.to_string() };
            stepper(
                &format!("s-{name}"),
                shown,
                changed,
                cx,
                act(move |l, _| {
                    if let Some(v) = switches::step(kind, &from, -1) {
                        put(l, name, v);
                    }
                }),
                act(move |l, _| {
                    if let Some(v) = switches::step(kind, &from2, 1) {
                        put(l, name, v);
                    }
                }),
            )
        }
    }
}

/// A one-line text value: click to type, Enter keeps it, Escape drops it.
fn text_field(l: &mut Launcher, name: &'static str, current: &str, changed: bool, window: &mut Window, cx: &mut Context<Launcher>) -> Div {
    let editing = l.edit.as_ref().is_some_and(|e| e.name == name);
    let shown = if editing {
        format!("{}|", l.edit.as_ref().map_or("", |e| e.text.as_str()))
    } else if current.is_empty() {
        "unset".to_string()
    } else {
        current.to_string()
    };
    let focus: FocusHandle = l.focus.clone();
    let start = current.to_string();
    let mut field = div()
        .id(SharedString::from(format!("t-{name}")))
        .w(px(220.))
        .px_2()
        .py(px(4.))
        .rounded(px(3.))
        .border_1()
        .border_color(if editing { theme::accent() } else { theme::line() })
        .font_family(theme::MONO)
        .text_size(px(12.5))
        .text_color(if changed || editing { theme::accent() } else { theme::text() })
        .truncate()
        .cursor_text()
        .child(shown)
        .on_click(cx.listener(move |this, _, window, cx| {
            this.edit = Some(Edit { name, text: start.clone() });
            focus.focus(window);
            cx.notify();
        }));
    if editing {
        field = field.track_focus(&l.focus).on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
            on_key(this, ev, cx);
            cx.notify();
        }));
        if !l.focus.is_focused(window) {
            l.focus.focus(window);
        }
    }
    div().child(field)
}

fn on_key(l: &mut Launcher, ev: &KeyDownEvent, cx: &mut Context<Launcher>) {
    let Some(edit) = l.edit.as_mut() else { return };
    let ks = &ev.keystroke;
    match ks.key.as_str() {
        "enter" => {
            let (name, text) = (edit.name, edit.text.trim().to_string());
            l.edit = None;
            put(l, name, text);
        }
        "escape" => l.edit = None,
        "backspace" => {
            edit.text.pop();
        }
        "v" if ks.modifiers.control => {
            if let Some(t) = cx.read_from_clipboard().and_then(|c| c.text()) {
                edit.text.push_str(t.lines().next().unwrap_or(""));
            }
        }
        _ => {
            if !ks.modifiers.control
                && let Some(ch) = &ks.key_char
            {
                edit.text.push_str(ch);
            }
        }
    }
}
