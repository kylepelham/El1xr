//! `VICTORY_CHAR_KEEP_STRICT=1` (#115, Lucia's hoodie): a heap slot a character material
//! draw (`crate::material_demand`'s two pixel shaders) or a face/skin bake draw picked by
//! index lately, written with a view of another texture, does not go on showing the texture
//! it showed (`VICTORY_KEEP_OTHER_VIEWS`, on by default, with `VICTORY_KEEP_SHOWN` unset: any
//! texture) unless that is the same texture moved whole: one of the same description whose
//! memory begins and ends with the same 4 KiB (`descriptor/host/keep_shown.rs`). Any other is
//! made null at once and its slot goes to the front of the next texture pass (with
//! `VICTORY_MATERIAL_TEXTURE_DEMAND=1`).
//!
//! Why: in batch 5 `view ages` logs 80-85% of the `KeptOther` slots were textures of the same
//! description placed elsewhere (512x512 or 1024x1024 BC1/BC7, the size of a character's
//! clothing maps), shown for up to 61-86 s while the new one waited in the queue (b5a/b5d/
//! b5v/b5w; 4.7 s at most with `VICTORY_SWEEP_FAST=1` in b5y). The title's streamer hands a
//! freed slot to another ped's map of the same size, so the slot drew the previous ped's
//! jacket on Lucia: four whole different hoodies in one run (`01_jw`, `03_fen`). World
//! slots keep the old behaviour (a building keeps a texture, never black).

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Live: slots noted by character draws, refused stand-ins counted.
pub(crate) static ON: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_CHAR_KEEP_STRICT", |v| u64::from(v == Some("1")));

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// A slot counts as a character's for this many frames after a character draw read it.
const FRAMES: u64 = 1800;
/// Slots remembered at most (a crowded street's peds: a few thousand).
const MOST: usize = 16384;

/// Heap slot -> the last frame a character material or bake draw read it.
static SLOTS: Mutex<Option<HashMap<u32, u64>>> = Mutex::new(None);

/// A character material or bake draw at `frame` reads `slots` by index.
pub(crate) fn note_at(slots: &[u32], frame: u64) {
    if slots.is_empty() {
        return;
    }
    let mut map = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    let map = map.get_or_insert_with(HashMap::new);
    for &s in slots {
        map.insert(s, frame);
    }
    if map.len() > MOST {
        map.retain(|_, f| frame.saturating_sub(*f) < FRAMES);
        if map.len() > MOST {
            map.clear();
        }
    }
}

pub(crate) fn note(slots: &[u32]) {
    note_at(slots, crate::frame::current());
}

/// Whether a character material or bake draw read slot `index` in the last [`FRAMES`]
/// before `frame`.
pub(crate) fn noted_at(index: u32, frame: u64) -> bool {
    SLOTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(&index))
        .is_some_and(|&f| frame.saturating_sub(f) < FRAMES)
}

pub(crate) fn noted(index: u32) -> bool {
    noted_at(index, crate::frame::current())
}

/// Since the last line: character slots written with another texture that kept showing the
/// same texture moved whole, and those made null instead of showing another texture.
static COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static LAST: AtomicU64 = AtomicU64::new(0);
/// A line at most every this many frames.
const EVERY: u64 = 300;

/// A character slot written with another texture: `kept` (the old one is the same texture
/// moved) or made null.
pub(crate) fn counted(kept: bool) {
    COUNTS[usize::from(!kept)].fetch_add(1, Relaxed);
    let now = crate::frame::current();
    let last = LAST.load(Relaxed);
    if now < last + EVERY || LAST.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    let [kept, refused] = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    let slots = SLOTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map_or(0, HashMap::len);
    tracing::info!("{}", line(now, kept, refused, slots));
}

fn line(frame: u64, kept: u64, refused: u64, slots: usize) -> String {
    format!(
        "char keep strict: frame={frame} kept_moved={kept} refused_other={refused} char_slots={slots} \
         (character slots written with another texture since the last line: kept showing the same texture moved, \
         made null instead of showing another texture)"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slot_is_a_characters_for_a_while_after_a_draw_read_it() {
        note_at(&[901_001, 901_002], 1000);
        assert!(noted_at(901_001, 1000));
        assert!(noted_at(901_002, 1000 + FRAMES - 1));
        assert!(!noted_at(901_002, 1000 + FRAMES), "forgotten after FRAMES");
        assert!(!noted_at(901_003, 1000), "never read by a character");
        note_at(&[901_002], 3000);
        assert!(noted_at(901_002, 3000 + 10), "read again: noted again");
        note_at(&[], 5000);
    }

    #[test]
    fn the_line_names_every_count() {
        assert!(line(600, 3, 7, 40).starts_with(
            "char keep strict: frame=600 kept_moved=3 refused_other=7 char_slots=40 "
        ));
    }

    #[test]
    fn the_switch_is_live() {
        assert_eq!(on(), std::env::var_os("VICTORY_CHAR_KEEP_STRICT").is_some_and(|v| v == "1"));
        if std::env::var_os("VICTORY_CHAR_KEEP_STRICT").is_some() {
            return;
        }
        victory_core::settings::set("VICTORY_CHAR_KEEP_STRICT", "1").unwrap();
        let now = on();
        victory_core::settings::set("VICTORY_CHAR_KEEP_STRICT", "").unwrap();
        assert!(now, "a change takes effect while running");
        assert!(!on(), "and clears back to the launch value");
    }
}
