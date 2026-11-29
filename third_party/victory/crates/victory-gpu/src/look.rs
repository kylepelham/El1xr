//! (El1xr, #414) The trainer's picture rows: lens flare, depth of field and vignette, each taken
//! out of the picture while the game runs. One switch each, off by default:
//! `VICTORY_NO_LENS_FLARE`, `VICTORY_NO_DOF`, `VICTORY_NO_VIGNETTE`. `1` takes the effect out
//! from the start and shows its row in the trainer, which puts it back and takes it out again.
//!
//! How, without the title's offsets and without changing a translation (nothing here is in the
//! shader or pipeline key): a draw whose stages include a program of the effect's [`Effect::drop`]
//! list is not made, and a dispatch of a program of its [`Effect::zero`] list clears the views it
//! writes instead of running (as `VICTORY_ZERO_OUT` does, `crate::zero_out`).
//!
//! - Lens flare: the title adds its glare streaks (`PS_GlareBlurPass_0..7`,
//!   `PS_MaskedGlareBlurPass_0..7`) and ghosts (`PS_CalculateGhosts`) with one-one blending into
//!   a 640x360 target it clears each frame; without those draws the target stays black and the
//!   composite adds nothing. Cf. crbns/victory-tapin `retouch.rs` (`VICTORY_GLARE_SCALE`, GPL-3.0),
//!   which shrinks the flare mask's stars in the program's code instead.
//!
//! - Depth of field and vignette: no passes known yet, so `1` does nothing; give a hash list.
//!   The vignette is applied in `PS_GaussianAberrativePrePassWithVignette` (`43b4c00d725ac9c7`),
//!   a full-screen copy of the picture that cannot be left out (its target would keep the last
//!   frame); it needs an edit of that program (as tapin's `retouch.rs` edits programs) or of its
//!   constants. Clearing `CS_ComputeLensParameters` (`z:2bfdc19dc1f25b3a`) and leaving out
//!   `PS_GaussianPyramidSynthesisWithVignette` (`5510a9fd27ceb4b1`) changed nothing visible.
//!
//! A switch's value other than `1` is a list of 16-digit shader hashes to try instead of the
//! defaults (`z:` before a compute program's hash: cleared rather than left out), for finding
//! the passes of an effect in game.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

/// An effect the trainer can take out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Flare,
    Dof,
    Vignette,
}

pub const EFFECTS: [Effect; 3] = [Effect::Flare, Effect::Dof, Effect::Vignette];

/// `PS_GlareBlurPass_0..7`, `PS_MaskedGlareBlurPass_0..7`, `PS_CalculateGhosts`.
const FLARE: &[&str] = &[
    "691ab0d539b9f51e",
    "1fce7acf22f4114c",
    "09232bae5a0a5570",
    "33752667e35cad09",
    "357225cb9dbd788c",
    "839fde69821ee364",
    "736a6cca2e05cb59",
    "5760126ef26add10",
    "d141233c6ef29641",
    "006794232f2fade3",
    "f31b34d5d5e2350b",
    "22526786097531d7",
    "8829e7675ec570c8",
    "0cfb15a83018861d",
    "36764dfea1cdca71",
    "c2d6b48c105719e2",
    "9b75e0fbdd13c3aa",
];

/// The hashes an effect leaves out or clears.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Passes {
    /// Draws with one of these programs are not made.
    pub drop: Vec<String>,
    /// Dispatches of these compute programs clear their outputs instead of running.
    pub zero: Vec<String>,
}

impl Effect {
    pub const fn var(self) -> &'static str {
        match self {
            Effect::Flare => "VICTORY_NO_LENS_FLARE",
            Effect::Dof => "VICTORY_NO_DOF",
            Effect::Vignette => "VICTORY_NO_VIGNETTE",
        }
    }

    /// The trainer row.
    pub const fn row(self) -> &'static str {
        match self {
            Effect::Flare => "MOD_LENS_FLARE",
            Effect::Dof => "MOD_DOF",
            Effect::Vignette => "MOD_VIGNETTE",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Effect::Flare => "Lens flare",
            Effect::Dof => "Depth of field",
            Effect::Vignette => "Vignette",
        }
    }

    /// The passes of the switch `1`.
    fn defaults(self) -> Passes {
        let own = |l: &[&str]| l.iter().map(|h| (*h).to_owned()).collect();
        match self {
            Effect::Flare => Passes {
                drop: own(FLARE),
                zero: Vec::new(),
            },
            Effect::Dof | Effect::Vignette => Passes::default(),
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// A switch's value as the passes it takes out: `1` the defaults, a list of hashes those
/// instead; `None` when off (unset, `0`, or nothing usable).
pub fn parse(effect: Effect, value: &str) -> Option<Passes> {
    let value = value.trim();
    if value.is_empty() || value == "0" {
        return None;
    }
    if value == "1" {
        // Depth of field and vignette have no passes known to take out yet (#414).
        let d = effect.defaults();
        return (d != Passes::default()).then_some(d);
    }
    let hex = |h: &str| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit());
    let mut passes = Passes::default();
    for item in value.split(',').map(str::trim) {
        match item.strip_prefix("z:") {
            Some(h) if hex(h) => passes.zero.push(h.to_ascii_lowercase()),
            None if hex(item) => passes.drop.push(item.to_ascii_lowercase()),
            _ => {}
        }
    }
    (passes != Passes::default()).then_some(passes)
}

fn passes() -> &'static [Option<Passes>; 3] {
    static P: OnceLock<[Option<Passes>; 3]> = OnceLock::new();
    P.get_or_init(|| {
        EFFECTS.map(|e| {
            let p = std::env::var(e.var()).ok().and_then(|v| parse(e, &v));
            if let Some(p) = &p {
                tracing::info!(effect = e.label(), drop = ?p.drop, zero = ?p.zero, "trainer look: taken out from the start ({}), its trainer row puts it back", e.var());
                OUT[e.index()].store(true, Relaxed);
                ANY.store(true, Relaxed);
            }
            p
        })
    })
}

