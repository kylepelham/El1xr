//! (faultcut, #435) `VICTORY_FAULT_TRUST`: faults on pages already open are let go by our bits,
//! and no write is lost; a wrong bit costs one more fault, not a hang or an unhandled write.

use super::super::super::{BLOCK, BUSY, KERNEL_PAGE, fault_trust, guard4k};
use super::{HARNESS_FIRST, HARNESS_KEEP_HEAPS, HARNESS_RELEASE, Reset, View, racing_refreshes_lose_nothing_trust};

fn setup(trust: bool) {
    super::super::super::PORT_GUARD_IN_TEST.set(true);
    guard4k::FORCED.with(|f| f.set(true));
    guard4k::STAMP_FRESH_FORCED.set(Some(true));
    fault_trust::FORCED.set(Some(trust));
}

/// SAFETY: `at` is inside a live view.
unsafe fn poke(at: usize, value: u64) {
    unsafe { (at as *mut u64).write_volatile(value) };
}

#[test]
fn racing_refreshes_lose_nothing_with_fault_trust() {
    for (publish_try, walk_cuts, unlocked) in [
        (false, false, false),
        (true, false, false),
        (true, true, false),
        (false, false, true),
    ] {
        let missed =
            racing_refreshes_lose_nothing_trust(publish_try, true, true, walk_cuts, unlocked, true);
        assert_eq!(
            missed, 0,
            "VICTORY_FAULT_TRUST=1, PUBLISH_TRY={publish_try}, walk cuts={walk_cuts}, FAULT_UNLOCKED={unlocked}"
        );
    }
}

/// Two threads write one 4 KiB page of a guarded block while its claim is held: the first to get
/// the claim opens the page, the other finds it open and is let go by its bit (no question);
/// both writes land and the next refresh is told the page.
#[test]
fn a_second_fault_on_an_opened_page_is_let_go_by_its_bit() {
    let _reset = Reset;
    setup(true);
    let view = View::new(1);
    let (asked, _) = view.refresh(0);
    let block = view.at / BLOCK;
    let page = view.at + 3 * KERNEL_PAGE;
    let before = fault_trust::counts_for_test();
    assert!(BUSY.try_set(block), "nobody else holds a fresh block");
    std::thread::scope(|s| {
        for k in 0..2u64 {
            s.spawn(move || {
                setup(true);
                // SAFETY: inside our live view; the guards' handler opens it.
                unsafe { poke(page + 8 * k as usize, 0x100 + k) };
            });
        }
        // Both are waiting for the claim by now (or one has not started: then it simply faults
        // on an open page, or does not fault at all).
        std::thread::sleep(std::time::Duration::from_millis(100));
        BUSY.clear(block);
    });
    // SAFETY: our view, read only.
    let read = |at: usize| unsafe { (at as *const u64).read_volatile() };
    assert_eq!((read(page), read(page + 8)), (0x100, 0x101));
    assert_eq!(
        fault_trust::open_rw_of(block),
        1 << 3,
        "noted writable by the fault that opened it"
    );
    let after = fault_trust::counts_for_test();
    assert!(
        after[0] > before[0],
        "the second fault was not let go by its bit: {before:?} -> {after:?}"
    );
    let (_, pages) = view.refresh(asked);
    assert_eq!(pages, vec![0], "the next refresh is told the page");
    assert_eq!(
        fault_trust::open_rw_of(block),
        0,
        "the check made it read-only and cleared its bit"
    );
}

/// A page noted writable that something else made read-only: the write faults again at once,
/// asks Windows, and is handled as without the switch (the test process dies otherwise).
#[test]
fn a_wrong_bit_costs_one_more_fault() {
    use windows_sys::Win32::System::Memory::{PAGE_READONLY, VirtualProtect};
    let _reset = Reset;
    setup(true);
    let view = View::new(1);
    let (asked, _) = view.refresh(0);
    let block = view.at / BLOCK;
    let page = view.at + 5 * KERNEL_PAGE;
    // SAFETY: inside our live view; the guards' handler opens it.
    unsafe { poke(page, 1) };
    assert_eq!(fault_trust::open_rw_of(block), 1 << 5);
    let mut old = 0;
    // SAFETY: one 4 KiB page of our own view.
    assert_ne!(
        unsafe { VirtualProtect(page as *const _, KERNEL_PAGE, PAGE_READONLY, &mut old) },
        0
    );
    let before = fault_trust::counts_for_test();
    // SAFETY: as above; handled after one more fault, or the process dies.
    unsafe { poke(page + 16, 2) };
    // SAFETY: our view, read only.
    assert_eq!(unsafe { ((page + 16) as *const u64).read_volatile() }, 2);
    let after = fault_trust::counts_for_test();
    assert!(
        after[3] > before[3],
        "faulted again and asked: {before:?} -> {after:?}"
    );
    let (_, pages) = view.refresh(asked);
    assert_eq!(pages, vec![0]);
}

