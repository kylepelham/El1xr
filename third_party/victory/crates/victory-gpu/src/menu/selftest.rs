//! (El1xr) `VICTORY_MENU_SELFTEST=<seconds>[,<seconds>...][:<SETTING>]`: a scripted pass over the
//! menu for runs nobody watches. At each time (seconds since the menu's window was made, about
//! the first present, as timed snaps count) it presses the menu's keys through the same path a
//! held key takes ([`super::Driver::tick`]): the hotkey opens the menu, the next-tab key steps
//! through every tab, Right then Left changes one Live Display setting and puts it back
//! (`VICTORY_OVERLAY` unless `:<SETTING>` names another), and Esc closes it. Each step logs a
//! `menu selftest:` line, and after each tab, the change and the close the window asks the present
//! for a picture ([`crate::menu_shot`]): the next presented frame read back from the swap chain's
//! texture with the menu's own bitmap laid over it, never the screen. The keys go through the
//! driver whatever window is in front. With no key in its plan nothing here runs; it has no OS
//! calls.
//!
//! Every second pass (the 2nd, 4th, ...) uses the pad instead: View + Menu held to open, RB for
//! the tabs, the d-pad to move, RT then LT for the change and its undo, B to close.

use std::collections::VecDeque;

use super::Driver;
use super::input::{
    CHORD, CHORD_MS, Device, Key, PAD_A, PAD_B, PAD_DOWN, PAD_LB, PAD_LS, PAD_LT, PAD_RB, PAD_RT, PAD_UP, PAD_X, PAD_Y,
};
use super::model::{Apply, Kind};
use super::state::{Row, Tab};

/// How long a step settles before its picture is asked for (the menu drawn, the title's frame
/// caught up).
const SETTLE_MS: u64 = 500;
/// How long the closing keys may take to let the title have its input back.
const RETURN_TIMEOUT_MS: u64 = 3000;
/// The setting changed and put back unless the plan names one: Live, and harmless to flip.
const PREFERRED: &str = "VICTORY_OVERLAY";
/// The rows Kyle asked for, reported when the menu opens: each must be on the Display tab.
const PICTURE: &[(&str, &str)] = &[
    ("resolution", "VICTORY_RESOLUTION"),
    ("upscaler", "VICTORY_UPSCALE"),
    ("quality", "VICTORY_UPSCALE_QUALITY"),
    ("ray_tracing", "VICTORY_RAY_TRACING"),
];

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// When each pass starts, in ms.
    pub at_ms: Vec<u64>,
    pub setting: Option<String>,
}

/// `60,120` or `60,120:VICTORY_FFX_SCALE`; `None` for nothing usable.
pub fn parse(text: &str) -> Option<Plan> {
    let (times, setting) = match text.split_once(':') {
        Some((t, s)) => (t, Some(s.trim().to_string()).filter(|s| !s.is_empty())),
        None => (text, None),
    };
    let mut at_ms: Vec<u64> = times
        .split([',', ' '])
        .filter(|t| !t.trim().is_empty())
        .filter_map(|t| t.trim().parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s >= 0.0)
        .map(|s| (s * 1000.0) as u64)
        .collect();
    at_ms.sort_unstable();
    at_ms.dedup();
    (!at_ms.is_empty()).then_some(Plan { at_ms, setting })
}

/// What the window does for a step.
#[derive(Clone, Debug, PartialEq)]
pub enum Out {
    Log(String),
    Warn(String),
    /// A picture of the game's next presented frame with the menu over it, into this file name.
    Grab(String),
}

#[derive(Debug, Default)]
pub struct Tick {
    /// Keys held this poll, on top of the real ones.
    pub keys: Vec<Key>,
    /// Pad bits held this poll, on top of the real ones.
    pub pad: u32,
    pub out: Vec<Out>,
}

/// The pad's way to do what `key` does in the settings menu, and how long it is held (ms).
pub fn pad_for(key: Key) -> (u32, u64) {
    match key {
        Key::Hotkey => (CHORD, CHORD_MS + 200),
        Key::Esc => (PAD_B, 0),
        Key::Up => (PAD_UP, 0),
        Key::Down => (PAD_DOWN, 0),
        Key::Left => (PAD_LT, 0),
        Key::Right => (PAD_RT, 0),
        Key::Enter => (PAD_A, 0),
        Key::PrevTab => (PAD_LB, 0),
        Key::NextTab => (PAD_RB, 0),
        Key::Expert => (PAD_Y, 0),
        Key::Search => (PAD_Y, 0),
        Key::ChangedOnly => (PAD_LS, 0),
        Key::ResetRow => (PAD_X, 0),
        Key::ResetAll | Key::Backspace | Key::Char(_) => (0, 0),
    }
}

