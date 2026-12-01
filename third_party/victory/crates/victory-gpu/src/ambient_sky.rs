//! Three more switches of the stand-in for the indirect light
//! (`crate::ambient`), each off by default; the passes are in its source.
//!
//! - `VICTORY_AMBIENT_SKY_BOUND=<multiple>` (wasonidas,
//!   trustno1-coder/VIctory-NVIDIA#63, at 1 by tippythetaidum #393): right
//!   after a dispatch of `CS_RayMiss` of the alpha layer (glass, the eyes' wet
//!   layer, decals) the rays' image keeps the title's sky light, and whatever
//!   `CS_DeferredFallbacksAlpha_SkyProbe` left there, up to that multiple of
//!   the geometric mean of the picture's light (`crate::ambient::sky_bound`).
//!   With `VICTORY_AMBIENT_SKY_BOUND_OPAQUE=1` the opaque layer's too, where
//!   the estimate along the reflected direction (`VICTORY_AMBIENT_SPECULAR`)
//!   did not run. Needs `VICTORY_AMBIENT` (the picture's light is kept by its
//!   pass); works with or without `VICTORY_AMBIENT_SPECULAR`, and with it the
//!   alpha layer is bounded instead of estimated (#393). Live.
//! - `VICTORY_AMBIENT_SKY_BOUND_WATER=<multiple>` (ours, #425): the same bound on the water
//!   layer's `CS_RayMiss` (its first root constant 2), which the bound above never takes. With
//!   every ray a miss (`VICTORY_BVH_NO_HIT=1`) and `VICTORY_WATER_VBUFFER_MISS=1`, each water
//!   texel the screen-space pre-pass did not hit gets the sky along the reflected direction:
//!   facing the sun across a canal that is the bright sky near the sun, where the console's
//!   trace finds the far bank. Water then shows a dark band (the screen-space hits on the far
//!   wall), a ragged edge where they end, and flat blown-out white nearer. Bounded at a multiple
//!   of the picture's light, that sky is no brighter than the scene around it. Needs
//!   `VICTORY_AMBIENT` (the picture's light is kept by its pass), as the bound above. Live.
//! - `VICTORY_AMBIENT_ONCE=1` (readmet3xt-lab 8cf0a75): the estimate is one
//!   bounce of the title's own light. Without it the stand-in's raised light
//!   comes back to it through the next frame's keep and settles at
//!   `level e / (1 - level a)` instead of one bounce (1.3x at walls that send
//!   out 0.6, 1.75x at 0.9). Live.
//! - `VICTORY_AMBIENT_ONCE_DIRECT=1` (ours, shadowlight #387; with or
//!   without `VICTORY_AMBIENT_ONCE`): `ONCE`'s keep scales a whole kept texel
//!   by the share of the *indirect* light that is the title's, but the texel
//!   holds the sun's and the lamps' light too. Where the title leaves no
//!   indirect light (every place its rays found nothing: indoors, shade) the
//!   share is 0, so the sunlit floor counts for nothing and the estimate
//!   falls to black; where it leaves a little, a bright estimate makes the
//!   share small, the next estimate dark, the share 1 and the next one
//!   bright again: lit and dark frames in turn (flicker1 F0 at Kyle's house:
//!   dark on every odd frame 589-625). This form takes off only what the
//!   stand-in added there, as a surface of albedo 0.5 sends it back,
//!   bounded by the share form below and the whole texel above. Live.
//! - `VICTORY_AMBIENT_CHROMA_SCRUB=1` (Vladimir-Human,
//!   trustno1-coder/VIctory-NVIDIA#48): the raise drops acid-green and
//!   electric-cyan leftovers of the probes, as it drops the magenta ones. Read
//!   at start (a define of the passes, as `VICTORY_AMBIENT_VIOLET`).

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use victory_core::settings::Live;

fn parse_multiple(v: Option<&str>) -> u64 {
    let multiple = v
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|k| k.is_finite() && *k > 0.0)
        .unwrap_or(0.0);
    u64::from(multiple.to_bits())
}

/// `VICTORY_AMBIENT_SKY_BOUND=<multiple>`; `None`: off (unset, 0 or not a
/// number).
pub(crate) fn sky_bound() -> Option<f32> {
    static SET: Live = Live::new("VICTORY_AMBIENT_SKY_BOUND", parse_multiple);
    let multiple = f32::from_bits(SET.get() as u32);
    (multiple > 0.0).then_some(multiple)
}

