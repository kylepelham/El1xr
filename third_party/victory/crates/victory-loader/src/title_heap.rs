//! (El1xr) `VICTORY_TITLE_HEAP_EXTRA_MB=<n>`: the title's render target heap
//! (arena 2) made `n` MiB larger (0 or unset: untouched); with
//! `VICTORY_TITLE_HEAP_EXTRA_ARENA0_MB=<m>` arena 0 too. game_scarlett_master.exe
//! 1.0.2.1.
//!
//! The title's heaps are nine arenas made once by +0x1e1cf60, each with its
//! own `XMemVirtualAlloc`, at a size from a table +0x1e1ced0 copies from
//! `.rdata` +0x6186250 (a row per console, 0x50 bytes: the total, then the
//! nine sizes; row 1 is Series X). Nothing else reads the sizes, and no
//! budget query decides them. Arena k's allocator goes to the slot
//! +0xaad45b8 + 8k; +0x4fc99c0(0, k) reads it.
//!
//! Graphics memory (+0x2474690) comes from arena 2 for memory kinds 0 and 1
//! (through +0x221ad20: +0x4fc99c0(0, 2)), and from arena 0 for kinds 2 and
//! 3. The 4K target that runs out (0x1fe0000 bytes, 64 KiB aligned, from
//! +0x1ebc1e0) is arena 2's: at the `int3` (title+0x2219650) rbx is its
//! allocator, title+0x71c2808 (train_b5ae_live2 09_n4k, with arena 0 grown
//! by 1024 MiB and no help). Arena 2 is 0x89700000 bytes (2199 MiB) on Series
//! X, 0x4fd00000 (1277 MiB) on Series S; its allocator (+0x5b1a7d0, through
//! +0x554f680) keeps its size in 32 bits, so it stays below 4 GiB.

use crate::resolution::{Patched, Site, matches};

/// The switch (arena 2).
pub const SWITCH: &str = victory_core::live_resolution::HEAP_SWITCH;

/// The switch for arena 0 (diagnostic: if an arm still runs out with rbx at
/// arena 0's allocator, title+0x71c1560).
pub const ARENA0_SWITCH: &str = "VICTORY_TITLE_HEAP_EXTRA_ARENA0_MB";

/// Extras are rounded up to this (the arena's pages stay aligned).
pub const STEP_MB: u64 = 64;

/// The size table's rows: Series S, then Series X.
pub const TABLE: usize = 0x6186250;

/// The allocator object of each arena that has one of its own (the `int3`'s
/// rbx minus the image base names the arena that ran out).
pub const ALLOCATORS: [(usize, usize); 2] = [(0, 0x71c1560), (2, 0x71c2808)];

/// One arena's size in both rows.
pub struct Arena {
    pub index: usize,
    pub series_s: Site,
    pub series_x: Site,
    /// The largest extra: the arena stays below 4 GiB on both consoles.
    pub max_mb: u64,
}

/// Arena 0: 1162 MiB (S), 1172 MiB (X).
pub const ARENA0: Arena = Arena {
    index: 0,
    series_s: Site {
        at: TABLE + 8,
        what: "arena 0 size (Series S)",
        bytes: &[0x00, 0x00, 0xa0, 0x48, 0x00, 0x00, 0x00, 0x00],
    },
    series_x: Site {
        at: TABLE + 0x50 + 8,
        what: "arena 0 size (Series X)",
        bytes: &[0x00, 0x00, 0x40, 0x49, 0x00, 0x00, 0x00, 0x00],
    },
    max_mb: 2048,
};

/// Arena 2: 1277 MiB (S), 2199 MiB (X).
pub const ARENA2: Arena = Arena {
    index: 2,
    series_s: Site {
        at: TABLE + 8 + 2 * 8,
        what: "arena 2 size (Series S)",
        bytes: &[0x00, 0x00, 0xd0, 0x4f, 0x00, 0x00, 0x00, 0x00],
    },
    series_x: Site {
        at: TABLE + 0x50 + 8 + 2 * 8,
        what: "arena 2 size (Series X)",
        bytes: &[0x00, 0x00, 0x70, 0x89, 0x00, 0x00, 0x00, 0x00],
    },
    max_mb: 1856,
};

fn value(site: &Site) -> u64 {
    u64::from_le_bytes(site.bytes.try_into().unwrap())
}

/// The extra asked for, in bytes, capped at `max_mb`: `None` for off, 0, or
/// not a number.
pub fn asked_extra(value: Option<&str>, max_mb: u64) -> Option<u64> {
    let mb = victory_core::live_resolution::heap_extra_mb(value)?;
    let step_cap = max_mb / STEP_MB * STEP_MB;
    Some(mb.next_multiple_of(STEP_MB).min(step_cap) << 20)
}

/// `site`'s size made `extra` bytes larger, as it is stored.
pub fn enlarged(site: &Site, extra: u64) -> Vec<u8> {
    (value(site) + extra).to_le_bytes().to_vec()
}

/// The arena an allocator object (an image offset) belongs to.
pub fn arena_of(allocator: usize) -> Option<usize> {
    ALLOCATORS.iter().find(|a| a.1 == allocator).map(|a| a.0)
}

