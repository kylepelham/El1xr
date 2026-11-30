//! (El1xr) The Display tab's resolution rows: the primary monitor's size for
//! `VICTORY_RESOLUTION=native`, and the line under Resolution, Upscaler and
//! Quality saying what the next start renders at
//! (`victory_core::render_plan`); Ray tracing's line in plain words.

use victory_core::render_plan::{self, TITLE_OUTPUT};

/// The primary monitor's mode in pixels (whatever the process's DPI
/// awareness); `None` if Windows does not say.
#[cfg(windows)]
pub fn primary_display_size() -> Option<(u32, u32)> {
    use windows_sys::Win32::Graphics::Gdi::{
        DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW,
    };
    // SAFETY: a zeroed DEVMODEW with its size set, as the call asks.
    unsafe {
        let mut mode: DEVMODEW = std::mem::zeroed();
        mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        (EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut mode) != 0
            && mode.dmPelsWidth > 0
            && mode.dmPelsHeight > 0)
            .then_some((mode.dmPelsWidth, mode.dmPelsHeight))
    }
}

#[cfg(not(windows))]
pub fn primary_display_size() -> Option<(u32, u32)> {
    None
}

/// Display rows in plain words, short enough for the row: the registry's help (the full text,
/// shown under the list for the selected row) is written for the people tuning them.
const PLAIN: &[(&str, &str)] = &[
    ("VICTORY_UPSCALE_QUALITY", "With Stretch or DLSS: the share of the resolution rendered, then upscaled"),
    ("VICTORY_FRAME_GEN", "Adds generated frames between the rendered ones: AMD FSR or NVIDIA DLSS"),
    ("VICTORY_REFLEX_ASIDE", "With DLSS frame generation: Reflex's wait on a thread of its own"),
    ("VICTORY_FG_BLUR_RESET", "Frame generation starts over while a menu blurs the screen"),
    ("VICTORY_FG_SHOW_GENERATED", "Diagnostic: only the frames frame generation makes are shown"),
    ("VICTORY_FG_GAP_RESET_MS", "Frame generation starts over after a frame this many ms late; 0 off"),
    ("VICTORY_FG_HUDLESS_AT_COMPOSITE", "Frame generation's picture without the HUD taken at the last HUD draw"),
    ("VICTORY_FG_DEFORM_RESET", "Frames frame generation starts over for after a car is damaged; 0 off"),
    ("VICTORY_FRAME_GEN_MULT", "Frames shown per rendered one with DLSS, 2x to 6x; never above the card's most"),
    ("VICTORY_DLSS_PRESET", "Which DLSS model: K is the newest, Default lets DLSS choose"),
    ("VICTORY_PRESENT_SMOOTH_READY", "Pacing follows when frames were ready; 2 from the first world frame"),
    ("VICTORY_LOAD_END", "World: the loading frame rate ends when the world first shows"),
    ("VICTORY_HOLD_LAST_FRAME", "A black frame shows the last good one instead (hides one-frame flashes)"),
    ("VICTORY_AMBIENT_ONCE", "The ambient light counts one bounce, so it does not feed on itself"),
    ("VICTORY_NATIVE_DEFAULT", "With no Resolution chosen, use this monitor's instead of 3840x2160"),
    ("VICTORY_RAY_TRACING_NATIVE", "Lets Ray tracing = Native DXR expand the host DXR switch set at launch"),
    ("VICTORY_DLSS_QUALITY", "The DLSS mode on its own; Quality above sets it for you"),
    ("VICTORY_FFX_SCALE", "FidelityFX render scale, 0.5 to 1.0; Quality above sets it for you"),
    ("VICTORY_UPSCALER", "The title's upscaler: its own, or FidelityFX (needed for DLSS)"),
    ("VICTORY_SHARPEN", "Sharpens the picture after DLSS: 0 off, 0.3 mild, 1 the most"),
    ("VICTORY_DLSS_REACTIVE", "Gives DLSS the title's reactive mask, when the title has one"),
];

