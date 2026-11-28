//! (popin, #55) Levels on demand cap a placed texture's upload at the next
//! texture placed inside its span ([`super::next_start`]). With
//! `VICTORY_STALE_PACKED=1` an older view inside that span is no longer evicted
//! by the newer, larger texture's view, so a dead descriptor of an older pool
//! allocation (`02_sv.log`: slot 101708, 512x512 at `0x7aa16c000`, noted 14 s
//! before a 2048x512 texture at `0x7aa0e8000` whose span holds it) caps the new
//! texture at its smallest levels for as long as that slot is left alone, and a
//! texture picked by index is not judged again when the slot does go.
//!
//! - `VICTORY_NEXT_START_AGE=<ms>` (live; `1`: 2000 ms; 0 off): an inner span
//!   first noted more than `ms` before the texture whose span holds it does not
//!   cap it. Packed neighbours made with the texture (the mip-tail bursts of
//!   `stale_packed`, made in the same millisecond) still do. Without
//!   `VICTORY_STALE_PACKED=1` the newer view evicted such an older span outright,
//!   so this gives the uploads what they had before, keeping the older slots.
//! - `VICTORY_NEXT_START_REQUEUE=1` (live): when the last view of a span that
//!   capped a texture goes, the slots of that texture are made due at the next
//!   texture pass, so its upload is judged again and gets its larger levels.
//!
//! Counted always: line `next start fix:`.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::{HEAD, Spans};

/// `VICTORY_NEXT_START_AGE`: the age in ms past which an older inner span no
/// longer caps a texture; 0 off.
pub(crate) fn age_ms() -> u64 {
    static N: victory_core::settings::Live =
        victory_core::settings::Live::new("VICTORY_NEXT_START_AGE", parse_age);
    N.get()
}

fn parse_age(value: Option<&str>) -> u64 {
    match value.and_then(|v| v.trim().parse::<u64>().ok()) {
        None | Some(0) => 0,
        Some(1) => 2000,
        Some(n) => n.min(600_000),
    }
}

/// `VICTORY_NEXT_START_REQUEUE=1`: textures capped by a span that goes are
/// made due again.
pub(crate) fn requeue() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_NEXT_START_REQUEUE");
    ON.get_bool()
}

/// Since the start: answers that capped a texture; older inner spans passed
/// over (`VICTORY_NEXT_START_AGE`); capping spans that went; texture starts
/// asked again; slots made due for them.
static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

#[derive(Clone, Copy)]
enum C {
    Capped,
    Aged,
    Left,
    Requeued,
    Slots,
}

fn add(c: C, n: u64) {
    if n != 0 {
        COUNTS[c as usize].fetch_add(n, Relaxed);
    }
}

/// Which texture starts each inner start capped, and the inner starts that
/// went since the last pass.
#[derive(Default)]
struct Caps {
    by_inner: HashMap<u64, HashSet<u64>>,
    left: HashSet<u64>,
}

/// Inner starts kept at most: past it the oldest knowledge is dropped (a cap
/// it held is then judged again only at a write or remap, as before).
const MOST: usize = 1 << 16;

impl Caps {
    fn capped(&mut self, inner: u64, outer: u64) {
        if self.by_inner.len() >= MOST && !self.by_inner.contains_key(&inner) {
            self.by_inner.clear();
        }
        self.by_inner.entry(inner).or_default().insert(outer);
    }

    fn gone(&mut self, inner: u64) {
        if self.by_inner.contains_key(&inner) && self.left.insert(inner) {
            add(C::Left, 1);
        }
    }

    /// The texture starts whose cap went since the last call.
    fn take(&mut self) -> Vec<u64> {
        let left = std::mem::take(&mut self.left);
        let mut outers: Vec<u64> = left
            .iter()
            .filter_map(|inner| self.by_inner.remove(inner))
            .flatten()
            .collect();
        outers.sort_unstable();
        outers.dedup();
        outers
    }
}

/// shortcut: kept in one place for all heaps, as `WAITING`: the heap whose
/// pass runs first takes the starts.
static CAPS: Mutex<Option<Caps>> = Mutex::new(None);

fn caps<R>(f: impl FnOnce(&mut Caps) -> R) -> R {
    f(CAPS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(Caps::default))
}

