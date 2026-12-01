//! (hotswap #457) The shell ABI between the game (victory-gpu `hot_menu`, the shell) and a hot
//! menu DLL (`victory-menu-hot`), which the running title loads anew on each rebuild.
//!
//! Each time the menu paints, the shell calls the DLL's [`EXPORT_FRAME`] with an [`Input`] (what
//! the menu shows and the player presses) and the state the previous call handed back (from this
//! DLL or the one before it: state survives a reload). The DLL answers a [`Frame`]: a draw list
//! the shell lays over the menu ([`Item`]), native calls it asks for (the trainer's `call=` form,
//! run on the game thread by the shell, never by the DLL), and its new state. The DLL holds no
//! pointer into the process and calls nothing in it; everything crosses as bytes.

/// The layout of [`Input`] and [`Frame`]: a DLL of another one is not loaded.
pub const ABI: u32 = 3;

pub const EXPORT_ABI: &str = "victory_menu_abi";
pub const EXPORT_FRAME: &str = "victory_menu_frame";
pub const EXPORT_FREE: &str = "victory_menu_free";

/// `extern "C" fn() -> u32`: [`ABI`].
pub type AbiFn = unsafe extern "C" fn() -> u32;
/// `(input, input_len, state, state_len, out) -> 0 | 1`: 0 and an encoded [`Frame`], or 1 and a
/// message.
pub type FrameFn = unsafe extern "C" fn(*const u8, usize, *const u8, usize, *mut Out) -> i32;
/// The optional key export: `(key_in, len, out) -> 0 | 1 | 2`: 0 and an encoded [`KeyOut`], 2 for
/// a key the DLL leaves to the built-in menu (its key state unchanged), 1 and a message.
pub const EXPORT_KEY: &str = "victory_menu_key";
pub type KeyFn = unsafe extern "C" fn(*const u8, usize, *mut Out) -> i32;
/// [`KeyFn`]'s answer for a key the built-in menu handles.
pub const KEY_BUILT_IN: i32 = 2;

/// The optional view export: `(view_in, len, out) -> 0 | 1 | 2`: 0 and an encoded [`ViewOut`]
/// (the page as the DLL lays it out), 2 for a page the DLL leaves as built in, 1 and a message.
pub const EXPORT_VIEW: &str = "victory_menu_view";
pub type ViewFn = unsafe extern "C" fn(*const u8, usize, *mut Out) -> i32;
/// [`ViewFn`]'s answer for a page the DLL does not lay out.
pub const VIEW_BUILT_IN: i32 = 2;
/// Frees what [`FrameFn`] put in an [`Out`].
pub type FreeFn = unsafe extern "C" fn(*mut Out);

/// Bytes made on the DLL's side, handed back to it to free.
#[repr(C)]
pub struct Out {
    pub ptr: *mut u8,
    pub len: usize,
    pub cap: usize,
}

impl Out {
    pub const EMPTY: Out = Out {
        ptr: std::ptr::null_mut(),
        len: 0,
        cap: 0,
    };

    pub fn from_vec(bytes: Vec<u8>) -> Out {
        let mut bytes = std::mem::ManuallyDrop::new(bytes);
        Out {
            ptr: bytes.as_mut_ptr(),
            len: bytes.len(),
            cap: bytes.capacity(),
        }
    }

    /// The bytes, copied.
    ///
    /// # Safety
    /// `self` was filled by an export (or is empty).
    pub unsafe fn to_vec(&self) -> Vec<u8> {
        if self.ptr.is_null() {
            return Vec::new();
        }
        // SAFETY: an export filled it from a live Vec of `len` bytes.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }.to_vec()
    }
}

