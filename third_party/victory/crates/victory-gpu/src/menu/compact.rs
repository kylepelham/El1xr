//! (El1xr) The compact list both player-facing menus draw: the F9 player menu and the F8 trainer.
//! One line a row, the label at the left and the value at the right, the selected row on a quiet
//! background, at most one short line of help for it over the footer. With no OS calls: the
//! views build [`Line`]s, [`layout`] places them, `compact_draw` paints them.

use super::layout::{Layout, Rect, scale};
use super::state::{Menu, Tab};

/// What a row does when pressed or its value is clicked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    /// Left and right step the value; Enter steps right (wrapping on toggles).
    Step,
    /// Enter or a click does it once.
    Press,
    /// Shows a value only.
    Info,
}

/// One row as drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub label: String,
    pub value: String,
    pub control: Control,
    /// Whether the value can step left / right (the arrows show only where it can).
    pub left: bool,
    pub right: bool,
    /// The change waits for the next start: a small "applies on restart" before the value.
    pub restart: bool,
}

impl Line {
    pub fn selectable(&self) -> bool {
        self.control != Control::Info
    }
}

/// The marker of a row whose change waits for the next start.
pub const RESTART: &str = "applies on restart";

/// Sizes in 1080-line pixels.
pub mod size {
    pub const PANEL_W: f32 = 900.0;
    /// Fixed, so switching tabs never resizes the window.
    pub const PANEL_H: f32 = 640.0;
    pub const SHADOW: f32 = 28.0;
    pub const PAD: f32 = 32.0;
    pub const HEADER_H: f32 = 72.0;
    pub const TABS_H: f32 = 52.0;
    pub const TAB_LETTER_W: f32 = 11.0;
    pub const TAB_PAD_W: f32 = 32.0;
    pub const TAB_GAP: f32 = 6.0;
    pub const ROW_H: f32 = 50.0;
    pub const HELP_H: f32 = 44.0;
    pub const FOOTER_H: f32 = 52.0;
    pub const VALUE_W: f32 = 320.0;
    pub const VALUE_H: f32 = 40.0;
    /// A value's arrow room on each side, inside the value control.
    pub const ARROW_ROOM: f32 = 30.0;
    /// Where a row's label starts from the row's left edge.
    pub const INSET: f32 = 16.0;
    pub const CLOSE: f32 = 40.0;
}

/// A tab's width: its title's letters at about [`size::TAB_LETTER_W`] each, plus padding.
fn tab_w(title: &str) -> f32 {
    let letters: f32 = title
        .chars()
        .map(|c| match c {
            'i' | 'l' | 'j' | 't' | 'f' | 'r' | 'I' | ' ' => 0.5,
            'm' | 'w' | 'M' | 'W' => 1.5,
            c if c.is_ascii_uppercase() => 1.2,
            _ => 1.0,
        })
        .sum();
    letters * size::TAB_LETTER_W + size::TAB_PAD_W
}

