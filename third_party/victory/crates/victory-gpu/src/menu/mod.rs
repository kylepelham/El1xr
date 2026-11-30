//! (El1xr) The in-game settings menu, `VICTORY_MENU=1` (default off). F9 (`VICTORY_MENU_KEY`
//! rebinds it: `F1`..`F24` or a virtual-key number like `0x78`) or View + Menu held for a second
//! opens and closes it. While it is open the HLE input layer gives the title neutral pads, no keys
//! and no mouse, and the cursor shows.
//!
//! The menu is a layered window like the overlay ([`crate::overlay`]), drawn on the CPU with GDI
//! text: it never touches the swap chain, the present path or any GPU state, so closed it costs
//! one key poll every 30 ms, and F12 screenshots (taken from the back buffer) leave it out.
//!
//! It works on the settings registry (`victory_core::settings`) through [`model::Registry`]: tabs
//! are the registry's groups (Display in headed sections), each row's LIVE / RESTART / REBUILD
//! tag is `apply_of`, changes go through `settings::set`, a change that waits for the next start
//! is written to the settings file at once, and SAVE writes the live ones too.
//!
//! The trainer menu ([`crate::modmenu`], `VICTORY_MOD_MENU=1`, F8) is a second window of the same
//! kind over its own model, with its own hotkey and press counters; either one open blocks the
//! title's input.

pub mod compact;
pub mod display;
pub mod input;
pub mod layout;
pub mod model;
pub mod player;
pub mod trainer_view;
pub mod selftest;
pub mod short;
pub mod state;
pub mod trainer_quick;
pub mod v2;
pub mod v2_catalog;
pub mod v2_data;
pub mod v2_drive;
pub mod v2_feedback;

#[cfg(windows)]
mod compact_draw;
#[cfg(windows)]
mod draw;
#[cfg(windows)]
mod hot_layer;
#[cfg(windows)]
mod trainer_draw;
#[cfg(windows)]
mod window;

use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::Relaxed};

pub use display::primary_display_size;
use input::{CHORD, Inputs, Key, TRAINER_CHORD};
use layout::Hit;
use model::MenuModel;
use state::{Action, Menu, Row};

/// The title gets no input (the menu is open, or keys that closed it are still held).
static BLOCKED: AtomicBool = AtomicBool::new(false);
/// The first pad's buttons (with the left stick as d-pad bits), and the presses since the menu
/// last looked: the HLE polls far more often than the menu.
static PAD_DOWN: AtomicU32 = AtomicU32::new(0);
static PAD_PRESSED: AtomicU32 = AtomicU32::new(0);
/// Mouse wheel notches over the game window, in WHEEL_DELTA units.
static WHEEL: AtomicI32 = AtomicI32::new(0);
/// The trainer window's own: blocked, presses and wheel (each window takes its counters).
static TRAINER_BLOCKED: AtomicBool = AtomicBool::new(false);
static TRAINER_PRESSED: AtomicU32 = AtomicU32::new(0);
static TRAINER_WHEEL: AtomicI32 = AtomicI32::new(0);

/// One menu window: its hotkey, model, counters and log name.
pub(crate) struct Spec {
    pub thread: &'static str,
    pub class: &'static str,
    pub what: &'static str,
    pub hotkey: fn() -> u8,
    pub model: fn() -> Box<dyn MenuModel>,
    pub blocked: &'static AtomicBool,
    pub pressed: &'static AtomicU32,
    pub wheel: &'static AtomicI32,
    /// Runs `VICTORY_MENU_SELFTEST`.
    pub selftest: bool,
    /// The pad buttons held together for a second that toggle it, and their name for the hints.
    pub chord: u32,
    pub chord_name: &'static str,
}

#[cfg(windows)]
static SETTINGS: Spec = Spec {
    thread: "victory-menu",
    class: "El1xrMenu",
    what: "menu on (VICTORY_MENU=1; View + Menu held 1 s also opens it)",
    hotkey,
    model: || Box::new(model::Registry::default()),
    blocked: &BLOCKED,
    pressed: &PAD_PRESSED,
    wheel: &WHEEL,
    selftest: true,
    chord: CHORD,
    chord_name: "View + Menu",
};

