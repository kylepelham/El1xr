//! (El1xr, #428) `VICTORY_PC_CONTROLS=1` (default off): keyboard and mouse as PC controls for the
//! keyboard's stand-in pad, in place of `FALLBACK_BUTTONS` / `VICTORY_KBM_GTA`. Only while no pad
//! is connected; pads are untouched.
//!
//! The title reads only gamepad and keyboard readings (`VICTORY_INPUT_TRACE`: current-reading
//! kinds 0x40000 and 0x10, never the mouse kind 0x20), so everything here reaches it as a pad:
//! - **Bindings per context** ([`Context`]): a key does what the same key does in GTA V on PC,
//!   translated to the pad button the title wants in that context (W is the left stick on foot,
//!   the right trigger in a vehicle; Space jumps on foot, is the handbrake in a vehicle). Keys
//!   with one meaning everywhere (Esc, Enter, Backspace, arrows) are bound in both.
//! - **Context** ([`Tracker`]): the enter-vehicle key starts entering; the title then walks the
//!   player to the vehicle and seats them, so the player's ped moving with no movement key held
//!   ([`ENTER_MOVED_M`]) confirms it (position from the trainer's natives,
//!   `victory_gpu::modmenu::pc_context`); a movement key cancels, as it does in the game. With no
//!   position a timer decides ([`Config::enter_s`]). The same key in a vehicle leaves it;
//!   [`Config::context_key`] flips the context by hand.
//! - **Digital to analog**: movement keys push the stick to its end (no dead zone loss), the walk
//!   key scales it ([`Config::walk`]), triggers are full pulls.
//! - **Mouse look** ([`Look`]): mouse counts become a camera turn rate (degrees per count), and
//!   the stick value that gives that rate is read back through the title's measured stick
//!   response ([`Curve`]: dead zone and curve inverted), so the turn is linear in the counts up
//!   to the title's top rate, with no dead zone swallowing small moves.
//!
//! Bindings live in `%LOCALAPPDATA%\victory\controls.txt` ([`Config::parse`], written with the
//! defaults on first use). `VICTORY_PC_SCRIPT` ([`Script`]) holds keys and mouse moves at set
//! seconds after the world's first frame, for proof runs.

use super::{
    A, B, DOWN, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, PadState, RIGHT, RIGHT_SHOULDER,
    RIGHT_STICK, UP, VIEW, X, Y,
};

/// Virtual keys of the mouse buttons, as the bindings name them.
pub const VK_LMB: u8 = 0x01;
pub const VK_RMB: u8 = 0x02;
pub const VK_MMB: u8 = 0x04;
pub const VK_X1: u8 = 0x05;
pub const VK_X2: u8 = 0x06;

/// Entering counts as done once the ped moved this far with no movement key held (metres).
pub const ENTER_MOVED_M: f32 = 0.6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Context {
    Foot,
    Vehicle,
}

impl Context {
    fn other(self) -> Context {
        match self {
            Context::Foot => Context::Vehicle,
            Context::Vehicle => Context::Foot,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Context::Foot => "foot",
            Context::Vehicle => "vehicle",
        }
    }
}

/// What a bound key puts on the pad.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Out {
    Buttons(u32),
    LeftTrigger,
    RightTrigger,
    LeftX(f32),
    LeftY(f32),
    RightX(f32),
    RightY(f32),
    /// Scales the left stick (walk).
    Walk,
    /// Enters or leaves a vehicle as well as its other outputs ([`Tracker`]).
    EnterExit,
}

fn out(name: &str) -> Option<Out> {
    Some(match name.trim().to_ascii_uppercase().as_str() {
        "A" => Out::Buttons(A),
        "B" => Out::Buttons(B),
        "X" => Out::Buttons(X),
        "Y" => Out::Buttons(Y),
        "LB" => Out::Buttons(LEFT_SHOULDER),
        "RB" => Out::Buttons(RIGHT_SHOULDER),
        "LS" => Out::Buttons(LEFT_STICK),
        "RS" => Out::Buttons(RIGHT_STICK),
        "MENU" => Out::Buttons(MENU),
        "VIEW" => Out::Buttons(VIEW),
        "UP" => Out::Buttons(UP),
        "DOWN" => Out::Buttons(DOWN),
        "LEFT" => Out::Buttons(LEFT),
        "RIGHT" => Out::Buttons(RIGHT),
        "LT" => Out::LeftTrigger,
        "RT" => Out::RightTrigger,
        "LX+" => Out::LeftX(1.0),
        "LX-" => Out::LeftX(-1.0),
        "LY+" => Out::LeftY(1.0),
        "LY-" => Out::LeftY(-1.0),
        "RX+" => Out::RightX(1.0),
        "RX-" => Out::RightX(-1.0),
        "RY+" => Out::RightY(1.0),
        "RY-" => Out::RightY(-1.0),
        "WALK" => Out::Walk,
        "ENTER" => Out::EnterExit,
        _ => return None,
    })
}

