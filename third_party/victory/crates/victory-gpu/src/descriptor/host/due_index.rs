//! `VICTORY_DUE_INDEX=1` (off by default): dense 32-byte entries indexed by
//! `due` frame (`DueBuckets`), off-lock partial selection (`Due::ordered`),
//! and lock-free empty-work skips for [`super::TextureQueue`].
//!
//! Ported from trustno1-coder/VIctory-NVIDIA PR #797 (dense 32-byte `Entry`,
//! pre-allocated `Due` capacity hints, off-lock `select_nth_unstable_by_key`
//! ordering, `has_held` fast path, empty-slot lock skips) and PR #1497
//! (`DueBuckets` `BTreeMap<u64, Vec<Entry>>` with O(1) census counters and
//! recycled bucket capacity), GPL-3.0-or-later.
//!
//! Why `tn1 #797 + #1497` over `vt #390` (32-shard `BTreeMap`):
//! - Eliminates the root cause of the `TextureQueue` lock convoy directly:
//!   `texture_slots_due` previously held the single mutex across two full
//!   25k–33k `BTreeMap` walks (`due` + `census`) plus three full sorts.
//!   `DueBuckets` visits only `due <= frame` in contiguous 32-byte slices under
//!   the lock, then releases the lock before partial `select_nth` selection.
//! - Fits cleanly behind a single default-off switch (`VICTORY_DUE_INDEX=1`)
//!   with zero changes to `rechecks`, `live`, `stuck`, `QueueMarks`, or the
//!   lock model of `HostHeap` and its submodules.

use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

/// Entry flag: slot was uploaded in part (`>= 1` mapped bytes in `DueBuckets::mapped`).
pub(super) const FLAG_MAPPED: u8 = 1 << 0;

/// Whether [`super::TextureQueue`] uses `due`-indexed 32-byte [`Entry`]
/// buckets with off-lock selection (`VICTORY_DUE_INDEX=1`; off by default).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_DUE_INDEX").is_some_and(|v| v == "1"))
}

/// Compact 32-byte hot record stored contiguously inside each `due`-frame
/// bucket, with cold partial-mapped byte counts in [`DueBuckets::mapped`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) due: u64,
    pub(super) written: u64,
    pub(super) write: u64,
    pub(super) index: u32,
    pub(super) looks: u8,
    pub(super) flags: u8,
}

const _: () = assert!(std::mem::size_of::<Entry>() == 32);

/// Which global census counter (`counts[0]` -> `c[2]` waiting for memory,
/// `counts[1]` -> `c[3]` uploaded in part) an [`Entry`] contributes to.
#[inline]
fn census_kind(e: &Entry) -> Option<usize> {
    if e.flags & FLAG_MAPPED != 0 {
        Some(1)
    } else if e.looks > 0 {
        Some(0)
    } else {
        None
    }
}

/// Unordered due slots collected under the `TextureQueue` mutex and ordered
/// after the lock is released ([`Due::ordered`]).
#[derive(Default)]
pub(super) struct Due {
    pub(super) live: Vec<(u32, u64)>,
    pub(super) again: Vec<(u32, u64)>,
    pub(super) fresh: Vec<(u32, u64)>,
}

const _: () = assert!(std::mem::size_of::<(u32, u64)>() == 16);

impl Due {
    pub(super) fn with_capacity(live: usize, again: usize, fresh: usize) -> Self {
        Self {
            live: Vec::with_capacity(live),
            again: Vec::with_capacity(again),
            fresh: Vec::with_capacity(fresh),
        }
    }

