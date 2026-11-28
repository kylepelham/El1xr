//! (El1xr, #273) `VICTORY_VIEW_REPOINT=1` (live; off unless set): placed
//! texture views that [`super::Spans`] left out are put back into the queue
//! as soon as the memory under them is mapped or written, or the view that
//! left them out goes, instead of waiting for `texture_sweep`.
//!
//! A placed view leaves the spans when a newer view of overlapping memory
//! makes it stale (`Spans::note_with`, `newer`), or when a draw or the pass
//! makes it while its memory overlaps another span (`newer` false: left
//! out). `note_buffer_into` then takes a stale slot out of the queue and
//! `mirror_with_made` makes it null. The title never writes the slot again,
//! so nothing queues it again: `texture_slots_remapped` and
//! `slots_written_under` find slots only through the spans. Its texture's
//! data lands and the slot stays null (or keeps its old view) until the
//! sweep's lap reaches it as `Claim::Free`, seconds to minutes later. In
//! batch 5 V/W the prison window frame's BC1 mip tails, packed 8 to 16 KiB
//! apart in one pool (`0xc9b438000..0xc9b460000`), waited 27 s and 44 s
//! this way. Every orphan the sweep found was such a slot ("0 of their own
//! memory").
//!
//! Here each slot left out is kept with its span, and each orphan whose
//! span is overlapped by memory that was mapped, unmapped or written, or
//! by a span that went, is due in the queue again.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Whether `VICTORY_VIEW_REPOINT=1` is set (live, off by default).
pub(crate) fn on() -> bool {
    static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_VIEW_REPOINT");
    ON.get_bool()
}

/// Orphans kept at most; past it a slot left out is only counted.
const MOST: usize = 1 << 17;

/// Since the start: slots left out of the spans; put back as memory under
/// them changed; put back as a span over them went; not kept (full).
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Why an orphan is due again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    /// Memory under it was mapped, unmapped or written.
    Landed,
    /// The span that overlapped it went.
    Freed,
}

/// Slots whose placed view the spans left out, by their span.
#[derive(Default)]
pub(crate) struct Orphans {
    spans: BTreeMap<(u64, u64), BTreeSet<u32>>,
    /// Each orphan's span and when it was left out (ms).
    by_slot: HashMap<u32, ((u64, u64), u64)>,
    /// The longest span kept: the look-back of an overlap query.
    longest: u64,
    /// Orphans due again: slot, why, ms waited.
    ready: Vec<(u32, Why, u64)>,
    /// Tests: the switch's value.
    forced: Option<bool>,
}

impl Orphans {
    fn enabled(&self) -> bool {
        self.forced.unwrap_or_else(on)
    }

    #[cfg(test)]
    pub(super) fn force(&mut self, on: bool) {
        self.forced = Some(on);
    }

    /// Slot `slot`'s view of `[start, end)` was left out of the spans.
    pub(super) fn left_out(&mut self, slot: u32, start: u64, end: u64, now: u64) {
        if !self.enabled() || end <= start {
            return;
        }
        self.forget(slot);
        if self.by_slot.len() >= MOST {
            COUNTS[3].fetch_add(1, Relaxed);
            return;
        }
        COUNTS[0].fetch_add(1, Relaxed);
        self.spans.entry((start, end)).or_default().insert(slot);
        self.by_slot.insert(slot, ((start, end), now));
        self.longest = self.longest.max(end - start);
    }

    /// Slot `slot` was noted again (in the spans, or another view): no orphan.
    pub(super) fn forget(&mut self, slot: u32) {
        let Some((span, _)) = self.by_slot.remove(&slot) else {
            return;
        };
        if let Some(slots) = self.spans.get_mut(&span) {
            slots.remove(&slot);
            if slots.is_empty() {
                self.spans.remove(&span);
            }
        }
    }

