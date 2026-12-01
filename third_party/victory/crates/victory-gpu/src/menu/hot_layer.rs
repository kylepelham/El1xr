//! (hotswap #457) Lays the hot menu layer's draw list (`crate::hot_menu`, `VICTORY_HOT_MENU`) over
//! the painted menu: positions in the panel's 1080-line units, a negative `y` from its foot, a
//! width past the panel cut to it; a header item right-aligned in the header row, before the
//! close button.

use victory_menu_abi::Item;

use super::draw::{Text, fill};
use super::layout::{Layout, Rect};
use crate::pixels::Bitmap;

pub(super) fn over(bm: &mut Bitmap, text: &Text, l: &Layout, title: &str) {
    let Some(frame) = crate::hot_menu::frame(title) else {
        return;
    };
    let p = l.panel;
    let at = |x: f32, y: f32| {
        let x = p.x + l.px(x);
        let y = if y < 0.0 { p.bottom() - l.px(-y) } else { p.y + l.px(y) };
        (x, y)
    };
    for item in &frame.items {
        match item {
            Item::Fill { x, y, w, h, rgb, alpha } => {
                let (x0, y0) = at(*x, *y);
                let w = l.px(*w).min(p.x + p.w - x0).max(0);
                let h = l.px(*h).min(p.bottom() - y0).max(0);
                fill(bm, Rect { x: x0, y: y0, w, h }, 0.0, u32::from(*alpha), *rgb);
            }
            Item::Text { x, y, font, rgb, text: line } => {
                let (x0, y0) = at(*x, *y);
                let font = usize::from(*font).min(super::draw::FONTS.len() - 1);
                text.draw(bm, font, line, x0, y0, *rgb);
            }
            Item::Header { font, rgb, text: line } => {
                let font = usize::from(*font).min(super::draw::FONTS.len() - 1);
                let w = text.measure(font, line).0;
                let x = (l.close.x - l.px(16.0) - w).max(p.x);
                text.mid(bm, font, line, x, l.header, *rgb);
            }
        }
    }
}