/// The nine sizes of `row` (0: Series S, 1: Series X) in MiB, as the image
/// holds them now.
///
/// # Safety
/// The image of `size` bytes at `base` is mapped.
#[cfg(windows)]
unsafe fn sizes_mb(base: usize, size: usize, row: usize) -> Option<[u64; 9]> {
    let at = TABLE + row * 0x50 + 8;
    if at + 0x48 > size {
        return None;
    }
    let mut out = [0; 9];
    for (k, o) in out.iter_mut().enumerate() {
        // SAFETY: inside the mapped image (checked above).
        *o = unsafe { ((base + at + k * 8) as *const u64).read_unaligned() } >> 20;
    }
    Some(out)
}

/// Enlarges `arena` by `extra` bytes in both rows (both or neither).
///
/// # Safety
/// As [`apply`].
#[cfg(windows)]
unsafe fn grow(base: usize, size: usize, arena: &Arena, extra: u64) -> Result<(), String> {
    for site in [&arena.series_s, &arena.series_x] {
        // SAFETY: the caller's promise.
        let found = unsafe { matches(base, size, site) };
        if found != Patched::Done {
            return Err(format!("{} at title+{:#x}: {found:?}", site.what, site.at));
        }
    }
    for site in [&arena.series_s, &arena.series_x] {
        // SAFETY: the caller's promise; both matched above.
        let done = unsafe { crate::resolution::write(base, size, site, &enlarged(site, extra)) };
        if done != Patched::Done {
            return Err(format!("{} at title+{:#x}: {done:?}", site.what, site.at));
        }
    }
    Ok(())
}

/// Enlarges arena 2 (and arena 0) when the switches ask; one line per arena
/// and a line with all nine Series X sizes, in the log and on standard output.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped, and no thread runs its
/// code yet.
#[cfg(windows)]
pub unsafe fn apply(base: usize, size: usize) -> bool {
    let mut any = false;
    for (arena, switch) in [(&ARENA2, SWITCH), (&ARENA0, ARENA0_SWITCH)] {
        let Some(extra) = asked_extra(std::env::var(switch).ok().as_deref(), arena.max_mb) else {
            continue;
        };
        // SAFETY: the caller's promise.
        match unsafe { grow(base, size, arena, extra) } {
            Ok(()) => {
                any = true;
                let x = (value(&arena.series_x) + extra) >> 20;
                tracing::info!(arena = arena.index, extra_mb = extra >> 20, series_x_mb = x, "title heap: arena enlarged");
                println!(
                    "title heap: arena {} +{} MiB, {x} MiB on Series X ({switch})",
                    arena.index,
                    extra >> 20
                );
            }
            Err(why) => {
                tracing::warn!(arena = arena.index, why, "title heap: unchanged (another build?)");
                println!("title heap: arena {} unchanged ({why})", arena.index);
            }
        }
    }
    if any {
        // SAFETY: the caller's promise.
        if let Some(mb) = unsafe { sizes_mb(base, size, 1) } {
            tracing::info!(?mb, "title heap: sizes");
            println!(
                "title heap: Series X arenas (MiB) {mb:?}; render targets of kinds 0-1 from arena 2 (allocator title+0x71c2808), kinds 2-3 from arena 0 (title+0x71c1560)"
            );
        }
    }
    any
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_extra_is_rounded_and_capped() {
        assert_eq!(asked_extra(None, 1856), None);
        assert_eq!(asked_extra(Some("0"), 1856), None);
        assert_eq!(asked_extra(Some("x"), 1856), None);
        assert_eq!(asked_extra(Some("1024"), 1856), Some(1024 << 20));
        assert_eq!(asked_extra(Some("100"), 1856), Some(128 << 20));
        assert_eq!(asked_extra(Some("99999"), 1856), Some(1856 << 20));
        assert_eq!(asked_extra(Some("99999"), 2048), Some(2048 << 20));
    }

    #[test]
    fn the_sites_are_the_titles_table() {
        assert_eq!(ARENA0.series_x.at, 0x61862a8);
        assert_eq!(ARENA2.series_x.at, 0x61862b8);
        assert_eq!(ARENA2.series_s.at, 0x6186268);
        assert_eq!(value(&ARENA0.series_x), 1172 << 20);
        assert_eq!(value(&ARENA0.series_s), 1162 << 20);
        assert_eq!(value(&ARENA2.series_x), 2199 << 20);
        assert_eq!(value(&ARENA2.series_s), 1277 << 20);
    }

    /// Every arena at its largest extra stays below 4 GiB (arena 2's
    /// allocator keeps its size in 32 bits).
    #[test]
    fn the_largest_extra_stays_below_4_gib() {
        for a in [&ARENA0, &ARENA2] {
            let extra = asked_extra(Some("99999"), a.max_mb).unwrap();
            for site in [&a.series_s, &a.series_x] {
                assert!(value(site) + extra < 1 << 32, "{}", site.what);
            }
        }
    }

    /// The 09_n4k crash: rbx at the `int3` was the image base + 0x71c2808,
    /// arena 2; a 1024 MiB extra there holds the 0x1fe0000-byte target
    /// many times over.
    #[test]
    fn the_crash_names_arena_2() {
        let (rbx, base) = (0x7ffb147c2808_usize, 0x7ffb0d600000_usize);
        assert_eq!(arena_of(rbx - base), Some(2));
        assert_eq!(arena_of(0x71c1560), Some(0));
        assert_eq!(arena_of(0x71c13a8), None);
        assert!(asked_extra(Some("1024"), ARENA2.max_mb).unwrap() >= 32 * 0x1fe0000);
    }
}