/// `name`'s line in plain words, if the Display tab has one for it.
pub fn plain(name: &str) -> Option<&'static str> {
    PLAIN.iter().find(|(n, _)| *n == name).map(|&(_, line)| line)
}

/// The line under `name`'s row for the values `get` gives: what the next
/// start renders, else its plain words ([`plain`]); `None`: the row's help.
pub fn detail(
    name: &str,
    get: impl Fn(&str) -> Option<String>,
    native: impl Fn() -> Option<(u32, u32)>,
) -> Option<String> {
    sized(name, get, native).or_else(|| plain(name).map(str::to_string))
}

/// The resolution rows' line (and Ray tracing's).
fn sized(
    name: &str,
    get: impl Fn(&str) -> Option<String>,
    native: impl Fn() -> Option<(u32, u32)>,
) -> Option<String> {
    if name == victory_core::settings::ray_tracing::NAME {
        let mode = victory_core::settings::ray_tracing::mode(get(name).as_deref());
        if mode == victory_core::settings::ray_tracing::Mode::Off
            && let Some(note) = victory_core::settings::rt_budget::fell_back()
        {
            return Some(note);
        }
        let native_ok = victory_core::settings::ray_tracing::native_enabled(&get);
        let cache = crate::rt_cache::status(mode);
        return Some(ray_tracing_line_for(mode, native_ok, cache));
    }
    if !matches!(
        name,
        "VICTORY_RESOLUTION" | "VICTORY_UPSCALE" | "VICTORY_UPSCALE_QUALITY"
    ) {
        return None;
    }
    let plan = render_plan::plan(&get, &native);
    let target = plan
        .as_ref()
        .and_then(|p| p.output)
        .or_else(|| {
            get("VICTORY_OUTPUT")
                .as_deref()
                .and_then(render_plan::parse_mode)
        })
        .unwrap_or(TITLE_OUTPUT);
    let (w, h) = target;
    if name == "VICTORY_RESOLUTION" {
        if let Some(l) = victory_core::live_resolution::resolution_line(target) { return Some(l); }
        let chosen = get(name).unwrap_or_default();
        if chosen.trim().is_empty() && plan.as_ref().is_some_and(|p| p.defaulted) {
            let monitor = native().map_or(String::new(), |(mw, mh)| format!(" {mw}x{mh}"));
            return Some(format!(
                "Not chosen: this monitor's{monitor}, output {w}x{h}; a choice is kept for the next start"
            ));
        }
        return Some(if chosen.trim().eq_ignore_ascii_case("native") {
            match native() {
                Some((mw, mh)) => format!(
                    "Native: output {w}x{h} (this monitor {mw}x{mh}); the swap chain follows"
                ),
                None => format!("Native: the monitor's size is unknown, output {w}x{h}"),
            }
        } else if chosen.is_empty() {
            format!("Not chosen: the title's {w}x{h}; a choice is kept for the next start")
        } else {
            format!("Output {w}x{h}; the swap chain follows")
        });
    }
    let upscale = get("VICTORY_UPSCALE")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if plan.is_none() {
        // Today's: the title's own upscale at its 2/3 (or `VICTORY_RENDER_SCALE`).
        let own = matches!(upscale.as_str(), "" | "off")
            && get("VICTORY_UPSCALER").is_none_or(|u| u.trim() != "7");
        if name != "VICTORY_UPSCALE" || !own {
            return None;
        }
        let scale = get("VICTORY_RENDER_SCALE")
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(2.0 / 3.0);
        let (rw, rh) = render_plan::title_render_size(target, scale);
        return Some(format!("Off: the title's own upscale renders {rw}x{rh} -> {w}x{h}"));
    }
    let quality = get("VICTORY_UPSCALE_QUALITY");
    Some(render_plan::describe(
        target,
        &upscale,
        quality.as_deref().filter(|q| !q.is_empty()),
    ))
}