/// Lays the compact list out for a `frame_w` x `frame_h` picture with `tabs` (the `last` one at
/// the right end) and `n` rows on the current tab, scrolled so the selection shows.
pub fn layout(
    frame_w: i32,
    frame_h: i32,
    menu: &mut Menu,
    tabs: &[Tab],
    last: Option<Tab>,
    n: usize,
) -> Layout {
    use size as z;
    let s = scale(frame_h);
    let px = |v: f32| (v * s).round() as i32;
    let shadow = px(z::SHADOW);
    let w = px(z::PANEL_W).min(frame_w - 2 * shadow).max(px(480.0));
    let h = px(z::PANEL_H).min(frame_h - 2 * shadow).max(px(320.0));
    let window = Rect {
        x: 0,
        y: 0,
        w: w + 2 * shadow,
        h: h + 2 * shadow,
    };
    let panel = Rect {
        x: shadow,
        y: shadow,
        w,
        h,
    };
    let pad = px(z::PAD);
    let header = Rect {
        x: panel.x,
        y: panel.y,
        w,
        h: px(z::HEADER_H),
    };
    let button = px(z::CLOSE);
    let close = Rect {
        x: panel.right() - pad + px(8.0) - button,
        y: header.y + (header.h - button) / 2,
        w: button,
        h: button,
    };
    let tabs_y = header.bottom() + px(4.0);
    let mut x = panel.x + pad;
    let tabs: Vec<(Tab, Rect)> = tabs
        .iter()
        .map(|&t| {
            let tw = px(tab_w(t.title()));
            let at = if Some(t) == last {
                panel.right() - pad - tw
            } else {
                x
            };
            x += tw + px(z::TAB_GAP);
            (
                t,
                Rect {
                    x: at,
                    y: tabs_y,
                    w: tw,
                    h: px(z::TABS_H),
                },
            )
        })
        .collect();
    let footer = Rect {
        x: panel.x,
        y: panel.bottom() - px(z::FOOTER_H),
        w,
        h: px(z::FOOTER_H),
    };
    let about = Rect {
        x: panel.x + pad,
        y: footer.y - px(z::HELP_H),
        w: w - 2 * pad,
        h: px(z::HELP_H),
    };
    let top = tabs_y + px(z::TABS_H) + px(12.0);
    let list = Rect {
        x: panel.x + pad,
        y: top,
        w: w - 2 * pad,
        h: (about.y - px(4.0) - top).max(0),
    };
    let row_h = px(z::ROW_H);
    let fit = (list.h / row_h.max(1)).max(1) as usize;
    if menu.selected < menu.scroll {
        menu.scroll = menu.selected;
    } else if menu.selected >= menu.scroll + fit {
        menu.scroll = menu.selected + 1 - fit;
    }
    menu.scroll = menu.scroll.min(n.saturating_sub(fit));
    let visible = fit.min(n);
    let rows = (menu.scroll..menu.scroll + visible)
        .enumerate()
        .map(|(k, i)| {
            (
                i,
                Rect {
                    x: list.x,
                    y: list.y + k as i32 * row_h,
                    w: list.w,
                    h: row_h,
                },
            )
        })
        .collect();
    Layout {
        s,
        window,
        panel,
        header,
        close,
        expert: Rect::default(),
        tabs,
        filter: None,
        banner: None,
        list,
        about,
        visible: fit,
        rows,
        footer,
        value_size: (z::VALUE_W, z::VALUE_H),
    }
}

/// Where a point in the window falls: on the panel or outside it (a click there closes).
pub fn outside(l: &Layout, x: i32, y: i32) -> bool {
    !l.panel.contains(x, y)
}

/// The window-relative point of the screen point `cursor`, for a window whose top-left corner
/// is at `at` on the screen.
pub fn to_window(cursor: (i32, i32), at: (i32, i32)) -> (i32, i32) {
    (cursor.0 - at.0, cursor.1 - at.1)
}

/// Words in a player view that only a developer reads: no row label, value or help line in a
/// player view may contain one.
pub const DEBUG_WORDS: &[&str] = &[
    "0x",
    "unverified",
    "Not found",
    "not found",
    "native",
    "handle",
    "VICTORY_",
    "LIVE",
    "RESTART",
    "REBUILD",
    "EXPERT",
    "via ",
    "part T",
    "...",
    "\u{2026}",
];

