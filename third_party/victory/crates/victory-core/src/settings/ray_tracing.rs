//! (El1xr) `VICTORY_RAY_TRACING=off|on|native`: the menu's one ray-tracing
//! switch over the set of switches that makes the title's ray tracing run.
//!
//! - `off` (the default): nothing is added. The launcher's stand-in stays:
//!   the structure builder off, every ray a miss (`VICTORY_BVH_NO_HIT=1`),
//!   the ambient light in place of what the rays would find.
//!   (`VICTORY_RT_MISS_SKY` and `VICTORY_RT_GLASS_SKY` only apply while rays
//!   all miss with the builder off, and are superseded by
//!   `VICTORY_AMBIENT_SKY_BOUND`, so neither mode sets them.)
//! - `on`: [`init`](super::init) adds [`ON`] to the environment, after the
//!   settings file and before any reader (and the shader cache key) looks:
//!   the console software structure builder with its fixes and reflection hits.
//! - `native` (gated behind `VICTORY_RAY_TRACING_NATIVE=1`, default off):
//!   [`init`](super::init) adds [`NATIVE`] to the environment: the host DXR
//!   acceleration structure mirror (`VICTORY_BVH_HOOK`, `VICTORY_NATIVE_BVH`
//!   with batching, refit and GPU instances) and inline ray-query splices for
//!   reflections (`VICTORY_NATIVE_GLASS`) and shadows (`VICTORY_NATIVE_SHADOW`),
//!   without running the console software builder.
//!
//! A switch of [`ON`] or [`NATIVE`] the environment or the settings file
//! already sets keeps its value, so a single switch can still be turned back
//! (`VICTORY_BVH_PREMAP=0`, `VICTORY_NATIVE_SHADOW=0`) or added.
//!
//! What the stand-in does where the rays now find something steps aside in
//! the GPU crate (`ambient::steps_aside`): with only the reflections
//! walking the structures ([`ON`]'s `VICTORY_RT_HIT_ONLY`), the reflection
//! stand-ins (ambient specular, sky bound) step aside and the diffuse one
//! stays, because the light probes' rays still miss. `VICTORY_BVH_BUILDER=1`
//! already overrides `VICTORY_BVH_NO_HIT` and the miss-sky scales.
//!
//! Several switches of [`ON`] and [`NATIVE`] are in the shader cache key, so
//! each mode is its own cache variant; `lancer_victory.ps1 -Precompile
//! -PrecompileRayTracing` (`dev.py prewarm --ray-tracing-both`) warms them.

/// The setting's name.
pub const NAME: &str = "VICTORY_RAY_TRACING";

/// The opt-in switch gating [`NATIVE`] expansion (`VICTORY_RAY_TRACING_NATIVE=1`,
/// default off).
pub const NATIVE_SWITCH: &str = "VICTORY_RAY_TRACING_NATIVE";

/// The ray-tracing modes [`NAME`] takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Off,
    Console,
    Native,
}

impl Mode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Mode::Off => "off",
            Mode::Console => "on",
            Mode::Native => "native",
        }
    }
}

