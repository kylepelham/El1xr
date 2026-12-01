use super::*;
use std::ffi::c_void;

use super::super::tests::{allocate_pages, reserve_pages, views_of};
use super::super::{XMemFreePhysicalPages, XMemMapPhysicalPages, map_alias, physical};

fn op(to: usize, from: usize, pages: usize) -> AliasOp {
    AliasOp { to: to as u64, from: from as u64, len: (pages * PAGE) as u64, constant: false }
}

/// The first byte of each mapped page of `[base, base + n pages)` (`None`: not mapped).
fn bytes(base: *mut c_void, n: usize) -> Vec<Option<u8>> {
    let views = views_of(base, n);
    (0..n)
        .map(|k| {
            views.iter().any(|&(at, len)| at <= k && k < at + len).then(|| {
                // SAFETY: the page is mapped read-write.
                unsafe { base.wrapping_byte_add(k * PAGE).cast::<u8>().read() }
            })
        })
        .collect()
}

/// A copy of four ranges into `dest` from `pool` (8 pages each): pool pages
/// 0-1, 2, 5-6 and 7, one after another at the destination. The first two
/// and the last two go on in the pool's section across their ends.
fn copy(pool: usize, dest: usize) -> Vec<AliasOp> {
    vec![
        op(dest, pool, 2),
        op(dest + 2 * PAGE, pool + 2 * PAGE, 1),
        op(dest + 3 * PAGE, pool + 5 * PAGE, 2),
        op(dest + 5 * PAGE, pool + 7 * PAGE, 1),
    ]
}

/// What `map` leaves at the destination (bytes, then after an unmap of page 2
/// and a write through page 1) and how many views it made there, from a
/// destination that showed the whole pool shifted by one page.
fn after(map: impl Fn(&[AliasOp]) -> bool) -> (bool, Vec<Option<u8>>, Vec<Option<u8>>, u8, usize) {
    let pages = allocate_pages(8);
    let (pool, dest) = (reserve_pages(8), reserve_pages(8));
    assert_eq!(XMemMapPhysicalPages(pool, 8, pages.as_ptr()), pool);
    for k in 0..8 {
        // SAFETY: mapped read-write.
        unsafe { pool.wrapping_byte_add(k * PAGE).cast::<u8>().write(10 + k as u8) };
    }
    assert!(map_alias(dest as u64, (pool as usize + PAGE) as u64, (7 * PAGE) as u64));
    let ok = map(&copy(pool as usize, dest as usize));
    let views = views_of(dest, 8).len();
    let mapped = bytes(dest, 8);
    assert!(map_alias((dest as usize + 2 * PAGE) as u64, 0, PAGE as u64));
    // SAFETY: page 1 of dest is mapped read-write.
    unsafe { dest.wrapping_byte_add(PAGE).cast::<u8>().write(99) };
    // SAFETY: page 1 of the pool is mapped.
    let through = unsafe { pool.wrapping_byte_add(PAGE).cast::<u8>().read() };
    let later = bytes(dest, 8);
    assert!(map_alias(dest as u64, 0, (8 * PAGE) as u64));
    assert_eq!(XMemMapPhysicalPages(pool, 8, std::ptr::null()), pool);
    assert_eq!(XMemFreePhysicalPages(8, pages.as_ptr()), 1);
    (ok, mapped, later, through, views)
}

/// Ranges mapped as one leave the same pages, bytes and later behaviour as
/// mapped one by one, in fewer views.
#[test]
fn a_joined_run_maps_as_range_by_range() {
    let alone = after(|ops| ops.iter().fold(true, |ok, op| ok & map_alias(op.to, op.from, op.len)));
    let joined = after(|ops| {
        assert_eq!(run_len(ops), ops.len());
        let (ok, n) = map(&mut physical(), ops).expect("joined");
        assert_eq!(n, ops.len());
        ok
    });
    assert_eq!(
        (joined.0, &joined.1, &joined.2, joined.3),
        (alone.0, &alone.1, &alone.2, alone.3)
    );
    assert_eq!(joined.1, [Some(10), Some(11), Some(12), Some(15), Some(16), Some(17), Some(17), None]);
    assert_eq!(joined.3, 99);
    assert!(joined.4 < alone.4, "{} views joined, {} alone", joined.4, alone.4);
}

/// A run stops at a constant fill, an unmap, a gap at the destination, and
/// before a range whose source lies in the run's destination.
#[test]
fn a_run_stops_where_joining_would_change_what_is_mapped() {
    let (pool, dest) = (0x10_0000_0000usize, 0x20_0000_0000usize);
    let mut ops = copy(pool, dest);
    assert_eq!(run_len(&ops), 4);
    ops[2].constant = true;
    assert_eq!(run_len(&ops), 2);
    let mut ops = copy(pool, dest);
    ops[1].from = 0;
    assert_eq!(run_len(&ops), 1);
    let mut ops = copy(pool, dest);
    ops[2].to += PAGE as u64;
    assert_eq!(run_len(&ops), 2);
    // The third range reads what the first maps: the run is the first two.
    let mut ops = copy(pool, dest);
    ops[2].from = dest as u64;
    assert_eq!(run_len(&ops), 2);
    assert_eq!(run_len(&[]), 1);
}

/// A source page that is not mapped leaves the run to be mapped range by
/// range, with nothing changed.
#[test]
fn an_unmapped_source_page_leaves_the_run_alone() {
    let (pool, dest) = (reserve_pages(8), reserve_pages(8));
    let ops = copy(pool as usize, dest as usize);
    assert!(map(&mut physical(), &ops).is_none());
    assert!(views_of(dest, 8).is_empty());
}

/// A range that shows its pages already stops the run before it, as
/// `alias_in` leaves such a range alone (`VICTORY_REMAP_SAME`).
#[test]
fn a_range_shown_already_stops_the_run() {
    let pages = allocate_pages(8);
    let (pool, dest) = (reserve_pages(8), reserve_pages(8));
    assert_eq!(XMemMapPhysicalPages(pool, 8, pages.as_ptr()), pool);
    let ops = copy(pool as usize, dest as usize);
    assert!(map_alias(ops[2].to, ops[2].from, ops[2].len));
    let views = views_of(dest, 8);
    assert_eq!(map(&mut physical(), &ops).map(|(_, n)| n), Some(2));
    assert!(views_of(dest, 8).contains(&views[0]));
    assert!(map(&mut physical(), &ops[2..]).is_none());
    assert!(map_alias(dest as u64, 0, (8 * PAGE) as u64));
    assert_eq!(XMemMapPhysicalPages(pool, 8, std::ptr::null()), pool);
    assert_eq!(XMemFreePhysicalPages(8, pages.as_ptr()), 1);
}