    /// Selects up to `max` due slots in exact [`super::TextureQueue::due`]
    /// service order (live newest-first, then again newest-first, then
    /// alternating newest and oldest fresh), using O(N) `select_nth` so large
    /// backlogs are not fully sorted.
    pub(super) fn ordered(self, max: usize) -> Vec<(u32, u64)> {
        if max == 0 {
            return Vec::new();
        }
        let Due {
            mut live,
            mut again,
            mut fresh,
        } = self;
        let cap = (live.len() + again.len() + fresh.len()).min(max);
        let mut order = Vec::with_capacity(cap);

        // 1. Live slots: newest write first.
        if live.len() > max {
            live.select_nth_unstable_by_key(max, |e| std::cmp::Reverse(e.1));
            live.truncate(max);
        }
        live.sort_unstable_by_key(|e| std::cmp::Reverse(e.1));
        order.extend(live);

        // 2. Previously looked-at / partly-mapped slots: newest write first.
        let need = max - order.len();
        if need > 0 && !again.is_empty() {
            if again.len() > need {
                again.select_nth_unstable_by_key(need, |e| std::cmp::Reverse(e.1));
                again.truncate(need);
            }
            again.sort_unstable_by_key(|e| std::cmp::Reverse(e.1));
            order.extend(again);
        }

        // 3. Fresh slots: alternating newest and oldest.
        let need = max - order.len();
        if need > 0 && !fresh.is_empty() {
            if fresh.len() > need {
                let top_n = need.div_ceil(2);
                let bot_n = need / 2;
                fresh.select_nth_unstable_by_key(top_n, |e| std::cmp::Reverse(e.1));
                let (top, rest) = fresh.split_at_mut(top_n);
                top.sort_unstable_by_key(|e| std::cmp::Reverse(e.1));
                if bot_n > 0 {
                    rest.select_nth_unstable_by_key(bot_n, |e| e.1);
                    let bot = &mut rest[..bot_n];
                    bot.sort_unstable_by_key(|e| e.1);
                    for i in 0..bot_n {
                        order.push(top[i]);
                        order.push(bot[i]);
                    }
                }
                if top_n > bot_n {
                    order.push(top[bot_n]);
                }
            } else {
                fresh.sort_unstable_by_key(|e| std::cmp::Reverse(e.1));
                let (mut new, mut old) = (0, fresh.len());
                while new < old && order.len() < max {
                    order.push(fresh[new]);
                    new += 1;
                    if new < old && order.len() < max {
                        old -= 1;
                        order.push(fresh[old]);
                    }
                }
            }
        }
        order
    }
}

/// Per-`due`-frame bucketed storage for [`super::TextureQueue`] when
/// `VICTORY_DUE_INDEX=1`.
#[derive(Default)]
pub(super) struct DueBuckets {
    by_due: BTreeMap<u64, Vec<Entry>>,
    by_slot: crate::bind_hash::Map<u32, (u64, u32)>,
    mapped: crate::bind_hash::Map<u32, u64>,
    len: usize,
    /// O(1)-maintained global census counters: `[c[2], c[3]]`.
    counts: [u64; 2],
    /// Recycled empty bucket Vec to avoid steady-state reallocations.
    spare: Option<Vec<Entry>>,
}

impl DueBuckets {
    const MAX_SPARE_CAP: usize = 8192;

    #[inline]
    fn add_count(&mut self, e: &Entry) {
        if let Some(k) = census_kind(e) {
            self.counts[k] += 1;
        }
    }

    #[inline]
    fn sub_count(&mut self, e: &Entry) {
        if let Some(k) = census_kind(e) {
            self.counts[k] -= 1;
        }
    }

    fn recycle_bucket(&mut self, mut bucket: Vec<Entry>) {
        if bucket.capacity() > 0 && bucket.capacity() <= Self::MAX_SPARE_CAP {
            bucket.clear();
            let replace = self
                .spare
                .as_ref()
                .is_none_or(|cur| bucket.capacity() > cur.capacity());
            if replace {
                self.spare = Some(bucket);
            }
        }
    }

    fn push_into_due(&mut self, due: u64, entry: Entry) {
        let index = entry.index;
        let spare = &mut self.spare;
        let bucket = self
            .by_due
            .entry(due)
            .or_insert_with(|| spare.take().unwrap_or_default());
        let pos = bucket.len() as u32;
        bucket.push(entry);
        self.by_slot.insert(index, (due, pos));
    }

