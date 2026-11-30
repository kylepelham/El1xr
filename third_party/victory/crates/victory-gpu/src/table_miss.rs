//! (tablereuse, #434) `VICTORY_TABLE_MISS_DIAG=1` (restart; diag, off unless `1`): why a bind's
//! fresh descriptor table is made rather than found (`draw::State::tables`). perfaudit (#422):
//! 7,800 of 13,100 fresh tables a frame are made (53,700 slots, 61 ms of title-thread CPU in the
//! prison), although a list already finds the tables it made itself. One line a second:
//! `fresh tables made per frame, why (VICTORY_TABLE_MISS_DIAG=1): ...` with each made table put
//! under the first reason that fits:
//! - its constant snapshots moved: this list made the same table, but a title write since
//!   (`HostList::cbv_epoch`) makes its constant buffer copies stale;
//! - made in another list this frame / in an earlier frame (the same records, any list);
//! - the same views, other constant buffers: a table with the same records but its constant
//!   buffer views was seen lately;
//! - the same place, other views: a table at this address and length held other records lately;
//! - new.
//!
//! Then what the made tables hold: slots of constant buffer views, of table entries, of placed
//! memory, empty; and how many held no constant buffer view (made afresh for another reason).
//! A second line: of the made tables' table entries and placed views, how many records were
//! made before in this frame, in an earlier frame, or never (the most a cache of views by
//! record across lists could find).
//! The diag keeps every table's records in one locked map: it slows binding, so do not time it.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The switch, read once.
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TABLE_MISS_DIAG").is_some_and(|v| v == "1"))
}

/// Frames a table's note is kept after it was last seen.
const KEEP_FRAMES: u64 = 2;

/// A table's key in `State::fresh_tables` (address or 0, slot count, contents).
pub(crate) type Key = (u64, u32, u64);

#[derive(Default)]
struct Notes {
    frame: u64,
    /// Key to (frame last seen, list).
    keys: HashMap<Key, (u64, usize)>,
    /// (slot count, records but constant buffers) to (frame, contents hash).
    shapes: HashMap<(u32, u64), (u64, u64)>,
    /// (address, slot count) to (frame, contents hash).
    places: HashMap<(u64, u32), (u64, u64)>,
    /// Records of made tables' table entries and placed views to the frame last made.
    records: HashMap<[u32; 3], u64>,
}

static NOTES: Mutex<Option<Notes>> = Mutex::new(None);

/// What was noted of a table before this bind looked at it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Seen {
    frame: u64,
    list: usize,
    key: Option<(u64, usize)>,
    shape: Option<u64>,
    place: Option<u64>,
    contents: u64,
}

/// Reasons, in the order they are tried; then slot kinds; then tables without a constant view.
const WHY: usize = 6;
static COUNTS: [AtomicU64; WHY + 5] = [const { AtomicU64::new(0) }; WHY + 5];
const NAMES: [&str; WHY] = [
    "its constant snapshots moved",
    "made in another list this frame",
    "made in an earlier frame",
    "the same views, other constant buffers",
    "the same place, other views",
    "new",
];

/// Made tables' records of table entries, then of placed views: made before in this frame,
/// in an earlier frame, new.
static RECORDS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// A hash of the records of `[table, table + n * 32)` with every constant buffer view's
/// record left out (its place counted).
///
/// # Safety
/// `[table, table + n * 32)` is readable title memory.
unsafe fn shape_hash(table: u64, n: u32) -> u64 {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let mut hash = u64::from(n).wrapping_mul(K);
    for k in 0..n {
        let record = crate::descriptor::record_at(table + u64::from(k) * 32);
        let mixed = if crate::descriptor::record_kind(record) == 2 {
            0xc0c0_c0c0
        } else {
            u64::from(record[0]) ^ u64::from(record[1]) << 32 ^ u64::from(record[2]).wrapping_mul(K)
        };
        hash = (hash.rotate_left(5) ^ mixed).wrapping_mul(K);
    }
    hash
}

/// Notes the table `key` (at `table`, `n` slots) a bind of `list` asks for, and returns what
/// was noted of it before.
///
/// # Safety
/// `[table, table + n * 32)` is readable title memory.
pub(crate) unsafe fn look(key: Key, list: usize, table: u64, n: u32) -> Seen {
    // SAFETY: as the caller says.
    let shape = unsafe { shape_hash(table, n) };
    let frame = crate::queue::presented();
    let mut guard = NOTES.lock().unwrap_or_else(|e| e.into_inner());
    let notes = guard.get_or_insert_with(Notes::default);
    look_in(notes, frame, key, list, table, n, shape)
}