/// The DLL's side of [`EXPORT_FREE`].
///
/// # Safety
/// `out` was filled by [`Out::from_vec`] in the same module.
pub unsafe fn free(out: *mut Out) {
    // SAFETY: the caller's.
    let Some(out) = (unsafe { out.as_mut() }) else {
        return;
    };
    if !out.ptr.is_null() {
        // SAFETY: made by `Out::from_vec` from this Vec's parts.
        drop(unsafe { Vec::from_raw_parts(out.ptr, out.len, out.cap) });
    }
    *out = Out::EMPTY;
}

/// What the shell tells the DLL each paint.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Input {
    /// Paints since the shell started (not since this DLL was loaded).
    pub paint: u64,
    /// Pad buttons held (the menu's own pad state).
    pub pad: u32,
    /// The menu's title line (the model's title).
    pub title: String,
    /// The native table's state (`modmenu::status`).
    pub natives: String,
    /// Loads so far, this DLL's included (1 for the first DLL).
    pub loads: u32,
}

/// One thing to draw, in the menu panel's coordinates at 1080 lines (the shell scales).
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// A flat fill, `alpha` 0-255.
    Fill {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rgb: [u8; 3],
        alpha: u8,
    },
    /// A line of text in one of the menu's font slots.
    Text {
        x: f32,
        y: f32,
        font: u8,
        rgb: [u8; 3],
        text: String,
    },
    /// A line of text in the header row, right-aligned before the close button and centred on
    /// the row (the shell knows where that is).
    Header { font: u8, rgb: [u8; 3], text: String },
}

/// What the DLL answers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frame {
    pub items: Vec<Item>,
    /// Native calls in the trainer's `call=` form (`<hash>:<args>`).
    pub calls: Vec<String>,
    /// The DLL's state, handed back on the next call (to whichever DLL is loaded then).
    pub state: Vec<u8>,
}

struct Writer(Vec<u8>);

impl Writer {
    fn word(&mut self, v: u32) {
        self.0.extend(v.to_le_bytes());
    }
    fn wide(&mut self, v: u64) {
        self.0.extend(v.to_le_bytes());
    }
    fn float(&mut self, v: f32) {
        self.word(v.to_bits());
    }
    fn bytes(&mut self, b: &[u8]) {
        self.word(b.len() as u32);
        self.0.extend(b);
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }
    fn word(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn wide(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn float(&mut self) -> Option<f32> {
        Some(f32::from_bits(self.word()?))
    }
    fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.word()? as usize;
        self.take(n)
    }
    fn text(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?.to_vec()).ok()
    }
}

fn rgb_word(rgb: [u8; 3], extra: u8) -> u32 {
    u32::from_le_bytes([rgb[0], rgb[1], rgb[2], extra])
}

impl Input {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer(Vec::new());
        w.word(ABI);
        w.wide(self.paint);
        w.word(self.pad);
        w.bytes(self.title.as_bytes());
        w.bytes(self.natives.as_bytes());
        w.word(self.loads);
        w.0
    }

    pub fn decode(bytes: &[u8]) -> Option<Input> {
        let mut r = Reader(bytes);
        if r.word()? != ABI {
            return None;
        }
        let input = Input {
            paint: r.wide()?,
            pad: r.word()?,
            title: r.text()?,
            natives: r.text()?,
            loads: r.word()?,
        };
        r.0.is_empty().then_some(input)
    }
}