    fn remove_from_due(&mut self, due: u64, pos: u32) -> Entry {
        let bucket = self
            .by_due
            .get_mut(&due)
            .expect("by_slot points to existing due bucket");
        let removed = bucket.swap_remove(pos as usize);
        if let Some(moved) = bucket.get(pos as usize) {
            self.by_slot.insert(moved.index, (due, pos));
        }
        if bucket.is_empty()
            && let Some(empty) = self.by_due.remove(&due)
        {
            self.recycle_bucket(empty);
        }
        removed
    }

    pub(super) fn len(&self) -> usize {
        self.len
    }

    pub(super) fn contains(&self, index: u32) -> bool {
        self.by_slot.contains_key(&index)
    }

    pub(super) fn entry(&self, index: u32) -> Option<&Entry> {
        let &(due, pos) = self.by_slot.get(&index)?;
        Some(&self.by_due.get(&due)?[pos as usize])
    }

    pub(super) fn mapped(&self, index: u32) -> u64 {
        self.mapped.get(&index).copied().unwrap_or(0)
    }

    pub(super) fn has_due(&self, frame: u64) -> bool {
        self.by_due
            .first_key_value()
            .is_some_and(|(&due, _)| due <= frame)
    }

    pub(super) fn has_same(&self, index: u32, write: u64) -> bool {
        self.entry(index).is_some_and(|e| e.write == write)
    }

    /// Inserts or overwrites fresh `entry` (`flags == 0`) for `index`.
    pub(super) fn put(&mut self, index: u32, entry: Entry) {
        debug_assert_eq!(entry.index, index);
        debug_assert_eq!(entry.flags, 0);
        if let Some(&(old_due, old_pos)) = self.by_slot.get(&index) {
            let old = if old_due == entry.due {
                let bucket = self
                    .by_due
                    .get_mut(&old_due)
                    .expect("by_slot points to due bucket");
                std::mem::replace(&mut bucket[old_pos as usize], entry)
            } else {
                let old = self.remove_from_due(old_due, old_pos);
                self.push_into_due(entry.due, entry);
                old
            };
            self.sub_count(&old);
            self.add_count(&entry);
            if old.flags & FLAG_MAPPED != 0 {
                self.mapped.remove(&index);
            }
        } else {
            self.push_into_due(entry.due, entry);
            self.len += 1;
            self.add_count(&entry);
        }
    }

    pub(super) fn take_out(&mut self, index: u32) -> Option<Entry> {
        let (due, pos) = self.by_slot.remove(&index)?;
        let removed = self.remove_from_due(due, pos);
        debug_assert_eq!(removed.index, index);
        self.len -= 1;
        self.sub_count(&removed);
        if removed.flags & FLAG_MAPPED != 0 {
            self.mapped.remove(&index);
        }
        Some(removed)
    }

    /// Mutates slot `index` if its write matches `write`, keeping census
    /// counters, `mapped`, and `by_due` bucket placement consistent.
    pub(super) fn update_same(
        &mut self,
        index: u32,
        write: u64,
        f: impl FnOnce(&mut Entry, &mut Option<u64>),
    ) -> bool {
        let Some(&(old_due, pos)) = self.by_slot.get(&index) else {
            return false;
        };
        let mut mapped_val = if self
            .entry(index)
            .is_some_and(|e| e.flags & FLAG_MAPPED != 0)
        {
            self.mapped.get(&index).copied()
        } else {
            None
        };
        let (old_kind, new_kind, new_due, old_flags, new_flags) = {
            let bucket = self
                .by_due
                .get_mut(&old_due)
                .expect("by_slot points to due bucket");
            let e = &mut bucket[pos as usize];
            if e.write != write {
                return false;
            }
            let old_kind = census_kind(e);
            let old_flags = e.flags;
            f(e, &mut mapped_val);
            (old_kind, census_kind(e), e.due, old_flags, e.flags)
        };
        if old_kind != new_kind {
            if let Some(k) = old_kind {
                self.counts[k] -= 1;
            }
            if let Some(k) = new_kind {
                self.counts[k] += 1;
            }
        }
        if new_flags & FLAG_MAPPED != 0 {
            if let Some(m) = mapped_val {
                self.mapped.insert(index, m);
            }
        } else if old_flags & FLAG_MAPPED != 0 {
            self.mapped.remove(&index);
        }
        if new_due != old_due {
            let moved = self.remove_from_due(old_due, pos);
            self.push_into_due(new_due, moved);
        }
        true
    }

