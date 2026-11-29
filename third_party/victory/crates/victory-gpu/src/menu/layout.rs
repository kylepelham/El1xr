//! (El1xr) Where the menu's parts go, for a game picture of a given size, with no OS calls: the
//! panel, its header, tabs, banner, rows and footer, and what a point in it hits. Sizes are
//! designed for a 1080-line picture and scaled with its height, so 4K gets twice the pixels.

use super::state::{Menu, Tab};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
}

/// What a point hits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Close,
    Expert,
    Tab(Tab),
    Search,
    ClearFilter,
    ChangedOnly,
    ResetRow,
    ResetAll,
    /// A row (index into the tab's rows) outside its value control.
    Row(usize),
    /// The left or right half of a row's value control.
    ValueLeft(usize),
    ValueRight(usize),
}

/// The flat search / changed-only / reset bar (`VICTORY_MENU_FILTER=1`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FilterBar {
    pub bar: Rect,
    pub search: Rect,
    pub clear: Rect,
    pub changed: Rect,
    pub reset_row: Rect,
    pub reset_all: Rect,
}

pub struct Layout {
    pub s: f32,
    /// The whole window: the panel plus room for its shadow.
    pub window: Rect,
    pub panel: Rect,
    pub header: Rect,
    pub close: Rect,
    pub expert: Rect,
    pub tabs: Vec<(Tab, Rect)>,
    pub filter: Option<FilterBar>,
    pub banner: Option<Rect>,
    pub list: Rect,
    /// Under the list: the selected row's whole description, over [`ABOUT_LINES`] lines at most.
    pub about: Rect,
    /// The visible rows: index into the tab's rows, and the row's rectangle.
    pub rows: Vec<(usize, Rect)>,
    pub footer: Rect,
    /// How many rows fit.
    pub visible: usize,
    /// A row's value control, in 1080-line pixels.
    pub value_size: (f32, f32),
}

/// The menu's scale for a picture `frame_h` lines tall.
pub fn scale(frame_h: i32) -> f32 {
    (frame_h as f32 / 1080.0).clamp(0.75, 4.0)
}

const PANEL_W: f32 = 1040.0;
const PANEL_H: f32 = 700.0 + ABOUT_H;
const SHADOW: f32 = 28.0;
const PAD: f32 = 28.0;
const HEADER_H: f32 = 76.0;
const TABS_H: f32 = 46.0;
/// A tab's width: its title's letters at about this many pixels each ([`letters`]), plus padding.
const TAB_LETTER_W: f32 = 8.6;
const TAB_PAD_W: f32 = 26.0;
const TAB_GAP: f32 = 4.0;
const FILTER_H: f32 = 38.0;
const BANNER_H: f32 = 40.0;
const FOOTER_H: f32 = 46.0;
/// The description under the list: a hairline, then up to this many lines of help text.
pub const ABOUT_LINES: usize = 6;
const ABOUT_LINE_H: f32 = 19.0;
const ABOUT_H: f32 = 14.0 + ABOUT_LINES as f32 * ABOUT_LINE_H;
const ROW_H: f32 = 60.0;
/// A section title's row.
const HEADING_H: f32 = 34.0;
const VALUE_W: f32 = 236.0;
const BADGE_W: f32 = 98.0;

/// `title`'s width in average letters of the tab font, narrow and wide ones counted as such, so
/// the gaps between tab titles come out even.
fn letters(title: &str) -> f32 {
    title
        .chars()
        .map(|c| match c {
            'i' | 'l' | 'j' | 't' | 'f' | 'r' | 'I' | ' ' => 0.5,
            'm' | 'w' | 'M' | 'W' => 1.5,
            c if c.is_ascii_uppercase() => 1.2,
            _ => 1.0,
        })
        .sum()
}

