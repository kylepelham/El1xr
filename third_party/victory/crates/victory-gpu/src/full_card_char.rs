//! `VICTORY_FULL_CARD_CHAR=1` (#465, live, off by default): a texture slot a character material
//! or face/skin bake draw read lately (`crate::char_keep`'s book) is made on the card even past the
//! room line (`crate::resource::room`, `VICTORY_TEXTURE_ROOM_PERCENT`), while the card's use stays
//! [`MARGIN`] under the system's budget.
//!
//! Why: on a 16 GB card the texture pass runs past the room line for most of a long session
//! (friend's 4070 Ti SUPER: 12.1 of 13.2 GB, the line at 93 %). The title's streamer re-places a
//! character's skin and clothing maps (another view written into the same heap slot); the new
//! texture needs a new host copy, so the pass refuses it and holds the slot for about four
//! seconds, again and again while the card stays full. Meanwhile the slot goes on showing the
//! texture it showed before (`VICTORY_KEEP_OTHER_VIEWS`): another ped's map, which draws the
//! face, chest and hands dark and speckled while the clothes, already made, look right. The
//! 5090 never reaches the line, so the new copy is made at the next pass. Off: refused as before.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Live: read for every character slot the pass would refuse for room.
pub(crate) static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_FULL_CARD_CHAR");

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Headroom kept under the system's budget for everything else the card makes.
const MARGIN: u64 = 256 << 20;
/// A line at most every this many frames.
const EVERY: u64 = 300;

/// Since the last line: character slots made past the line, refused at the budget, and other
/// slots refused for room as before.
static COUNTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static LAST: AtomicU64 = AtomicU64::new(0);

/// Whether a slot is made past the room line: a character's (`character`), with the switch on,
/// while the card's memory in use (`memory`: budget, used) stays [`MARGIN`] under the budget.
pub(crate) fn open(on: bool, character: bool, memory: Option<[u64; 4]>) -> bool {
    on && character && memory.is_some_and(|[budget, used, ..]| used.saturating_add(MARGIN) < budget)
}

/// The texture pass is about to refuse slot `index` for room at `frame`: whether it goes on with
/// it. Counted, with a line every [`EVERY`] frames.
pub(crate) fn lets(index: u32, frame: u64) -> bool {
    if !on() {
        return false;
    }
    let character = crate::char_keep::noted_at(index, frame);
    let made = open(
        true,
        character,
        crate::host::host().and_then(|h| h.video_memory()),
    );
    COUNTS[if made {
        0
    } else if character {
        1
    } else {
        2
    }]
    .fetch_add(1, Relaxed);
    let last = LAST.load(Relaxed);
    if frame >= last + EVERY && LAST.compare_exchange(last, frame, Relaxed, Relaxed).is_ok() {
        let [made, at_budget, other] = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
        tracing::info!("{}", line(frame, made, at_budget, other));
    }
    made
}

fn line(frame: u64, made: u64, at_budget: u64, other: u64) -> String {
    format!(
        "full card char: frame={frame} made={made} at_budget={at_budget} other_refused={other} \
         (slots refused for room since the last line: character slots made past the room line, \
         character slots refused at the budget, other slots refused as before)"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_characters_slot_under_the_budget_is_made() {
        let gib = 1u64 << 30;
        let room = Some([13 * gib, 12 * gib, 0, 0]);
        assert!(open(true, true, room));
        assert!(!open(false, true, room), "switch off: refused as before");
        assert!(!open(true, false, room), "a world slot: refused as before");
        assert!(
            !open(true, true, Some([13 * gib, 13 * gib - MARGIN, 0, 0])),
            "the margin is kept"
        );
        assert!(!open(true, true, None), "no budget read: refused");
    }

    #[test]
    fn the_line_names_every_count() {
        assert!(
            line(900, 4, 1, 30)
                .starts_with("full card char: frame=900 made=4 at_budget=1 other_refused=30 ")
        );
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_FULL_CARD_CHAR", "1", on, false, true);
    }
}
