//! (El1xr) The player menu, `VICTORY_MENU_PLAYER=1` (live, default off): what F9 opens with it on.
//! Tabs of settings a player understands and that work in this build, one line each (label left,
//! value right, [`super::compact`]), and an Advanced entry at the end that opens the full settings
//! menu (every registry tab, the filter bar, the expert toggle). No switch names, apply tags or
//! legend here; a row whose change waits for the next start says "applies on restart".
//!
//! Each row maps its few plain choices onto one or two registry settings, so saving, the native
//! default and everything else keep working through [`MenuModel`]. With no OS calls.

use super::model::{Apply, MenuModel};
use super::state::Tab;
use victory_core::render_plan;

/// `VICTORY_MENU_PLAYER=1`.
pub fn enabled() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_MENU_PLAYER");
    ON.get_bool()
}

/// The player tabs' titles, then the Advanced entry's.
pub const TITLES: [&str; 5] = ["Display", "Graphics", "Performance", "Game", "Advanced"];
/// [`Tab::Player`]'s index of the Advanced entry.
pub const ADVANCED: u8 = 4;

/// The player view's tabs, the Advanced entry last.
pub fn tabs() -> Vec<Tab> {
    (0..TITLES.len() as u8).map(Tab::Player).collect()
}

/// Colours of the player view, here so the contrast test reads the ones drawn. The panel is
/// opaque; labels are near-white, secondary text clears 7:1 against the panel and the selected row.
pub const PANEL: [u8; 3] = [0x16, 0x0d, 0x2b];
pub const ROW_SEL: [u8; 3] = [0x2a, 0x1c, 0x48];
pub const RULE: [u8; 3] = [0x3a, 0x2d, 0x55];
pub const LABEL: [u8; 3] = [0xf6, 0xf3, 0xfb];
pub const SECONDARY: [u8; 3] = [0xcf, 0xc8, 0xdf];
/// The one accent: the selected row's value and arrows only.
pub const ACCENT: [u8; 3] = [0xff, 0x9a, 0x52];

/// WCAG relative luminance of an sRGB colour.
pub fn luminance(rgb: [u8; 3]) -> f64 {
    let lin = |c: u8| {
        let c = f64::from(c) / 255.0;
        if c <= 0.039_28 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(rgb[0]) + 0.7152 * lin(rgb[1]) + 0.0722 * lin(rgb[2])
}

/// WCAG contrast ratio of two colours.
pub fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// One line of a player tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    WindowMode,
    Resolution,
    Upscaling,
    Quality,
    RayTracing,
    FrameGen,
    FrameGenMult,
    FrameCap,
    Vsync,
    VariableRefresh,
    Overlay,
    SkipIntro,
    Sound,
    Trainer,
    ReportKey,
    PcControls,
    MouseSpeed,
    InvertLook,
    OpenAdvanced,
}

impl Item {
    pub fn selectable(self) -> bool {
        self == Item::OpenAdvanced || !self.names().is_empty()
    }

    /// The row's label.
    pub fn label(self) -> &'static str {
        match self {
            Item::WindowMode => "Window mode",
            Item::Resolution => "Resolution",
            Item::Upscaling => "Upscaling",
            Item::Quality => "Upscaling quality",
            Item::RayTracing => "Ray tracing",
            Item::FrameGen => "Frame generation",
            Item::FrameGenMult => "Frame gen multiplier",
            Item::FrameCap => "Frame-rate limit",
            Item::Vsync => "V-sync",
            Item::VariableRefresh => "Variable refresh",
            Item::Overlay => "Performance overlay",
            Item::SkipIntro => "Skip intro",
            Item::Sound => "Game sound",
            Item::Trainer => "Trainer (F8)",
            Item::ReportKey => "Problem report key",
            Item::PcControls => "Keyboard and mouse",
            Item::MouseSpeed => "Mouse look speed",
            Item::InvertLook => "Invert mouse look",
            Item::OpenAdvanced => "Open advanced settings",
        }
    }

    /// The footer's one line for the row when it is not obvious from the label, else `None`.
    pub fn help(self) -> Option<&'static str> {
        match self {
            Item::RayTracing => Some("The first start after turning it on takes longer."),
            Item::VariableRefresh => Some("For G-SYNC and FreeSync screens."),
            Item::Trainer => Some("F8 opens the trainer: time, weather, vehicles and more."),
            Item::ReportKey => Some("Hold F11 (or View + RS) to save a report of the last few seconds."),
            // The keys, one line a row (the full list is the setting's help under Advanced).
            Item::PcControls => Some("WASD move, Space jump, Shift sprint, F vehicle, Esc pause"),
            Item::MouseSpeed => Some("LMB fire, RMB aim, R reload, Q cover, C crouch, Tab weapons"),
            Item::InvertLook => Some("Driving: W gas, S brake, A D steer, Space handbrake, F get out"),
            Item::OpenAdvanced => Some("Every setting, for testing and troubleshooting. Esc comes back here."),
            _ => None,
        }
    }

    /// The registry settings the row writes.
    pub fn names(self) -> &'static [&'static str] {
        match self {
            Item::WindowMode => &["VICTORY_WINDOW_MODE"],
            Item::Resolution => &["VICTORY_RESOLUTION"],
            Item::Upscaling => &["VICTORY_UPSCALE"],
            Item::Quality => &["VICTORY_UPSCALE_QUALITY"],
            Item::RayTracing => &["VICTORY_RAY_TRACING"],
            Item::FrameGen => &["VICTORY_FRAME_GEN"],
            Item::FrameGenMult => &["VICTORY_FRAME_GEN_MULT"],
            Item::FrameCap => &["VICTORY_PRESENT_CAP"],
            Item::Vsync => &["VICTORY_PRESENT_SYNC"],
            Item::VariableRefresh => &["VICTORY_PRESENT_TEARING"],
            Item::Overlay => &["VICTORY_OVERLAY", "VICTORY_FRAME_GRAPH"],
            Item::SkipIntro => &["VICTORY_SKIP_INTRO"],
            Item::Sound => &["VICTORY_MUTE"],
            Item::Trainer => &["VICTORY_MOD_MENU"],
            Item::ReportKey => &["VICTORY_REPORT_KEY"],
            Item::PcControls => &["VICTORY_PC_CONTROLS"],
            Item::MouseSpeed => &["VICTORY_PC_MOUSE_SENS"],
            Item::InvertLook => &["VICTORY_PC_INVERT_Y"],
            Item::OpenAdvanced => &[],
        }
    }
}