#[derive(Clone, Debug)]
enum Step {
    /// The key held for one poll, then let go for one.
    Press(Key),
    Settle,
    Opened,
    OnTab {
        i: usize,
        n: usize,
        tab: Tab,
        rows: usize,
    },
    Grab(String),
    BackOnDisplay,
    Selected {
        row: usize,
        name: &'static str,
    },
    Changed {
        name: &'static str,
        from: String,
    },
    Restored {
        name: &'static str,
        from: String,
    },
    FilterSearch {
        query: &'static str,
    },
    FilterCleared,
    FilterChanged {
        name: &'static str,
    },
    FilterReset {
        name: &'static str,
        from: String,
        before_changed: usize,
    },
    /// The player view's Advanced entry opened the full menu, then Esc came back to it.
    AdvancedOpen,
    AdvancedBack,
    Closed,
    InputBack,
    /// A warning that does not stop the pass.
    Note(String),
}

pub struct Selftest {
    plan: Plan,
    next: usize,
    steps: VecDeque<Step>,
    /// The pass's start in ms, for its log lines and file names.
    pass: Option<u64>,
    /// The key of the `Press` at the front went down on the last poll.
    pressed: bool,
    last_press: u64,
    closed_at: u64,
    /// This pass presses the pad's buttons, not keys.
    pad: bool,
}

fn secs(ms: u64) -> String {
    format!("{}", ms as f64 / 1000.0)
}

fn file_part(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect()
}

impl Selftest {
    pub fn new(plan: Plan) -> Self {
        Selftest {
            plan,
            next: 0,
            steps: VecDeque::new(),
            pass: None,
            pressed: false,
            last_press: 0,
            closed_at: 0,
            pad: false,
        }
    }

    /// The pass's times, for the log at start.
    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    /// One poll at `now` (ms), before the driver's own: the keys to hold and what to do.
    /// `blocked` is what the HLE reads ([`super::blocked`]).
    pub fn tick(&mut self, now: u64, driver: &mut Driver, blocked: bool, front: bool) -> Tick {
        let mut t = Tick::default();
        if self.pass.is_none() {
            let Some(&at) = self.plan.at_ms.get(self.next) else {
                return t;
            };
            if now < at {
                return t;
            }
            self.next += 1;
            self.pad = self.next % 2 == 0;
            if driver.menu.open {
                t.out.push(Out::Warn(format!(
                    "menu selftest: {}s skipped, the menu is already open",
                    secs(at)
                )));
                return t;
            }
            t.out.push(Out::Log(format!(
                "menu selftest: pass at {}s starts by {} (game window in front={front}, title input blocked={blocked})",
                secs(at),
                if self.pad { "pad" } else { "keys" }
            )));
            self.pass = Some(at);
            self.steps = [Step::Press(Key::Hotkey), Step::Opened].into();
        }
        while let Some(step) = self.steps.front().cloned() {
            if !self.run(step, now, driver, blocked, &mut t) {
                return t;
            }
            self.steps.pop_front();
        }
        let at = self.pass.take().unwrap_or_default();
        t.out.push(Out::Log(format!(
            "menu selftest: pass at {}s done",
            secs(at)
        )));
        t
    }