/// A key's virtual key from its name: a letter or digit, `F1`-`F12`, a named key, a mouse
/// button, or `0x..`.
pub fn key(name: &str) -> Option<u8> {
    let n = name.trim();
    let upper = n.to_ascii_uppercase();
    if n.len() == 1 && n.as_bytes()[0].is_ascii_alphanumeric() {
        return Some(upper.as_bytes()[0]);
    }
    if let Some(f) = upper.strip_prefix('F').and_then(|f| f.parse::<u8>().ok()) {
        return (1..=12).contains(&f).then_some(0x6F + f);
    }
    if let Some(hex) = upper.strip_prefix("0X") {
        return u8::from_str_radix(hex, 16).ok();
    }
    Some(match upper.as_str() {
        "LMB" => VK_LMB,
        "RMB" => VK_RMB,
        "MMB" => VK_MMB,
        "X1" => VK_X1,
        "X2" => VK_X2,
        "BACK" | "BACKSPACE" => 0x08,
        "TAB" => 0x09,
        "ENTER" => 0x0D,
        "ESC" => 0x1B,
        "SPACE" => 0x20,
        "LEFT" => 0x25,
        "UP" => 0x26,
        "RIGHT" => 0x27,
        "DOWN" => 0x28,
        "HOME" => 0x24,
        "END" => 0x23,
        "LSHIFT" => 0xA0,
        "RSHIFT" => 0xA1,
        "LCTRL" => 0xA2,
        "RCTRL" => 0xA3,
        "LALT" => 0xA4,
        "RALT" => 0xA5,
        "TILDE" => 0xC0,
        _ => return None,
    })
}

/// One binding: the contexts it holds in, the key, what it puts on the pad.
#[derive(Clone, Debug, PartialEq)]
pub struct Bind {
    pub foot: bool,
    pub vehicle: bool,
    pub vk: u8,
    pub outs: Vec<Out>,
}

/// A stick response, measured: stick deflection (0 to 1) to camera turn rate (degrees per
/// second), rising. The rate is 0 up to the first point (the dead zone).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Curve(pub Vec<(f32, f32)>);

impl Curve {
    /// The stick deflection that turns at `rate` degrees per second (0 for 0), at most the
    /// curve's last point; linear between points.
    pub fn stick_for(&self, rate: f32) -> f32 {
        let p = &self.0;
        let rate = rate.abs();
        if rate <= 0.0 || p.is_empty() {
            return 0.0;
        }
        let mut below = (p[0].0, 0.0);
        for &(s, r) in p {
            if rate <= r {
                let t = if r > below.1 {
                    (rate - below.1) / (r - below.1)
                } else {
                    1.0
                };
                return below.0 + (s - below.0) * t;
            }
            below = (s, r);
        }
        below.0
    }

    fn parse(v: &str) -> Option<Curve> {
        let mut points = Vec::new();
        for pair in v.split_whitespace() {
            let (s, r) = pair.split_once(':')?;
            points.push((s.parse().ok()?, r.parse().ok()?));
        }
        let rising = points
            .windows(2)
            .all(|w: &[(f32, f32)]| w[1].0 > w[0].0 && w[1].1 >= w[0].1);
        (!points.is_empty() && rising).then_some(Curve(points))
    }
}

/// Mouse look settings.
#[derive(Clone, Debug, PartialEq)]
pub struct LookSettings {
    /// Camera degrees per mouse count.
    pub deg_per_count: f32,
    pub invert_y: bool,
    /// The title's response: stick to degrees per second, yaw and pitch.
    pub yaw: Curve,
    pub pitch: Curve,
    /// Seconds of mouse movement averaged into one rate (the title samples once a frame).
    pub window_s: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub binds: Vec<Bind>,
    pub look: LookSettings,
    /// How far the walk key leaves the stick.
    pub walk: f32,
    /// Seconds after the enter key that decide entering when the player's position is unknown.
    pub enter_s: f32,
    /// Flips the context by hand.
    pub context_key: u8,
}

/// The title's measured right-stick response, stick to degrees per second
/// (runs pcinput_r2 to r4: dead zone about 0.29, then about quadratic; past 0.9 the turn speeds
/// up the longer the stick is held, so the curves stop at 0.9).
///
/// The held-stick sweeps (runs pcinput_r2, r3) gave 0.35:0.46 ... 0.9:47.5 (yaw) and 0.35:0.36 ...
/// 0.9:38 (pitch); mouse sweeps through those curves (run pcinput_r11, 25 to 450 counts a second,
/// both axes) turned at 0.73 of the asked rate, steadily (R^2 0.98), so the rates here are the
/// sweeps' times 0.73: the camera turns at the rate asked. The last point sends a faster mouse to
/// full deflection, where the title's own turn speeds up.
pub const YAW_CURVE: &str = "0.29:0 0.35:0.34 0.45:2.4 0.6:9.0 0.7:15.7 0.8:24.2 0.9:34.7 1.0:90";
pub const PITCH_CURVE: &str = "0.3:0 0.35:0.26 0.45:1.37 0.6:5.7 0.7:11.2 0.8:19.7 0.9:27.7 1.0:60";

/// The line that marks `controls.txt` as written by this version ([`DEFAULT_TEXT`]).
pub const VERSION_LINE: &str = "# version 3 ";

/// The line every `controls.txt` the controls wrote begins with.
pub const HEADER: &str = "# El1xr PC controls (VICTORY_PC_CONTROLS=1).";

/// Whether `text` is a `controls.txt` an older version wrote: it set the look speed and curves
/// of its day as plain lines, which would pin them over the built-in ones.
pub fn outdated(text: &str) -> bool {
    text.starts_with(HEADER) && !text.lines().any(|l| l.starts_with(VERSION_LINE))
}

