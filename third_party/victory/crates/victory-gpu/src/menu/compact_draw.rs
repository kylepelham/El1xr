//! (El1xr) Draws the compact list ([`super::compact`]) of the F9 player menu and the F8 trainer:
//! a flat night-purple panel, the name and close at the top, plain tab titles with the active one
//! underlined in the accent, one line a row (label left, value right, the selected row on a quiet
//! background with its value in the accent), one help line and the footer's hints and toast.

use super::compact::{Control, RESTART, size};
use super::draw::{C_LABEL, C_SMALL, C_TAB, C_TITLE, C_VALUE, Painter, fill, rule};
use super::layout::{Layout, Rect};
use super::model::MenuModel;
use super::player::{ACCENT, LABEL, ROW_SEL, RULE, SECONDARY};
use super::state::Menu;
use crate::pixels::Bitmap;

const LEFT: &str = "\u{2039}";
const RIGHT: &str = "\u{203a}";

impl Painter {
    pub(super) fn paint_compact(&self, l: &Layout, menu: &Menu, model: &dyn MenuModel) -> Bitmap {
        let mut bm = Bitmap {
            w: self.base.w,
            h: self.base.h,
            px: self.base.px.clone(),
        };
        let t = &self.text;
        let px = |v: f32| l.px(v);
        let x0 = l.list.x;
        // Header: the name and what this is on one baseline; close at the right.
        let (nw, nh) = t.measure(C_TITLE, "El1xr");
        let ty = l.header.y + (l.header.h - nh) / 2;
        t.draw(&mut bm, C_TITLE, "El1xr", x0, ty, LABEL);
        t.draw(
            &mut bm,
            C_TAB,
            model.title(),
            x0 + nw + px(14.0),
            ty + t.ascent[C_TITLE] - t.ascent[C_TAB],
            SECONDARY,
        );
        t.centre(&mut bm, C_TAB, "\u{2715}", l.close, SECONDARY);
        // Tabs: plain titles, the current one near-white over an accent underline.
        for &(tab, r) in &l.tabs {
            let on = tab == menu.tab;
            t.centre(
                &mut bm,
                C_TAB,
                tab.title(),
                r,
                if on { LABEL } else { SECONDARY },
            );
            if on {
                let w = t.measure(C_TAB, tab.title()).0;
                fill(
                    &mut bm,
                    Rect {
                        x: r.x + (r.w - w) / 2,
                        y: r.bottom() - px(3.0),
                        w,
                        h: px(3.0).max(2),
                    },
                    0.0,
                    255,
                    ACCENT,
                );
            }
        }
        if let Some(&(_, first)) = l.tabs.first() {
            rule(&mut bm, l, l.list.x, first.bottom(), l.list.w, RULE);
        }
        // The menu v2 has no tabs: where it is, in their place.
        if let Some(crumb) = menu.crumb() {
            let r = Rect {
                x: l.list.x,
                y: l.header.bottom() + px(4.0),
                w: l.list.w,
                h: px(size::TABS_H),
            };
            t.mid(&mut bm, C_TAB, &crumb, l.list.x + px(size::INSET), r, LABEL);
            rule(&mut bm, l, l.list.x, r.bottom(), l.list.w, RULE);
        }
        let lines = menu.compact_lines(model);
        for &(i, r) in &l.rows {
            let Some(line) = lines.get(i) else { continue };
            let selected = i == menu.selected && line.selectable();
            if selected {
                fill(&mut bm, r, px(6.0) as f32, 255, ROW_SEL);
            }
            t.mid(
                &mut bm,
                C_LABEL,
                &line.label,
                r.x + px(size::INSET),
                r,
                LABEL,
            );
            let v = l.value(r);
            let mut left_edge = v.x;
            match line.control {
                Control::Info => {
                    let w = t.measure(C_VALUE, &line.value).0;
                    t.mid(
                        &mut bm,
                        C_VALUE,
                        &line.value,
                        v.right() - px(size::INSET) - w,
                        r,
                        SECONDARY,
                    );
                }
                Control::Press if line.value.is_empty() => left_edge = v.right(),
                Control::Press => {
                    let w = t.measure(C_VALUE, &line.value).0;
                    t.mid(
                        &mut bm,
                        C_VALUE,
                        &line.value,
                        v.right() - px(size::INSET) - w,
                        r,
                        SECONDARY,
                    );
                    left_edge = v.right() - px(size::INSET) - w;
                }
                Control::Step => {
                    t.centre(
                        &mut bm,
                        C_VALUE,
                        &line.value,
                        v,
                        if selected { ACCENT } else { LABEL },
                    );
                    for (arrow, on, ax) in [
                        (LEFT, line.left, v.x),
                        (RIGHT, line.right, v.right() - px(size::ARROW_ROOM)),
                    ] {
                        if on {
                            let room = Rect {
                                x: ax,
                                w: px(size::ARROW_ROOM),
                                ..v
                            };
                            t.centre(
                                &mut bm,
                                C_VALUE,
                                arrow,
                                room,
                                if selected { ACCENT } else { SECONDARY },
                            );
                        }
                    }
                }
            }
            if line.restart {
                let w = t.measure(C_SMALL, RESTART).0;
                t.mid(
                    &mut bm,
                    C_SMALL,
                    RESTART,
                    left_edge - px(14.0) - w,
                    r,
                    SECONDARY,
                );
            }
        }
        // Where the list is when it scrolls: a thin bar at the right of the list.
        let n = lines.len();
        if n > l.visible && l.visible > 0 {
            let track = Rect {
                x: l.list.right() + px(10.0),
                y: l.list.y,
                w: px(3.0).max(2),
                h: l.visible as i32 * px(size::ROW_H),
            };
            fill(&mut bm, track, 0.0, 255, RULE);
            let h = track.h * l.visible as i32 / n as i32;
            let y = track.y + (track.h - h) * menu.scroll as i32 / (n - l.visible) as i32;
            fill(&mut bm, Rect { y, h, ..track }, 0.0, 255, SECONDARY);
        }
        if let Some(help) = menu.compact_help(model) {
            t.mid(
                &mut bm,
                C_SMALL,
                &help,
                l.about.x + px(size::INSET),
                l.about,
                SECONDARY,
            );
        }
        // Footer: the hints for the device last used; the last action's toast at the right.
        let f = l.footer;
        rule(&mut bm, l, l.list.x, f.y, l.list.w, RULE);
        let mut x = l.list.x + px(size::INSET);
        let status_w = menu.status.as_deref().map_or(0, |s| t.measure(C_LABEL, s).0 + px(22.0));
        let hints = if menu.v2_view() {
            super::v2::hints(menu.hints.device, &menu.hints.hotkey, menu.v2_typing(), menu.v2_enter(model))
        } else {
            super::player::hints(menu.hints.device, &menu.hints.hotkey)
        };
        for (control, what) in hints {
            let w = t.measure(C_SMALL, &control).0 + px(6.0) + t.measure(C_SMALL, what).0;
            // A toast takes the room it needs; the hints that would run under it wait.
            if x + w > l.list.right() - px(size::INSET) - status_w {
                break;
            }
            t.mid(&mut bm, C_SMALL, &control, x, f, LABEL);
            x += t.measure(C_SMALL, &control).0 + px(6.0);
            t.mid(&mut bm, C_SMALL, what, x, f, SECONDARY);
            x += t.measure(C_SMALL, what).0 + px(22.0);
        }
        if let Some(status) = menu.status.as_deref() {
            let sw = t.measure(C_LABEL, status).0;
            t.mid(
                &mut bm,
                C_LABEL,
                status,
                l.list.right() - px(size::INSET) - sw,
                f,
                ACCENT,
            );
        }
        bm
    }
}