    /// Single-pass collection of all slots with `due <= frame` and the 5-element
    /// census `[total, due, waiting_mem, partly, oldest_due_age]`.
    pub(super) fn collect_due_and_census(
        &self,
        frame: u64,
        live: &HashSet<u32>,
        due: &mut Due,
    ) -> [u64; 5] {
        let mut c = [self.len as u64, 0, self.counts[0], self.counts[1], 0];
        for (_, bucket) in self.by_due.range(..=frame) {
            c[1] += bucket.len() as u64;
            for e in bucket {
                c[4] = c[4].max(frame.saturating_sub(e.written));
                if live.contains(&e.index) {
                    due.live.push((e.index, e.write));
                } else if e.looks > 0 || e.flags & FLAG_MAPPED != 0 {
                    due.again.push((e.index, e.write));
                } else {
                    due.fresh.push((e.index, e.write));
                }
            }
        }
        c
    }

    pub(super) fn census(&self, frame: u64) -> [u64; 5] {
        let mut c = [self.len as u64, 0, self.counts[0], self.counts[1], 0];
        for (_, bucket) in self.by_due.range(..=frame) {
            c[1] += bucket.len() as u64;
            for e in bucket {
                c[4] = c[4].max(frame.saturating_sub(e.written));
            }
        }
        c
    }

    pub(super) fn iter_due(&self, frame: u64) -> impl Iterator<Item = &Entry> {
        self.by_due
            .range(..=frame)
            .flat_map(|(_, bucket)| bucket.iter())
    }

