//! (phonescreen, #115, round 21) `VICTORY_RECORD_DUMP=<pixel hash prefix>`
//! (live, off by default, diag only): the material record a bindless
//! textured program reads, and what the host shows at each heap index it
//! names.
//!
//! The diner phone screen is drawn by `PS_Textured_Eight`
//! (`a5d8f39892a63276`). From its DXIL (round 20): the material table is a
//! byte-address buffer at heap slot `(b0[8] + 2688) >> 5`, the record sits
//! at byte `b0[14]` of it, and its words at +0, +4, +16, +20, +24, +32 and
//! +36 are heap indices (low 27 bits). `b0` is the translated shader's user
//! data (root constants), not a title constant buffer: round 11's `ref
//! global` search looked for a constant buffer there and never read the
//! table. Here, for each draw whose pixel program's hash starts with the
//! prefix (8 to 16 hex digits), once a frame per record: its target 0, the
//! `b0` words, the table's slot and memory, the record's first words, and
//! for each index word the slot, the host state and the view's resource
//! (`record dump:`). `VICTORY_RECORD_DUMP_FRAMES` limits it to a window
//! (as `VICTORY_PIXEL_WATCH_FRAMES`).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use victory_core::settings::Live;

static DUMP: Live = Live::new("VICTORY_RECORD_DUMP", |v| {
    parse_prefix(v.map(str::trim).unwrap_or(""))
});

static WINDOW: Live = Live::new("VICTORY_RECORD_DUMP_FRAMES", |v| {
    crate::pixel_watch::pack_window(crate::pixel_watch::parse_window(v))
});

/// Lines of one frame at most.
const MOST_FRAME_LINES: usize = 48;
/// Lines of a run at most.
const MOST_LINES: u32 = 6000;
/// The `b0` dword whose heap byte offset, plus [`TABLE_OFFSET`], names the
/// material table's slot.
pub(crate) const TABLE_DWORD: usize = 8;
/// Bytes added to `b0[TABLE_DWORD]` before `>> 5`.
pub(crate) const TABLE_OFFSET: u32 = 2688;
/// The `b0` dword holding the record's byte offset in the table.
pub(crate) const RECORD_DWORD: usize = 14;
/// The record's bytes that hold heap indices.
pub(crate) const INDEX_OFFSETS: [u64; 7] = [0, 4, 16, 20, 24, 32, 36];
/// Record bytes logged.
pub(crate) const RECORD_BYTES: u64 = 64;
/// The bits of a record word that name a heap slot.
pub(crate) const INDEX_BITS: u32 = 0x07ff_ffff;

static FRAME: Mutex<(u64, Vec<u64>)> = Mutex::new((u64::MAX, Vec::new()));
static LINES: AtomicU32 = AtomicU32::new(0);

/// `<hex>` of 8 to 16 digits: the prefix's first 8 digits, with bit 32 set
/// (0: off).
fn parse_prefix(v: &str) -> u64 {
    if !(8..=16).contains(&v.len()) {
        return 0;
    }
    u32::from_str_radix(&v[..8], 16).map_or(0, |p| 1 << 32 | u64::from(p))
}

/// Whether the switch is on.
pub(crate) fn on() -> bool {
    DUMP.get() != 0
}

/// Whether a pixel program of this hash is dumped.
pub(crate) fn watched(hash: &str) -> bool {
    let v = DUMP.get();
    v != 0 && hash.get(..8).and_then(|h| u32::from_str_radix(h, 16).ok()) == Some(v as u32)
}

/// Whether `frame` (at `secs` into the run) is inside the window.
fn in_window(frame: u64, secs: impl FnOnce() -> u64) -> bool {
    use crate::pixel_watch::Window;
    match crate::pixel_watch::unpack_window(WINDOW.get()) {
        Window::All => true,
        w @ Window::Frames { .. } => crate::pixel_watch::frame_in_window(frame, 0, 1, w),
        w @ Window::Seconds { .. } => crate::pixel_watch::frame_in_window(frame, secs(), 1, w),
    }
}