impl Frame {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer(Vec::new());
        w.word(ABI);
        w.word(self.items.len() as u32);
        for item in &self.items {
            match item {
                Item::Fill {
                    x,
                    y,
                    w: width,
                    h,
                    rgb,
                    alpha,
                } => {
                    w.word(0);
                    for v in [*x, *y, *width, *h] {
                        w.float(v);
                    }
                    w.word(rgb_word(*rgb, *alpha));
                }
                Item::Text {
                    x,
                    y,
                    font,
                    rgb,
                    text,
                } => {
                    w.word(1);
                    w.float(*x);
                    w.float(*y);
                    w.word(rgb_word(*rgb, *font));
                    w.bytes(text.as_bytes());
                }
                Item::Header { font, rgb, text } => {
                    w.word(2);
                    w.word(rgb_word(*rgb, *font));
                    w.bytes(text.as_bytes());
                }
            }
        }
        w.word(self.calls.len() as u32);
        for call in &self.calls {
            w.bytes(call.as_bytes());
        }
        w.bytes(&self.state);
        w.0
    }

    pub fn decode(bytes: &[u8]) -> Option<Frame> {
        let mut r = Reader(bytes);
        if r.word()? != ABI {
            return None;
        }
        let n = r.word()? as usize;
        let mut items = Vec::with_capacity(n.min(256));
        for _ in 0..n {
            items.push(match r.word()? {
                0 => {
                    let (x, y, w, h) = (r.float()?, r.float()?, r.float()?, r.float()?);
                    let packed = r.word()?.to_le_bytes();
                    Item::Fill {
                        x,
                        y,
                        w,
                        h,
                        rgb: [packed[0], packed[1], packed[2]],
                        alpha: packed[3],
                    }
                }
                1 => {
                    let (x, y) = (r.float()?, r.float()?);
                    let packed = r.word()?.to_le_bytes();
                    Item::Text {
                        x,
                        y,
                        font: packed[3],
                        rgb: [packed[0], packed[1], packed[2]],
                        text: r.text()?,
                    }
                }
                2 => {
                    let packed = r.word()?.to_le_bytes();
                    Item::Header {
                        font: packed[3],
                        rgb: [packed[0], packed[1], packed[2]],
                        text: r.text()?,
                    }
                }
                _ => return None,
            });
        }
        let n = r.word()? as usize;
        let mut calls = Vec::with_capacity(n.min(64));
        for _ in 0..n {
            calls.push(r.text()?);
        }
        let state = r.bytes()?.to_vec();
        r.0.is_empty().then_some(Frame {
            items,
            calls,
            state,
        })
    }
}

/// What a built-in row is, for a view to lay out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Opens a submenu.
    Open = 0,
    /// Does something (a trainer entry, a spawn, a place, a word).
    Act = 1,
    /// Says something or shows a value.
    Info = 2,
}

/// One built-in row of a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowIn {
    pub label: String,
    pub value: String,
    pub help: String,
    pub kind: Kind,
}

/// A page as the menu built it: the view's raw material. The rows keep their actions in the
/// shell; a view only orders, relabels, explains and adds text rows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ViewIn {
    /// The page's title (`Teleport`, `Places`, ...).
    pub page: String,
    pub rows: Vec<RowIn>,
}

/// One row of the DLL's layout of a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowOut {
    /// Built-in row `index` (its action), with any of its texts replaced.
    Keep {
        index: u32,
        label: Option<String>,
        value: Option<String>,
        help: Option<String>,
    },
    /// A row that only shows text.
    Info { label: String, value: String, help: String },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ViewOut {
    pub rows: Vec<RowOut>,
}

impl ViewIn {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer(Vec::new());
        w.word(ABI);
        w.bytes(self.page.as_bytes());
        w.word(self.rows.len() as u32);
        for r in &self.rows {
            w.bytes(r.label.as_bytes());
            w.bytes(r.value.as_bytes());
            w.bytes(r.help.as_bytes());
            w.word(r.kind as u32);
        }
        w.0
    }

    pub fn decode(bytes: &[u8]) -> Option<ViewIn> {
        let mut r = Reader(bytes);
        if r.word()? != ABI {
            return None;
        }
        let page = r.text()?;
        let n = r.word()? as usize;
        let mut rows = Vec::with_capacity(n.min(1024));
        for _ in 0..n {
            rows.push(RowIn {
                label: r.text()?,
                value: r.text()?,
                help: r.text()?,
                kind: match r.word()? {
                    0 => Kind::Open,
                    1 => Kind::Act,
                    2 => Kind::Info,
                    _ => return None,
                },
            });
        }
        r.0.is_empty().then_some(ViewIn { page, rows })
    }
}

