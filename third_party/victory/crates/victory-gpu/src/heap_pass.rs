//! Bookkeeping of the pass over the view heap's buffer views for shaders
//! that pick them by a computed index (`draw::State::heap_buffers`): which
//! slots it looks at again, and the span of each host copy their views
//! read. Kept apart from D3D12 so that it can be tested alone.
//!
//! The pass used to look again at every buffer view of the heap (81,000 in
//! the world) every 16 passes, and to rebuild the spans of all host copies
//! from all views every pass. Now a slot is looked at again only when
//! - its buffer view was written or went (the heap's own set of changes);
//! - the view table entry its record names was freed (the title released
//!   the resource: `descriptor::forget`), which leaves the record as it was;
//! - its record in title memory is not the one seen at the last look (a
//!   record copied by the title itself, past the API); a compare of 12
//!   bytes per slot, no lock and no lookup;
//! - it found no host copy at its last look: every 16 passes, as before;
//! - every [`FULL_EVERY`] passes, all of them, as a safety net.
//!
//! The span of a copy is worked out again only when one of its slots went.
//! Off by default: the old pass (all slots every 16 passes, all spans every
//! pass) stays. `VICTORY_HEAP_PASS_DIRTY=1` turns the marked pass on.

use std::collections::{BTreeMap, HashMap, HashSet};

/// Passes between two looks at every slot, besides those marked.
pub(crate) const FULL_EVERY: u64 = 256;
/// Passes between two looks at slots that found no host copy (and between
/// two looks at every slot with the old pass).
pub(crate) const ORPHANS_EVERY: u64 = 16;

/// Whether the old pass is used: unless `VICTORY_HEAP_PASS_DIRTY=1` asks for the marked one.
pub(crate) fn full_pass() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| !std::env::var_os("VICTORY_HEAP_PASS_DIRTY").is_some_and(|v| v == "1"))
}

/// `VICTORY_HEAP_NET_SPREAD=N` (#115, Live): the safety net's look at every slot (every
/// [`FULL_EVERY`] passes, 104,000-147,000 slots in the diner) is spread over the passes that
/// follow, `N` slots a pass (1: [`NET_SPREAD_DEFAULT`]; 0 or unset: all in one pass, as
/// before). In batch 5 (`b5z/03_g0`, `05_st`, `b5aa/08_g0h`) each net pass took 108-203 ms on
/// the title's recording thread, exactly 256 frames apart, the run's worst `heap buffers`
/// hitches; `VICTORY_HEAP_NET_IN_PLACE=1` left them at 134-196 ms in game (`b5y/03_hn`).
static NET_SPREAD: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_HEAP_NET_SPREAD", parse_net_spread);

/// Slots a spread net pass looks at with `VICTORY_HEAP_NET_SPREAD=1`: at the census's
/// 0.8 us a slot about 6.5 ms a pass, the whole net in some 17 passes.
pub(crate) const NET_SPREAD_DEFAULT: u64 = 8192;

fn parse_net_spread(v: Option<&str>) -> u64 {
    match v.and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(0) {
        0 => 0,
        1 => NET_SPREAD_DEFAULT,
        n => n.clamp(1024, 1 << 20),
    }
}

/// Slots a pass of a spread safety net looks at (0: the net in one pass).
pub(crate) fn net_spread() -> u64 {
    NET_SPREAD.get()
}

/// (heappass, #481; CPU audit r6 #8) `VICTORY_HEAP_NET_LEFT_OUT=1` (Live, off by default): a
/// spread net's part leaves out the slots left to their draws (a table's lately,
/// `HostHeap::left_to_draws`), which their draws mirror; they are kept as they are. Each net
/// put some 131,000 slots, mostly those, into the cap's carry (`left_most` 62,111), which then
/// drained for some 80 passes. Not identical: the net no longer looks at a table's slot.
static NET_LEFT_OUT_ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_HEAP_NET_LEFT_OUT");

#[cfg(test)]
thread_local! {
    static NET_LEFT_OUT_FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

pub(crate) fn net_left_out() -> bool {
    #[cfg(test)]
    if let Some(on) = NET_LEFT_OUT_FORCED.with(std::cell::Cell::get) {
        return on;
    }
    NET_LEFT_OUT_ON.get_bool()
}

/// Net slots left out since the last line.
static NET_LEFT_OUT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Every 10 s while slots are left out of nets.
pub(crate) fn net_left_out_line() {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    match *last {
        Some(at) if now.duration_since(at) < std::time::Duration::from_secs(10) => return,
        _ => *last = Some(now),
    }
    drop(last);
    let n = NET_LEFT_OUT.swap(0, std::sync::atomic::Ordering::Relaxed);
    if n > 0 {
        tracing::info!("heap pass safety net (VICTORY_HEAP_NET_LEFT_OUT=1): {n} slots left to their draws not looked at in 10 s");
    }
}

/// A slot's record in title memory: the tag and two words
/// (`descriptor::record_at`).
pub(crate) type Record = [u32; 3];

struct Slot {
    copy: usize,
    from: u64,
    to: u64,
    record: Record,
}

struct Copy<C> {
    copy: C,
    slots: HashSet<u32>,
    from: u64,
    to: u64,
    /// A slot went: the span is worked out again from those left.
    stale: bool,
    /// (`VICTORY_HEAP_SPAN_COUNTS`, mandy `d367675c`) Slots reading from `from`, and to `to`;
    /// not kept while `stale` (counted afresh when worked out).
    at_ends: [u32; 2],
}

impl<C> Copy<C> {
    /// A slot reading `[from, to)` came.
    fn include(&mut self, from: u64, to: u64) {
        if self.stale {
            return;
        }
        if from < self.from {
            (self.from, self.at_ends[0]) = (from, 0);
        }
        if to > self.to {
            (self.to, self.at_ends[1]) = (to, 0);
        }
        self.at_ends[0] += u32::from(from == self.from);
        self.at_ends[1] += u32::from(to == self.to);
    }

    /// A slot reading `[from, to)` went: stale when it was the last at an end, or without
    /// `VICTORY_HEAP_SPAN_COUNTS` when `before` (the rule from before the counts) says so.
    fn exclude(&mut self, from: u64, to: u64, before: bool) {
        if self.stale {
            return;
        }
        self.at_ends[0] -= u32::from(from == self.from);
        self.at_ends[1] -= u32::from(to == self.to);
        self.stale = self.at_ends.contains(&0) || (before && !crate::heap_span_counts::on());
    }

    /// The span worked out again from its slots' ranges in `slots`.
    fn rebuild(&mut self, slots: &BTreeMap<u32, Slot>) {
        let Copy { slots: members, from, to, at_ends, stale, .. } = self;
        *stale = false;
        (*from, *to, *at_ends) = (u64::MAX, 0, [0; 2]);
        let mut walked = 0;
        for s in members.iter().filter_map(|s| slots.get(s)) {
            if s.from < *from {
                (*from, at_ends[0]) = (s.from, 0);
            }
            if s.to > *to {
                (*to, at_ends[1]) = (s.to, 0);
            }
            at_ends[0] += u32::from(s.from == *from);
            at_ends[1] += u32::from(s.to == *to);
            walked += 1;
        }
        crate::heap_span_counts::note_rebuild(walked);
    }
}

/// Passes between two scans of all kept slots' raw records in title memory
/// for past-the-API copies (`VICTORY_HEAP_SCAN_EVERY`, default 1).
pub(crate) fn scan_every() -> u64 {
    static N: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        std::env::var("VICTORY_HEAP_SCAN_EVERY")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|&n| n >= 1)
            .unwrap_or(1)
    })
}

