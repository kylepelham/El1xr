//! The launcher's controls: buttons whose colour eases on hover, choices whose
//! chosen fill slides between options, grouped setting rows, a text field.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnimationExt, AnyElement, ClickEvent, Context, Div, ElementId, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Rgba, SharedString, Stateful, StatefulInteractiveElement, Styled, div, px,
};

use super::motion::{MEDIUM, anim};
use super::theme::{self, R_MD, R_SM, S1, S2, S4, S5, T_BODY, T_SMALL};
use super::Launcher;

pub type Action = std::rc::Rc<dyn Fn(&mut Launcher, &mut Context<Launcher>)>;

pub fn act(f: impl Fn(&mut Launcher, &mut Context<Launcher>) + 'static) -> Action {
    std::rc::Rc::new(f)
}

pub fn clickable(id: impl Into<ElementId>, cx: &mut Context<Launcher>, f: Action) -> Stateful<Div> {
    div().id(id.into()).cursor_pointer().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
        f(this, cx);
        cx.notify();
    }))
}

/// `el`'s background eases from `base` to `over` while hovered, and back.
pub fn hover_fill(
    l: &Launcher,
    id: SharedString,
    base: Rgba,
    over: Rgba,
    el: Stateful<Div>,
    cx: &mut Context<Launcher>,
) -> AnyElement {
    let amount = l.motion.hover_amount(&id);
    el.bg(theme::mix(base, over, amount))
        .on_hover(cx.listener(move |this, h: &bool, _, cx| {
            if this.motion.set_hover(id.clone(), *h) {
                cx.notify();
            }
        }))
        .into_any_element()
}

pub fn icon(glyph: &'static str, size: f32, color: Rgba) -> Div {
    div().font_family(theme::ICONS).text_size(px(size)).text_color(color).child(glyph)
}

/// A quiet filled button.
pub fn button(l: &Launcher, id: &str, label: impl Into<SharedString>, cx: &mut Context<Launcher>, f: Action) -> AnyElement {
    let el = clickable(SharedString::from(id.to_string()), cx, f)
        .px(px(S4))
        .py(px(7.))
        .rounded(px(R_SM))
        .text_color(theme::text())
        .text_size(px(T_BODY))
        .child(label.into());
    hover_fill(l, SharedString::from(id.to_string()), theme::hover(), theme::chosen(), el, cx)
}

/// A text action: muted until hovered.
pub fn link(id: impl Into<ElementId>, label: impl Into<SharedString>, cx: &mut Context<Launcher>, f: Action) -> Stateful<Div> {
    clickable(id, cx, f).text_color(theme::muted()).hover(|s| s.text_color(theme::text())).child(label.into())
}

/// One choice among a few, side by side in equal cells: the chosen fill slides to the new choice.
pub fn choice(l: &Launcher, key: &str, labels: &[String], selected: usize, cell: f32, cx: &mut Context<Launcher>, pick: impl Fn(&mut Launcher, usize) + 'static) -> Div {
    let key = SharedString::from(key.to_string());
    let slide = l.motion.slide(&key, selected);
    let pick = std::rc::Rc::new(pick);
    let pad = 3.;
    let highlight = div()
        .absolute()
        .top(px(pad))
        .bottom(px(pad))
        .w(px(cell))
        .rounded(px(R_SM))
        .bg(theme::chosen())
        .shadow(theme::lift())
        .with_animation(SharedString::from(format!("{key}-s{}", slide.seq)), anim(MEDIUM), move |el, t| {
            let x = slide.from as f32 + (slide.to as f32 - slide.from as f32) * t;
            el.left(px(pad + x * cell))
        });
    let mut row = div().relative().flex().flex_row().p(px(pad)).rounded(px(R_MD)).bg(theme::raised()).child(highlight);
    for (i, label) in labels.iter().enumerate() {
        let (pick, key2) = (pick.clone(), key.clone());
        let on = i == selected;
        row = row.child(
            clickable(SharedString::from(format!("{key}-{i}")), cx, act(move |l, _| {
                if i != selected {
                    l.motion.start_slide(key2.clone(), selected, i);
                    pick(l, i);
                }
            }))
            .w(px(cell))
            .py(px(7.))
            .flex()
            .justify_center()
            .text_size(px(T_BODY))
            .when(on, |d| d.text_color(theme::text()).font_weight(FontWeight::SEMIBOLD))
            .when(!on, |d| d.text_color(theme::muted()).hover(|s| s.text_color(theme::text())))
            .child(label.clone()),
        );
    }
    row
}