/// Whether the effect is out of the picture now.
static OUT: [AtomicBool; 3] = [const { AtomicBool::new(false) }; 3];
/// Whether any effect is out (the draw path's one check while none is).
static ANY: AtomicBool = AtomicBool::new(false);
static DROPPED: AtomicU64 = AtomicU64::new(0);
static ZEROED: AtomicU64 = AtomicU64::new(0);

/// Whether the effect's switch is on (its row shows).
pub fn enabled(effect: Effect) -> bool {
    passes()[effect.index()].is_some()
}

/// Whether the effect is out of the picture.
pub fn out(effect: Effect) -> bool {
    enabled(effect) && OUT[effect.index()].load(Relaxed)
}

/// Takes the effect out (`true`) or puts it back; nothing without its switch.
pub fn set_out(effect: Effect, out: bool) {
    if !enabled(effect) {
        return;
    }
    let was = OUT[effect.index()].swap(out, Relaxed);
    ANY.store(OUT.iter().any(|o| o.load(Relaxed)), Relaxed);
    if was != out {
        tracing::info!(
            effect = effect.label(),
            dropped = DROPPED.load(Relaxed),
            zeroed = ZEROED.load(Relaxed),
            "trainer look: {} {}",
            effect.label(),
            if out { "taken out" } else { "back" }
        );
    }
}

fn hit(list: impl Fn(&Passes) -> bool) -> bool {
    // The switches are read at the first draw or dispatch.
    let passes = passes();
    if !ANY.load(Relaxed) {
        return false;
    }
    EFFECTS
        .iter()
        .any(|&e| OUT[e.index()].load(Relaxed) && passes[e.index()].as_ref().is_some_and(&list))
}

/// Whether a draw whose stages have these hashes is left out now; counts it.
pub(crate) fn drops<'a>(hashes: impl IntoIterator<Item = &'a str> + Clone) -> bool {
    let out = hit(|p| {
        hashes
            .clone()
            .into_iter()
            .any(|h| p.drop.iter().any(|d| d == h))
    });
    if out {
        DROPPED.fetch_add(1, Relaxed);
    }
    out
}

/// Whether a dispatch of the compute program `hash` clears its outputs now; counts it.
pub(crate) fn zeroes(hash: &str) -> bool {
    let out = hit(|p| p.zero.iter().any(|z| z == hash));
    if out {
        ZEROED.fetch_add(1, Relaxed);
    }
    out
}

/// The row's values: the effect shown (`on`) or taken out (`off`).
pub const CHOICES: &[&str] = &["on", "off"];

pub fn row_get(effect: Effect) -> String {
    if !enabled(effect) {
        return "-".into();
    }
    (if out(effect) { "off" } else { "on" }).into()
}

pub fn row_set(effect: Effect, v: &str) {
    match v.trim() {
        "on" => set_out(effect, false),
        "off" => set_out(effect, true),
        _ => {}
    }
}

/// The rows' getters and setters, one pair an effect (the trainer's rows take plain functions).
pub mod rows {
    use super::{Effect, row_get, row_set};

    pub fn flare_get() -> String {
        row_get(Effect::Flare)
    }
    pub fn flare_set(v: &str) {
        row_set(Effect::Flare, v)
    }
    pub fn dof_get() -> String {
        row_get(Effect::Dof)
    }
    pub fn dof_set(v: &str) {
        row_set(Effect::Dof, v)
    }
    pub fn vignette_get() -> String {
        row_get(Effect::Vignette)
    }
    pub fn vignette_set(v: &str) {
        row_set(Effect::Vignette, v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_parse() {
        assert_eq!(parse(Effect::Flare, ""), None);
        assert_eq!(parse(Effect::Flare, "0"), None);
        assert_eq!(parse(Effect::Flare, "1").unwrap().drop.len(), FLARE.len());
        assert_eq!(parse(Effect::Dof, "1"), None, "no default passes yet");
        let p = parse(Effect::Dof, "z:2BFDC19DC1F25B3A, 5510a9fd27ceb4b1,junk").unwrap();
        assert_eq!(p.zero, ["2bfdc19dc1f25b3a"]);
        assert_eq!(p.drop, ["5510a9fd27ceb4b1"]);
        assert_eq!(parse(Effect::Vignette, "junk,z:12"), None);
    }

    #[test]
    fn the_flare_list_is_the_glare_and_ghost_programs() {
        assert_eq!(FLARE.len(), 17);
        assert!(FLARE.iter().all(|h| h.len() == 16));
        let mut sorted = FLARE.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), FLARE.len(), "no hash twice");
    }
}
