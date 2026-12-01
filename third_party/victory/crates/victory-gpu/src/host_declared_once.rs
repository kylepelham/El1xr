//! (submitpipe, #480; CPU audit round 6 #22) `VICTORY_DECLARED_ONCE=1` (Live, off by default):
//! a submission's declared shader writes per copy are collected once, inside the card_before
//! timer, and handed to both `Host::card_before` (which keeps the carded, not transient copies)
//! and the fences noted at the send (`declared_writes`), instead of each collecting them from
//! every list's `deferred()` again. The collection keeps a copy's ranges in the order first
//! seen with no repeat, as both did, but finds a copy by a `bind_hash` map and a repeat by a set
//! (both did a SipHash lookup and an O(n²) `contains`). Output identical.

use std::sync::Arc;

use super::{Declared, HostList, Step};

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_DECLARED_ONCE");

pub(super) fn on() -> bool {
    ON.get_bool()
}

/// Declared ranges, per copy in the order first seen, in the order first seen.
#[derive(Default)]
struct Gather<K> {
    out: Vec<(K, Vec<(usize, usize)>)>,
    index: crate::bind_hash::Map<usize, usize>,
    seen: crate::bind_hash::Set<(usize, usize, usize)>,
}

impl<K> Gather<K> {
    fn new() -> Self {
        Self {
            out: Vec::new(),
            index: Default::default(),
            seen: Default::default(),
        }
    }

    /// As the old collection: a copy seen first takes its ranges whole, later ones each range
    /// not yet held.
    fn add(&mut self, key: usize, make: impl FnOnce() -> K, ranges: &[(usize, usize)]) {
        match self.index.get(&key) {
            Some(&i) => {
                for &r in ranges {
                    if self.seen.insert((key, r.0, r.1)) {
                        self.out[i].1.push(r);
                    }
                }
            }
            None => {
                self.index.insert(key, self.out.len());
                self.seen.extend(ranges.iter().map(|r| (key, r.0, r.1)));
                self.out.push((make(), ranges.to_vec()));
            }
        }
    }
}

/// `declared_writes(runs)`, collected once.
pub(super) fn collect(runs: &[&HostList]) -> Vec<Declared> {
    let mut g = Gather::new();
    if super::step_index() {
        for list in runs {
            for (shadow, ranges) in &list.deferred().gpu_writes {
                g.add(Arc::as_ptr(shadow) as usize, || shadow.clone(), ranges);
            }
        }
    } else {
        for list in runs {
            for step in &list.deferred().copies {
                if let Step::GpuWrite(shadow, address, len) = step {
                    g.add(
                        Arc::as_ptr(shadow) as usize,
                        || shadow.clone(),
                        &[(*address, *address + *len)],
                    );
                }
            }
        }
    }
    g.out
}

/// `card_before`'s declared ranges from [`collect`]'s: the carded copies that are not transient.
pub(super) fn carded(all: &[Declared]) -> Vec<Declared> {
    all.iter()
        .filter(|(shadow, _)| shadow.carded() && !shadow.transient())
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The old collection: a SipHash index and `contains`.
    fn old(items: &[(usize, Vec<(usize, usize)>)]) -> Vec<(usize, Vec<(usize, usize)>)> {
        let mut back: Vec<(usize, Vec<(usize, usize)>)> = Vec::new();
        let mut index: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
        for (key, ranges) in items {
            if let Some(&i) = index.get(key) {
                let dst: &mut Vec<(usize, usize)> = &mut back[i].1;
                for &range in ranges {
                    if !dst.contains(&range) {
                        dst.push(range);
                    }
                }
            } else {
                index.insert(*key, back.len());
                back.push((*key, ranges.clone()));
            }
        }
        back
    }

    /// Same copies in the same order, same ranges in the same order, on lists that repeat
    /// copies and ranges across and within them.
    #[test]
    fn the_same_as_the_old_collection() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n) as usize
        };
        for _ in 0..200 {
            let mut items: Vec<(usize, Vec<(usize, usize)>)> = Vec::new();
            for _ in 0..next(12) {
                let mut ranges = Vec::new();
                for _ in 0..next(6) {
                    let a = next(8) * 0x100;
                    ranges.push((a, a + 0x100 * (1 + next(2))));
                }
                items.push((next(5), ranges));
            }
            let mut g = Gather::new();
            for (key, ranges) in &items {
                g.add(*key, || *key, ranges);
            }
            let want = old(&items);
            assert_eq!(g.out, want, "{items:?}");
        }
    }
}