#[cfg(windows)]
static TRAINER: Spec = Spec {
    thread: "victory-mod-menu",
    class: "El1xrModMenu",
    what: "mod menu: trainer window on (VICTORY_MOD_MENU=1)",
    hotkey: crate::modmenu::hotkey,
    model: || Box::new(trainer_view::Plain::new(crate::modmenu::trainer())),
    blocked: &TRAINER_BLOCKED,
    pressed: &TRAINER_PRESSED,
    wheel: &TRAINER_WHEEL,
    selftest: false,
    chord: TRAINER_CHORD,
    chord_name: "LS + RS",
};

const VK_F9: u8 = 0x78;

/// `VICTORY_MENU=1`.
pub fn enabled() -> bool {
    static ON: LazyLock<bool> =
        LazyLock::new(|| std::env::var("VICTORY_MENU").is_ok_and(|v| v.trim() == "1"));
    *ON
}

/// `VICTORY_MENU_FILTER=1` (live, default off): search bar, Changed only toggle, and
/// Reset / Reset all actions in the settings menu.
pub fn filter_enabled() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_MENU_FILTER");
    ON.get_bool()
}

/// Whether the title's input is blocked now.
pub fn blocked() -> bool {
    BLOCKED.load(Relaxed) || TRAINER_BLOCKED.load(Relaxed)
}

/// Called by the HLE at each input poll with the first pad's buttons (GameInput bits), left
/// stick and triggers; returns whether the title's input is blocked.
pub fn feed_pad(buttons: u32, stick_x: f32, stick_y: f32, left_trigger: f32, right_trigger: f32) -> bool {
    if !enabled() && !crate::modmenu::enabled() && !report_chord_on() {
        return false;
    }
    let bits = buttons | input::stick_bits(stick_x, stick_y) | input::trigger_bits(left_trigger, right_trigger);
    let before = PAD_DOWN.swap(bits, Relaxed);
    PAD_PRESSED.fetch_or(bits & !before, Relaxed);
    TRAINER_PRESSED.fetch_or(bits & !before, Relaxed);
    blocked()
}

/// The buttons the title sees: with the menu on, View and Menu held together are the menu's
/// chord; with the trainer on, both stick clicks are its own; with the report key on
/// (`VICTORY_REPORT_KEY`), View + RS.
pub fn chord_mask(buttons: u32) -> u32 {
    mask_chords(buttons, enabled(), crate::modmenu::enabled(), report_chord_on())
}

/// The first pad's buttons as last fed (for the report key's chord).
pub(crate) fn pad_held() -> u32 {
    PAD_DOWN.load(Relaxed)
}

fn report_chord_on() -> bool {
    #[cfg(windows)]
    return crate::report::keyed();
    #[cfg(not(windows))]
    false
}

fn mask_chords(mut buttons: u32, settings: bool, trainer: bool, report: bool) -> u32 {
    for (on, chord) in [(settings, CHORD), (trainer, TRAINER_CHORD), (report, input::REPORT_CHORD)] {
        if on && buttons & chord == chord {
            buttons &= !chord;
        }
    }
    buttons
}

/// What a closed menu's window takes from the keys and pad while the other menu has the input:
/// nothing, so one chord or hotkey never opens a second menu over the first.
pub fn while_other_open(other_blocked: bool, keys: &mut Vec<Key>, pad: &mut u32) {
    if other_blocked {
        keys.clear();
        *pad = 0;
    }
}

/// Whether the menu's hotkey is `vk` (other F-key users stand aside).
pub fn owns_key(vk: u8) -> bool {
    (enabled() && hotkey() == vk) || (crate::modmenu::enabled() && crate::modmenu::hotkey() == vk)
}