/// Whether record `key` gets its line this frame (once per frame and
/// record, within the caps).
pub(crate) fn first_this_frame(frame: u64, key: u64) -> bool {
    if !in_window(frame, || {
        victory_core::settings::started().elapsed().as_secs()
    }) {
        return false;
    }
    let mut f = FRAME.lock().unwrap_or_else(|p| p.into_inner());
    if f.0 != frame {
        *f = (frame, Vec::new());
    }
    if f.1.contains(&key) || f.1.len() >= MOST_FRAME_LINES {
        return false;
    }
    if LINES.fetch_add(1, Ordering::Relaxed) >= MOST_LINES {
        return false;
    }
    f.1.push(key);
    true
}

/// The material table's heap slot for `b0` words, if they reach it.
pub(crate) fn table_slot(b0: &[u32]) -> Option<u32> {
    b0.get(TABLE_DWORD)
        .map(|&w| w.wrapping_add(TABLE_OFFSET) >> 5)
}

/// The heap indices of a record's words (`words` read from its start):
/// (byte offset, raw word, index).
pub(crate) fn indices(words: &[u32]) -> Vec<(u64, u32, u32)> {
    INDEX_OFFSETS
        .iter()
        .filter_map(|&o| words.get((o / 4) as usize).map(|&w| (o, w, w & INDEX_BITS)))
        .collect()
}

/// Frames between two scans of the material table.
const SCAN_EVERY: u64 = 8;
/// Bytes read from the table at a time.
const CHUNK: u64 = 4 << 20;
/// Hits kept from a scan.
const MOST_HITS: usize = 32;
/// Bytes of a forward material record (round 11: record `id` at `id * 512`).
pub(crate) const RECORD_SPAN: u64 = 512;

/// The frame of the last scan and its hits: (buffer start, byte offset,
/// word) of words naming a found slot.
static TABLE: Mutex<(u64, Vec<(u64, u64, u32)>)> = Mutex::new((u64::MAX, Vec::new()));

/// Offsets of the words in `words` (read from table byte `base`) whose
/// index bits name one of `slots`, at most `room`: (byte offset, word).
pub(crate) fn naming(words: &[u32], base: u64, slots: &[u32], room: usize) -> Vec<(u64, u32)> {
    words
        .iter()
        .enumerate()
        .filter(|&(_, &w)| w != 0 && slots.contains(&(w & INDEX_BITS)))
        .take(room)
        .map(|(i, &w)| (base + 4 * i as u64, w))
        .collect()
}

/// Whether a scan is due this frame ([`SCAN_EVERY`]).
pub(crate) fn scan_due(frame: u64) -> bool {
    let mut t = TABLE.lock().unwrap_or_else(|p| p.into_inner());
    if t.0 != u64::MAX && frame < t.0 + SCAN_EVERY {
        return false;
    }
    t.0 = frame;
    true
}

/// (with `VICTORY_HEAP_FIND`) The buffers `tables` (start, bytes) read
/// whole for words naming one of `slots`; logs the hits.
pub(crate) fn scan(frame: u64, tables: &[(u64, u64)], slots: &[u32]) {
    let mut hits: Vec<(u64, u64, u32)> = Vec::new();
    for &(start, len) in tables {
        let mut off = 0;
        while off < len && hits.len() < MOST_HITS {
            let n = CHUNK.min(len - off);
            if let Some(words) = crate::heap_find::entry::read_words(start + off, n) {
                let room = MOST_HITS - hits.len();
                hits.extend(naming(&words, off, slots, room).into_iter().map(|(o, w)| (start, o, w)));
            }
            off += n;
        }
    }
    let around: Vec<String> = hits
        .iter()
        .take(4)
        .map(|&(b, o, _)| {
            let from = o.saturating_sub(64);
            let w = crate::heap_find::entry::read_words(b + from, 128).unwrap_or_default();
            format!("{b:#x}+{o:#x}: from +{from:#x} {w:08x?}")
        })
        .collect();
    let sizes: Vec<String> = tables.iter().map(|(s, l)| format!("{s:#x}+{l:#x}")).collect();
    tracing::warn!(
        frame,
        tables = sizes.join(" "),
        slots = format_args!("{slots:?}"),
        hits = format_args!("{hits:x?}"),
        around = around.join(" | "),
        "record dump: table scan"
    );
    TABLE.lock().unwrap_or_else(|p| p.into_inner()).1 = hits;
}