    /// Runs `step`; whether it is done (else the poll ends with it).
    fn run(&mut self, step: Step, now: u64, d: &mut Driver, blocked: bool, t: &mut Tick) -> bool {
        let at = secs(self.pass.unwrap_or_default());
        let log = |t: &mut Tick, s: String| t.out.push(Out::Log(format!("menu selftest: {s}")));
        let warn = |t: &mut Tick, s: String| t.out.push(Out::Warn(format!("menu selftest: {s}")));
        match step {
            Step::Press(key) => {
                let (bits, hold) = if self.pad { pad_for(key) } else { (0, 0) };
                if self.pressed {
                    if now < self.last_press + hold {
                        t.pad |= bits;
                        return false;
                    }
                    self.pressed = false;
                    self.steps.pop_front();
                } else {
                    if self.pad {
                        t.pad |= bits;
                    } else {
                        t.keys.push(key);
                    }
                    (self.pressed, self.last_press) = (true, now);
                }
                return false;
            }
            Step::Settle => return now >= self.last_press + SETTLE_MS,
            Step::Opened => {
                let by = if self.pad { d.menu.hints.chord.to_string() + " held" } else { "the hotkey".into() };
                if !d.menu.open {
                    warn(t, format!("{at}s: {by} did not open the menu"));
                    self.steps.clear();
                    return false;
                }
                log(t, format!("opened (title input blocked={blocked}) by {by}"));
                let want = if self.pad { Device::Pad } else { Device::Keys };
                let pairs = if d.menu.player_view() {
                    super::player::hints(d.menu.hints.device, &d.menu.hints.hotkey)
                } else {
                    d.menu.hints.pairs()
                };
                let hints: Vec<String> = pairs.into_iter().map(|(c, w)| format!("{c} {w}")).collect();
                if d.menu.hints.device == want {
                    log(t, format!("hints for the {want:?}: {}", hints.join(", ")));
                } else {
                    warn(t, format!("hints show the {:?}'s controls, not the {want:?}'s", d.menu.hints.device));
                }
                match picture(d) {
                    Ok(line) => log(t, line),
                    Err(why) => warn(t, why),
                }
                self.plan_pass(d, &at);
            }
            Step::OnTab { i, n, tab, rows } => {
                if d.menu.tab == tab {
                    log(
                        t,
                        format!("tab {}/{n} {} drawn, {rows} rows", i + 1, tab.title()),
                    );
                } else {
                    warn(
                        t,
                        format!(
                            "tab {}/{n}: expected {}, the menu shows {}",
                            i + 1,
                            tab.title(),
                            d.menu.tab.title()
                        ),
                    );
                }
            }
            Step::Grab(name) => t.out.push(Out::Grab(name)),
            Step::BackOnDisplay => {
                if d.menu.tab != Tab::DISPLAY && d.menu.tab != Tab::Player(0) {
                    warn(
                        t,
                        format!(
                            "after the last tab the menu shows {}, not Display",
                            d.menu.tab.title()
                        ),
                    );
                }
            }
            Step::Selected { row, name } => {
                if d.menu.selected != row {
                    warn(
                        t,
                        format!(
                            "{name}: row {row} not selected (row {} is)",
                            d.menu.selected
                        ),
                    );
                }
            }
            Step::Changed { name, from } => {
                let now_v = d.model.get(name).unwrap_or_default();
                let apply = d.model.apply_of(name);
                let status = d.menu.status.clone().unwrap_or_default();
                if now_v == from {
                    warn(
                        t,
                        format!("value not set: {name} stayed {from:?} ({status})"),
                    );
                } else {
                    let by = if self.pad { "RT" } else { "Right" };
                    log(
                        t,
                        format!(
                            "value set {name} {from:?} -> {now_v:?} (apply {apply:?}; menu says \"{status}\") by {by}"
                        ),
                    );
                }
            }
            Step::Restored { name, from } => {
                let now_v = d.model.get(name).unwrap_or_default();
                if now_v == from {
                    log(t, format!("value restored {name} -> {from:?} by {}", if self.pad { "LT" } else { "Left" }));
                } else {
                    warn(
                        t,
                        format!(
                            "value not restored by Left: {name} is {now_v:?}, was {from:?}; set back directly"
                        ),
                    );
                    let _ = d.model.set(name, &from);
                }
            }
            Step::FilterSearch { query } => {
                let rows = d.menu.rows(&*d.model);
                let infos = d.model.infos();
                let matched = rows.iter().filter(|r| matches!(r, Row::Setting(_))).count();
                let has_rt = rows.iter().any(|r| matches!(r, Row::Setting(i) if infos[*i].name == "VICTORY_RAY_TRACING"));
                if d.menu.search == query && matched > 0 && has_rt {
                    log(t, format!("filter search {query:?} matched {matched} rows (ray_tracing={has_rt})"));
                } else {
                    warn(t, format!("filter search {query:?} failed (search={:?} matched={matched} ray_tracing={has_rt})", d.menu.search));
                }
            }
            Step::FilterCleared => {
                if d.menu.open && !d.menu.is_filtering() && !d.menu.search_active {
                    log(t, "filter cleared".into());
                } else {
                    warn(t, format!("filter not cleared (open={} filtering={} active={})", d.menu.open, d.menu.is_filtering(), d.menu.search_active));
                }
            }
            Step::FilterChanged { name } => {
                let rows = d.menu.rows(&*d.model);
                let infos = d.model.infos();
                let count = super::state::changed_count(&*d.model, d.menu.expert);
                let has = rows.iter().any(|r| matches!(r, Row::Setting(i) if infos[*i].name == name));
                if d.menu.changed_only && count >= 1 && has {
                    log(t, format!("filter changed_only matched {count} rows (has {name}=true)"));
                } else {
                    warn(t, format!("filter changed_only failed (on={} count={count} has={has})", d.menu.changed_only));
                }
            }
            Step::FilterReset { name, from, before_changed } => {
                let now_v = d.model.get(name).unwrap_or_default();
                let count = super::state::changed_count(&*d.model, d.menu.expert);
                if now_v == from && count == before_changed {
                    log(t, format!("filter reset {name} -> {from:?} (changed={count})"));
                } else {
                    warn(t, format!("filter reset failed: {name}={now_v:?} want={from:?} changed={count} before={before_changed}"));
                    let _ = d.model.set(name, &from);
                }
            }
            Step::AdvancedOpen => {
                if d.menu.open && d.menu.advanced {
                    log(t, format!("advanced settings opened from the player menu on {}", d.menu.tab.title()));
                } else {
                    warn(t, format!("advanced settings did not open (open={} advanced={})", d.menu.open, d.menu.advanced));
                }
            }
            Step::AdvancedBack => {
                if d.menu.open && d.menu.player_view() && d.menu.tab == Tab::Player(super::player::ADVANCED) {
                    log(t, "back on the player menu's Advanced entry".into());
                } else {
                    warn(t, format!("not back on the player menu (open={} advanced={} tab={})", d.menu.open, d.menu.advanced, d.menu.tab.title()));
                }
            }
            Step::Note(why) => warn(t, why),
            Step::Closed => {
                if d.menu.open {
                    warn(t, "Esc did not close the menu".into());
                    self.steps.clear();
                    return false;
                }
                log(t, format!("closed by {}", if self.pad { "B" } else { "Esc" }));
                self.closed_at = now;
            }
            Step::InputBack => {
                if blocked && now < self.closed_at + RETURN_TIMEOUT_MS {
                    return false;
                }
                if blocked {
                    warn(
                        t,
                        format!(
                            "input NOT returned to title {RETURN_TIMEOUT_MS} ms after close (blocked=true)"
                        ),
                    );
                } else {
                    log(
                        t,
                        format!(
                            "input returned to title {} ms after close (blocked=false)",
                            now - self.closed_at
                        ),
                    );
                }
            }
        }
        true
    }