fn is_on(v: Option<String>, on: &str) -> bool {
    v.is_some_and(|v| v.trim().eq_ignore_ascii_case(on))
}

/// The rows of player tab `tab` for these values: Quality only with an upscaler. DLSS sharpness
/// is left to Advanced (current DLSS presets ignore it).
pub fn rows(tab: u8, get: &dyn Fn(&str) -> Option<String>) -> Vec<Item> {
    match tab {
        0 => {
            let upscale = get("VICTORY_UPSCALE")
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            let mut v = vec![Item::WindowMode, Item::Resolution, Item::Upscaling];
            if matches!(upscale.as_str(), "stretch" | "dlss") {
                v.push(Item::Quality);
            }
            v
        }
        1 => {
            let mut v = vec![Item::RayTracing, Item::FrameGen];
            if is_on(get("VICTORY_FRAME_GEN"), "dlss") {
                v.push(Item::FrameGenMult);
            }
            v
        }
        2 => vec![Item::FrameCap, Item::Vsync, Item::VariableRefresh, Item::Overlay],
        3 => {
            let mut v = vec![Item::SkipIntro, Item::Sound, Item::Trainer, Item::ReportKey, Item::PcControls];
            if is_on(get("VICTORY_PC_CONTROLS"), "1") {
                v.extend([Item::MouseSpeed, Item::InvertLook]);
            }
            v
        }
        _ => vec![Item::OpenAdvanced],
    }
}

/// With live resolution (`VICTORY_LIVE_RESOLUTION=1` armed: Resolution's change applies now),
/// the output the game started at, which stays until the next start.
pub fn live_output(model: &dyn MenuModel, native: Option<(u32, u32)>) -> Option<(u32, u32)> {
    (model.apply_of("VICTORY_RESOLUTION") == Apply::Live)
        .then(|| super::display::render_info(|n| model.launched(n), || native).output)
}

/// The changes that wait for the next start: never one that applied now.
pub fn waiting(model: &dyn MenuModel) -> Vec<&'static str> {
    let mut v = model.pending_restart();
    v.retain(|n| model.apply_of(n) != Apply::Live);
    v
}

/// The first row that can be selected.
pub fn first_selectable(rows: &[Item]) -> usize {
    rows.iter().position(|i| i.selectable()).unwrap_or(0)
}

/// `3840x2160` as `3840 x 2160`.
fn size_text((w, h): (u32, u32)) -> String {
    format!("{w} x {h}")
}

const CAPS: [u32; 6] = [0, 30, 60, 90, 120, 144];

/// Mouse look speeds offered (`VICTORY_PC_MOUSE_SENS`).
const SPEEDS: [(&str, &str); 9] = [
    ("0.25", "0.25x"),
    ("0.5", "0.5x"),
    ("0.75", "0.75x"),
    ("1", "1x"),
    ("1.5", "1.5x"),
    ("2", "2x"),
    ("3", "3x"),
    ("4", "4x"),
    ("6", "6x"),
];

/// The row's choices as (value of its first setting, shown text); the Overlay's value is its
/// own key (`off`, `fps`, `graph`).
fn choices(item: Item, native: Option<(u32, u32)>) -> Vec<(String, String)> {
    let pair = |v: &str, t: &str| (v.to_string(), t.to_string());
    match item {
        Item::WindowMode => vec![pair("windowed", "Windowed"), pair("borderless", "Borderless")],
        Item::Resolution => render_plan::RESOLUTIONS
            .iter()
            .map(|&r| {
                let shown = match (r, native) {
                    ("native", Some(n)) => format!("Native ({})", size_text(n)),
                    ("native", None) => "Native".to_string(),
                    _ => render_plan::parse_mode(r).map_or(r.to_string(), size_text),
                };
                (r.to_string(), shown)
            })
            .collect(),
        Item::Upscaling => vec![
            pair("off", "Off"),
            pair("stretch", "Simple stretch"),
            pair("dlss", "DLSS"),
        ],
        Item::Quality => render_plan::QUALITIES
            .iter()
            .map(|&q| {
                (
                    q.to_string(),
                    render_plan::quality(q).map_or(q, |q| q.label).to_string(),
                )
            })
            .collect(),
        Item::RayTracing => vec![pair("off", "Off"), pair("on", "On")],
        Item::FrameGen => vec![pair("off", "Off"), pair("dlss", "On")],
        Item::FrameGenMult => mult_choices(
            crate::dlssg_status::device_max_mult(),
            crate::dlssg_status::dynamic_ok(),
        ),
        Item::FrameCap => CAPS
            .iter()
            .map(|&c| {
                (
                    c.to_string(),
                    if c == 0 {
                        "Off".to_string()
                    } else {
                        format!("{c} fps")
                    },
                )
            })
            .collect(),
        Item::MouseSpeed => SPEEDS.iter().map(|&(v, t)| pair(v, t)).collect(),
        Item::Vsync
        | Item::ReportKey
        | Item::VariableRefresh
        | Item::SkipIntro
        | Item::Trainer
        | Item::PcControls
        | Item::InvertLook => {
            vec![pair("0", "Off"), pair("1", "On")]
        }
        Item::Sound => vec![pair("0", "On"), pair("1", "Muted")],
        Item::Overlay => vec![
            pair("off", "Off"),
            pair("fps", "FPS"),
            pair("graph", "FPS and graph"),
        ],
        Item::OpenAdvanced => vec![pair("open", "Open")],
    }
}

/// The multiplier's choices: 2x up to the card's most (6x before DLSS-G has read it), and Auto
/// where the card has Dynamic Multi Frame Generation (or it is not known yet).
fn mult_choices(max: Option<u32>, dynamic_ok: bool) -> Vec<(String, String)> {
    let top = max.unwrap_or(6).clamp(2, 6);
    let mut v: Vec<(String, String)> = (2..=top).map(|m| (m.to_string(), format!("{m}x"))).collect();
    if max.is_none() || dynamic_ok {
        v.push(("auto".to_string(), "Auto".to_string()));
    }
    v
}