/// A root-constant word of a bind that points at a record holding a hit:
/// (word index, word, hit offset, how).
pub(crate) fn reader(words: &[u32]) -> Option<(usize, u32, u64, u64, &'static str)> {
    let t = TABLE.lock().unwrap_or_else(|p| p.into_inner());
    let offs: Vec<(u64, u32)> = t.1.iter().map(|&(_, o, w)| (o, w)).collect();
    let (i, w, h, how) = pointing(words, &offs)?;
    let start = t.1.iter().find(|&&(_, o, _)| o == h).map_or(0, |&(b, _, _)| b);
    Some((i, w, start, h, how))
}

/// As [`reader`], against `hits`.
pub(crate) fn pointing(words: &[u32], hits: &[(u64, u32)]) -> Option<(usize, u32, u64, &'static str)> {
    for (i, &w) in words.iter().enumerate() {
        if w == 0 {
            continue;
        }
        for &(h, _) in hits {
            let b = u64::from(w);
            if b <= h && h - b < RECORD_SPAN {
                return Some((i, w, h, "byte offset"));
            }
            if b * RECORD_SPAN <= h && h < (b + 1) * RECORD_SPAN {
                return Some((i, w, h, "record id"));
            }
        }
    }
    None
}

/// Whether a frame is in the window.
pub(crate) fn window(frame: u64) -> bool {
    in_window(frame, || victory_core::settings::started().elapsed().as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hits_name_found_slots_and_readers_point_at_their_record() {
        let words = [0, 82_462, 0xf800_0000 | 82_462, 5, 82_463];
        assert_eq!(naming(&words, 0x100, &[82_462], 8), vec![(0x104, 82_462), (0x108, 0xf800_0000 | 82_462)]);
        assert_eq!(naming(&words, 0, &[82_462], 1).len(), 1);
        let hits = [(0x370_cc88u64, 82_462u32)];
        assert_eq!(pointing(&[0, 0x370_cc80], &hits), Some((1, 0x370_cc80, 0x370_cc88, "byte offset")));
        assert_eq!(pointing(&[0x370_cc88 / 512], &hits), Some((0, 0x370_cc88 / 512, 0x370_cc88, "record id")));
        assert_eq!(pointing(&[0x370_cc90], &hits), None, "past the hit");
        assert_eq!(pointing(&[0], &hits), None);
    }

    #[test]
    fn prefixes_parse() {
        assert_eq!(parse_prefix("a5d8f398"), 1 << 32 | 0xa5d8_f398);
        assert_eq!(parse_prefix("a5d8f39892a63276"), 1 << 32 | 0xa5d8_f398);
        assert_eq!(parse_prefix("a5d8"), 0);
        assert_eq!(parse_prefix("zzzzzzzz"), 0);
        assert_eq!(parse_prefix(""), 0);
    }

    /// Round 20's DXIL: table at `(b0[8] + 2688) >> 5`, indices at the
    /// record's +0/4/16/20/24/32/36 with bits 27-31 dropped.
    #[test]
    fn the_table_and_indices_follow_the_shader() {
        let mut b0 = vec![0u32; 16];
        b0[8] = 32 * 1000;
        assert_eq!(table_slot(&b0), Some(1084));
        assert_eq!(table_slot(&b0[..4]), None);
        let mut rec = vec![0u32; 16];
        rec[0] = 0xf800_0000 | 80_548;
        rec[6] = 12;
        let got = indices(&rec);
        assert_eq!(got.len(), 7);
        assert_eq!(got[0], (0, 0xf800_0000 | 80_548, 80_548));
        assert_eq!(got[4], (24, 12, 12));
        assert_eq!(indices(&rec[..2]).len(), 2);
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_RECORD_DUMP", "a5d8f398", on, false, true);
    }
}
