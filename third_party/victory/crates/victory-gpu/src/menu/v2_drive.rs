//! (El1xr) `VICTORY_MENU_V2_DRIVE`: a scripted walk through the F8 trainer for runs nobody
//! watches, so a gpud request can picture each menu level. `40:open;42:shot root;43:down;...`:
//! at each time (seconds since the trainer window was made) one step: `open` (the hotkey),
//! `up`, `down`, `left`, `right`, `enter`, `back`, `fav`, `search`, `page`, `type <text>` (one
//! letter a poll), `shot <name>` (the next presented frame with the menu over it, into
//! `VICTORY_SNAP_DIR/<name>.png`), `top` (opens the menu at its first page whatever state it is
//! in), `go <row label>` (puts the cursor on the first row whose label starts with it, so a walk
//! does not depend on how many rows lie between). A key is held for one poll and let go for the next. With no
//! plan nothing here runs; it has no OS calls.

use std::collections::VecDeque;

use super::input::Key;
use super::selftest::{Out, Tick};

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Key(Key),
    Type(String),
    Shot(String),
    Top,
    Go(String),
}

/// What the window does for a step the keys cannot say.
#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    Top,
    Go(String),
}

pub const VAR: &str = "VICTORY_MENU_V2_DRIVE";

/// `(ms, step)` in time order; `None` when nothing in `text` is usable.
pub fn parse(text: &str) -> Option<Vec<(u64, Step)>> {
    let mut plan: Vec<(u64, Step)> = text
        .split(';')
        .filter_map(|item| {
            let (t, what) = item.trim().split_once(':')?;
            let secs = t
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|s| s.is_finite() && *s >= 0.0)?;
            let what = what.trim();
            let (word, arg) = what.split_once(' ').unwrap_or((what, ""));
            let step = match word {
                "open" | "close" => Step::Key(Key::Hotkey),
                "up" => Step::Key(Key::Up),
                "down" => Step::Key(Key::Down),
                "left" => Step::Key(Key::Left),
                "right" => Step::Key(Key::Right),
                "enter" => Step::Key(Key::Enter),
                "back" => Step::Key(Key::Esc),
                "fav" => Step::Key(Key::ResetRow),
                "search" => Step::Key(Key::Search),
                "page" => Step::Key(Key::NextTab),
                "type" if !arg.is_empty() => Step::Type(arg.to_string()),
                "shot" if !arg.is_empty() => Step::Shot(format!("{}.png", arg.trim())),
                "top" => Step::Top,
                "go" if !arg.is_empty() => Step::Go(arg.trim().to_string()),
                _ => return None,
            };
            Some(((secs * 1000.0) as u64, step))
        })
        .collect();
    plan.sort_by_key(|(t, _)| *t);
    (!plan.is_empty()).then_some(plan)
}

/// A plan from a serve `drive` command, waiting for the trainer window (`take_request`).
static REQUEST: std::sync::Mutex<Option<Vec<(u64, Step)>>> = std::sync::Mutex::new(None);

/// A serve `drive` command: `text` (this module's plan syntax; empty: stop) replaces the walk at
/// the window's next tick, its times counted from then. The steps it holds.
pub fn request(text: &str) -> Result<usize, String> {
    let plan = if text.trim().is_empty() {
        Vec::new()
    } else {
        parse(text).ok_or_else(|| format!("no usable drive step in {text:?}"))?
    };
    let n = plan.len();
    *REQUEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(plan);
    Ok(n)
}

/// The plan of the last `request` not taken yet.
pub fn take_request() -> Option<Vec<(u64, Step)>> {
    REQUEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
}

/// The plan as it runs: the steps due, and whether the last poll held a key.
pub struct Drive {
    plan: VecDeque<(u64, Step)>,
    /// The window time (ms) the plan's times count from: 0, or when a `drive` request came.
    origin: u64,
    keys: VecDeque<Key>,
    held: bool,
    /// A step for the window, taken by [`Drive::take`].
    pending: Option<Do>,
}

impl Drive {
    pub fn new(plan: Vec<(u64, Step)>) -> Self {
        Self::starting_at(plan, 0)
    }

    /// A plan whose times count from `origin` (ms since the window was made).
    pub fn starting_at(plan: Vec<(u64, Step)>, origin: u64) -> Self {
        Drive {
            plan: plan.into(),
            origin,
            keys: VecDeque::new(),
            held: false,
            pending: None,
        }
    }

    pub fn take(&mut self) -> Option<Do> {
        self.pending.take()
    }

    /// One poll at `now` (ms since the window was made).
    pub fn tick(&mut self, now: u64) -> Tick {
        let now = now.saturating_sub(self.origin);
        let mut t = Tick::default();
        if self.held {
            self.held = false;
            return t;
        }
        if self.keys.is_empty() {
            while let Some((at, step)) = self.plan.front().cloned() {
                if at > now {
                    break;
                }
                self.plan.pop_front();
                match step {
                    Step::Key(k) => self.keys.push_back(k),
                    Step::Type(s) => self.keys.extend(s.chars().map(Key::Char)),
                    Step::Top => self.pending = Some(Do::Top),
                    Step::Go(label) => self.pending = Some(Do::Go(label)),
                    Step::Shot(name) => {
                        t.out.push(Out::Log(format!(
                            "menu v2 drive: shot {name} at {:.1}s",
                            now as f64 / 1000.0
                        )));
                        t.out.push(Out::Grab(name));
                        return t;
                    }
                }
                break;
            }
        }
        if let Some(k) = self.keys.pop_front() {
            t.keys.push(k);
            self.held = true;
        }
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_parse_in_time_order_and_keys_are_let_go_between() {
        let plan = parse("41:shot root; 40:open ;42:down;43:type ab;44:bogus;x:down").unwrap();
        assert_eq!(plan.len(), 4);
        assert_eq!(plan[0], (40_000, Step::Key(Key::Hotkey)));
        assert_eq!(plan[1], (41_000, Step::Shot("root.png".into())));
        let mut d = Drive::new(plan);
        assert!(d.tick(39_000).keys.is_empty());
        assert_eq!(d.tick(40_000).keys, [Key::Hotkey]);
        assert!(d.tick(40_030).keys.is_empty(), "let go");
        assert!(d.tick(40_060).keys.is_empty() && d.tick(40_090).out.is_empty());
        assert_eq!(d.tick(41_000).out[1], Out::Grab("root.png".into()));
        assert_eq!(d.tick(42_000).keys, [Key::Down]);
        d.tick(42_030);
        assert_eq!(d.tick(43_000).keys, [Key::Char('a')]);
        d.tick(43_030);
        assert_eq!(d.tick(43_060).keys, [Key::Char('b')]);
        assert!(parse("nothing").is_none());
        let mut d = Drive::new(parse("1:top;2:go Pistols").unwrap());
        d.tick(1000);
        assert_eq!(d.take(), Some(Do::Top));
        d.tick(2000);
        assert_eq!(d.take(), Some(Do::Go("Pistols".into())));
        assert_eq!(d.take(), None);
    }

    #[test]
    fn a_requested_plan_counts_from_its_origin_and_an_empty_one_stops() {
        assert_eq!(request("2:down;1:open"), Ok(2));
        let plan = take_request().unwrap();
        assert_eq!(take_request(), None);
        let mut d = Drive::starting_at(plan, 50_000);
        assert!(d.tick(50_500).keys.is_empty());
        assert_eq!(d.tick(51_000).keys, vec![Key::Hotkey]);
        assert!(request("1:nope").is_err());
        assert_eq!(request(""), Ok(0));
        assert_eq!(take_request(), Some(Vec::new()));
    }
}