impl ViewOut {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer(Vec::new());
        w.word(ABI);
        w.word(self.rows.len() as u32);
        let maybe = |w: &mut Writer, t: &Option<String>| match t {
            Some(t) => {
                w.word(1);
                w.bytes(t.as_bytes());
            }
            None => w.word(0),
        };
        for r in &self.rows {
            match r {
                RowOut::Keep { index, label, value, help } => {
                    w.word(0);
                    w.word(*index);
                    maybe(&mut w, label);
                    maybe(&mut w, value);
                    maybe(&mut w, help);
                }
                RowOut::Info { label, value, help } => {
                    w.word(1);
                    w.bytes(label.as_bytes());
                    w.bytes(value.as_bytes());
                    w.bytes(help.as_bytes());
                }
            }
        }
        w.0
    }

    pub fn decode(bytes: &[u8]) -> Option<ViewOut> {
        let mut r = Reader(bytes);
        if r.word()? != ABI {
            return None;
        }
        let n = r.word()? as usize;
        let mut rows = Vec::with_capacity(n.min(1024));
        let maybe = |r: &mut Reader| -> Option<Option<String>> {
            match r.word()? {
                0 => Some(None),
                _ => Some(Some(r.text()?)),
            }
        };
        for _ in 0..n {
            rows.push(match r.word()? {
                0 => RowOut::Keep {
                    index: r.word()?,
                    label: maybe(&mut r)?,
                    value: maybe(&mut r)?,
                    help: maybe(&mut r)?,
                },
                1 => RowOut::Info {
                    label: r.text()?,
                    value: r.text()?,
                    help: r.text()?,
                },
                _ => return None,
            });
        }
        r.0.is_empty().then_some(ViewOut { rows })
    }
}

/// A menu key (keys in, an action out: the menu's state machine in the DLL).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Enter,
    /// Esc or B: up one page, or close at the top.
    Back,
    /// A typed character (only sent while the page takes typing).
    Char(char),
    Backspace,
}

/// A key pressed on a page: the page as shown (after any view), where the cursor is, the rows,
/// the search, and the DLL's own key state (handed back from its last answer, kept across
/// reloads).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyIn {
    pub key: Option<Key>,
    pub page: String,
    /// `Vehicles / Sports`: the pages from the top to this one (empty at the top).
    pub path: String,
    /// Pages above this one (0 at the menu's top).
    pub depth: u32,
    pub cursor: u32,
    /// Per row: whether the cursor may rest on it, and its kind.
    pub rows: Vec<(bool, Kind)>,
    /// Per row: the title of the page it opens (an Open row), else its label.
    pub names: Vec<String>,
    /// Whether typed keys go into the search (the Search page).
    pub typing: bool,
    pub search: String,
    pub state: Vec<u8>,
}

/// What the DLL does with a key. The shell checks each against the page (the row exists, is
/// selectable, opens a page, ...) and leaves the key to the built-in menu when it does not fit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Put the cursor on this row.
    Cursor(u32),
    /// Open the page row `row` opens; then the cursor on `cursor` there when given.
    Open { row: u32, cursor: Option<u32> },
    /// Up one page (close at the top); then the cursor on `cursor` there when given.
    Back { cursor: Option<u32> },
    /// Do what Enter does on row `row` (the exe runs the row's own action).
    Act(u32),
    /// The search text now (only on the Search page).
    Search(String),
}

/// The DLL's answer to a key: an action, and its key state for the next key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyOut {
    pub action: Action,
    pub state: Vec<u8>,
}

fn key_code(k: Option<Key>) -> (u32, u32) {
    match k {
        None => (0, 0),
        Some(Key::Up) => (1, 0),
        Some(Key::Down) => (2, 0),
        Some(Key::Left) => (3, 0),
        Some(Key::Right) => (4, 0),
        Some(Key::Enter) => (5, 0),
        Some(Key::Back) => (6, 0),
        Some(Key::Char(c)) => (7, c as u32),
        Some(Key::Backspace) => (8, 0),
    }
}