/// Every text the row's value can show, for the fit tests.
pub fn all_values(item: Item, native: Option<(u32, u32)>) -> Vec<String> {
    choices(item, native).into_iter().map(|(_, t)| t).collect()
}

/// Which of the row's choices the values stand for now.
fn current(item: Item, get: &dyn Fn(&str) -> Option<String>, list: &[(String, String)]) -> usize {
    let value = |n: &str| {
        get(n)
            .map(|v| v.trim().to_ascii_lowercase())
            .filter(|v| !v.is_empty())
    };
    let find = |v: &str| list.iter().position(|(k, _)| k == v);
    match item {
        Item::Resolution => {
            let r = render_plan::chosen_resolution(|n| get(n))
                .map_or("3840x2160".to_string(), |(r, _)| r);
            find(r.trim()).unwrap_or(1)
        }
        Item::WindowMode => usize::from(value("VICTORY_WINDOW_MODE").as_deref() == Some("borderless")),
        Item::Upscaling => value("VICTORY_UPSCALE").and_then(|v| find(&v)).unwrap_or(0),
        Item::Quality => {
            find(&value("VICTORY_UPSCALE_QUALITY").unwrap_or(render_plan::DEFAULT_QUALITY.into()))
                .unwrap_or(1)
        }
        Item::RayTracing => usize::from(value("VICTORY_RAY_TRACING").is_some_and(|v| v != "off")),
        Item::FrameGen => usize::from(value("VICTORY_FRAME_GEN").is_some_and(|v| v != "off")),
        // More than the card can do shows (and runs) as its most.
        Item::FrameGenMult => {
            let most = list.iter().filter(|(k, _)| k != "auto").count().saturating_sub(1);
            match value("VICTORY_FRAME_GEN_MULT") {
                Some(v) => find(&v)
                    .or_else(|| (v == "auto" || v.parse::<u32>().is_ok()).then_some(most))
                    .unwrap_or(0),
                None => 0,
            }
        }
        Item::FrameCap => {
            let c = value("VICTORY_PRESENT_CAP")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(0);
            CAPS.iter().rposition(|&k| k <= c).unwrap_or(0)
        }
        Item::Vsync => usize::from(
            value("VICTORY_PRESENT_SYNC")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(0)
                > 0,
        ),
        Item::ReportKey => usize::from(is_on(get("VICTORY_REPORT_KEY"), "1")),
        Item::VariableRefresh => usize::from(is_on(get("VICTORY_PRESENT_TEARING"), "1")),
        Item::Trainer => usize::from(is_on(get("VICTORY_MOD_MENU"), "1")),
        Item::PcControls => usize::from(is_on(get("VICTORY_PC_CONTROLS"), "1")),
        Item::InvertLook => usize::from(is_on(get("VICTORY_PC_INVERT_Y"), "1")),
        // The nearest speed offered at or below the value (1x when unset).
        Item::MouseSpeed => {
            let v = value("VICTORY_PC_MOUSE_SENS")
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(1.0);
            SPEEDS
                .iter()
                .rposition(|&(k, _)| k.parse::<f64>().is_ok_and(|k| k <= v + 1e-9))
                .unwrap_or(0)
        }
        // As the game reads them at start: `1`, `true` (and for the intro `yes`, `on`).
        Item::SkipIntro => usize::from(value("VICTORY_SKIP_INTRO").is_some_and(|v| matches!(v.as_str(), "1" | "true" | "yes" | "on"))),
        Item::Sound => usize::from(value("VICTORY_MUTE").is_some_and(|v| matches!(v.as_str(), "1" | "true"))),
        Item::Overlay => match (
            is_on(get("VICTORY_OVERLAY"), "0"),
            is_on(get("VICTORY_FRAME_GRAPH"), "1"),
        ) {
            (true, _) => 0,
            (false, false) => 1,
            (false, true) => 2,
        },
        Item::OpenAdvanced => 0,
    }
}

/// What the row's value shows now (empty for text rows).
pub fn value_text(
    item: Item,
    get: &dyn Fn(&str) -> Option<String>,
    native: Option<(u32, u32)>,
) -> String {
    let list = choices(item, native);
    if list.is_empty() {
        return String::new();
    }
    let at = current(item, get, &list);
    list[at.min(list.len() - 1)].1.clone()
}

/// Whether the row can step `dir` (choices do not wrap: the arrows say where the ends are).
pub fn can_step(item: Item, get: &dyn Fn(&str) -> Option<String>, dir: i32) -> bool {
    let list = choices(item, None);
    if list.len() < 2 {
        return false;
    }
    let at = current(item, get, &list);
    if dir < 0 { at > 0 } else { at + 1 < list.len() }
}

/// The settings to write for one step of `item` in direction `dir`; empty at an end.
pub fn step(
    item: Item,
    get: &dyn Fn(&str) -> Option<String>,
    dir: i32,
) -> Vec<(&'static str, String)> {
    if !can_step(item, get, dir) {
        return Vec::new();
    }
    let list = choices(item, None);
    let at = current(item, get, &list);
    let next = if dir < 0 { at - 1 } else { at + 1 };
    let value = list[next].0.clone();
    match item {
        Item::Overlay => {
            let (overlay, graph) = match value.as_str() {
                "off" => ("0", "0"),
                "fps" => ("1", "0"),
                _ => ("1", "1"),
            };
            let mut out = vec![("VICTORY_OVERLAY", overlay.to_string())];
            if is_on(get("VICTORY_FRAME_GRAPH"), "1") != (graph == "1") {
                out.push(("VICTORY_FRAME_GRAPH", graph.to_string()));
            }
            out
        }
        // An upscaler only runs with a Resolution or a quality chosen: with neither, choosing
        // one chooses its default quality too, so the picture really renders smaller.
        Item::Upscaling
            if value != "off"
                && get("VICTORY_UPSCALE_QUALITY").is_none_or(|q| q.trim().is_empty())
                && get("VICTORY_RESOLUTION").is_none_or(|r| r.trim().is_empty()) =>
        {
            vec![
                ("VICTORY_UPSCALE", value),
                ("VICTORY_UPSCALE_QUALITY", render_plan::DEFAULT_QUALITY.to_string()),
            ]
        }
        _ => vec![(item.names()[0], value)],
    }
}