/// The game window got wheel movement while the menu is open.
pub fn wheel(delta: i32) {
    WHEEL.fetch_add(delta, Relaxed);
    TRAINER_WHEEL.fetch_add(delta, Relaxed);
}

/// The hotkey's virtual key.
pub fn hotkey() -> u8 {
    static KEY: LazyLock<u8> = LazyLock::new(|| {
        std::env::var("VICTORY_MENU_KEY")
            .ok()
            .and_then(|v| parse_key(&v))
            .unwrap_or(VK_F9)
    });
    *KEY
}

/// `F1`..`F24`, or a virtual-key number (`0x78`, `120`).
pub fn parse_key(v: &str) -> Option<u8> {
    let v = v.trim();
    if let Some(n) = v
        .strip_prefix(['F', 'f'])
        .and_then(|n| n.parse::<u8>().ok())
    {
        return (1..=24).contains(&n).then(|| 0x6F + n);
    }
    let n = match v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
        Some(hex) => u8::from_str_radix(hex, 16).ok()?,
        None => v.parse().ok()?,
    };
    (n >= 0x08).then_some(n)
}

pub fn hotkey_name() -> String {
    key_name(hotkey())
}

pub fn key_name(vk: u8) -> String {
    match vk {
        k @ 0x70..=0x87 => format!("F{}", k - 0x6F),
        k => format!("key 0x{k:02X}"),
    }
}

/// Starts the menus' window threads for the game window `hwnd` (`VICTORY_MENU=1`,
/// `VICTORY_MOD_MENU=1`; first call only).
#[cfg(windows)]
pub(crate) fn start(hwnd: windows::Win32::Foundation::HWND) {
    crate::hot_menu::start();
    if enabled() {
        window::start(hwnd.0 as usize, &SETTINGS);
    }
    if crate::modmenu::enabled() {
        window::start(hwnd.0 as usize, &TRAINER);
    }
}

/// The menu with its model and input, with no OS calls: the window feeds it what is held and
/// where the mouse is, and draws when it says so.
pub struct Driver {
    pub menu: Menu,
    pub model: Box<dyn MenuModel>,
    inputs: Inputs,
    /// Closed, but a key or button that was held is not yet let go.
    draining: bool,
    /// The toast shown and when it came (ms), so it goes after [`TOAST_MS`].
    toast: (Option<String>, u64),
    /// When the trainer's live values were last drawn (ms).
    refreshed: u64,
}

/// How long a compact view's toast stays.
pub const TOAST_MS: u64 = 2500;
/// How often an open trainer redraws its live values (the game time, the position).
pub const REFRESH_MS: u64 = 500;

impl Driver {
    pub fn new(model: Box<dyn MenuModel>) -> Self {
        let mut d = Driver {
            menu: Menu::for_model(&*model),
            model,
            inputs: Inputs::default(),
            draining: false,
            toast: (None, 0),
            refreshed: 0,
        };
        d.sync_filter();
        d.sync_player();
        d
    }

    /// A driver toggled by `chord` and `hotkey`, which its hints name.
    pub fn with_controls(model: Box<dyn MenuModel>, chord: u32, chord_name: &'static str, hotkey: String) -> Self {
        let mut d = Driver::new(model);
        d.inputs = Inputs::with_chord(chord);
        d.menu.hints = state::Hints {
            hotkey,
            chord: chord_name,
            device: input::Device::Keys,
            filter: d.menu.filter_on,
            searching: d.menu.search_active,
        };
        d
    }

    /// Follows `VICTORY_MOD_MENU_PLAYER` (the plain trainer regroups its tabs): back to the first
    /// tab when it flips; whether an open menu changed.
    fn sync_plain(&mut self) -> bool {
        let on = self.model.plain();
        if self.menu.plain == on {
            return false;
        }
        self.menu.plain = on;
        let first = state::tabs(&*self.model, self.menu.expert).first().copied().unwrap_or(state::Tab::DISPLAY);
        self.menu.select_tab(&*self.model, first);
        self.menu.open
    }