    /// The rest of a pass once the menu is open: every tab, the change and its undo, the close.
    fn plan_pass(&mut self, d: &Driver, at: &str) {
        if d.menu.player_view() {
            self.plan_player_pass(d, at);
            return;
        }
        let model = &*d.model;
        let tabs = d.menu.tabs(model);
        let n = tabs.len();
        let mut steps = Vec::new();
        for (i, &tab) in tabs.iter().enumerate() {
            let rows = super::state::rows(model, tab, d.menu.expert).len();
            steps.push(Step::Settle);
            steps.push(Step::OnTab { i, n, tab, rows });
            steps.push(Step::Grab(format!(
                "menu-{at}s-{:02}-{}.png",
                i + 1,
                file_part(tab.title())
            )));
            steps.push(Step::Press(Key::NextTab));
        }
        steps.push(Step::BackOnDisplay);
        match self.target(d) {
            Ok((row, name)) => {
                let from = model.get(name).unwrap_or_default();
                let display = super::state::rows(model, Tab::DISPLAY, d.menu.expert);
                let downs = super::state::downs_to(&display, row);
                steps.extend((0..downs).map(|_| Step::Press(Key::Down)));
                steps.push(Step::Selected { row, name });
                steps.push(Step::Press(Key::Right));
                steps.push(Step::Changed {
                    name,
                    from: from.clone(),
                });
                steps.push(Step::Settle);
                steps.push(Step::Grab(format!(
                    "menu-{at}s-live-{}.png",
                    file_part(name)
                )));
                steps.push(Step::Press(Key::Left));
                steps.push(Step::Restored { name, from: from.clone() });
                if d.menu.filter_on {
                    let before_changed = super::state::changed_count(model, d.menu.expert);
                    if !self.pad {
                        steps.push(Step::Press(Key::Search));
                        for ch in ["r", "a", "y"].into_iter().flat_map(|s| s.chars()) {
                            steps.push(Step::Press(Key::Char(ch)));
                        }
                        steps.push(Step::FilterSearch { query: "ray" });
                        steps.push(Step::Settle);
                        steps.push(Step::Grab(format!("menu-{at}s-filter-search.png")));
                        steps.push(Step::Press(Key::Esc));
                        steps.push(Step::FilterCleared);
                        steps.extend((0..downs).map(|_| Step::Press(Key::Down)));
                    }
                    steps.push(Step::Press(Key::Right));
                    steps.push(Step::Press(Key::ChangedOnly));
                    steps.push(Step::FilterChanged { name });
                    steps.push(Step::Settle);
                    steps.push(Step::Grab(format!("menu-{at}s-filter-changed.png")));
                    steps.push(Step::Press(Key::ResetRow));
                    steps.push(Step::FilterReset { name, from, before_changed });
                    steps.push(Step::Press(Key::Esc));
                    steps.push(Step::FilterCleared);
                } else {
                    steps.extend((0..downs).map(|_| Step::Press(Key::Up)));
                }
            }
            Err(why) => steps.push(Step::Note(why)),
        }
        steps.push(Step::Press(Key::Esc));
        steps.push(Step::Closed);
        steps.push(Step::InputBack);
        steps.push(Step::Settle);
        steps.push(Step::Grab(format!("menu-{at}s-closed.png")));
        self.steps.extend(steps);
    }