fn look_in(
    notes: &mut Notes,
    frame: u64,
    key: Key,
    list: usize,
    table: u64,
    n: u32,
    shape: u64,
) -> Seen {
    if frame != notes.frame {
        notes.frame = frame;
        let old = |f: u64| f + KEEP_FRAMES < frame;
        notes.keys.retain(|_, (f, _)| !old(*f));
        notes.shapes.retain(|_, (f, _)| !old(*f));
        notes.places.retain(|_, (f, _)| !old(*f));
        notes.records.retain(|_, f| !old(*f));
    }
    let contents = key.2;
    Seen {
        frame,
        list,
        key: notes.keys.insert(key, (frame, list)),
        shape: notes
            .shapes
            .insert((n, shape), (frame, contents))
            .map(|(_, c)| c),
        place: notes
            .places
            .insert((table, n), (frame, contents))
            .map(|(_, c)| c),
        contents,
    }
}

/// The reason a table noted as `seen` was made ([`NAMES`]); `moved`: this list had made it
/// with constant snapshots now stale.
fn why(seen: &Seen, moved: bool) -> usize {
    if moved {
        return 0;
    }
    match seen.key {
        Some((frame, list)) if frame == seen.frame && list != seen.list => return 1,
        Some((frame, _)) if frame < seen.frame => return 2,
        // (The same list this frame: it gave its tables back at a cut or a reset.)
        Some(_) => return 1,
        None => {}
    }
    if seen.shape.is_some_and(|c| c != seen.contents) {
        return 3;
    }
    if seen.place.is_some_and(|c| c != seen.contents) {
        return 4;
    }
    5
}

/// 0 made before in this frame, 1 in an earlier frame, 2 new.
fn age(before: Option<u64>, frame: u64) -> usize {
    match before {
        Some(f) if f == frame => 0,
        Some(_) => 1,
        None => 2,
    }
}

/// A table noted as `seen` was made: its reason and its slots are counted.
///
/// # Safety
/// `[table, table + n * 32)` is readable title memory.
pub(crate) unsafe fn made(seen: &Seen, moved: bool, table: u64, n: u32) {
    COUNTS[why(seen, moved)].fetch_add(1, Relaxed);
    let mut kinds = [0u64; 4];
    let mut ages = [0u64; 6];
    {
        let mut guard = NOTES.lock().unwrap_or_else(|e| e.into_inner());
        let notes = guard.get_or_insert_with(Notes::default);
        for k in 0..n {
            let record = crate::descriptor::record_at(table + u64::from(k) * 32);
            let kind = crate::descriptor::record_kind(record);
            kinds[usize::from(kind)] += 1;
            if kind == 1 || kind == 3 {
                let base = if kind == 1 { 0 } else { 3 };
                ages[base + age(notes.records.insert(record, seen.frame), seen.frame)] += 1;
            }
        }
    }
    for (count, n) in RECORDS.iter().zip(ages) {
        count.fetch_add(n, Relaxed);
    }
    // (Empty, entry, constant, placed) to constant, entry, placed, empty.
    COUNTS[WHY].fetch_add(kinds[2], Relaxed);
    COUNTS[WHY + 1].fetch_add(kinds[1], Relaxed);
    COUNTS[WHY + 2].fetch_add(kinds[3], Relaxed);
    COUNTS[WHY + 3].fetch_add(kinds[0], Relaxed);
    if kinds[2] == 0 {
        COUNTS[WHY + 4].fetch_add(1, Relaxed);
    }
}

fn text(c: &[f64; WHY + 5]) -> String {
    let reasons: Vec<String> = NAMES
        .iter()
        .zip(c)
        .map(|(name, n)| format!("{n:.0} {name}"))
        .collect();
    format!(
        "{}; their slots: {:.0} constant buffer views, {:.0} table entries, {:.0} placed, {:.0} empty; \
         {:.0} tables without a constant buffer view",
        reasons.join(", "),
        c[WHY],
        c[WHY + 1],
        c[WHY + 2],
        c[WHY + 3],
        c[WHY + 4]
    )
}

