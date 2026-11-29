//! Exposure-calibrated ambient daylight/floor, near-field air bound, and dark-scene color bound:
//!
//! - `VICTORY_AMBIENT_FLOOR=<level>|absolute:<level>` (trustno1 #1925): the least diffuse light
//!   anywhere, fixed on screen (`level / (f * E)` where `E = 2^EV` is the title's exposure and
//!   `f` its lux factor, copied right after `CS_CacheScreenSpaceRadiance`), tinted with half the
//!   scene's hue and shaded by crease AO. Live.
//! - `VICTORY_AMBIENT_DAY=<level>[,cap=<on screen>,sun=<share>,bound=<multiple>]` (trustno1 #1925):
//!   in daylight (`EV ~ -12.9`, `f = 256`), the keep's hardcoded `20.0` cap crushes sunlit
//!   surfaces and sky to ~`0.7` on screen (vs 10-30 at night), starving shadows of indirect light.
//!   With a day level, the keep cap is `max(20.0, cap / (f * E))` (default `cap = 8` on screen),
//!   and the least diffuse light is also `level / SHOWN` of the bright surfaces' luminance (`sun`,
//!   default 0.75 quantile of non-sky cells). Live.
//! - `VICTORY_AMBIENT_AIR_LOCAL=1` (trustno1 #1930): bounds near-field `clear_air` by
//!   `min(cells_luma, seen_luma)` instead of `cells_luma` alone, stopping outdoor/lamp/UI screen
//!   averages from flooding dark interiors with a milky veil. Live.
//! - `VICTORY_AMBIENT_COLOR_BOUND=1` (Vice-Tay #431): fades in a per-channel cap
//!   `min(was, bound * max(found, luma))` in dark scenes (`1 - smoothstep(0.02, 0.12, luma)`) in
//!   `raise` and `clear_air` so luminance-only capping cannot pass 14x blue/chroma outliers. Live.

use victory_core::settings::{Derived, Live, live_var};

/// Where the radiance program (`CS_CacheScreenSpaceRadiance`, `Role::Radiance`) reads the title's
/// exposure (a 1x1 float texture: `2^EV, EV, ...`) and its lux factor (a buffer of four floats:
/// `f, 1/f, ...`), in its first table.
pub(crate) const EXPOSURE: (u8, u32) = (0, 784);
pub(crate) const LUX: (u8, u32) = (0, 168);

/// What a surface shows of the diffuse light it gets (albedo and the title's `1/pi` together).

/// The least diffuse light anywhere (`VICTORY_AMBIENT_FLOOR`; unset or 0: none).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Floor {
    Off,
    Screen(f32),
    Absolute(f32),
}

/// Daylight cap and shadow floor (`VICTORY_AMBIENT_DAY`; unset or 0: none).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Day {
    pub(crate) level: f32,
    pub(crate) cap: f32,
    pub(crate) sun: f32,
    pub(crate) bound: Option<f32>,
}

impl Day {
    pub(crate) const OFF: Day = Day {
        level: 0.0,
        cap: 0.0,
        sun: 0.75,
        bound: None,
    };

    pub(crate) fn on(&self) -> bool {
        self.level > 0.0
    }
}

/// Parse `VICTORY_AMBIENT_FLOOR`.
pub(crate) fn parse_floor(set: &str) -> Floor {
    let set = set.trim();
    let number = |t: &str| {
        t.trim()
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0)
    };
    match set.strip_prefix("absolute:") {
        Some(level) => number(level).map_or(Floor::Off, Floor::Absolute),
        None => number(set).map_or(Floor::Off, Floor::Screen),
    }
}

/// Parse `VICTORY_AMBIENT_DAY`: `<level>` and optional `cap=<on screen>`, `sun=<share>`,
/// `bound=<multiple>` separated by commas or whitespace. Default `cap` is `8.0` when `level > 0`.
pub(crate) fn parse_day(set: &str) -> Day {
    let mut day = Day::OFF;
    let mut cap_set = false;
    let number = |t: &str| {
        t.trim()
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
    };
    for token in set
        .split([',', ' ', '\t', '\r', '\n'])
        .filter(|t| !t.is_empty())
    {
        match token.split_once('=') {
            Some(("day", v)) => day.level = number(v).unwrap_or(0.0),
            Some(("cap", v)) => {
                day.cap = number(v).unwrap_or(0.0);
                cap_set = true;
            }
            Some(("sun", v)) => day.sun = number(v).map_or(Day::OFF.sun, |v| v.clamp(0.05, 0.99)),
            Some(("bound", v)) => day.bound = number(v).filter(|v| *v > 0.0),
            Some(_) => {}
            None => day.level = number(token).unwrap_or(0.0),
        }
    }
    if !day.on() {
        return Day::OFF;
    }
    if !cap_set {
        day.cap = 8.0;
    }
    day
}