/// How many passes a full heap buffer rescan is spread across
/// (`VICTORY_HEAP_RESCAN_SLICES`, default 1: single-frame full rescan; 16
/// put Lucia's prison hair and the yard on stale views in a capture).
pub(crate) fn rescan_slices() -> u64 {
    static N: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        std::env::var("VICTORY_HEAP_RESCAN_SLICES")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(1)
            .clamp(1, 1024)
    })
}

/// What a pass looks at (see the module).
pub(crate) struct Picked<C> {
    passes: u64,
    slots: BTreeMap<u32, Slot>,
    copies: HashMap<usize, Copy<C>>,
    /// Slots that found no host copy, with the record seen.
    orphans: BTreeMap<u32, Record>,
    /// View table entry -> slots whose record named it at their last look
    /// (some may name another by now: checked when used).
    by_entry: HashMap<u32, Vec<u32>>,
    /// Table entries freed since the last pass; `None`: not known.
    forgotten: Option<Vec<u32>>,
    /// The old pass (the default; `VICTORY_HEAP_PASS_DIRTY=1` turns it off).
    full: bool,
    /// Interval for scanning all kept slots for past-the-API record changes.
    scan_every: u64,
    /// Number of passes across which periodic full rescans are sliced (1: all at once).
    rescan_slices: u64,
    /// The last plan forgot all and looked at every slot.
    last_all: bool,
    /// The incremental pass's looks at every slot keep what they know
    /// (`VICTORY_HEAP_NET_IN_PLACE`): [`Picked::look_at_all`].
    net_in_place: bool,
    /// `VICTORY_HEAP_NET_SPREAD`: slots a pass of a spread net looks at (0: none spread).
    net_spread: u64,
    /// The slots of the net under way that are left (sorted), from `net_next` on, and the
    /// first slot index the next part covers.
    net_left: Vec<u32>,
    /// Due slots a capped pass left for the next, with the pass of the cap they were first
    /// left at (`crate::heap_pass_cap`).
    pub(crate) carry: crate::heap_pass_cap::Carry,
    /// Capped passes so far (`crate::heap_pass_cap`).
    pub(crate) cap_passes: u64,
    net_next: usize,
    net_from: u32,
    /// Parts of the net under way: done, and how many in all; whether the last plan took one.
    net_parts: (u32, u32),
    net_took: bool,
    /// `VICTORY_HEAP_PASS_SPREAD`: written ranges pending ([`spread`]).
    spread: spread::Spread,
}

impl<C: Clone> Picked<C> {
    pub(crate) fn new(full: bool) -> Self {
        Self::with_options(
            full,
            if cfg!(test) { 1 } else { scan_every() },
            if cfg!(test) { 1 } else { rescan_slices() },
        )
    }

    pub(crate) fn with_options(full: bool, scan_every: u64, rescan_slices: u64) -> Self {
        Picked {
            passes: 0,
            slots: BTreeMap::new(),
            copies: HashMap::new(),
            orphans: BTreeMap::new(),
            by_entry: HashMap::new(),
            forgotten: None,
            full,
            scan_every: scan_every.max(1),
            rescan_slices: rescan_slices.clamp(1, 1024),
            last_all: false,
            net_in_place: false,
            net_spread: 0,
            net_left: Vec::new(),
            carry: crate::heap_pass_cap::Carry::default(),
            cap_passes: 0,
            net_next: 0,
            net_from: 0,
            net_parts: (0, 0),
            net_took: false,
            spread: spread::Spread::default(),
        }
    }

    /// Slots a pass of a spread safety net looks at (`VICTORY_HEAP_NET_SPREAD`; 0: the net
    /// in one pass, and a net under way is finished in the next).
    pub(crate) fn set_net_spread(&mut self, slots: u64) {
        self.net_spread = slots;
    }

    /// The part of a spread net the last plan took: (part, parts); `None`: none.
    pub(crate) fn net_part(&self) -> Option<(u32, u32)> {
        self.net_took.then_some(self.net_parts)
    }

    /// Starts a spread net over `all` (every slot holding a buffer view now).
    fn net_start(&mut self, mut all: Vec<u32>) {
        if !all.is_sorted() {
            all.sort_unstable();
        }
        let per = self.net_spread.max(1) as usize;
        self.net_parts = (0, all.len().div_ceil(per).max(1) as u32);
        self.net_left = all;
        self.net_next = 0;
        self.net_from = 0;
    }

    /// The next part of the spread net under way into `due`: what is kept of a slot in the
    /// part's index range that held no buffer view at the net's start is let go, the others
    /// are looked at, over what is kept (as [`Picked::look_at_all`] in place does at once).
    /// A slot written meanwhile is looked at as changed; one gone, by the scan of records.
    fn net_take(&mut self, due: &mut Vec<u32>, to_draws: &dyn Fn(u32) -> bool) {
        self.net_took = false;
        if self.net_parts.1 == 0 {
            return;
        }
        let left = self.net_left.len() - self.net_next;
        let take = if self.net_spread == 0 { left } else { left.min(self.net_spread as usize) };
        let end = self.net_next + take;
        let to = self.net_left.get(end).copied();
        let from = self.net_from;
        let in_part = |slot: &u32| to.is_none_or(|to| *slot < to);
        let part = &self.net_left[self.net_next..end];
        let mut stale: Vec<u32> = self.slots.range(from..).map(|(&s, _)| s).take_while(in_part).collect();
        stale.extend(self.orphans.range(from..).map(|(&s, _)| s).take_while(in_part));
        stale.retain(|s| part.binary_search(s).is_err());
        if net_left_out() {
            // The part's slots left to their draws are not looked at: kept as they are.
            let before = due.len();
            due.extend(part.iter().copied().filter(|&s| !to_draws(s)));
            NET_LEFT_OUT.fetch_add((part.len() - (due.len() - before)) as u64, std::sync::atomic::Ordering::Relaxed);
        } else {
            due.extend_from_slice(part);
        }
        for slot in stale {
            self.forget(slot);
        }
        self.net_took = true;
        self.net_parts.0 += 1;
        match to {
            Some(to) => {
                self.net_next = end;
                self.net_from = to;
            }
            None => {
                self.net_parts.0 = self.net_parts.1;
                self.net_left = Vec::new();
                self.net_next = 0;
                self.net_from = 0;
            }
        }
    }

