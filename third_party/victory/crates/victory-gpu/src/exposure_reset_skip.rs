//! (inspectview, #337) `VICTORY_EXPOSURE_RESET_SKIP=1` (live, off by default). **A HACK, not a
//! fix**: the cause of the black photo-inspect frame is not known yet (the `EXPOSURE_WATCH` diag
//! launch decides it). It drops every draw of `PS_ResetExposure` (`42ac930cbc57650f`), so a
//! camera change keeps the exposure the frame before had and `PS_CalculateExposure` adapts from
//! there, instead of starting from the reset's value.
//!
//! Why the reset: the inspect zoom is a camera change, and Kyle's "black" frame is the scene
//! about 100x too dark (the 0/1 dither plus the orange shirt's brightest texels), as from an
//! exposure some 5-7 stops low. The reset writes `[2^e, e, e, w]` with `e` clamped to register
//! 66's `[x, y]` of its constant buffer: the -10 seen at cuts is that floor or a fit of the
//! luminance (`+32`'s `.y`). All-zero constants give `e = 0` (clamped to `[0, 0]`), not -10, so
//! "the constants read zero" does not explain a -10 reset on its own.
//!
//! What it costs: cutscene cuts lose their authored exposure snap (the diner's cuts reset to
//! -8 .. -10.8 by design) and adapt to it over a few frames instead; the first reset at boot
//! (the texel starts `[0, 0, 0, 0]`) is skipped too. A line counts the draws it dropped.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use victory_core::settings::Live;

/// `PS_ResetExposure_396dfccc`.
pub(crate) const RESET: &str = "42ac930cbc57650f";

static ON: Live = Live::flag("VICTORY_EXPOSURE_RESET_SKIP");
static SKIPPED: AtomicU64 = AtomicU64::new(0);

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Whether a draw whose stages have these hashes is the reset and goes.
pub(crate) fn skips<'a>(hashes: impl IntoIterator<Item = &'a str>) -> bool {
    on() && hashes.into_iter().any(|h| h == RESET)
}

/// Counts a dropped reset; a line on the first and every 100th.
pub(crate) fn skipped() {
    let n = SKIPPED.fetch_add(1, Relaxed) + 1;
    if n == 1 || n % 100 == 0 {
        tracing::warn!(
            skipped = n,
            frame = crate::frame::current(),
            "exposure reset skip: PS_ResetExposure draws dropped (VICTORY_EXPOSURE_RESET_SKIP=1, a hack)"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test: the switch is process-wide, and two tests setting it would race.
    #[test]
    fn only_the_reset_goes_and_only_while_the_live_switch_is_on() {
        const NAME: &str = "VICTORY_EXPOSURE_RESET_SKIP";
        if !victory_core::settings::check_live(NAME, "1", on, false, true) {
            return;
        }
        assert!(!skips([RESET]));
        assert!(victory_core::settings::set(NAME, "1").is_ok());
        assert!(skips(["5fb767919e60b890", RESET]));
        assert!(!skips(["5fb767919e60b890", "00fae01469d3945d"]));
        assert!(victory_core::settings::set(NAME, "").is_ok());
        assert!(!skips([RESET]));
    }
}
