//! (lowmem #463) `VICTORY_TEXTURE_SHRINK=1` (restart, off by default; needs
//! `VICTORY_LEVELS_ON_DEMAND=1`): on a card near full, host copies made level by level get the
//! card's memory for their small levels only, where they got none: blurred where they were
//! black (skin, walls, tyres on a 16 GB card).
//!
//! By how much of the card's budget is in use as `resource::room` counts it (used plus what is
//! kept for card copies and first-frame targets), against the line textures are refused at
//! (`VICTORY_TEXTURE_ROOM_PERCENT`, `line`):
//! - from five points under the line, levels of more than [`HALF`] tiles (1 MiB: a 1024x1024
//!   level of one byte a texel) get none;
//! - from the line on, levels of more than [`QUARTER`] tiles (256 KiB) get none, and new
//!   textures are made anyway while the card is under [`HARD`] percent of its budget (they were
//!   refused: black until the card had room);
//! - three points lower than where it shrank, it grows back. The levels left without memory
//!   are uploaded again then (`texture_slots_waiting`), not while it is shrunk.
//!
//! Concept from WalkEmDownTony223/VIctory-NVIDIA-8GB e7871816 (GPL-3.0: shrink from five
//! points under the refusal line, quarter at it, grow back three points lower), carried here to
//! levels on demand by tiles a level rather than a side cap at creation.
//! Line: `texture shrink:`.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

/// Tiles (64 KiB) of the largest level given while half shrunk, and while quarter shrunk.
pub(crate) const HALF: u32 = 16;
pub(crate) const QUARTER: u32 = 4;
/// Percent of the budget past which no new texture is let through.
const HARD: u64 = 96;

/// The level cap now: 0 none, else the most tiles a level given may have.
static CAP: AtomicU32 = AtomicU32::new(0);
/// The tenth of a second the cap was last judged in, and the percent then.
static JUDGED: AtomicU64 = AtomicU64::new(0);
static PERCENT: AtomicU64 = AtomicU64::new(0);

/// `VICTORY_TEXTURE_SHRINK=1` with levels on demand, read once.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let set = |name: &str| victory_core::settings::get(name).is_some_and(|v| v.trim() == "1");
        set("VICTORY_TEXTURE_SHRINK") && set("VICTORY_LEVELS_ON_DEMAND")
    })
}

/// The cap for `percent` of the budget in use, refusals from `line`, the cap `before`.
pub(crate) fn cap_for(percent: u64, line: u64, before: u32) -> u32 {
    let under = |points: u64| line.saturating_sub(points);
    let quarter = percent >= line || (before == QUARTER && percent >= under(3));
    let half = percent >= under(5) || (before != 0 && percent >= under(8));
    if quarter {
        QUARTER
    } else if half {
        HALF
    } else {
        0
    }
}

/// Judges the cap again, at most every tenth of a second: `percent_now` gives the percent of
/// the budget in use and the refusal line.
fn judge(percent_now: impl FnOnce() -> Option<(u64, u64)>) -> u32 {
    let tenth = crate::host::now_ms() / 100 + 1;
    let before = CAP.load(Relaxed);
    if JUDGED.swap(tenth, Relaxed) == tenth {
        return before;
    }
    let Some((percent, line)) = percent_now() else {
        return before;
    };
    PERCENT.store(percent, Relaxed);
    let cap = cap_for(percent, line, before);
    if cap != before {
        CAP.store(cap, Relaxed);
        static SAID: AtomicU64 = AtomicU64::new(0);
        let n = SAID.fetch_add(1, Relaxed) + 1;
        if n <= 12 || n.is_power_of_two() {
            tracing::info!(
                most_tiles = cap,
                percent,
                line,
                changes = n,
                "texture shrink: levels larger than this get no card memory from here on (0: none shrunk)"
            );
        }
    }
    cap
}

/// The level cap now (0: none), judged by the card's budget.
pub(crate) fn cap() -> u32 {
    if !on() {
        return 0;
    }
    judge(crate::resource::room_percent_now)
}

/// Whether a texture the full card refuses is made anyway (its levels then get memory up to
/// the cap): shrunk to a quarter and the card under [`HARD`] percent.
pub(crate) fn lets_new() -> bool {
    cap() == QUARTER && PERCENT.load(Relaxed) < HARD && {
        LET.fetch_add(1, Relaxed);
        true
    }
}

/// Whether the card is under [`HARD`] percent of its budget (last judged).
pub(crate) fn under_hard() -> bool {
    PERCENT.load(Relaxed) < HARD
}

/// Whether the levels left waiting may be uploaded again (nothing shrunk now).
pub(crate) fn grown() -> bool {
    cap() == 0
}

/// New textures let through while the card was full; levels kept from their tiles.
static LET: AtomicU64 = AtomicU64::new(0);
static KEPT: AtomicU64 = AtomicU64::new(0);

/// Of `levels`, the ones a level of `standard[level]` tiles may be given under `cap`; the
/// packed levels (from `standard.len()` on) always.
pub(crate) fn allowed(standard: &[u32], levels: u32, cap: u32) -> u32 {
    if cap == 0 {
        return levels;
    }
    let mut out = levels;
    for (level, &tiles) in standard.iter().enumerate().take(32) {
        if tiles > cap {
            out &= !(1 << level);
        }
    }
    if out != levels {
        KEPT.fetch_add(u64::from((levels & !out).count_ones()), Relaxed);
    }
    out
}

/// For the commit line: (new textures let through, levels kept from tiles, cap, percent).
pub(crate) fn summary() -> Option<String> {
    on().then(|| {
        format!(
            "texture shrink: cap {} tiles, {}% of budget, {} new textures let through a full card, {} levels kept small",
            CAP.load(Relaxed),
            PERCENT.load(Relaxed),
            LET.load(Relaxed),
            KEPT.load(Relaxed)
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_shrink_before_the_line_and_grow_back_three_points_lower() {
        assert_eq!(cap_for(50, 93, 0), 0);
        assert_eq!(cap_for(87, 93, 0), 0);
        assert_eq!(cap_for(88, 93, 0), HALF);
        assert_eq!(cap_for(92, 93, HALF), HALF);
        assert_eq!(cap_for(93, 93, HALF), QUARTER);
        assert_eq!(cap_for(91, 93, QUARTER), QUARTER);
        assert_eq!(cap_for(89, 93, QUARTER), HALF);
        assert_eq!(cap_for(86, 93, HALF), HALF);
        assert_eq!(cap_for(84, 93, HALF), 0);
        assert_eq!(cap_for(100, 93, 0), QUARTER);
    }

    #[test]
    fn only_levels_past_the_cap_are_kept_and_packed_ones_never() {
        // 4096 (256 tiles), 2048 (64), 1024 (16), 512 (4), 256 (1), then 3 packed levels.
        let standard = [256, 64, 16, 4, 1];
        let all = 0xff;
        assert_eq!(allowed(&standard, all, 0), all);
        assert_eq!(allowed(&standard, all, HALF), 0b1111_1100);
        assert_eq!(allowed(&standard, all, QUARTER), 0b1111_1000);
        assert_eq!(allowed(&standard, 0b1000_0001, QUARTER), 0b1000_0000);
    }
}