    fn net_cancel(&mut self) {
        self.net_left = Vec::new();
        self.net_next = 0;
        self.net_from = 0;
        self.net_parts = (0, 0);
        self.net_took = false;
    }

    /// Whether the incremental pass's looks at every slot keep what they
    /// know instead of forgetting it first ([`Picked::look_at_all`]).
    pub(crate) fn set_net_in_place(&mut self, on: bool) {
        self.net_in_place = on;
    }

    /// The incremental pass looks at every slot (its safety net, or frees it
    /// was not told of): all forgotten, and every slot taken in anew. With
    /// [`Picked::set_net_in_place`] only the slots that hold no buffer view
    /// now are let go, and the others are looked at over what is kept: a
    /// slot found as it was is updated in place, as `keep` and `orphan` do
    /// between full looks. The slots, orphans and spans come out the same
    /// (test `a_look_at_all_in_place_keeps_what_forgetting_first_does`);
    /// only `by_entry` keeps names it would have dropped, which are checked
    /// when used.
    fn look_at_all(&mut self, mut all: Vec<u32>) -> Vec<u32> {
        if !self.net_in_place {
            self.clear();
            return all;
        }
        self.last_all = true;
        if !all.is_sorted() {
            all.sort_unstable();
        }
        let mut due = Vec::with_capacity(all.len());
        self.rescan_slice(all, 0, 1, &mut due);
        due
    }

    /// Whether the last plan forgot all and looked at every slot (the line of a
    /// long pass, `heap_pass_split`).
    pub(crate) fn last_all(&self) -> bool {
        self.last_all
    }

    /// View table entries were freed (`None`: some were, which is not
    /// known): their slots are looked at next pass. Every heap's pass is
    /// told, though one of them asks.
    pub(crate) fn note_forgotten(&mut self, entries: Option<&[u32]>) {
        match (entries, &mut self.forgotten) {
            (Some(new), Some(kept)) => kept.extend_from_slice(new),
            _ => self.forgotten = None,
        }
    }

    /// Whether the next `plan_in_ranges` call will scan kept/orphan slots (or
    /// run pass 0 to establish baseline write-watch stamps).
    pub(crate) fn will_scan(&self) -> bool {
        self.forgotten.is_none() || self.scan_every == 1 || (self.passes + 1).is_multiple_of(self.scan_every)
    }

    /// The slots this pass looks at again, in order. `changed`: the slots
    /// whose buffer view was written or went since the last pass (and the
    /// entries [`Picked::note_forgotten`] was told of: if it was told it
    /// does not know, all slots are looked at); `all`: every slot that holds a
    /// buffer view; `record`: a slot's record now; `entry`: the table
    /// entry a record names, if it names one.
    #[cfg(test)]
    pub(crate) fn plan(
        &mut self,
        changed: Vec<u32>,
        all: impl FnOnce() -> Vec<u32>,
        record: impl Fn(u32) -> Option<Record>,
        entry: impl Fn(Record) -> Option<u32>,
    ) -> Vec<u32> {
        self.plan_in_ranges(changed, all, record, entry, None)
    }

    /// Like [`Picked::plan`], but when `dirty_slots` is `Some(ranges)` only
    /// kept slots and orphans inside those half-open `[lo, hi)` slot ranges
    /// are scanned for past-the-API record changes.
    #[cfg(test)]
    pub(crate) fn plan_in_ranges(
        &mut self,
        changed: Vec<u32>,
        all: impl FnOnce() -> Vec<u32>,
        record: impl FnMut(u32) -> Option<Record>,
        entry: impl Fn(Record) -> Option<u32>,
        dirty_slots: Option<&[(u32, u32)]>,
    ) -> Vec<u32> {
        self.plan_net_left(changed, all, record, entry, dirty_slots, &|_| false)
    }

    /// [`Picked::plan_in_ranges`], with `left`: whether a slot is left to its draws, which a
    /// spread net's part then does not take (with `VICTORY_HEAP_NET_LEFT_OUT=1`, [`net_left_out`]).
    pub(crate) fn plan_net_left(
        &mut self,
        changed: Vec<u32>,
        all: impl FnOnce() -> Vec<u32>,
        mut record: impl FnMut(u32) -> Option<Record>,
        entry: impl Fn(Record) -> Option<u32>,
        dirty_slots: Option<&[(u32, u32)]>,
        left: &dyn Fn(u32) -> bool,
    ) -> Vec<u32> {
        let pass = self.passes;
        self.passes += 1;
        self.last_all = false;
        let forgotten = self.forgotten.replace(Vec::new());
        if self.full {
            if self.rescan_slices <= 1 {
                if pass.is_multiple_of(ORPHANS_EVERY) {
                    self.clear();
                    return all();
                }
                return changed;
            }
            if pass == 0 {
                self.clear();
                return all();
            }
            // Spread the full rescan across `rescan_slices` passes (by slot
            // index) so every slot is revisited every `rescan_slices` passes
            // without stalling a single frame on ~80,000 views.
            let mut due = changed;
            let slices = self.rescan_slices as u32;
            let part = (pass % self.rescan_slices) as u32;
            self.rescan_slice(all(), part, slices, &mut due);
            if due.len() > 1 {
                due.sort_unstable();
                due.dedup();
            }
            return due;
        }
        let finished = self.net_parts.1 > 0 && self.net_parts.0 == self.net_parts.1;
        if finished {
            self.net_parts = (0, 0);
        }
        let Some(forgotten) = forgotten else {
            self.net_cancel();
            return self.look_at_all(all());
        };
        let mut all = Some(all);
        if self.rescan_slices <= 1 && pass.is_multiple_of(FULL_EVERY) {
            let all = all.take().map_or_else(Vec::new, |all| all());
            if self.net_spread == 0 || pass == 0 {
                self.net_cancel();
                return self.look_at_all(all);
            }
            self.net_start(all);
        }
        let mut due = changed;
        self.net_take(&mut due, left);
        if self.rescan_slices > 1
            && pass > 0
            && let Some(all) = all
        {
            let stride = (FULL_EVERY / self.rescan_slices).max(1);
            if pass.is_multiple_of(stride) {
                let slices = self.rescan_slices as u32;
                let part = ((pass / stride) % self.rescan_slices) as u32;
                self.rescan_slice(all(), part, slices, &mut due);
            }
        }
        for e in forgotten {
            if let Some(slots) = self.by_entry.remove(&e) {
                // Only those whose record still names the entry.
                due.extend(
                    slots
                        .into_iter()
                        .filter(|s| self.record_of(*s).is_some_and(|r| entry(r) == Some(e))),
                );
            }
        }
        let scan = self.scan_every == 1 || pass.is_multiple_of(self.scan_every);
        // `VICTORY_HEAP_PASS_SPREAD`: the written ranges scanned a share a pass (`spread`).
        let spread_mode = spread::mode();
        let spread = self.spread_scan(pass, spread_mode, dirty_slots, &mut record, &mut due);
        if scan && spread.is_none() {
            match dirty_slots {
                Some(ranges) => {
                    for &(lo, hi) in ranges {
                        if lo >= hi {
                            continue;
                        }
                        for (&slot, kept) in self.slots.range(lo..hi) {
                            if record(slot) != Some(kept.record) {
                                due.push(slot);
                            }
                        }
                    }
                }
                None => {
                    for (&slot, kept) in &self.slots {
                        if record(slot) != Some(kept.record) {
                            due.push(slot);
                        }
                    }
                }
            }
        }
        if self.spread_orphans(pass, spread_mode, &mut due) {
        } else if scan && spread.is_none() {
            match dirty_slots {
                Some(ranges) => {
                    for &(lo, hi) in ranges {
                        if lo >= hi {
                            continue;
                        }
                        for (&slot, &seen) in self.orphans.range(lo..hi) {
                            if record(slot) != Some(seen) {
                                due.push(slot);
                            }
                        }
                    }
                }
                None => {
                    for (&slot, &seen) in &self.orphans {
                        if record(slot) != Some(seen) {
                            due.push(slot);
                        }
                    }
                }
            }
        }
        if due.len() > 1 {
            due.sort_unstable();
            due.dedup();
        }
        due
    }