/// Lays the menu out for a `frame_w` x `frame_h` picture with `tabs` and `rows` rows in the
/// current tab (`heading(i)`: row `i` is a section title, a shorter row), and scrolls `menu` so
/// its selected row is visible.
pub fn layout(
    frame_w: i32,
    frame_h: i32,
    menu: &mut Menu,
    tabs: &[Tab],
    rows: usize,
    heading: &dyn Fn(usize) -> bool,
    pending: bool,
) -> Layout {
    let s = scale(frame_h);
    let px = |v: f32| (v * s).round() as i32;
    let shadow = px(SHADOW);
    let w = px(PANEL_W).min(frame_w - 2 * shadow).max(px(480.0));
    let h = px(PANEL_H).min(frame_h - 2 * shadow).max(px(320.0));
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
    let pad = px(PAD);
    let header = Rect {
        x: panel.x,
        y: panel.y,
        w,
        h: px(HEADER_H),
    };
    let button = px(34.0);
    let close = Rect {
        x: panel.right() - pad - button,
        y: header.y + (header.h - button) / 2,
        w: button,
        h: button,
    };
    let expert_w = px(128.0);
    let expert = Rect {
        x: close.x - px(14.0) - expert_w,
        y: close.y,
        w: expert_w,
        h: button,
    };
    let mut y = header.bottom();
    // Tabs as wide as their titles, narrowed together when they would not fit.
    let wanted: Vec<f32> = tabs
        .iter()
        .map(|t| letters(t.title()) * TAB_LETTER_W + TAB_PAD_W)
        .collect();
    let room = (w - 2 * pad) as f32 / s - TAB_GAP * tabs.len().saturating_sub(1) as f32;
    let fit = (room / wanted.iter().sum::<f32>().max(1.0)).min(1.0);
    let mut at = 0.0;
    let tabs = tabs
        .iter()
        .zip(wanted)
        .map(|(&t, want)| {
            let x = panel.x + pad + px(at);
            let r = Rect {
                x,
                y,
                w: panel.x + pad + px(at + want * fit) - x,
                h: px(TABS_H),
            };
            at += want * fit + TAB_GAP;
            (t, r)
        })
        .collect();
    y += px(TABS_H) + px(10.0);
    let filter = menu.filter_on.then(|| {
        let bar = Rect {
            x: panel.x + pad,
            y,
            w: w - 2 * pad,
            h: px(FILTER_H),
        };
        let gap = px(12.0);
        let reset_all_w = px(142.0);
        let reset_row_w = px(68.0);
        let changed_w = px(136.0);
        let clear_w = px(56.0);
        let reset_all = Rect { x: bar.right() - px(10.0) - reset_all_w, y: bar.y, w: reset_all_w, h: bar.h };
        let reset_row = Rect { x: reset_all.x - gap - reset_row_w, y: bar.y, w: reset_row_w, h: bar.h };
        let changed = Rect { x: reset_row.x - gap - changed_w, y: bar.y, w: changed_w, h: bar.h };
        let search_right = (changed.x - gap).max(bar.x + px(80.0));
        let clear = Rect { x: (search_right - clear_w).max(bar.x), y: bar.y, w: clear_w.min(search_right - bar.x), h: bar.h };
        let search = Rect { x: bar.x, y: bar.y, w: (search_right - bar.x).max(0), h: bar.h };
        y += bar.h + px(8.0);
        FilterBar { bar, search, clear, changed, reset_row, reset_all }
    });
    let banner = pending.then(|| {
        let r = Rect {
            x: panel.x + pad,
            y,
            w: w - 2 * pad,
            h: px(BANNER_H),
        };
        y += r.h + px(8.0);
        r
    });
    let footer = Rect {
        x: panel.x,
        y: panel.bottom() - px(FOOTER_H),
        w,
        h: px(FOOTER_H),
    };
    let about = Rect {
        x: panel.x + pad,
        y: footer.y - px(ABOUT_H),
        w: w - 2 * pad,
        h: px(ABOUT_H),
    };
    let list = Rect {
        x: panel.x + pad,
        y,
        w: w - 2 * pad,
        h: (about.y - px(6.0) - y).max(0),
    };
    let row_h = px(ROW_H);
    // Counted as full rows, so a page with section titles always fits.
    let visible = (list.h / row_h.max(1)).max(1) as usize;
    menu.follow(visible, rows);
    let mut top = list.y;
    let rows = (menu.scroll..rows.min(menu.scroll + visible))
        .map(|i| {
            let h = if heading(i) { px(HEADING_H) } else { row_h };
            let r = Rect {
                x: list.x,
                y: top,
                w: list.w,
                h,
            };
            top += h;
            (i, r)
        })
        .collect();
    Layout {
        s,
        window,
        panel,
        header,
        close,
        expert,
        tabs,
        filter,
        banner,
        list,
        about,
        rows,
        footer,
        visible,
        value_size: (VALUE_W, 36.0),
    }
}

