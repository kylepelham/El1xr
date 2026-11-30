//! (`VICTORY_TILES_SHOW_WHOLE=1`, #465, Live, off by default) With levels on demand, the first
//! level a view of a texture may show ([`super::Tiled::first_shown`]) is the first from which
//! every later level is named (held by the title or written by the card), has tiles and was
//! written since they were given: a view shows a level and every smaller one, so a level
//! without tiles among them is read as zeros, and one given ahead and not yet written as what
//! the tiles' last owner left (another texture's bytes).
//!
//! Off, the first named level with written tiles is shown, whatever the smaller ones hold. On
//! a card with room every named level gets its tiles at once, so the two agree. On a full card
//! (`take` finds a hole for one level, the heap for the next is refused) a level in the middle,
//! or the packed tail, stays without tiles; characters at some distance then sample zeros
//! there: dark, speckled skin and blotched materials, while what is near (level 0) and what was
//! made earlier look right. With the switch the view starts after the gap: blurrier until the
//! gap gets its tiles, never zeros. Counted: `tiles show whole:` lines.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub(crate) static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_TILES_SHOW_WHOLE");

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Views moved past a gap: how many, and how many levels they skipped in all.
static MOVED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// A line at the first and then every this many.
const EVERY: u64 = 500;

/// The first level a view may show of `levels` levels, `ready(level)` saying whether a level
/// is named, has tiles and was written: the old rule (`whole` false) takes the first ready
/// level; the whole rule the first of the ready levels that run on to the last. `u32::MAX`:
/// none.
pub(crate) fn first(levels: u32, whole: bool, ready: impl Fn(u32) -> bool) -> u32 {
    if !whole {
        return (0..levels).find(|&l| ready(l)).unwrap_or(u32::MAX);
    }
    let mut first = u32::MAX;
    for level in (0..levels).rev() {
        if !ready(level) {
            break;
        }
        first = level;
    }
    first
}

/// The view would have shown from `old` and shows from `new` (the whole rule): counted, with a
/// line now and then.
pub(crate) fn note(old: u32, new: u32) {
    if old == new {
        return;
    }
    let skipped = if new == u32::MAX {
        1
    } else {
        u64::from(new.saturating_sub(old))
    };
    let n = MOVED[0].fetch_add(1, Relaxed) + 1;
    let levels = MOVED[1].fetch_add(skipped, Relaxed) + skipped;
    if n == 1 || n.is_multiple_of(EVERY) {
        tracing::info!("{}", line(n, levels));
    }
}

fn line(views: u64, levels: u64) -> String {
    format!(
        "tiles show whole: {views} views kept off a gap so far ({levels} levels skipped; a smaller level \
         had no tiles or unwritten ones)"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready_of(bits: u32) -> impl Fn(u32) -> bool {
        move |l| bits & (1 << l) != 0
    }

    #[test]
    fn a_gap_moves_the_view_past_it() {
        // Levels 0, 2, 3 ready; level 1 (no tiles on a full card) not.
        assert_eq!(
            first(4, false, ready_of(0b1101)),
            0,
            "old rule: shows level 1's zeros"
        );
        assert_eq!(first(4, true, ready_of(0b1101)), 2);
    }

    #[test]
    fn a_missing_tail_shows_nothing() {
        assert_eq!(first(4, true, ready_of(0b0111)), u32::MAX);
        assert_eq!(first(4, false, ready_of(0b0111)), 0);
    }

    #[test]
    fn whole_runs_agree_with_the_old_rule() {
        for bits in [0b1111u32, 0b1110, 0b1100, 0b1000, 0] {
            assert_eq!(
                first(4, true, ready_of(bits)),
                first(4, false, ready_of(bits)),
                "{bits:#b}"
            );
        }
    }

    /// On a texture's own book: level 1 held without tiles (a full card), level 2 given ahead
    /// and not written yet.
    #[test]
    fn a_textures_gap_and_unwritten_level_are_never_shown() {
        use super::super::{Given, STATS, TILE, Tiled};
        use std::sync::Mutex;
        use std::sync::atomic::AtomicU32;
        STATS[0].fetch_add(1, Relaxed);
        STATS[1].fetch_add(4 * TILE, Relaxed);
        let tiled = Tiled {
            standard: vec![1, 1, 1, 1],
            packed: 0,
            levels: 4,
            full: 4 * TILE,
            given: Mutex::new(Given { levels: vec![true, false, true, true], packed: false, runs: Vec::new(), fresh: 0 }),
            shown: AtomicU32::new(u32::MAX),
            held: AtomicU32::new(0),
            card: AtomicU32::new(0),
            claimed: AtomicU32::new(0),
        };
        let all = 0b1111;
        let given = tiled.given.lock().unwrap();
        assert_eq!(tiled.shown_by(&given, all, false), 0, "off: level 1's zeros are shown");
        assert_eq!(tiled.shown_by(&given, all, true), 2);
        drop(given);
        tiled.given.lock().unwrap().fresh = 1 << 2;
        let given = tiled.given.lock().unwrap();
        assert_eq!(tiled.shown_by(&given, all, true), 3, "a level given ahead, not written: not shown");
        assert_eq!(tiled.shown_by(&given, 0b0111, true), u32::MAX, "the last level not named: nothing");
    }

    #[test]
    fn the_line_says_what_it_counts() {
        assert!(
            line(2, 3)
                .starts_with("tiles show whole: 2 views kept off a gap so far (3 levels skipped")
        );
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_TILES_SHOW_WHOLE", "1", on, false, true);
    }
}