    fn record_of(&self, slot: u32) -> Option<Record> {
        self.slots
            .get(&slot)
            .map(|s| s.record)
            .or_else(|| self.orphans.get(&slot).copied())
    }

    fn clear(&mut self) {
        self.last_all = true;
        self.slots.clear();
        self.copies.clear();
        self.orphans.clear();
        self.by_entry.clear();
    }

    /// Rescans slots whose index modulo `slices` equals `part`: forgets any
    /// kept or orphan slot in that slice absent from sorted `all`, and appends
    /// the live slots in that slice to `due`.
    fn rescan_slice(&mut self, all: Vec<u32>, part: u32, slices: u32, due: &mut Vec<u32>) {
        let stale: Vec<u32> = self
            .slots
            .keys()
            .chain(self.orphans.keys())
            .copied()
            .filter(|&index| index % slices == part && all.binary_search(&index).is_err())
            .collect();
        for index in stale {
            self.forget(index);
        }
        due.extend(all.into_iter().filter(|&index| index % slices == part));
    }

    /// What slot `slot` held is let go (it is looked at now).
    pub(crate) fn forget(&mut self, slot: u32) {
        self.orphans.remove(&slot);
        let Some(old) = self.slots.remove(&slot) else {
            return;
        };
        if let Some(copy) = self.copies.get_mut(&old.copy) {
            copy.slots.remove(&slot);
            if copy.slots.is_empty() {
                self.copies.remove(&old.copy);
            } else {
                let before = old.from <= copy.from || old.to >= copy.to;
                copy.exclude(old.from, old.to, before);
            }
        }
    }

    /// Slot `slot` (with `record`, naming table entry `entry`) reads title
    /// memory `[from, to)` through host copy `copy` (`key`: its identity);
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn keep(
        &mut self,
        slot: u32,
        key: usize,
        copy: &C,
        [from, to]: [u64; 2],
        record: Record,
        entry: Option<u32>,
    ) {
        if let Some(old) = self.slots.get_mut(&slot)
            && old.copy == key
        {
            let record_changed = old.record != record;
            let (old_from, old_to) = (old.from, old.to);
            old.from = from;
            old.to = to;
            old.record = record;
            if let Some(c) = self.copies.get_mut(&key)
                && (old_from, old_to) != (from, to)
            {
                let before = (old_from <= c.from && from > old_from) || (old_to >= c.to && to < old_to);
                // In first: a range that grows past an end takes it over before the old goes.
                c.include(from, to);
                c.exclude(old_from, old_to, before);
            }
            if record_changed {
                self.note_entry(slot, entry);
            }
            return;
        }
        self.forget(slot);
        self.note_entry(slot, entry);
        self.slots.insert(slot, Slot { copy: key, from, to, record });
        let c = self.copies.entry(key).or_insert_with(|| Copy {
            copy: copy.clone(),
            slots: HashSet::new(),
            from: u64::MAX,
            to: 0,
            stale: false,
            at_ends: [0; 2],
        });
        c.slots.insert(slot);
        c.include(from, to);
    }

    /// Slot `slot` holds a buffer view whose memory has no host copy yet.
    pub(crate) fn orphan(&mut self, slot: u32, record: Record, entry: Option<u32>) {
        if self.orphans.get(&slot) == Some(&record) {
            return;
        }
        self.forget(slot);
        self.note_entry(slot, entry);
        self.orphans.insert(slot, record);
    }

    fn note_entry(&mut self, slot: u32, entry: Option<u32>) {
        // Only kept with the incremental pass (the old one does not use it).
        if let Some(e) = entry
            && !self.full
        {
            // (Maybe twice: the pass's set of due slots takes it once.)
            self.by_entry.entry(e).or_default().push(slot);
        }
    }

    /// The views kept.
    /// The kept slots (slot, copy key, range, record) and orphans, for tests comparing passes.
    #[cfg(test)]
    pub(crate) fn kept_records(&self) -> (Vec<(u32, usize, u64, u64, Record)>, Vec<(u32, Record)>) {
        (
            self.slots.iter().map(|(&s, k)| (s, k.copy, k.from, k.to, k.record)).collect(),
            self.orphans.iter().map(|(&s, &r)| (s, r)).collect(),
        )
    }

    pub(crate) fn views(&self) -> usize {
        self.slots.len()
    }

    /// Visits each host copy and the span its views read: `(&copy, from, to)`,
    /// recomputing stale spans in place without allocating a `Vec` or cloning `C`.
    pub(crate) fn for_each_span(&mut self, mut f: impl FnMut(&C, u64, u64)) {
        let slots = &self.slots;
        for c in self.copies.values_mut() {
            if c.stale {
                c.rebuild(slots);
            }
            f(&c.copy, c.from, c.to);
        }
    }