    /// The player view's pass: every tab and the Advanced entry, the performance overlay changed
    /// and put back, the full menu opened from Advanced and Esc back, then the close.
    fn plan_player_pass(&mut self, d: &Driver, at: &str) {
        use super::player::{self, Item};
        let model = &*d.model;
        let get = |n: &str| model.get(n);
        let tabs = player::tabs();
        let n = tabs.len();
        let mut steps = Vec::new();
        for (i, &tab) in tabs.iter().enumerate() {
            let rows = player::rows(i as u8, &get).len();
            steps.push(Step::Settle);
            steps.push(Step::OnTab { i, n, tab, rows });
            steps.push(Step::Grab(format!("menu-{at}s-player-{:02}-{}.png", i + 1, file_part(tab.title()))));
            steps.push(Step::Press(Key::NextTab));
        }
        steps.push(Step::BackOnDisplay);
        // The overlay row on Performance: Off goes up to FPS, FPS down to Off, FPS and graph
        // down to FPS (the graph is the setting that changes then).
        let perf = player::rows(2, &get);
        let row = perf.iter().position(|&i| i == Item::Overlay).unwrap_or(0);
        let shown = player::value_text(Item::Overlay, &get, None);
        let (name, there, back) = match shown.as_str() {
            "Off" => ("VICTORY_OVERLAY", Key::Right, Key::Left),
            "FPS" => ("VICTORY_OVERLAY", Key::Left, Key::Right),
            _ => ("VICTORY_FRAME_GRAPH", Key::Left, Key::Right),
        };
        let from = model.get(name).unwrap_or_default();
        steps.extend([Step::Press(Key::NextTab), Step::Press(Key::NextTab)]);
        steps.extend((0..row).map(|_| Step::Press(Key::Down)));
        steps.push(Step::Selected { row, name });
        steps.push(Step::Press(there));
        steps.push(Step::Changed { name, from: from.clone() });
        steps.push(Step::Settle);
        steps.push(Step::Grab(format!("menu-{at}s-player-live-{}.png", file_part(name))));
        steps.push(Step::Press(back));
        steps.push(Step::Restored { name, from });
        // Advanced: its entry (the last tab), the full menu, Esc back to the entry.
        steps.extend((2..player::ADVANCED).map(|_| Step::Press(Key::NextTab)));
        steps.push(Step::Press(Key::Enter));
        steps.push(Step::AdvancedOpen);
        steps.push(Step::Settle);
        steps.push(Step::Grab(format!("menu-{at}s-player-advanced.png")));
        steps.push(Step::Press(Key::Esc));
        steps.push(Step::AdvancedBack);
        steps.push(Step::Press(Key::Esc));
        steps.push(Step::Closed);
        steps.push(Step::InputBack);
        steps.push(Step::Settle);
        steps.push(Step::Grab(format!("menu-{at}s-closed.png")));
        self.steps.extend(steps);
    }