/// The player view's sizes, in 1080-line pixels: everything about 1.6 times the full menu's.
pub mod player_size {
    pub const PANEL_W: f32 = 1240.0;
    /// Fixed, so switching tabs never resizes the window: the tallest tab fits.
    pub const PANEL_H: f32 = 920.0;
    pub const PAD: f32 = 40.0;
    pub const HEADER_H: f32 = 92.0;
    pub const TABS_H: f32 = 64.0;
    /// A tab's width per average letter of its 26 px title, plus padding.
    pub const TAB_LETTER_W: f32 = 14.0;
    pub const TAB_PAD_W: f32 = 44.0;
    pub const ROW_H: f32 = 106.0;
    /// The render readout's row: one line of text.
    pub const TEXT_ROW_H: f32 = 66.0;
    pub const RESTART_H: f32 = 52.0;
    pub const FOOTER_H: f32 = 66.0;
    pub const VALUE_W: f32 = 350.0;
    pub const VALUE_H: f32 = 52.0;
}

/// Lays the player view out for a `frame_w` x `frame_h` picture with `rows` on its current tab:
/// the tabs at the left with the Advanced entry at the right end, every row on one screen, and
/// the restart line (in `banner`) over the footer when a change waits for the next start.
pub fn player_layout(
    frame_w: i32,
    frame_h: i32,
    menu: &mut Menu,
    rows: &[super::player::Item],
    pending: bool,
) -> Layout {
    use player_size as p;
    let s = scale(frame_h);
    let px = |v: f32| (v * s).round() as i32;
    let shadow = px(SHADOW);
    let w = px(p::PANEL_W).min(frame_w - 2 * shadow).max(px(480.0));
    let h = px(p::PANEL_H).min(frame_h - 2 * shadow).max(px(320.0));
    let window = Rect { x: 0, y: 0, w: w + 2 * shadow, h: h + 2 * shadow };
    let panel = Rect { x: shadow, y: shadow, w, h };
    let pad = px(p::PAD);
    let header = Rect { x: panel.x, y: panel.y, w, h: px(p::HEADER_H) };
    let button = px(48.0);
    let close = Rect { x: panel.right() - pad - button, y: header.y + (header.h - button) / 2, w: button, h: button };
    let tabs_y = header.bottom() + px(8.0);
    let tab_w = |t: Tab| px(letters(t.title()) * p::TAB_LETTER_W + p::TAB_PAD_W);
    let mut x = panel.x + pad;
    let mut tabs: Vec<(Tab, Rect)> = Vec::new();
    for t in super::player::tabs() {
        let tw = tab_w(t);
        let at = if t == Tab::Player(super::player::ADVANCED) { panel.right() - pad - tw } else { x };
        tabs.push((t, Rect { x: at, y: tabs_y, w: tw, h: px(p::TABS_H) }));
        x += tw + px(8.0);
    }
    let footer = Rect { x: panel.x, y: panel.bottom() - px(p::FOOTER_H), w, h: px(p::FOOTER_H) };
    let banner = pending.then(|| Rect { x: panel.x + pad, y: footer.y - px(p::RESTART_H), w: w - 2 * pad, h: px(p::RESTART_H) });
    let list_y = tabs_y + px(p::TABS_H) + px(18.0);
    let list_bottom = banner.map_or(footer.y, |b| b.y) - px(8.0);
    let list = Rect { x: panel.x + pad, y: list_y, w: w - 2 * pad, h: (list_bottom - list_y).max(0) };
    menu.scroll = 0;
    let mut top = list.y;
    let rows: Vec<(usize, Rect)> = rows
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let rh = if *item == super::player::Item::Readout { px(p::TEXT_ROW_H) } else { px(p::ROW_H) };
            let r = Rect { x: list.x, y: top, w: list.w, h: rh };
            top += rh;
            (i, r)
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
        banner,
        list,
        about: Rect::default(),
        visible: rows.len(),
        rows,
        footer,
        value_size: (p::VALUE_W, p::VALUE_H),
    }
}