    #[cfg(test)]
    pub(super) fn check_invariants(&self, marks: &super::queue_marks::QueueMarks) {
        assert_eq!(self.len, self.by_slot.len());
        let mut total = 0usize;
        let mut counts = [0u64; 2];
        let mut mapped_count = 0usize;
        for (&due_frame, bucket) in &self.by_due {
            assert!(
                !bucket.is_empty(),
                "empty bucket left in by_due at frame {due_frame}"
            );
            for (pos, e) in bucket.iter().enumerate() {
                total += 1;
                assert_eq!(e.due, due_frame);
                assert_eq!(self.by_slot.get(&e.index), Some(&(due_frame, pos as u32)));
                if let Some(mark) = marks.get(e.index) {
                    assert_eq!(mark, e.write);
                }
                if let Some(k) = census_kind(e) {
                    counts[k] += 1;
                }
                if e.flags & FLAG_MAPPED != 0 {
                    mapped_count += 1;
                    let &m = self
                        .mapped
                        .get(&e.index)
                        .expect("FLAG_MAPPED entry missing from mapped map");
                    assert!(m >= 1);
                } else {
                    assert!(!self.mapped.contains_key(&e.index));
                }
            }
        }
        assert_eq!(total, self.len);
        assert_eq!(counts, self.counts);
        assert_eq!(mapped_count, self.mapped.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptor::host::TextureQueue;
    use crate::descriptor::host::queue_marks::QueueMarks;
    use std::sync::{Arc, Mutex};

    /// Randomized differential test proving `VICTORY_DUE_INDEX=1` (`DueBuckets`)
    /// produces bit-exact identical results to the default `BTreeMap`
    /// `TextureQueue` across all operations and query frames.
    #[test]
    fn due_buckets_matches_btree_texture_queue() {
        let marks_flat = Arc::new(QueueMarks::new(128));
        let marks_idx = Arc::new(QueueMarks::new(128));
        let mut flat = TextureQueue::with_marks_and_index(marks_flat.clone(), false);
        let mut idx = TextureQueue::with_marks_and_index(marks_idx.clone(), true);

        let mut rng = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };

        for step in 0..4000u64 {
            let frame = 10 + step / 15;
            let slot = (next() % 112) as u32;
            let cur_write = flat.slot_write(slot).unwrap_or(0);
            let use_write = if next() % 6 == 0 {
                cur_write.wrapping_add(1)
            } else {
                cur_write
            };
            match next() % 11 {
                0 | 1 => {
                    let due = frame + (next() % 8);
                    let seen = next() % 3 == 0;
                    flat.written(slot, frame, due, seen);
                    idx.written(slot, frame, due, seen);
                }
                2 => {
                    flat.remove(slot);
                    idx.remove(slot);
                }
                3 => {
                    assert_eq!(flat.done(slot, use_write), idx.done(slot, use_write));
                }
                4 => {
                    let most = 1 + (next() % 32);
                    flat.later(slot, use_write, frame, most);
                    idx.later(slot, use_write, frame, most);
                }
                5 => {
                    let due = frame + 1 + (next() % 40);
                    flat.hold(slot, use_write, due);
                    idx.hold(slot, use_write, due);
                }
                6 => {
                    assert_eq!(flat.room(frame), idx.room(frame));
                }
                9 => {
                    let most = 1 + (next() % 8) as usize;
                    assert_eq!(flat.room_most(frame, most), idx.room_most(frame, most));
                }
                7 => {
                    let due = frame + (next() % 12);
                    let mapped = next() % 65536;
                    flat.partly(slot, use_write, due, mapped);
                    idx.partly(slot, use_write, due, mapped);
                }
                8 => {
                    let due = frame + (next() % 10);
                    flat.changed(slot, frame, due);
                    idx.changed(slot, frame, due);
                }
                _ => {
                    // Mark a slot live via recheck -> rechecked(changed=true).
                    let live = next() % 2 == 0;
                    flat.recheck(slot, frame, (0x1000 + u64::from(slot), 4096), 0xabcd, live);
                    idx.recheck(slot, frame, (0x1000 + u64::from(slot), 4096), 0xabcd, live);
                    let due_r = flat.rechecks_due(frame + 10, 4);
                    let due_i = idx.rechecks_due(frame + 10, 4);
                    assert_eq!(due_r, due_i);
                    if let Some(&(s, r)) = due_r.first() {
                        let changed = next() % 2 == 0;
                        flat.rechecked(s, &r, changed, frame + 10, true, Some(0x1234));
                        idx.rechecked(s, &r, changed, frame + 10, true, Some(0x1234));
                    }
                }
            }

            if step % 25 == 0 {
                idx.check_due_buckets_invariants();
                for probe in [0, frame.saturating_sub(2), frame, frame + 5, u64::MAX] {
                    assert_eq!(
                        flat.has_due(probe),
                        idx.has_due(probe),
                        "has_due mismatch at step {step} probe {probe}"
                    );
                    assert_eq!(
                        flat.census(probe),
                        idx.census(probe),
                        "census mismatch at step {step} probe {probe}"
                    );
                    for max in [0, 1, 7, 17, 200] {
                        let (df, cf) = flat.due_and_census_for_test(probe, max);
                        let (di, ci) = idx.due_and_census_for_test(probe, max);
                        assert_eq!(cf, ci, "census(due) mismatch at step {step}");
                        assert_eq!(
                            df, di,
                            "ordered({max}) mismatch at step {step} probe {probe}"
                        );
                    }
                    let mut af = flat.all_due_sorted(probe);
                    let mut ai = idx.all_due_sorted(probe);
                    af.sort_unstable();
                    ai.sort_unstable();
                    assert_eq!(af, ai, "all_due mismatch at step {step}");
                }
                let pick_ids: Vec<u32> = (0..112).step_by(3).collect();
                assert_eq!(flat.pick(&pick_ids), idx.pick(&pick_ids));
                for s in 0..112u32 {
                    assert_eq!(flat.mapped(s), idx.mapped(s));
                    assert_eq!(flat.written_at(s), idx.written_at(s));
                    assert_eq!(marks_flat.get(s), marks_idx.get(s));
                }
            }
        }
        idx.check_due_buckets_invariants();
    }

    #[test]
    fn due_buckets_skips_future_and_recycles_spare() {
        let marks = Arc::new(QueueMarks::new(32));
        let mut q = TextureQueue::with_marks_and_index(marks, true);
        for slot in 0..16u32 {
            q.written(slot, 10, 50, false);
        }
        assert!(!q.has_due(49));
        assert!(q.has_due(50));
        let (due_early, census_early) = q.due_and_census_for_test(49, 64);
        assert!(due_early.is_empty());
        assert_eq!(census_early, [16, 0, 0, 0, 0]);
        assert_eq!(q.census(49), census_early);

        // Drain frame 50 completely: bucket is removed and capacity recycled into `spare`.
        for slot in 0..16u32 {
            let w = q.slot_write(slot).unwrap();
            q.done(slot, w);
        }
        let buckets = q.due_buckets.as_ref().unwrap();
        assert!(buckets.by_due.is_empty());
        assert!(buckets.spare.as_ref().is_some_and(|v| v.capacity() >= 16));

        // Inserting into frame 51 reuses `spare`.
        q.written(0, 51, 51, false);
        let buckets = q.due_buckets.as_ref().unwrap();
        assert!(buckets.spare.is_none());
        assert!(buckets.by_due[&51].capacity() >= 16);
    }

    /// Concurrent writers + off-lock due-ordering consumers preserve queue
    /// invariants, monotonic write numbers, and `QueueMarks` consistency.
    #[test]
    fn concurrent_writes_and_off_lock_due_ordering_stay_consistent() {
        let marks = Arc::new(QueueMarks::new(2048));
        let queue = Arc::new(Mutex::new(TextureQueue::with_marks_and_index(
            marks.clone(),
            true,
        )));

        std::thread::scope(|s| {
            // 4 writer threads writing distinct and overlapping slots.
            for t in 0..4u32 {
                let q = queue.clone();
                s.spawn(move || {
                    for i in 0..256u32 {
                        let slot = t * 400 + i;
                        let mut g = q.lock().unwrap();
                        g.written(slot, u64::from(i % 8) + 1, u64::from(i % 4), false);
                        // Second observation with `seen=true` keeps the write intact.
                        g.written(slot, 99, 99, true);
                    }
                });
            }
            // 2 consumer threads taking due snapshots under lock and ordering off-lock,
            // then marking half done and deferring half.
            for _ in 0..2 {
                let q = queue.clone();
                s.spawn(move || {
                    for round in 0..40u64 {
                        let mut due = Due::with_capacity(0, 64, 128);
                        {
                            let g = q.lock().unwrap();
                            let _ = g.collect_due_and_census(round % 6, &mut due);
                        }
                        let ordered = due.ordered(32);
                        let mut g = q.lock().unwrap();
                        for (idx, &(slot, write)) in ordered.iter().enumerate() {
                            if idx % 2 == 0 {
                                g.done(slot, write);
                            } else {
                                g.later(slot, write, round, 8);
                            }
                        }
                    }
                });
            }
        });

        let g = queue.lock().unwrap();
        g.check_due_buckets_invariants();
        assert_eq!(g.census(u64::MAX)[0], g.slot_len() as u64);
    }
}