    /// The Display row to change and its setting: the plan's, else [`PREFERRED`] if Live, else
    /// the first Live on/off or choice setting.
    fn target(&self, d: &Driver) -> Result<(usize, &'static str), String> {
        let model = &*d.model;
        let infos = model.infos();
        let rows = super::state::rows(model, Tab::DISPLAY, d.menu.expert);
        let at = |name: &str| {
            rows.iter().enumerate().find_map(|(r, row)| match *row {
                Row::Setting(i) if infos[i].name == name => Some((r, infos[i].name)),
                _ => None,
            })
        };
        if let Some(name) = &self.plan.setting {
            return at(name).ok_or_else(|| format!("{name} is not on the Display tab: no value changed"));
        }
        let live = |name: &str| model.apply_of(name) == Apply::Live;
        if live(PREFERRED)
            && let Some(found) = at(PREFERRED)
        {
            return Ok(found);
        }
        rows.iter()
            .enumerate()
            .find_map(|(r, row)| match *row {
                Row::Setting(i)
                    if live(infos[i].name) && matches!(infos[i].kind, Kind::Bool | Kind::Choice(_)) =>
                {
                    Some((r, infos[i].name))
                }
                _ => None,
            })
            .ok_or_else(|| "no Live on/off or choice setting on the Display tab: no value changed".into())
    }
}

/// `display resolution=2560x1440(unset) row=1 ...; render: <Quality's line>` for the [`PICTURE`]
/// rows as the menu shows them (an unset value as what it stands for, marked `(unset)`), or which
/// of them the Display tab lacks.
fn picture(d: &Driver) -> Result<String, String> {
    let model = &*d.model;
    let infos = model.infos();
    let rows = super::state::rows(model, Tab::DISPLAY, d.menu.expert);
    let row_of = |name: &str| {
        rows.iter()
            .position(|row| matches!(*row, Row::Setting(i) if infos[i].name == name))
    };
    let mut parts = Vec::new();
    let mut missing = Vec::new();
    for &(key, name) in PICTURE {
        let Some(row) = row_of(name) else {
            missing.push(name);
            continue;
        };
        let value = model.get(name).filter(|v| !v.trim().is_empty());
        let default = match rows[row] {
            Row::Setting(i) if !infos[i].default.is_empty() => infos[i].default,
            _ => "default",
        };
        let shown = match (value, model.effective(name)) {
            (Some(v), _) => v,
            (None, Some(e)) => format!("{e}(unset)"),
            (None, None) => format!("{default}(unset)"),
        };
        parts.push(format!("{key}={shown} row={row}"));
    }
    if !missing.is_empty() {
        return Err(format!("display rows missing from the Display tab: {}", missing.join(", ")));
    }
    let render = model.detail("VICTORY_UPSCALE").unwrap_or_else(|| "the title's".into());
    let rt = model.detail("VICTORY_RAY_TRACING").unwrap_or_default();
    Ok(format!("display {}; render: {render}; rt: {rt}", parts.join(" ")))
}

#[cfg(test)]
mod tests {
    use super::super::model::{Registry, registry_lock};
    use super::*;

    #[test]
    fn plans_parse() {
        assert_eq!(
            parse("120, 60,60"),
            Some(Plan { at_ms: vec![60_000, 120_000], setting: None })
        );
        assert_eq!(
            parse("30.5:VICTORY_FFX_SCALE"),
            Some(Plan { at_ms: vec![30_500], setting: Some("VICTORY_FFX_SCALE".into()) })
        );
        assert_eq!(parse(""), None);
        assert_eq!(parse("soon"), None);
        assert_eq!(parse(":VICTORY_OVERLAY"), None);
    }

    /// Polls the selftest and the driver as the window does, every 30 ms up to `until`.
    fn run(test: &mut Selftest, d: &mut Driver, until: u64) -> Vec<Out> {
        let mut out = Vec::new();
        for now in (0..until).step_by(30) {
            let blocked = d.blocked();
            let t = test.tick(now, d, blocked, false);
            d.tick(now, &t.keys, t.pad, 0);
            out.extend(t.out);
        }
        out
    }