/// What `on` adds: the builder with its fixes (batch 5 part F arm R3: no
/// quarantine, the title gets its read-backs), hits for the glass and
/// opaque reflections' trace only, and room on the card for the windows the
/// builder writes, so their writes are compared there and not snapshotted on
/// the CPU (part F: 9.7 GB snapshotted a frame, 0.75 fps). 8,192 MB: with
/// 2,048 the windows' card sides stopped at 5,120 MB in all (the 3,072 of
/// `VICTORY_CARD_SIDE` and these), the builder's windows past that got a
/// CPU side and were snapshotted (#396 r6: 12.6 GB a frame, 0.6 fps); with
/// 8,192 they all went to the card (r7: 8.2 GB of card copies, 20.5 of
/// 31.4 GB of the card, 14.4 fps, no CPU snapshots). Part I's 8,192 ran out
/// of the PC's commit at 70 s before transient windows
/// (`VICTORY_CARD_WINDOW_UPLOAD=1`) kept no CPU side; r7 kept 53 GB. Past
/// the windows' own total a card side also needs the card under eight
/// tenths and the PC's commit above a floor (`VICTORY_BVH_COMMIT_FLOOR_MB`).
/// The texture prepare threads commit their first MiB of stack at start
/// (part I's stack overflow on a PC out of commit). 400,000 dynamic
/// descriptor slots, not 262,144: a frame with the builder asks for about
/// 205,000 while the lists not yet submitted hold theirs, and a builder
/// dispatch that found none turned the builder off for the run (#396:
/// r3_rt_base and r5 on frame 331; r6 with 400,000 kept it on 110 s).
/// Each registered copy refreshed once a frame, not at every list's first
/// draw (#396 r5: preparing 40.7 -> 30.4 ms, write-watch 12.7 -> 5.8 ms).
pub const ON: &[(&str, &str)] = &[
    ("VICTORY_BVH_BUILDER", "1"),
    ("VICTORY_BVH_BUILDER_EARLY", "1"),
    ("VICTORY_BVH_CARD_WINDOWS_MB", "8192"),
    ("VICTORY_BVH_HOOK", "1"),
    ("VICTORY_BVH_PREMAP", "1"),
    ("VICTORY_BVH_REFRESH_ONCE", "1"),
    ("VICTORY_DISPATCHX_MASK", "1"),
    ("VICTORY_DISPATCHX_THREADS", "1"),
    ("VICTORY_DYNAMIC_SLOTS", "400000"),
    ("VICTORY_PREPARE_STACK_COMMIT", "1"),
    ("VICTORY_RT_HIT_ONLY", "6d7fe7745ab9c6d8"),
];

/// What `native` adds when `VICTORY_RAY_TRACING_NATIVE=1`: host DXR
/// acceleration structures (hook, native BVH, batching, GPU instances, refit),
/// dispatch matching (`VICTORY_NATIVE_RT_BIND`), inline DXR splices for
/// reflections (`VICTORY_NATIVE_GLASS`) and shadows (`VICTORY_NATIVE_SHADOW`),
/// and letting the reflection trace/resolve run without the console builder
/// (`VICTORY_RT_TRACE`, `VICTORY_RT_RESOLVE`). Non-spliced traces still miss
/// cleanly under `VICTORY_BVH_NO_HIT=1`. `VICTORY_NATIVE_BVH_SAFE` (rtport
/// #476): the mirror's scratch and let-go structures are never reused while
/// a list may still read them (#396 r4 lost the card 3 s into native).
pub const NATIVE: &[(&str, &str)] = &[
    ("VICTORY_BVH_HOOK", "1"),
    ("VICTORY_NATIVE_BVH", "1"),
    ("VICTORY_NATIVE_BVH_BATCH", "1"),
    ("VICTORY_NATIVE_BVH_GPU_INSTANCES", "1"),
    ("VICTORY_NATIVE_BVH_REFIT", "1"),
    ("VICTORY_NATIVE_BVH_SAFE", "1"),
    ("VICTORY_NATIVE_GLASS", "1"),
    ("VICTORY_NATIVE_RT_BIND", "1"),
    ("VICTORY_NATIVE_SHADOW", "1"),
    ("VICTORY_RT_RESOLVE", "1"),
    ("VICTORY_RT_TRACE", "1"),
];

/// Parses `value` into a [`Mode`] (`"on"` -> Console, `"native"` -> Native,
/// anything else -> Off).
pub fn mode(value: Option<&str>) -> Mode {
    match value.map(str::trim) {
        Some(v) if v.eq_ignore_ascii_case("on") => Mode::Console,
        Some(v) if v.eq_ignore_ascii_case("native") => Mode::Native,
        _ => Mode::Off,
    }
}

/// Whether `value` turns console ray tracing on (`"on"`).
pub fn is_on(value: Option<&str>) -> bool {
    mode(value) == Mode::Console
}

/// Whether `value` selects native DXR ray tracing (`"native"`).
pub fn is_native(value: Option<&str>) -> bool {
    mode(value) == Mode::Native
}

