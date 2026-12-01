use super::*;
use std::ffi::c_void;

use super::super::tests::{allocate_pages, reserve_pages, views_of};
use super::super::{
    PAGE, XMemFreePhysicalPages, XMemMapPhysicalPages, map_alias, map_alias_constant,
};

/// The ops of one copy into `dest` from `pool` (8 pages each): a copy of
/// pool pages 0..4, a constant fill of 2 pages with pool page 5, an unmap of
/// one page, a copy over part of the first copy, and a copy whose source is
/// what an earlier op of the same call mapped.
fn ops(pool: usize, dest: usize, other: usize) -> Vec<AliasOp> {
    let op = |to: usize, from: usize, pages: usize, constant: bool| AliasOp {
        to: to as u64,
        from: from as u64,
        len: (pages * PAGE) as u64,
        constant,
    };
    vec![
        op(dest, pool, 4, false),
        op(dest + 4 * PAGE, pool + 5 * PAGE, 2, true),
        op(dest + 6 * PAGE, 0, 1, false),
        op(dest + 2 * PAGE, pool + 6 * PAGE, 2, false),
        op(other, dest + PAGE, 3, false),
    ]
}

/// Each range alone, as without the switch.
fn one_by_one(ops: &[AliasOp]) -> bool {
    ops.iter().fold(true, |ok, op| {
        ok & if op.constant {
            map_alias_constant(op.to, op.from, op.len)
        } else {
            map_alias(op.to, op.from, op.len)
        }
    })
}

/// The first byte of each mapped page of `[base, base + n pages)` (`None`: not mapped).
fn bytes(base: *mut c_void, n: usize) -> Vec<Option<u8>> {
    let views = views_of(base, n);
    (0..n)
        .map(|k| {
            views
                .iter()
                .any(|&(at, len)| at <= k && k < at + len)
                .then(|| {
                    // SAFETY: the page is mapped read-write.
                    unsafe { base.wrapping_byte_add(k * PAGE).cast::<u8>().read() }
                })
        })
        .collect()
}

/// The views and bytes `ops` leave in `dest` and `other` after `map`, from fresh memory.
fn after(
    map: impl Fn(&[AliasOp]) -> bool,
) -> (bool, Vec<Vec<(usize, usize)>>, Vec<Vec<Option<u8>>>) {
    let pages = allocate_pages(8);
    let (pool, dest, other) = (reserve_pages(8), reserve_pages(8), reserve_pages(8));
    assert_eq!(XMemMapPhysicalPages(pool, 8, pages.as_ptr()), pool);
    for k in 0..8 {
        // SAFETY: mapped read-write.
        unsafe {
            pool.wrapping_byte_add(k * PAGE)
                .cast::<u8>()
                .write(40 + k as u8)
        };
    }
    // What was there before the copy: the whole pool, and other's pages from page 7.
    assert!(map_alias(dest as u64, pool as u64, (8 * PAGE) as u64));
    assert!(map_alias(
        other as u64,
        (pool as usize + 7 * PAGE) as u64,
        PAGE as u64
    ));
    let ok = map(&ops(pool as usize, dest as usize, other as usize));
    let views = vec![views_of(dest, 8), views_of(other, 8)];
    let shown = vec![bytes(dest, 8), bytes(other, 8)];
    assert!(map_alias(dest as u64, 0, (8 * PAGE) as u64));
    assert!(map_alias(other as u64, 0, (8 * PAGE) as u64));
    assert_eq!(XMemMapPhysicalPages(pool, 8, std::ptr::null()), pool);
    assert_eq!(XMemFreePhysicalPages(8, pages.as_ptr()), 1);
    (ok, views, shown)
}

/// The copy mapped at once leaves the same views and the same bytes as each
/// range mapped alone, a source an earlier range of the call mapped included.
#[test]
fn a_copy_mapped_at_once_maps_as_range_by_range() {
    let alone = after(one_by_one);
    let once = after(|ops| map_aliases_once(ops).expect("mapped at once"));
    assert_eq!(once, alone);
    let (ok, _, shown) = alone;
    assert!(ok);
    assert_eq!(
        shown[0],
        [
            Some(40),
            Some(41),
            Some(46),
            Some(47),
            Some(45),
            Some(45),
            None,
            Some(47)
        ]
    );
    assert_eq!(shown[1][..3], [Some(41), Some(46), Some(47)]);
    assert!(!held());
}