/// `VICTORY_MENU_RENDER_INFO=1` (live, default off): Resolution, Upscaler and Quality read as
/// [`readout`], and Reset on Resolution goes back to the monitor's size ([`reset_target`]).
pub fn render_info_on() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_MENU_RENDER_INFO");
    ON.get_bool()
}

/// What a start with these values renders: the output, the size rendered before the upscaler
/// (`None`: the title picks it, or an upscaler waits for a size), and the upscaler's short name.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderInfo {
    pub output: (u32, u32),
    pub render: Option<(u32, u32)>,
    pub tag: String,
}

/// The tag of FidelityFX at the title's own scale (no render size known).
const OWN_SCALE: &str = "FidelityFX";

/// [`RenderInfo`] for these values, as the render plan derives it at start.
pub fn render_info(get: impl Fn(&str) -> Option<String>, native: impl Fn() -> Option<(u32, u32)>) -> RenderInfo {
    let plan = render_plan::plan(&get, &native);
    let output = plan
        .as_ref()
        .and_then(|p| p.output)
        .or_else(|| get("VICTORY_OUTPUT").as_deref().and_then(render_plan::parse_mode))
        .unwrap_or(TITLE_OUTPUT);
    let upscale = get("VICTORY_UPSCALE").unwrap_or_default().trim().to_ascii_lowercase();
    let name = match upscale.as_str() {
        "dlss" => "DLSS",
        "stretch" => "Stretch",
        _ => "",
    };
    let (render, tag) = if plan.is_some() {
        if name.is_empty() {
            (Some(output), "no upscaler".to_string())
        } else {
            let q = get("VICTORY_UPSCALE_QUALITY")
                .as_deref()
                .and_then(render_plan::quality)
                .or_else(|| render_plan::quality(render_plan::DEFAULT_QUALITY))
                .expect("the default mode");
            (Some(render_plan::render_scale(output, q.scale).1), format!("{name} {}", q.label))
        }
    } else {
        let scale = |n: &str| get(n).and_then(|s| s.trim().parse::<f32>().ok());
        if get("VICTORY_UPSCALER").is_some_and(|u| u.trim() == "7") {
            match scale("VICTORY_FFX_SCALE") {
                Some(s) => (
                    Some(render_plan::title_render_size(output, s)),
                    if name.is_empty() { OWN_SCALE } else { name }.to_string(),
                ),
                None => (None, OWN_SCALE.to_string()),
            }
        } else if name.is_empty() {
            let s = scale("VICTORY_RENDER_SCALE").unwrap_or(2.0 / 3.0);
            (Some(render_plan::title_render_size(output, s)), "title's upscaler".to_string())
        } else {
            (None, name.to_string())
        }
    };
    RenderInfo { output, render, tag }
}

/// What the next start renders, the same words on the three rows: `Render: 1706x960 ->
/// 2560x1440 (DLSS Quality)`; `Native: 2560x1440 (no upscaler)` when the render is the output;
/// an upscaler chosen without the switches that run it says so.
pub fn readout(get: impl Fn(&str) -> Option<String>, native: impl Fn() -> Option<(u32, u32)>) -> String {
    let RenderInfo { output: (w, h), render, tag } = render_info(get, native);
    match render {
        Some(r) if r == (w, h) => format!("Native: {w}x{h} ({tag})"),
        Some((rw, rh)) => format!("Render: {rw}x{rh} -> {w}x{h} ({tag})"),
        None if tag == OWN_SCALE => format!("Output {w}x{h}; FidelityFX at the title's own scale"),
        None => format!("Output {w}x{h}; {tag} waits for a Resolution or Quality"),
    }
}