/// The defaults, as written to `controls.txt`.
pub const DEFAULT_TEXT: &str = "\
# El1xr PC controls (VICTORY_PC_CONTROLS=1). Lines: <context> <key> = <pad output>[ <pad output>...]
# version 3 (a file written by an older version is set aside as controls.txt.bak and rewritten)
# context: foot, vehicle or all. Keys: letters, digits, F1-F12, Space Enter Esc Tab Back Up Down
# Left Right Home End LShift RShift LCtrl RCtrl LAlt RAlt Tilde, mouse LMB RMB MMB X1 X2, or 0x..
# Pad outputs: A B X Y LB RB LS RS MENU VIEW UP DOWN LEFT RIGHT LT RT LX+ LX- LY+ LY- RX+ RX- RY+
# RY-, WALK (scales the left stick), ENTER (enters or leaves a vehicle: switches the context).
all Esc = MENU
all P = MENU
all Enter = A
all Back = B
all Up = UP
all Down = DOWN
all Left = LEFT
all Right = RIGHT
all V = VIEW
all F = Y ENTER
all Tab = LB
foot W = LY+
foot S = LY-
foot A = LX-
foot D = LX+
foot LAlt = WALK
foot Space = A
foot LShift = X
foot R = B
foot Q = RB
foot C = LS
foot LCtrl = LS
foot E = RIGHT
foot T = UP
foot LMB = RT
foot RMB = LT
foot MMB = RS
foot I = RY+
foot K = RY-
foot J = RX-
foot L = RX+
vehicle W = RT
vehicle S = LT
vehicle A = LX-
vehicle D = LX+
vehicle Up = RT
vehicle Down = LT
vehicle Space = RB
vehicle E = LS
vehicle H = RIGHT
vehicle LShift = X
vehicle Q = LB
vehicle C = RS
vehicle LMB = RT
vehicle RMB = LT
vehicle I = RY+
vehicle K = RY-
vehicle J = RX-
vehicle L = RX+
# Settings: set <name> = <value>; the built-in values are shown, remove the # to change one.
# Mouse look speed and invert are also in the F9 menu (Game tab).
# set deg_per_count = 0.03
# set invert_y = 0
# set walk = 0.45
# set enter_s = 2.5
# set context_key = Home
# set look_window_s = 0.05
# The title's stick response, measured in game and built in; set these only to override it
# (stick:degrees per second, rising; the first point is the dead zone).
# set yaw_curve = 0.29:0 0.5:5 0.9:50
# set pitch_curve = 0.3:0 0.5:3 0.9:40
";

impl Default for Config {
    fn default() -> Self {
        Config::parse(DEFAULT_TEXT).0
    }
}

impl Config {
    /// The bindings and settings of `text`, over nothing: a bound key holds only what `text`
    /// binds. Lines that do not parse are returned, to be logged.
    pub fn parse(text: &str) -> (Config, Vec<String>) {
        let mut c = Config {
            binds: Vec::new(),
            look: LookSettings {
                deg_per_count: 0.03,
                invert_y: false,
                yaw: Curve::parse(YAW_CURVE).unwrap_or_default(),
                pitch: Curve::parse(PITCH_CURVE).unwrap_or_default(),
                window_s: 0.05,
            },
            walk: 0.45,
            enter_s: 2.5,
            context_key: 0x24,
        };
        let mut bad = Vec::new();
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if !c.line(line) {
                bad.push(line.to_owned());
            }
        }
        (c, bad)
    }

    fn line(&mut self, line: &str) -> bool {
        let Some((head, value)) = line.split_once('=') else {
            return false;
        };
        let mut head = head.split_whitespace();
        let (Some(scope), Some(name), None) = (head.next(), head.next(), head.next()) else {
            return false;
        };
        let value = value.trim();
        if scope == "set" {
            return self.set(name, value);
        }
        let (foot, vehicle) = match scope {
            "all" => (true, true),
            "foot" => (true, false),
            "vehicle" => (false, true),
            _ => return false,
        };
        let (Some(vk), Some(outs)) = (
            key(name),
            value
                .split_whitespace()
                .map(out)
                .collect::<Option<Vec<_>>>(),
        ) else {
            return false;
        };
        self.binds.push(Bind {
            foot,
            vehicle,
            vk,
            outs,
        });
        true
    }

    fn set(&mut self, name: &str, v: &str) -> bool {
        let num = || v.parse::<f32>().ok().filter(|n| n.is_finite() && *n >= 0.0);
        match name {
            "deg_per_count" => num().map(|n| self.look.deg_per_count = n).is_some(),
            "invert_y" => matches!(v, "0" | "1")
                .then(|| self.look.invert_y = v == "1")
                .is_some(),
            "walk" => num().map(|n| self.walk = n.min(1.0)).is_some(),
            "enter_s" => num().map(|n| self.enter_s = n).is_some(),
            "look_window_s" => num()
                .filter(|n| *n > 0.0)
                .map(|n| self.look.window_s = n)
                .is_some(),
            "context_key" => key(v).map(|k| self.context_key = k).is_some(),
            "yaw_curve" => Curve::parse(v).map(|c| self.look.yaw = c).is_some(),
            "pitch_curve" => Curve::parse(v).map(|c| self.look.pitch = c).is_some(),
            _ => false,
        }
    }

    /// Whether any binding, in either context, uses `vk`.
    pub fn uses(&self, vk: u8) -> bool {
        self.binds.iter().any(|b| b.vk == vk)
    }

    fn bound(&self, context: Context, vk: u8) -> impl Iterator<Item = &Bind> {
        self.binds.iter().filter(move |b| {
            b.vk == vk
                && match context {
                    Context::Foot => b.foot,
                    Context::Vehicle => b.vehicle,
                }
        })
    }

    /// Whether `vk` is a movement key on foot (cancels entering a vehicle).
    fn moves(&self, vk: u8) -> bool {
        self.bound(Context::Foot, vk).any(|b| {
            b.outs
                .iter()
                .any(|o| matches!(o, Out::LeftX(_) | Out::LeftY(_)))
        })
    }

    fn enters(&self, context: Context, vk: u8) -> bool {
        self.bound(context, vk)
            .any(|b| b.outs.contains(&Out::EnterExit))
    }
}