/// The lock of a copy is taken once, for every address its ranges change,
/// and no range takes one of its own meanwhile.
#[test]
fn a_copy_takes_its_lock_once_over_every_range() {
    let pages = allocate_pages(4);
    let (pool, dest) = (reserve_pages(4), reserve_pages(4));
    assert_eq!(XMemMapPhysicalPages(pool, 4, pages.as_ptr()), pool);
    let (pool_at, dest_at) = (pool as usize, dest as usize);
    let op = |k: usize| AliasOp {
        to: (dest_at + k * PAGE) as u64,
        from: (pool_at + k * PAGE) as u64,
        len: PAGE as u64,
        constant: false,
    };
    let ops = [op(0), op(2), op(3)];
    let mut locked = Vec::new();
    let ok = {
        let mut physical = super::super::physical();
        map_held(&mut physical, &ops, |ranges| {
            locked.push(ranges.to_vec());
            assert!(!held());
        })
    };
    assert!(ok);
    assert_eq!(
        locked,
        [vec![
            (dest_at, PAGE),
            (dest_at + 2 * PAGE, PAGE),
            (dest_at + 3 * PAGE, PAGE)
        ]]
    );
    assert_eq!(views_of(dest, 4), [(0, 1), (2, 1), (3, 1)]);
    assert!(map_alias(dest as u64, 0, (4 * PAGE) as u64));
    assert_eq!(XMemMapPhysicalPages(pool, 4, std::ptr::null()), pool);
    assert_eq!(XMemFreePhysicalPages(4, pages.as_ptr()), 1);
}

/// A page the GPU side is to be told of under the copy's lock is told once
/// the lock goes.
#[test]
fn writes_are_told_after_the_lock() {
    let _held = Hold::begin();
    will_write(0x1_0000, PAGE);
    assert_eq!(WRITES.with(|w| w.borrow().clone()), [(0x1_0000, PAGE)]);
    WRITES.with(|w| w.borrow_mut().clear());
}

/// (`VICTORY_MAP_MERGE`) Pool ranges that follow on mapped as one range show
/// the same physical pages as mapped one by one, in fewer views, and a later
/// change of part of them (an unmap inside, a write through the alias) acts
/// the same.
#[test]
fn ranges_that_follow_on_map_as_one() {
    let split = |pool: usize, dest: usize| {
        let op = |k: usize, n: usize| (dest + k * PAGE, pool + k * PAGE, n * PAGE);
        [op(0, 2), op(2, 3), op(5, 1)]
            .iter()
            .fold(true, |ok, &(to, from, len)| ok & map_alias(to as u64, from as u64, len as u64))
    };
    let joined = |pool: usize, dest: usize| map_alias(dest as u64, pool as u64, (6 * PAGE) as u64);
    let shown = |map: &dyn Fn(usize, usize) -> bool| {
        let pages = allocate_pages(8);
        let (pool, dest) = (reserve_pages(8), reserve_pages(8));
        assert_eq!(XMemMapPhysicalPages(pool, 8, pages.as_ptr()), pool);
        for k in 0..8 {
            // SAFETY: mapped read-write.
            unsafe { pool.wrapping_byte_add(k * PAGE).cast::<u8>().write(70 + k as u8) };
        }
        assert!(map(pool as usize, dest as usize));
        let views = views_of(dest, 8).len();
        let mapped = bytes(dest, 8);
        assert!(map_alias((dest as usize + 3 * PAGE) as u64, 0, PAGE as u64));
        // SAFETY: page 1 of dest is mapped read-write.
        unsafe { dest.wrapping_byte_add(PAGE).cast::<u8>().write(99) };
        // SAFETY: page 1 of the pool is mapped.
        let through = unsafe { pool.wrapping_byte_add(PAGE).cast::<u8>().read() };
        let out = (mapped, bytes(dest, 8), through);
        assert!(map_alias(dest as u64, 0, (8 * PAGE) as u64));
        assert_eq!(XMemMapPhysicalPages(pool, 8, std::ptr::null()), pool);
        assert_eq!(XMemFreePhysicalPages(8, pages.as_ptr()), 1);
        (out, views)
    };
    let ((one_by_one, views_split), (as_one, views_joined)) = (shown(&split), shown(&joined));
    assert_eq!(as_one, one_by_one);
    assert!(views_joined <= views_split, "{views_joined} views joined, {views_split} split");
    assert_eq!(as_one.0, [Some(70), Some(71), Some(72), Some(73), Some(74), Some(75), None, None]);
    assert_eq!(as_one.1, [Some(70), Some(99), Some(72), None, Some(74), Some(75), None, None]);
    assert_eq!(as_one.2, 99);
}
