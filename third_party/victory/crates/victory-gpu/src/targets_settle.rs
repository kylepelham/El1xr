//! (El1xr, smallcard #360) `VICTORY_CARD_ROOM_FOR_TARGETS_SETTLE_MS=<ms>` (restart, off by
//! default): the room the texture queue keeps for render targets not made yet
//! (`crate::resource::targets_room_kept`, 3,072 MB as a Series X, 1,536 as a Series S) is given
//! up once the targets hold a world's worth (a quarter of that room, at most 1 GiB) and have not
//! grown by [`GROWTH`] or more for `ms`. The room is sized for the Series X's 4K targets
//! (2,800 to 3,100 MB); where the world's targets settle lower, what they never take stays
//! counted as used for the whole run: on a 14 GB budget that is the texture queue refused with
//! a gigabyte or more of the card free, textures black or late. Targets that grow again (a
//! resolution change) get the room back until they settle again.
//!
//! Source: trustno1-coder/VIctory-NVIDIA PR #1179 (the target reserve settling at a quarter of
//! it, 8 GB cards with 1,185 to 1,450 MB of world targets) and readmet3xt-lab/foxhound
//! `21b040da` (`VICTORY_CARD_ROOM_FOR_TARGETS_SETTLE_MS`), redone for this tree.
//! GPL-3.0-or-later.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

/// Growth of the targets that counts as growing: less (one more small target) does not start
/// the wait again.
const GROWTH: u64 = 64 << 20;

fn settle_ms() -> Option<u64> {
    static MS: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *MS.get_or_init(|| {
        std::env::var("VICTORY_CARD_ROOM_FOR_TARGETS_SETTLE_MS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&ms| ms > 0)
    })
}

/// The targets' bytes a world has: a quarter of the room `most`, at most 1 GiB (above the
/// 652 MB of the menus).
fn world_floor(most: u64) -> u64 {
    (most / 4).min(1 << 30)
}

/// What is kept of `most` for targets holding `targets` bytes that have not grown for
/// `still_ms`, with the settle time `settle` (`None`: always kept, as before).
fn kept_with(most: u64, targets: u64, still_ms: u64, settle: Option<u64>) -> u64 {
    match settle {
        Some(settle) if targets >= world_floor(most) && still_ms >= settle => 0,
        _ => most.saturating_sub(targets),
    }
}

/// Tracks the largest `targets` seen and when they last grew by [`GROWTH`]: `(largest, at)`,
/// updated for a look at `now`, and how long they have been still.
fn still_for(seen: &[AtomicU64; 2], targets: u64, now: u64) -> u64 {
    let largest = seen[0].load(Relaxed);
    if targets >= largest.saturating_add(GROWTH) || seen[1].load(Relaxed) == 0 {
        seen[0].store(targets, Relaxed);
        seen[1].store(now.max(1), Relaxed);
        return 0;
    }
    if targets > largest {
        seen[0].store(targets, Relaxed);
    }
    now.saturating_sub(seen[1].load(Relaxed))
}

/// What `crate::resource::targets_room_kept` keeps of `most` with targets holding `targets`.
pub(crate) fn kept(most: u64, targets: u64) -> u64 {
    let Some(settle) = settle_ms() else {
        return most.saturating_sub(targets);
    };
    static SEEN: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    static SETTLED: AtomicBool = AtomicBool::new(false);
    let still = still_for(&SEEN, targets, crate::host::now_ms());
    let kept = kept_with(most, targets, still, Some(settle));
    let settled = kept == 0 && targets < most;
    if SETTLED.swap(settled, Relaxed) != settled {
        tracing::info!(
            "targets settle: the room kept for render targets not made yet is {} ({} MB of targets, still for {} ms, room {} MB, VICTORY_CARD_ROOM_FOR_TARGETS_SETTLE_MS={})",
            if settled { "given up" } else { "kept again" },
            targets >> 20,
            still,
            most >> 20,
            settle
        );
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    #[test]
    fn the_room_is_kept_until_world_targets_settle() {
        let most = 3072 * MIB;
        let settle = Some(20_000);
        // Off: kept, however long.
        assert_eq!(kept_with(most, 2000 * MIB, 600_000, None), 1072 * MIB);
        // The menus' targets: kept, however long.
        assert_eq!(kept_with(most, 652 * MIB, 300_000, settle), 2420 * MIB);
        // World targets that settle low (1,440p, an 8 GB card's 1,185 MB): given up.
        assert_eq!(kept_with(most, 1185 * MIB, 25_000, settle), 0);
        // The world's first frames: still growing.
        assert_eq!(kept_with(most, 2083 * MIB, 5_000, settle), 989 * MIB);
        // A Series S room of 1,536 MB: a world from 384 MB.
        assert_eq!(world_floor(1536 * MIB), 384 * MIB);
        assert_eq!(world_floor(8192 * MIB), 1024 * MIB);
    }

    #[test]
    fn only_real_growth_starts_the_wait_again() {
        let seen = [AtomicU64::new(0), AtomicU64::new(0)];
        assert_eq!(still_for(&seen, 652 * MIB, 1_000), 0);
        assert_eq!(
            still_for(&seen, 1800 * MIB, 2_000),
            0,
            "the world's targets"
        );
        assert_eq!(
            still_for(&seen, 1830 * MIB, 12_000),
            10_000,
            "a small target more"
        );
        assert_eq!(still_for(&seen, 1700 * MIB, 22_000), 20_000, "fewer");
        assert_eq!(
            still_for(&seen, 1900 * MIB, 23_000),
            0,
            "64 MB past the largest"
        );
        assert_eq!(still_for(&seen, 1900 * MIB, 43_000), 20_000);
    }
}