/// Over many rounds, six threads write two pages of two blocks at once while refreshes check
/// them: with the switch the same pages are told written as without it, and the copies end equal
/// to memory.
#[test]
fn contended_pages_are_told_the_same_with_and_without_trust() {
    use std::sync::Barrier;
    const WRITERS: usize = 6;
    const ROUNDS: u64 = 150;
    let mut told = Vec::new();
    for trust in [false, true] {
        let _reset = Reset;
        setup(trust);
        let view = View::new(2);
        let (mut since, _) = view.refresh(0);
        // SAFETY: our live view, read only.
        let memory = unsafe { std::slice::from_raw_parts(view.at as *const u8, view.len) };
        let mut copy = memory.to_vec();
        let mut rounds = Vec::new();
        let (start, end) = (Barrier::new(WRITERS + 1), Barrier::new(WRITERS + 1));
        std::thread::scope(|s| {
            for w in 0..WRITERS {
                let (view, start, end) = (&view, &start, &end);
                s.spawn(move || {
                    setup(trust);
                    for round in 0..ROUNDS {
                        start.wait();
                        let at = view.at + (w % 2) * BLOCK + 2 * KERNEL_PAGE + w * 8;
                        // SAFETY: inside our live view; the guards' handler opens it.
                        unsafe { poke(at, (round << 8) | w as u64 | 1) };
                        end.wait();
                    }
                });
            }
            for _ in 0..ROUNDS {
                start.wait();
                end.wait();
                let (asked, pages) = view.refresh(since);
                for &p in &pages {
                    let r = p * super::super::super::PAGE..(p + 1) * super::super::super::PAGE;
                    copy[r.clone()].copy_from_slice(&memory[r]);
                }
                since = asked;
                rounds.push(pages);
            }
        });
        assert!(
            copy.as_slice() == memory,
            "VICTORY_FAULT_TRUST={trust}: a write was lost"
        );
        told.push(rounds);
    }
    assert_eq!(told[0], told[1], "the same pages told");
}

/// (watchcut, #448) `VICTORY_FAULT_BIT_FIRST=1`: faults let go before the claim lose no write.
#[test]
fn racing_refreshes_lose_nothing_with_the_bit_before_the_claim() {
    HARNESS_FIRST.store(true, std::sync::atomic::Ordering::Relaxed);
    let missed: Vec<usize> = [(false, false), (true, false), (false, true)]
        .iter()
        .map(|&(walk_cuts, unlocked)| {
            racing_refreshes_lose_nothing_trust(false, true, true, walk_cuts, unlocked, true)
        })
        .collect();
    HARNESS_FIRST.store(false, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(missed, [0, 0, 0], "VICTORY_FAULT_BIT_FIRST=1 (walk cuts, FAULT_UNLOCKED)");
}

/// Before the claim, a repeat fault at the same address is not let go and is left for the
/// claimed path, which asks Windows: a wrong bit costs one more fault, never a loop.
#[test]
fn a_repeat_fault_goes_to_the_claimed_path() {
    let _reset = Reset;
    setup(true);
    let view = View::new(1);
    view.refresh(0);
    let block = view.at / BLOCK;
    let bit = 1u64 << 5;
    let at = view.at + 5 * KERNEL_PAGE + 64;
    fault_trust::opened(block, bit);
    assert!(fault_trust::let_go_first(block, bit, at), "noted writable: let go");
    assert!(!fault_trust::let_go_first(block, bit, at), "the same address again at once: not let go");
    let before = fault_trust::counts_for_test();
    // The claimed path finds the repeat and asks Windows (the page is read-only here).
    assert!(!fault_trust::page_writable(block, bit, at));
    let after = fault_trust::counts_for_test();
    assert_eq!(after[2], before[2] + 1, "asked Windows");
    assert_eq!(after[3], before[3] + 1, "counted as faulted again");
    assert!(!fault_trust::let_go_first(block, bit + bit, at + KERNEL_PAGE), "not noted writable");
    fault_trust::closing(block, bit);
}

/// (watchcut, #448) `VICTORY_GUARD_CLAIM_RELEASE=1`: walks letting go of claims early lose no
/// write, alone and with the bit before the claim.
#[test]
fn racing_refreshes_lose_nothing_with_claims_let_go_early() {
    HARNESS_RELEASE.store(true, std::sync::atomic::Ordering::Relaxed);
    let missed: Vec<usize> = [(false, false, false), (true, false, false), (false, true, true)]
        .iter()
        .map(|&(walk_cuts, unlocked, first)| {
            HARNESS_FIRST.store(first, std::sync::atomic::Ordering::Relaxed);
            racing_refreshes_lose_nothing_trust(false, true, true, walk_cuts, unlocked, true)
        })
        .collect();
    HARNESS_FIRST.store(false, std::sync::atomic::Ordering::Relaxed);
    HARNESS_RELEASE.store(false, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(missed, [0, 0, 0], "VICTORY_GUARD_CLAIM_RELEASE=1 (walk cuts, FAULT_UNLOCKED, BIT_FIRST)");
}

/// (watchcut, #448) `VICTORY_GUARD_4K_KEEP_HEAPS=4`, every block a heap's: pages kept open by the
/// checks lose no write; and only blocks inside a heap keep.
#[test]
fn racing_refreshes_lose_nothing_with_heap_pages_kept() {
    use super::super::super::keep_heaps;
    keep_heaps::set([(0u64, u64::MAX)].into_iter());
    HARNESS_KEEP_HEAPS.store(4, std::sync::atomic::Ordering::Relaxed);
    let missed = racing_refreshes_lose_nothing_trust(false, true, true, false, false, true);
    HARNESS_KEEP_HEAPS.store(0, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(missed, 0, "VICTORY_GUARD_4K_KEEP_HEAPS=4");

    let _reset = Reset;
    keep_heaps::FORCED.set(Some(4));
    let first = 0x7000_0000 / BLOCK;
    keep_heaps::set([(0x7000_0000u64, 0x7000_0000 + 4 * BLOCK as u64)].into_iter());
    assert_eq!(
        [first - 1, first, first + 3, first + 4].map(keep_heaps::most),
        [0, 4, 4, 0]
    );
    guard4k::RUNS_FORCED.set(Some(true));
    assert_eq!(keep_heaps::most(first), 0, "not with GUARD_4K_RUNS");
    guard4k::RUNS_FORCED.set(None);
    keep_heaps::FORCED.set(Some(0));
    assert_eq!(keep_heaps::most(first), 0, "off");
    keep_heaps::set(std::iter::empty());
}
