//! (El1xr) `VICTORY_TITLE_HEAP_EXTRA_MB=<n>`: the title's graphics heap made
//! `n` MiB larger (0 or unset: untouched). game_scarlett_master.exe 1.0.2.1.
//!
//! The title's heaps are nine arenas made once by +0x1e1cf60, each with
//! `XMemVirtualAlloc` at a size from a table +0x1e1ced0 copies from
//! `.rdata` +0x6186250 (a row per console, 0x50 bytes: the total, then the
//! nine sizes); nothing else reads the sizes, and no budget query decides
//! them. Arena 0 (the slot +0xaad45b8; +0x4fc99c0(0, 0)) is where render
//! targets come from (+0x2474690 for memory kinds above 1): 0x49400000
//! bytes (1172 MiB) on Series X, 0x48a00000 (1162 MiB) on Series S. At 4K
//! with the FidelityFX upscaler at scale 1.0 it runs out at boot (its
//! out-of-memory `int3`, title+0x2219650: train_b5ab 05_lr). Both rows'
//! arena 0 sizes are compared byte for byte and written larger; the arena is
//! made later, at the title's start-up.

use crate::resolution::{Patched, Site, matches};

/// The switch.
pub const SWITCH: &str = victory_core::live_resolution::HEAP_SWITCH;

/// The largest extra: arena 0 stays below 4 GiB.
pub const MAX_EXTRA_MB: u64 = 2048;

/// Extras are rounded up to this (the arena's pages stay aligned).
pub const STEP_MB: u64 = 64;

/// Arena 0's size, Series X row (+0x6186250 + 0x50 + 8).
pub const SERIES_X: Site = Site {
    at: 0x61862a8,
    what: "graphics heap size (Series X)",
    bytes: &[0x00, 0x00, 0x40, 0x49, 0x00, 0x00, 0x00, 0x00],
};

/// Arena 0's size, Series S row (+0x6186250 + 8).
pub const SERIES_S: Site = Site {
    at: 0x6186258,
    what: "graphics heap size (Series S)",
    bytes: &[0x00, 0x00, 0xa0, 0x48, 0x00, 0x00, 0x00, 0x00],
};

/// The extra asked for, in bytes: `None` for off, 0, or not a number.
pub fn asked_extra(value: Option<&str>) -> Option<u64> {
    let mb = victory_core::live_resolution::heap_extra_mb(value)?;
    Some(mb.min(MAX_EXTRA_MB).next_multiple_of(STEP_MB).min(MAX_EXTRA_MB) << 20)
}

/// `site`'s size made `extra` bytes larger, as it is stored.
pub fn enlarged(site: &Site, extra: u64) -> Vec<u8> {
    let old = u64::from_le_bytes(site.bytes.try_into().unwrap());
    (old + extra).to_le_bytes().to_vec()
}

/// Enlarges arena 0 in both rows when the switch asks; a line in the log and
/// on standard output. Both sites must match, or neither is written.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped, and no thread runs its
/// code yet.
#[cfg(windows)]
pub unsafe fn apply(base: usize, size: usize) -> bool {
    let Some(extra) = asked_extra(std::env::var(SWITCH).ok().as_deref()) else {
        return false;
    };
    for site in [&SERIES_X, &SERIES_S] {
        // SAFETY: the caller's promise.
        let found = unsafe { matches(base, size, site) };
        if found != Patched::Done {
            tracing::warn!(site = %format_args!("{:#x}", site.at), what = site.what, ?found, "title heap: unchanged, the bytes there are not the ones expected (another build?)");
            println!(
                "title heap: unchanged ({} at title+{:#x}: {found:?})",
                site.what, site.at
            );
            return false;
        }
    }
    for site in [&SERIES_X, &SERIES_S] {
        // SAFETY: the caller's promise; both matched above.
        let done = unsafe { crate::resolution::write(base, size, site, &enlarged(site, extra)) };
        if done != Patched::Done {
            tracing::warn!(what = site.what, ?done, "title heap: write failed");
            println!(
                "title heap: {} at title+{:#x}: {done:?}",
                site.what, site.at
            );
            return false;
        }
    }
    let x = u64::from_le_bytes(enlarged(&SERIES_X, extra).try_into().unwrap());
    tracing::info!(
        extra_mb = extra >> 20,
        series_x_mb = x >> 20,
        "title heap: graphics heap enlarged"
    );
    println!(
        "title heap: graphics heap (arena 0) +{} MiB, {} MiB on Series X (VICTORY_TITLE_HEAP_EXTRA_MB)",
        extra >> 20,
        x >> 20
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_extra_is_rounded_and_capped() {
        assert_eq!(asked_extra(None), None);
        assert_eq!(asked_extra(Some("0")), None);
        assert_eq!(asked_extra(Some("x")), None);
        assert_eq!(asked_extra(Some("1024")), Some(1024 << 20));
        assert_eq!(asked_extra(Some("100")), Some(128 << 20));
        assert_eq!(asked_extra(Some("99999")), Some(MAX_EXTRA_MB << 20));
    }

    #[test]
    fn the_sizes_are_the_titles_and_grow_by_the_extra() {
        assert_eq!(
            u64::from_le_bytes(SERIES_X.bytes.try_into().unwrap()),
            1172 << 20
        );
        assert_eq!(
            u64::from_le_bytes(SERIES_S.bytes.try_into().unwrap()),
            1162 << 20
        );
        let x = u64::from_le_bytes(enlarged(&SERIES_X, 1024 << 20).try_into().unwrap());
        assert_eq!(x, 2196 << 20);
        assert!(x + (MAX_EXTRA_MB << 20) - (1024 << 20) < 1 << 32);
        assert_eq!(x % (STEP_MB << 20), (1172 << 20) % (STEP_MB << 20));
    }
}
