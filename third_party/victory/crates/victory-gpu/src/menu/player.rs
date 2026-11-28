//! (El1xr) The player menu, `VICTORY_MENU_PLAYER=1` (live, default off): what F9 opens with it on.
//! Three tabs of settings a player understands and that work in this build, in plain words, and an
//! Advanced entry at the end that opens the full settings menu (every registry tab, the filter
//! bar, the expert toggle) behind a one-line warning. No switch names, apply tags or legend here;
//! a change that waits for the next start is named in one line at the bottom.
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
pub const TITLES: [&str; 4] = ["Display", "Graphics", "Performance", "Advanced"];
/// [`Tab::Player`]'s index of the Advanced entry.
pub const ADVANCED: u8 = 3;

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
    Resolution,
    Upscaling,
    Quality,
    Sharpness,
    /// What the picture renders at and is shown at: text only, never selected.
    Readout,
    RayTracing,
    FrameGen,
    FrameCap,
    Vsync,
    Overlay,
    ReportKey,
    /// The Advanced entry's warning: text only.
    Warning,
    OpenAdvanced,
}

impl Item {
    pub fn selectable(self) -> bool {
        !matches!(self, Item::Readout | Item::Warning)
    }

    /// The row's label.
    pub fn label(self) -> &'static str {
        match self {
            Item::Resolution => "Resolution",
            Item::Upscaling => "Upscaling",
            Item::Quality => "Upscaling quality",
            Item::Sharpness => "Sharpness",
            Item::Readout => "",
            Item::RayTracing => "Ray tracing",
            Item::FrameGen => "Frame generation",
            Item::FrameCap => "Frame-rate limit",
            Item::Vsync => "V-sync",
            Item::Overlay => "Performance overlay",
            Item::ReportKey => "Problem report key",
            Item::Warning => "These settings are for testing and troubleshooting.",
            Item::OpenAdvanced => "Open advanced settings",
        }
    }

    /// The row's one short sentence.
    pub fn sentence(self) -> &'static str {
        match self {
            Item::Resolution => "The size of the picture. Native matches your monitor.",
            Item::Upscaling => "Draws fewer pixels and fills in the rest, for a higher frame rate.",
            Item::Quality => "Higher quality draws more pixels; lower runs faster.",
            Item::Sharpness => "How crisp DLSS makes edges and fine detail.",
            Item::Readout => "",
            Item::RayTracing => {
                "Realistic reflections. The first start after turning it on takes longer."
            }
            Item::FrameGen => "Adds an extra frame between each pair, for smoother motion.",
            Item::FrameCap => "The most frames drawn each second.",
            Item::Vsync => "Stops tearing by waiting for your screen; adds a little delay.",
            Item::Overlay => "Shows the frame rate in the top-left corner of the game.",
            Item::ReportKey => {
                "Hold F11, or View and RS, to save a report of the last few seconds."
            }
            Item::Warning => "Changing them can make the game unstable. Esc comes back here.",
            Item::OpenAdvanced => "Every setting, with the names the developers use.",
        }
    }

    /// The registry settings the row writes.
    pub fn names(self) -> &'static [&'static str] {
        match self {
            Item::Resolution => &["VICTORY_RESOLUTION"],
            Item::Upscaling => &["VICTORY_UPSCALE"],
            Item::Quality => &["VICTORY_UPSCALE_QUALITY"],
            Item::Sharpness => &["VICTORY_DLSS_SHARPNESS"],
            Item::RayTracing => &["VICTORY_RAY_TRACING"],
            Item::FrameGen => &["VICTORY_FRAME_GEN"],
            Item::FrameCap => &["VICTORY_PRESENT_CAP"],
            Item::Vsync => &["VICTORY_PRESENT_SYNC"],
            Item::Overlay => &["VICTORY_OVERLAY", "VICTORY_FRAME_GRAPH"],
            Item::ReportKey => &["VICTORY_REPORT_KEY"],
            Item::Readout | Item::Warning | Item::OpenAdvanced => &[],
        }
    }
}

fn is_on(v: Option<String>, on: &str) -> bool {
    v.is_some_and(|v| v.trim().eq_ignore_ascii_case(on))
}

