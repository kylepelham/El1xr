//! (feedcard, #88) `VICTORY_HEAP_KEEP_BATCH=1` (Live, off by default): the heap-buffers pass
//! (`draw::State::heap_buffers`) notes what it found for each due slot (keep, orphan, forget)
//! in a list and applies them to the kept ranges ([`Picked`]) after the pass's makes, in the
//! same order, instead of between them.
//!
//! A slot whose view is made (most due slots of an ordinary pass) writes a host descriptor, a
//! stride, sets and tables; the kept ranges' maps (a slot map over every kept slot, 83,000 in
//! the diner, and a copy map) are out of cache by its keep. In the per-step bench
//! (`descriptor::host::slot_steps_bench`, 13,000 made slots) a keep cost 370-800 ns between
//! makes and 260-330 ns after them, 100 ns when nothing was made. Nothing reads the kept
//! ranges during the pass, so the same operations in the same order leave them the same.

use super::{Picked, Record};

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_HEAP_KEEP_BATCH");

/// Live: whether `VICTORY_HEAP_KEEP_BATCH=1` is set.
pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// What the pass found for a slot, as [`Picked`] takes it.
pub(crate) enum Op<C> {
    Forget(u32),
    Orphan(u32, Record, Option<u32>),
    Keep {
        slot: u32,
        key: usize,
        copy: C,
        range: [u64; 2],
        record: Record,
        entry: Option<u32>,
    },
}

impl<C: Clone> Op<C> {
    /// Applies it to `picked` now.
    pub(crate) fn apply(self, picked: &mut Picked<C>) {
        match self {
            Op::Forget(slot) => picked.forget(slot),
            Op::Orphan(slot, record, entry) => picked.orphan(slot, record, entry),
            Op::Keep {
                slot,
                key,
                copy,
                range,
                record,
                entry,
            } => {
                picked.keep(slot, key, &copy, range, record, entry);
            }
        }
    }
}

/// A pass's operations, applied after its makes.
pub(crate) struct Ops<C> {
    ops: Vec<Op<C>>,
    batch: bool,
}

impl<C: Clone> Ops<C> {
    /// `batch`: hold them for [`Ops::finish`]; otherwise each is applied when noted.
    pub(crate) fn new(batch: bool, slots: usize) -> Self {
        Ops {
            ops: Vec::with_capacity(if batch { slots } else { 0 }),
            batch,
        }
    }

    pub(crate) fn note(&mut self, op: Op<C>, picked: &mut Picked<C>) {
        if self.batch {
            self.ops.push(op);
        } else {
            op.apply(picked);
        }
    }

    /// Applies the held operations in the order noted.
    pub(crate) fn finish(&mut self, picked: &mut Picked<C>) {
        for op in self.ops.drain(..) {
            op.apply(picked);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    use super::*;

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_HEAP_KEEP_BATCH", "1", on, false, true);
    }

    type State = (
        BTreeMap<u32, (usize, u64, u64, Record)>,
        BTreeMap<usize, (u32, BTreeSet<u32>, u64, u64, bool)>,
        BTreeMap<u32, Record>,
        BTreeMap<u32, Vec<u32>>,
        Vec<(u32, u64, u64)>,
    );

    /// Everything a [`Picked`] keeps, comparable; its spans last (worked out from it).
    fn state(p: &mut Picked<Arc<u32>>) -> State {
        let slots = p
            .slots
            .iter()
            .map(|(&s, v)| (s, (v.copy, v.from, v.to, v.record)))
            .collect();
        let copies = p
            .copies
            .iter()
            .map(|(&k, c)| {
                (
                    k,
                    (
                        *c.copy,
                        c.slots.iter().copied().collect(),
                        c.from,
                        c.to,
                        c.stale,
                    ),
                )
            })
            .collect();
        let orphans = p.orphans.clone();
        let by_entry = p.by_entry.iter().map(|(&e, v)| (e, v.clone())).collect();
        let mut spans: Vec<(u32, u64, u64)> =
            p.spans().into_iter().map(|(c, a, b)| (*c, a, b)).collect();
        spans.sort_unstable();
        (slots, copies, orphans, by_entry, spans)
    }

    /// Random passes of keeps, orphans and forgets over shared slots and copies, applied as
    /// noted and held until the pass ends: the kept ranges are the same after every pass.
    #[test]
    fn held_operations_leave_the_kept_ranges_as_applied_ones() {
        let pool: Vec<Arc<u32>> = (0..24).map(Arc::new).collect();
        let mut rng = 0x88_feed_ca4d_5107u64;
        let mut next = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        for full in [false, true] {
            let mut now: Picked<Arc<u32>> = Picked::new(full);
            let mut held: Picked<Arc<u32>> = Picked::new(full);
            for pass in 0..300 {
                let mut a = Ops::new(false, 0);
                let mut b = Ops::new(true, 64);
                let n = next() % 400;
                for _ in 0..n {
                    let slot = (next() % 256) as u32;
                    let record = [1, (next() % 6) as u32, (next() % 3) as u32];
                    let entry = (next() % 3 != 0).then(|| (next() % 40) as u32);
                    let mut op = || match next() % 8 {
                        0 => Op::Forget(slot),
                        1 => Op::Orphan(slot, record, entry),
                        _ => {
                            let c = (next() % pool.len() as u64) as usize;
                            let from = 0x1000 * c as u64 + next() % 0x800;
                            let to = from + 1 + next() % 0x800;
                            Op::Keep {
                                slot,
                                key: Arc::as_ptr(&pool[c]) as usize,
                                copy: Arc::clone(&pool[c]),
                                range: [from, to],
                                record,
                                entry,
                            }
                        }
                    };
                    let (op_a, op_b) = {
                        let op = op();
                        let twin = match &op {
                            Op::Forget(s) => Op::Forget(*s),
                            Op::Orphan(s, r, e) => Op::Orphan(*s, *r, *e),
                            Op::Keep {
                                slot,
                                key,
                                copy,
                                range,
                                record,
                                entry,
                            } => Op::Keep {
                                slot: *slot,
                                key: *key,
                                copy: Arc::clone(copy),
                                range: *range,
                                record: *record,
                                entry: *entry,
                            },
                        };
                        (op, twin)
                    };
                    a.note(op_a, &mut now);
                    b.note(op_b, &mut held);
                }
                a.finish(&mut now);
                b.finish(&mut held);
                assert!(b.ops.is_empty());
                assert!(
                    state(&mut now) == state(&mut held),
                    "full={full} pass {pass}: the kept ranges differ"
                );
            }
        }
    }
}