    /// Per host copy, the span its views read: `(copy, from, to)`.
    #[cfg(test)]
    pub(crate) fn spans(&mut self) -> Vec<(C, u64, u64)> {
        if self.full {
            // As the old pass did: from every view, every pass.
            let mut spans: HashMap<usize, (u64, u64)> = HashMap::new();
            for s in self.slots.values() {
                let span = spans.entry(s.copy).or_insert((s.from, s.to));
                span.0 = span.0.min(s.from);
                span.1 = span.1.max(s.to);
            }
            return spans
                .into_iter()
                .filter_map(|(key, (from, to))| Some((self.copies.get(&key)?.copy.clone(), from, to)))
                .collect();
        }
        let slots = &self.slots;
        self.copies
            .values_mut()
            .map(|c| {
                if c.stale {
                    c.rebuild(slots);
                }
                (c.copy.clone(), c.from, c.to)
            })
            .collect()
    }
}

/// (feedcard, #88) `VICTORY_HEAP_KEEP_BATCH`: a pass's keeps applied after its makes.
#[path = "heap_pass_batch.rs"]
pub(crate) mod batch;
/// (heappass, #481) `VICTORY_HEAP_PASS_SPREAD`: the every-16th-pass work spread over the passes.
#[path = "heap_pass_spread.rs"]
pub(crate) mod spread;

#[cfg(test)]
mod tests {
    use super::*;

    /// A heap of slots with records, as title memory holds them.
    struct Heap {
        records: HashMap<u32, Record>,
    }

    impl Heap {
        fn record(&self, slot: u32) -> Option<Record> {
            self.records.get(&slot).copied()
        }
    }

    fn entry(r: Record) -> Option<u32> {
        Some(r[1])
    }

    /// One pass: plans, then "looks" at each due slot: a slot reads 16
    /// bytes from `slot * 16` of copy `slot / 4`.
    fn pass(p: &mut Picked<u32>, heap: &Heap, changed: Vec<u32>, forgotten: Vec<u32>) -> Vec<u32> {
        p.note_forgotten(Some(&forgotten));
        let due = p.plan(
            changed,
            || {
                let mut all: Vec<u32> = heap.records.keys().copied().collect();
                all.sort_unstable();
                all
            },
            |s| heap.record(s),
            entry,
        );
        for &slot in &due {
            let Some(record) = heap.record(slot) else {
                p.forget(slot);
                continue;
            };
            let copy = slot / 4;
            let from = u64::from(slot) * 16;
            p.keep(slot, copy as usize, &copy, [from, from + 16], record, entry(record));
        }
        due
    }

    fn heap(n: u32) -> Heap {
        Heap {
            records: (0..n).map(|s| (s, [1, 100 + s, 1])).collect(),
        }
    }

    #[test]
    fn only_slots_changed_since_the_last_pass_are_looked_at_again() {
        let mut heap = heap(64);
        let mut p = Picked::new(false);
        // The first pass looks at all of them.
        assert_eq!(pass(&mut p, &heap, vec![], vec![]).len(), 64);
        assert_eq!(p.views(), 64);
        // Nothing changed: nothing is looked at.
        assert!(pass(&mut p, &heap, vec![], vec![]).is_empty());
        // A view written through the API.
        heap.records.insert(5, [1, 500, 1]);
        assert_eq!(pass(&mut p, &heap, vec![5], vec![]), vec![5]);
        // A record copied past the API: found by its words alone.
        heap.records.insert(9, [1, 900, 1]);
        assert_eq!(pass(&mut p, &heap, vec![], vec![]), vec![9]);
        // The resource of entry 117 (slot 17) released: the record is as
        // it was, the slot is looked at all the same; slot 5 no longer
        // names its old entry 105 and is not.
        assert_eq!(pass(&mut p, &heap, vec![], vec![117, 105]), vec![17]);
        // And the next pass leaves them alone again.
        assert!(pass(&mut p, &heap, vec![], vec![]).is_empty());
    }

    #[test]
    fn a_slot_that_went_shrinks_its_copy_span() {
        let mut heap = heap(8);
        let mut p = Picked::new(false);
        pass(&mut p, &heap, vec![], vec![]);
        let span = |p: &mut Picked<u32>, copy: u32| p.spans().into_iter().find(|s| s.0 == copy).map(|s| (s.1, s.2));
        assert_eq!(span(&mut p, 1), Some((64, 128)));
        heap.records.remove(&7);
        pass(&mut p, &heap, vec![7], vec![]);
        assert_eq!(span(&mut p, 1), Some((64, 112)));
        for s in 4..7 {
            heap.records.remove(&s);
        }
        pass(&mut p, &heap, vec![4, 5, 6], vec![]);
        assert_eq!(span(&mut p, 1), None);
        assert_eq!(span(&mut p, 0), Some((0, 64)));
    }

    #[test]
    fn orphans_are_tried_again_every_16_passes_and_all_slots_now_and_then() {
        let heap = heap(4);
        let mut p: Picked<u32> = Picked::new(false);
        let _ = p.plan(vec![], || vec![0, 1, 2, 3], |s| heap.record(s), entry);
        for s in 0..3 {
            p.keep(s, 0, &0, [0, 16], heap.record(s).unwrap(), None);
        }
        p.orphan(3, heap.record(3).unwrap(), None);
        for n in 1..FULL_EVERY {
            let due = p.plan(vec![], || vec![0, 1, 2, 3], |s| heap.record(s), entry);
            let want: Vec<u32> = if n.is_multiple_of(ORPHANS_EVERY) { vec![3] } else { vec![] };
            assert_eq!(due, want, "pass {n}");
        }
        let due = p.plan(vec![], || vec![0, 1, 2, 3], |s| heap.record(s), entry);
        assert_eq!(due, vec![0, 1, 2, 3]);
    }

    #[test]
    fn the_old_pass_looks_at_all_every_16_passes() {
        let heap = heap(4);
        let mut p: Picked<u32> = Picked::new(true);
        for n in 0..40u64 {
            let due = p.plan(vec![2], || vec![0, 1, 2, 3], |s| heap.record(s), entry);
            let want: Vec<u32> = if n.is_multiple_of(ORPHANS_EVERY) { vec![0, 1, 2, 3] } else { vec![2] };
            assert_eq!(due, want, "pass {n}");
        }
    }

    #[test]
    fn updating_a_slot_in_place_keeps_copy_clean_unless_span_shrinks() {
        let mut p: Picked<u32> = Picked::new(false);
        p.keep(0, 1, &1, [0, 32], [1, 10, 1], Some(10));
        p.keep(1, 1, &1, [32, 64], [1, 11, 1], Some(11));
        assert!(!p.copies[&1].stale);
        // Same span with a new record does not mark the copy stale.
        p.keep(0, 1, &1, [0, 32], [1, 20, 1], Some(20));
        assert!(!p.copies[&1].stale);
        assert_eq!(p.spans(), vec![(1, 0, 64)]);
        // Expanding the span keeps it clean and updates the bounds.
        p.keep(1, 1, &1, [32, 96], [1, 21, 1], Some(21));
        assert!(!p.copies[&1].stale);
        assert_eq!(p.spans(), vec![(1, 0, 96)]);
        // Shrinking an endpoint marks it stale and recomputes on spans().
        p.keep(1, 1, &1, [32, 48], [1, 22, 1], Some(22));
        assert!(p.copies[&1].stale);
        assert_eq!(p.spans(), vec![(1, 0, 48)]);
    }