/// [`super::next_start`] answered `at` for the texture at `start`: counted, and
/// kept for `VICTORY_NEXT_START_REQUEUE`. Called with no spans locked.
pub(super) fn answered(start: u64, at: Option<u64>) {
    let Some(at) = at else { return };
    add(C::Capped, 1);
    if requeue() {
        caps(|c| c.capped(at, start));
    }
}

impl Spans {
    /// A span is made: its birth, for `VICTORY_NEXT_START_AGE`.
    pub(super) fn span_born(&mut self, span: (u64, u64), now: u64) {
        self.born.entry(span).or_insert(now);
    }

    /// Span `span` went (its last slot left it, or it was made stale).
    pub(super) fn span_gone(&mut self, span: (u64, u64)) {
        if !self.born.is_empty() {
            self.born.remove(&span);
        }
        if requeue() {
            caps(|c| c.gone(span.0));
        }
    }

    /// [`Spans::next_start`], passing over inner spans born more than `age` ms
    /// before the first span of the texture at `start` (0: none passed over).
    /// Also the number passed over.
    pub(super) fn next_start_aged(&self, start: u64, end: u64, age: u64) -> (Option<u64>, u64) {
        let inner = self.spans.range((start.saturating_add(HEAD), 0)..(end, 0));
        let outer = if age == 0 {
            None
        } else {
            self.spans
                .range((start, 0)..=(start, u64::MAX))
                .filter_map(|(span, _)| self.born.get(span))
                .min()
                .copied()
        };
        let Some(outer) = outer else {
            return (inner.map(|(&(at, _), _)| at).next(), 0);
        };
        let mut aged = 0;
        for (span, _) in inner {
            match self.born.get(span) {
                Some(&born) if born.saturating_add(age) < outer => aged += 1,
                _ => return (Some(span.0), aged),
            }
        }
        (None, aged)
    }
}

/// [`super::next_start`] over the spans of every heap, with the age.
pub(super) fn next_start_in<'a>(
    heaps: impl Iterator<Item = std::sync::MutexGuard<'a, Spans>>,
    start: u64,
    end: u64,
) -> Option<u64> {
    let age = age_ms();
    let mut aged = 0;
    let at = heaps
        .filter_map(|spans| {
            let (at, n) = spans.next_start_aged(start, end, age);
            aged += n;
            at
        })
        .min();
    add(C::Aged, aged);
    at
}

impl super::HostHeap {
    /// At a texture pass (`VICTORY_NEXT_START_REQUEUE=1`): the slots of the
    /// textures whose capping span went are made due, as remapped memory under
    /// them would make them. Slots tables read wait for their draws (whose
    /// upload judges the levels again by itself). Returns the slots made due.
    pub(super) fn next_start_requeued(&self, frame: u64) -> usize {
        report(frame);
        if self.sampler || !requeue() {
            return 0;
        }
        let outers = caps(Caps::take);
        if outers.is_empty() {
            return 0;
        }
        let mut slots: Vec<u32> = {
            let placed = self.placed.lock().unwrap_or_else(|e| e.into_inner());
            outers
                .iter()
                .flat_map(|&start| placed.slots_at(start))
                .collect()
        };
        slots.sort_unstable();
        slots.dedup();
        let lately: Vec<bool> = slots
            .iter()
            .map(|&s| self.tabled_lately(s, frame))
            .collect();
        {
            let mut textures = self.textures.lock().unwrap_or_else(|e| e.into_inner());
            for (&slot, lately) in slots.iter().zip(lately) {
                textures.changed(
                    slot,
                    frame,
                    frame + if lately { super::TABLED_GRACE } else { 1 },
                );
                self.note_slot(slot, super::SLOT_IN_TEXTURES, true);
            }
        }
        add(C::Requeued, outers.len() as u64);
        add(C::Slots, slots.len() as u64);
        slots.len()
    }
}

/// Frames between the lines [`report`] logs.
const REPORT_FRAMES: u64 = 600;

static REPORTED: AtomicU64 = AtomicU64::new(0);