/// Whether `VICTORY_RAY_TRACING_NATIVE=1` is enabled according to `get`.
pub fn native_enabled(get: impl Fn(&str) -> Option<String>) -> bool {
    get(NATIVE_SWITCH).is_some_and(|v| v.trim() == "1")
}

/// Whether this run has `VICTORY_RAY_TRACING_NATIVE=1`.
pub fn native_on() -> bool {
    native_enabled(|n| std::env::var(n).ok())
}

/// The mode this run started with.
pub fn active_mode() -> Mode {
    mode(std::env::var(NAME).ok().as_deref())
}

/// The switches to add for `value`: [`ON`]'s that `set` says are not set
/// yet; none unless `value` is `on` (use [`expansion_with_native`] to also
/// expand `native` when gated on).
pub fn expansion(
    value: Option<&str>,
    set: impl Fn(&str) -> bool,
) -> Vec<(&'static str, &'static str)> {
    expansion_with_native(value, false, set)
}

/// The switches to add for `value`, expanding [`NATIVE`] for `native` only
/// when `native_allowed` (`VICTORY_RAY_TRACING_NATIVE=1`) is true.
pub fn expansion_with_native(
    value: Option<&str>,
    native_allowed: bool,
    set: impl Fn(&str) -> bool,
) -> Vec<(&'static str, &'static str)> {
    let table = match mode(value) {
        Mode::Console => ON,
        Mode::Native if native_allowed => NATIVE,
        Mode::Off | Mode::Native => return Vec::new(),
    };
    table
        .iter()
        .copied()
        .filter(|(name, _)| !set(name))
        .collect()
}

/// Whether this run started with console ray tracing (`on`).
pub fn on() -> bool {
    is_on(std::env::var(NAME).ok().as_deref())
}

/// The log line for what [`expansion`] added; none when it added nothing
/// and ray tracing is off.
pub fn line(value: Option<&str>, added: &[(&str, &str)]) -> Option<String> {
    line_with_native(value, false, added)
}

/// The log line for what [`expansion_with_native`] added.
pub fn line_with_native(
    value: Option<&str>,
    native_allowed: bool,
    added: &[(&str, &str)],
) -> Option<String> {
    let (label, table) = match mode(value) {
        Mode::Off => return None,
        Mode::Console => ("on", ON),
        Mode::Native if !native_allowed => {
            return Some(format!(
                "settings: ray tracing native ignored (set {NATIVE_SWITCH}=1 to enable)"
            ));
        }
        Mode::Native => ("native", NATIVE),
    };
    let added: Vec<String> = added.iter().map(|(n, v)| format!("{n}={v}")).collect();
    let kept: Vec<&str> = table
        .iter()
        .map(|(n, _)| *n)
        .filter(|n| !added.iter().any(|a| a.split('=').next() == Some(n)))
        .collect();
    Some(format!(
        "settings: ray tracing {label}: added {} ({}), {} kept as set ({})",
        added.len(),
        added.join(" "),
        kept.len(),
        kept.join(" ")
    ))
}

#[cfg(test)]
mod tests {
    use super::super::{Apply, Kind, info, valid};
    use super::*;

    #[test]
    fn on_adds_the_whole_set_and_off_adds_nothing() {
        assert_eq!(expansion(Some("on"), |_| false), ON);
        assert_eq!(expansion(Some(" ON "), |_| false), ON);
        for value in [None, Some(""), Some("off"), Some("1"), Some("yes")] {
            assert!(expansion(value, |_| false).is_empty(), "{value:?}");
            assert_eq!(line(value, &[]), None);
        }
    }

