//! (popin, #55) `VICTORY_STALE_PACKED=1` (live; off unless set):
//! restores packed-neighbour coexistence in [`super::Spans`] by limiting
//! cross-start stale eviction and `Claim::Other` conflicts to each texture's
//! first [`super::HEAD`] (4 KiB) bytes (intersected with its actual span).
//!
//! In batch 5 parts V/W (`01_sv.log` / `02_sv.log`), GTA VI frequently creates
//! `TEXTURE2D` views with `MostDetailedMip = 0` (`mip 0+8`, `mip 0+9`, `mip 0+7`)
//! on tightly packed mip-tail allocations (4 KiB / 8 KiB / 16 KiB apart, often
//! created at the same millisecond). Under full-span overlap, every such view's
//! full mip-0 span (172-688 KiB) falsely evicted up to ~40 packed neighbours as
//! `STALE[0]` (`149,931` in `01_sv.log`, `145,485` in `02_sv.log`), nulled live
//! uploaded views (`38,324` `stale_nulled`), orphaned up to `10,293` textures as
//! `Claim::Free` waiting up to 116 s for `texture_sweep`, and locked packed
//! neighbours out as `Claim::Other` indefinitely.
//!
//! Intersecting with the actual span `[start, min(end, start + HEAD))` also
//! preserves non-overlapping sub-4 KiB linear 1D/2D textures (`0x100..0x800`
//! spacing) while still invalidating true replacements at the same start (with
//! a different description/length) or inside a texture's first 4 KiB block.
//! Keeping packed neighbours in `Spans` also lets `Spans::next_start` report the
//! neighbour boundary to levels-on-demand (`crate::texture::Staging::judgement`).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

/// Whether `VICTORY_STALE_PACKED=1` is enabled (live, default off).
pub(crate) fn on() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_STALE_PACKED");
    ON.get_bool()
}

/// Slots whose live view was made null on stale eviction (`HostHeap::unmake`
/// from `mirror_with_made`), counted unconditionally so the periodic heap line
/// reports `stale_nulled` even without `VICTORY_FLICKER_WATCH=1`.
static STALE_NULLED: AtomicU64 = AtomicU64::new(0);

/// Packed-neighbour slots spared from false `STALE[0]` eviction by
/// `VICTORY_STALE_PACKED=1`.
static PACKED_KEPT: AtomicU64 = AtomicU64::new(0);

/// `texture_sweep` `Claim::Other` lockouts avoided by `VICTORY_STALE_PACKED=1`.
static PACKED_UNBLOCKED: AtomicU64 = AtomicU64::new(0);

/// Records one live host slot made null because a newer view marked it stale.
pub(crate) fn note_stale_nulled() {
    STALE_NULLED.fetch_add(1, Relaxed);
}

/// Records `n` packed-neighbour slots spared from false stale eviction.
pub(crate) fn note_kept(n: u64) {
    if n == 0 {
        return;
    }
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        tracing::info!("packed-neighbour head-span stale rule enabled (VICTORY_STALE_PACKED=1)");
    }
    PACKED_KEPT.fetch_add(n, Relaxed);
}

/// Records one `texture_sweep` `Claim::Other` lockout avoided on a packed neighbour.
pub(crate) fn note_unblocked() {
    PACKED_UNBLOCKED.fetch_add(1, Relaxed);
}

/// Snapshot of `(stale_nulled, packed_kept, packed_unblocked)` for the periodic
/// `placed texture views in the heap` log line.
pub(crate) fn stats() -> [u64; 3] {
    [
        STALE_NULLED.load(Relaxed),
        PACKED_KEPT.load(Relaxed),
        PACKED_UNBLOCKED.load(Relaxed),
    ]
}

#[cfg(test)]
mod tests {
    use super::super::{Claim, HEAD, Spans};
    use super::*;

    fn desc_with(w: u32, h: u32, fmt: u32) -> [u32; 14] {
        let mut d = [0u32; 14];
        (d[0], d[4], d[6], d[8]) = (3, w, h, fmt);
        d
    }

    #[test]
    fn the_switch_is_live_and_off_by_default() {
        assert!(!on());
        victory_core::settings::check_live("VICTORY_STALE_PACKED", "1", on, false, true);
    }