    #[test]
    fn a_pass_opens_steps_every_tab_flips_a_live_setting_back_and_gives_the_input_back() {
        let _lock = registry_lock();
        let mut d = Driver::new(Box::new(Registry::default()));
        let before = d.model.get(PREFERRED);
        let tabs = d.menu.tabs(&*d.model);
        let mut test = Selftest::new(parse("1").unwrap());
        let out = run(&mut test, &mut d, 30_000);
        let logs: Vec<&str> = out
            .iter()
            .filter_map(|o| match o {
                Out::Log(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        let warns: Vec<&Out> = out.iter().filter(|o| matches!(o, Out::Warn(_))).collect();
        assert!(warns.is_empty(), "{warns:?}");
        let has = |s: &str| logs.iter().any(|l| l.contains(s));
        assert!(has("menu selftest: pass at 1s starts"));
        assert!(has("menu selftest: opened (title input blocked=true)"));
        assert!(
            logs.iter().any(|l| l.starts_with("menu selftest: display resolution=")
                && l.contains(" upscaler=")
                && l.contains(" quality=")
                && l.contains(" ray_tracing=")
                && l.contains("; render: ")),
            "{logs:#?}"
        );
        for (i, tab) in tabs.iter().enumerate() {
            assert!(has(&format!("tab {}/{} {} drawn", i + 1, tabs.len(), tab.title())), "{tab:?}");
        }
        assert!(has("value set VICTORY_OVERLAY \"1\" -> \"0\" (apply Live"), "{logs:#?}");
        assert!(has("value restored VICTORY_OVERLAY -> \"1\""));
        assert!(has("menu selftest: closed"));
        assert!(has("input returned to title"));
        assert!(has("pass at 1s done"));
        let grabs: Vec<&str> = out
            .iter()
            .filter_map(|o| match o {
                Out::Grab(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(grabs.len(), tabs.len() + 2);
        assert_eq!(grabs[0], "menu-1s-01-display.png");
        assert_eq!(grabs[tabs.len()], "menu-1s-live-victory_overlay.png");
        assert_eq!(*grabs.last().unwrap(), "menu-1s-closed.png");
        assert!(!d.menu.open && !d.blocked());
        assert_eq!(d.model.get(PREFERRED), before);
        assert!(d.model.pending_restart().is_empty());
        let _ = d.model.set(PREFERRED, "");
    }

    /// `VICTORY_MENU_PLAYER=1`: a keys pass and a pad pass step the player tabs and the Advanced
    /// entry, flip the overlay and put it back, open the full menu and come back, then close.
    #[test]
    fn player_passes_step_its_tabs_open_advanced_and_come_back() {
        let _lock = registry_lock();
        struct Off;
        impl Drop for Off {
            fn drop(&mut self) {
                let _ = victory_core::settings::set("VICTORY_MENU_PLAYER", "");
            }
        }
        let _off = Off;
        victory_core::settings::set("VICTORY_MENU_PLAYER", "1").unwrap();
        let mut d = Driver::new(Box::new(Registry::default()));
        assert!(d.menu.player);
        let mut test = Selftest::new(parse("1,40").unwrap());
        let out = run(&mut test, &mut d, 80_000);
        let warns: Vec<&Out> = out.iter().filter(|o| matches!(o, Out::Warn(_))).collect();
        assert!(warns.is_empty(), "{warns:?}");
        let logs: Vec<&str> = out.iter().filter_map(|o| match o { Out::Log(s) => Some(s.as_str()), _ => None }).collect();
        let count = |s: &str| logs.iter().filter(|l| l.contains(s)).count();
        for (i, title) in super::super::player::TITLES.iter().enumerate() {
            assert_eq!(count(&format!("tab {}/5 {title} drawn", i + 1)), 2, "{logs:#?}");
        }
        assert_eq!(count("value set VICTORY_OVERLAY \"1\" -> \"0\""), 2, "{logs:#?}");
        assert_eq!(count("value restored VICTORY_OVERLAY -> \"1\""), 2);
        assert_eq!(count("advanced settings opened from the player menu"), 2);
        assert_eq!(count("back on the player menu's Advanced entry"), 2);
        assert_eq!(count("input returned to title"), 2);
        assert!(count("hints for the Pad: D-pad select") == 1, "{logs:#?}");
        let grabs: Vec<&str> = out.iter().filter_map(|o| match o { Out::Grab(s) => Some(s.as_str()), _ => None }).collect();
        assert_eq!(grabs[0], "menu-1s-player-01-display.png");
        assert_eq!(grabs[3], "menu-1s-player-04-game.png");
        assert_eq!(grabs[4], "menu-1s-player-05-advanced.png");
        assert!(grabs.contains(&"menu-1s-player-advanced.png"));
        assert!(!d.menu.open && !d.blocked());
        assert!(d.model.pending_restart().is_empty());
        let _ = d.model.set(PREFERRED, "");
    }

    /// The second pass is the pad's: the chord opens it, RB steps the tabs, RT/LT change and
    /// undo, B closes, and the hints name the pad's buttons.
    #[test]
    fn every_second_pass_uses_the_pad() {
        let _lock = registry_lock();
        let mut d = Driver::new(Box::new(Registry::default()));
        let before = d.model.get(PREFERRED);
        let tabs = d.menu.tabs(&*d.model).len();
        let mut test = Selftest::new(parse("1,40").unwrap());
        let out = run(&mut test, &mut d, 80_000);
        let warns: Vec<&Out> = out.iter().filter(|o| matches!(o, Out::Warn(_))).collect();
        assert!(warns.is_empty(), "{warns:?}");
        let logs: Vec<&str> = out
            .iter()
            .filter_map(|o| match o {
                Out::Log(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        let has = |s: &str| logs.iter().any(|l| l.contains(s));
        for line in [
            "pass at 1s starts by keys",
            "by the hotkey",
            "by Right",
            "by Left",
            "closed by Esc",
            "pass at 40s starts by pad",
            "opened (title input blocked=true) by View + Menu held",
            "hints for the Pad: A change, B close, LB RB tabs, LT RT value, Y expert, View + Menu hold open, close",
            "by RT",
            "by LT",
            "closed by B",
            &format!("tab {tabs}/{tabs}"),
            "pass at 40s done",
        ] {
            assert!(has(line), "{line}: {logs:#?}");
        }
        assert_eq!(logs.iter().filter(|l| l.contains("input returned to title")).count(), 2);
        assert!(!d.menu.open && !d.blocked());
        assert_eq!(d.model.get(PREFERRED), before);
        let _ = d.model.set(PREFERRED, "");
    }

    #[test]
    fn a_pass_with_the_menu_open_is_skipped_and_a_named_setting_off_display_is_reported() {
        let _lock = registry_lock();
        let mut d = Driver::new(Box::new(Registry::default()));
        d.tick(0, &[Key::Hotkey], 0, 0);
        d.tick(30, &[], 0, 0);
        let mut test = Selftest::new(parse("0.1,5:VICTORY_MENU").unwrap());
        let out = run(&mut test, &mut d, 300);
        assert!(matches!(&out[..], [Out::Warn(w)] if w.contains("0.1s skipped")), "{out:?}");
        d.tick(400, &[Key::Esc], 0, 0);
        d.tick(430, &[], 0, 0);
        let out = run(&mut test, &mut d, 30_000);
        assert!(out.iter().any(|o| matches!(o, Out::Warn(w) if w.contains("VICTORY_MENU is not on the Display tab"))));
        assert!(out.iter().any(|o| matches!(o, Out::Log(l) if l.contains("input returned to title"))));
        assert!(!d.blocked());
    }

    #[test]
    fn selftest_with_filter_exercises_search_changed_only_and_reset_on_keys_and_pad() {
        struct Clear(&'static [&'static str]);
        impl Drop for Clear {
            fn drop(&mut self) {
                for &n in self.0 {
                    let _ = victory_core::settings::set(n, "");
                }
            }
        }
        let _lock = registry_lock();
        let _clear = Clear(&[PREFERRED, "VICTORY_MENU_FILTER"]);
        victory_core::settings::set("VICTORY_MENU_FILTER", "1").unwrap();
        let mut d = Driver::new(Box::new(Registry::default()));
        let before = d.model.get(PREFERRED);
        let mut test = Selftest::new(parse("1,40").unwrap());
        let out = run(&mut test, &mut d, 90_000);
        let warns: Vec<&Out> = out.iter().filter(|o| matches!(o, Out::Warn(_))).collect();
        assert!(warns.is_empty(), "{warns:?}");
        let logs: Vec<&str> = out.iter().filter_map(|o| match o { Out::Log(s) => Some(s.as_str()), _ => None }).collect();
        let grabs: Vec<&str> = out.iter().filter_map(|o| match o { Out::Grab(s) => Some(s.as_str()), _ => None }).collect();
        for needle in [
            "; rt: Off: ",
            "filter search \"ray\" matched",
            "filter cleared",
            "filter changed_only matched 2 rows (has VICTORY_OVERLAY=true)",
            "filter reset VICTORY_OVERLAY -> \"1\" (changed=1)",
            "pass at 40s done",
        ] {
            assert!(logs.iter().any(|l| l.contains(needle)), "{needle}: {logs:#?}");
        }
        assert!(grabs.contains(&"menu-1s-filter-search.png"), "{grabs:?}");
        assert!(grabs.contains(&"menu-1s-filter-changed.png"), "{grabs:?}");
        assert!(grabs.contains(&"menu-40s-filter-changed.png"), "{grabs:?}");
        assert!(!d.menu.open && !d.blocked());
        assert_eq!(d.model.get(PREFERRED), before);
    }
}
