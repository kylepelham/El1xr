//! Kyle's style (AnyXboxX-coord/planning/style.md): night purple, one sunset
//! accent used sparingly, high-contrast text, flat.

use gpui::{Rgba, rgb};

pub fn bg() -> Rgba {
    rgb(0x15111f)
}
pub fn panel() -> Rgba {
    rgb(0x1b1628)
}
pub fn hover() -> Rgba {
    rgb(0x231c33)
}
pub fn selected() -> Rgba {
    rgb(0x2a2240)
}
pub fn line() -> Rgba {
    rgb(0x302845)
}
pub fn text() -> Rgba {
    rgb(0xf3f0f8)
}
pub fn muted() -> Rgba {
    rgb(0xa39cb4)
}
pub fn faint() -> Rgba {
    rgb(0x6f6884)
}
/// The sunset accent: the active tab's underline, a changed value, Play.
pub fn accent() -> Rgba {
    rgb(0xff8a4c)
}
pub fn on_accent() -> Rgba {
    rgb(0x1a0f0a)
}
pub fn ok() -> Rgba {
    rgb(0x8fcf9a)
}
pub fn warn() -> Rgba {
    rgb(0xe9bb62)
}
pub fn bad() -> Rgba {
    rgb(0xef7070)
}

pub const FONT: &str = "Segoe UI";
pub const MONO: &str = "Consolas";
