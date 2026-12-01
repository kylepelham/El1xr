//! (watchcut, #448; CPU audit r6 #14) `VICTORY_GUARD_CLAIM_RELEASE=1` (Live; off by default): a
//! guard walk protecting a run of blocks (`protect_claimed`) lets go of each run's claims as the
//! run is done, and of a clean or absent block's claim as soon as it has looked at it, instead of
//! holding every claim until it returns. The release half of `VICTORY_GUARD_CLAIM_NARROW` alone
//! (that switch also gives faults shared claims; judged inconclusive as a whole).
//!
//! A claim keeps others off a block while the walk changes its protection or clean bit; a clean or
//! absent block the walk only looked at, and a run it has finished, are not touched again by
//! it. Faults on them waited behind the rest of the walk (84,554 claim spins a frame in the
//! measured profile) and other walks missed them (left written, copied whole). Not in the cache
//! key: no shader or pipeline output.

use victory_core::settings::Live;

pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED.get() {
        return forced;
    }
    static ON: Live = Live::flag("VICTORY_GUARD_CLAIM_RELEASE");
    ON.get_bool()
}

#[cfg(test)]
thread_local! {
    pub(super) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}