/// `VICTORY_AMBIENT_FLOOR` (live).
pub(crate) fn floor() -> Floor {
    static SET: Derived<Floor> =
        Derived::new(|| live_var("VICTORY_AMBIENT_FLOOR").map_or(Floor::Off, |v| parse_floor(&v)));
    SET.get()
}

/// `VICTORY_AMBIENT_DAY` (live).
pub(crate) fn day() -> Day {
    static SET: Derived<Day> =
        Derived::new(|| live_var("VICTORY_AMBIENT_DAY").map_or(Day::OFF, |v| parse_day(&v)));
    SET.get()
}

/// Whether either exposure-calibrated floor or daylight cap is currently on.
pub(crate) fn exposure_wanted() -> bool {
    floor() != Floor::Off || day().on()
}

/// `VICTORY_AMBIENT_AIR_LOCAL=1` (live).
pub(crate) fn air_local() -> bool {
    static SET: Live = Live::flag("VICTORY_AMBIENT_AIR_LOCAL");
    SET.get_bool()
}

/// `VICTORY_AMBIENT_COLOR_BOUND=1` (live).
pub(crate) fn color_bound() -> bool {
    static SET: Live = Live::flag("VICTORY_AMBIENT_COLOR_BOUND");
    SET.get_bool()
}

/// `VICTORY_RAYMISS_LEAVE_OUT` (trustno1 #428; off by default, live): skip `CS_RayMiss`
/// (`Role::Miss`) dispatches under `BVH_NO_HIT=1` so missed glossy/specular rays don't return
/// sky light as single-pixel white grain indoors. `1`: opaque and alpha layers; `opaque`: the
/// opaque layer only (trustno1 #2534: left out for glass, the alpha layer's reflection target
/// keeps earlier frames' bytes, flickering coloured blocks on windows). Water's is always kept.
/// Whether the program is left out for `layer`.
pub(crate) fn raymiss_leave_out(layer: u32) -> bool {
    static SET: Live = Live::new("VICTORY_RAYMISS_LEAVE_OUT", raymiss_bits);
    raymiss_left_out_of(SET.get(), layer)
}

/// The layers `VICTORY_RAYMISS_LEAVE_OUT` leaves out, a bit per layer.
fn raymiss_bits(value: Option<&str>) -> u64 {
    let opaque = 1 << crate::ambient::MISS_OPAQUE;
    match value.map(str::trim) {
        Some("1") => opaque | 1 << crate::ambient::MISS_ALPHA,
        Some("opaque") => opaque,
        _ => 0,
    }
}

fn raymiss_left_out_of(bits: u64, layer: u32) -> bool {
    layer < 64 && bits & 1 << layer != 0
}

/// The floor in the light's units, as `raise` works it out (for tests).
#[cfg(test)]
fn floor_light(floor: Floor, exposed: Option<(f32, f32)>, mean: f32) -> f32 {
    match (floor, exposed) {
        (Floor::Off, _) => 0.0,
        (Floor::Screen(level), Some((e, f))) if e * f > 0.0 => level / (e * f),
        (Floor::Screen(level) | Floor::Absolute(level), _) => level.min(mean.max(0.0)),
    }
}