    /// Follows `VICTORY_MENU_PLAYER`; whether an open menu changed.
    fn sync_player(&mut self) -> bool {
        let on = self.model.supports_player() && player::enabled();
        let changed = self.menu.player != on;
        self.menu.set_player(&*self.model, on);
        changed && self.menu.open
    }

    /// A scripted walk's step ([`v2_drive`]): opens the menu at its top page, or puts the cursor
    /// on a row by its label. The line for the log.
    pub fn drive(&mut self, d: v2_drive::Do) -> String {
        match d {
            v2_drive::Do::Top => {
                self.menu.open = true;
                self.menu.advanced = false;
                self.menu.set_v2(false);
                self.sync_v2();
                format!("top: open, {}", self.menu.crumb().unwrap_or_default())
            }
            v2_drive::Do::Go(label) => {
                let lines = self.menu.compact_lines(&*self.model);
                let want = label.to_ascii_lowercase();
                match lines.iter().position(|l| l.label.to_ascii_lowercase().starts_with(&want)) {
                    Some(i) => {
                        self.menu.selected = i;
                        format!("go {label}: row {i} on {}", self.menu.crumb().unwrap_or_default())
                    }
                    None => format!(
                        "go {label}: no such row on {} ({})",
                        self.menu.crumb().unwrap_or_default(),
                        lines.iter().map(|l| l.label.as_str()).collect::<Vec<_>>().join(", ")
                    ),
                }
            }
        }
    }

    /// Follows `VICTORY_MENU_V2` on the trainer; whether an open menu changed.
    fn sync_v2(&mut self) -> bool {
        let on = self.model.quick() && v2::enabled();
        let changed = on != self.menu.v2.is_some();
        self.menu.set_v2(on);
        changed && self.menu.open
    }

    fn sync_filter(&mut self) -> bool {
        let player = self.sync_player() | self.sync_plain() | self.sync_v2();
        let on = self.model.supports_filter() && filter_enabled();
        let changed = self.menu.filter_on != on;
        self.menu.filter_on = on;
        if !on {
            self.menu.search.clear();
            self.menu.search_active = false;
            self.menu.changed_only = false;
            self.menu.reset_confirm = false;
        }
        self.menu.hints.filter = on;
        self.menu.hints.searching = self.menu.search_active;
        player || (changed && self.menu.open)
    }

    /// Lays the menu out for a `w` x `h` game picture.
    pub fn layout(&mut self, w: i32, h: i32) -> layout::Layout {
        self.sync_filter();
        if self.menu.compact_view() {
            let tabs = self.menu.tabs(&*self.model);
            let n = self.menu.compact_lines(&*self.model).len();
            let last = tabs.last().copied().filter(|t| matches!(t, state::Tab::Player(player::ADVANCED) | state::Tab::Trainer(trainer_quick::ADVANCED)));
            return compact::layout(w, h, &mut self.menu, &tabs, last, n);
        }
        if self.model.plain() {
            let tabs = self.menu.tabs(&*self.model);
            let n = self.menu.rows(&*self.model).len();
            let intro = self.menu.tab == state::Tab::Group(trainer_view::SET_UP);
            return layout::trainer_layout(w, h, &mut self.menu, &tabs, n, intro);
        }
        let tabs = self.menu.tabs(&*self.model);
        let rows = self.menu.rows(&*self.model);
        let pending = !self.model.pending_restart().is_empty();
        let heading = |i: usize| rows.get(i).is_some_and(|r| !state::selectable(r));
        layout::layout(w, h, &mut self.menu, &tabs, rows.len(), &heading, pending)
    }

    /// Whether the title's input is blocked.
    pub fn blocked(&self) -> bool {
        self.menu.open || self.draining
    }

    fn act(&mut self, action: Action) -> bool {
        let was = self.menu.open;
        let changed = self.menu.act(&mut *self.model, action);
        if was && !self.menu.open {
            self.draining = true;
        }
        changed
    }