/// `VICTORY_AMBIENT_SKY_BOUND_OPAQUE=1`.
pub(crate) fn sky_bound_opaque() -> bool {
    static SET: Live = Live::flag("VICTORY_AMBIENT_SKY_BOUND_OPAQUE");
    SET.get_bool()
}

/// `VICTORY_AMBIENT_SKY_BOUND_WATER=<multiple>`; `None`: off.
pub(crate) fn sky_bound_water() -> Option<f32> {
    static SET: Live = Live::new("VICTORY_AMBIENT_SKY_BOUND_WATER", parse_multiple);
    let multiple = f32::from_bits(SET.get() as u32);
    (multiple > 0.0).then_some(multiple)
}

/// Whether any layer's miss rays may be bounded.
pub(crate) fn any_bound() -> bool {
    sky_bound().is_some() || sky_bound_water().is_some()
}

/// The multiple the miss program's rays of `layer` are bounded by.
pub(crate) fn bound_for(layer: u32) -> Option<f32> {
    bound_of(layer, sky_bound(), sky_bound_opaque(), sky_bound_water())
}

fn bound_of(layer: u32, multiple: Option<f32>, opaque: bool, water: Option<f32>) -> Option<f32> {
    match layer {
        crate::ambient::MISS_ALPHA => multiple,
        crate::ambient::MISS_OPAQUE if opaque => multiple,
        crate::ambient::MISS_WATER => water,
        _ => None,
    }
}

/// `VICTORY_AMBIENT_ONCE=1`.
fn once() -> bool {
    static SET: Live = Live::flag("VICTORY_AMBIENT_ONCE");
    SET.get_bool()
}

/// `VICTORY_AMBIENT_ONCE_DIRECT=1`.
fn once_direct() -> bool {
    static SET: Live = Live::flag("VICTORY_AMBIENT_ONCE_DIRECT");
    SET.get_bool()
}

/// `VICTORY_AMBIENT_ONCE_SUB=1`: subtractive one-bounce instead of the
/// multiplicative `was / now` share (which oscillates period-2 indoors).
pub(crate) fn once_sub() -> bool {
    static SET: Live = Live::flag("VICTORY_AMBIENT_ONCE_SUB");
    SET.get_bool()
}

/// Which keep counts the title's own light.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Once {
    /// All of the kept light (the stand-in's own fed back).
    Off,
    /// `VICTORY_AMBIENT_ONCE`: by the share of the indirect light that is the title's.
    Share,
    /// `VICTORY_AMBIENT_ONCE_DIRECT`: less what the stand-in added (luminance ratio).
    Direct,
    /// `VICTORY_AMBIENT_ONCE_SUB`: less what the stand-in added (RGB subtraction).
    Sub,
}

pub(crate) fn once_form() -> Once {
    once_of(once(), once_direct(), once_sub())
}

fn once_of(once: bool, direct: bool, sub: bool) -> Once {
    match (once, direct, sub) {
        (_, true, _) => Once::Direct,
        (true, false, true) => Once::Sub,
        (true, false, false) => Once::Share,
        (false, false, _) => Once::Off,
    }
}

/// `VICTORY_AMBIENT_CHROMA_SCRUB=1`.
pub(crate) fn chroma() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_AMBIENT_CHROMA_SCRUB").is_ok_and(|v| v.trim() == "1"))
}

/// Dispatches of the miss program bounded, by layer (opaque, alpha, water), and
/// those the bound was asked for that recorded nothing.
static BOUNDED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static MISSED: AtomicU64 = AtomicU64::new(0);

