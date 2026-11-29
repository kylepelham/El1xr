//! (El1xr) Draws the menu into a premultiplied bitmap: GDI rasterises the glyphs (as the overlay
//! does), everything else is flat fills. Style per `planning/style.md`: a flat night-purple panel,
//! plain text for status and values, a quiet row background for the selection, section titles as
//! small capitals over a hairline, and the sunset accent only under the active tab and on the
//! focused value's arrows.

use windows_sys::Win32::Foundation::SIZE;
use windows_sys::Win32::Graphics::Gdi::*;

use super::layout::{ABOUT_LINES, FilterBar, Layout, Rect};
use super::model::{Apply, Info, Kind, MenuModel};
use super::state::{Menu, Row, changed_count, is_changed, selectable, shown};
use crate::pixels::Bitmap;

const PANEL: [u8; 3] = [0x16, 0x0d, 0x2b];
const RULE: [u8; 3] = [0x3a, 0x2d, 0x55];
const ROW_SEL: [u8; 3] = [0x25, 0x18, 0x40];
const BANNER: [u8; 3] = [0x1f, 0x14, 0x38];
const TEXT: [u8; 3] = [0xf4, 0xf0, 0xfa];
const SOFT: [u8; 3] = [0xd2, 0xca, 0xe2];
const DIM: [u8; 3] = [0x9a, 0x8f, 0xb4];
/// The one accent (sunset orange).
const ACCENT: [u8; 3] = [0xff, 0x8a, 0x3d];
/// Apply classes, as quiet text.
const LIVE: [u8; 3] = [0x8c, 0xc4, 0xab];
const RESTART: [u8; 3] = [0xd6, 0xa5, 0x7a];
const REBUILD: [u8; 3] = [0xc9, 0x8f, 0xab];

/// Font slots.
const TITLE: usize = 0;
const TAB: usize = 1;
const LABEL: usize = 2;
const HELP: usize = 3;
const VALUE: usize = 4;
const CAPS: usize = 5;
const SMALL: usize = 6;
/// The player view's slots (`super::player_draw`): about 1.6 times the full menu's sizes.
pub(super) const P_TITLE: usize = 7;
pub(super) const P_TAB: usize = 8;
pub(super) const P_LABEL: usize = 9;
pub(super) const P_BODY: usize = 10;
pub(super) const P_VALUE: usize = 11;
/// Face, size at 1080 lines, weight.
pub(super) const FONTS: [(&str, f32, i32); 12] = [
    ("Segoe UI", 26.0, 600),
    ("Segoe UI", 15.5, 600),
    ("Segoe UI", 16.5, 600),
    ("Segoe UI", 13.5, 400),
    ("Segoe UI", 15.5, 400),
    ("Segoe UI", 11.5, 600),
    ("Segoe UI", 13.0, 400),
    ("Segoe UI", 34.0, 600),
    ("Segoe UI", 26.0, 600),
    ("Segoe UI", 26.0, 600),
    ("Segoe UI", 22.0, 400),
    ("Segoe UI", 25.0, 600),
];

