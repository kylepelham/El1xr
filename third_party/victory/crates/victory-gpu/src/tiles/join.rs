//! (worldstream, #26) Join a texture's wanted levels into fewer regions and
//! heap tile ranges per `UpdateTileMappings` call (`VICTORY_TILES_JOIN=1`; off
//! by default).
//!
//! Without the switch `map_locked` takes tiles from the pool one level at a
//! time and names one `D3D12_TILED_RESOURCE_COORDINATE` and at least one heap
//! range per level. A 12-level texture with levels 1.. held does up to 11
//! pool locks, 11 regions and 11 ranges, and can split across two heaps when
//! one nears full.
//!
//! With the switch:
//! - Wanted levels are grouped up to `HEAP_TILES` tiles so one `take` fetches
//!   the whole group from a single heap (usually one contiguous heap run).
//! - Consecutive standard mip subresources (`sub_b == sub_a + 1`) are joined
//!   into one non-box `D3D12_TILE_REGION_SIZE` (`UseBox = FALSE`), which
//!   D3D12 walks in subresource order. Packed mips (`level == None`) keep
//!   their own region `(0, 0, 0, first_packed)` in the same `UpdateTileMappings`
//!   call and share the same heap allocation and coalesced heap tile range.
//! - Adjacent heap tile runs in the same batch coalesce into one range.
//!
//! On the RTX 5090 without the game (`tiles::bench`, Round 24), joining a
//! texture's levels cut `UpdateTileMappings` by 8-20% (1 thread 67-68 vs
//! 73-83 us; 4 threads under the serial lock 315 vs 377 us wall/call).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::{D3D12_TILE_RANGE_FLAG_NONE, D3D12_TILE_RANGE_FLAGS};

/// `VICTORY_TILES_JOIN=1`.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse(std::env::var("VICTORY_TILES_JOIN").ok().as_deref());
        if on {
            tracing::info!(
                "levels on demand join consecutive mip regions and heap tile ranges per UpdateTileMappings call (VICTORY_TILES_JOIN=1)"
            );
        }
        on
    })
}

fn parse(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// One resource tile region (`UseBox = FALSE`) spanning one or more
/// consecutive subresources starting at `(0, 0, 0, start_subresource)`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Region {
    pub(super) start_subresource: u32,
    pub(super) num_tiles: u32,
}

/// A set of wanted levels whose combined tiles fit in one heap (`<= max_tiles`),
/// so they can be allocated in one `take` call and mapped on one heap.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) struct AllocGroup {
    pub(super) regions: Vec<Region>,
    pub(super) items: Vec<(u32, u32, Option<usize>)>,
    pub(super) total_tiles: u32,
}

/// Groups `wanted` `(subresource, tiles, level)` entries (ordered by ascending
/// `subresource`, standard mips with `Some(level)` before any packed tail
/// `None`) into allocation groups of at most `max_tiles` tiles.
///
/// Inside each group, consecutive standard mips (`sub_b == sub_a + 1`) are
/// joined into one non-box `Region`. Packed mips (`None`) stay a separate
/// `Region` (unless `join_packed` is set) so D3D12 never has to spill a
/// standard-mip region across the packed-mip boundary, while still sharing
/// the same heap allocation and coalesced heap range.
pub(super) fn group(
    wanted: &[(u32, u32, Option<usize>)],
    max_tiles: u32,
    join_packed: bool,
) -> Vec<AllocGroup> {
    let mut groups: Vec<AllocGroup> = Vec::new();
    for &(sub, tiles, level) in wanted {
        let fits = groups
            .last()
            .is_some_and(|g| g.total_tiles.saturating_add(tiles) <= max_tiles);
        if !fits {
            groups.push(AllocGroup {
                regions: vec![Region {
                    start_subresource: sub,
                    num_tiles: tiles,
                }],
                items: vec![(sub, tiles, level)],
                total_tiles: tiles,
            });
            continue;
        }
        let g = groups.last_mut().expect("non-empty");
        let prev = *g.items.last().expect("non-empty");
        let contiguous = prev.0.checked_add(1) == Some(sub);
        let can_join_region = contiguous && prev.2.is_some() && (level.is_some() || join_packed);
        if can_join_region {
            g.regions.last_mut().expect("non-empty").num_tiles += tiles;
        } else {
            g.regions.push(Region {
                start_subresource: sub,
                num_tiles: tiles,
            });
        }
        g.items.push((sub, tiles, level));
        g.total_tiles += tiles;
    }
    groups
}