/// Counts what came of a dispatch the bound was asked for; every ten
/// seconds an info line says it.
pub(crate) fn note(ran: bool, layer: u32) {
    match (ran, layer) {
        (true, crate::ambient::MISS_OPAQUE) => BOUNDED[0].fetch_add(1, Relaxed),
        (true, crate::ambient::MISS_WATER) => BOUNDED[2].fetch_add(1, Relaxed),
        (true, _) => BOUNDED[1].fetch_add(1, Relaxed),
        (false, _) => MISSED.fetch_add(1, Relaxed),
    };
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    let Some(since) = *last else {
        *last = Some(now);
        return;
    };
    let seconds = now.duration_since(since).as_secs_f32();
    if seconds < 10.0 {
        return;
    }
    *last = Some(now);
    tracing::info!(
        "reflections: the title's sky bounded by the picture's light (VICTORY_AMBIENT_SKY_BOUND={:?}, _OPAQUE={}, _WATER={:?}) \
         in the last {seconds:.0} s: {} dispatches of CS_RayMiss of the alpha layer, {} of the opaque layer, {} of the water layer, \
         {} not bounded (no frame's light kept yet, or the rays' image not found)",
        sky_bound(),
        u8::from(sky_bound_opaque()),
        sky_bound_water(),
        BOUNDED[1].swap(0, Relaxed),
        BOUNDED[0].swap(0, Relaxed),
        BOUNDED[2].swap(0, Relaxed),
        MISSED.swap(0, Relaxed),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switches_are_live() {
        use victory_core::settings::check_live;
        check_live("VICTORY_AMBIENT_SKY_BOUND", "1", sky_bound, None, Some(1.0));
        check_live(
            "VICTORY_AMBIENT_SKY_BOUND",
            "2.5",
            sky_bound,
            None,
            Some(2.5),
        );
        check_live(
            "VICTORY_AMBIENT_SKY_BOUND_OPAQUE",
            "1",
            sky_bound_opaque,
            false,
            true,
        );
        check_live("VICTORY_AMBIENT_SKY_BOUND_WATER", "0.5", sky_bound_water, None, Some(0.5));
        check_live("VICTORY_AMBIENT_ONCE", "1", once, false, true);
        check_live("VICTORY_AMBIENT_ONCE_DIRECT", "1", once_direct, false, true);
        check_live("VICTORY_AMBIENT_ONCE_SUB", "1", once_sub, false, true);
    }

    #[test]
    fn the_direct_form_wins() {
        assert_eq!(once_of(false, false, false), Once::Off);
        assert_eq!(once_of(true, false, false), Once::Share);
        assert_eq!(once_of(true, false, true), Once::Sub);
        assert_eq!(once_of(false, true, false), Once::Direct);
        assert_eq!(once_of(true, true, true), Once::Direct);
    }

    #[test]
    fn multiples_parse() {
        let read = |v| f32::from_bits(parse_multiple(v) as u32);
        assert_eq!(read(None), 0.0);
        assert_eq!(read(Some("")), 0.0);
        assert_eq!(read(Some("0")), 0.0);
        assert_eq!(read(Some("-1")), 0.0);
        assert_eq!(read(Some("nan")), 0.0);
        assert_eq!(read(Some("off")), 0.0);
        assert_eq!(read(Some(" 1.5 ")), 1.5);
    }

    /// Off (no multiple), no layer is bounded; on, the alpha layer always,
    /// the opaque one only with `_OPAQUE`, water only with `_WATER` (its own multiple), the
    /// others never.
    #[test]
    fn layers_bounded() {
        use crate::ambient::{MISS_ALPHA, MISS_OPAQUE, MISS_WATER};
        for layer in [MISS_OPAQUE, MISS_ALPHA, MISS_WATER, u32::MAX] {
            assert_eq!(bound_of(layer, None, true, None), None);
            assert_eq!(bound_of(layer, None, false, None), None);
        }
        assert_eq!(bound_of(MISS_ALPHA, Some(1.0), false, None), Some(1.0));
        assert_eq!(bound_of(MISS_OPAQUE, Some(1.0), false, None), None);
        assert_eq!(bound_of(MISS_OPAQUE, Some(2.0), true, None), Some(2.0));
        assert_eq!(bound_of(MISS_WATER, Some(1.0), true, None), None);
        assert_eq!(bound_of(MISS_WATER, None, false, Some(0.5)), Some(0.5));
        assert_eq!(bound_of(MISS_WATER, Some(1.0), true, Some(2.0)), Some(2.0));
        assert_eq!(bound_of(MISS_ALPHA, None, false, Some(2.0)), None);
        assert_eq!(bound_of(u32::MAX, Some(1.0), true, Some(1.0)), None);
    }

    /// (readmet3xt-lab 8cf0a75) The keep and raise as they act on the light,
    /// frame after frame, for surfaces that send out `a` of the light they get
    /// and the title's own light `title` on each: the light it settles at on
    /// each surface. With `once` the keep counts each place's light by the
    /// share of it that is the title's own, as the passes' `ONCE` parts do.
    fn settle(level: f32, a: f32, title: &[f32], once: bool) -> Vec<f32> {
        let mut light = title.to_vec();
        let mut share = vec![1.0f32; title.len()];
        for _ in 0..500 {
            let sent: f32 = light
                .iter()
                .zip(&share)
                .map(|(l, s)| a * l * if once { *s } else { 1.0 })
                .sum::<f32>()
                / title.len() as f32;
            for (i, t) in title.iter().enumerate() {
                light[i] = t.max(level * sent);
                share[i] = t / light[i].max(1e-6);
            }
        }
        light
    }

    /// The keep and the raise as the passes do them, frame after frame, for
    /// places with the sun's or the lamps' light `direct` on them, the
    /// indirect light the title's resolve leaves `title`, albedo 0.5, the
    /// launcher's level 0.8 and cap 1.2: the estimate of each frame. At
    /// `kick` the estimate is doubled, as a turn of the camera changes it.
    fn frames(form: Once, direct: &[f32], title: &[f32], kick: usize, count: usize) -> Vec<f32> {
        let (level, most, albedo) = (0.8f32, 1.2f32, 0.5f32);
        let n = direct.len();
        let mut now = vec![0.0f32; n];
        let mut share: Vec<Option<(f32, f32)>> = vec![None; n];
        let mut out = Vec::new();
        for frame in 0..count {
            let kept: f32 = (0..n)
                .map(|i| {
                    let c = direct[i] + albedo * now[i];
                    let k = match (form, share[i]) {
                        (_, None) | (Once::Off | Once::Sub, _) => 1.0,
                        (Once::Share, Some((x, _))) => x.clamp(0.0, 1.0),
                        (Once::Direct, Some((x, added))) => {
                            (1.0 - 0.5 * added / c.max(1e-6)).clamp(x.clamp(0.0, 1.0), 1.0)
                        }
                    };
                    c * k
                })
                .sum::<f32>()
                / n as f32;
            let mut found = level * kept;
            if frame == kick {
                found *= 2.0;
            }
            out.push(found);
            for i in 0..n {
                let was = title[i].min(most * found);
                now[i] = was.max(found);
                share[i] = Some((was / now[i].max(1e-6), (now[i] - was).max(0.0)));
            }
        }
        out
    }

    /// How far the estimate goes up and down from frame to frame over the
    /// eight frames from the second after a turn at frame 100, as a share of
    /// its mean.
    fn swing(light: &[f32]) -> f32 {
        let tail = &light[102..110];
        let mean = tail.iter().sum::<f32>() / tail.len() as f32;
        tail.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max) / mean.max(1e-9)
    }

    /// (shadowlight #387) A sunlit floor in a room where the title leaves no
    /// indirect light: the share form counts nothing and the room goes
    /// black; the direct form keeps one bounce of the sun.
    #[test]
    fn the_share_form_goes_black_where_the_title_leaves_nothing() {
        let direct = [1.0, 0.0, 0.0, 0.0];
        let title = [0.0; 4];
        let share = *frames(Once::Share, &direct, &title, usize::MAX, 200).last().unwrap();
        let fixed = *frames(Once::Direct, &direct, &title, usize::MAX, 200).last().unwrap();
        let fed = *frames(Once::Off, &direct, &title, usize::MAX, 200).last().unwrap();
        assert!(share < 1e-6, "share form {share}");
        assert!(fixed > 0.1 && fixed <= fed, "direct form {fixed}, fed back {fed}");
    }

    /// (shadowlight #387, flicker1 F0: dark on every odd frame) With a little
    /// indirect light from the title, the share form's next estimate falls
    /// as this one rises: after a turn of the camera it swings between lit
    /// and dark frames (0.22, 0.07, 0.17, 0.08...), so a camera that keeps
    /// moving keeps it swinging; the direct form settles the next frame.
    #[test]
    fn the_share_form_swings_after_a_turn() {
        let direct = [1.0, 0.0, 0.0, 0.0];
        let title = [0.05; 4];
        let share = frames(Once::Share, &direct, &title, 100, 130);
        let fixed = frames(Once::Direct, &direct, &title, 100, 130);
        assert!(swing(&share) > 0.3, "share form swing {}", swing(&share));
        assert!(swing(&fixed) < 0.01, "direct form swing {}", swing(&fixed));
    }

    /// Without it the stand-in's own light comes back to it: a lit wall and a
    /// dark one settle at `level a t / 2 / (1 - level a / 2)` on the dark one,
    /// a third more than one bounce at walls that send out 0.6, three quarters
    /// more at 0.9. With it, one bounce of the title's light.
    #[test]
    fn once_is_one_bounce_of_the_titles_light() {
        for a in [0.6f32, 0.9] {
            let one_bounce = 0.8 * a / 2.0;
            let fed = settle(0.8, a, &[1.0, 0.0], false)[1];
            let once = settle(0.8, a, &[1.0, 0.0], true)[1];
            assert!(
                (fed - one_bounce / (1.0 - 0.8 * a / 2.0)).abs() < 1e-4,
                "a={a}: fed back {fed}"
            );
            assert!((once - one_bounce).abs() < 1e-4, "a={a}: once {once}");
            assert!(fed > 1.3 * once);
        }
        assert_eq!(settle(0.8, 0.6, &[1.0, 1.0], true), vec![1.0, 1.0]);
    }

    /// Simulates the real indoor `keep` + `raise` loop for a set of surfaces
    /// `(direct, albedo, probe)` where `radiance = direct + albedo * light`
    /// and `raise` caps `probe` by `most * found`. Returns the last 16 frames'
    /// `found` values.
    fn indoor_trace(cells: &[(f32, f32, f32)], level: f32, most: f32, mode: u8) -> Vec<f32> {
        let mut light: Vec<f32> = cells.iter().map(|c| c.2).collect();
        let mut share = vec![1.0f32; cells.len()];
        let mut added = vec![0.0f32; cells.len()];
        let mut out = Vec::new();
        for step in 0..64 {
            let sent: f32 = cells
                .iter()
                .enumerate()
                .map(|(i, &(direct, a, _))| {
                    let rad = direct + a * light[i];
                    match mode {
                        0 => rad,
                        1 => rad * share[i],
                        _ => (rad - 0.5 * added[i]).max(0.0),
                    }
                })
                .sum::<f32>()
                / cells.len() as f32;
            let found = level * sent;
            for (i, &(_, _, probe)) in cells.iter().enumerate() {
                let was = probe.min(most * found);
                let now = was.max(found);
                light[i] = now;
                share[i] = was / now.max(1e-6);
                added[i] = (now - was).max(0.0);
            }
            if step >= 48 {
                out.push(found);
            }
        }
        out
    }

    /// Indoors with a bright window/lamp (`direct > 0`, small sky `probe`) and
    /// unlit walls (`probe = 0`), multiplicative `ONCE` (`share = was / now`)
    /// enters a rail-to-rail period-2 strobe, while `ONCE_SUB` converges cleanly
    /// without oscillation and stays below multi-bounce (`ONCE=0`).
    #[test]
    fn once_sub_stops_indoor_period2_oscillation() {
        for a in [0.0f32, 0.5, 0.9] {
            let room = [(20.0, 0.0, 0.3), (0.0, a, 0.0), (0.0, a, 0.0), (0.0, a, 0.0)];
            let old = indoor_trace(&room, 0.8, 1.2, 1);
            let old_hi = old.iter().copied().fold(0.0f32, f32::max);
            let old_lo = old.iter().copied().fold(f32::INFINITY, f32::min);
            assert!(old_hi > 10.0 * old_lo, "a={a}: multiplicative ONCE should strobe: {old:?}");

            let sub = indoor_trace(&room, 0.8, 1.2, 2);
            let hi = sub.iter().copied().fold(0.0f32, f32::max);
            let lo = sub.iter().copied().fold(f32::INFINITY, f32::min);
            assert!(hi - lo < 1e-4, "a={a}: ONCE_SUB oscillated: {sub:?}");

            let plain = indoor_trace(&room, 0.8, 1.2, 0);
            assert!(sub[0] > 3.0, "a={a}: ONCE_SUB should keep direct window light: {}", sub[0]);
            assert!(sub[0] < plain[0], "a={a}: ONCE_SUB should stay below multi-bounce ({} vs {})", sub[0], plain[0]);
        }
    }
}