    /// The orphans overlapping `[start, end)` are due again for `why`.
    pub(super) fn touched(&mut self, start: u64, end: u64, why: Why, now: u64) {
        if self.by_slot.is_empty() || end <= start {
            return;
        }
        let from = start.saturating_sub(self.longest);
        let hit: Vec<(u64, u64)> = self
            .spans
            .range((from, 0)..(end, 0))
            .map(|(&span, _)| span)
            .filter(|span| span.1 > start)
            .collect();
        for span in hit {
            let Some(slots) = self.spans.remove(&span) else {
                continue;
            };
            for slot in slots {
                let since = self.by_slot.remove(&slot).map_or(now, |(_, at)| at);
                self.ready.push((slot, why, now.saturating_sub(since)));
            }
        }
    }

    /// The orphans due again since the last call.
    pub(super) fn take_ready(&mut self) -> Vec<(u32, Why, u64)> {
        std::mem::take(&mut self.ready)
    }

    #[cfg(test)]
    fn holds(&self, slot: u32) -> bool {
        self.by_slot.contains_key(&slot)
    }
}

impl super::HostHeap {
    /// `VICTORY_VIEW_REPOINT`: the orphans under `ranges` (memory mapped,
    /// unmapped or written), and those whose overlapping span went, are due
    /// `after` frames on (a table's slot: [`super::TABLED_GRACE`]). Returns
    /// how many.
    pub(super) fn repoint(&self, ranges: &[(u64, u64)], frame: u64, after: u64) -> usize {
        if self.sampler || !on() {
            return 0;
        }
        let now = crate::host::now_ms();
        let ready = {
            let mut placed = self.placed.lock().unwrap_or_else(|e| e.into_inner());
            for &(start, end) in ranges {
                placed.orphans.touched(start, end, Why::Landed, now);
            }
            placed.orphans.take_ready()
        };
        if ready.is_empty() {
            return 0;
        }
        let lately: Vec<bool> = ready
            .iter()
            .map(|&(slot, ..)| self.tabled_lately(slot, frame))
            .collect();
        {
            let mut textures = self.textures.lock().unwrap_or_else(|e| e.into_inner());
            for (&(slot, ..), lately) in ready.iter().zip(&lately) {
                let after = if *lately { super::TABLED_GRACE } else { after };
                textures.changed(slot, frame, frame + after);
                self.note_slot(slot, super::SLOT_IN_TEXTURES, true);
            }
        }
        static SAID: AtomicU64 = AtomicU64::new(0);
        for &(slot, why, waited) in &ready {
            COUNTS[if why == Why::Landed { 1 } else { 2 }].fetch_add(1, Relaxed);
            if SAID.fetch_add(1, Relaxed) < 48 {
                tracing::info!(slot, ?why, waited_ms = waited, frame, "view repoint: slot left out of the spans due again");
            }
        }
        static LAST: AtomicU64 = AtomicU64::new(0);
        let last = LAST.load(Relaxed);
        if now.saturating_sub(last) >= 5_000 && LAST.compare_exchange(last, now, Relaxed, Relaxed).is_ok() {
            let [left, landed, freed, dropped] = COUNTS.each_ref().map(|c| c.load(Relaxed));
            tracing::info!(
                left_out = left,
                landed,
                freed,
                dropped,
                "view repoint: slots left out of the spans, put back as memory under them changed, as the span over them went, not kept"
            );
        }
        ready.len()
    }
}

#[cfg(test)]
mod tests {
    use super::super::Spans;
    use super::*;

    fn desc_with(w: u32, h: u32, fmt: u32) -> [u32; 14] {
        let mut d = [0u32; 14];
        (d[0], d[4], d[6], d[8]) = (3, w, h, fmt);
        d
    }

    #[test]
    fn the_switch_is_live_and_off_by_default() {
        assert!(!on());
        victory_core::settings::check_live("VICTORY_VIEW_REPOINT", "1", on, false, true);
    }

