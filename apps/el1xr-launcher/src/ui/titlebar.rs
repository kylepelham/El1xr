//! A title bar drawn by the app in its own colours: drag area, the mark,
//! settings, and Windows' minimise, maximise and close.

use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Rgba, SharedString,
    Styled, Window, WindowControlArea, div, px,
};

use super::widgets::{act, clickable, hover_fill, icon};
use super::{Launcher, View, theme};

pub const HEIGHT: f32 = 44.;

/// The app's mark: a sun on a horizon, as in the icon.
pub fn mark(size: f32) -> Div {
    let sun = size * 0.62;
    div()
        .size(px(size))
        .rounded(px(size * 0.24))
        .bg(gpui::rgb(0x1f1734))
        .relative()
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .left(px((size - sun) / 2.))
                .top(px(size * 0.24))
                .size(px(sun))
                .rounded_full()
                .bg(theme::accent()),
        )
        .child(div().absolute().left_0().right_0().top(px(size * 0.56)).bottom_0().bg(gpui::rgb(0x1f1734)))
        .child(
            div()
                .absolute()
                .left(px(size * 0.2))
                .right(px(size * 0.2))
                .top(px(size * 0.62))
                .h(px((size * 0.05).max(1.5)))
                .rounded(px(1.))
                .bg(theme::text()),
        )
}

pub fn render(l: &mut Launcher, window: &mut Window, cx: &mut Context<Launcher>) -> AnyElement {
    let max_glyph = if window.is_maximized() { theme::ICON_RESTORE } else { theme::ICON_MAX };
    let brand = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.))
        .pl(px(theme::S4))
        .child(mark(18.))
        .child(div().font_weight(FontWeight::SEMIBOLD).text_color(theme::text()).child("El1xr"));
    let mut bar = div()
        .id("titlebar")
        .h(px(HEIGHT))
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .child(brand.window_control_area(WindowControlArea::Drag))
        .child(div().id("drag").flex_1().h_full().window_control_area(WindowControlArea::Drag));
    if l.view == View::Home {
        let el = clickable("open-settings", cx, act(|l, _| l.go(View::Settings)))
            .h(px(32.))
            .px(px(theme::S3))
            .mr(px(theme::S2))
            .rounded(px(theme::R_SM))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(theme::S2))
            .text_color(theme::muted())
            .hover(|s| s.text_color(theme::text()))
            .child(icon(theme::ICON_SETTINGS, 13., theme::muted()))
            .child("Settings");
        bar = bar.child(hover_fill(l, "open-settings".into(), theme::bg(), theme::hover(), el, cx));
    }
    bar.child(control(l, "win-min", theme::ICON_MIN, WindowControlArea::Min, theme::hover(), cx))
        .child(control(l, "win-max", max_glyph, WindowControlArea::Max, theme::hover(), cx))
        .child(control(l, "win-close", theme::ICON_CLOSE, WindowControlArea::Close, theme::close_hover(), cx))
        .into_any_element()
}

fn control(l: &Launcher, id: &'static str, glyph: &'static str, area: WindowControlArea, over: Rgba, cx: &mut Context<Launcher>) -> AnyElement {
    let el = div()
        .id(id)
        .w(px(46.))
        .h(px(HEIGHT))
        .flex()
        .items_center()
        .justify_center()
        .window_control_area(area)
        .child(icon(glyph, 10., theme::text()));
    hover_fill(l, SharedString::from(id), theme::bg(), over, el, cx)
}
