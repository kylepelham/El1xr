//! Kyle's style (AnyXboxX-coord/planning/style.md), round 2: layered night-purple
//! surfaces with soft elevation instead of outlines, one sunset accent for the
//! primary action and focus, a fixed spacing scale and type scale.

use gpui::{BoxShadow, Hsla, Rgba, point, px, rgb, rgba};

pub fn bg() -> Rgba {
    rgb(0x0f0b17)
}
/// Panels on the window background.
pub fn surface() -> Rgba {
    rgb(0x171222)
}
/// Cards and groups inside a panel.
pub fn raised() -> Rgba {
    rgb(0x1f1830)
}
/// Hover on a surface.
pub fn hover() -> Rgba {
    rgb(0x261e3a)
}
/// The chosen option: a filled surface, never an underline.
pub fn chosen() -> Rgba {
    rgb(0x31284b)
}
pub fn line() -> Rgba {
    rgb(0x231c33)
}
pub fn text() -> Rgba {
    rgb(0xf4f1fa)
}
pub fn muted() -> Rgba {
    rgb(0xa49db8)
}
pub fn faint() -> Rgba {
    rgb(0x6c6584)
}
pub fn accent() -> Rgba {
    rgb(0xff8a4c)
}
pub fn accent_hover() -> Rgba {
    rgb(0xff9d68)
}
pub fn accent_press() -> Rgba {
    rgb(0xe9773c)
}
pub fn accent_soft() -> Rgba {
    rgba(0xff8a4c40)
}
pub fn on_accent() -> Rgba {
    rgb(0x1d0f06)
}
pub fn ok() -> Rgba {
    rgb(0x7fd19a)
}
pub fn warn() -> Rgba {
    rgb(0xf0c062)
}
pub fn bad() -> Rgba {
    rgb(0xf07474)
}
pub fn close_hover() -> Rgba {
    rgb(0xc42b1c)
}

/// Spacing scale, px.
pub const S1: f32 = 4.;
pub const S2: f32 = 8.;
pub const S3: f32 = 12.;
pub const S4: f32 = 16.;
pub const S5: f32 = 24.;
pub const S6: f32 = 32.;
pub const S7: f32 = 48.;

pub const R_SM: f32 = 6.;
pub const R_MD: f32 = 10.;
pub const R_LG: f32 = 14.;

/// Type scale, px.
pub const T_SMALL: f32 = 12.5;
pub const T_BODY: f32 = 14.;
pub const T_LEAD: f32 = 16.;
pub const T_H2: f32 = 22.;
pub const T_H1: f32 = 44.;

pub const FONT: &str = "Segoe UI";
pub const MONO: &str = "Consolas";
/// Windows' own icon font (Windows 10 and 11).
pub const ICONS: &str = "Segoe MDL2 Assets";

pub const ICON_SETTINGS: &str = "\u{E713}";
pub const ICON_BACK: &str = "\u{E72B}";
pub const ICON_MIN: &str = "\u{E921}";
pub const ICON_MAX: &str = "\u{E922}";
pub const ICON_RESTORE: &str = "\u{E923}";
pub const ICON_CLOSE: &str = "\u{E8BB}";

/// Soft elevation for panels.
pub fn elevation() -> Vec<BoxShadow> {
    vec![
        BoxShadow { color: Hsla::from(rgba(0x00000066)), offset: point(px(0.), px(10.)), blur_radius: px(30.), spread_radius: px(-6.) },
        BoxShadow { color: Hsla::from(rgba(0x00000040)), offset: point(px(0.), px(1.)), blur_radius: px(2.), spread_radius: px(0.) },
    ]
}

/// A lower elevation for a chosen option or a button.
pub fn lift() -> Vec<BoxShadow> {
    vec![BoxShadow { color: Hsla::from(rgba(0x00000059)), offset: point(px(0.), px(4.)), blur_radius: px(12.), spread_radius: px(-2.) }]
}

/// `a` to `b` by `t`.
pub fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0., 1.);
    Rgba { r: a.r + (b.r - a.r) * t, g: a.g + (b.g - a.g) * t, b: a.b + (b.b - a.b) * t, a: a.a + (b.a - a.a) * t }
}