/// Appends heap tile `runs` (`(start, count)`) to a batch's range arrays,
/// coalescing any run that directly continues the previous range.
pub(super) fn push_runs(
    flags: &mut Vec<D3D12_TILE_RANGE_FLAGS>,
    starts: &mut Vec<u32>,
    counts: &mut Vec<u32>,
    runs: &[(u32, u32)],
) {
    for &(start, count) in runs {
        let joined = flags
            .last()
            .is_some_and(|&f| f == D3D12_TILE_RANGE_FLAG_NONE)
            && starts
                .last()
                .zip(counts.last())
                .is_some_and(|(&s, &c)| s.checked_add(c) == Some(start));
        if joined {
            *counts.last_mut().expect("checked") += count;
        } else {
            flags.push(D3D12_TILE_RANGE_FLAG_NONE);
            starts.push(start);
            counts.push(count);
        }
    }
}

/// Since the line before: mappings built with join, levels/items joined,
/// regions emitted, ranges emitted, pool takes saved.
static STATS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

pub(super) fn counted(items: usize, regions: usize, ranges: usize, takes_saved: usize) {
    STATS[0].fetch_add(1, Relaxed);
    STATS[1].fetch_add(items as u64, Relaxed);
    STATS[2].fetch_add(regions as u64, Relaxed);
    STATS[3].fetch_add(ranges as u64, Relaxed);
    STATS[4].fetch_add(takes_saved as u64, Relaxed);
}

pub(super) fn line() {
    let [calls, items, regions, ranges, saved] = std::array::from_fn(|i| STATS[i].swap(0, Relaxed));
    if calls == 0 {
        return;
    }
    tracing::info!(
        "tiles join (VICTORY_TILES_JOIN=1) since the line before: {calls} batches joined {items} levels into {regions} regions and {ranges} heap ranges ({saved} pool takes saved)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_takes_only_one() {
        assert!(parse(Some("1")));
        assert!(parse(Some(" 1 ")));
        assert!(!parse(Some("0")));
        assert!(!parse(Some("")));
        assert!(!parse(None));
    }

    #[test]
    fn contiguous_standard_levels_join_into_one_region() {
        // Levels 1..5 standard + level 5 packed tail.
        let wanted = [
            (1, 16, Some(1)),
            (2, 4, Some(2)),
            (3, 1, Some(3)),
            (4, 1, Some(4)),
            (5, 1, None),
        ];
        let groups = group(&wanted, 1024, false);
        assert_eq!(groups.len(), 1, "one pool take for all 23 tiles");
        assert_eq!(groups[0].total_tiles, 23);
        assert_eq!(
            groups[0].regions,
            vec![
                Region {
                    start_subresource: 1,
                    num_tiles: 22
                },
                Region {
                    start_subresource: 5,
                    num_tiles: 1
                },
            ]
        );
        let joined_all = group(&wanted, 1024, true);
        assert_eq!(joined_all.len(), 1);
        assert_eq!(
            joined_all[0].regions,
            vec![Region {
                start_subresource: 1,
                num_tiles: 23
            }]
        );
    }

    #[test]
    fn gaps_split_regions_but_share_one_allocation() {
        let wanted = [(0, 64, Some(0)), (2, 4, Some(2)), (3, 1, Some(3))];
        let groups = group(&wanted, 1024, false);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].total_tiles, 69);
        assert_eq!(
            groups[0].regions,
            vec![
                Region {
                    start_subresource: 0,
                    num_tiles: 64
                },
                Region {
                    start_subresource: 2,
                    num_tiles: 5
                },
            ]
        );
    }

    #[test]
    fn groups_cap_at_heap_tiles() {
        let wanted = [(0, 1024, Some(0)), (1, 256, Some(1)), (2, 64, Some(2))];
        let groups = group(&wanted, 1024, false);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].total_tiles, 1024);
        assert_eq!(
            groups[0].regions,
            vec![Region {
                start_subresource: 0,
                num_tiles: 1024
            }]
        );
        assert_eq!(groups[1].total_tiles, 320);
        assert_eq!(
            groups[1].regions,
            vec![Region {
                start_subresource: 1,
                num_tiles: 320
            }]
        );
    }

    #[test]
    fn adjacent_heap_runs_coalesce() {
        let (mut flags, mut starts, mut counts) = (Vec::new(), Vec::new(), Vec::new());
        push_runs(
            &mut flags,
            &mut starts,
            &mut counts,
            &[(10, 4), (14, 6), (25, 2)],
        );
        push_runs(&mut flags, &mut starts, &mut counts, &[(27, 3)]);
        assert_eq!(starts, vec![10, 25]);
        assert_eq!(counts, vec![10, 5]);
        assert_eq!(flags.len(), 2);
    }
}