    /// Reproduces the `02_sv.log` L32902..L32980 burst: eight 512x512 BC1 mip 0+8
    /// textures packed 4 KiB apart (`0xb2b836000..`) with 172 KiB (`0x2b000`) full
    /// spans. Under full-span overlap, every view evicts the previous one and locks
    /// it out as `Claim::Other`. With `VICTORY_STALE_PACKED=1`, zero evictions and
    /// zero lockouts occur in any order, and `next_start` sees the neighbour.
    #[test]
    fn packed_mip0_neighbours_do_not_evict_or_lock_out_each_other() {
        let d1 = desc_with(512, 512, 71);
        let d2 = desc_with(512, 512, 72);
        let size = 0x2_b000u64; // 172 KiB full mip-0 span
        let base = 0xb_2b83_6000u64;
        let addrs = [base, base + 0x1000, base + 0x2000, base + 0x3000];

        // Baseline (packed = false): domino eviction cascade + Claim::Other lockout.
        let mut off = Spans::default();
        assert_eq!(
            off.note_with(10, addrs[0], addrs[0] + size, &d1, true, false)
                .0,
            []
        );
        assert_eq!(
            off.note_with(11, addrs[1], addrs[1] + size, &d2, true, false)
                .0,
            [10]
        );
        assert_eq!(
            off.note_with(12, addrs[2], addrs[2] + size, &d1, true, false)
                .0,
            [11]
        );
        assert_eq!(
            off.claim_with(10, addrs[0], addrs[0] + size, &d1, false).0,
            Claim::Other
        );

        // With VICTORY_STALE_PACKED=1 (packed = true): all coexist in forward and
        // reverse order, zero stale evictions, zero Claim::Other lockouts.
        let mut on = Spans::default();
        assert_eq!(
            on.note_with(10, addrs[0], addrs[0] + size, &d1, true, true),
            (vec![], 0)
        );
        let (stale, kept) = on.note_with(11, addrs[1], addrs[1] + size, &d2, true, true);
        assert!(stale.is_empty());
        assert_eq!(kept, 1);
        let (stale, kept) = on.note_with(12, addrs[2], addrs[2] + size, &d1, true, true);
        assert!(stale.is_empty());
        assert_eq!(kept, 1);
        let (stale, kept) = on.note_with(13, addrs[3], addrs[3] + size, &d2, true, true);
        assert!(stale.is_empty());
        assert_eq!(kept, 1);

        // Writing an earlier neighbour again (reaches over all three later spans)
        // keeps every packed neighbour intact.
        let (stale, kept) = on.note_with(14, addrs[0], addrs[0] + size, &d1, true, true);
        assert!(stale.is_empty());
        assert_eq!(kept, 3);

        // Sweep claim on another slot for any neighbour is Free (unblocked), never Other.
        let (claim, against, unblocked) = on.claim_with(99, addrs[1], addrs[1] + size, &d2, true);
        assert_eq!((claim, against, unblocked), (Claim::Free, None, true));

        // Levels-on-demand (`next_start`) now sees the packed neighbour 4 KiB on.
        assert_eq!(on.next_start(addrs[0], addrs[0] + size), Some(addrs[1]));
        assert_eq!(on.next_start(addrs[1], addrs[1] + size), Some(addrs[2]));
        assert_eq!(on.next_start(addrs[3], addrs[3] + size), None);
    }

    /// Reproduces `01_sv.log` L27684..27689: a 172 KiB span at `0xb67da3000`
    /// colliding with 4 KiB-packed neighbours at `0xb67da9000..0xb67daf000`.
    /// With `VICTORY_STALE_PACKED=1`, those neighbours are `Claim::Free` (rescued
    /// on sweep) instead of being locked as `Claim::Other` forever.
    #[test]
    fn packed_neighbours_behind_oversized_span_are_not_locked_as_other() {
        let big = desc_with(512, 512, 71);
        let small = desc_with(32, 32, 71);
        let mut spans = Spans::default();
        let big_at = 0xb_67da_3000u64;
        let neigh_at = 0xb_67da_9000u64;
        assert!(
            spans
                .note_with(1, big_at, big_at + 0x2_b000, &big, true, true)
                .0
                .is_empty()
        );

        // Under full-span overlap, the neighbour is permanently locked as Claim::Other.
        assert_eq!(
            spans
                .claim_with(35835, neigh_at, neigh_at + 0x1000, &small, false)
                .0,
            Claim::Other
        );
        // Under head-span rule, it is Claim::Free and recorded as unblocked.
        assert_eq!(
            spans.claim_with(35835, neigh_at, neigh_at + 0x1000, &small, true),
            (Claim::Free, None, true)
        );
    }

    /// Reproduces `01_sv.log` sub-4 KiB linear 2D (`16x8`/`16x7`/`16x6` at
    /// `0x800`/`0x700`/`0x600` spacing) and 1D (`0x100` spacing) packed textures:
    /// intersecting with each span's actual end keeps disjoint sub-4 KiB textures
    /// intact while still evicting genuinely overlapping linear textures.
    #[test]
    fn sub_4k_linear_neighbours_stay_while_true_linear_overlap_evicts() {
        let mut spans = Spans::default();
        let base = 0x7_8d84_7000u64;
        let d8 = desc_with(16, 8, 10);
        let d7 = desc_with(16, 7, 10);
        let d6 = desc_with(16, 6, 10);
        let d1d = desc_with(13, 1, 29);

        // Adjacent linear 2D textures: 2048B, 1792B, 1536B (< HEAD = 4096B).
        assert_eq!(
            spans.note_with(1, base, base + 0x800, &d8, true, true).0,
            []
        );
        assert_eq!(
            spans
                .note_with(2, base + 0x800, base + 0xf00, &d7, true, true)
                .0,
            []
        );
        assert_eq!(
            spans
                .note_with(3, base + 0xf00, base + 0x1500, &d6, true, true)
                .0,
            []
        );
        // Adjacent 256B linear 1D textures.
        assert_eq!(
            spans
                .note_with(4, base + 0x1500, base + 0x1600, &d1d, true, true)
                .0,
            []
        );
        assert_eq!(
            spans
                .note_with(5, base + 0x1600, base + 0x1700, &d1d, true, true)
                .0,
            []
        );

        // Genuine overlap inside a linear texture's bytes still evicts it.
        let mut stale = spans
            .note_with(6, base + 0x700, base + 0x900, &d7, true, true)
            .0;
        stale.sort_unstable();
        assert_eq!(stale, [1, 2]);
        // Unaffected neighbours remain.
        assert_eq!(spans.slots_at(base + 0xf00), [3]);
        assert_eq!(spans.slots_at(base + 0x1500), [4]);
        assert_eq!(spans.slots_at(base + 0x1600), [5]);
    }