    /// One poll at `now` (ms): the keys held, the pad bits held (or pressed since the last poll),
    /// and wheel movement. Returns whether the menu's picture changed.
    pub fn tick(&mut self, now: u64, keys: &[Key], pad: u32, wheel: i32) -> bool {
        let mut changed = self.sync_filter();
        let typing_keys = self.menu.filter_on || self.menu.v2_view();
        for action in self.inputs.update_with(now, keys, pad, typing_keys) {
            changed |= self.act(action);
        }
        changed |= self.sync_filter();
        if self.menu.hints.device != self.inputs.last {
            self.menu.hints.device = self.inputs.last;
            changed |= self.menu.open;
        }
        if self.menu.open && wheel != 0 {
            let action = if wheel > 0 { Action::Up } else { Action::Down };
            for _ in 0..(wheel.unsigned_abs() / 120).max(1) {
                changed |= self.act(action);
            }
        }
        if self.draining && keys.is_empty() && pad == 0 {
            self.draining = false;
        }
        if self.menu.v2_view() {
            if let Some(answer) = v2_feedback::poll() {
                self.menu.status = Some(answer);
                changed |= self.menu.open;
            }
        }
        if self.menu.status != self.toast.0 {
            self.toast = (self.menu.status.clone(), now);
        }
        if self.menu.compact_view() && self.menu.status.is_some() && now >= self.toast.1 + TOAST_MS {
            self.menu.status = None;
            changed |= self.menu.open;
        }
        if self.menu.open && self.menu.quick_view() && now >= self.refreshed + REFRESH_MS {
            self.refreshed = now;
            changed = true;
        }
        changed
    }

    /// The mouse moved onto `hit`: the row under it is selected.
    pub fn hover(&mut self, hit: Option<Hit>) -> bool {
        match hit {
            Some(Hit::Row(i) | Hit::ValueLeft(i) | Hit::ValueRight(i)) if self.menu.open => self.act(Action::SelectRow(i)),
            _ => false,
        }
    }

    /// A left click on `hit`, or `outside` the panel (over the game: it closes the menu).
    pub fn click_at(&mut self, hit: Option<Hit>, outside: bool) -> bool {
        if outside {
            return self.menu.open && self.act(Action::Close);
        }
        self.click(hit)
    }

    /// A left click on `hit`.
    pub fn click(&mut self, hit: Option<Hit>) -> bool {
        self.sync_filter();
        let Some(hit) = hit else { return false };
        if self.menu.compact_view() {
            let lines = self.menu.compact_lines(&*self.model);
            let line = |i: usize| lines.get(i);
            let press = |i: usize| line(i).is_some_and(|l| l.control == compact::Control::Press);
            // A click on a value steps it the way its arrow on that side shows, else the other
            // way (an On / Off value flips wherever it is clicked).
            let side = |i: usize, left: bool| {
                let (l, r) = line(i).map_or((false, false), |l| (l.left, l.right));
                if (left && l) || (!left && !r && l) { Action::Left } else { Action::Right }
            };
            let actions: Vec<Action> = match hit {
                Hit::Close => vec![Action::Close],
                Hit::Tab(t) => vec![Action::SelectTab(t)],
                Hit::Row(i) | Hit::ValueLeft(i) | Hit::ValueRight(i) if press(i) => vec![Action::SelectRow(i), Action::Activate],
                Hit::Row(i) => vec![Action::SelectRow(i)],
                Hit::ValueLeft(i) => vec![Action::SelectRow(i), side(i, true)],
                Hit::ValueRight(i) => vec![Action::SelectRow(i), side(i, false)],
                _ => Vec::new(),
            };
            let changed = actions.into_iter().fold(false, |c, a| self.act(a) | c);
            return changed | self.sync_filter();
        }
        let actions: Vec<Action> = match hit {
            Hit::Close => vec![Action::Close],
            Hit::Expert => vec![Action::ToggleExpert],
            Hit::Tab(t) => vec![Action::SelectTab(t)],
            Hit::Search => vec![Action::FocusSearch],
            Hit::ClearFilter => {
                if !self.menu.search.is_empty() || self.menu.changed_only || self.menu.search_active {
                    vec![Action::ClearFilter]
                } else {
                    vec![Action::FocusSearch]
                }
            }
            Hit::ChangedOnly => vec![Action::ToggleChangedOnly],
            Hit::ResetRow => vec![Action::ResetRow],
            Hit::ResetAll => vec![Action::ResetAll],
            Hit::Row(i) => vec![Action::SelectRow(i)],
            Hit::ValueLeft(i) | Hit::ValueRight(i) => {
                let setting = matches!(self.menu.rows(&*self.model).get(i), Some(Row::Setting(_)));
                let change = match (setting, hit) {
                    (false, _) => Action::Activate,
                    (true, Hit::ValueLeft(_)) => Action::Left,
                    _ => Action::Right,
                };
                vec![Action::SelectRow(i), change]
            }
        };
        let changed = actions.into_iter().fold(false, |c, a| self.act(a) | c);
        changed | self.sync_filter()
    }
}