/// The row line of Resolution, Upscaler and Quality with [`render_info_on`]: the [`readout`],
/// after where Resolution's output comes from when it is not a chosen size.
pub fn readout_line(
    name: &str,
    get: impl Fn(&str) -> Option<String>,
    native: impl Fn() -> Option<(u32, u32)>,
) -> Option<String> {
    let line = match name {
        "VICTORY_UPSCALE" | "VICTORY_UPSCALE_QUALITY" => readout(&get, &native),
        "VICTORY_RESOLUTION" => {
            let chosen = get(name).unwrap_or_default();
            let chosen = chosen.trim();
            let monitor = chosen.eq_ignore_ascii_case("native")
                || (chosen.is_empty()
                    && render_plan::chosen_resolution(&get).is_some_and(|(_, defaulted)| defaulted)
                    && native().is_some());
            let from = if monitor {
                "Monitor's size. "
            } else if chosen.is_empty() {
                "Title's size. "
            } else {
                ""
            };
            format!("{from}{}", readout(&get, &native))
        }
        _ => return None,
    };
    Some(line)
}

/// With [`render_info_on`] and `VICTORY_NATIVE_DEFAULT=1`: what Reset on Resolution sets when its
/// launch value is a chosen size (a saved one; clearing would go back to it): `native`, the
/// monitor's size the default stands for. `None`: the usual reset.
pub fn reset_target(
    name: &str,
    get: impl Fn(&str) -> Option<String>,
    launched: Option<String>,
) -> Option<&'static str> {
    let is_native = |v: &str| v.trim().eq_ignore_ascii_case("native");
    (name == "VICTORY_RESOLUTION"
        && get(render_plan::NATIVE_DEFAULT).as_deref().map(str::trim) == Some("1")
        && launched.as_deref().is_some_and(|v| !v.trim().is_empty() && !is_native(v)))
    .then_some("native")
}

/// Ray tracing's line for its mode, native opt-in and on-disk cache status.
pub(super) fn ray_tracing_line_for(
    mode: victory_core::settings::ray_tracing::Mode,
    native_ok: bool,
    cache: crate::rt_cache::Status,
) -> String {
    use victory_core::settings::ray_tracing::Mode;
    let suffix = match cache {
        crate::rt_cache::Status::Warm => " (cache warm)",
        crate::rt_cache::Status::Cold => " (not prewarmed)",
        crate::rt_cache::Status::Unknown => "",
    };
    match mode {
        Mode::Off => format!("Off: ambient stand-in reflections{suffix}"),
        Mode::Console => format!("On: console ray-traced glass, puddles and car paint{suffix}"),
        Mode::Native if native_ok => {
            format!("Native DXR: hardware reflections and shadows{suffix}")
        }
        Mode::Native => "Native DXR: enable Ray tracing native mode under Overrides".into(),
    }
}

