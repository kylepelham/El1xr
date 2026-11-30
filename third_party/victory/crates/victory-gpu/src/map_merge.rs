//! (speed audit round 5 #21) `VICTORY_MAP_MERGE=1` (live; off by default): in
//! a page-mapping copy (`CopyPageMappingsBatchX`), ranges of pool pages
//! (kind 0) that go on where the previous one ended, in the pool as at the
//! destination, are mapped as one range: one call into the page mapper and one
//! set of its locks instead of one per range. Ranges of one constant page and
//! of unmapped pages were joined already. The pages mapped are the same.

use victory_core::settings::Live;

pub(crate) fn on() -> bool {
    static ON: Live = Live::flag("VICTORY_MAP_MERGE");
    ON.get_bool()
}

/// The pages of the run of pool-page ranges (`start`, `count` of each) from
/// the first that follow one another in the pool, and how many ranges it
/// holds. A range joins only while the run stays inside the pool's
/// `pool_pages`, so a range out of it is still refused alone.
pub(crate) fn run(ranges: impl Iterator<Item = (u32, u32)>, pool_pages: u32) -> (u32, usize) {
    let mut ranges = ranges;
    let Some((start, mut pages)) = ranges.next() else {
        return (0, 0);
    };
    let inside = |pages: u32| start.checked_add(pages).is_some_and(|e| e <= pool_pages);
    let mut taken = 1;
    if !inside(pages) {
        return (pages, taken);
    }
    for (next_start, count) in ranges {
        let Some(joined) = pages.checked_add(count) else {
            break;
        };
        if start.checked_add(pages) != Some(next_start) || !inside(joined) {
            break;
        }
        pages = joined;
        taken += 1;
    }
    (pages, taken)
}

#[cfg(test)]
mod tests {
    use super::run;

    /// Every (destination page, pool page) a list of kind-0 ranges maps from
    /// destination page 0, one range at a time or joined by [`run`]; `None`
    /// for a range refused (out of the pool).
    fn pages(ranges: &[(u32, u32)], pool_pages: u32, joined: bool) -> Vec<Option<(u32, u32)>> {
        let inside = |s: u32, n: u32| s.checked_add(n).is_some_and(|e| e <= pool_pages);
        let mut out = Vec::new();
        let (mut at, mut i) = (0u32, 0usize);
        while i < ranges.len() {
            let (start, mut n, mut next) = (ranges[i].0, ranges[i].1, i + 1);
            if joined {
                let (p, taken) = run(ranges[i..].iter().copied(), pool_pages);
                n = p;
                next = i + taken;
            }
            for k in 0..n {
                out.push(inside(start, n).then_some((at + k, start + k)));
            }
            at += n;
            i = next;
        }
        out
    }

    #[test]
    fn joined_ranges_map_the_same_pages() {
        let cases: &[(&[(u32, u32)], u32)] = &[
            (&[(0, 2), (2, 3), (5, 1)], 16),
            (&[(0, 2), (3, 3), (6, 1), (7, 2)], 16),
            (&[(4, 2), (6, 2), (0, 4), (4, 1)], 16),
            (&[(0, 4), (4, 4), (8, 4)], 10),
            (&[(12, 4), (16, 2)], 16),
            (&[(3, 0), (3, 2), (5, 0), (5, 1)], 16),
            (&[(u32::MAX - 1, 1), (u32::MAX, 1)], u32::MAX),
        ];
        for &(ranges, pool) in cases {
            assert_eq!(
                pages(ranges, pool, true),
                pages(ranges, pool, false),
                "{ranges:?} pool {pool}"
            );
        }
    }

    #[test]
    fn a_run_takes_ranges_that_follow_on_in_the_pool() {
        assert_eq!(
            run([(0, 2), (2, 3), (5, 1), (7, 1)].into_iter(), 16),
            (6, 3)
        );
        assert_eq!(run([(0, 2), (3, 1)].into_iter(), 16), (2, 1));
        // A range reaching past the pool stays alone, refused as before.
        assert_eq!(run([(0, 4), (4, 4), (8, 4)].into_iter(), 10), (8, 2));
        assert_eq!(run([(12, 8), (20, 1)].into_iter(), 16), (8, 1));
        assert_eq!(run(std::iter::empty(), 16), (0, 0));
    }
}