#[cfg(test)]
mod tests {
    use super::input::{PAD_A, PAD_B, PAD_DOWN as DOWN};
    use super::model::{Registry, registry_lock};
    use super::*;

    fn driver() -> Driver {
        Driver::new(Box::new(Registry::default()))
    }

    #[test]
    fn hotkeys_parse() {
        assert_eq!(parse_key("F9"), Some(0x78));
        assert_eq!(parse_key("f12"), Some(0x7B));
        assert_eq!(parse_key("F25"), None);
        assert_eq!(parse_key("0x77"), Some(0x77));
        assert_eq!(parse_key("120"), Some(0x78));
        assert_eq!(parse_key("1"), None, "mouse buttons are not hotkeys");
        assert_eq!(parse_key("nope"), None);
    }

    #[test]
    fn input_is_blocked_while_open_and_until_closing_keys_are_let_go() {
        let _lock = registry_lock();
        let mut d = driver();
        assert!(!d.blocked());
        assert!(
            !d.tick(0, &[], PAD_A, 0),
            "pad presses do nothing while closed"
        );
        assert!(!d.blocked());
        assert!(d.tick(30, &[Key::Hotkey], 0, 0));
        assert!(d.menu.open && d.blocked());
        d.tick(60, &[], 0, 0);
        assert!(d.blocked(), "open");
        assert!(d.tick(90, &[], PAD_B, 0), "B closes");
        assert!(!d.menu.open);
        assert!(d.blocked(), "B still held: the title must not see it");
        d.tick(120, &[], PAD_B, 0);
        assert!(d.blocked());
        d.tick(150, &[], 0, 0);
        assert!(!d.blocked());
        // The chord opens it after a second, from closed.
        d.tick(200, &[], CHORD, 0);
        assert!(!d.menu.open);
        d.tick(1200, &[], CHORD, 0);
        assert!(d.menu.open);
    }

