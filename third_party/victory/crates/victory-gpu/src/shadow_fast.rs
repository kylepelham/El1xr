//! `VICTORY_SHADOW_FAST=1` (Live; off by default): hot-path CPU optimizations
//! for shadow buffer diff/update, stale-page scanning, and `Journal::ahead`
//! sorting/merging.
//!
//! Ported from trustno1-coder/VIctory-NVIDIA PR #1637 by Bazovsky
//! (GPL-3.0-or-later):
//! 1. Fused single-pass AVX2 [`word_runs_and_update`]: compares 256 bytes per
//!    iteration (8 × 32-byte `_mm256_cmpeq_epi32`), writes each differing
//!    32-byte chunk into `held` during the compare pass itself, and extracts
//!    merged 4-byte word runs in one pass instead of byte-diff + widen +
//!    separate `copy_from_slice` loops.
//! 2. Linear two-pointer [`stale_pages_in_linear`]: replaces per-page
//!    `binary_search_by_key` in `shadow::stale_pages_in` with one
//!    `partition_point` followed by a monotonic cursor scan.
//! 3. Sorted & merged `Journal::ahead` ([`merge_ahead`]): keeps non-reservation
//!    `ask_ahead` / `ask_once_wide` / `ask_quiet` ranges sorted and merged so
//!    `watch::reservation::covered` uses O(log N) binary search instead of
//!    O(N) linear scans.

use super::PAGE;

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_SHADOW_FAST");

/// Whether the fast shadow/watch paths are active (`VICTORY_SHADOW_FAST=1`).
#[inline]
pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Fused single-pass word-run diff + in-place update of `held` from `title`:
/// returns the same merged 4-byte title-aligned runs as
/// `widen_to_words(at, n, changed_runs(title, held))` while copying all
/// differing words from `title` into `held`.
pub(super) fn word_runs_and_update(
    at: usize,
    title: &[u8],
    held: &mut [u8],
) -> Vec<(usize, usize)> {
    debug_assert_eq!(title.len(), held.len());
    #[cfg(target_arch = "x86_64")]
    if at.is_multiple_of(4)
        && title.len().is_multiple_of(4)
        && title.len() == held.len()
        && std::arch::is_x86_feature_detected!("avx2")
    {
        // SAFETY: AVX2 checked at runtime; lengths match and are 4-byte multiples.
        return unsafe { word_runs_and_update_avx2(title, held) };
    }
    word_runs_and_update_scalar(at, title, held)
}

/// Scalar reference implementation (also used for unaligned `at` or non-4B
/// lengths): finds title-word-aligned runs via `super::word_runs` and updates
/// `held` for each differing run.
fn word_runs_and_update_scalar(at: usize, title: &[u8], held: &mut [u8]) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    super::word_runs(at, title, held, |off, len| runs.push((off, len)));
    for &(off, len) in &runs {
        held[off..off + len].copy_from_slice(&title[off..off + len]);
    }
    runs
}

/// # Safety
/// Requires AVX2, `title.len() == held.len()`, and `title.len() % 4 == 0`.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn word_runs_and_update_avx2(title: &[u8], held: &mut [u8]) -> Vec<(usize, usize)> {
    use std::arch::x86_64::*;
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut push = |from: usize, len: usize| match runs.last_mut() {
        Some((a, n)) if *a + *n == from => *n += len,
        _ => {
            if runs.is_empty() {
                runs.reserve(128);
            }
            runs.push((from, len));
        }
    };
    let n = title.len();
    let mut i = 0;
    while i + 256 <= n {
        let mut differ = 0u64;
        for k in 0..8 {
            // SAFETY: `i + 256 <= n`, so `i + 32 * k + 32 <= n` in both slices.
            let mask = unsafe {
                let tv = _mm256_loadu_si256(title.as_ptr().add(i + 32 * k).cast());
                let hp = held.as_mut_ptr().add(i + 32 * k).cast();
                let hv = _mm256_loadu_si256(hp);
                let same = _mm256_cmpeq_epi32(tv, hv);
                let m = !_mm256_movemask_ps(_mm256_castsi256_ps(same)) as u8;
                if m != 0 {
                    // Equal dwords in `tv` match `hv`, so storing all 32 bytes
                    // updates only the differing dwords in one instruction.
                    _mm256_storeu_si256(hp, tv);
                }
                m
            };
            differ |= u64::from(mask) << (8 * k);
        }
        while differ != 0 {
            let first = differ.trailing_zeros();
            let count = (differ >> first).trailing_ones();
            push(i + 4 * first as usize, 4 * count as usize);
            if first + count >= 64 {
                break;
            }
            differ &= u64::MAX << (first + count);
        }
        i += 256;
    }
    while i + 4 <= n {
        if title[i..i + 4] != held[i..i + 4] {
            held[i..i + 4].copy_from_slice(&title[i..i + 4]);
            push(i, 4);
        }
        i += 4;
    }
    runs
}