    /// The `train_b5w/02_sv` pool: a 256x256 mip 1+6 view at `0xc9b440000`
    /// (24 KiB span) and the prison frame's 1024x1024 BC1 mip 3+6 tail at
    /// `0xc9b444000` (12 KiB). The title writes the frame's view, then the
    /// 256x256 view again in another slot: the frame's slot is stale and out
    /// of the spans. Its data then lands: without the switch no span names
    /// it (the miss the sweep covered 27 s later); with it, it is due.
    #[test]
    fn a_slot_left_out_is_due_when_its_data_lands() {
        let (small, tail) = (desc_with(256, 256, 71), desc_with(1024, 1024, 71));
        let (pool, frame_at) = (0xc_9b44_0000u64, 0xc_9b44_4000u64);
        for on in [false, true] {
            let mut spans = Spans::default();
            spans.orphans.force(on);
            assert_eq!(spans.note(56217, frame_at, frame_at + 0x3000, &tail, true), []);
            assert_eq!(spans.note(112260, pool, pool + 0x6000, &small, true), [56217]);
            // The miss: the write under the frame's tail finds only the newer view.
            assert_eq!(spans.slots_holding(frame_at, frame_at + 0x3000), [112260]);
            spans.orphans.touched(frame_at, frame_at + 0x3000, Why::Landed, 50);
            let ready: Vec<u32> = spans.orphans.take_ready().iter().map(|r| r.0).collect();
            assert_eq!(ready, if on { vec![56217] } else { vec![] });
            assert!(!spans.orphans.holds(56217));
        }
    }

    #[test]
    fn a_slot_left_out_is_due_when_the_view_over_it_goes() {
        let (small, tail) = (desc_with(256, 256, 71), desc_with(1024, 1024, 72));
        let mut spans = Spans::default();
        spans.orphans.force(true);
        spans.note(58504, 0x4000, 0x7000, &tail, true);
        assert_eq!(spans.note(9, 0x0, 0x6000, &small, true), [58504]);
        assert!(spans.orphans.holds(58504));
        // Memory elsewhere: nothing.
        spans.orphans.touched(0x8000, 0x9000, Why::Landed, 10);
        assert!(spans.orphans.take_ready().is_empty());
        // Slot 9 is written with a view elsewhere: its span goes.
        spans.note(9, 0x20_0000, 0x20_6000, &small, true);
        let ready = spans.orphans.take_ready();
        assert_eq!(ready.iter().map(|r| (r.0, r.1)).collect::<Vec<_>>(), [(58504, Why::Freed)]);
    }

    #[test]
    fn a_view_made_over_another_span_is_kept_and_a_new_write_forgets_it() {
        let d = desc_with(512, 512, 71);
        let mut spans = Spans::default();
        spans.orphans.force(true);
        spans.note(1, 0x0, 0x6000, &d, true);
        // A draw makes slot 2 from its view: it overlaps slot 1's span and is left out.
        assert_eq!(spans.note(2, 0x2000, 0x5000, &desc_with(64, 64, 72), false), []);
        assert!(spans.orphans.holds(2));
        // The title writes slot 2 again: in the spans, no orphan.
        spans.note(2, 0x40_0000, 0x40_3000, &d, true);
        assert!(!spans.orphans.holds(2));
        spans.orphans.touched(0x2000, 0x5000, Why::Landed, 1);
        assert!(spans.orphans.take_ready().is_empty());
    }

    #[test]
    fn off_keeps_nothing() {
        let mut spans = Spans::default();
        spans.orphans.force(false);
        let d = desc_with(512, 512, 71);
        spans.note(1, 0x1000, 0x4000, &d, true);
        assert_eq!(spans.note(2, 0x0, 0x6000, &desc_with(64, 64, 72), true), [1]);
        assert!(!spans.orphans.holds(1));
        spans.note(2, 0x10_0000, 0x10_6000, &d, true);
        assert!(spans.orphans.take_ready().is_empty());
    }
}
