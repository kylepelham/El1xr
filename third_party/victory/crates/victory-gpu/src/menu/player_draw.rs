//! (El1xr) Draws the player view (`VICTORY_MENU_PLAYER=1`, [`super::player`]): large plain text
//! on an opaque night-purple panel, each row a label over one sentence with its value at the
//! right, the selected row on a quiet background with its value and arrows in the one accent, the
//! render readout under the upscaling rows, and one restart line over the footer. Nothing is cut
//! with an ellipsis: `nothing_is_cut_at_1080_or_1440` measures every text against its room.

#[cfg(test)]
use super::draw::Text;
use super::draw::{P_BODY, P_LABEL, P_TAB, P_TITLE, P_VALUE, Painter, fill, rule};
use super::layout::{Layout, Rect};
use super::model::MenuModel;
use super::player::{self, ACCENT, Item, LABEL, ROW_SEL, RULE, SECONDARY};
use super::state::Menu;
use crate::pixels::Bitmap;

/// Beside the label of a row that applies at the next start.
pub(super) const RESTART_NEEDED: &str = "restart needed";

/// Where a row's label and sentence start, from the row's left edge (1080-line pixels).
pub(super) const INSET: f32 = 20.0;
/// The gap kept between a row's text and its value control.
#[cfg(test)]
pub(super) const GAP: f32 = 24.0;
/// A value's arrows, and their room inside the value control on each side.
const LEFT: &str = "\u{2039}";
const RIGHT: &str = "\u{203a}";
pub(super) const ARROW_ROOM: f32 = 36.0;

#[cfg(test)]
/// The room a row's label and sentence have: from the inset to the value control, less the gap.
pub(super) fn text_room(l: &Layout, r: Rect, item: Item) -> i32 {
    let right = if item.selectable() && !item.names().is_empty() || item == Item::OpenAdvanced {
        l.value(r).x - l.px(GAP)
    } else {
        r.right() - l.px(INSET)
    };
    right - (r.x + l.px(INSET))
}

#[cfg(test)]
/// The room a value's text has inside its control, between the arrows.
pub(super) fn value_room(l: &Layout, r: Rect) -> i32 {
    l.value(r).w - 2 * l.px(ARROW_ROOM)
}

#[cfg(test)]
/// The footer's hints as drawn: control, gap, what it does, then the next pair.
pub(super) fn hints_width(t: &Text, l: &Layout, pairs: &[(String, &'static str)]) -> i32 {
    pairs
        .iter()
        .map(|(c, w)| t.measure(P_BODY, c).0 + l.px(8.0) + t.measure(P_BODY, w).0)
        .sum::<i32>()
        + l.px(28.0) * pairs.len().saturating_sub(1) as i32
}

impl Painter {
    pub(super) fn paint_player(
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
        // Header: the name and what this is on one baseline; close at the right.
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
        // Tabs: plain titles, the current one near-white over a near-white underline.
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
        let get = |n: &str| model.get(n);
        let native = super::display::primary_display_size();
        let live = player::live_output(model, native);
        let rows = menu.player_rows(model);
        for &(i, r) in &l.rows {
            let item = rows[i];
            let selected = i == menu.selected && item.selectable();
            if item.selectable() && (selected || hover == Some(i)) {
                fill(
                    &mut bm,
                    r,
                    px(6.0) as f32,
                    if selected { 255 } else { 120 },
                    ROW_SEL,
                );
            }
            let x = r.x + px(INSET);
            if item == Item::Readout {
                t.mid(
                    &mut bm,
                    P_BODY,
                    &player::readout(&get, native, live),
                    x,
                    r,
                    SECONDARY,
                );
                continue;
            }
            let (lh, bh) = (t.measure(P_LABEL, "Ag").1, t.measure(P_BODY, "Ag").1);
            let top = r.y + (r.h - lh - px(4.0) - bh) / 2;
            t.draw(&mut bm, P_LABEL, item.label(), x, top, LABEL);
            if player::waits(model, item) {
                let lx = x + t.measure(P_LABEL, item.label()).0 + px(12.0);
                let ly = top + t.ascent[P_LABEL] - t.ascent[P_BODY];
                t.draw(&mut bm, P_BODY, RESTART_NEEDED, lx, ly, SECONDARY);
            }
            t.draw(
                &mut bm,
                P_BODY,
                item.sentence_now(&get, live.is_some()),
                x,
                top + lh + px(4.0),
                SECONDARY,
            );
            let value = player::value_text(item, &get, native);
            if value.is_empty() {
                continue;
            }
            let v = l.value(r);
            t.centre(
                &mut bm,
                P_VALUE,
                &value,
                v,
                if selected { ACCENT } else { LABEL },
            );
            if selected && item != Item::OpenAdvanced {
                for (arrow, dir, ax) in [(LEFT, -1, v.x), (RIGHT, 1, v.right() - px(ARROW_ROOM))] {
                    if player::can_step(item, &get, dir) {
                        let room = Rect {
                            x: ax,
                            w: px(ARROW_ROOM),
                            ..v
                        };
                        t.centre(&mut bm, P_VALUE, arrow, room, ACCENT);
                    }
                }
            }
        }
        // What waits for the next start, in one line.
        if let (Some(b), Some(line)) = (l.banner, player::restart_line(&player::waiting(model))) {
            rule(&mut bm, l, b.x, b.y, b.w, RULE);
            t.mid(&mut bm, P_BODY, &line, b.x + px(INSET), b, LABEL);
        }
        // Footer: the hints for the device last used; a save failure at the right.
        let f = l.footer;
        rule(&mut bm, l, f.x + pad, f.y, f.w - 2 * pad, RULE);
        let mut x = f.x + pad + px(INSET);
        for (control, what) in player::hints(menu.hints.device, &menu.hints.hotkey) {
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