fn key_of(code: u32, c: u32) -> Option<Option<Key>> {
    Some(Some(match code {
        0 => return Some(None),
        1 => Key::Up,
        2 => Key::Down,
        3 => Key::Left,
        4 => Key::Right,
        5 => Key::Enter,
        6 => Key::Back,
        7 => Key::Char(char::from_u32(c)?),
        8 => Key::Backspace,
        _ => return None,
    }))
}

fn kind_of(code: u32) -> Option<Kind> {
    Some(match code {
        0 => Kind::Open,
        1 => Kind::Act,
        2 => Kind::Info,
        _ => return None,
    })
}

fn opt(v: Option<u32>) -> u32 {
    v.unwrap_or(u32::MAX)
}

fn unopt(v: u32) -> Option<u32> {
    (v != u32::MAX).then_some(v)
}

impl KeyIn {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer(Vec::new());
        w.word(ABI);
        let (code, c) = key_code(self.key);
        w.word(code);
        w.word(c);
        w.bytes(self.page.as_bytes());
        w.bytes(self.path.as_bytes());
        w.word(self.depth);
        w.word(self.cursor);
        w.word(self.rows.len() as u32);
        for (selectable, kind) in &self.rows {
            w.word(u32::from(*selectable) | (*kind as u32) << 1);
        }
        w.word(self.names.len() as u32);
        for name in &self.names {
            w.bytes(name.as_bytes());
        }
        w.word(u32::from(self.typing));
        w.bytes(self.search.as_bytes());
        w.bytes(&self.state);
        w.0
    }

    pub fn decode(bytes: &[u8]) -> Option<KeyIn> {
        let mut r = Reader(bytes);
        if r.word()? != ABI {
            return None;
        }
        let (code, c) = (r.word()?, r.word()?);
        let key = key_of(code, c)?;
        let page = r.text()?;
        let path = r.text()?;
        let depth = r.word()?;
        let cursor = r.word()?;
        let n = r.word()? as usize;
        let mut rows = Vec::with_capacity(n.min(4096));
        for _ in 0..n {
            let w = r.word()?;
            rows.push((w & 1 != 0, kind_of(w >> 1)?));
        }
        let n = r.word()? as usize;
        let mut names = Vec::with_capacity(n.min(4096));
        for _ in 0..n {
            names.push(r.text()?);
        }
        let typing = r.word()? != 0;
        let input = KeyIn {
            key,
            page,
            path,
            depth,
            cursor,
            rows,
            names,
            typing,
            search: r.text()?,
            state: r.bytes()?.to_vec(),
        };
        r.0.is_empty().then_some(input)
    }
}