/// The pad for the keys held (mouse buttons as [`VK_LMB`]...) in `context`, before mouse look.
pub fn pad(config: &Config, context: Context, held: &[u8]) -> PadState {
    let mut pad = PadState::default();
    let (mut lx, mut ly, mut rx, mut ry) = (0.0, 0.0, 0.0, 0.0);
    let mut walk = false;
    for &vk in held {
        for b in config.bound(context, vk) {
            for o in &b.outs {
                match *o {
                    Out::Buttons(bits) => pad.buttons |= bits,
                    Out::LeftTrigger => pad.left_trigger = 1.0,
                    Out::RightTrigger => pad.right_trigger = 1.0,
                    Out::LeftX(v) => lx += v,
                    Out::LeftY(v) => ly += v,
                    Out::RightX(v) => rx += v,
                    Out::RightY(v) => ry += v,
                    Out::Walk => walk = true,
                    Out::EnterExit => {}
                }
            }
        }
    }
    let f32_clamp = |v: f32| v.clamp(-1.0, 1.0);
    let (lx, ly) = (f32_clamp(lx), f32_clamp(ly));
    // A diagonal stays at the stick's end (unit length), as a pad's would.
    let len = (lx * lx + ly * ly).sqrt();
    let scale = if len > 1.0 { 1.0 / len } else { 1.0 } * if walk { config.walk } else { 1.0 };
    pad.left_x = lx * scale;
    pad.left_y = ly * scale;
    pad.right_x = f32_clamp(rx);
    pad.right_y = f32_clamp(ry);
    pad
}

/// The context, from the enter key, movement keys and the player's position.
#[derive(Clone, Debug, PartialEq)]
pub struct Tracker {
    pub context: Context,
    /// Entering a vehicle since (seconds) from (the player's position then).
    entering: Option<(f64, Option<[f32; 3]>)>,
    held: Vec<u8>,
    /// What the game last said: the player is seated in a vehicle.
    seated: Option<bool>,
}