/// With the frame line (`draw::bind_split_line`).
pub(crate) fn line(frames: f64) {
    if !on() || frames <= 0.0 {
        return;
    }
    let c: [f64; WHY + 5] = std::array::from_fn(|i| COUNTS[i].swap(0, Relaxed) as f64 / frames);
    if c[..WHY].iter().sum::<f64>() == 0.0 {
        return;
    }
    tracing::info!(
        "fresh tables made per frame, why (VICTORY_TABLE_MISS_DIAG=1): {}",
        text(&c)
    );
    let r: [f64; 6] = std::array::from_fn(|i| RECORDS[i].swap(0, Relaxed) as f64 / frames);
    tracing::info!(
        "made tables' records per frame (VICTORY_TABLE_MISS_DIAG=1): table entries {:.0} made before in this frame, \
         {:.0} in an earlier frame, {:.0} new; placed views {:.0} made before in this frame, {:.0} in an earlier frame, \
         {:.0} new",
        r[0],
        r[1],
        r[2],
        r[3],
        r[4],
        r[5]
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(notes: &mut Notes, frame: u64, key: Key, list: usize, table: u64, shape: u64) -> Seen {
        look_in(notes, frame, key, list, table, key.1, shape)
    }

    #[test]
    fn each_reason_is_told_apart() {
        let mut notes = Notes::default();
        let a = seen(&mut notes, 10, (0, 4, 111), 1, 0x1000, 7);
        assert_eq!(why(&a, false), 5);
        assert_eq!(why(&a, true), 0);
        // Another list, same frame.
        assert_eq!(
            why(&seen(&mut notes, 10, (0, 4, 111), 2, 0x2000, 7), false),
            1
        );
        // The next frame.
        assert_eq!(
            why(&seen(&mut notes, 11, (0, 4, 111), 2, 0x2000, 7), false),
            2
        );
        // Same views, another constant buffer.
        assert_eq!(
            why(&seen(&mut notes, 11, (0, 4, 222), 3, 0x3000, 7), false),
            3
        );
        // Same place, other views.
        assert_eq!(
            why(&seen(&mut notes, 11, (0, 4, 333), 3, 0x3000, 8), false),
            4
        );
    }

    #[test]
    fn old_notes_are_let_go() {
        let mut notes = Notes::default();
        seen(&mut notes, 1, (0, 4, 111), 1, 0x1000, 7);
        let late = seen(&mut notes, 1 + KEEP_FRAMES + 1, (0, 4, 111), 1, 0x1000, 7);
        assert_eq!(why(&late, false), 5);
    }

    #[test]
    fn a_record_is_aged_by_the_frame_it_was_made_in() {
        assert_eq!(age(Some(5), 5), 0);
        assert_eq!(age(Some(4), 5), 1);
        assert_eq!(age(None, 5), 2);
    }

    #[test]
    fn the_line_names_each_reason_and_kind() {
        let c: [f64; WHY + 5] = std::array::from_fn(|i| i as f64);
        let t = text(&c);
        assert!(t.starts_with("0 its constant snapshots moved, 1 made in another list this frame"));
        assert!(t.ends_with(
            "6 constant buffer views, 7 table entries, 8 placed, 9 empty; 10 tables without a constant buffer view"
        ));
    }

    #[test]
    fn records_of_constant_views_are_left_out_of_the_shape() {
        // Two tables of 2 slots: same entry record, constant views at other addresses.
        let tag = u32::from_le_bytes(*b"vVIE");
        let entry = [tag, 5, 3, 0, 0, 0, 0, 0u32];
        let c1 = [tag, 0x1000, 1 << 30, 0, 0, 0, 0, 0u32];
        let c2 = [tag, 0x2000, 1 << 30, 0, 0, 0, 0, 0u32];
        let t1 = [entry, c1];
        let t2 = [entry, c2];
        let other = [[tag, 6, 3, 0, 0, 0, 0, 0u32], c1];
        // SAFETY: arrays of two 32-byte slots.
        unsafe {
            let h = |t: &[[u32; 8]; 2]| shape_hash(t.as_ptr() as u64, 2);
            assert_eq!(h(&t1), h(&t2));
            assert_ne!(h(&t1), h(&other));
        }
    }
}
