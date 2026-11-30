//! (faultcut, #435) `VICTORY_SYNC_SHADOW=1` (read at start, off by default): the heap-sync pass
//! compares a changed heap page's records against a copy of the bytes it last saw, 64 slots at a
//! time, instead of fingerprinting every record.
//!
//! Each record copied into a heap as bytes is fingerprinted ([`record_print`]) and compared with
//! the print the slot had at the last look (perfaudit #422: 266k slots looked at per frame in the
//! prison, 552k at the dock, for 200-300 new records). With the switch the slot's last seen bytes
//! are kept beside its print; where a 64-slot block's bytes equal that copy (one wide compare) no
//! record in it is looked at one by one, and a record equal to its copy is skipped without a print.
//!
//! The same records are found new as without it: the copy of a slot is written together with its
//! print, under the prints' lock, and only here, so for every slot either its print is 0 and its
//! copy is zero bytes (never looked at, or zero whenever looked at), or its print is the print of
//! its copy. A record equal to its copy is then a record the print test skips too. Slots not asked
//! about (left to their draws) are not written: their copies only make a block unequal, never
//! skip a slot that is asked about. Live with `VICTORY_HOT_SWITCHES=1`: turned on mid-run, a
//! heap whose prints were made without a copy keeps the print test; turned off, its copy is let
//! go, so a copy never falls behind its prints. Not in any cache key.

use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;

/// Slots compared as one: 2 KiB of 32-byte records.
const BLOCK: usize = 64;

pub(crate) fn on() -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED.get() {
        return forced;
    }
    static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_SYNC_SHADOW");
    ON.get_bool()
}