impl Default for Tracker {
    fn default() -> Self {
        Tracker {
            context: Context::Foot,
            entering: None,
            held: Vec::new(),
            seated: None,
        }
    }
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

impl Tracker {
    /// Takes one poll: the keys held at `now` (seconds), the player's position if known, and
    /// whether the game says the player is seated in a vehicle (`None`: not known). Returns a
    /// line when the context changed or entering started or ended, for the log.
    ///
    /// With the game's word the context follows it (a change of it); the context key still flips
    /// the context by hand until the game's word next changes. Without it, the enter key, the
    /// player's own move and a timer decide.
    pub fn update(
        &mut self,
        config: &Config,
        now: f64,
        held: &[u8],
        pos: Option<[f32; 3]>,
        seated: Option<bool>,
    ) -> Option<String> {
        let pressed: Vec<u8> = held
            .iter()
            .copied()
            .filter(|k| !self.held.contains(k))
            .collect();
        self.held = held.to_vec();
        if let Some(seated) = seated {
            self.entering = None;
            let changed = self.seated != Some(seated);
            self.seated = Some(seated);
            if pressed.contains(&config.context_key) {
                self.context = self.context.other();
                return Some(format!("context {} (context key)", self.context.name()));
            }
            let want = if seated {
                Context::Vehicle
            } else {
                Context::Foot
            };
            if changed && self.context != want {
                self.context = want;
                let why = if seated {
                    "seated in a vehicle"
                } else {
                    "out of the vehicle"
                };
                return Some(format!("context {} (the game: {why})", want.name()));
            }
            return None;
        }
        self.seated = None;
        if pressed.contains(&config.context_key) {
            self.entering = None;
            self.context = self.context.other();
            return Some(format!("context {} (context key)", self.context.name()));
        }
        if pressed.iter().any(|&k| config.enters(self.context, k)) {
            return match self.context {
                Context::Vehicle => {
                    self.context = Context::Foot;
                    Some("context foot (left the vehicle)".into())
                }
                Context::Foot => {
                    self.entering = Some((now, pos));
                    Some("entering a vehicle".into())
                }
            };
        }
        let (since, from) = self.entering?;
        if held.iter().any(|&k| config.moves(k)) {
            self.entering = None;
            return Some("context foot (entering cancelled by a movement key)".into());
        }
        let moved = from.zip(pos).map(|(a, b)| dist(a, b));
        let waited = now - since;
        let decided = match moved {
            Some(m) if m >= ENTER_MOVED_M => Some((true, format!("the player moved {m:.2} m"))),
            // The ped stood still for twice the get-in time: there was nothing to enter.
            Some(m) if waited >= f64::from(config.enter_s) * 2.0 => {
                Some((false, format!("the player moved only {m:.2} m")))
            }
            Some(_) => None,
            None if waited >= f64::from(config.enter_s) => {
                Some((true, format!("{waited:.1} s, no player position")))
            }
            None => None,
        };
        let (entered, why) = decided?;
        self.entering = None;
        if entered {
            self.context = Context::Vehicle;
        }
        Some(format!("context {} ({why})", self.context.name()))
    }
}

/// Mouse look: counts to a turn rate, averaged over at least the settings' window, then the
/// stick value the title turns at that rate with. The rate is the counts since the newest poll
/// at least a window old, over the time since it: exact for any poll rate (the title polls at
/// its frame rate, often fewer than one poll a window).
#[derive(Clone, Debug, Default)]
pub struct Look {
    /// (seconds, dx, dy) of recent polls.
    recent: std::collections::VecDeque<(f64, i32, i32)>,
}

impl Look {
    /// Takes the counts moved since the last poll at `now`; the right stick (up positive).
    pub fn stick(&mut self, s: &LookSettings, now: f64, dx: i32, dy: i32) -> (f32, f32) {
        self.recent.push_back((now, dx, dy));
        let window = f64::from(s.window_s);
        // Keep one poll at least a window old: the reference the counts after it are timed from.
        while self.recent.get(1).is_some_and(|&(t, ..)| now - t >= window) {
            self.recent.pop_front();
        }
        let (since, skip) = match self.recent.front() {
            Some(&(t, ..)) if now - t >= window => (now - t, 1),
            _ => (window, 0),
        };
        let (sx, sy) = self
            .recent
            .iter()
            .skip(skip)
            .fold((0i64, 0i64), |(x, y), &(_, dx, dy)| {
                (x + i64::from(dx), y + i64::from(dy))
            });
        let per_s = |counts: i64| (counts as f64 * f64::from(s.deg_per_count) / since) as f32;
        let axis = |rate: f32, curve: &Curve| curve.stick_for(rate).copysign(rate);
        let y_sign = if s.invert_y { 1.0 } else { -1.0 };
        (axis(per_s(sx), &s.yaw), axis(per_s(sy) * y_sign, &s.pitch))
    }
}

/// `VICTORY_PC_MENU_GUARD=1`: the keys and mouse buttons an open menu (F9, the F8 trainer and its
/// v2) used stay away from the game. While a menu has the input nothing is held; a key still held
/// when it lets go (the Enter or Esc that closed it, an arrow, a click) is left out until it is
/// released, so it does not land in the game as a fresh press.
#[derive(Clone, Debug, Default)]
pub struct MenuGuard {
    was_blocked: bool,
    swallowed: Vec<u8>,
}

impl MenuGuard {
    /// Leaves out of `held` what the menu took; returns the keys left out this poll.
    pub fn filter(&mut self, blocked: bool, held: &mut Vec<u8>) -> Vec<u8> {
        if blocked {
            self.was_blocked = true;
            return std::mem::take(held);
        }
        if std::mem::take(&mut self.was_blocked) {
            self.swallowed = held.clone();
        }
        self.swallowed.retain(|k| held.contains(k));
        held.retain(|k| !self.swallowed.contains(k));
        self.swallowed.clone()
    }
}

/// Scripted mouse counts per second turned into whole counts per poll, the remainder carried.
#[derive(Clone, Debug, Default)]
pub struct MouseCarry {
    last: Option<f64>,
    carry: [f64; 2],
}

impl MouseCarry {
    /// The counts for the poll at `now` (seconds) at `per_s` counts per second, if any.
    pub fn counts(&mut self, now: f64, per_s: Option<(i32, i32)>) -> (i32, i32) {
        let dt = self.last.map_or(0.0, |t| (now - t).max(0.0));
        self.last = Some(now);
        let Some((x, y)) = per_s else {
            self.carry = [0.0; 2];
            return (0, 0);
        };
        let mut take = |i: usize, rate: i32| {
            self.carry[i] += f64::from(rate) * dt;
            let whole = self.carry[i].trunc();
            self.carry[i] -= whole;
            whole as i32
        };
        (take(0, x), take(1, y))
    }
}

/// One scripted input: a key held, a mouse move (counts per second), a raw stick value, or a key given only
/// to the keyboard device.
#[derive(Clone, Debug, PartialEq)]
pub enum Scripted {
    Key(u8),
    Mouse(i32, i32),
    RightX(f32),
    RightY(f32),
    KeyboardOnly(u8),
    /// A picture of the next frame (once, as the span starts).
    Snap,
}

/// `VICTORY_PC_SCRIPT`: `<input>@<start_s>+<hold_s>` entries (`;` or `,` between), seconds after
/// the world's first frame. Inputs: a key name ([`key`]), `mouse=<dx>x<dy>` (counts per second),
/// `rx=<v>` / `ry=<v>` (the right stick held there, for measuring the title's response), and
/// `kb:<key>` (the key on the keyboard device only, not the stand-in pad).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Script(pub Vec<(Scripted, f64, f64)>);

impl Script {
    pub fn parse(text: &str) -> (Script, Vec<String>) {
        let mut spans = Vec::new();
        let mut bad = Vec::new();
        for entry in text
            .split([';', ','])
            .map(str::trim)
            .filter(|e| !e.is_empty())
        {
            match Self::entry(entry) {
                Some(s) => spans.push(s),
                None => bad.push(entry.to_owned()),
            }
        }
        (Script(spans), bad)
    }