/// Options stacked as rows of height `row_h`: title and a short line, the chosen fill sliding between them.
pub fn choice_rows(
    l: &Launcher,
    key: &str,
    rows: &[(String, String)],
    selected: usize,
    row_h: f32,
    cx: &mut Context<Launcher>,
    pick: impl Fn(&mut Launcher, usize) + 'static,
) -> Div {
    let key = SharedString::from(key.to_string());
    let slide = l.motion.slide(&key, selected);
    let pick = std::rc::Rc::new(pick);
    let highlight = div()
        .absolute()
        .left_0()
        .right_0()
        .h(px(row_h))
        .rounded(px(R_MD))
        .bg(theme::chosen())
        .shadow(theme::lift())
        .with_animation(SharedString::from(format!("{key}-s{}", slide.seq)), anim(MEDIUM), move |el, t| {
            let y = slide.from as f32 + (slide.to as f32 - slide.from as f32) * t;
            el.top(px(y * row_h))
        });
    let mut col = div().relative().flex().flex_col().child(highlight);
    for (i, (title, line)) in rows.iter().enumerate() {
        let (pick, key2) = (pick.clone(), key.clone());
        let on = i == selected;
        col = col.child(
            clickable(SharedString::from(format!("{key}-{i}")), cx, act(move |l, _| {
                if i != selected {
                    l.motion.start_slide(key2.clone(), selected, i);
                    pick(l, i);
                }
            }))
            .h(px(row_h))
            .px(px(S4))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(2.))
            .rounded(px(R_MD))
            .when(!on, |d| d.hover(|s| s.bg(theme::hover())))
            .child(
                div()
                    .text_size(px(T_BODY + 1.))
                    .text_color(if on { theme::text() } else { theme::muted() })
                    .when(on, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(title.clone()),
            )
            .when(!line.is_empty(), |d| d.child(div().text_size(px(T_SMALL)).text_color(theme::faint()).child(line.clone()))),
        );
    }
    col
}

/// A group of setting rows on a raised card.
pub fn group(rows: Vec<AnyElement>) -> Div {
    let mut card = div().flex().flex_col().rounded(px(R_MD)).bg(theme::raised()).px(px(S5));
    for (i, r) in rows.into_iter().enumerate() {
        card = card.child(div().when(i > 0, |d| d.border_t_1().border_color(theme::line())).child(r));
    }
    card
}

/// A setting: name and an optional short line on the left, the control on the right.
pub fn setting(label: impl Into<SharedString>, help: impl Into<SharedString>, control: impl IntoElement) -> AnyElement {
    let help: SharedString = help.into();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(S5))
        .py(px(S4))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .flex_1()
                .min_w_0()
                .child(div().text_color(theme::text()).child(label.into()))
                .when(!help.is_empty(), |d| d.child(div().text_size(px(T_SMALL)).text_color(theme::muted()).child(help))),
        )
        .child(div().flex_none().child(control))
        .into_any_element()
}

/// A section's title inside a settings page.
pub fn section_title(text: impl Into<SharedString>) -> Div {
    div().pt(px(S5)).pb(px(S2)).text_size(px(T_SMALL)).font_weight(FontWeight::SEMIBOLD).text_color(theme::faint()).child(text.into())
}

/// "-  value  +" for numbers.
pub fn stepper(l: &Launcher, id: &str, value: impl Into<SharedString>, changed: bool, cx: &mut Context<Launcher>, down: Action, up: Action) -> Div {
    let value = div()
        .min_w(px(64.))
        .px(px(S2))
        .flex()
        .justify_center()
        .text_color(if changed { theme::accent() } else { theme::text() })
        .child(value.into());
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(S1))
        .child(small(l, &format!("{id}-dn"), "\u{E738}", cx, down))
        .child(value)
        .child(small(l, &format!("{id}-up"), "\u{E710}", cx, up))
}

fn small(l: &Launcher, id: &str, glyph: &'static str, cx: &mut Context<Launcher>, f: Action) -> AnyElement {
    let el = clickable(SharedString::from(id.to_string()), cx, f)
        .size(px(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(R_SM))
        .child(icon(glyph, 10., theme::muted()));
    hover_fill(l, SharedString::from(id.to_string()), theme::hover(), theme::chosen(), el, cx)
}

/// Off / On.
pub fn switch(l: &Launcher, key: &str, on: bool, cx: &mut Context<Launcher>, set: impl Fn(&mut Launcher, bool) + 'static) -> Div {
    choice(l, key, &["Off".into(), "On".into()], on as usize, 56., cx, move |l, i| set(l, i == 1))
}

/// A muted status word in a column: OK, Check or Fix.
pub fn status_word(word: &'static str, color: Rgba) -> Div {
    div().w(px(52.)).flex_none().text_size(px(T_SMALL)).font_weight(FontWeight::SEMIBOLD).text_color(color).child(word)
}


/// The one filled accent button of a view (Next, Start playing).
pub fn primary(l: &Launcher, id: &str, label: impl Into<SharedString>, enabled: bool, cx: &mut Context<Launcher>, f: Action) -> AnyElement {
    let shape = |d: Stateful<Div>| {
        d.h(px(40.)).px(px(S5)).rounded(px(R_SM)).flex().items_center().font_weight(FontWeight::SEMIBOLD)
    };
    if !enabled {
        return shape(div().id(SharedString::from(id.to_string())))
            .bg(theme::raised())
            .text_color(theme::faint())
            .child(label.into())
            .into_any_element();
    }
    let el = shape(clickable(SharedString::from(id.to_string()), cx, f)).text_color(theme::on_accent()).shadow(theme::lift()).child(label.into());
    hover_fill(l, SharedString::from(id.to_string()), theme::accent(), theme::accent_hover(), el, cx)
}