    #[test]
    fn dirty_ranges_scan_only_slots_within_ranges_and_none_scans_all() {
        let mut heap = heap(512);
        let mut p = Picked::new(false);
        assert_eq!(pass(&mut p, &heap, vec![], vec![]).len(), 512);
        heap.records.insert(15, [1, 1500, 1]);
        heap.records.insert(500, [1, 5000, 1]);
        let mut probed = Vec::new();
        let due = p.plan_in_ranges(
            vec![],
            || vec![],
            |s| {
                probed.push(s);
                heap.record(s)
            },
            entry,
            Some(&[(10, 20)]),
        );
        assert_eq!(due, vec![15]);
        assert!(probed.iter().all(|&s| (10..20).contains(&s)));
        assert!(!probed.contains(&500));
        let r15 = heap.record(15).unwrap();
        p.keep(15, 15 / 4, &(15 / 4), [15 * 16, 16 * 16], r15, entry(r15));
        let due = p.plan_in_ranges(vec![], || vec![], |s| heap.record(s), entry, None);
        assert_eq!(due, vec![500]);
    }

    /// (`VICTORY_HEAP_SPAN_COUNTS`, mandy `d367675c`) Random keeps and forgets of views of a
    /// few copies: with the switch on or off, every copy's span is the bounds of its slots'
    /// ranges at every step, and the switch works them out again less often.
    #[test]
    fn spans_with_end_counts_are_the_bounds_of_their_slots() {
        let mut rebuilds = [0usize; 2];
        for (n, on) in [false, true].into_iter().enumerate() {
            crate::heap_span_counts::with(on, || {
                let mut p: Picked<u32> = Picked::new(false);
                let mut seed = 0x9e37_79b9_u64;
                let mut next = |m: u64| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    seed % m
                };
                for _ in 0..20_000 {
                    let slot = next(300) as u32;
                    if next(4) == 0 {
                        p.forget(slot);
                    } else {
                        // Most views of a copy start at its start, as per-draw constants do.
                        let key = next(5) as usize;
                        let from = if next(3) == 0 { next(8) * 64 } else { 0 };
                        let to = from + 64 + next(4) * 64;
                        p.keep(slot, key, &(key as u32), [from, to], [1, slot, 1], None);
                    }
                    if next(16) == 0 {
                        let stale = p.copies.values().filter(|c| c.stale).count();
                        rebuilds[n] += stale;
                        let mut got = p.spans();
                        got.sort_unstable();
                        let mut want: BTreeMap<u32, (u64, u64)> = BTreeMap::new();
                        for s in p.slots.values() {
                            let w = want.entry(s.copy as u32).or_insert((u64::MAX, 0));
                            (w.0, w.1) = (w.0.min(s.from), w.1.max(s.to));
                        }
                        let want: Vec<(u32, u64, u64)> = want.into_iter().map(|(k, (f, t))| (k, f, t)).collect();
                        assert_eq!(got, want, "on: {on}");
                        for c in p.copies.values() {
                            let ends = c.slots.iter().filter_map(|s| p.slots.get(s));
                            let ends = ends.fold([0, 0], |[a, b], s| {
                                [a + u32::from(s.from == c.from), b + u32::from(s.to == c.to)]
                            });
                            assert_eq!(c.at_ends, ends, "on: {on}");
                        }
                    }
                }
            });
        }
        assert!(rebuilds[1] < rebuilds[0], "{rebuilds:?}");
    }

    #[test]
    fn for_each_span_matches_spans_for_both_modes_and_recomputes_stale() {
        let collect = |p: &mut Picked<u32>| {
            let mut out = Vec::new();
            p.for_each_span(|copy, from, to| out.push((*copy, from, to)));
            out.sort_unstable();
            out
        };
        let collect_spans = |p: &mut Picked<u32>| {
            let mut out = p.spans();
            out.sort_unstable();
            out
        };
        for full in [false, true] {
            let mut p: Picked<u32> = Picked::new(full);
            p.keep(0, 1, &1, [16, 48], [1, 10, 1], Some(10));
            p.keep(1, 1, &1, [32, 96], [1, 11, 1], Some(11));
            p.keep(2, 2, &2, [100, 200], [1, 12, 1], Some(12));
            assert_eq!(collect(&mut p), vec![(1, 16, 96), (2, 100, 200)]);
            assert_eq!(collect(&mut p), collect_spans(&mut p));
            // Shrink an endpoint in place -> marks stale, recomputed on visit.
            p.keep(1, 1, &1, [32, 64], [1, 13, 1], Some(13));
            assert!(p.copies[&1].stale);
            assert_eq!(collect(&mut p), vec![(1, 16, 64), (2, 100, 200)]);
            assert!(!p.copies[&1].stale);
            assert_eq!(collect(&mut p), collect_spans(&mut p));
            // Forgetting an endpoint shrinks copy 1; forgetting copy 2 removes it.
            p.forget(0);
            p.forget(2);
            assert_eq!(collect(&mut p), vec![(1, 32, 64)]);
            assert_eq!(collect(&mut p), collect_spans(&mut p));
        }
    }

    #[test]
    fn sliced_full_rescan_spreads_work_and_drops_removed_slots() {
        let mut heap = heap(16);
        let mut p: Picked<u32> = Picked::with_options(true, 1, 4);
        // Pass 0 populates all slots immediately.
        assert_eq!(pass(&mut p, &heap, vec![], vec![]).len(), 16);
        assert_eq!(p.views(), 16);
        // Remove slot 5 (5 % 4 == 1) without reporting it in `changed`.
        heap.records.remove(&5);
        // Passes 1..=4 visit slices 1, 2, 3, 0 — each at most 4 slots, covering
        // every live slot once across the 4 passes and dropping stale slot 5 on pass 1.
        let mut seen = Vec::new();
        for round in 1..=4u32 {
            let due = pass(&mut p, &heap, vec![], vec![]);
            assert!(
                due.len() <= 4,
                "round {round} scanned too many slots: {due:?}"
            );
            seen.extend(due);
            if round == 1 {
                assert_eq!(p.views(), 15, "stale slot 5 forgotten on slice 1");
            }
        }
        seen.sort_unstable();
        let expected: Vec<u32> = (0..16).filter(|&s| s != 5).collect();
        assert_eq!(seen, expected);
    }

    #[test]
    fn sliced_dirty_safety_net_avoids_single_frame_full_clear() {
        let mut heap = heap(32);
        // Set scan_every > FULL_EVERY so the periodic sliced safety net is what
        // visits every slot and drops the silently-removed slot 18.
        let mut p: Picked<u32> = Picked::with_options(false, FULL_EVERY + 1, 16);
        // Pass 0 initializes everything.
        assert_eq!(pass(&mut p, &heap, vec![], vec![]).len(), 32);
        assert_eq!(p.views(), 32);
        // Remove slot 18 (18 % 16 == 2) silently.
        heap.records.remove(&18);
        let mut rescanned = Vec::new();
        for n in 1..=FULL_EVERY {
            let due = pass(&mut p, &heap, vec![], vec![]);
            assert!(
                due.len() <= 2,
                "pass {n} rescanned more than one slice: {due:?}"
            );
            rescanned.extend(due);
        }
        rescanned.sort_unstable();
        rescanned.dedup();
        let expected: Vec<u32> = (0..32).filter(|&s| s != 18).collect();
        assert_eq!(rescanned, expected);
        assert_eq!(p.views(), 31);
    }

    /// One pass where a slot's record picks its copy and span (and, now
    /// and then, no copy: an orphan).
    fn varied_pass(p: &mut Picked<u32>, heap: &Heap, changed: Vec<u32>) -> Vec<u32> {
        p.note_forgotten(Some(&[]));
        let due = p.plan(
            changed,
            || {
                let mut all: Vec<u32> = heap.records.keys().copied().collect();
                all.sort_unstable();
                all
            },
            |s| heap.record(s),
            entry,
        );
        for &slot in &due {
            let Some(record) = heap.record(slot) else {
                p.forget(slot);
                continue;
            };
            if record[2] % 7 == 0 {
                p.orphan(slot, record, entry(record));
                continue;
            }
            let copy = slot / 4 + record[2] % 3;
            let from = u64::from(slot) * 16 + u64::from(record[2] % 5);
            p.keep(slot, copy as usize, &copy, [from, from + 16 + u64::from(record[2] % 11)], record, entry(record));
        }
        due
    }

    #[test]
    fn a_look_at_all_in_place_keeps_what_forgetting_first_does() {
        let mut heap = heap(600);
        let (mut forget, mut in_place) = (Picked::new(false), Picked::new(false));
        in_place.set_net_in_place(true);
        let mut seed = 0x1234_5678_9abc_def1u64;
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let mut alls = 0;
        for pass in 0..(3 * FULL_EVERY + 5) {
            // Records written past the API (found by the scan), slots gone
            // without a word, and new slots: the full look finds them all.
            let mut changed = Vec::new();
            for _ in 0..6 {
                let slot = next(700) as u32;
                match next(4) {
                    0 => {
                        heap.records.remove(&slot);
                    }
                    1 => {
                        heap.records.insert(slot, [1, 100 + slot, next(40) as u32]);
                        changed.push(slot);
                    }
                    _ => {
                        heap.records.insert(slot, [1, 100 + slot, next(40) as u32]);
                    }
                }
            }
            let a = varied_pass(&mut forget, &heap, changed.clone());
            let b = varied_pass(&mut in_place, &heap, changed);
            assert_eq!(a, b, "pass {pass}: slots looked at");
            assert_eq!(forget.last_all(), in_place.last_all(), "pass {pass}");
            alls += usize::from(in_place.last_all());
            let (mut sa, mut sb) = (forget.spans(), in_place.spans());
            sa.sort_unstable();
            sb.sort_unstable();
            assert_eq!(sa, sb, "pass {pass}: spans");
            assert_eq!(forget.views(), in_place.views(), "pass {pass}");
            assert_eq!(forget.orphans, in_place.orphans, "pass {pass}: orphans");
            let records = |p: &Picked<u32>| p.slots.iter().map(|(&s, k)| (s, k.copy, k.from, k.to, k.record)).collect::<Vec<_>>();
            assert_eq!(records(&forget), records(&in_place), "pass {pass}: slots kept");
        }
        assert_eq!(alls, 4);
    }

    #[test]
    fn the_spread_switch_parses_and_is_live() {
        assert_eq!(parse_net_spread(None), 0);
        assert_eq!(parse_net_spread(Some("0")), 0);
        assert_eq!(parse_net_spread(Some("x")), 0);
        assert_eq!(parse_net_spread(Some("1")), NET_SPREAD_DEFAULT);
        assert_eq!(parse_net_spread(Some(" 16384")), 16384);
        assert_eq!(parse_net_spread(Some("2")), 1024);
        victory_core::settings::check_live("VICTORY_HEAP_NET_SPREAD", "1", net_spread, 0, NET_SPREAD_DEFAULT);
    }

    /// (#115) A spread net looks at every slot of the net's start, `N` a pass in index order,
    /// lets go of what is kept of slots that went without a word, and leaves the passes
    /// before and after it as they were.
    #[test]
    fn a_spread_net_looks_at_every_slot_a_part_a_pass() {
        let mut heap = heap(1000);
        let mut p = Picked::new(false);
        p.set_net_spread(128);
        assert_eq!(pass(&mut p, &heap, vec![], vec![]).len(), 1000, "pass 0 looks at all at once");
        assert_eq!(p.net_part(), None);
        for _ in 1..FULL_EVERY - 1 {
            assert!(pass(&mut p, &heap, vec![], vec![]).is_empty());
        }
        // Slot 900 goes without a word (the record stays: only the net finds it), slot 3 is
        // written.
        let mut all_but: Vec<u32> = (0..1000).filter(|&s| s != 900).collect();
        heap.records.insert(3, [1, 333, 1]);
        assert_eq!(pass(&mut p, &heap, vec![3], vec![]), vec![3]);
        let gone = heap.records.remove(&900).unwrap();
        // The net's own pass and those after it: 128 slots each, in order.
        let mut seen = Vec::new();
        let net = |p: &mut Picked<u32>, heap: &Heap| {
            p.note_forgotten(Some(&[]));
            p.plan(vec![], || (0..1000).filter(|&s| s != 900).collect(), |s| heap.record(s), entry)
        };
        heap.records.insert(900, gone);
        for part in 1..=8u32 {
            let due = net(&mut p, &heap);
            assert_eq!(p.net_part(), Some((part, 8)), "part {part}");
            assert!(due.len() <= 128, "part {part}: {}", due.len());
            for &slot in &due {
                let record = heap.record(slot).unwrap();
                p.keep(slot, (slot / 4) as usize, &(slot / 4), [u64::from(slot) * 16, u64::from(slot) * 16 + 16], record, entry(record));
            }
            seen.extend(due);
        }
        all_but.sort_unstable();
        assert_eq!(seen, all_but, "every slot of the net's start once, in order");
        assert!(!p.slots.contains_key(&900), "the slot that held no view at the start was let go");
        assert!(net(&mut p, &heap).is_empty(), "the net is done");
        assert_eq!(p.net_part(), None);
    }

    /// (`VICTORY_HEAP_NET_LEFT_OUT`) With the switch, a spread net's parts leave out the slots
    /// left to their draws, and keep what they knew of them; without it, as before.
    #[test]
    fn a_spread_net_leaves_slots_left_to_draws_out_with_the_switch() {
        for on in [false, true] {
            NET_LEFT_OUT_FORCED.with(|c| c.set(Some(on)));
            let heap = heap(1000);
            let mut p = Picked::new(false);
            p.set_net_spread(128);
            assert_eq!(pass(&mut p, &heap, vec![], vec![]).len(), 1000);
            for _ in 1..FULL_EVERY {
                assert!(pass(&mut p, &heap, vec![], vec![]).is_empty());
            }
            let left = |s: u32| s % 3 == 0;
            let mut seen = Vec::new();
            while seen.is_empty() || p.net_part().is_some() {
                p.note_forgotten(Some(&[]));
                let due = p.plan_net_left(vec![], || (0..1000).collect(), |s| heap.record(s), entry, None, &left);
                if p.net_part().is_none() {
                    break;
                }
                seen.extend(due);
            }
            let want: Vec<u32> = (0..1000).filter(|&s| !on || !left(s)).collect();
            assert_eq!(seen, want, "on: {on}");
            assert_eq!(p.views(), 1000, "on: {on}: every slot still kept");
        }
        NET_LEFT_OUT_FORCED.with(|c| c.set(None));
    }

    /// A spread net ends where the net in place would: same slots, orphans and spans once
    /// it is done, whatever was written, copied past the API or went meanwhile.
    #[test]
    fn a_spread_net_ends_as_the_net_in_place() {
        let mut heap = heap(600);
        let (mut in_place, mut spread) = (Picked::new(false), Picked::new(false));
        in_place.set_net_in_place(true);
        spread.set_net_in_place(true);
        spread.set_net_spread(64);
        let mut seed = 0x0bad_cafe_1234_5679u64;
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let mut compared = 0;
        let mut parts_seen = 0;
        for pass in 0..4 * FULL_EVERY {
            let mut changed = Vec::new();
            let quiet = pass % FULL_EVERY < 20;
            for _ in 0..if quiet { 0 } else { 6 } {
                let slot = next(700) as u32;
                match next(4) {
                    0 => {
                        heap.records.remove(&slot);
                    }
                    1 => {
                        heap.records.insert(slot, [1, 100 + slot, next(40) as u32]);
                        changed.push(slot);
                    }
                    _ => {
                        if heap.records.contains_key(&slot) {
                            heap.records.insert(slot, [1, 100 + slot, next(40) as u32]);
                        }
                    }
                }
            }
            varied_pass(&mut in_place, &heap, changed.clone());
            varied_pass(&mut spread, &heap, changed);
            parts_seen += usize::from(spread.net_part().is_some());
            // Ten parts of 64 cover the net; compare once it is done and before the next.
            if pass % FULL_EVERY == 15 {
                compared += 1;
                let (mut sa, mut sb) = (in_place.spans(), spread.spans());
                sa.sort_unstable();
                sb.sort_unstable();
                assert_eq!(sa, sb, "pass {pass}: spans");
                assert_eq!(in_place.orphans, spread.orphans, "pass {pass}: orphans");
                let records = |p: &Picked<u32>| p.slots.iter().map(|(&s, k)| (s, k.copy, k.from, k.to, k.record)).collect::<Vec<_>>();
                assert_eq!(records(&in_place), records(&spread), "pass {pass}: slots kept");
            }
        }
        assert_eq!(compared, 4);
        assert!(parts_seen >= 3 * 5, "three spread nets in parts: {parts_seen}");
    }

    /// The diner's safety net in the pass's own part (plan, and taking each due slot in),
    /// at once vs spread: 140,000 slots over 6,000 copies. The game's pass also makes or
    /// checks a view per due slot (0.87 us a slot: 120 ms over 137,942 slots in `b5z/03_g0`
    /// f823), which scales with the slots a pass takes as this part does. Per setting, the
    /// best of 3 runs of the worst pass and of the net's whole time. Ignored (timing):
    /// `cargo test -p victory-gpu --lib heap_pass::tests::net_spread_bench -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn net_spread_bench() {
        const SLOTS: u32 = 140_000;
        let heap = Heap {
            records: (0..SLOTS).map(|s| (s, [1, 100_000 + s, 1])).collect(),
        };
        let all: Vec<u32> = (0..SLOTS).collect();
        for spread in [0, 4096, NET_SPREAD_DEFAULT, 16384] {
            let (mut worst, mut whole, mut most) = (f64::MAX, f64::MAX, 0);
            for _ in 0..3 {
                let mut p = Picked::new(false);
                p.set_net_in_place(true);
                p.set_net_spread(spread);
                let (mut w, mut sum, mut slots) = (0f64, 0f64, 0);
                for _ in 0..FULL_EVERY + 40 {
                    let began = std::time::Instant::now();
                    p.note_forgotten(Some(&[]));
                    // No page written (the game's pass reads only the written pages').
                    let due = p.plan_in_ranges(vec![], || all.clone(), |s| heap.record(s), entry, Some(&[]));
                    for &slot in &due {
                        let record = heap.record(slot).unwrap();
                        let from = u64::from(slot) * 16;
                        p.keep(slot, (slot / 24) as usize, &(slot / 24), [from, from + 16], record, entry(record));
                    }
                    let ms = began.elapsed().as_secs_f64() * 1e3;
                    if p.passes > 1 {
                        w = w.max(ms);
                        sum += ms;
                        slots = slots.max(due.len());
                    }
                }
                (worst, whole, most) = (worst.min(w), whole.min(sum), slots);
            }
            let game = most as f64 * 0.87e-3;
            println!(
                "spread {spread:>5}: most slots in a pass {most:>6} (game views at 0.87 us: {game:>5.1} ms), \
                 worst pass here {worst:>5.1} ms, all passes {whole:>6.1} ms"
            );
        }
    }

    /// Switched off while a net is under way: the rest is looked at in the next pass.
    #[test]
    fn a_spread_net_switched_off_finishes_at_once() {
        let heap = heap(1000);
        let mut p = Picked::new(false);
        p.set_net_spread(100);
        pass(&mut p, &heap, vec![], vec![]);
        for _ in 1..FULL_EVERY {
            pass(&mut p, &heap, vec![], vec![]);
        }
        assert_eq!(pass(&mut p, &heap, vec![], vec![]).len(), 100);
        assert_eq!(p.net_part(), Some((1, 10)));
        p.set_net_spread(0);
        assert_eq!(pass(&mut p, &heap, vec![], vec![]).len(), 900);
        assert_eq!(p.net_part(), Some((10, 10)));
        assert!(pass(&mut p, &heap, vec![], vec![]).is_empty());
    }
}