    #[test]
    fn native_expands_only_when_gated_on_and_keeps_overrides() {
        assert!(expansion(Some("native"), |_| false).is_empty());
        assert!(expansion_with_native(Some("native"), false, |_| false).is_empty());
        assert!(
            line_with_native(Some("native"), false, &[])
                .unwrap()
                .contains(NATIVE_SWITCH)
        );
        assert_eq!(
            expansion_with_native(Some("native"), true, |_| false),
            NATIVE
        );
        assert_eq!(
            expansion_with_native(Some(" NATIVE "), true, |_| false),
            NATIVE
        );
        let added = expansion_with_native(Some("native"), true, |n| {
            n == "VICTORY_NATIVE_SHADOW" || n == "VICTORY_NATIVE_BVH_REFIT"
        });
        assert_eq!(added.len(), NATIVE.len() - 2);
        assert!(
            added
                .iter()
                .all(|(n, _)| *n != "VICTORY_NATIVE_SHADOW" && *n != "VICTORY_NATIVE_BVH_REFIT")
        );
        let text = line_with_native(Some("native"), true, &added).unwrap();
        assert!(
            text.starts_with("settings: ray tracing native: added 9 ("),
            "{text}"
        );
        assert!(
            text.ends_with("2 kept as set (VICTORY_NATIVE_BVH_REFIT VICTORY_NATIVE_SHADOW)"),
            "{text}"
        );
    }

    #[test]
    fn a_switch_already_set_keeps_its_value() {
        let added = expansion(Some("on"), |n| {
            n == "VICTORY_BVH_PREMAP" || n == "VICTORY_RT_HIT_ONLY"
        });
        assert_eq!(added.len(), ON.len() - 2);
        assert!(
            added
                .iter()
                .all(|(n, _)| *n != "VICTORY_BVH_PREMAP" && *n != "VICTORY_RT_HIT_ONLY")
        );
        let line = line(Some("on"), &added).unwrap();
        assert!(line.contains("added 9 (VICTORY_BVH_BUILDER=1 "), "{line}");
        assert!(
            line.ends_with("2 kept as set (VICTORY_BVH_PREMAP VICTORY_RT_HIT_ONLY)"),
            "{line}"
        );
    }

    #[test]
    fn the_set_is_registered_valid_and_its_own_shader_cache_variant() {
        for (name, value) in ON {
            let i = info(name).unwrap_or_else(|| panic!("{name} is not registered"));
            assert!(valid(i.kind, value), "{name}={value}");
        }
        let keyed: Vec<&str> = ON
            .iter()
            .map(|(n, _)| *n)
            .filter(|n| info(n).unwrap().apply == Apply::Retranslate)
            .collect();
        assert_eq!(
            keyed,
            [
                "VICTORY_BVH_BUILDER",
                "VICTORY_DISPATCHX_MASK",
                "VICTORY_RT_HIT_ONLY"
            ]
        );
        assert!(
            ON.iter()
                .all(|(n, _)| *n != "VICTORY_BVH_NO_HIT" && *n != "VICTORY_BVH_QUARANTINE")
        );

        assert!(NATIVE.windows(2).all(|w| w[0].0 < w[1].0), "NATIVE sorted");
        for (name, value) in NATIVE {
            let i = info(name).unwrap_or_else(|| panic!("{name} is not registered"));
            assert!(valid(i.kind, value), "{name}={value}");
        }
        let native_keyed: Vec<&str> = NATIVE
            .iter()
            .map(|(n, _)| *n)
            .filter(|n| info(n).unwrap().apply == Apply::Retranslate)
            .collect();
        assert_eq!(
            native_keyed,
            [
                "VICTORY_NATIVE_BVH",
                "VICTORY_NATIVE_GLASS",
                "VICTORY_NATIVE_SHADOW"
            ]
        );
        assert!(NATIVE.iter().all(|(n, _)| *n != "VICTORY_BVH_BUILDER"
            && *n != "VICTORY_RT_MISS_SKY"
            && *n != "VICTORY_RT_GLASS_SKY"));
    }

    #[test]
    fn the_menu_shows_it_under_display_with_a_restart() {
        let i = info(NAME).unwrap();
        assert_eq!(
            (i.group, i.label, i.default),
            ("Display", "Ray tracing", "off")
        );
        assert_eq!(i.kind, Kind::Choice(&["off", "on", "native"]));
        assert_eq!(i.apply, Apply::Restart);
        assert!(!i.expert);
        let gate = info(NATIVE_SWITCH).unwrap();
        assert_eq!(
            (gate.group, gate.default, gate.apply, gate.expert),
            ("Display", "0", Apply::Restart, false)
        );
        assert_eq!(gate.kind, Kind::Bool);
    }
}