/// What the picture renders at and is shown at: for the next start, or with live resolution
/// (`live`: the output the game started at) what it renders now, and the size on screen after
/// a restart when the chosen one differs.
pub fn readout(
    get: &dyn Fn(&str) -> Option<String>,
    native: Option<(u32, u32)>,
    live: Option<(u32, u32)>,
) -> String {
    if let Some(started) = live {
        use victory_core::live_resolution::{Choice, render_for};
        let resolution = render_plan::chosen_resolution(|n| get(n)).map(|(r, _)| r);
        let choice = Choice::from_values(
            resolution.as_deref(),
            get("VICTORY_UPSCALE").as_deref(),
            get("VICTORY_UPSCALE_QUALITY").as_deref(),
            started,
            || native,
        );
        let render = render_for(started, &choice);
        let now = if render == started {
            format!("Renders and shows at {}", size_text(started))
        } else {
            format!("Renders at {}, shown at {}", size_text(render), size_text(started))
        };
        return match choice.target {
            t if t == started => now,
            t => format!("{now}; {} after a restart", size_text(t)),
        };
    }
    let info = super::display::render_info(|n| get(n), || native);
    match info.render {
        Some(r) if r == info.output => format!("Renders and shows at {}", size_text(info.output)),
        Some(r) => format!(
            "Renders at {}, shown at {}",
            size_text(r),
            size_text(info.output)
        ),
        None => format!("Shown at {}", size_text(info.output)),
    }
}

/// The player label of a setting that waits for a restart, or `None` for advanced settings.
fn label_of(name: &str) -> Option<&'static str> {
    const ITEMS: [Item; 18] = [
        Item::PcControls,
        Item::MouseSpeed,
        Item::InvertLook,
        Item::VariableRefresh,
        Item::SkipIntro,
        Item::Sound,
        Item::Trainer,
        Item::WindowMode,
        Item::Resolution,
        Item::Upscaling,
        Item::Quality,
        Item::RayTracing,
        Item::FrameGen,
        Item::FrameGenMult,
        Item::FrameCap,
        Item::Vsync,
        Item::Overlay,
        Item::ReportKey,
    ];
    ITEMS
        .iter()
        .find(|i| i.names().contains(&name))
        .map(|i| i.label())
}

/// How many labels the restart line names before `and N more`, so it stays one line.
const SHOWN: usize = 3;

/// `Restart the game to apply: Ray tracing, Resolution`, or `None` with nothing waiting.
pub fn restart_line(pending: &[&str]) -> Option<String> {
    let mut labels: Vec<&str> = Vec::new();
    for &name in pending {
        let label = label_of(name).unwrap_or("advanced settings");
        if !labels.contains(&label) {
            labels.push(label);
        }
    }
    labels.sort_by_key(|l| *l == "advanced settings");
    if labels.is_empty() {
        return None;
    }
    let more = labels.len().saturating_sub(SHOWN);
    let list = labels[..labels.len().min(SHOWN)].join(", ");
    Some(match more {
        0 => format!("Restart the game to apply: {list}"),
        n => format!("Restart the game to apply: {list} and {n} more"),
    })
}

