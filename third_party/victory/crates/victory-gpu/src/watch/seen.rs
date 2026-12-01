//! [`super::Tracked`]'s stamp of each page as last taken: one slot a 64 KiB page of the tracked
//! range in place of a `BTreeMap` (the heap-sync worker looks up every written page of a heap on
//! each of its takes). Same answers as the map: pages outside the range, if ever asked about,
//! go to a map beside it.

use std::collections::BTreeMap;

/// No stamp: asking numbers never reach it.
const NONE: u64 = u64::MAX;

#[derive(Default)]
pub(crate) struct Seen {
    first: usize,
    slots: Vec<u64>,
    beside: BTreeMap<usize, u64>,
}

impl Seen {
    /// Slots for the pages of `[start, end)`.
    pub(crate) fn new(start: usize, end: usize) -> Self {
        let first = start / super::PAGE;
        let last = end.div_ceil(super::PAGE);
        Self {
            first,
            slots: vec![NONE; last.saturating_sub(first)],
            beside: BTreeMap::new(),
        }
    }

    fn slot(&self, page: usize) -> Option<usize> {
        let i = page.checked_sub(self.first)?;
        (i < self.slots.len()).then_some(i)
    }

    pub(crate) fn get(&self, page: &usize) -> Option<&u64> {
        match self.slot(*page) {
            Some(i) => Some(&self.slots[i]).filter(|&&s| s != NONE),
            None => self.beside.get(page),
        }
    }

    pub(crate) fn insert(&mut self, page: usize, stamp: u64) {
        match self.slot(page) {
            Some(i) if stamp != NONE => self.slots[i] = stamp,
            _ => {
                self.beside.insert(page, stamp);
            }
        }
    }

    pub(crate) fn remove(&mut self, page: &usize) {
        match self.slot(*page) {
            Some(i) => self.slots[i] = NONE,
            None => {
                self.beside.remove(page);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same answers as a `BTreeMap` over random inserts, removes and lookups, in and out of
    /// the range.
    #[test]
    fn answers_as_the_map() {
        let mut seed = 0x2545_f491_u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize
        };
        for case in 0..50 {
            let start = (100 + next() % 50) * super::super::PAGE + next() % 3 * 4096;
            let end = start + 1 + next() % (40 * super::super::PAGE);
            let mut seen = if case % 7 == 0 {
                Seen::default()
            } else {
                Seen::new(start, end)
            };
            let mut map = BTreeMap::new();
            let first = start / super::super::PAGE;
            for _ in 0..2000 {
                let page = first + next() % 50 - 5;
                match next() % 3 {
                    0 => {
                        let stamp = (next() % 20) as u64;
                        seen.insert(page, stamp);
                        map.insert(page, stamp);
                    }
                    1 => {
                        seen.remove(&page);
                        map.remove(&page);
                    }
                    _ => {}
                }
                assert_eq!(seen.get(&page), map.get(&page), "case {case} page {page}");
            }
            for page in first - 5..first + 45 {
                assert_eq!(seen.get(&page), map.get(&page), "case {case} page {page}");
            }
        }
    }
}