/// The first debug word in `text`, if any; also a run of 12 or more hex digits (a pointer or a
/// handle written without `0x`).
pub fn debug_word(text: &str) -> Option<String> {
    if let Some(w) = DEBUG_WORDS.iter().find(|w| text.contains(*w)) {
        return Some((*w).to_string());
    }
    let mut run = 0;
    for c in text.chars() {
        run = if c.is_ascii_hexdigit() { run + 1 } else { 0 };
        if run >= 12 {
            return Some("hex digits".into());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::layout::Hit;
    use super::*;

    fn open() -> Menu {
        Menu {
            open: true,
            ..Menu::default()
        }
    }

    fn tabs() -> Vec<Tab> {
        super::super::player::tabs()
    }

    /// The panel fits and scales with the picture: 4K is the 1080p panel at twice the size, the
    /// same rows fit, the Advanced tab sits at the right end.
    #[test]
    fn panel_fits_and_scales() {
        let small = layout(1920, 1080, &mut open(), &tabs(), tabs().last().copied(), 6);
        let big = layout(3840, 2160, &mut open(), &tabs(), tabs().last().copied(), 6);
        assert_eq!(big.panel.w, small.panel.w * 2);
        assert_eq!(big.visible, small.visible);
        assert!(small.visible >= 8, "{}", small.visible);
        for (w, h) in [(1920, 1080), (2560, 1440), (3840, 2160), (1280, 720)] {
            let l = layout(w, h, &mut open(), &tabs(), tabs().last().copied(), 20);
            assert!(l.window.w <= w && l.window.h <= h);
            assert!(l.list.bottom() <= l.about.y && l.about.bottom() <= l.footer.y);
            let (_, last) = *l.tabs.last().unwrap();
            assert_eq!(last.right(), l.panel.right() - l.px(size::PAD));
            for pair in l.tabs.windows(2) {
                assert!(pair[0].1.right() <= pair[1].1.x, "{w}x{h}");
            }
        }
    }

    /// What a click or the wheel lands on, as the window computes it from the cursor on the
    /// screen: the close button, every tab, each row's label, and both halves of its value; the
    /// shadow and the world around count as outside. At 1080p, 1440p and 4K, with the window
    /// centred on the game's client area as the window places it.
    #[test]
    fn screen_points_hit_the_right_parts_at_1080_1440_and_4k() {
        for (fw, fh) in [(1920, 1080), (2560, 1440), (3840, 2160)] {
            let mut m = open();
            let l = layout(fw, fh, &mut m, &tabs(), tabs().last().copied(), 6);
            let origin = (100, 50);
            let at = (
                origin.0 + (fw - l.window.w) / 2,
                origin.1 + (fh - l.window.h) / 2,
            );
            let screen = |r: Rect| (at.0 + r.x + r.w / 2, at.1 + r.y + r.h / 2);
            let hit = |p: (i32, i32)| {
                let (x, y) = to_window(p, at);
                l.hit(x, y)
            };
            assert_eq!(hit(screen(l.close)), Some(Hit::Close), "{fh}");
            for &(t, r) in &l.tabs {
                assert_eq!(hit(screen(r)), Some(Hit::Tab(t)), "{fh} {}", t.title());
            }
            for &(i, r) in &l.rows {
                let label = (at.0 + r.x + l.px(40.0), at.1 + r.y + r.h / 2);
                assert_eq!(hit(label), Some(Hit::Row(i)), "{fh}");
                let v = l.value(r);
                assert_eq!(
                    hit((at.0 + v.x + 4, at.1 + v.y + v.h / 2)),
                    Some(Hit::ValueLeft(i)),
                    "{fh}"
                );
                assert_eq!(
                    hit((at.0 + v.right() - 4, at.1 + v.y + v.h / 2)),
                    Some(Hit::ValueRight(i)),
                    "{fh}"
                );
            }
            let corner = to_window((at.0 + 2, at.1 + 2), at);
            assert!(outside(&l, corner.0, corner.1), "the shadow is outside");
            let world = to_window((origin.0 + 5, origin.1 + 5), at);
            assert!(outside(&l, world.0, world.1) && l.hit(world.0, world.1).is_none());
            let mid = to_window(screen(l.list), at);
            assert!(!outside(&l, mid.0, mid.1));
        }
    }

    #[test]
    fn rows_scroll_to_the_selection() {
        let mut m = Menu {
            selected: 14,
            ..open()
        };
        let l = layout(1920, 1080, &mut m, &tabs(), None, 20);
        assert_eq!(l.rows.last().unwrap().0, 14);
        assert_eq!(m.scroll, 15 - l.visible);
        m.selected = 0;
        let l = layout(1920, 1080, &mut m, &tabs(), None, 20);
        assert_eq!((m.scroll, l.rows[0].0), (0, 0));
    }

    #[test]
    fn debug_words_are_caught() {
        for bad in [
            "0x1a2b",
            "Health (unverified)",
            "Not found yet: r",
            "000200036b0b861487e784be9df5e14d",
            "part T read 130",
        ] {
            assert!(debug_word(bad).is_some(), "{bad}");
        }
        for good in [
            "Refill health",
            "2560 x 1440",
            "07:32",
            "-2350.7, -5527.5, 7.0",
            "Extra sunny",
        ] {
            assert_eq!(debug_word(good), None, "{good}");
        }
    }
}