/// The footer's (control, what it does) pairs.
pub fn hints(device: super::input::Device, hotkey: &str) -> Vec<(String, &'static str)> {
    let owned = |list: &[(&str, &'static str)]| {
        list.iter()
            .map(|&(c, w)| (c.to_string(), w))
            .collect::<Vec<_>>()
    };
    match device {
        super::input::Device::Keys => {
            let mut v = owned(&[
                ("\u{2191}\u{2193}", "select"),
                ("\u{2190}\u{2192}", "change"),
                ("Enter", "use"),
                ("Q E", "tabs"),
            ]);
            v.push((format!("{hotkey} / Esc"), "close"));
            v
        }
        super::input::Device::Pad => owned(&[
            ("D-pad", "select"),
            ("LT RT", "change"),
            ("A", "use"),
            ("LB RB", "tabs"),
            ("B", "close"),
        ]),
    }
}

/// Writes one step of the selected row and saves at once (every player change is kept); the
/// status to show when saving failed.
pub fn apply(model: &mut dyn MenuModel, item: Item, dir: i32) -> Option<Option<String>> {
    let writes = {
        let get = |n: &str| model.get(n);
        step(item, &get, dir)
    };
    if writes.is_empty() {
        return None;
    }
    let mut status = None;
    for (name, value) in writes {
        if let Err(e) = model.set(name, &value) {
            status = Some(e.to_string());
        }
    }
    if let Err(e) = model.save() {
        status = Some(format!("Your settings could not be saved: {e}"));
    }
    Some(status)
}

/// Whether a change of `item` waits for the next start.
pub fn waits(model: &dyn MenuModel, item: Item) -> bool {
    // The overlay itself turns on and off at once; only adding or dropping its graph waits.
    if item == Item::Overlay {
        return waiting(model).contains(&"VICTORY_FRAME_GRAPH");
    }
    item.names()
        .iter()
        .any(|n| model.apply_of(n) != Apply::Live)
}

/// What renders now and, when a change waits for the next start, what renders after it: the help
/// line of the Resolution, Upscaling and Quality rows.
pub fn render_help(model: &dyn MenuModel, native: Option<(u32, u32)>) -> String {
    let get = |n: &str| model.get(n);
    let live = live_output(model, native);
    if live.is_some() {
        return readout(&get, native, live);
    }
    let launched = |n: &str| model.launched(n);
    let now = readout(&launched, native, None);
    let next = readout(&get, native, None);
    if now == next {
        return now;
    }
    format!("Now {}. After restart: {}.", brief(&now), brief(&next))
}

/// A readout in a few words: `2560 x 1440`, or `1706 x 960 upscaled to 2560 x 1440`.
fn brief(readout: &str) -> String {
    if let Some(at) = readout.strip_prefix("Renders and shows at ").or_else(|| readout.strip_prefix("Shown at ")) {
        return at.to_string();
    }
    match readout.strip_prefix("Renders at ").and_then(|r| r.split_once(", shown at ")) {
        Some((render, shown)) => format!("{render} upscaled to {shown}"),
        None => readout.to_string(),
    }
}

/// The player tab `tab` as compact lines.
pub fn lines(model: &dyn MenuModel, tab: u8, native: Option<(u32, u32)>) -> Vec<super::compact::Line> {
    use super::compact::{Control, Line};
    let get = |n: &str| model.get(n);
    rows(tab, &get)
        .into_iter()
        .map(|item| {
            let press = item == Item::OpenAdvanced;
            Line {
                label: item.label().to_string(),
                value: if press { String::new() } else { value_text(item, &get, native) },
                control: if press { Control::Press } else { Control::Step },
                left: can_step(item, &get, -1),
                right: can_step(item, &get, 1),
                restart: !press && waits(model, item),
            }
        })
        .collect()
}

/// The help line for `item` on the footer, if it needs one.
pub fn help_line(model: &dyn MenuModel, item: Item, native: Option<(u32, u32)>) -> Option<String> {
    match item {
        Item::Resolution | Item::Upscaling | Item::Quality => Some(render_help(model, native)),
        Item::FrameGen | Item::FrameGenMult => crate::dlssg_status::line().or_else(|| item.help().map(str::to_string)),
        _ => item.help().map(str::to_string),
    }
}

/// The registry as a run with live resolution armed, started at 2560x1440: Resolution,
/// Upscaling and Quality apply now (as their hooks make them in the game).
#[cfg(test)]
pub(crate) struct LiveModel(pub super::model::Registry);

#[cfg(test)]
impl MenuModel for LiveModel {
    fn infos(&self) -> &[super::model::Info] {
        self.0.infos()
    }
    fn get(&self, name: &str) -> Option<String> {
        self.0.get(name)
    }
    fn launched(&self, name: &str) -> Option<String> {
        match name {
            "VICTORY_RESOLUTION" => Some("2560x1440".into()),
            _ => self.0.launched(name),
        }
    }
    fn apply_of(&self, name: &str) -> Apply {
        match name {
            "VICTORY_RESOLUTION" | "VICTORY_UPSCALE" | "VICTORY_UPSCALE_QUALITY" => Apply::Live,
            _ => self.0.apply_of(name),
        }
    }
    fn set(&mut self, name: &str, value: &str) -> Result<super::model::Applied, super::model::SetError> {
        self.0.set(name, value)
    }
    fn pending_restart(&self) -> Vec<&'static str> {
        self.0.pending_restart()
    }
    fn save(&mut self) -> std::io::Result<()> {
        Ok(())
    }
    fn supports_player(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn with(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|&(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |n: &str| map.get(n).cloned()
    }

    const ALL: [Item; 19] = [
        Item::PcControls,
        Item::MouseSpeed,
        Item::InvertLook,
        Item::VariableRefresh,
        Item::SkipIntro,
        Item::Sound,
        Item::Trainer,
        Item::WindowMode,
        Item::Resolution,
        Item::Upscaling,
        Item::Quality,
        Item::RayTracing,
        Item::FrameGen,
        Item::FrameGenMult,
        Item::FrameCap,
        Item::Vsync,
        Item::Overlay,
        Item::ReportKey,
        Item::OpenAdvanced,
    ];

    /// Secondary text reaches 7:1 against the panel and the selected row; labels are near-white.
    #[test]
    fn text_contrast_is_at_least_seven_to_one() {
        for bg in [PANEL, ROW_SEL] {
            let c = contrast(SECONDARY, bg);
            assert!(c >= 7.0, "secondary {c:.2}:1 on {bg:?}");
            assert!(
                contrast(LABEL, bg) >= 12.0,
                "labels {:.2}:1",
                contrast(LABEL, bg)
            );
            assert!(
                contrast(ACCENT, bg) >= 7.0,
                "accent {:.2}:1",
                contrast(ACCENT, bg)
            );
        }
        assert!(LABEL.iter().all(|&c| c >= 0xf0), "near-white labels");
        assert!((contrast([0, 0, 0], [255, 255, 255]) - 21.0).abs() < 0.01);
    }

    /// Plain words: no switch names, no tags, one short sentence a row, at most three tabs plus
    /// the Advanced entry.
    #[test]
    fn rows_are_plain_language() {
        assert_eq!(TITLES.len(), 5);
        for item in ALL {
            for text in std::iter::once(item.label()).chain(item.help()) {
                assert!(!text.contains("VICTORY_") && !text.contains('_'), "{text}");
                for tag in [
                    "LIVE",
                    "RESTART",
                    "REBUILD",
                    "swap chain",
                    "\u{2026}",
                    "...",
                ] {
                    assert!(!text.contains(tag), "{text}");
                }
            }
            if let Some(text) = item.help() {
                assert!(text.len() <= 76, "{item:?}: {text}");
            }
            assert!(item.label().len() <= 24, "{item:?}");
            assert_eq!(super::super::compact::debug_word(item.label()), None);
        }
    }

    #[test]
    fn display_rows_follow_the_upscaler() {
        assert_eq!(
            rows(0, &with(&[])),
            [Item::WindowMode, Item::Resolution, Item::Upscaling]
        );
        assert_eq!(
            rows(0, &with(&[("VICTORY_UPSCALE", "stretch")])),
            [
                Item::WindowMode,
                Item::Resolution,
                Item::Upscaling,
                Item::Quality,
            ]
        );
        assert_eq!(
            rows(0, &with(&[("VICTORY_UPSCALE", "DLSS")])),
            [
                Item::WindowMode,
                Item::Resolution,
                Item::Upscaling,
                Item::Quality,
            ]
        );
        assert_eq!(rows(1, &with(&[])), [Item::RayTracing, Item::FrameGen]);
        assert_eq!(
            rows(1, &with(&[("VICTORY_FRAME_GEN", "dlss")])),
            [Item::RayTracing, Item::FrameGen, Item::FrameGenMult]
        );
        assert_eq!(
            rows(2, &with(&[])),
            [Item::FrameCap, Item::Vsync, Item::VariableRefresh, Item::Overlay]
        );
        assert_eq!(
            rows(ADVANCED, &with(&[])),
            [Item::OpenAdvanced]
        );
        assert_eq!(first_selectable(&rows(ADVANCED, &with(&[]))), 0);
    }

    /// Kyle's 2560x1440 monitor with the launcher's native default: Native shows the size, a
    /// saved 4K choice with DLSS Quality reads as the render and output sizes.
    #[test]
    fn values_and_the_readout_read_plainly() {
        let monitor = Some((2560, 1440));
        let auto = with(&[("VICTORY_NATIVE_DEFAULT", "1")]);
        assert_eq!(
            value_text(Item::Resolution, &auto, monitor),
            "Native (2560 x 1440)"
        );
        assert_eq!(readout(&auto, monitor, None), "Renders and shows at 2560 x 1440");
        let title = with(&[]);
        assert_eq!(value_text(Item::Resolution, &title, monitor), "3840 x 2160");
        let saved = with(&[
            ("VICTORY_NATIVE_DEFAULT", "1"),
            ("VICTORY_RESOLUTION", "3840x2160"),
            ("VICTORY_UPSCALE", "dlss"),
        ]);
        assert_eq!(value_text(Item::Resolution, &saved, monitor), "3840 x 2160");
        assert_eq!(value_text(Item::Upscaling, &saved, monitor), "DLSS");
        assert_eq!(value_text(Item::Quality, &saved, monitor), "Quality");
        assert_eq!(
            readout(&saved, monitor, None),
            "Renders at 2560 x 1440, shown at 3840 x 2160"
        );
        let native = with(&[
            ("VICTORY_RESOLUTION", "native"),
            ("VICTORY_UPSCALE", "dlss"),
        ]);
        assert_eq!(
            readout(&native, monitor, None),
            "Renders at 1706 x 960, shown at 2560 x 1440"
        );
        assert_eq!(value_text(Item::Overlay, &title, monitor), "FPS");
        assert_eq!(
            value_text(Item::Overlay, &with(&[("VICTORY_OVERLAY", "0")]), monitor),
            "Off"
        );
        assert_eq!(
            value_text(
                Item::RayTracing,
                &with(&[("VICTORY_RAY_TRACING", "native")]),
                monitor
            ),
            "On"
        );
        assert_eq!(
            value_text(
                Item::FrameCap,
                &with(&[("VICTORY_PRESENT_CAP", "100")]),
                monitor
            ),
            "90 fps"
        );
        assert_eq!(
            value_text(
                Item::Vsync,
                &with(&[("VICTORY_PRESENT_SYNC", "2")]),
                monitor
            ),
            "On"
        );
    }

    #[test]
    fn steps_write_the_registry_settings_and_stop_at_the_ends() {
        let title = with(&[]);
        assert_eq!(
            step(Item::Resolution, &title, -1),
            [("VICTORY_RESOLUTION", "native".to_string())]
        );
        assert_eq!(
            step(Item::Resolution, &title, 1),
            [("VICTORY_RESOLUTION", "2560x1440".to_string())]
        );
        let native = with(&[("VICTORY_NATIVE_DEFAULT", "1")]);
        assert!(
            step(Item::Resolution, &native, -1).is_empty(),
            "native is the first choice"
        );
        assert_eq!(
            step(Item::Upscaling, &title, 1),
            [("VICTORY_UPSCALE", "stretch".to_string()), ("VICTORY_UPSCALE_QUALITY", "quality".to_string())]
        );
        let chosen = with(&[("VICTORY_RESOLUTION", "2560x1440"), ("VICTORY_UPSCALE", "stretch")]);
        assert_eq!(step(Item::Upscaling, &chosen, 1), [("VICTORY_UPSCALE", "dlss".to_string())]);
        assert_eq!(step(Item::Upscaling, &chosen, -1), [("VICTORY_UPSCALE", "off".to_string())]);
        assert!(step(Item::Upscaling, &title, -1).is_empty());
        assert_eq!(
            step(Item::Quality, &title, -1),
            [("VICTORY_UPSCALE_QUALITY", "dlaa".to_string())]
        );
        assert_eq!(
            step(Item::RayTracing, &title, 1),
            [("VICTORY_RAY_TRACING", "on".to_string())]
        );
        assert_eq!(
            step(Item::FrameGen, &title, 1),
            [("VICTORY_FRAME_GEN", "dlss".to_string())]
        );
        assert_eq!(
            step(Item::FrameGenMult, &title, 1),
            [("VICTORY_FRAME_GEN_MULT", "3".to_string())]
        );
        assert_eq!(value_text(Item::FrameGenMult, &title, None), "2x");
        assert_eq!(value_text(Item::FrameGenMult, &with(&[("VICTORY_FRAME_GEN_MULT", "6")]), None), "6x");
        assert_eq!(
            step(Item::FrameCap, &title, 1),
            [("VICTORY_PRESENT_CAP", "30".to_string())]
        );
        assert_eq!(
            step(Item::Vsync, &title, 1),
            [("VICTORY_PRESENT_SYNC", "1".to_string())]
        );
        assert_eq!(
            step(Item::ReportKey, &title, 1),
            [("VICTORY_REPORT_KEY", "1".to_string())]
        );
        assert_eq!(
            step(Item::Overlay, &title, -1),
            [("VICTORY_OVERLAY", "0".to_string())]
        );
        assert_eq!(
            step(Item::Overlay, &title, 1),
            [
                ("VICTORY_OVERLAY", "1".to_string()),
                ("VICTORY_FRAME_GRAPH", "1".to_string())
            ]
        );
        let graph = with(&[("VICTORY_FRAME_GRAPH", "1")]);
        assert_eq!(
            step(Item::Overlay, &graph, -1),
            [
                ("VICTORY_OVERLAY", "1".to_string()),
                ("VICTORY_FRAME_GRAPH", "0".to_string())
            ]
        );
        for item in [Item::OpenAdvanced] {
            assert!(step(item, &title, 1).is_empty() && step(item, &title, -1).is_empty());
        }
    }

    /// The multiplier offers what the card can do: an RTX 40 (max 2x, no Dynamic MFG) has 2x
    /// alone, an RTX 50 2x to 6x and Auto; asking for more than the card shows its most.
    #[test]
    fn the_multiplier_offers_what_the_card_can_do() {
        let texts = |v: Vec<(String, String)>| v.into_iter().map(|(_, t)| t).collect::<Vec<_>>();
        assert_eq!(texts(mult_choices(Some(2), false)), ["2x"]);
        assert_eq!(texts(mult_choices(Some(6), true)), ["2x", "3x", "4x", "5x", "6x", "Auto"]);
        assert_eq!(texts(mult_choices(Some(4), false)), ["2x", "3x", "4x"]);
        assert_eq!(texts(mult_choices(None, false)), ["2x", "3x", "4x", "5x", "6x", "Auto"]);
        let rtx40 = mult_choices(Some(2), false);
        let get = with(&[("VICTORY_FRAME_GEN_MULT", "6")]);
        assert_eq!(rtx40[current(Item::FrameGenMult, &get, &rtx40)].1, "2x");
        let rtx50 = mult_choices(Some(6), true);
        let auto = with(&[("VICTORY_FRAME_GEN_MULT", "auto")]);
        assert_eq!(rtx50[current(Item::FrameGenMult, &auto, &rtx50)].1, "Auto");
    }

    /// "Simple stretch" is what the stretch is. The render rows' help line says what renders now
    /// and, when a change waits for the next start, what renders after it.
    #[test]
    fn upscaling_choices_and_the_render_help() {
        use super::super::model::{Registry, registry_lock};
        let _lock = registry_lock();
        assert_eq!(all_values(Item::Upscaling, None), ["Off", "Simple stretch", "DLSS"]);
        assert_eq!(brief("Renders and shows at 2560 x 1440"), "2560 x 1440");
        assert_eq!(brief("Renders at 1706 x 960, shown at 2560 x 1440"), "1706 x 960 upscaled to 2560 x 1440");
        let mut model = Registry::default();
        let monitor = Some((2560, 1440));
        let before = render_help(&model, monitor);
        assert!(!before.contains("After restart"), "{before}");
        model.set("VICTORY_RESOLUTION", "2560x1440").unwrap();
        model.set("VICTORY_UPSCALE", "dlss").unwrap();
        model.set("VICTORY_UPSCALE_QUALITY", "quality").unwrap();
        let after = render_help(&model, monitor);
        assert!(after.ends_with("After restart: 1706 x 960 upscaled to 2560 x 1440."), "{after}");
        assert!(waits(&model, Item::Resolution), "no live hook: applies on restart");
        let lines = lines(&model, 0, monitor);
        assert!(lines[1].restart && lines[3].restart, "{lines:?}");
        assert_eq!(help_line(&model, Item::Quality, monitor), Some(after));
        assert_eq!(help_line(&model, Item::WindowMode, monitor), None, "obvious rows have no help");
        for name in ["VICTORY_UPSCALE", "VICTORY_UPSCALE_QUALITY", "VICTORY_RESOLUTION"] {
            model.set(name, "").unwrap();
        }
    }

    /// Live resolution, started at 2560x1440: the readout is what renders now inside the started
    /// output, plus the size on screen after a restart when the chosen one differs.
    #[test]
    fn the_live_readout_is_what_renders_now() {
        let monitor = Some((2560, 1440));
        let started = Some((2560, 1440));
        let native = with(&[("VICTORY_NATIVE_DEFAULT", "1"), ("VICTORY_UPSCALE", "dlss")]);
        assert_eq!(readout(&native, monitor, started), "Renders at 1706 x 960, shown at 2560 x 1440");
        let perf = with(&[
            ("VICTORY_NATIVE_DEFAULT", "1"),
            ("VICTORY_UPSCALE", "dlss"),
            ("VICTORY_UPSCALE_QUALITY", "performance"),
        ]);
        assert_eq!(readout(&perf, monitor, started), "Renders at 1280 x 720, shown at 2560 x 1440");
        let off = with(&[("VICTORY_NATIVE_DEFAULT", "1")]);
        assert_eq!(readout(&off, monitor, started), "Renders and shows at 2560 x 1440");
        let four_k = with(&[("VICTORY_RESOLUTION", "3840x2160"), ("VICTORY_UPSCALE", "dlss")]);
        assert_eq!(
            readout(&four_k, monitor, started),
            "Renders at 1706 x 960, shown at 2560 x 1440; 3840 x 2160 after a restart"
        );
        let small = with(&[("VICTORY_RESOLUTION", "1920x1080"), ("VICTORY_UPSCALE", "stretch")]);
        assert_eq!(
            readout(&small, monitor, started),
            "Renders at 1280 x 720, shown at 2560 x 1440; 1920 x 1080 after a restart"
        );
        // Without live resolution: the next start's plan, as before.
        assert_eq!(readout(&four_k, monitor, None), "Renders at 2560 x 1440, shown at 3840 x 2160");
    }

    /// With live resolution a quality change updates the readout at once and never waits for
    /// a restart; without it the same change does.
    #[test]
    fn live_resolution_changes_apply_now_and_never_wait() {
        use super::super::model::{Registry, registry_lock};
        let _lock = registry_lock();
        let mut model = LiveModel(Registry::default());
        let monitor = Some((2560, 1440));
        let live = live_output(&model, monitor);
        assert_eq!(live, Some((2560, 1440)));
        assert_eq!(live_output(&model.0, monitor), None, "no hooks: not live");
        model.set("VICTORY_UPSCALE", "dlss").unwrap();
        model.set("VICTORY_RESOLUTION", "3840x2160").unwrap();
        let now = |m: &LiveModel| readout(&|n| m.get(n), monitor, live_output(m, monitor));
        let before = now(&model);
        assert_eq!(before, "Renders at 1706 x 960, shown at 2560 x 1440; 3840 x 2160 after a restart");
        assert_eq!(apply(&mut model, Item::Quality, 1), Some(None));
        assert_eq!(model.get("VICTORY_UPSCALE_QUALITY").as_deref(), Some("balanced"));
        let after = now(&model);
        assert_ne!(after, before, "the readout follows at once");
        assert!(after.starts_with("Renders at 1486 x 836"), "{after}");
        model.set("VICTORY_RESOLUTION", "2560x1440").unwrap();
        assert!(!now(&model).contains("after a restart"), "{}", now(&model));
        assert!(model.pending_restart().contains(&"VICTORY_UPSCALE_QUALITY"), "the registry alone would wait");
        assert!(waiting(&model).is_empty(), "{:?}", waiting(&model));
        assert_eq!(restart_line(&waiting(&model)), None);
        let line = restart_line(&waiting(&model.0)).unwrap();
        assert!(line.contains("Upscaling quality") && line.contains("Resolution"), "{line}");
        for name in ["VICTORY_UPSCALE", "VICTORY_UPSCALE_QUALITY", "VICTORY_RESOLUTION"] {
            let _ = model.set(name, "");
        }
    }

    /// The Window mode row: Windowed by default, Borderless when set; it changes at once, so it
    /// never waits for a restart.
    #[test]
    fn window_mode_row_reads_and_steps() {
        assert_eq!(value_text(Item::WindowMode, &with(&[]), None), "Windowed");
        let borderless = with(&[("VICTORY_WINDOW_MODE", "borderless")]);
        assert_eq!(value_text(Item::WindowMode, &borderless, None), "Borderless");
        assert_eq!(step(Item::WindowMode, &with(&[]), 1), [("VICTORY_WINDOW_MODE", "borderless".to_string())]);
        assert_eq!(step(Item::WindowMode, &borderless, -1), [("VICTORY_WINDOW_MODE", "windowed".to_string())]);
        assert!(step(Item::WindowMode, &borderless, 1).is_empty());
        assert_eq!(all_values(Item::WindowMode, None), ["Windowed", "Borderless"]);
        assert_eq!(
            victory_core::settings::info("VICTORY_WINDOW_MODE").map(|i| i.apply),
            Some(victory_core::settings::Apply::Live)
        );
    }

    /// Every player row writes registry settings that exist, are not expert-only, and accept
    /// every value the row offers (as the menu's own `set` checks them); the shown value reads
    /// the written one back.
    #[test]
    fn every_row_maps_to_a_real_setting() {
        use super::super::model::registry_lock;
        let _lock = registry_lock();
        for item in ALL {
            for &name in item.names() {
                let info = victory_core::settings::info(name).unwrap_or_else(|| panic!("{item:?}: {name} not registered"));
                assert!(!info.expert, "{item:?}: {name} is expert-only");
            }
            let get0 = |n: &str| victory_core::settings::get(n);
            let n = all_values(item, None).len();
            // Walk the choices from the first to the last through `step`, as the row does.
            while step(item, &get0, -1).iter().all(|(name, v)| victory_core::settings::set(name, v).is_ok()) && can_step(item, &get0, -1) {}
            for k in 0..n {
                assert_eq!(value_text(item, &get0, None), all_values(item, None)[k], "{item:?}");
                for (name, v) in step(item, &get0, 1) {
                    victory_core::settings::set(name, &v).unwrap_or_else(|e| panic!("{item:?}: {name}={v}: {e}"));
                }
            }
            for &name in item.names() {
                let _ = victory_core::settings::set(name, "");
            }
        }
    }

    /// "restart needed" beside restart-only rows; the overlay only while its graph change waits.
    #[test]
    fn restart_needed_follows_how_each_row_applies() {
        use super::super::model::{Registry, registry_lock};
        let _lock = registry_lock();
        let mut model = Registry::default();
        for item in [Item::SkipIntro, Item::Sound, Item::Trainer, Item::VariableRefresh, Item::ReportKey] {
            assert!(waits(&model, item), "{item:?}");
        }
        for item in [Item::WindowMode, Item::FrameCap, Item::Vsync, Item::Overlay] {
            assert!(!waits(&model, item), "{item:?}");
        }
        model.set("VICTORY_FRAME_GRAPH", "1").unwrap();
        assert!(waits(&model, Item::Overlay));
        model.set("VICTORY_FRAME_GRAPH", "").unwrap();
    }

    #[test]
    fn game_tab_rows_read_as_the_game_reads_them() {
        assert_eq!(
            rows(3, &with(&[])),
            [Item::SkipIntro, Item::Sound, Item::Trainer, Item::ReportKey, Item::PcControls]
        );
        let pc = with(&[("VICTORY_PC_CONTROLS", "1"), ("VICTORY_PC_MOUSE_SENS", "1.7")]);
        assert_eq!(rows(3, &pc)[4..], [Item::PcControls, Item::MouseSpeed, Item::InvertLook]);
        assert_eq!(value_text(Item::PcControls, &pc, None), "On");
        assert_eq!(value_text(Item::MouseSpeed, &pc, None), "1.5x");
        assert_eq!(value_text(Item::MouseSpeed, &with(&[]), None), "1x");
        assert_eq!(step(Item::MouseSpeed, &pc, 1), [("VICTORY_PC_MOUSE_SENS", "2".to_string())]);
        assert_eq!(step(Item::InvertLook, &pc, 1), [("VICTORY_PC_INVERT_Y", "1".to_string())]);
        assert_eq!(rows(2, &with(&[])), [Item::FrameCap, Item::Vsync, Item::VariableRefresh, Item::Overlay]);
        assert_eq!(value_text(Item::SkipIntro, &with(&[("VICTORY_SKIP_INTRO", "true")]), None), "On");
        assert_eq!(value_text(Item::Sound, &with(&[]), None), "On");
        assert_eq!(value_text(Item::Sound, &with(&[("VICTORY_MUTE", "1")]), None), "Muted");
        assert_eq!(step(Item::Sound, &with(&[]), 1), [("VICTORY_MUTE", "1".to_string())]);
        assert_eq!(value_text(Item::Trainer, &with(&[("VICTORY_MOD_MENU", "1")]), None), "On");
        assert_eq!(step(Item::VariableRefresh, &with(&[]), 1), [("VICTORY_PRESENT_TEARING", "1".to_string())]);
        assert_eq!(first_selectable(&rows(3, &with(&[]))), 0);
    }

    #[test]
    fn the_restart_line_names_player_labels() {
        assert_eq!(restart_line(&[]), None);
        assert_eq!(
            restart_line(&["VICTORY_RAY_TRACING", "VICTORY_RESOLUTION"]).unwrap(),
            "Restart the game to apply: Ray tracing, Resolution"
        );
        assert_eq!(
            restart_line(&[
                "VICTORY_SCC_MINMAX",
                "VICTORY_FRAME_GRAPH",
                "VICTORY_CACHE_DIR"
            ])
            .unwrap(),
            "Restart the game to apply: Performance overlay, advanced settings"
        );
        assert_eq!(
            restart_line(&["VICTORY_RESOLUTION", "VICTORY_UPSCALE", "VICTORY_RAY_TRACING", "VICTORY_FRAME_GEN", "VICTORY_CACHE_DIR"])
                .unwrap(),
            "Restart the game to apply: Resolution, Upscaling, Ray tracing and 2 more"
        );
    }
}