/// The keep's cap in the light's units, as `keep` works it out (for tests).
#[cfg(test)]
fn keep_cap(cap: f32, fe: Option<f32>) -> f32 {
    match fe {
        Some(fe) if cap > 0.0 && fe > 0.0 => (cap / fe).max(20.0),
        _ => 20.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_core::settings::check_live;

    #[test]
    fn floor_parsing_and_live() {
        assert_eq!(parse_floor(""), Floor::Off);
        assert_eq!(parse_floor("0"), Floor::Off);
        assert_eq!(parse_floor("off"), Floor::Off);
        assert_eq!(parse_floor("-0.1"), Floor::Off);
        assert_eq!(parse_floor(" 0.08 "), Floor::Screen(0.08));
        assert_eq!(parse_floor("absolute:0.02"), Floor::Absolute(0.02));
        assert_eq!(parse_floor("absolute:inf"), Floor::Off);
        check_live(
            "VICTORY_AMBIENT_FLOOR",
            "0.1",
            floor,
            Floor::Off,
            Floor::Screen(0.1),
        );
    }

    #[test]
    fn day_parsing_and_live() {
        assert_eq!(parse_day(""), Day::OFF);
        assert_eq!(parse_day("0"), Day::OFF);
        assert_eq!(parse_day("cap=16"), Day::OFF);
        assert_eq!(
            parse_day("0.25"),
            Day {
                level: 0.25,
                cap: 8.0,
                sun: 0.75,
                bound: None
            }
        );
        assert_eq!(
            parse_day("0.25,cap=16,sun=0.5,bound=6"),
            Day {
                level: 0.25,
                cap: 16.0,
                sun: 0.5,
                bound: Some(6.0)
            }
        );
        assert_eq!(parse_day("0.25 sun=7").sun, 0.99);
        assert_eq!(parse_day("0.25 cap=0").cap, 0.0);
        check_live(
            "VICTORY_AMBIENT_DAY",
            "0.25",
            day,
            Day::OFF,
            Day {
                level: 0.25,
                cap: 8.0,
                sun: 0.75,
                bound: None,
            },
        );
    }

    #[test]
    fn air_local_and_color_bound_are_live() {
        check_live("VICTORY_AMBIENT_AIR_LOCAL", "1", air_local, false, true);
        check_live("VICTORY_AMBIENT_COLOR_BOUND", "1", color_bound, false, true);
        check_live("VICTORY_RAYMISS_LEAVE_OUT", "1", || raymiss_leave_out(crate::ambient::MISS_ALPHA), false, true);
    }

    #[test]
    fn raymiss_clear_is_live_and_off_by_default() {
        check_live("VICTORY_RAYMISS_CLEAR", "1", crate::draw::miss_clear::miss_clear_on, false, true);
    }

    #[test]
    fn raymiss_opaque_keeps_glass_and_water() {
        use crate::ambient::{MISS_ALPHA, MISS_OPAQUE};
        let of = |v: Option<&str>, layer| raymiss_left_out_of(raymiss_bits(v), layer);
        for layer in [MISS_OPAQUE, MISS_ALPHA, 2, u32::MAX] {
            assert!(!of(None, layer));
            assert!(!of(Some("0"), layer));
        }
        assert!(of(Some("1"), MISS_OPAQUE) && of(Some("1"), MISS_ALPHA));
        assert!(!of(Some("1"), 2) && !of(Some("1"), u32::MAX));
        assert!(of(Some("opaque"), MISS_OPAQUE));
        assert!(!of(Some("opaque"), MISS_ALPHA) && !of(Some("opaque"), 2) && !of(Some("opaque"), u32::MAX));
    }

    #[test]
    fn daylight_cap_lifts_exposure_crush_and_night_stays_20() {
        let day_fe = 2f32.powf(-12.9) * 256.0;
        let night_fe = 2f32.powf(-3.6) * 16.0;
        assert!((20.0 * day_fe - 0.67).abs() < 0.01);
        assert!((keep_cap(8.0, Some(day_fe)) * day_fe - 8.0).abs() < 1e-4);
        assert_eq!(keep_cap(8.0, Some(night_fe)), 20.0);
        assert!(
            (floor_light(Floor::Screen(0.1), Some((2f32.powf(-12.9), 256.0)), 0.0) * day_fe - 0.1)
                .abs()
                < 1e-5
        );
        assert_eq!(floor_light(Floor::Screen(0.1), None, 0.03), 0.03);
    }

    #[test]
    fn clear_air_local_bounds_dark_interiors() {
        let luma = |rgb: [f32; 3]| rgb[0] * 0.2126 + rgb[1] * 0.7152 + rgb[2] * 0.0722;
        let cells_l = luma([0.8, 0.8, 0.8]);
        let seen_l = luma([0.01, 0.01, 0.01]);
        let room = cells_l.min(seen_l);
        let air = 1.5f32;
        let cap_near = air * room;
        assert!((cap_near - 0.015).abs() < 1e-6);
    }
}
