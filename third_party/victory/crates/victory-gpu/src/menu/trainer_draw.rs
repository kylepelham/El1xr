//! (El1xr) Draws the plain trainer (`VICTORY_MOD_MENU_PLAYER=1`, [`super::trainer_view`]) in the
//! player menu's style: its colours, text sizes and row spacing, a label over one sentence with
//! the value at the right (two lines at most, never cut with an ellipsis), the selected row on a
//! quiet background with its value in the one accent, and the Set up line over the finders.

use super::draw::{P_BODY, P_LABEL, P_TAB, P_TITLE, P_VALUE, Painter, Text, fill, rule};
use super::layout::{Layout, Rect};
use super::model::{Kind, MenuModel};
use super::player::{ACCENT, LABEL, ROW_SEL, RULE, SECONDARY};
use super::state::{Menu, Row, Tab, shown};
use super::trainer_view::{SET_UP, SET_UP_LINE, plain_value};
use crate::pixels::Bitmap;

/// Where a row's label and sentence start, from the row's left edge (1080-line pixels).
pub(super) const INSET: f32 = 20.0;
/// The gap between a row's text and its value column.
#[cfg(test)]
pub(super) const GAP: f32 = 24.0;
/// The word after an unconfirmed row's label.
pub(super) const UNTESTED: &str = "untested";

/// The value's lines in its column: the whole value, wrapped in whole words.
pub(super) fn value_lines(t: &Text, l: &Layout, value: &str) -> Vec<String> {
    let w = l.px(l.value_size.0);
    if t.measure(P_VALUE, value).0 <= w {
        vec![value.to_string()]
    } else {
        t.wrap(P_VALUE, value, w)
    }
}

#[cfg(test)]
/// The room of a row's label and sentence: from the inset to the value column, less the gap.
pub(super) fn text_room(l: &Layout, r: Rect) -> i32 {
    l.value(r).x - l.px(GAP) - (r.x + l.px(INSET))
}

/// The value shown for row `name`: as the full menu shows it, then plainly.
pub(super) fn value_of(model: &dyn MenuModel, name: &str, kind: Kind) -> String {
    let raw = model.get(name).unwrap_or_default();
    plain_value(name, &shown(name, kind, &raw))
}

/// The footer's hints: the full menu's, less the expert toggle (the trainer has no expert rows).
pub(super) fn hints(menu: &Menu) -> Vec<(String, &'static str)> {
    menu.hints
        .pairs()
        .into_iter()
        .filter(|(_, w)| *w != "expert")
        .collect()
}