#[cfg(test)]
thread_local! {
    static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Since the last line: slots asked about, of them skipped by their block, skipped by their own
/// copy, fingerprinted.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// With the heap-sync pass line.
pub(crate) fn line(frames: f64) {
    let [asked, by_block, by_slot, printed] = COUNTS
        .each_ref()
        .map(|c| c.swap(0, Relaxed) as f64 / frames);
    if !on() {
        return;
    }
    tracing::info!(
        "heap-sync records compared per frame (VICTORY_SYNC_SHADOW=1): {asked:.0} asked about, {by_block:.0} skipped by \
         their 64-slot block, {by_slot:.0} by their own bytes, {printed:.0} fingerprinted"
    );
}

/// The records of `asked` (title slots, `count` of them, `step` bytes apart from `start`) in
/// `page_bytes` (read from `from`) that are new since the last look: pushed to `changed` as
/// (slot, handle), their prints in `prints` (made on first use) updated. `shadow`: the slots'
/// last seen bytes, kept with `VICTORY_SYNC_SHADOW=1`.
#[allow(clippy::too_many_arguments)]
pub(super) fn find_new(
    prints: &mut Vec<u64>,
    shadow: &mut Vec<u8>,
    count: u32,
    start: u64,
    step: u64,
    from: usize,
    page_bytes: &[u8],
    asked: &[u32],
    changed: &mut Vec<(u32, u64)>,
) {
    let step_usize = step as usize;
    let on = on();
    let fresh = prints.is_empty();
    if fresh {
        prints.resize(count as usize, 0);
    }
    if fresh && on {
        shadow.clear();
        shadow.resize(count as usize * step_usize, 0);
    }
    if !on && !shadow.is_empty() {
        // Turned off while running (`VICTORY_HOT_SWITCHES=1`): the prints move on without the
        // copy, which would no longer match them if the switch came back.
        shadow.clear();
    }
    if !on || shadow.len() != count as usize * step_usize || step_usize == 0 {
        by_print(prints, count, start, step, from, page_bytes, asked, changed);
        return;
    }
    let (mut block, mut equal) = (usize::MAX, false);
    let (mut by_block, mut by_slot, mut printed) = (0u64, 0u64, 0u64);
    for &index in asked {
        if index >= count {
            continue;
        }
        let handle = start + u64::from(index) * step;
        let Some(at) = (handle as usize).checked_sub(from) else {
            continue;
        };
        let Some(record) = page_bytes.get(at..at + step_usize) else {
            continue;
        };
        let i = index as usize;
        if i / BLOCK != block {
            block = i / BLOCK;
            let first = block * BLOCK;
            let n = BLOCK.min(count as usize - first);
            equal = (start + first as u64 * step)
                .checked_sub(from as u64)
                .and_then(|a| page_bytes.get(a as usize..a as usize + n * step_usize))
                .is_some_and(|bytes| {
                    bytes == &shadow[first * step_usize..(first + n) * step_usize]
                });
        }
        if equal {
            by_block += 1;
            continue;
        }
        let seen = &mut shadow[i * step_usize..(i + 1) * step_usize];
        if seen == record {
            by_slot += 1;
            continue;
        }
        seen.copy_from_slice(record);
        printed += 1;
        let last = &mut prints[i];
        if *last == 0 && super::record_is_zero(record) {
            continue;
        }
        let print = super::record_print(record) | 1;
        if *last == print {
            continue;
        }
        *last = print;
        changed.push((index, handle));
    }
    COUNTS[0].fetch_add(asked.len() as u64, Relaxed);
    COUNTS[1].fetch_add(by_block, Relaxed);
    COUNTS[2].fetch_add(by_slot, Relaxed);
    COUNTS[3].fetch_add(printed, Relaxed);
}

/// [`find_new`] without the copy: every record asked about fingerprinted (as before the switch).
#[allow(clippy::too_many_arguments)]
fn by_print(
    prints: &mut [u64],
    count: u32,
    start: u64,
    step: u64,
    from: usize,
    page_bytes: &[u8],
    asked: &[u32],
    changed: &mut Vec<(u32, u64)>,
) {
    let step_usize = step as usize;
    for &index in asked {
        if index >= count {
            continue;
        }
        let handle = start + u64::from(index) * step;
        let Some(at) = (handle as usize).checked_sub(from) else {
            continue;
        };
        let Some(record) = page_bytes.get(at..at + step_usize) else {
            continue;
        };
        let last = &mut prints[index as usize];
        if *last == 0 && super::record_is_zero(record) {
            continue;
        }
        let print = super::record_print(record) | 1;
        if *last == print {
            continue;
        }
        *last = print;
        changed.push((index, handle));
    }
}

/// A record mirrored one at a time ([`super::HostHeap::mirror_copied`]) with the print `print`
/// (0: left as it was): its copy follows, or the invariant above would not hold.
pub(super) fn noted(shadow: &mut [u8], index: u32, step: u64, record: &[u8]) {
    let at = index as usize * step as usize;
    if let Some(seen) = shadow.get_mut(at..at + record.len()) {
        seen.copy_from_slice(record);
    }
}

#[cfg(test)]
mod tests {
    use super::{FORCED, find_new};

    /// A small xorshift: the tests need no crate for it.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    /// The same heap written and looked at over many rounds, with and without the copy: the same
    /// records found new at every look, the same prints after. Writes include records set back
    /// to what they were, set to zero, slots not asked about for a while and then asked about,
    /// pages that start and end mid-record and mid-block.
    #[test]
    fn the_same_records_are_found_new_with_and_without_the_copy() {
        same_as_without_the_copy(|_| true);
    }

    /// `VICTORY_HOT_SWITCHES=1`: the switch turned on and off between looks (every 13 rounds,
    /// and every round for a stretch) finds the same records as it off all along.
    #[test]
    fn the_same_records_are_found_new_when_the_switch_flips_while_running() {
        same_as_without_the_copy(|round| if (100..140).contains(&round) { round % 2 == 0 } else { (round / 13) % 2 == 0 });
    }

    fn same_as_without_the_copy(b_on: fn(u64) -> bool) {
        for (seed, step) in [
            (0x9e37_79b9u64, 32u64),
            (0x1234_5678, 32),
            (0xdead_beef, 16),
        ] {
            const COUNT: u32 = 3000;
            let start = 0x7000_0000u64;
            let len = COUNT as usize * step as usize;
            let mut heap = vec![0u8; len];
            let mut rng = Rng(seed);
            let mut kept: Vec<Vec<u8>> = Vec::new();
            let (mut prints_a, mut shadow_a) = (Vec::new(), Vec::new());
            let (mut prints_b, mut shadow_b) = (Vec::new(), Vec::new());
            let (mut changed_a, mut changed_b) = (Vec::new(), Vec::new());
            let mut found = 0usize;
            for round in 0..400 {
                for _ in 0..rng.below(40) {
                    let slot = rng.below(u64::from(COUNT)) as usize;
                    let rec = &mut heap[slot * step as usize..(slot + 1) * step as usize];
                    match rng.below(5) {
                        0 => rec.fill(0),
                        1 if !kept.is_empty() => {
                            let old = &kept[rng.below(kept.len() as u64) as usize];
                            rec.copy_from_slice(&old[..step as usize]);
                        }
                        2 => {
                            let b = rng.below(step) as usize;
                            rec[b] ^= 1 << rng.below(8);
                        }
                        _ => rec.iter_mut().for_each(|b| *b = rng.next() as u8),
                    }
                    if rng.below(3) == 0 {
                        kept.push(rec.to_vec());
                    }
                }
                // A page: anywhere, not aligned to records or blocks.
                let a = rng.below(len as u64) as usize;
                let b = (a + 1 + rng.below(4096) as usize).min(len);
                let from = start as usize + a;
                let page = &heap[a..b];
                // Asked about: the slots of the page but some (left to their draws this time).
                let first = a / step as usize;
                let last = b.div_ceil(step as usize).min(COUNT as usize);
                let skip = rng.below(4);
                let asked: Vec<u32> = (first..last)
                    .filter(|s| skip == 0 || (*s as u64 + round) % 7 != skip)
                    .map(|s| s as u32)
                    .collect();
                FORCED.set(Some(false));
                find_new(
                    &mut prints_a,
                    &mut shadow_a,
                    COUNT,
                    start,
                    step,
                    from,
                    page,
                    &asked,
                    &mut changed_a,
                );
                FORCED.set(Some(b_on(round)));
                find_new(
                    &mut prints_b,
                    &mut shadow_b,
                    COUNT,
                    start,
                    step,
                    from,
                    page,
                    &asked,
                    &mut changed_b,
                );
                FORCED.set(None);
                assert_eq!(
                    changed_a, changed_b,
                    "seed {seed:#x} step {step} round {round}"
                );
                assert_eq!(
                    prints_a, prints_b,
                    "seed {seed:#x} step {step} round {round}"
                );
                assert!(shadow_a.is_empty(), "no copy without the switch");
                found += changed_a.len();
                changed_a.clear();
                changed_b.clear();
            }
            assert!(found > 500, "the test finds records new ({found})");
        }
    }

    /// A whole quiet page is skipped block by block; one record changed in it is found.
    #[test]
    fn a_quiet_block_is_skipped_and_one_change_found() {
        const COUNT: u32 = 256;
        let (start, step) = (0x1000u64, 32u64);
        let mut heap = vec![0u8; COUNT as usize * 32];
        heap.iter_mut()
            .enumerate()
            .for_each(|(i, b)| *b = (i * 7 + 1) as u8);
        let asked: Vec<u32> = (0..COUNT).collect();
        let (mut prints, mut shadow, mut changed) = (Vec::new(), Vec::new(), Vec::new());
        FORCED.set(Some(true));
        find_new(
            &mut prints,
            &mut shadow,
            COUNT,
            start,
            step,
            start as usize,
            &heap,
            &asked,
            &mut changed,
        );
        assert_eq!(changed.len(), COUNT as usize, "all new the first time");
        changed.clear();
        let before = super::COUNTS
            .each_ref()
            .map(|c| c.load(std::sync::atomic::Ordering::Relaxed));
        heap[100 * 32 + 5] ^= 0x40;
        find_new(
            &mut prints,
            &mut shadow,
            COUNT,
            start,
            step,
            start as usize,
            &heap,
            &asked,
            &mut changed,
        );
        let after = super::COUNTS
            .each_ref()
            .map(|c| c.load(std::sync::atomic::Ordering::Relaxed));
        FORCED.set(None);
        assert_eq!(changed, vec![(100, start + 100 * 32)]);
        assert!(
            after[1] - before[1] >= 192,
            "three blocks skipped whole: {before:?} -> {after:?}"
        );
    }
}