impl Layout {
    pub fn px(&self, v: f32) -> i32 {
        (v * self.s).round() as i32
    }

    /// A row's value control, at its right end.
    pub fn value(&self, row: Rect) -> Rect {
        let (w, h) = (self.px(self.value_size.0), self.px(self.value_size.1));
        Rect {
            x: row.right() - self.px(12.0) - w,
            y: row.y + (row.h - h) / 2,
            w,
            h,
        }
    }

    /// A row's apply-class badge, left of its value control.
    pub fn badge(&self, row: Rect) -> Rect {
        let v = self.value(row);
        let (w, h) = (self.px(BADGE_W), self.px(24.0));
        Rect {
            x: v.x - self.px(16.0) - w,
            y: row.y + (row.h - h) / 2,
            w,
            h,
        }
    }

    pub fn hit(&self, x: i32, y: i32) -> Option<Hit> {
        if self.close.contains(x, y) {
            return Some(Hit::Close);
        }
        if self.expert.contains(x, y) {
            return Some(Hit::Expert);
        }
        if let Some(&(t, _)) = self.tabs.iter().find(|(_, r)| r.contains(x, y)) {
            return Some(Hit::Tab(t));
        }
        if let Some(f) = self.filter {
            if f.reset_all.contains(x, y) {
                return Some(Hit::ResetAll);
            }
            if f.reset_row.contains(x, y) {
                return Some(Hit::ResetRow);
            }
            if f.changed.contains(x, y) {
                return Some(Hit::ChangedOnly);
            }
            if f.clear.contains(x, y) {
                return Some(Hit::ClearFilter);
            }
            if f.search.contains(x, y) {
                return Some(Hit::Search);
            }
        }
        let &(i, row) = self.rows.iter().find(|(_, r)| r.contains(x, y))?;
        let v = self.value(row);
        Some(if !v.contains(x, y) {
            Hit::Row(i)
        } else if x < v.x + v.w / 2 {
            Hit::ValueLeft(i)
        } else {
            Hit::ValueRight(i)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open() -> Menu {
        Menu {
            open: true,
            ..Menu::default()
        }
    }

    /// The tabs of the registry with the expert toggle on (the most there can be).
    fn tabs() -> Vec<Tab> {
        super::super::state::tabs(&super::super::model::Registry::default(), true)
    }

    /// Narrow titles get narrow tabs: "Fixes" is not as wide as five average letters, "Memory"
    /// is wider than six.
    #[test]
    fn tab_widths_follow_the_letters() {
        assert!(letters("Fixes") < 5.0 && letters("Memory") > 6.0);
        assert!(letters("Threads") < letters("Streaming"));
    }

    #[test]
    fn panel_scales_with_the_picture_and_fits() {
        for (fw, fh) in [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)] {
            let l = layout(fw, fh, &mut open(), &tabs(), 6, &|_| false, true);
            assert!(l.window.w <= fw && l.window.h <= fh, "{fw}x{fh}");
            assert!(l.footer.y >= l.list.bottom());
            assert!(
                l.tabs
                    .iter()
                    .all(|(_, r)| r.right() <= l.expert.x || r.y >= l.expert.bottom())
            );
            let last = l.tabs.last().unwrap().1;
            assert!(last.right() <= l.panel.right() - l.px(PAD), "{fw}x{fh}");
            assert!(l.tabs.iter().all(|(t, r)| r.w >= l.px(t.title().len() as f32 * 7.0)), "{fw}x{fh}: titles fit");
            let row = l.rows[0].1;
            assert!(l.badge(row).x > row.x + row.w / 3, "label room");
        }
        let small = layout(1920, 1080, &mut open(), &tabs(), 6, &|_| false, false);
        let big = layout(3840, 2160, &mut open(), &tabs(), 6, &|_| false, false);
        assert_eq!(big.panel.w, small.panel.w * 2);
        assert_eq!(big.visible, small.visible);
    }

    #[test]
    fn banner_takes_room_from_the_list() {
        let without = layout(1920, 1080, &mut open(), &tabs(), 30, &|_| false, false);
        let with = layout(1920, 1080, &mut open(), &tabs(), 30, &|_| false, true);
        assert!(with.banner.is_some() && without.banner.is_none());
        assert!(with.list.y > without.list.y);
        assert!(with.visible <= without.visible);
    }

    #[test]
    fn rows_scroll_to_the_selection() {
        let mut m = Menu {
            selected: 25,
            ..open()
        };
        let l = layout(1920, 1080, &mut m, &tabs(), 30, &|_| false, false);
        assert_eq!(l.rows.last().unwrap().0, 25);
        assert_eq!(l.rows.len(), l.visible);
        assert_eq!(m.scroll, 26 - l.visible);
    }

    #[test]
    fn hits() {
        let mut m = open();
        let l = layout(1920, 1080, &mut m, &tabs(), 4, &|_| false, false);
        let centre = |r: Rect| (r.x + r.w / 2, r.y + r.h / 2);
        let (x, y) = centre(l.close);
        assert_eq!(l.hit(x, y), Some(Hit::Close));
        let (x, y) = centre(l.expert);
        assert_eq!(l.hit(x, y), Some(Hit::Expert));
        let (x, y) = centre(l.tabs[1].1);
        assert_eq!(l.hit(x, y), Some(Hit::Tab(Tab::Group("Submission"))));
        let row = l.rows[2].1;
        assert_eq!(l.hit(row.x + 5, row.y + 5), Some(Hit::Row(2)));
        let v = l.value(row);
        assert_eq!(l.hit(v.x + 3, v.y + 3), Some(Hit::ValueLeft(2)));
        assert_eq!(l.hit(v.right() - 3, v.y + 3), Some(Hit::ValueRight(2)));
        assert_eq!(l.hit(0, 0), None, "the shadow hits nothing");
        let below = l.rows.last().unwrap().1.bottom() + 2;
        assert_eq!(l.hit(row.x + 5, below), None);
    }

    #[test]
    fn filter_bar_bounds_and_hits_fit_at_all_sizes() {
        for (fw, fh) in [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)] {
            for pending in [false, true] {
                let mut m = Menu { filter_on: true, ..open() };
                let l = layout(fw, fh, &mut m, &tabs(), 20, &|_| false, pending);
                let f = l.filter.expect("filter bar present");
                assert!(f.bar.x >= l.panel.x && f.bar.right() <= l.panel.right(), "{fw}x{fh}");
                assert!(f.bar.y >= l.tabs[0].1.bottom(), "{fw}x{fh}");
                assert!(f.bar.bottom() <= l.list.y, "{fw}x{fh}");
                assert!(f.search.right() <= f.changed.x, "{fw}x{fh}: search overlaps changed");
                assert!(f.changed.right() <= f.reset_row.x, "{fw}x{fh}: changed overlaps reset");
                assert!(f.reset_row.right() <= f.reset_all.x, "{fw}x{fh}: reset overlaps reset_all");
                assert!(f.reset_all.right() <= f.bar.right(), "{fw}x{fh}: reset_all past bar");
                assert!(l.visible >= 5, "{fw}x{fh}: visible={}", l.visible);
                assert!(l.about.bottom() <= l.footer.y, "{fw}x{fh}");
                let centre = |r: Rect| (r.x + r.w / 2, r.y + r.h / 2);
                assert_eq!(l.hit(f.search.x + 4, f.search.y + f.search.h / 2), Some(Hit::Search));
                assert_eq!(l.hit(centre(f.clear).0, centre(f.clear).1), Some(Hit::ClearFilter));
                assert_eq!(l.hit(centre(f.changed).0, centre(f.changed).1), Some(Hit::ChangedOnly));
                assert_eq!(l.hit(centre(f.reset_row).0, centre(f.reset_row).1), Some(Hit::ResetRow));
                assert_eq!(l.hit(centre(f.reset_all).0, centre(f.reset_all).1), Some(Hit::ResetAll));
            }
        }
    }
}

/// The plain trainer's sizes (`VICTORY_MOD_MENU_PLAYER=1`), in 1080-line pixels: the player
/// view's text and rows, a taller panel for the trainer's longer tabs, and a wider value column
/// for its read-outs.
pub mod trainer_size {
    pub const PANEL_H: f32 = 960.0;
    pub const VALUE_W: f32 = 500.0;
    /// The Set up tab's line over its rows: two lines of body text.
    pub const INTRO_H: f32 = 88.0;
}

/// Lays the plain trainer out: the player view's header, tabs, rows and footer, with `n` rows
/// on the current tab scrolled so the selection shows, under the Set up line when `intro`.
pub fn trainer_layout(frame_w: i32, frame_h: i32, menu: &mut Menu, tabs: &[Tab], n: usize, intro: bool) -> Layout {
    use player_size as p;
    let s = scale(frame_h);
    let px = |v: f32| (v * s).round() as i32;
    let shadow = px(SHADOW);
    let w = px(p::PANEL_W).min(frame_w - 2 * shadow).max(px(480.0));
    let h = px(trainer_size::PANEL_H).min(frame_h - 2 * shadow).max(px(320.0));
    let window = Rect { x: 0, y: 0, w: w + 2 * shadow, h: h + 2 * shadow };
    let panel = Rect { x: shadow, y: shadow, w, h };
    let pad = px(p::PAD);
    let header = Rect { x: panel.x, y: panel.y, w, h: px(p::HEADER_H) };
    let button = px(48.0);
    let close = Rect { x: panel.right() - pad - button, y: header.y + (header.h - button) / 2, w: button, h: button };
    let tabs_y = header.bottom() + px(8.0);
    let mut x = panel.x + pad;
    let tabs: Vec<(Tab, Rect)> = tabs
        .iter()
        .map(|&t| {
            let tw = px(letters(t.title()) * p::TAB_LETTER_W + p::TAB_PAD_W);
            let r = Rect { x, y: tabs_y, w: tw, h: px(p::TABS_H) };
            x += tw + px(8.0);
            (t, r)
        })
        .collect();
    let footer = Rect { x: panel.x, y: panel.bottom() - px(p::FOOTER_H), w, h: px(p::FOOTER_H) };
    let top = tabs_y + px(p::TABS_H) + px(18.0) + if intro { px(trainer_size::INTRO_H) } else { 0 };
    let list = Rect { x: panel.x + pad, y: top, w: w - 2 * pad, h: (footer.y - px(8.0) - top).max(0) };
    let row_h = px(p::ROW_H);
    let fit = (list.h / row_h.max(1)).max(1) as usize;
    let visible = fit.min(n);
    if menu.selected < menu.scroll {
        menu.scroll = menu.selected;
    } else if menu.selected >= menu.scroll + fit {
        menu.scroll = menu.selected + 1 - fit;
    }
    menu.scroll = menu.scroll.min(n.saturating_sub(fit));
    let rows = (menu.scroll..menu.scroll + visible)
        .enumerate()
        .map(|(k, i)| (i, Rect { x: list.x, y: list.y + k as i32 * row_h, w: list.w, h: row_h }))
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
        about: Rect::default(),
        visible,
        rows,
        footer,
        value_size: (trainer_size::VALUE_W, p::VALUE_H),
    }
}