    /// Each menu's chord is hidden from the title only while that menu is on; a closed menu takes
    /// nothing while the other has the input; the trainer opens on its own chord only.
    #[test]
    fn chords_are_masked_per_menu_and_one_menu_never_opens_over_the_other() {
        let _lock = registry_lock();
        use super::input::{PAD_LS, PAD_RS};
        use super::input::{PAD_VIEW, REPORT_CHORD};
        assert_eq!(mask_chords(CHORD | PAD_A, true, false, false), PAD_A);
        assert_eq!(mask_chords(CHORD | PAD_A, false, true, false), CHORD | PAD_A);
        assert_eq!(mask_chords(TRAINER_CHORD, true, false, false), TRAINER_CHORD);
        assert_eq!(mask_chords(TRAINER_CHORD | CHORD, true, true, false), 0);
        assert_eq!(mask_chords(PAD_LS, true, true, true), PAD_LS, "one stick click is the title's");
        assert_eq!(mask_chords(REPORT_CHORD | PAD_A, false, false, true), PAD_A, "View + RS is the report key's");
        assert_eq!(mask_chords(REPORT_CHORD, true, true, false), REPORT_CHORD);
        assert_eq!(mask_chords(PAD_VIEW, true, true, true), PAD_VIEW);
        let (mut keys, mut pad) = (vec![Key::Hotkey], CHORD | PAD_RS);
        while_other_open(true, &mut keys, &mut pad);
        assert!(keys.is_empty() && pad == 0);
        let (mut keys, mut pad) = (vec![Key::Hotkey], PAD_A);
        while_other_open(false, &mut keys, &mut pad);
        assert_eq!((keys, pad), (vec![Key::Hotkey], PAD_A));
        let mut trainer = Driver::with_controls(Box::new(Registry::default()), TRAINER_CHORD, "LS + RS", "F8".into());
        trainer.tick(0, &[], CHORD, 0);
        trainer.tick(1100, &[], CHORD, 0);
        assert!(!trainer.menu.open, "View + Menu is the settings menu's");
        trainer.tick(1130, &[], 0, 0);
        trainer.tick(1160, &[], TRAINER_CHORD, 0);
        trainer.tick(2200, &[], TRAINER_CHORD, 0);
        assert!(trainer.menu.open);
        assert_eq!(trainer.menu.hints.chord, "LS + RS");
        assert_eq!(trainer.menu.hints.pairs().last().unwrap().0, "LS + RS hold");
        trainer.tick(2230, &[Key::Esc], 0, 0);
        assert_eq!(trainer.menu.hints.pairs()[0].0, "F8 / Esc", "keys used last: the key hints");
    }

    #[test]
    fn pad_wheel_and_clicks_navigate() {
        let _lock = registry_lock();
        let mut d = driver();
        d.tick(0, &[Key::Hotkey], 0, 0);
        // Row 0 is the Display tab's first section title: the menu opens on row 1.
        assert_eq!(d.menu.selected, 1);
        assert!(!d.click(Some(Hit::Row(0))), "a section title is never selected");
        d.tick(30, &[], DOWN, 0);
        assert_eq!(d.menu.selected, 2);
        d.tick(60, &[], 0, -240);
        assert_eq!(d.menu.selected, 4);
        d.tick(90, &[], 0, 120);
        assert_eq!(d.menu.selected, 3);
        assert!(d.click(Some(Hit::ValueRight(2))));
        assert_eq!(
            (d.menu.selected, d.model.get("VICTORY_UPSCALE").as_deref()),
            (2, Some("stretch"))
        );
        assert!(d.click(Some(Hit::ValueLeft(2))));
        assert_eq!(d.model.get("VICTORY_UPSCALE").as_deref(), Some("off"));
        assert!(d.click(Some(Hit::Tab(state::Tab::Presets))));
        assert!(d.click(Some(Hit::ValueLeft(0))));
        assert_eq!(d.menu.status.as_deref(), Some("Quality preset applied, saved"));
        let undo = d.menu.rows(&*d.model).len() - 1;
        assert!(d.click(Some(Hit::ValueLeft(undo))));
        assert!(d.model.pending_restart().is_empty());
        assert_eq!(d.model.get("VICTORY_UPSCALE"), d.model.launched("VICTORY_UPSCALE"));
        assert!(!d.click(None));
        assert!(d.click(Some(Hit::Close)));
        assert!(
            !d.menu.open && d.blocked(),
            "closed by click; nothing held, so the next poll lets go"
        );
        d.tick(120, &[], 0, 0);
        assert!(!d.blocked());
    }