impl KeyOut {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer(Vec::new());
        w.word(ABI);
        match &self.action {
            Action::Cursor(i) => {
                w.word(0);
                w.word(*i);
            }
            Action::Open { row, cursor } => {
                w.word(1);
                w.word(*row);
                w.word(opt(*cursor));
            }
            Action::Back { cursor } => {
                w.word(2);
                w.word(opt(*cursor));
            }
            Action::Act(i) => {
                w.word(3);
                w.word(*i);
            }
            Action::Search(text) => {
                w.word(4);
                w.bytes(text.as_bytes());
            }
        }
        w.bytes(&self.state);
        w.0
    }

    pub fn decode(bytes: &[u8]) -> Option<KeyOut> {
        let mut r = Reader(bytes);
        if r.word()? != ABI {
            return None;
        }
        let action = match r.word()? {
            0 => Action::Cursor(r.word()?),
            1 => Action::Open {
                row: r.word()?,
                cursor: unopt(r.word()?),
            },
            2 => Action::Back {
                cursor: unopt(r.word()?),
            },
            3 => Action::Act(r.word()?),
            4 => Action::Search(r.text()?),
            _ => return None,
        };
        let out = KeyOut {
            action,
            state: r.bytes()?.to_vec(),
        };
        r.0.is_empty().then_some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_and_frame_round_trip_and_refuse_another_abi() {
        let input = Input {
            paint: 1 << 40,
            pad: 0x30,
            title: "Trainer".into(),
            natives: "6123 found".into(),
            loads: 2,
        };
        assert_eq!(Input::decode(&input.encode()), Some(input.clone()));
        let frame = Frame {
            items: vec![
                Item::Fill {
                    x: 1.0,
                    y: 2.5,
                    w: 300.0,
                    h: 40.0,
                    rgb: [1, 2, 3],
                    alpha: 200,
                },
                Item::Text {
                    x: 12.0,
                    y: 8.0,
                    font: 2,
                    rgb: [0xf4, 0xf0, 0xfa],
                    text: "HOT".into(),
                },
                Item::Header {
                    font: 5,
                    rgb: [9, 9, 9],
                    text: "load 2".into(),
                },
            ],
            calls: vec!["0x4f2b:player".into()],
            state: vec![9, 8, 7],
        };
        let bytes = frame.encode();
        assert_eq!(Frame::decode(&bytes), Some(frame));
        let mut other = bytes.clone();
        other[0] ^= 1;
        assert_eq!(Frame::decode(&other), None);
        assert_eq!(Frame::decode(&bytes[..bytes.len() - 1]), None);
        assert_eq!(Input::decode(&input.encode()[..5]), None);
    }

    #[test]
    fn a_key_round_trips() {
        for key in [None, Some(Key::Down), Some(Key::Char('\u{e9}')), Some(Key::Backspace)] {
            let input = KeyIn {
                key,
                page: "Weapons".into(),
                path: "Weapons".into(),
                depth: 1,
                cursor: 3,
                rows: vec![(true, Kind::Open), (false, Kind::Info), (true, Kind::Act)],
                names: vec!["Carrying".into(), "Note".into(), "Refill ammo".into()],
                typing: true,
                search: "zen".into(),
                state: vec![1, 2],
            };
            assert_eq!(KeyIn::decode(&input.encode()), Some(input.clone()));
            assert_eq!(KeyIn::decode(&input.encode()[..9]), None);
        }
        for action in [
            Action::Cursor(7),
            Action::Open { row: 2, cursor: Some(4) },
            Action::Open { row: 2, cursor: None },
            Action::Back { cursor: Some(0) },
            Action::Act(5),
            Action::Search("ab".into()),
        ] {
            let out = KeyOut { action, state: vec![9] };
            assert_eq!(KeyOut::decode(&out.encode()), Some(out));
        }
    }

    #[test]
    fn a_view_round_trips() {
        let input = ViewIn {
            page: "Teleport".into(),
            rows: vec![RowIn { label: "To map marker".into(), value: String::new(), help: "h".into(), kind: Kind::Act }],
        };
        assert_eq!(ViewIn::decode(&input.encode()), Some(input));
        let out = ViewOut {
            rows: vec![
                RowOut::Info { label: "a".into(), value: "b".into(), help: String::new() },
                RowOut::Keep { index: 3, label: Some("x".into()), value: None, help: Some(String::new()) },
            ],
        };
        let bytes = out.encode();
        assert_eq!(ViewOut::decode(&bytes), Some(out));
        assert_eq!(ViewOut::decode(&bytes[..bytes.len() - 1]), None);
    }

    #[test]
    fn an_out_is_freed_once() {
        let mut out = Out::from_vec(vec![1, 2, 3]);
        // SAFETY: made by from_vec just above; a second free sees it empty.
        unsafe {
            assert_eq!(out.to_vec(), [1, 2, 3]);
            free(&mut out);
            free(&mut out);
            assert!(out.to_vec().is_empty());
        }
    }
}