    /// True replacements still invalidate stale views under `VICTORY_STALE_PACKED=1`:
    /// same start with a different texture, or another texture starting inside the
    /// first `HEAD` (4 KiB) bytes in either direction, while packed neighbours stay.
    #[test]
    fn true_replacements_within_head_or_same_start_still_evict() {
        let mut spans = Spans::default();
        let at = 0x7_0000_0000u64;
        let tex_a = desc_with(512, 512, 71);
        let tex_b = desc_with(256, 256, 98);
        let tex_c = desc_with(128, 128, 72);

        assert!(
            spans
                .note_with(1, at, at + 0x2_b000, &tex_a, true, true)
                .0
                .is_empty()
        );
        let neigh = at + 2 * HEAD;
        assert!(
            spans
                .note_with(2, neigh, neigh + 0x2_b000, &tex_a, true, true)
                .0
                .is_empty()
        );

        // Same start, same description, smaller mip view: coexists with slot 1.
        assert!(
            spans
                .note_with(3, at, at + HEAD, &tex_a, true, true)
                .0
                .is_empty()
        );
        assert_eq!(spans.slots_at(at), [3, 1]);

        // Same start, different description & length: evicts slots 1 & 3, leaves neighbour 2.
        let mut stale = spans.note_with(4, at, at + 0x1_6000, &tex_b, true, true).0;
        stale.sort_unstable();
        assert_eq!(stale, [1, 3]);
        assert_eq!(spans.slots_at(neigh), [2]);
        assert_eq!(
            spans.claim_with(1, at, at + 0x2_b000, &tex_a, true).0,
            Claim::SameStart
        );

        // New texture starting inside slot 4's first 4 KiB: evicts slot 4, leaves slot 2.
        assert_eq!(
            spans
                .note_with(5, at + 0x800, at + 0x1800, &tex_c, true, true)
                .0,
            [4]
        );
        assert_eq!(spans.slots_at(neigh), [2]);

        // New texture starting just before slot 2 (within 4 KiB): evicts slot 2.
        assert_eq!(
            spans
                .note_with(6, neigh - 0x800, neigh + 0x2000, &tex_b, true, true)
                .0,
            [2]
        );
        // Draw-time (`newer = false`) view clashing within HEAD is left out without evicting.
        assert!(
            spans
                .note_with(7, at + 0x900, at + 0x2900, &tex_a, false, true)
                .0
                .is_empty()
        );
        assert_eq!(spans.slots_at(at + 0x900), [] as [u32; 0]);
        assert_eq!(
            spans.claim_with(7, at + 0x900, at + 0x2900, &tex_a, true).0,
            Claim::Other
        );
    }

    /// `slots_in` and `slots_holding` with packed neighbours name only the neighbour
    /// whose held bytes the range covers, matching levels-on-demand's boundary.
    #[test]
    fn remaps_and_writes_under_packed_neighbours_name_the_right_slot() {
        let mut spans = Spans::default();
        let at = 0x7_0000_0000u64;
        let d = desc_with(512, 512, 71);
        assert!(
            spans
                .note_with(1, at, at + 0x2_b000, &d, true, true)
                .0
                .is_empty()
        );
        assert!(
            spans
                .note_with(2, at + 0x2000, at + 0x2_d000, &d, true, true)
                .0
                .is_empty()
        );
        assert!(
            spans
                .note_with(3, at + 0x6000, at + 0x3_1000, &d, true, true)
                .0
                .is_empty()
        );

        // Inside first neighbour's held bytes.
        assert_eq!(spans.slots_in(at + 0x1000, at + 0x2000), [1]);
        // Inside second neighbour's held bytes (not the first, which ends at +0x2000).
        assert_eq!(spans.slots_in(at + 0x3000, at + 0x4000), [2]);
        // DirectStorage write starting exactly at second neighbour's first byte names only it.
        assert_eq!(spans.slots_holding(at + 0x2000, at + 0x6000), [2]);
        // Whole range covers all three.
        assert_eq!(spans.slots_holding(at, at + 0x1_0000), [1, 2, 3]);
    }
}
