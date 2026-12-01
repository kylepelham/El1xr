//! (upscale60, second audit #4) `VICTORY_DLSS_SAFE_RELEASE=1`: what DLSS
//! does with its old feature when a change that is not a live one (an output
//! or colour size change, a `VICTORY_LIVE_RES_FIT` resize) asks for a new
//! one, and when NGX refuses to make the new one.
//!
//! Without it (as before): the old feature is released at once, while lists
//! in flight may still evaluate it; and a refused feature turns DLSS off for
//! the rest of the run (`Some(None)`), dropping the retired handles unreleased.
//! With it: the old feature is retired like a live change's (released once
//! no list uses it, [`crate::upscale_live::Retired`]), and a refused feature
//! stretches that key only, as a live change's does: DLSS stays up for the
//! next key and the retired handles are still released. Read once (restart).

use std::sync::OnceLock;

const SWITCH: &str = "VICTORY_DLSS_SAFE_RELEASE";

pub(crate) fn wanted(value: Option<&str>) -> bool {
    value.map(str::trim) == Some("1")
}

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = wanted(std::env::var(SWITCH).ok().as_deref());
        if on {
            tracing::info!("DLSS: replaced features are retired and a refused one stretches its key only ({SWITCH}=1)");
        }
        on
    })
}

/// What happens to the feature a new key replaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Old {
    /// Released now.
    Release,
    /// Released once no list in flight can use it.
    Retire,
}

/// What a refused new feature does to DLSS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    /// That key is stretched and not tried again; DLSS stays up.
    StretchKey,
    /// DLSS is off for the run.
    Off,
}

pub(crate) fn old(live: bool, safe: bool) -> Old {
    if live || safe {
        Old::Retire
    } else {
        Old::Release
    }
}

pub(crate) fn refused(live: bool, safe: bool) -> Refused {
    if live || safe {
        Refused::StretchKey
    } else {
        Refused::Off
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::upscale_live::Retired;

    #[test]
    fn the_switch_is_one_only() {
        assert!(wanted(Some("1")) && wanted(Some(" 1 ")));
        assert!(!wanted(None) && !wanted(Some("0")) && !wanted(Some("on")));
    }

    /// Off: only the release timing of a non-live change differs from a live
    /// one, exactly as before the switch.
    #[test]
    fn off_keeps_the_old_behaviour() {
        assert_eq!(old(false, false), Old::Release);
        assert_eq!(refused(false, false), Refused::Off);
        assert_eq!(old(true, false), Old::Retire);
        assert_eq!(refused(true, false), Refused::StretchKey);
    }

    #[test]
    fn on_treats_every_change_like_a_live_one() {
        for live in [false, true] {
            assert_eq!(old(live, true), Old::Retire);
            assert_eq!(refused(live, true), Refused::StretchKey);
        }
    }

    /// A retired feature outlives the upscales that may still use it, and is
    /// released afterwards even when the next feature was refused (DLSS stays
    /// up, so its upscales keep ticking).
    #[test]
    fn a_retired_feature_is_released_later_not_now() {
        let mut retired = Retired::new();
        let mut released = Vec::new();
        retired.retire(7usize);
        retired.tick(|h| released.push(h));
        assert!(released.is_empty(), "not at the change");
        for _ in 0..64 {
            retired.tick(|h| released.push(h));
        }
        assert_eq!(released, [7]);
        assert!(retired.is_empty());
    }
}
