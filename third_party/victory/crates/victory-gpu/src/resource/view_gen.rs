//! (tablereuse, #434) `VICTORY_MEMO_TEXTURE_GEN=1` (Live, off by default): a texture's host
//! copy let go (idle or evicted) makes stale only the table view memo entries that show that
//! texture, not every thread's entries for every texture.
//!
//! Port of the idea of XaviFortes/VIctory-RDNA 3b30cff7 + 577b9a4b (`VICTORY_TABLES_KEEP`: a
//! table stays valid when the views released were not its own). Our tree has no shared table
//! snapshots; what every release made stale here is `descriptor::host::view_memo`: each of its
//! entries carries `resource::view_epoch()`, which every let-go of any texture's host copy bumped
//! (47 bumps a frame in the prison, and a recording sweeps its thread's entries once the epoch
//! moved), so 5,300 records a frame were resolved again through the global view cache.
//!
//! A let-go now bumps one of [`BUCKETS`] counters picked by the texture's address, always, and
//! the global epoch only while the switch is off. A texture memo entry keeps the counter of the
//! texture its descriptor shows (sampled before its view is resolved, as the epoch is) and is
//! used only while both its epoch and that counter are unchanged. Two textures sharing a counter
//! only make each other's entries stale more often. Every other bump of the epoch (a texture
//! released, a target entering `TARGETS_AT`, a placed texture put back) stays global: those can
//! change which texture a placed view resolves to, or free the texture an entry names.
//! The counters are a static array: reading one never touches a texture's memory.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_MEMO_TEXTURE_GEN");

/// Whether a let-go leaves the global texture view epoch alone (`VICTORY_MEMO_TEXTURE_GEN`).
pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Counters, by texture address.
pub(crate) const BUCKETS: usize = 4096;

static GENS: [AtomicU32; BUCKETS] = [const { AtomicU32::new(0) }; BUCKETS];

/// Let-goes so far (all textures): a memo sweeps its stale entries once it moved.
static LET_GOES: AtomicU64 = AtomicU64::new(0);

fn bucket(texture: usize) -> usize {
    // Resources are heap blocks: drop the low bits, mix the rest.
    ((texture as u64 >> 4).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 52) as usize % BUCKETS
}

/// The let-go counter of the texture at `texture` (0: none).
#[inline]
pub(crate) fn of(texture: usize) -> u32 {
    if texture == 0 {
        return 0;
    }
    GENS[bucket(texture)].load(Ordering::Acquire)
}

/// Let-goes so far, all textures.
#[inline]
pub(crate) fn let_goes() -> u64 {
    LET_GOES.load(Ordering::Acquire)
}

/// Texture `texture`'s host copy was let go (after its `made` changed, under its lock): its memo
/// entries are stale; with the switch off, every texture's are, as before.
pub(crate) fn let_go(texture: usize) {
    #[cfg(test)]
    if let Some(forced) = FORCED.get() {
        return let_go_with(texture, forced);
    }
    let_go_with(texture, on());
}

#[cfg(test)]
thread_local! {
    /// The switch as this test thread sets it (`force_for_test`), not the process-wide setting.
    static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Let-goes on this thread act as with the switch `on` (None: the setting).
#[cfg(test)]
pub(crate) fn force_for_test(on: Option<bool>) {
    FORCED.set(on);
}

fn let_go_with(texture: usize, on: bool) {
    GENS[bucket(texture)].fetch_add(1, Ordering::Release);
    LET_GOES.fetch_add(1, Ordering::Release);
    if !on {
        super::bump_view_epoch();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_let_go_moves_its_texture_and_the_epoch_only_with_the_switch_off() {
        let (a, b) = (0x7000_1230usize, 0x7000_1230usize + 0x40 * 977);
        assert_ne!(bucket(a), bucket(b), "two nearby textures share a counter");
        // (The epoch is global: other tests may bump it too, so only "moved" is checked.)
        let (ga, gb, e) = (of(a), of(b), super::super::view_epoch());
        let n = let_goes();
        let_go_with(a, false);
        assert_ne!(of(a), ga);
        assert_eq!(of(b), gb);
        assert!(let_goes() > n);
        assert_ne!(super::super::view_epoch(), e, "switch off: every entry is stale, as before");
        let ga = of(a);
        let_go_with(a, true);
        assert_ne!(of(a), ga);
        assert_eq!(of(b), gb);
    }

    #[test]
    fn no_texture_has_no_counter() {
        assert_eq!(of(0), 0);
    }

    #[test]
    fn neighbours_spread_over_the_counters() {
        let used: std::collections::HashSet<usize> =
            (0..1024usize).map(|i| bucket(0x2_0000_0000 + i * 0x150)).collect();
        assert!(used.len() > 600, "{} counters for 1024 textures", used.len());
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_MEMO_TEXTURE_GEN", "1", on, false, true);
    }
}