/// Linear two-pointer replacement for `shadow::stale_pages_in`: `written` must
/// be sorted by page number with each page at most once.
pub(super) fn stale_pages_in_linear(
    base: usize,
    copied: &[u64],
    a: usize,
    e: usize,
    written: &[(usize, u64)],
) -> Vec<usize> {
    let lo = (a / PAGE).max(base);
    let hi = e.div_ceil(PAGE).min(base + copied.len());
    if lo >= hi {
        return Vec::new();
    }
    let mut wi = written.partition_point(|&(p, _)| p < lo);
    let mut out = Vec::new();
    for page in lo..hi {
        let at = copied[page - base];
        if at == 0 {
            out.push(page);
            continue;
        }
        while wi < written.len() && written[wi].0 < page {
            wi += 1;
        }
        if wi < written.len() && written[wi].0 == page && written[wi].1 > at {
            out.push(page);
        }
    }
    out
}

/// Sorts and merges touching/overlapping `(first, last)` page ranges in place
/// so `Journal::ahead` can be searched with O(log N) binary search.
pub(crate) fn merge_ahead(ranges: &mut Vec<(usize, usize)>) {
    if ranges.len() <= 1 {
        return;
    }
    ranges.sort_unstable();
    let mut write = 0usize;
    for read in 1..ranges.len() {
        let (a, b) = ranges[read];
        if a <= ranges[write].1 {
            ranges[write].1 = ranges[write].1.max(b);
        } else {
            write += 1;
            ranges[write] = (a, b);
        }
    }
    ranges.truncate(write + 1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shadow::{changed_runs, widen_to_words};

    #[test]
    fn word_runs_and_update_is_bit_exact_against_changed_runs_widen() {
        let mut seed = 19u32;
        let mut random = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 8
        };
        let check = |at: usize, title: &[u8], was: &[u8], tag: &str| {
            let expected_runs = widen_to_words(at, title.len(), changed_runs(title, was));
            let mut expected_held = was.to_vec();
            for &(off, len) in &expected_runs {
                expected_held[off..off + len].copy_from_slice(&title[off..off + len]);
            }

            let mut got_held = was.to_vec();
            let got_runs = word_runs_and_update(at, title, &mut got_held);
            assert_eq!(got_runs, expected_runs, "runs mismatch ({tag})");
            assert_eq!(got_held, expected_held, "updated bytes mismatch ({tag})");
            assert_eq!(got_held, title, "held must equal title ({tag})");
        };

        // 200 randomized aligned buffers spanning 0..2048 bytes (multiple 256B chunks + tails).
        for round in 0..200 {
            let n = 4 * (random() as usize % 512);
            let was: Vec<u8> = (0..n).map(|_| random() as u8).collect();
            let mut title = was.clone();
            for _ in 0..random() % 200 {
                if n == 0 {
                    break;
                }
                let pos = random() as usize % n;
                let len = (random() as usize % 32).min(n - pos);
                for b in &mut title[pos..pos + len] {
                    *b = random() as u8;
                }
            }
            check(0x1000, &title, &was, &format!("aligned round {round}"));
        }

        // Unaligned `at` and odd lengths (fallback path).
        for &(at, n) in &[
            (0x1001, 0),
            (0x1001, 1),
            (0x1001, 19),
            (0x1003, 275),
            (0x1000, 37),
            (0x1002, 513),
        ] {
            let was: Vec<u8> = (0..n).map(|i| (i * 7 + 3) as u8).collect();
            let title: Vec<u8> = was
                .iter()
                .enumerate()
                .map(|(i, &b)| if i % 3 == 0 { b ^ 0x5a } else { b })
                .collect();
            check(at, &title, &was, &format!("fallback at={at:#x} n={n}"));
        }

        // All-differ (exercises 64-word `first + count >= 64` break), alternating dwords, none-differ.
        for &n in &[0usize, 4, 252, 256, 260, 512, 772, 4096] {
            let was: Vec<u8> = (0..n).map(|i| i as u8).collect();
            let all_diff: Vec<u8> = was.iter().map(|&b| b ^ 0xff).collect();
            let alt_diff: Vec<u8> = was
                .iter()
                .enumerate()
                .map(|(i, &b)| if (i / 4) % 2 == 0 { b ^ 0x01 } else { b })
                .collect();
            check(0x1000, &all_diff, &was, &format!("all-differ n={n}"));
            check(0x1000, &alt_diff, &was, &format!("alt-differ n={n}"));
            check(0x1000, &was, &was, &format!("none-differ n={n}"));
        }
    }

    #[test]
    fn stale_pages_in_linear_matches_binary_search_reference() {
        let reference = |base: usize,
                         copied: &[u64],
                         a: usize,
                         e: usize,
                         written: &[(usize, u64)]|
         -> Vec<usize> {
            (a / PAGE..e.div_ceil(PAGE))
                .filter(|&page| page >= base)
                .filter(|&page| match copied.get(page - base) {
                    None => false,
                    Some(0) => true,
                    Some(&at) => written
                        .binary_search_by_key(&page, |&(p, _)| p)
                        .is_ok_and(|i| written[i].1 > at),
                })
                .collect()
        };

        let base = 0x100usize;
        let at = |p: usize| p * PAGE;

        // Edge cases: entries below `lo`, gaps, equal timestamps, entries past `hi`, unaligned byte offsets.
        let copied6 = [5u64, 5, 0, 5, 5, 5];
        let sparse = [
            (0x0f0, 9),
            (0x0ff, 9),
            (0x100, 4),
            (0x101, 5),
            (0x103, 9),
            (0x105, 7),
            (0x110, 9),
        ];
        assert_eq!(
            stale_pages_in_linear(base, &copied6, at(0x100), at(0x106), &sparse),
            [0x102, 0x103, 0x105]
        );
        assert_eq!(
            stale_pages_in_linear(base, &copied6, at(0x100), at(0x106), &sparse),
            reference(base, &copied6, at(0x100), at(0x106), &sparse)
        );
        assert_eq!(
            stale_pages_in_linear(base, &copied6, at(0x102) + 17, at(0x102) + 33, &[]),
            [0x102]
        );
        assert!(stale_pages_in_linear(base, &copied6, at(0x0f0), at(0x100), &sparse).is_empty());
        assert!(stale_pages_in_linear(base, &copied6, at(0x106), at(0x110), &sparse).is_empty());

        // Randomized equivalence over 100 cases.
        let mut seed = 0x55aa_1234u64;
        let mut next = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            seed >> 16
        };
        for _ in 0..100 {
            let len = (next() % 48) as usize;
            let copied: Vec<u64> = (0..len).map(|_| next() % 6).collect();
            let mut written = Vec::new();
            for p in base.saturating_sub(8)..base + len + 8 {
                if next() % 3 == 0 {
                    written.push((p, 1 + next() % 8));
                }
            }
            let a = (base.saturating_sub(4) + (next() as usize % (len + 10))) * PAGE
                + (next() as usize % PAGE);
            let e = a + (next() as usize % (PAGE * (len + 4).max(1)));
            assert_eq!(
                stale_pages_in_linear(base, &copied, a, e, &written),
                reference(base, &copied, a, e, &written)
            );
        }
    }

    #[test]
    fn merge_ahead_produces_sorted_disjoint_ranges() {
        let mut ranges = vec![(20, 30), (1, 5), (5, 10), (8, 12), (40, 50), (25, 28)];
        merge_ahead(&mut ranges);
        assert_eq!(ranges, vec![(1, 12), (20, 30), (40, 50)]);
        assert!(ranges.windows(2).all(|w| w[0].1 < w[1].0));

        let mut empty: Vec<(usize, usize)> = Vec::new();
        merge_ahead(&mut empty);
        assert!(empty.is_empty());

        let mut one = vec![(7, 9)];
        merge_ahead(&mut one);
        assert_eq!(one, vec![(7, 9)]);
    }

    #[test]
    fn live_switch_is_off_by_default_and_toggles_cleanly() {
        victory_core::settings::check_live("VICTORY_SHADOW_FAST", "1", on, false, true);
    }
}