    /// The mouse in the trainer at 1080p, 1440p and 4K, through the layout's hit test as the
    /// window polls it: moving onto a row selects it, a click on a toggle's value flips it, a
    /// click on an action row runs it, a click on a tab switches, the wheel moves down the list,
    /// a click on the game outside the panel closes, as does the close button.
    #[test]
    fn mouse_hover_click_wheel_and_outside_work_at_1080_1440_and_4k() {
        use super::trainer_quick::tests::Fake;
        let _lock = registry_lock();
        for (w, h) in [(1920, 1080), (2560, 1440), (3840, 2160)] {
            let mut d = Driver::new(Box::new(Fake::new(true)));
            d.tick(0, &[Key::Hotkey], 0, 0);
            d.tick(30, &[], 0, 0);
            assert_eq!(d.menu.tab, state::Tab::Trainer(0), "opens on Player");
            let l = d.layout(w, h);
            let centre = |r: layout::Rect| (r.x + r.w / 2, r.y + r.h / 2);
            let (x, y) = centre(l.rows[3].1);
            assert!(d.hover(l.hit(x - l.list.w / 4, y)), "{h}: hover selects");
            assert_eq!(d.menu.selected, 3);
            // God mode is row 0: its value reads Off; a click on either half turns it on.
            let v = l.value(l.rows[0].1);
            assert!(d.click_at(l.hit(v.x + 4, v.y + v.h / 2), false), "{h}");
            assert_eq!((d.menu.selected, d.model.get("MOD_GOD_MODE").as_deref()), (0, Some("on")));
            assert!(d.click_at(l.hit(v.right() - 4, v.y + v.h / 2), false));
            assert_eq!(d.model.get("MOD_GOD_MODE").as_deref(), Some("off"));
            // Refill armour (row 2) is an action: a click on its label runs it.
            let (x, y) = centre(l.rows[2].1);
            assert!(d.click_at(l.hit(x - l.list.w / 4, y), false));
            assert_eq!(d.menu.status.as_deref(), Some("Armour refilled"));
            // The wheel: two notches down.
            d.tick(60, &[], 0, -240);
            assert_eq!(d.menu.selected, 4);
            // The World tab by its title.
            let world = l.tabs.iter().find(|(t, _)| t.title() == "World").unwrap().1;
            let (x, y) = centre(world);
            assert!(d.click_at(l.hit(x, y), false));
            assert_eq!(d.menu.tab, state::Tab::Trainer(1));
            // Outside the panel, over the game: closes.
            assert!(d.click_at(l.hit(2, 2), compact::outside(&l, 2, 2)));
            assert!(!d.menu.open);
            d.tick(90, &[], 0, 0);
            d.tick(120, &[Key::Hotkey], 0, 0);
            d.tick(150, &[], 0, 0);
            let l = d.layout(w, h);
            let (x, y) = centre(l.close);
            assert!(d.click_at(l.hit(x, y), false));
            assert!(!d.menu.open, "{h}: close button");
        }
    }

    /// The menu has no hold on the GPU: nothing in it names D3D12 or DXGI, and the present path
    /// only starts it.
    #[test]
    fn menu_touches_no_gpu_state() {
        let sources = [
            include_str!("mod.rs"),
            include_str!("draw.rs"),
            include_str!("window.rs"),
            include_str!("layout.rs"),
            include_str!("state.rs"),
            include_str!("input.rs"),
            include_str!("model.rs"),
            include_str!("selftest.rs"),
        ];
        for s in sources {
            let code: String = s
                .split("#[cfg(test)]")
                .next()
                .unwrap_or_default()
                .lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n");
            for gpu in [
                "Direct3D12",
                "Dxgi",
                "ID3D12",
                "IDXGI",
                "swap_chain",
                "Present(",
            ] {
                assert!(!code.contains(gpu), "{gpu}");
            }
        }
        let host = include_str!("../host.rs");
        assert_eq!(
            host.matches("crate::menu::").count(),
            1,
            "host.rs only starts the menu"
        );
        assert!(!include_str!("../pacing.rs").contains("menu"));
        // F12 screenshots leave the menu out; only a selftest ask carries its bitmap.
        for s in [include_str!("../screenshot.rs"), include_str!("../menu_shot.rs")] {
            assert!(!s.contains("crate::menu::"), "screenshots do not reach into the menu");
        }
    }
}