/// The value an unset `name` stands for: Resolution's output size, and Quality's mode while an
/// upscaler is on.
pub fn effective(
    name: &str,
    get: impl Fn(&str) -> Option<String>,
    native: impl Fn() -> Option<(u32, u32)>,
) -> Option<String> {
    if get(name).is_some_and(|v| !v.trim().is_empty()) {
        return None;
    }
    match name {
        "VICTORY_RESOLUTION" => {
            let plan = render_plan::plan(&get, &native);
            let (w, h) = plan
                .and_then(|p| p.output)
                .or_else(|| get("VICTORY_OUTPUT").as_deref().and_then(render_plan::parse_mode))
                .unwrap_or(TITLE_OUTPUT);
            Some(format!("{w}x{h}"))
        }
        "VICTORY_UPSCALE_QUALITY" => {
            let upscale = get("VICTORY_UPSCALE").unwrap_or_default();
            matches!(upscale.trim(), "stretch" | "dlss").then(|| render_plan::DEFAULT_QUALITY.to_string())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn with(pairs: &[(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<&str, &str> = pairs.iter().copied().collect();
        move |n| map.get(n).map(|v| v.to_string())
    }

    const MONITOR: fn() -> Option<(u32, u32)> = || Some((2560, 1440));

    #[test]
    fn rows_say_what_the_next_start_renders() {
        let v = with(&[
            ("VICTORY_RESOLUTION", "native"),
            ("VICTORY_UPSCALE", "dlss"),
            ("VICTORY_UPSCALE_QUALITY", "quality"),
        ]);
        assert_eq!(
            detail("VICTORY_UPSCALE_QUALITY", &v, MONITOR).unwrap(),
            "Quality: renders 1706x960 -> 2560x1440"
        );
        assert_eq!(
            detail("VICTORY_UPSCALE", &v, MONITOR).unwrap(),
            "Quality: renders 1706x960 -> 2560x1440"
        );
        assert_eq!(
            detail("VICTORY_RESOLUTION", &v, MONITOR).unwrap(),
            "Native: output 2560x1440 (this monitor 2560x1440); the swap chain follows"
        );
        let v = with(&[
            ("VICTORY_RESOLUTION", "3840x2160"),
            ("VICTORY_UPSCALE", "dlss"),
            ("VICTORY_UPSCALE_QUALITY", "performance"),
        ]);
        assert_eq!(
            detail("VICTORY_UPSCALE_QUALITY", &v, MONITOR).unwrap(),
            "Performance: renders 1920x1080 -> 3840x2160"
        );
        let v = with(&[
            ("VICTORY_RESOLUTION", "2560x1440"),
            ("VICTORY_UPSCALE", "off"),
        ]);
        assert_eq!(
            detail("VICTORY_UPSCALE", &v, MONITOR).unwrap(),
            "Upscaler off: renders 2560x1440, the target"
        );
        assert_eq!(detail("VICTORY_FFX_SCALE", &v, MONITOR).as_deref(), plain("VICTORY_FFX_SCALE"));
        assert_eq!(detail("VICTORY_OVERLAY", &v, MONITOR), None);
    }

    #[test]
    fn without_a_plan_the_rows_say_todays_sizes() {
        let v = with(&[]);
        assert_eq!(
            detail("VICTORY_UPSCALE", &v, MONITOR).unwrap(),
            "Off: the title's own upscale renders 2560x1440 -> 3840x2160"
        );
        let v = with(&[("VICTORY_OUTPUT", "1920x1080"), ("VICTORY_RENDER_SCALE", "1")]);
        assert_eq!(
            detail("VICTORY_UPSCALE", &v, MONITOR).unwrap(),
            "Off: the title's own upscale renders 1920x1080 -> 1920x1080"
        );
        let v = with(&[("VICTORY_UPSCALE", "dlss")]);
        assert_eq!(detail("VICTORY_UPSCALE", &v, MONITOR), None);
        assert_eq!(detail("VICTORY_UPSCALE_QUALITY", &v, MONITOR).as_deref(), plain("VICTORY_UPSCALE_QUALITY"));
        assert_eq!(
            detail("VICTORY_RESOLUTION", &v, MONITOR).unwrap(),
            "Not chosen: the title's 3840x2160; a choice is kept for the next start"
        );
    }

    /// Unset values read as what they stand for: the title's 4K, the monitor's size with
    /// `VICTORY_NATIVE_DEFAULT=1`, DLSS's Quality while it is on; a chosen value is its own.
    #[test]
    fn unset_rows_read_as_the_size_and_mode_they_give() {
        assert_eq!(effective("VICTORY_RESOLUTION", with(&[]), MONITOR).as_deref(), Some("3840x2160"));
        let auto = with(&[("VICTORY_NATIVE_DEFAULT", "1"), ("VICTORY_UPSCALE", "dlss")]);
        assert_eq!(effective("VICTORY_RESOLUTION", &auto, MONITOR).as_deref(), Some("2560x1440"));
        assert_eq!(effective("VICTORY_UPSCALE_QUALITY", &auto, MONITOR).as_deref(), Some("quality"));
        assert_eq!(
            detail("VICTORY_RESOLUTION", &auto, MONITOR).unwrap(),
            "Not chosen: this monitor's 2560x1440, output 2560x1440; a choice is kept for the next start"
        );
        assert_eq!(
            detail("VICTORY_UPSCALE_QUALITY", &auto, MONITOR).unwrap(),
            "Quality: renders 1706x960 -> 2560x1440"
        );
        let chosen = with(&[("VICTORY_NATIVE_DEFAULT", "1"), ("VICTORY_RESOLUTION", "1920x1080")]);
        assert_eq!(effective("VICTORY_RESOLUTION", &chosen, MONITOR), None);
        assert_eq!(effective("VICTORY_UPSCALE_QUALITY", with(&[("VICTORY_UPSCALE", "off")]), MONITOR), None);
        assert_eq!(effective("VICTORY_OVERLAY", with(&[]), MONITOR), None);
    }

    #[test]
    fn ray_tracing_reads_in_plain_words() {
        use victory_core::settings::ray_tracing::Mode;
        let off = detail("VICTORY_RAY_TRACING", with(&[]), MONITOR).unwrap();
        assert!(off.starts_with("Off: "), "{off}");
        let on = detail("VICTORY_RAY_TRACING", with(&[("VICTORY_RAY_TRACING", "on")]), MONITOR).unwrap();
        assert!(on.starts_with("On: "), "{on}");
        let nat_off = detail("VICTORY_RAY_TRACING", with(&[("VICTORY_RAY_TRACING", "native")]), MONITOR).unwrap();
        assert!(nat_off.contains("Overrides"), "{nat_off}");
        let nat_on = detail(
            "VICTORY_RAY_TRACING",
            with(&[("VICTORY_RAY_TRACING", "native"), ("VICTORY_RAY_TRACING_NATIVE", "1")]),
            MONITOR,
        )
        .unwrap();
        assert!(nat_on.starts_with("Native DXR: hardware"), "{nat_on}");
        assert!(ray_tracing_line_for(Mode::Native, true, crate::rt_cache::Status::Warm).ends_with("(cache warm)"));
        assert!(ray_tracing_line_for(Mode::Native, true, crate::rt_cache::Status::Cold).ends_with("(not prewarmed)"));
        assert!(!format!("{off}{on}{nat_off}{nat_on}").contains("VICTORY_"));
    }

    /// Kyle's 2560x1440 monitor: the three rows read as the render size, the output and the
    /// upscaler, for the monitor default, a saved 4K choice, Native and the title's own.
    #[test]
    fn the_readout_says_render_output_and_upscaler() {
        let line = |name: &str, v: &dyn Fn(&str) -> Option<String>| readout_line(name, v, MONITOR).unwrap();
        let auto = with(&[("VICTORY_NATIVE_DEFAULT", "1")]);
        assert_eq!(line("VICTORY_RESOLUTION", &auto), "Monitor's size. Native: 2560x1440 (no upscaler)");
        assert_eq!(line("VICTORY_UPSCALE", &auto), "Native: 2560x1440 (no upscaler)");
        let saved = with(&[
            ("VICTORY_NATIVE_DEFAULT", "1"),
            ("VICTORY_RESOLUTION", "3840x2160"),
            ("VICTORY_UPSCALE", "dlss"),
            ("VICTORY_UPSCALE_QUALITY", "quality"),
        ]);
        for name in ["VICTORY_UPSCALE", "VICTORY_UPSCALE_QUALITY", "VICTORY_RESOLUTION"] {
            assert_eq!(line(name, &saved), "Render: 2560x1440 -> 3840x2160 (DLSS Quality)", "{name}");
        }
        let native = with(&[("VICTORY_RESOLUTION", "native"), ("VICTORY_UPSCALE", "dlss")]);
        assert_eq!(line("VICTORY_RESOLUTION", &native), "Monitor's size. Render: 1706x960 -> 2560x1440 (DLSS Quality)");
        let dlaa = with(&[("VICTORY_RESOLUTION", "1920x1080"), ("VICTORY_UPSCALE", "stretch"), ("VICTORY_UPSCALE_QUALITY", "dlaa")]);
        assert_eq!(line("VICTORY_UPSCALE_QUALITY", &dlaa), "Native: 1920x1080 (Stretch DLAA)");
        // No plan: the title's own upscale, an explicit FidelityFX scale, an upscaler alone.
        assert_eq!(line("VICTORY_RESOLUTION", &with(&[])), "Title's size. Render: 2560x1440 -> 3840x2160 (title's upscaler)");
        let ffx = with(&[("VICTORY_UPSCALER", "7"), ("VICTORY_FFX_SCALE", "0.5"), ("VICTORY_UPSCALE", "dlss")]);
        assert_eq!(line("VICTORY_UPSCALE", &ffx), "Render: 1920x1080 -> 3840x2160 (DLSS)");
        let alone = with(&[("VICTORY_UPSCALE", "dlss")]);
        assert_eq!(line("VICTORY_UPSCALE", &alone), "Output 3840x2160; DLSS waits for a Resolution or Quality");
        let alone_on = with(&[("VICTORY_UPSCALE", "dlss"), ("VICTORY_UPSCALE_ALONE", "1")]);
        assert_eq!(line("VICTORY_UPSCALE", &alone_on), "Render: 2560x1440 -> 3840x2160 (DLSS Quality)");
        assert_eq!(readout_line("VICTORY_FFX_SCALE", &saved, MONITOR), None);
        // Every quality at every output: the exact render sizes of the plan.
        for r in render_plan::RESOLUTIONS.iter().filter(|r| **r != "native") {
            for q in render_plan::QUALITIES {
                let v = |n: &str| match n {
                    "VICTORY_RESOLUTION" => Some(r.to_string()),
                    "VICTORY_UPSCALE" => Some("dlss".into()),
                    "VICTORY_UPSCALE_QUALITY" => Some(q.to_string()),
                    _ => None,
                };
                let p = render_plan::plan(v, MONITOR).unwrap();
                let ((w, h), (rw, rh)) = (p.output.unwrap(), p.render.unwrap());
                let got = readout(v, MONITOR);
                assert!(got.contains(&format!("{w}x{h}")) && got.contains(&format!("{rw}x{rh}")), "{got}");
            }
        }
    }

    /// Reset on Resolution after a restart with a saved size (its launch value) goes to Native,
    /// the monitor default; a size chosen in this run (no launch value) uses the usual clear.
    #[test]
    fn resolution_reset_goes_back_to_the_monitor() {
        let saved = with(&[("VICTORY_NATIVE_DEFAULT", "1"), ("VICTORY_RESOLUTION", "3840x2160")]);
        assert_eq!(reset_target("VICTORY_RESOLUTION", &saved, Some("3840x2160".into())), Some("native"));
        assert_eq!(reset_target("VICTORY_RESOLUTION", &saved, None), None, "chosen in this run");
        assert_eq!(reset_target("VICTORY_UPSCALE", &saved, Some("dlss".into())), None);
        let off = with(&[("VICTORY_RESOLUTION", "3840x2160")]);
        assert_eq!(reset_target("VICTORY_RESOLUTION", &off, Some("3840x2160".into())), None, "no monitor default");
        let native = with(&[("VICTORY_NATIVE_DEFAULT", "1"), ("VICTORY_RESOLUTION", "native")]);
        assert_eq!(reset_target("VICTORY_RESOLUTION", &native, Some("3840x2160".into())), Some("native"), "again: stays");
        assert_eq!(reset_target("VICTORY_RESOLUTION", &native, Some("Native".into())), None, "launched native");
    }

    #[cfg(windows)]
    #[test]
    fn the_primary_monitor_has_a_size() {
        let (w, h) = primary_display_size().expect("a desktop session");
        assert!(w >= 640 && h >= 480, "{w}x{h}");
    }
}