/// The rows of player tab `tab` for these values: Quality only with an upscaler, Sharpness only
/// with DLSS.
pub fn rows(tab: u8, get: &dyn Fn(&str) -> Option<String>) -> Vec<Item> {
    match tab {
        0 => {
            let upscale = get("VICTORY_UPSCALE")
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            let mut v = vec![Item::Resolution, Item::Upscaling];
            if matches!(upscale.as_str(), "stretch" | "dlss") {
                v.push(Item::Quality);
            }
            if upscale == "dlss" {
                v.push(Item::Sharpness);
            }
            v.push(Item::Readout);
            v
        }
        1 => vec![Item::RayTracing, Item::FrameGen],
        2 => vec![Item::FrameCap, Item::Vsync, Item::Overlay, Item::ReportKey],
        _ => vec![Item::Warning, Item::OpenAdvanced],
    }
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
const SHARPNESS_STEPS: u32 = 10;

/// The row's choices as (value of its first setting, shown text); the Overlay's value is its
/// own key (`off`, `fps`, `graph`).
fn choices(item: Item, native: Option<(u32, u32)>) -> Vec<(String, String)> {
    let pair = |v: &str, t: &str| (v.to_string(), t.to_string());
    match item {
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
            pair("stretch", "Basic"),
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
        Item::Sharpness => (0..=SHARPNESS_STEPS)
            .map(|k| {
                let shown = if k == 0 {
                    "Off".to_string()
                } else {
                    format!("{}%", k * 100 / SHARPNESS_STEPS)
                };
                (format!("{}", k as f32 / SHARPNESS_STEPS as f32), shown)
            })
            .collect(),
        Item::RayTracing => vec![pair("off", "Off"), pair("on", "On")],
        Item::FrameGen => vec![pair("off", "Off"), pair("dlss", "On")],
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
        Item::Vsync | Item::ReportKey => vec![pair("0", "Off"), pair("1", "On")],
        Item::Overlay => vec![
            pair("off", "Off"),
            pair("fps", "FPS"),
            pair("graph", "FPS and graph"),
        ],
        Item::Readout | Item::Warning => Vec::new(),
        Item::OpenAdvanced => vec![pair("open", "Open")],
    }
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
        Item::Upscaling => value("VICTORY_UPSCALE").and_then(|v| find(&v)).unwrap_or(0),
        Item::Quality => {
            find(&value("VICTORY_UPSCALE_QUALITY").unwrap_or(render_plan::DEFAULT_QUALITY.into()))
                .unwrap_or(1)
        }
        Item::Sharpness => {
            let s = value("VICTORY_DLSS_SHARPNESS")
                .and_then(|v| v.parse::<f32>().ok())
                .unwrap_or(0.0);
            ((s.clamp(0.0, 1.0) * SHARPNESS_STEPS as f32).round() as usize).min(list.len() - 1)
        }
        Item::RayTracing => usize::from(value("VICTORY_RAY_TRACING").is_some_and(|v| v != "off")),
        Item::FrameGen => usize::from(value("VICTORY_FRAME_GEN").is_some_and(|v| v != "off")),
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
        Item::Overlay => match (
            is_on(get("VICTORY_OVERLAY"), "0"),
            is_on(get("VICTORY_FRAME_GRAPH"), "1"),
        ) {
            (true, _) => 0,
            (false, false) => 1,
            (false, true) => 2,
        },
        Item::Readout | Item::Warning | Item::OpenAdvanced => 0,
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

/// What the picture renders at and is shown at, for the next start.
pub fn readout(get: &dyn Fn(&str) -> Option<String>, native: Option<(u32, u32)>) -> String {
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
    const ITEMS: [Item; 10] = [
        Item::Resolution,
        Item::Upscaling,
        Item::Quality,
        Item::Sharpness,
        Item::RayTracing,
        Item::FrameGen,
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
                ("Q E", "tabs"),
            ]);
            v.push((format!("{hotkey} / Esc"), "close"));
            v
        }
        super::input::Device::Pad => owned(&[
            ("D-pad", "select"),
            ("LT RT", "change"),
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
    item.names()
        .iter()
        .any(|n| model.apply_of(n) != Apply::Live)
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

    const ALL: [Item; 13] = [
        Item::Resolution,
        Item::Upscaling,
        Item::Quality,
        Item::Sharpness,
        Item::Readout,
        Item::RayTracing,
        Item::FrameGen,
        Item::FrameCap,
        Item::Vsync,
        Item::Overlay,
        Item::ReportKey,
        Item::Warning,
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
        assert_eq!(TITLES.len(), 4);
        for item in ALL {
            for text in [item.label(), item.sentence()] {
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
            assert!(
                item.sentence().len() <= 74,
                "{:?}: {}",
                item,
                item.sentence()
            );
            assert!(item.label().len() <= 52, "{item:?}");
        }
    }

    #[test]
    fn display_rows_follow_the_upscaler() {
        assert_eq!(
            rows(0, &with(&[])),
            [Item::Resolution, Item::Upscaling, Item::Readout]
        );
        assert_eq!(
            rows(0, &with(&[("VICTORY_UPSCALE", "stretch")])),
            [
                Item::Resolution,
                Item::Upscaling,
                Item::Quality,
                Item::Readout
            ]
        );
        assert_eq!(
            rows(0, &with(&[("VICTORY_UPSCALE", "DLSS")])),
            [
                Item::Resolution,
                Item::Upscaling,
                Item::Quality,
                Item::Sharpness,
                Item::Readout
            ]
        );
        assert_eq!(rows(1, &with(&[])), [Item::RayTracing, Item::FrameGen]);
        assert_eq!(
            rows(2, &with(&[])),
            [Item::FrameCap, Item::Vsync, Item::Overlay, Item::ReportKey]
        );
        assert_eq!(
            rows(ADVANCED, &with(&[])),
            [Item::Warning, Item::OpenAdvanced]
        );
        assert_eq!(first_selectable(&rows(ADVANCED, &with(&[]))), 1);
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
        assert_eq!(readout(&auto, monitor), "Renders and shows at 2560 x 1440");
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
        assert_eq!(value_text(Item::Sharpness, &saved, monitor), "Off");
        assert_eq!(
            readout(&saved, monitor),
            "Renders at 2560 x 1440, shown at 3840 x 2160"
        );
        let native = with(&[
            ("VICTORY_RESOLUTION", "native"),
            ("VICTORY_UPSCALE", "dlss"),
        ]);
        assert_eq!(
            readout(&native, monitor),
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
        assert_eq!(value_text(Item::Readout, &title, monitor), "");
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
            step(Item::Sharpness, &title, 1),
            [("VICTORY_DLSS_SHARPNESS", "0.1".to_string())]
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
        for item in [Item::Readout, Item::Warning, Item::OpenAdvanced] {
            assert!(step(item, &title, 1).is_empty() && step(item, &title, -1).is_empty());
        }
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