/// Signed distance from (x, y) to a `w` x `h` rectangle with corner radius `r` at the origin.
fn sdf(x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let (qx, qy) = (
        (x - w / 2.0).abs() - (w / 2.0 - r),
        (y - h / 2.0).abs() - (h / 2.0 - r),
    );
    (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r
}

/// A filled rectangle with corner radius `radius`, opacity `a`.
pub(super) fn fill(bm: &mut Bitmap, r: Rect, radius: f32, a: u32, rgb: [u8; 3]) {
    let radius = radius.min(r.w as f32 / 2.0).min(r.h as f32 / 2.0);
    for y in 0..r.h.max(0) {
        for x in 0..r.w.max(0) {
            let d = sdf(
                x as f32 + 0.5,
                y as f32 + 0.5,
                r.w as f32,
                r.h as f32,
                radius,
            );
            let c = (0.5 - d).clamp(0.0, 1.0);
            if c > 0.0 && r.x + x >= 0 && r.y + y >= 0 {
                bm.over(
                    (r.x + x) as usize,
                    (r.y + y) as usize,
                    rgb,
                    (c * a as f32 + 0.5) as u32,
                );
            }
        }
    }
}

/// A horizontal hairline.
pub(super) fn rule(bm: &mut Bitmap, l: &Layout, x: i32, y: i32, w: i32, rgb: [u8; 3]) {
    let h = l.s.round().max(1.0) as i32;
    fill(bm, Rect { x, y, w, h }, 0.0, 255, rgb);
}

/// The panel with a soft drop shadow; depends only on the layout's size, so it is drawn once
/// per picture size.
fn base(l: &Layout) -> Bitmap {
    let mut bm = Bitmap::new(l.window.w as usize, l.window.h as usize);
    let p = l.panel;
    let (radius, blur) = (l.px(6.0) as f32, (p.x as f32).max(1.0));
    for y in 0..l.window.h {
        for x in 0..l.window.w {
            let (fx, fy) = ((x - p.x) as f32 + 0.5, (y - p.y - l.px(4.0)) as f32 + 0.5);
            let d = sdf(fx, fy, p.w as f32, p.h as f32, radius);
            if d > 0.0 && d < blur {
                let k = 1.0 - d / blur;
                bm.over(x as usize, y as usize, [0, 0, 0], (90.0 * k * k) as u32);
            }
        }
    }
    fill(&mut bm, p, radius, 255, PANEL);
    let pad = l.list.x - p.x;
    rule(&mut bm, l, p.x + pad, l.header.bottom() - l.px(1.0), p.w - 2 * pad, RULE);
    bm
}

/// GDI as a glyph rasteriser: each run drawn white on black into a scratch DIB, its grey level
/// the coverage blended in the run's colour.
pub(super) struct Text {
    dc: HDC,
    fonts: Vec<HFONT>,
    pub(super) ascent: Vec<i32>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

impl Text {
    pub(super) fn new(s: f32) -> Option<Text> {
        // SAFETY: a memory DC compatible with the screen and plain font creations.
        let dc = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
        let fonts: Vec<HFONT> = FONTS
            .iter()
            .map(|&(face, px, weight)| {
                let face = wide(face);
                unsafe {
                    CreateFontW(
                        -(px * s).round() as i32,
                        0,
                        0,
                        0,
                        weight,
                        0,
                        0,
                        0,
                        1,
                        0,
                        0,
                        ANTIALIASED_QUALITY as u32,
                        0,
                        face.as_ptr(),
                    )
                }
            })
            .collect();
        let mut t = Text {
            dc,
            fonts,
            ascent: vec![0; FONTS.len()],
        };
        if dc.is_null() || t.fonts.iter().any(|f| f.is_null()) {
            return None;
        }
        for i in 0..FONTS.len() {
            // SAFETY: live DC and font; a plain struct filled by the call.
            unsafe {
                SelectObject(dc, t.fonts[i]);
                let mut tm = std::mem::zeroed::<TEXTMETRICW>();
                GetTextMetricsW(dc, &mut tm);
                t.ascent[i] = tm.tmAscent;
            }
        }
        Some(t)
    }

    pub(super) fn measure(&self, font: usize, text: &str) -> (i32, i32) {
        let t: Vec<u16> = text.encode_utf16().collect();
        let mut size = SIZE { cx: 0, cy: 0 };
        // SAFETY: live DC and font, a slice and its length.
        unsafe {
            SelectObject(self.dc, self.fonts[font]);
            GetTextExtentPoint32W(self.dc, t.as_ptr(), t.len() as i32, &mut size);
        }
        (size.cx, size.cy)
    }

    /// `text` in lines of whole words no wider than `width` (a longer word keeps a line of its own).
    pub(super) fn wrap(&self, font: usize, text: &str, width: i32) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        let mut line = String::new();
        for word in text.split_whitespace() {
            let longer = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if line.is_empty() || self.measure(font, &longer).0 <= width {
                line = longer;
            } else {
                lines.push(std::mem::replace(&mut line, word.to_string()));
            }
        }
        if !line.is_empty() {
            lines.push(line);
        }
        lines
    }

    /// `text` cut with an ellipsis to fit `width`.
    fn fit(&self, font: usize, text: &str, width: i32) -> String {
        if self.measure(font, text).0 <= width {
            return text.to_string();
        }
        let mut chars: Vec<char> = text.chars().collect();
        while !chars.is_empty() {
            chars.pop();
            let t: String = chars.iter().collect::<String>() + "\u{2026}";
            if self.measure(font, &t).0 <= width {
                return t;
            }
        }
        String::new()
    }

    /// Draws `text` with its top-left at (x, y).
    pub(super) fn draw(&self, bm: &mut Bitmap, font: usize, text: &str, x: i32, y: i32, rgb: [u8; 3]) {
        self.draw_with(bm, font, text, x, y, |_| rgb);
    }

    /// Draws `text` coloured by `colour(u)` (0..1 across the run).
    fn draw_with(
        &self,
        bm: &mut Bitmap,
        font: usize,
        text: &str,
        x: i32,
        y: i32,
        colour: impl Fn(f32) -> [u8; 3],
    ) {
        let t: Vec<u16> = text.encode_utf16().collect();
        let (w, h) = self.measure(font, text);
        let w = w + 2;
        if w <= 2 || h <= 0 {
            return;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [RGBQUAD {
                rgbBlue: 0,
                rgbGreen: 0,
                rgbRed: 0,
                rgbReserved: 0,
            }],
        };
        let mut bits = std::ptr::null_mut();
        // SAFETY: a zeroed DIB section of w x h x 4 bytes selected for the text, read after
        // GdiFlush, and freed here.
        unsafe {
            let dib = CreateDIBSection(
                self.dc,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            if dib.is_null() || bits.is_null() {
                return;
            }
            let old = SelectObject(self.dc, dib);
            SelectObject(self.dc, self.fonts[font]);
            SetBkMode(self.dc, TRANSPARENT as i32);
            SetTextColor(self.dc, 0x00ff_ffff);
            TextOutW(self.dc, 0, 0, t.as_ptr(), t.len() as i32);
            GdiFlush();
            let grey = std::slice::from_raw_parts(bits.cast::<u8>(), (w * h) as usize * 4);
            for col in 0..w {
                let rgb = colour(col as f32 / w as f32);
                for row in 0..h {
                    let (px, py) = (x + col, y + row);
                    let a = u32::from(grey[((row * w + col) * 4 + 1) as usize]);
                    if px >= 0 && py >= 0 && a > 0 {
                        bm.over(px as usize, py as usize, rgb, a);
                    }
                }
            }
            SelectObject(self.dc, old);
            DeleteObject(dib);
        }
    }

    /// Draws `text` centred vertically in `r`, at `x`.
    pub(super) fn mid(&self, bm: &mut Bitmap, font: usize, text: &str, x: i32, r: Rect, rgb: [u8; 3]) {
        let h = self.measure(font, text).1;
        self.draw(bm, font, text, x, r.y + (r.h - h) / 2, rgb);
    }

    /// Draws `text` centred in `r`.
    pub(super) fn centre(&self, bm: &mut Bitmap, font: usize, text: &str, r: Rect, rgb: [u8; 3]) {
        let w = self.measure(font, text).0;
        self.mid(bm, font, text, r.x + (r.w - w) / 2, r, rgb);
    }
}

impl Drop for Text {
    fn drop(&mut self) {
        // SAFETY: objects this value made.
        unsafe {
            for &f in &self.fonts {
                if !f.is_null() {
                    DeleteObject(f);
                }
            }
            if !self.dc.is_null() {
                DeleteDC(self.dc);
            }
        }
    }
}

/// The line under a setting's label: what it gives (`detail`), its short line ([`short`]) or its
/// help, then the switch's name for experts only (players read the label and the line).
pub(super) fn setting_line(info: &Info, model: &dyn MenuModel, expert: bool) -> String {
    let detail = model.readout(info.name).or_else(|| model.detail(info.name));
    let line = detail.as_deref().or_else(|| short(info.name)).unwrap_or(info.help);
    match (line, info.label == info.name) {
        (help, true) => help.to_string(),
        ("", false) if expert => info.name.to_string(),
        (help, false) if expert && !help.is_empty() => format!("{help}   {}", info.name),
        (help, false) => help.to_string(),
    }
}

/// A developer-tab setting's short line ([`super::short::SHORT`]).
fn short(name: &str) -> Option<&'static str> {
    super::short::line(name)
}

/// The selected row's whole description for the band under the list: a setting's full help
/// (its line when it has none) and its switch's name for experts, a preset's help.
pub(super) fn about(row: Row, model: &dyn MenuModel, expert: bool) -> String {
    match row {
        Row::Setting(i) => {
            let info = &model.infos()[i];
            let help = match info.help {
                "" => model.detail(info.name).unwrap_or_default(),
                help => help.to_string(),
            };
            let help = match model.readout(info.name) {
                Some(readout) => format!("{readout}. {help}"),
                None => help,
            };
            match (help.is_empty(), expert && info.label != info.name) {
                (_, false) => help,
                (true, true) => info.name.to_string(),
                (false, true) => format!("{help}   {}", info.name),
            }
        }
        Row::Preset(p) => model.presets()[p].help.to_string(),
        Row::Save => "Writes every changed value to the settings file; changes that apply at the next start are written as soon as they are made.".into(),
        Row::Undo => "Every setting changed while running back to its launch value.".into(),
        Row::Heading(_) => String::new(),
    }
}

/// Fonts and the panel background for one picture size, kept between redraws.
pub(super) struct Painter {
    key: (i32, f32, i32),
    pub(super) text: Text,
    pub(super) base: Bitmap,
}

impl Painter {
    pub(super) fn for_layout(cached: Option<Painter>, l: &Layout) -> Option<Painter> {
        let key = (l.window.w, l.s, l.px(l.value_size.0));
        match cached {
            Some(p) if p.key == key && p.base.h == l.window.h as usize => Some(p),
            _ => Some(Painter {
                key,
                text: Text::new(l.s)?,
                base: base(l),
            }),
        }
    }

    /// The menu as `menu`, `model` and `l` say, or nothing when it is closed.
    pub(super) fn paint(
        &self,
        l: &Layout,
        menu: &Menu,
        model: &dyn MenuModel,
        hover: Option<usize>,
    ) -> Option<Bitmap> {
        if !menu.open {
            return None;
        }
        if menu.player_view() {
            return Some(self.paint_player(l, menu, model, hover));
        }
        if model.plain() {
            return Some(self.paint_trainer(l, menu, model, hover));
        }
        let mut bm = Bitmap {
            w: self.base.w,
            h: self.base.h,
            px: self.base.px.clone(),
        };
        let t = &self.text;
        let px = |v: f32| l.px(v);
        let pad = px(28.0);
        // Header: the name, then what this is, on one baseline.
        let (nw, nh) = t.measure(TITLE, "El1xr");
        let ty = l.header.y + (l.header.h - nh) / 2;
        t.draw(&mut bm, TITLE, "El1xr", l.panel.x + pad, ty, TEXT);
        let sub_y = ty + t.ascent[TITLE] - t.ascent[TAB];
        t.draw(&mut bm, TAB, model.title(), l.panel.x + pad + nw + px(12.0), sub_y, DIM);
        // Expert switch and close, as plain text at the right.
        let e = l.expert;
        let state = if menu.expert { "ON" } else { "OFF" };
        let sw = t.measure(CAPS, state).0;
        t.mid(&mut bm, CAPS, state, e.right() - sw, e, if menu.expert { TEXT } else { DIM });
        let label = "EXPERT";
        let lw = t.measure(CAPS, label).0;
        t.mid(&mut bm, CAPS, label, e.right() - sw - px(8.0) - lw, e, DIM);
        // What the tags mean, ending before the expert switch when there is room.
        let sub_w = t.measure(TAB, model.title()).0;
        let room = (
            l.panel.x + pad + nw + px(12.0) + sub_w + px(40.0),
            e.right() - sw - px(8.0) - lw - px(40.0),
        );
        self.legend(&mut bm, l, Rect { x: room.0, y: e.y, w: room.1 - room.0, h: e.h });
        t.centre(&mut bm, TAB, "\u{2715}", l.close, SOFT);
        // Tabs: plain titles, the current one bright with the thin accent underline
        // (all dimmed while cross-tab filtering is active).
        let filtering = menu.is_filtering();
        for &(tab, r) in &l.tabs {
            let on = !filtering && tab == menu.tab;
            let title = tab.title();
            let w = t.measure(TAB, title).0;
            let x = r.x + (r.w - w) / 2;
            t.mid(&mut bm, TAB, title, x, r, if on { TEXT } else { DIM });
            if on {
                let line = Rect { x, y: r.bottom() - px(2.0), w, h: px(2.0).max(2) };
                fill(&mut bm, line, 0.0, 255, ACCENT);
            }
        }
        if let Some(f) = l.filter {
            let rows = menu.rows(model);
            let selected_changed = matches!(
                rows.get(menu.selected),
                Some(&Row::Setting(i)) if is_changed(model, &model.infos()[i])
            );
            self.filter_bar(&mut bm, l, f, menu, model, selected_changed);
        }
        // Restart notice: a flat band, a quiet label, the settings that wait with their new
        // values, and whether they reached the settings file.
        if let Some(b) = l.banner {
            let pending = model.pending_restart();
            fill(&mut bm, b, px(4.0) as f32, 255, BANNER);
            let labels: Vec<String> = pending
                .iter()
                .map(|&n| {
                    let info = victory_core::settings::info(n);
                    let label = info.map_or(n, |i| i.label);
                    let value = model.get(n).unwrap_or_default();
                    let value = info.map_or(value.clone(), |i| shown(n, i.kind, &value));
                    match model.apply_of(n) {
                        Apply::Retranslate => format!("{label}: {value} (shaders rebuilt)"),
                        _ => format!("{label}: {value}"),
                    }
                })
                .collect();
            let head = "RESTART TO APPLY";
            t.mid(&mut bm, CAPS, head, b.x + px(16.0), b, RESTART);
            let (kept, kept_rgb) = if menu.unsaved {
                ("NOT SAVED", RESTART)
            } else {
                ("SAVED", DIM)
            };
            let kw = t.measure(CAPS, kept).0;
            t.mid(&mut bm, CAPS, kept, b.right() - px(16.0) - kw, b, kept_rgb);
            let x = b.x + px(16.0) + t.measure(CAPS, head).0 + px(16.0);
            let list = t.fit(HELP, &labels.join(",  "), b.right() - px(32.0) - kw - x);
            t.mid(&mut bm, HELP, &list, x, b, SOFT);
        }
        // Rows: the selection (and the hovered row, fainter) on a quiet flat background.
        let rows = menu.rows(model);
        for &(i, r) in &l.rows {
            let selected = i == menu.selected;
            if (selected || hover == Some(i)) && selectable(&rows[i]) {
                let a = if selected { 255 } else { 110 };
                fill(&mut bm, r, px(4.0) as f32, a, ROW_SEL);
            }
            self.row(&mut bm, l, r, rows[i], model, selected, menu.expert);
        }
        if rows.is_empty() {
            let empty = if menu.is_filtering() {
                if menu.changed_only && menu.search.is_empty() {
                    "No changed settings"
                } else {
                    "No matching settings"
                }
            } else {
                "Nothing here yet"
            };
            t.centre(&mut bm, HELP, empty, l.list, DIM);
        }
        // Scroll position: a hairline track and a plain thumb.
        let n = rows.len();
        if n > l.visible {
            let track = Rect {
                x: l.list.right() + px(10.0),
                y: l.list.y,
                w: px(2.0).max(1),
                h: l.visible as i32 * px(60.0),
            };
            fill(&mut bm, track, 0.0, 255, RULE);
            let thumb = Rect {
                y: track.y + (track.h as usize * menu.scroll / n) as i32,
                h: (track.h as usize * l.visible / n) as i32,
                ..track
            };
            fill(&mut bm, thumb, 0.0, 255, DIM);
        }
        // The selected row's whole description, wrapped under the list.
        if let Some(&row) = rows.get(menu.selected) {
            let a = l.about;
            rule(&mut bm, l, a.x, a.y, a.w, RULE);
            let text = about(row, model, menu.expert);
            let line_h = t.measure(HELP, "Ag").1;
            let mut lines = t.wrap(HELP, &text, a.w);
            if lines.len() > ABOUT_LINES {
                let rest = lines.split_off(ABOUT_LINES - 1).join(" ");
                lines.push(t.fit(HELP, &rest, a.w));
            }
            for (k, line) in lines.iter().enumerate() {
                t.draw(&mut bm, HELP, line, a.x, a.y + px(10.0) + k as i32 * line_h, SOFT);
            }
        }
        // Footer: hints, then the last change's outcome at the right.
        let f = l.footer;
        rule(&mut bm, l, f.x + pad, f.y, f.w - 2 * pad, RULE);
        // Hints for the device last used: the control in the brighter text, what it does dimmer.
        let status = t.fit(SMALL, menu.status.as_deref().unwrap_or_default(), (f.w - 2 * pad) * 3 / 5);
        let sw = t.measure(SMALL, &status).0;
        let end = f.right() - pad - sw - px(24.0);
        let mut x = f.x + pad;
        for (control, what) in menu.hints.pairs() {
            let (cw, ww) = (t.measure(SMALL, &control).0, t.measure(SMALL, what).0);
            if x + cw + px(5.0) + ww > end {
                break;
            }
            t.mid(&mut bm, SMALL, &control, x, f, SOFT);
            t.mid(&mut bm, SMALL, what, x + cw + px(5.0), f, DIM);
            x += cw + px(5.0) + ww + px(16.0);
        }
        t.mid(&mut bm, SMALL, &status, f.right() - pad - sw, f, SOFT);
        Some(bm)
    }

    fn row(
        &self,
        bm: &mut Bitmap,
        l: &Layout,
        r: Rect,
        row: Row,
        model: &dyn MenuModel,
        selected: bool,
        expert: bool,
    ) {
        let t = &self.text;
        let px = |v: f32| l.px(v);
        let x = r.x + px(16.0);
        let (lh, hh) = (t.measure(LABEL, "Ag").1, t.measure(HELP, "Ag").1);
        let label_w = l.badge(r).x - px(16.0) - x;
        let (label, help) = match row {
            Row::Setting(i) => {
                let info = model.infos()[i];
                self.apply_class(bm, l.badge(r), model.apply_of(info.name));
                let value = model.get(info.name).unwrap_or_default();
                // Unset: what it stands for (the size, the mode), in the quieter colour.
                let (value, chosen) = match model.effective(info.name) {
                    Some(e) if value.is_empty() => (e, false),
                    _ => (value, true),
                };
                self.value(bm, l, l.value(r), info.name, info.kind, &value, selected, chosen);
                (info.label.to_string(), setting_line(&info, model, expert))
            }
            Row::Preset(p) => {
                let preset = model.presets()[p];
                self.action(bm, l.value(r), "APPLY", selected);
                (format!("{} preset", preset.name), preset.help.to_string())
            }
            Row::Save => {
                self.action(bm, l.value(r), "SAVE", selected);
                let help = match victory_core::settings::file_path() {
                    Some(path) => format!("Write the changed values to {}", short_path(&path)),
                    None => "No settings file in this run (VICTORY_SETTINGS_FILE=none)".into(),
                };
                ("Save settings".into(), help)
            }
            Row::Undo => {
                self.action(bm, l.value(r), "UNDO", selected);
                (
                    "Undo changes".into(),
                    "Every setting changed while running back to its launch value.".into(),
                )
            }
            Row::Heading(title) => {
                let title = title.to_uppercase();
                let h = t.measure(CAPS, &title).1;
                let line_y = r.bottom() - px(6.0);
                t.draw(bm, CAPS, &title, x, line_y - px(5.0) - h, SOFT);
                rule(bm, l, x, line_y, r.right() - px(12.0) - x, RULE);
                return;
            }
        };
        // A row without help has its label centred.
        let hh = if help.is_empty() { 0 } else { hh };
        let top = r.y + (r.h - lh - hh) / 2;
        t.draw(
            bm,
            LABEL,
            &t.fit(LABEL, &label, label_w),
            x,
            top,
            if selected { TEXT } else { SOFT },
        );
        t.draw(bm, HELP, &t.fit(HELP, &help, label_w), x, top + lh, DIM);
    }

    /// Flat search / Changed only / Reset / Reset all bar (`VICTORY_MENU_FILTER=1`).
    /// No pills, no left accent borders: plain text, hairlines, and the thin sunset
    /// underline only on active search, active Changed only, or armed Reset all.
    fn filter_bar(
        &self,
        bm: &mut Bitmap,
        l: &Layout,
        f: FilterBar,
        menu: &Menu,
        model: &dyn MenuModel,
        selected_changed: bool,
    ) {
        let t = &self.text;
        let px = |v: f32| l.px(v);
        fill(bm, f.bar, 0.0, 255, BANNER);
        let sx = f.search.x + px(14.0);
        let show_clear = !menu.search.is_empty() || menu.changed_only;
        let text_room = (if show_clear { f.clear.x } else { f.search.right() } - sx - px(10.0)).max(0);
        if menu.search.is_empty() && !menu.search_active {
            let hint = match menu.hints.device {
                super::input::Device::Keys => "/  Search settings...",
                super::input::Device::Pad => "Y  Search settings...",
            };
            t.mid(bm, HELP, &t.fit(HELP, hint, text_room), sx, f.search, DIM);
        } else {
            let shown = t.fit(HELP, &menu.search, text_room);
            t.mid(bm, HELP, &shown, sx, f.search, TEXT);
            if menu.search_active {
                let tw = t.measure(HELP, &shown).0;
                let ch = t.measure(HELP, "Ag").1;
                let caret = Rect {
                    x: sx + tw + px(2.0),
                    y: f.search.y + (f.search.h - ch) / 2,
                    w: px(2.0).max(1),
                    h: ch,
                };
                fill(bm, caret, 0.0, 255, ACCENT);
                let line = Rect {
                    x: f.search.x,
                    y: f.search.bottom() - px(2.0).max(2),
                    w: f.search.w,
                    h: px(2.0).max(2),
                };
                fill(bm, line, 0.0, 255, ACCENT);
            }
        }
        if show_clear {
            t.centre(bm, CAPS, "CLEAR", f.clear, DIM);
        }
        // Quiet vertical hairline between search and the right-hand toggles.
        let div_h = px(20.0);
        fill(
            bm,
            Rect {
                x: f.changed.x - px(6.0),
                y: f.bar.y + (f.bar.h - div_h) / 2,
                w: l.s.round().max(1.0) as i32,
                h: div_h,
            },
            0.0,
            255,
            RULE,
        );
        let n = changed_count(model, menu.expert);
        let changed_label = format!("CHANGED ({n})");
        let changed_rgb = if menu.changed_only {
            TEXT
        } else if n > 0 {
            SOFT
        } else {
            DIM
        };
        t.centre(bm, CAPS, &changed_label, f.changed, changed_rgb);
        if menu.changed_only {
            let w = t.measure(CAPS, &changed_label).0;
            let line = Rect {
                x: f.changed.x + (f.changed.w - w) / 2,
                y: f.changed.bottom() - px(2.0).max(2),
                w,
                h: px(2.0).max(2),
            };
            fill(bm, line, 0.0, 255, ACCENT);
        }
        t.centre(bm, CAPS, "RESET", f.reset_row, if selected_changed { SOFT } else { DIM });
        let (all_label, all_rgb) = if menu.reset_confirm {
            ("CONFIRM RESET", ACCENT)
        } else if n > 0 {
            ("RESET ALL", SOFT)
        } else {
            ("RESET ALL", DIM)
        };
        t.centre(bm, CAPS, all_label, f.reset_all, all_rgb);
        if menu.reset_confirm {
            let w = t.measure(CAPS, all_label).0;
            let line = Rect {
                x: f.reset_all.x + (f.reset_all.w - w) / 2,
                y: f.reset_all.bottom() - px(2.0).max(2),
                w,
                h: px(2.0).max(2),
            };
            fill(bm, line, 0.0, 255, ACCENT);
        }
    }

    /// The apply class as small capitals, left-aligned in its column.
    /// The tags and when each change applies, right-aligned in `r`; nothing if it does not fit.
    fn legend(&self, bm: &mut Bitmap, l: &Layout, r: Rect) {
        let t = &self.text;
        let parts = [
            ("LIVE", LIVE, "now"),
            ("RESTART", RESTART, "next launch"),
            ("REBUILD", REBUILD, "next launch, shaders rebuilt"),
        ];
        let (gap, space) = (l.px(22.0), l.px(6.0));
        let width = |(tag, _, when): &(&str, [u8; 3], &str)| t.measure(CAPS, tag).0 + space + t.measure(SMALL, when).0;
        let total: i32 = parts.iter().map(width).sum::<i32>() + gap * (parts.len() as i32 - 1);
        if total > r.w {
            return;
        }
        let mut x = r.right() - total;
        for part in &parts {
            let (tag, rgb, when) = *part;
            t.mid(bm, CAPS, tag, x, r, rgb);
            t.mid(bm, SMALL, when, x + t.measure(CAPS, tag).0 + space, r, DIM);
            x += width(part) + gap;
        }
    }

    fn apply_class(&self, bm: &mut Bitmap, b: Rect, apply: Apply) {
        let (text, rgb) = match apply {
            Apply::Live => ("LIVE", LIVE),
            Apply::Restart => ("RESTART", RESTART),
            Apply::Retranslate => ("REBUILD", REBUILD),
        };
        self.text.mid(bm, CAPS, text, b.x, b, rgb);
    }

    /// A row's action, as small capitals right-aligned in the value column.
    fn action(&self, bm: &mut Bitmap, v: Rect, text: &str, selected: bool) {
        let w = self.text.measure(CAPS, text).0;
        let rgb = if selected { ACCENT } else { SOFT };
        self.text.mid(bm, CAPS, text, v.right() - w, v, rgb);
    }

    /// A value as plain text between small arrows (accent on the focused row), right-aligned in
    /// the value column; free text without arrows.
    #[allow(clippy::too_many_arguments)]
    fn value(
        &self,
        bm: &mut Bitmap,
        l: &Layout,
        v: Rect,
        name: &str,
        kind: Kind,
        value: &str,
        selected: bool,
        chosen: bool,
    ) {
        let t = &self.text;
        let s = shown(name, kind, value);
        if kind == Kind::Text {
            let s = t.fit(SMALL, &s, v.w);
            let w = t.measure(SMALL, &s).0;
            t.mid(bm, SMALL, &s, v.right() - w, v, SOFT);
            return;
        }
        let (left, right) = ("\u{2039}", "\u{203a}");
        let arrow = if selected { ACCENT } else { DIM };
        let rw = t.measure(VALUE, right).0;
        t.mid(bm, VALUE, right, v.right() - rw, v, arrow);
        t.mid(bm, VALUE, left, v.x + l.px(76.0), v, arrow);
        let off = (kind == Kind::Bool && value != "1") || !chosen;
        let inner = Rect { x: v.x + l.px(76.0), w: v.right() - rw - v.x - l.px(76.0), ..v };
        let s = t.fit(VALUE, &s, inner.w - l.px(32.0));
        t.centre(bm, VALUE, &s, inner, if off { DIM } else { TEXT });
    }
}

/// `path` with the user's local data folder written as `%LOCALAPPDATA%`.
fn short_path(path: &std::path::Path) -> String {
    let full = path.display().to_string();
    match std::env::var("LOCALAPPDATA") {
        Ok(base) if !base.is_empty() && full.starts_with(&base) => {
            format!("%LOCALAPPDATA%{}", &full[base.len()..])
        }
        _ => full,
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::{Registry, registry_lock};
    use super::super::state::{rows, tabs};
    use super::*;

    /// What would be cut at `w` x `h` on every tab, the expert one too: a label wider than its
    /// room, a listed setting's line wider than its room, and a description longer than the band
    /// under the list.
    fn cut(w: i32, h: i32) -> Vec<String> {
        cut_in(&Registry::default(), w, h)
    }

    fn cut_in(model: &dyn MenuModel, w: i32, h: i32) -> Vec<String> {
        let mut menu = Menu::default();
        let all = tabs(model, true);
        let l = super::super::layout::layout(w, h, &mut menu, &all, 6, &|_| false, false);
        let text = Text::new(l.s).expect("fonts");
        let r = l.rows[0].1;
        let x = r.x + l.px(16.0);
        let room = l.badge(r).x - l.px(16.0) - x;
        let mut cut = Vec::new();
        for tab in all {
            for row in rows(model, tab, true) {
                let name = match row {
                    Row::Setting(i) => model.infos()[i].name.to_string(),
                    Row::Preset(p) => model.presets()[p].name.to_string(),
                    _ => format!("{row:?}"),
                };
                let mut wide = |font: usize, what: &str, s: &str, room: i32| {
                    let px = text.measure(font, s).0;
                    if px > room {
                        cut.push(format!("{w}x{h} {} {name} {what} +{}px: {s}", tab.title(), px - room));
                    }
                };
                if let Row::Setting(i) = row {
                    let info = &model.infos()[i];
                    wide(LABEL, "label", info.label, room);
                    if !info.expert {
                        wide(HELP, "line", &setting_line(info, model, false), room);
                    }
                }
                for expert in [false, true] {
                    let lines = text.wrap(HELP, &about(row, model, expert), l.about.w);
                    if lines.len() > ABOUT_LINES {
                        cut.push(format!("{w}x{h} {} {name} about: {} lines", tab.title(), lines.len()));
                    }
                }
            }
        }
        // Check every Ray Tracing mode + cache status variant fits its Display row.
        use victory_core::settings::ray_tracing::Mode;
        for mode in [Mode::Off, Mode::Console, Mode::Native] {
            for native_ok in [false, true] {
                for status in [crate::rt_cache::Status::Warm, crate::rt_cache::Status::Cold, crate::rt_cache::Status::Unknown] {
                    let line = super::super::display::ray_tracing_line_for(mode, native_ok, status);
                    let px = text.measure(HELP, &line).0;
                    if px > room {
                        cut.push(format!("{w}x{h} Display VICTORY_RAY_TRACING ({mode:?},{native_ok},{status:?}) +{}px: {line}", px - room));
                    }
                }
            }
        }
        // Check every render readout (VICTORY_MENU_RENDER_INFO=1) fits its row, and the band with
        // the row's help after it.
        let resolutions = std::iter::once("").chain(victory_core::render_plan::RESOLUTIONS.iter().copied());
        for resolution in resolutions {
            for upscale in ["", "off", "stretch", "dlss"] {
                for quality in std::iter::once("").chain(victory_core::render_plan::QUALITIES.iter().copied()) {
                    for native_default in ["0", "1"] {
                        let get = |n: &str| {
                            match n {
                                "VICTORY_RESOLUTION" => resolution,
                                "VICTORY_UPSCALE" => upscale,
                                "VICTORY_UPSCALE_QUALITY" => quality,
                                "VICTORY_NATIVE_DEFAULT" => native_default,
                                _ => "",
                            }
                            .to_string()
                            .into()
                        };
                        for name in ["VICTORY_RESOLUTION", "VICTORY_UPSCALE", "VICTORY_UPSCALE_QUALITY"] {
                            let line = super::super::display::readout_line(name, get, || Some((2560, 1440))).unwrap();
                            let px = text.measure(HELP, &line).0;
                            if px > room {
                                cut.push(format!("{w}x{h} Display {name} readout +{}px: {line}", px - room));
                            }
                            let help = victory_core::settings::info(name).unwrap().help;
                            let band = text.wrap(HELP, &format!("{line}. {help}   {name}"), l.about.w);
                            if band.len() > ABOUT_LINES {
                                cut.push(format!("{w}x{h} Display {name} readout about: {} lines", band.len()));
                            }
                        }
                    }
                }
            }
        }
        // Check every filter bar label fits its rect at this size.
        let mut fm = Menu { filter_on: true, ..Menu::default() };
        let fl = super::super::layout::layout(w, h, &mut fm, &tabs(model, true), 6, &|_| false, true);
        let f = fl.filter.expect("filter bar");
        for (what, font, label, rect) in [
            ("changed", CAPS, "CHANGED (999)", f.changed),
            ("reset_row", CAPS, "RESET", f.reset_row),
            ("reset_all", CAPS, "RESET ALL", f.reset_all),
            ("confirm_reset", CAPS, "CONFIRM RESET", f.reset_all),
            ("clear", CAPS, "CLEAR", f.clear),
            ("search_keys", HELP, "/  Search settings...", f.search),
            ("search_pad", HELP, "Y  Search settings...", f.search),
        ] {
            let px = text.measure(font, label).0;
            if px > rect.w - fl.px(4.0) {
                cut.push(format!("{w}x{h} FilterBar {what} +{}px: {label}", px - (rect.w - fl.px(4.0))));
            }
        }
        cut
    }

    /// The player view at `w` x `h`: every tab in one screen with no scrolling, and every label,
    /// sentence, value, readout, tab title, the restart line and the hints within their room.
    fn player_cut(w: i32, h: i32) -> Vec<String> {
        use super::super::player::{self, Item};
        use super::super::player_draw::{ARROW_ROOM, INSET, hints_width, text_room, value_room};
        let mut cut = Vec::new();
        let mut menu = Menu { open: true, player: true, ..Menu::default() };
        let get_of = |upscale: &'static str| move |n: &str| (n == "VICTORY_UPSCALE").then(|| upscale.to_string());
        let mut text: Option<Text> = None;
        let natives = [Some((1920, 1080)), Some((2560, 1440)), Some((3840, 2160)), None];
        for tab in 0..player::TITLES.len() as u8 {
            for upscale in ["off", "stretch", "dlss"] {
                let get = get_of(upscale);
                let rows = player::rows(tab, &get);
                let l = super::super::layout::player_layout(w, h, &mut menu, &rows, true);
                let t = text.get_or_insert_with(|| Text::new(l.s).expect("fonts"));
                let size = |font: usize| (FONTS[font].1 * l.s).round() as i32;
                if size(P_BODY) < (22.0 * h as f32 / 1080.0).floor() as i32 {
                    cut.push(format!("{w}x{h} player body text {} px", size(P_BODY)));
                }
                if l.window.w > w || l.window.h > h {
                    cut.push(format!("{w}x{h} player window {}x{}", l.window.w, l.window.h));
                }
                if let Some(&(_, last)) = l.rows.last()
                    && last.bottom() > l.list.bottom()
                {
                    cut.push(format!("{w}x{h} player tab {tab} ({upscale}) scrolls by {}px", last.bottom() - l.list.bottom()));
                }
                for &(i, r) in &l.rows {
                    let item = rows[i];
                    let room = text_room(&l, r, item);
                    let texts: Vec<String> = if item == Item::Readout {
                        let mut v = Vec::new();
                        for native in natives {
                            for &res in std::iter::once(&"").chain(victory_core::render_plan::RESOLUTIONS) {
                                for &q in std::iter::once(&"").chain(victory_core::render_plan::QUALITIES) {
                                    for nd in ["0", "1"] {
                                        let get = |n: &str| match n {
                                            "VICTORY_UPSCALE" => Some(upscale.to_string()),
                                            "VICTORY_RESOLUTION" => Some(res.to_string()),
                                            "VICTORY_UPSCALE_QUALITY" => Some(q.to_string()),
                                            "VICTORY_NATIVE_DEFAULT" => Some(nd.to_string()),
                                            _ => None,
                                        };
                                        v.push(player::readout(&get, native, None));
                                        for started in natives.into_iter().flatten() {
                                            v.push(player::readout(&get, native, Some(started)));
                                        }
                                    }
                                }
                            }
                        }
                        v
                    } else {
                        std::iter::once(item.label()).chain(item.sentences()).map(str::to_string).collect()
                    };
                    for (k, s) in texts.iter().enumerate() {
                        let font = if item != Item::Readout && k == 0 { P_LABEL } else { P_BODY };
                        let px = t.measure(font, s).0;
                        if px > room {
                            cut.push(format!("{w}x{h} player {item:?} +{}px: {s}", px - room));
                        }
                    }
                    // The label with "restart needed" beside it, as a restart-only row shows it.
                    if item != Item::Readout {
                        let px = t.measure(P_LABEL, item.label()).0 + l.px(12.0)
                            + t.measure(P_BODY, super::super::player_draw::RESTART_NEEDED).0;
                        if px > room {
                            cut.push(format!("{w}x{h} player {item:?} label + restart needed +{}px", px - room));
                        }
                    }
                    if r.h < t.measure(P_LABEL, "Ag").1 + t.measure(P_BODY, "Ag").1 + l.px(8.0) && item != Item::Readout {
                        cut.push(format!("{w}x{h} player {item:?} row too short"));
                    }
                    let vroom = value_room(&l, r);
                    for native in natives {
                        for v in player::all_values(item, native) {
                            let px = t.measure(P_VALUE, &v).0;
                            if px > vroom {
                                cut.push(format!("{w}x{h} player {item:?} value +{}px: {v}", px - vroom));
                            }
                        }
                    }
                    if t.measure(P_VALUE, "\u{203a}").0 > l.px(ARROW_ROOM) {
                        cut.push(format!("{w}x{h} player arrows wider than their room"));
                    }
                }
                for pair in l.tabs.windows(2) {
                    if pair[0].1.right() > pair[1].1.x {
                        cut.push(format!("{w}x{h} player tabs {} and {} overlap", pair[0].0.title(), pair[1].0.title()));
                    }
                }
                for &(tab, r) in &l.tabs {
                    if t.measure(P_TAB, tab.title()).0 > r.w - l.px(8.0) {
                        cut.push(format!("{w}x{h} player tab {}", tab.title()));
                    }
                }
                let all: Vec<&str> = [Item::Resolution, Item::Upscaling, Item::Quality, Item::Sharpness, Item::RayTracing, Item::FrameGen, Item::Overlay, Item::ReportKey]
                    .iter()
                    .flat_map(|i| i.names().iter().copied())
                    .chain(["VICTORY_CACHE_DIR"])
                    .collect();
                let line = player::restart_line(&all).unwrap();
                let b = l.banner.expect("restart line laid out");
                let px = t.measure(P_BODY, &line).0;
                if px > b.w - 2 * l.px(INSET) {
                    cut.push(format!("{w}x{h} player restart line +{}px: {line}", px - (b.w - 2 * l.px(INSET))));
                }
                for device in [super::super::input::Device::Keys, super::super::input::Device::Pad] {
                    let pairs = player::hints(device, "F9");
                    let room = l.footer.w - 2 * (l.list.x - l.panel.x) - 2 * l.px(INSET);
                    if hints_width(t, &l, &pairs) > room {
                        cut.push(format!("{w}x{h} player hints {device:?} +{}px", hints_width(t, &l, &pairs) - room));
                    }
                }
                let header = t.measure(P_TITLE, "El1xr").0 + l.px(16.0) + t.measure(P_TAB, "Settings").0;
                if l.panel.x + (l.list.x - l.panel.x) + header > l.close.x {
                    cut.push(format!("{w}x{h} player header"));
                }
            }
        }
        cut
    }

    #[test]
    fn nothing_is_cut_at_1080_or_1440() {
        let _lock = registry_lock();
        let player: Vec<String> =
            [(1920, 1080), (2560, 1440), (3840, 2160)].iter().flat_map(|&(w, h)| player_cut(w, h)).collect();
        assert!(player.is_empty(), "{} cut in the player view:\n{}", player.len(), player.join("\n"));
        let cut: Vec<String> = [(1920, 1080), (2560, 1440)].iter().flat_map(|&(w, h)| cut(w, h)).collect();
        assert!(
            cut.is_empty(),
            "{} cut (a listed setting's row line: give it a line in menu/short.rs; a description: \
             shorten the registry help to {ABOUT_LINES} lines):\n{}",
            cut.len(),
            cut.join("\n")
        );
    }

    /// The plain trainer (`VICTORY_MOD_MENU_PLAYER=1`) at `w` x `h`: body text of the player
    /// view, every label (with its untested word), sentence, value (at most two lines in its
    /// column), tab, the Set up line and the hints within their room.
    fn trainer_plain_cut(model: &dyn MenuModel, w: i32, h: i32) -> Vec<String> {
        use super::super::layout::trainer_size;
        use super::super::trainer_draw::{INSET, UNTESTED, hints, text_room, value_lines, value_of};
        use super::super::trainer_view::{SET_UP, SET_UP_LINE, plain_value};
        let mut cut = Vec::new();
        let mut menu = Menu { open: true, plain: true, ..Menu::default() };
        let all_tabs = tabs(model, false);
        let mut text: Option<Text> = None;
        for &tab in &all_tabs {
            menu.tab = tab;
            let n = rows(model, tab, false).len();
            let l = super::super::layout::trainer_layout(w, h, &mut menu, &all_tabs, n, tab == super::super::state::Tab::Group(SET_UP));
            let t = text.get_or_insert_with(|| Text::new(l.s).expect("fonts"));
            if (FONTS[P_BODY].1 * l.s).round() < (22.0 * h as f32 / 1080.0).floor() {
                cut.push(format!("{w}x{h} trainer body text"));
            }
            if l.window.w > w || l.window.h > h {
                cut.push(format!("{w}x{h} trainer window {}x{}", l.window.w, l.window.h));
            }
            if let Some(&(_, last)) = l.tabs.last()
                && last.right() > l.panel.right() - (l.list.x - l.panel.x)
            {
                cut.push(format!("{w}x{h} trainer tabs run past the panel by {}px", last.right() - l.panel.right()));
            }
            let Some(&(_, r)) = l.rows.first() else {
                cut.push(format!("{w}x{h} trainer {} has no rows", tab.title()));
                continue;
            };
            let room = text_room(&l, r);
            for row in rows(model, tab, false) {
                let Row::Setting(i) = row else { continue };
                let info = model.infos()[i];
                let lw = t.measure(P_LABEL, info.label).0
                    + if model.untested(info.name) { l.px(12.0) + t.measure(P_BODY, UNTESTED).0 } else { 0 };
                if lw > room {
                    cut.push(format!("{w}x{h} trainer {} label +{}px", info.name, lw - room));
                }
                if t.measure(P_BODY, info.help).0 > room {
                    cut.push(format!("{w}x{h} trainer {} sentence +{}px: {}", info.name, t.measure(P_BODY, info.help).0 - room, info.help));
                }
                let mut values = vec![value_of(model, info.name, info.kind)];
                if let Kind::Choice(choices) = info.kind {
                    values.extend(choices.iter().map(|c| plain_value(info.name, &shown(info.name, info.kind, c))));
                }
                for v in values {
                    let lines = value_lines(t, &l, &v);
                    let col = l.px(l.value_size.0);
                    if lines.len() > 2 || lines.iter().any(|x| t.measure(P_VALUE, x).0 > col) {
                        cut.push(format!("{w}x{h} trainer {} value: {v}", info.name));
                    }
                }
            }
            if tab == super::super::state::Tab::Group(SET_UP) {
                let lines = t.wrap(P_BODY, SET_UP_LINE, l.list.w - 2 * l.px(INSET));
                let tall = lines.len() as i32 * (t.measure(P_BODY, "Ag").1 + l.px(2.0)) + l.px(22.0);
                if tall > l.px(trainer_size::INTRO_H) + l.px(18.0) {
                    cut.push(format!("{w}x{h} trainer Set up line: {} lines", lines.len()));
                }
            }
            for device in [super::super::input::Device::Keys, super::super::input::Device::Pad] {
                menu.hints.device = device;
                let pairs = hints(&menu);
                let width: i32 = pairs.iter().map(|(c, wd)| t.measure(P_BODY, c).0 + l.px(8.0) + t.measure(P_BODY, wd).0).sum::<i32>()
                    + l.px(28.0) * (pairs.len() as i32 - 1);
                let room = l.footer.w - 2 * (l.list.x - l.panel.x) - 2 * l.px(INSET);
                if width > room {
                    cut.push(format!("{w}x{h} trainer hints {device:?} +{}px", width - room));
                }
            }
        }
        // Values the trainer prints at run time, as shown.
        let l = super::super::layout::trainer_layout(w, h, &mut menu, &all_tabs, 1, false);
        let t = text.as_ref().unwrap();
        for (name, raw) in [
            ("MOD_VEHICLE_MODEL", "0x1a2b3c4d (128/1340)"),
            ("MOD_VEHICLE_MODEL", "1340 models: press to pick (else the found one)"),
            ("MOD_VEHICLE_SPAWN", "vehicle spawned 0x1a2b3c4d 00000000000000010000000000000002 at 1.0 2.0 3.0 (0.4 m from the spot)"),
            ("MOD_VEHICLE_SPAWN", "vehicle spawn failed: no entity read back after 120 ticks"),
            ("MOD_WORKING", "17 of 38 confirmed in game; the rest say (unverified)"),
            ("MOD_PLAYER_COORDS", "-1234.5 -2345.6 123.4"),
            ("MOD_TP_SAVE_1", "-1234.5 -2345.6 123.4"),
            ("MOD_FIND_ALL", "invincible (6/6)"),
            ("MOD_FIND_STATS", "ped 12/40 0x00000000deadbeef; player 3/12 waiting for the getter to read back"),
            ("MOD_TP_LAST", "tp goto 2: -1234.5 -2345.6 123.4 (0.3 m from the spot) through 0x00000000deadbeef"),
        ] {
            let v = plain_value(name, raw);
            let lines = value_lines(t, &l, &v);
            if lines.len() > 2 || v.contains("0x") {
                cut.push(format!("{w}x{h} trainer {name} value: {v}"));
            }
        }
        cut
    }

    #[test]
    fn nothing_in_the_plain_trainer_is_cut_at_1080_1440_or_4k() {
        use crate::modmenu::model::{OPTIONS, Trainer};
        let _lock = registry_lock();
        struct Off;
        impl Drop for Off {
            fn drop(&mut self) {
                let _ = victory_core::settings::set("VICTORY_MOD_MENU_PLAYER", "");
            }
        }
        let _off = Off;
        victory_core::settings::set("VICTORY_MOD_MENU_PLAYER", "1").unwrap();
        let model = super::super::trainer_view::Plain::new(Box::new(Trainer::new(OPTIONS, Box::leak(Box::default()))));
        let cut: Vec<String> = [(1920, 1080), (2560, 1440), (3840, 2160)]
            .iter()
            .flat_map(|&(w, h)| trainer_plain_cut(&model, w, h))
            .collect();
        assert!(cut.is_empty(), "{} cut in the plain trainer:\n{}", cut.len(), cut.join("\n"));
    }

    #[test]
    fn nothing_in_the_trainer_is_cut_at_1080_or_1440() {
        use crate::modmenu::model::{OPTIONS, Trainer};
        let trainer = Trainer::new(OPTIONS, Box::leak(Box::default()));
        let cut: Vec<String> =
            [(1920, 1080), (2560, 1440)].iter().flat_map(|&(w, h)| cut_in(&trainer, w, h)).collect();
        assert!(cut.is_empty(), "{} cut in the trainer:\n{}", cut.len(), cut.join("\n"));
    }

    #[test]
    fn wrapping_keeps_whole_words_within_the_width() {
        let text = Text::new(1.0).expect("fonts");
        let s = "the selected row's whole description, wrapped under the list in whole words";
        let width = text.measure(HELP, "the selected row's whole").0;
        let lines = text.wrap(HELP, s, width);
        assert!(lines.len() > 2);
        assert_eq!(lines.join(" "), s);
        assert!(lines.iter().all(|l| text.measure(HELP, l).0 <= width), "{lines:?}");
        assert!(text.wrap(HELP, "", width).is_empty());
    }
}