    fn entry(entry: &str) -> Option<(Scripted, f64, f64)> {
        let (input, when) = entry.split_once('@')?;
        let (start, hold) = when.split_once('+').unwrap_or((when, "0.3"));
        let (start, hold): (f64, f64) = (start.trim().parse().ok()?, hold.trim().parse().ok()?);
        let input = input.trim();
        let lower = input.to_ascii_lowercase();
        let scripted = if let Some(m) = lower.strip_prefix("mouse=") {
            let (dx, dy) = m.split_once('x')?;
            Scripted::Mouse(dx.trim().parse().ok()?, dy.trim().parse().ok()?)
        } else if let Some(v) = lower.strip_prefix("rx=") {
            Scripted::RightX(v.trim().parse().ok()?)
        } else if let Some(v) = lower.strip_prefix("ry=") {
            Scripted::RightY(v.trim().parse().ok()?)
        } else if let Some(k) = lower.strip_prefix("kb:") {
            Scripted::KeyboardOnly(key(k)?)
        } else if lower == "snap" {
            Scripted::Snap
        } else {
            Scripted::Key(key(input)?)
        };
        Some((scripted, start, start + hold))
    }

    /// What runs at `world_s`.
    pub fn at(&self, world_s: f64) -> impl Iterator<Item = (usize, &Scripted)> {
        self.0
            .iter()
            .enumerate()
            .filter(move |(_, (_, a, b))| (*a..*b).contains(&world_s))
            .map(|(i, (s, ..))| (i, s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(names: &[&str]) -> Vec<u8> {
        names.iter().map(|n| key(n).unwrap()).collect()
    }

    #[test]
    fn the_defaults_parse_whole() {
        let (c, bad) = Config::parse(DEFAULT_TEXT);
        assert!(bad.is_empty(), "{bad:?}");
        assert_eq!(c, Config::default());
        assert_eq!(c.context_key, 0x24);
        assert_eq!((c.look.yaw.0.len(), c.look.pitch.0.len()), (8, 8));
        // 0.6 turned 12.3 deg/s held (pcinput_r2), 0.73 of that through the mouse (pcinput_r11).
        assert!((c.look.yaw.stick_for(9.0) - 0.6).abs() < 1e-4);
        assert!((c.look.pitch.stick_for(5.7) - 0.6).abs() < 1e-4);
        assert_eq!(c.look.deg_per_count, 0.03);
    }

    #[test]
    fn a_file_an_older_version_wrote_is_outdated() {
        assert!(!outdated(DEFAULT_TEXT));
        let old = "# El1xr PC controls (VICTORY_PC_CONTROLS=1). Lines: x\nall Esc = MENU\nset deg_per_count = 0.08\n";
        assert!(outdated(old));
        assert!(!outdated("foot G = A\n"), "a file of the player's own");
    }

    #[test]
    fn keys_the_menu_took_reach_the_game_only_after_release() {
        let mut g = MenuGuard::default();
        let mut held = held(&["W"]);
        assert_eq!(g.filter(false, &mut held), Vec::<u8>::new());
        assert_eq!(held, [b'W']);
        // The menu opens: nothing reaches the game.
        let mut held = vec![0x0D, b'W'];
        g.filter(true, &mut held);
        assert!(held.is_empty());
        // It closes with Enter still down and W held: both wait for their release.
        let mut held = vec![0x0D, b'W'];
        assert_eq!(g.filter(false, &mut held), [0x0D, b'W']);
        assert!(held.is_empty());
        let mut held = vec![b'W'];
        g.filter(false, &mut held);
        assert!(held.is_empty(), "W still held since the menu");
        let mut held = vec![];
        g.filter(false, &mut held);
        let mut held = vec![b'W', 0x0D];
        assert_eq!(g.filter(false, &mut held), Vec::<u8>::new());
        assert_eq!(held, [b'W', 0x0D], "pressed again after release");
    }

    #[test]
    fn uses_covers_both_contexts() {
        let c = Config::default();
        assert!(c.uses(b'W') && c.uses(0x20) && c.uses(VK_LMB) && c.uses(b'H'));
        assert!(!c.uses(b'Z') && !c.uses(0x70));
    }

    #[test]
    fn keys_mean_what_they_mean_on_pc_per_context() {
        let c = Config::default();
        let foot = pad(&c, Context::Foot, &held(&["W", "Space", "RMB"]));
        assert_eq!(
            (foot.left_y, foot.buttons, foot.left_trigger),
            (1.0, A, 1.0)
        );
        assert_eq!(foot.right_trigger, 0.0);
        let car = pad(&c, Context::Vehicle, &held(&["W", "Space", "A"]));
        assert_eq!(
            (car.right_trigger, car.left_y, car.left_x),
            (1.0, 0.0, -1.0)
        );
        assert_eq!(car.buttons, RIGHT_SHOULDER);
        // Menu keys are the same everywhere.
        for ctx in [Context::Foot, Context::Vehicle] {
            assert_eq!(pad(&c, ctx, &held(&["Esc"])).buttons, MENU);
            assert_eq!(pad(&c, ctx, &held(&["Enter"])).buttons, A);
            assert_eq!(pad(&c, ctx, &held(&["Back"])).buttons, B);
            assert_eq!(pad(&c, ctx, &held(&["F"])).buttons, Y);
        }
    }

    #[test]
    fn movement_keys_push_the_stick_to_its_end() {
        let c = Config::default();
        let one = pad(&c, Context::Foot, &held(&["D"]));
        assert_eq!((one.left_x, one.left_y), (1.0, 0.0));
        let diag = pad(&c, Context::Foot, &held(&["W", "D"]));
        let len = (diag.left_x.powi(2) + diag.left_y.powi(2)).sqrt();
        assert!((len - 1.0).abs() < 1e-6 && diag.left_x > 0.7);
        let walk = pad(&c, Context::Foot, &held(&["W", "LAlt"]));
        assert_eq!(walk.left_y, 0.45);
        let both = pad(&c, Context::Foot, &held(&["W", "S"]));
        assert_eq!(both.left_y, 0.0);
    }

    #[test]
    fn a_config_rebinds_and_reports_bad_lines() {
        let (c, bad) = Config::parse(
            "foot G = A\nvehicle G = RT LX+\nset walk = 0.3\nset yaw_curve = 0.2:0 1:90\nfoot Nope = A\nfoot W = ZZ\nset x = 1\nset yaw_curve = 1:0 0.5:9\n",
        );
        assert_eq!(bad.len(), 4);
        assert_eq!(c.walk, 0.3);
        assert_eq!(c.look.yaw, Curve(vec![(0.2, 0.0), (1.0, 90.0)]));
        assert_eq!(pad(&c, Context::Foot, &held(&["G"])).buttons, A);
        let car = pad(&c, Context::Vehicle, &held(&["G"]));
        assert_eq!((car.right_trigger, car.left_x), (1.0, 1.0));
        assert_eq!(pad(&c, Context::Foot, &held(&["W"])), PadState::default());
    }

    #[test]
    fn entering_is_confirmed_by_the_player_moving_on_their_own() {
        let c = Config::default();
        let f = held(&["F"]);
        let mut t = Tracker::default();
        let at = Some([0.0, 0.0, 0.0]);
        assert_eq!(
            t.update(&c, 0.0, &f, at, None).as_deref(),
            Some("entering a vehicle")
        );
        assert_eq!(t.update(&c, 0.5, &[], Some([0.3, 0.0, 0.0]), None), None);
        assert_eq!(t.context, Context::Foot);
        let line = t.update(&c, 1.0, &[], Some([0.9, 0.0, 0.0]), None).unwrap();
        assert!(line.starts_with("context vehicle"), "{line}");
        assert_eq!(t.context, Context::Vehicle);
        // F again leaves.
        t.update(&c, 5.0, &f, at, None);
        assert_eq!(t.context, Context::Foot);
    }

    #[test]
    fn nothing_to_enter_or_a_movement_key_keeps_the_player_on_foot() {
        let c = Config::default();
        let mut t = Tracker::default();
        t.update(&c, 0.0, &held(&["F"]), Some([0.0; 3]), None);
        assert_eq!(t.update(&c, 4.0, &[], Some([0.1, 0.0, 0.0]), None), None);
        let line = t.update(&c, 5.1, &[], Some([0.1, 0.0, 0.0]), None).unwrap();
        assert!(line.starts_with("context foot"), "{line}");
        t.update(&c, 6.0, &held(&["F"]), Some([0.0; 3]), None);
        let line = t
            .update(&c, 6.1, &held(&["W"]), Some([5.0, 0.0, 0.0]), None)
            .unwrap();
        assert!(line.contains("cancelled"), "{line}");
        assert_eq!(t.context, Context::Foot);
    }

    #[test]
    fn the_games_word_decides_the_context() {
        let c = Config::default();
        let mut t = Tracker::default();
        // Climbing out of water with F: the player moves, but the game says not seated.
        t.update(&c, 0.0, &held(&["F"]), Some([0.0; 3]), Some(false));
        assert_eq!(
            t.update(&c, 1.0, &[], Some([0.0, 0.0, 2.0]), Some(false)),
            None
        );
        assert_eq!(t.context, Context::Foot);
        let line = t.update(&c, 4.0, &[], None, Some(true)).unwrap();
        assert_eq!(line, "context vehicle (the game: seated in a vehicle)");
        // The context key overrides until the game's word changes.
        t.update(&c, 5.0, &held(&["Home"]), None, Some(true));
        assert_eq!(t.context, Context::Foot);
        assert_eq!(t.update(&c, 6.0, &[], None, Some(true)), None);
        assert_eq!(t.context, Context::Foot);
        let line = t.update(&c, 7.0, &[], None, Some(false));
        assert_eq!(line, None, "already on foot");
        t.update(&c, 8.0, &[], None, Some(true));
        assert_eq!(t.context, Context::Vehicle);
        t.update(&c, 9.0, &held(&["F"]), None, Some(true));
        assert_eq!(
            t.context,
            Context::Vehicle,
            "F alone does not leave: the game says when"
        );
        t.update(&c, 11.0, &[], None, Some(false));
        assert_eq!(t.context, Context::Foot);
    }

    #[test]
    fn with_no_position_a_timer_decides_and_the_context_key_flips() {
        let c = Config::default();
        let mut t = Tracker::default();
        t.update(&c, 0.0, &held(&["F"]), None, None);
        assert_eq!(t.update(&c, 2.0, &[], None, None), None);
        assert!(t.update(&c, 2.6, &[], None, None).is_some());
        assert_eq!(t.context, Context::Vehicle);
        t.update(&c, 3.0, &held(&["Home"]), None, None);
        assert_eq!(t.context, Context::Foot);
        // Held, not pressed again: no second flip.
        assert_eq!(t.update(&c, 3.1, &held(&["Home"]), None, None), None);
    }

    #[test]
    fn the_curve_inverts_past_the_dead_zone() {
        let c = Curve(vec![(0.24, 0.0), (0.6, 60.0), (1.0, 200.0)]);
        assert_eq!(c.stick_for(0.0), 0.0);
        // The smallest rate already needs the dead zone's edge: no move is swallowed.
        assert!((c.stick_for(0.01) - 0.24).abs() < 1e-3);
        assert!((c.stick_for(30.0) - 0.42).abs() < 1e-4);
        assert!((c.stick_for(60.0) - 0.6).abs() < 1e-6);
        assert!((c.stick_for(130.0) - 0.8).abs() < 1e-6);
        assert_eq!(c.stick_for(1000.0), 1.0);
    }

    #[test]
    fn mouse_look_is_linear_in_counts_through_the_curve() {
        let s = LookSettings {
            deg_per_count: 0.1,
            invert_y: false,
            yaw: Curve(vec![(0.2, 0.0), (1.0, 200.0)]),
            pitch: Curve(vec![(0.2, 0.0), (1.0, 100.0)]),
            window_s: 0.05,
        };
        // A linear response past the dead zone: the rate the title turns at, read back through
        // its curve, is the mouse's rate.
        let rate_of = |stick: f32| ((stick.abs() - 0.2) / 0.8).max(0.0) * 200.0;
        for counts in [1, 2, 5, 10] {
            let mut look = Look::default();
            let mut x = 0.0;
            for i in 0..10 {
                x = look.stick(&s, f64::from(i) * 0.008, counts, 0).0;
            }
            // Polls 8 ms apart: counts * 0.1 / 0.008 degrees per second.
            let want = counts as f32 * 0.1 / 0.008;
            assert!(
                (rate_of(x) - want).abs() < 0.01,
                "{counts}: {} vs {want}",
                rate_of(x)
            );
        }
        let mut look = Look::default();
        let (x, y) = look.stick(&s, 0.0, -3, 4);
        assert!(x < -0.2 && y < -0.2, "mouse down looks down: {x} {y}");
        assert_eq!(Look::default().stick(&s, 1.0, 0, 0), (0.0, 0.0));
    }

    #[test]
    fn mouse_look_rate_holds_when_polls_are_further_apart_than_the_window() {
        let s = LookSettings {
            deg_per_count: 0.1,
            invert_y: false,
            yaw: Curve(vec![(0.2, 0.0), (1.0, 200.0)]),
            pitch: Curve(vec![(0.2, 0.0), (1.0, 100.0)]),
            window_s: 0.05,
        };
        let rate_of = |stick: f32| ((stick.abs() - 0.2) / 0.8).max(0.0) * 200.0;
        for dt in [0.033, 0.066, 0.1] {
            let mut look = Look::default();
            let mut x = 0.0;
            for i in 0..12 {
                x = look.stick(&s, f64::from(i) * dt, 4, 0).0;
            }
            let want = 4.0 * 0.1 / dt as f32;
            assert!(
                (rate_of(x) - want).abs() < 0.05,
                "{dt}: {} vs {want}",
                rate_of(x)
            );
        }
    }

    #[test]
    fn scripted_mouse_counts_per_second_carry_between_polls() {
        let mut m = MouseCarry::default();
        let mut total = (0, 0);
        for i in 0..=100 {
            let (x, y) = m.counts(f64::from(i) * 0.009, Some((250, -40)));
            total = (total.0 + x, total.1 + y);
        }
        // 0.9 s at 250 and -40 counts per second.
        assert!(
            (total.0 - 225).abs() <= 1 && (total.1 + 36).abs() <= 1,
            "{total:?}"
        );
        assert_eq!(m.counts(1.0, None), (0, 0));
    }

    #[test]
    fn a_script_holds_keys_mouse_and_sticks_after_world_entry() {
        let (s, bad) = Script::parse(
            "Space@10+0.5; mouse=4x0@12+1, rx=0.35@20+2;kb:W@30+3;Bad@1+1;W@x+1;snap@40;F@50",
        );
        assert_eq!(bad.len(), 2);
        let at = |t: f64| s.at(t).map(|(_, x)| x.clone()).collect::<Vec<_>>();
        assert_eq!(at(10.2), [Scripted::Key(0x20)]);
        assert_eq!(at(12.5), [Scripted::Mouse(4, 0)]);
        assert_eq!(at(21.0), [Scripted::RightX(0.35)]);
        assert_eq!(at(31.0), [Scripted::KeyboardOnly(b'W')]);
        assert_eq!(at(15.0), []);
        // No hold: 0.3 s.
        assert_eq!(s.at(40.1).map(|(i, _)| i).collect::<Vec<_>>(), [4]);
        assert_eq!(at(40.1), [Scripted::Snap]);
        assert_eq!(at(50.29), [Scripted::Key(b'F')]);
        assert_eq!(at(50.31), []);
    }
}