impl Painter {
    pub(super) fn paint_trainer(
        &self,
        l: &Layout,
        menu: &Menu,
        model: &dyn MenuModel,
        hover: Option<usize>,
    ) -> Bitmap {
        let mut bm = Bitmap {
            w: self.base.w,
            h: self.base.h,
            px: self.base.px.clone(),
        };
        let t = &self.text;
        let px = |v: f32| l.px(v);
        let pad = l.list.x - l.panel.x;
        let (nw, nh) = t.measure(P_TITLE, "El1xr");
        let ty = l.header.y + (l.header.h - nh) / 2;
        t.draw(&mut bm, P_TITLE, "El1xr", l.panel.x + pad, ty, LABEL);
        let sub_y = ty + t.ascent[P_TITLE] - t.ascent[P_TAB];
        t.draw(
            &mut bm,
            P_TAB,
            model.title(),
            l.panel.x + pad + nw + px(16.0),
            sub_y,
            SECONDARY,
        );
        t.centre(&mut bm, P_TAB, "\u{2715}", l.close, SECONDARY);
        for &(tab, r) in &l.tabs {
            let on = tab == menu.tab;
            t.centre(
                &mut bm,
                P_TAB,
                tab.title(),
                r,
                if on { LABEL } else { SECONDARY },
            );
            if on {
                let w = t.measure(P_TAB, tab.title()).0;
                let line = Rect {
                    x: r.x + (r.w - w) / 2,
                    y: r.bottom() - px(3.0),
                    w,
                    h: px(3.0).max(2),
                };
                fill(&mut bm, line, 0.0, 255, LABEL);
            }
        }
        if let Some(&(_, first)) = l.tabs.first() {
            rule(
                &mut bm,
                l,
                l.list.x,
                first.bottom() + px(4.0),
                l.list.w,
                RULE,
            );
        }
        if menu.tab == Tab::Group(SET_UP) {
            let mut y = l.tabs.first().map_or(l.list.y, |&(_, r)| r.bottom()) + px(22.0);
            for line in t.wrap(P_BODY, SET_UP_LINE, l.list.w - 2 * px(INSET)) {
                t.draw(&mut bm, P_BODY, &line, l.list.x + px(INSET), y, LABEL);
                y += t.measure(P_BODY, "Ag").1 + px(2.0);
            }
        }
        let rows = menu.rows(model);
        let infos = model.infos();
        for &(i, r) in &l.rows {
            let Some(&Row::Setting(at)) = rows.get(i) else {
                continue;
            };
            let info = infos[at];
            let selected = i == menu.selected;
            if selected || hover == Some(i) {
                fill(
                    &mut bm,
                    r,
                    px(6.0) as f32,
                    if selected { 255 } else { 120 },
                    ROW_SEL,
                );
            }
            let x = r.x + px(INSET);
            let (lh, bh) = (t.measure(P_LABEL, "Ag").1, t.measure(P_BODY, "Ag").1);
            let top = r.y + (r.h - lh - px(4.0) - bh) / 2;
            t.draw(&mut bm, P_LABEL, info.label, x, top, LABEL);
            if model.untested(info.name) {
                let lx = x + t.measure(P_LABEL, info.label).0 + px(12.0);
                t.draw(
                    &mut bm,
                    P_BODY,
                    UNTESTED,
                    lx,
                    top + t.ascent[P_LABEL] - t.ascent[P_BODY],
                    SECONDARY,
                );
            }
            t.draw(&mut bm, P_BODY, info.help, x, top + lh + px(4.0), SECONDARY);
            let v = l.value(r);
            let lines = value_lines(t, l, &value_of(model, info.name, info.kind));
            let vh = t.measure(P_VALUE, "Ag").1;
            let mut y = r.y + (r.h - vh * lines.len() as i32) / 2;
            for line in &lines {
                let w = t.measure(P_VALUE, line).0;
                t.draw(
                    &mut bm,
                    P_VALUE,
                    line,
                    v.right() - w,
                    y,
                    if selected { ACCENT } else { LABEL },
                );
                y += vh;
            }
        }
        // Where the list is when it scrolls: a thin bar at the right of the list.
        let n = rows.len();
        if n > l.visible && l.visible > 0 {
            let track = Rect {
                x: l.list.right() + px(14.0),
                y: l.list.y,
                w: px(3.0).max(2),
                h: l.visible as i32 * px(106.0),
            };
            fill(&mut bm, track, 0.0, 255, RULE);
            let h = track.h * l.visible as i32 / n as i32;
            let y = track.y + (track.h - h) * menu.scroll as i32 / (n - l.visible) as i32;
            fill(&mut bm, Rect { y, h, ..track }, 0.0, 255, SECONDARY);
        }
        let f = l.footer;
        rule(&mut bm, l, f.x + pad, f.y, f.w - 2 * pad, RULE);
        let mut x = f.x + pad + px(INSET);
        for (control, what) in hints(menu) {
            t.mid(&mut bm, P_BODY, &control, x, f, LABEL);
            x += t.measure(P_BODY, &control).0 + px(8.0);
            t.mid(&mut bm, P_BODY, what, x, f, SECONDARY);
            x += t.measure(P_BODY, what).0 + px(28.0);
        }
        if let Some(status) = menu.status.as_deref() {
            let sw = t.measure(P_BODY, status).0;
            t.mid(&mut bm, P_BODY, status, f.right() - pad - sw, f, LABEL);
        }
        bm
    }
}