/// Every [`REPORT_FRAMES`] frames once anything was counted.
fn report(frame: u64) {
    let last = REPORTED.load(Relaxed);
    if frame < last + REPORT_FRAMES
        || REPORTED
            .compare_exchange(last, frame, Relaxed, Relaxed)
            .is_err()
    {
        return;
    }
    let [capped, aged, left, requeued, slots] = COUNTS.each_ref().map(|c| c.load(Relaxed));
    if capped == 0 && aged == 0 && left == 0 {
        return;
    }
    tracing::info!(
        age_ms = age_ms(),
        requeue = requeue(),
        "next start fix: since the start {capped} upload judgements capped a texture at a texture placed inside it, \
         {aged} older inner views passed over (VICTORY_NEXT_START_AGE), {left} capping views went, {requeued} capped \
         textures asked again for them, {slots} slots made due (VICTORY_NEXT_START_REQUEUE)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desc_with(w: u32, h: u32, fmt: u32) -> [u32; 14] {
        let mut d = [0u32; 14];
        (d[0], d[4], d[6], d[8]) = (3, w, h, fmt);
        d
    }

    #[test]
    fn the_switches_are_live_and_off_by_default() {
        assert_eq!(age_ms(), 0);
        assert!(!requeue());
        victory_core::settings::check_live("VICTORY_NEXT_START_AGE", "1", age_ms, 0, 2000);
        victory_core::settings::check_live("VICTORY_NEXT_START_REQUEUE", "1", requeue, false, true);
    }

    #[test]
    fn the_age_parses_and_is_bounded() {
        assert_eq!(parse_age(None), 0);
        assert_eq!(parse_age(Some("0")), 0);
        assert_eq!(parse_age(Some("x")), 0);
        assert_eq!(parse_age(Some("1")), 2000);
        assert_eq!(parse_age(Some(" 500 ")), 500);
        assert_eq!(parse_age(Some("99999999")), 600_000);
    }

    /// `02_sv.log` L39511..L48681: a 512x512 BC1 view at `0x7aa16c000` (slot
    /// 101708, never brought up to date) is noted 14 s before a 2048x512 BC1
    /// texture at `0x7aa0e8000` whose 688 KiB span holds it. With the packed
    /// rule the old view stays, and without the age the new texture is capped
    /// at 528 KiB for good; with the age it is not.
    #[test]
    fn a_pool_reused_large_texture_is_not_capped_by_an_older_inner_view() {
        let (old_at, new_at) = (0x7_aa16_c000u64, 0x7_aa0e_8000u64);
        let mut spans = Spans::default();
        let (stale, _) = spans.note_with(
            101_708,
            old_at,
            old_at + 0x2_b000,
            &desc_with(512, 512, 71),
            true,
            true,
        );
        assert!(stale.is_empty());
        spans.span_born((old_at, old_at + 0x2_b000), 8_990);
        let new_end = new_at + 0xa_c000;
        let (stale, kept) = spans.note_with(
            127_939,
            new_at,
            new_end,
            &desc_with(2048, 512, 72),
            true,
            true,
        );
        assert!(stale.is_empty());
        assert_eq!(kept, 1, "the older view is kept as a packed neighbour");
        spans.span_born((new_at, new_end), 23_371);
        assert_eq!(
            spans.next_start(new_at, new_end),
            Some(old_at),
            "capped as before"
        );
        assert_eq!(spans.next_start_aged(new_at, new_end, 0), (Some(old_at), 0));
        assert_eq!(
            spans.next_start_aged(new_at, new_end, 2000),
            (None, 1),
            "not capped"
        );
        // An age longer than the gap still caps.
        assert_eq!(
            spans.next_start_aged(new_at, new_end, 20_000),
            (Some(old_at), 0)
        );
    }

    /// The mip-tail bursts `stale_packed` keeps (eight 512x512 views 4 KiB apart,
    /// made in one millisecond) still cap each other with the age on, and a
    /// newer view inside an older texture caps it.
    #[test]
    fn neighbours_made_together_or_later_still_cap() {
        let size = 0x2_b000u64;
        let base = 0xb_2b83_6000u64;
        let mut spans = Spans::default();
        for i in 0..4u64 {
            let at = base + i * HEAD;
            spans.note_with(
                10 + i as u32,
                at,
                at + size,
                &desc_with(512, 512, 71),
                true,
                true,
            );
            spans.span_born((at, at + size), 5_000);
        }
        assert_eq!(
            spans.next_start_aged(base, base + size, 2000),
            (Some(base + HEAD), 0)
        );
        // An old texture, a newer one placed inside it later: still capped.
        let (old, inner) = (0x9_0000_0000u64, 0x9_0002_0000u64);
        spans.note_with(
            20,
            old,
            old + 0x10_0000,
            &desc_with(1024, 1024, 98),
            true,
            true,
        );
        spans.span_born((old, old + 0x10_0000), 1_000);
        spans.note_with(
            21,
            inner,
            inner + 0x1_0000,
            &desc_with(128, 128, 98),
            true,
            true,
        );
        spans.span_born((inner, inner + 0x1_0000), 60_000);
        assert_eq!(
            spans.next_start_aged(old, old + 0x10_0000, 2000),
            (Some(inner), 0)
        );
        // A span with no birth (made while the switch was off) caps as before.
        let (lone, lone_in) = (0xa_0000_0000u64, 0xa_0004_0000u64);
        spans.note_with(
            30,
            lone_in,
            lone_in + 0x1000,
            &desc_with(32, 32, 71),
            true,
            true,
        );
        spans.note_with(
            31,
            lone,
            lone + 0x10_0000,
            &desc_with(1024, 1024, 71),
            true,
            true,
        );
        spans.span_born((lone, lone + 0x10_0000), 90_000);
        assert_eq!(
            spans.next_start_aged(lone, lone + 0x10_0000, 2000),
            (Some(lone_in), 0)
        );
    }

    /// The cap's lifecycle without the age: the large texture stays capped while
    /// the inner view lives; when its slot is written with something else, the
    /// texture start is asked again (once) and its next judgement is uncapped.
    #[test]
    fn a_capped_texture_is_asked_again_when_its_inner_view_goes() {
        let (inner, outer) = (0x7_aa16_c000u64, 0x7_aa0e_8000u64);
        let outer_end = outer + 0xa_c000;
        let mut spans = Spans::default();
        let mut caps = Caps::default();
        spans.note_with(
            101_708,
            inner,
            inner + 0x2_b000,
            &desc_with(512, 512, 71),
            true,
            true,
        );
        spans.note_with(
            127_939,
            outer,
            outer_end,
            &desc_with(2048, 512, 72),
            true,
            true,
        );
        let at = spans.next_start(outer, outer_end);
        assert_eq!(at, Some(inner));
        caps.capped(inner, outer);
        // The inner view's slot written with an unrelated view elsewhere.
        assert!(caps.take().is_empty(), "nothing went yet");
        spans.forget(101_708);
        assert!(
            spans
                .spans
                .range((inner, 0)..=(inner, u64::MAX))
                .next()
                .is_none()
        );
        caps.gone(inner);
        assert_eq!(caps.take(), [outer]);
        assert!(caps.take().is_empty(), "asked once");
        assert_eq!(spans.slots_at(outer), [127_939]);
        assert_eq!(
            spans.next_start(outer, outer_end),
            None,
            "judged again: all levels"
        );
        // A start that never capped anything is not kept.
        caps.gone(0x1234_0000);
        assert!(caps.take().is_empty());
    }

    /// Spans keep births only while they live: a span that went and is made
    /// again later is born anew.
    #[test]
    fn a_span_made_again_is_born_anew() {
        let at = 0x5_0000_0000u64;
        let mut spans = Spans::default();
        spans.note_with(1, at, at + 0x1000, &desc_with(32, 32, 71), true, true);
        spans.span_born((at, at + 0x1000), 100);
        spans.span_born((at, at + 0x1000), 200);
        assert_eq!(spans.born.get(&(at, at + 0x1000)), Some(&100));
        spans.forget(1);
        assert!(spans.born.is_empty());
        spans.note_with(2, at, at + 0x1000, &desc_with(32, 32, 71), true, true);
        spans.span_born((at, at + 0x1000), 300);
        assert_eq!(spans.born.get(&(at, at + 0x1000)), Some(&300));
    }

    #[test]
    fn caps_are_bounded() {
        let mut caps = Caps::default();
        for i in 0..MOST as u64 {
            caps.capped(i, i + 1);
        }
        caps.capped(u64::MAX, 1);
        assert_eq!(caps.by_inner.len(), 1);
    }
}
