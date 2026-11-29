//! (faultcut, #435) `VICTORY_DS_MARK`: writes beside the guards (through another view of the
//! same pages, as DirectStorage's) are told at the next refresh with the guards left in place,
//! and no write is lost.

use super::super::super::{
    BLOCK, KERNEL_PAGE, PAGE, WATCH_4K_IN_TEST, ds_mark, guard4k, stale_mask, title_memory_written, writes,
};
use super::{Reset, View};

fn setup(mark: bool, four_k: bool) {
    super::super::super::PORT_GUARD_IN_TEST.set(true);
    guard4k::FORCED.with(|f| f.set(four_k));
    guard4k::STAMP_FRESH_FORCED.set(Some(true));
    ds_mark::FORCED.set(Some(mark));
    WATCH_4K_IN_TEST.set(u8::from(four_k));
}

/// What a refresh tells, as a copy uses it (`stale_mask`): per page written since `since` (from
/// 0), its 4 KiB pages alone (`Some(bits)`) or the whole page (`None`).
fn told(view: &View, since: u64) -> (u64, Vec<(usize, Option<u16>)>) {
    let (asked, pages) = writes(view.at, view.at + view.len, true).expect("a view");
    let first = view.at / PAGE;
    let out = pages
        .into_iter()
        .filter(|&(_, w)| w > since)
        .map(|(p, _)| (p - first, stale_mask(p, since)))
        .collect();
    (asked, out)
}

/// Brings `copy` up to date with `memory` where `told` says.
fn take(copy: &mut [u8], memory: &[u8], told: &[(usize, Option<u16>)]) {
    for &(p, bits) in told {
        for k in 0..PAGE / KERNEL_PAGE {
            if bits.is_none_or(|b| b & (1 << k) != 0) {
                let r = p * PAGE + k * KERNEL_PAGE..p * PAGE + (k + 1) * KERNEL_PAGE;
                copy[r.clone()].copy_from_slice(&memory[r]);
            }
        }
    }
}

/// A second, writable view of the test view's section: the runtime's own view of the pages.
struct Beside {
    at: usize,
}

impl Beside {
    fn new(view: &View) -> Self {
        use windows_sys::Win32::System::Memory::{FILE_MAP_WRITE, MapViewOfFile};
        // SAFETY: another view of the live section, unmapped by `drop`.
        let at =
            unsafe { MapViewOfFile(view.section, FILE_MAP_WRITE, 0, 0, view.len) }.Value as usize;
        assert_ne!(at, 0);
        Self { at }
    }

    /// Writes `value` at byte `offset` and tells the title's view, as DirectStorage does.
    fn write(&self, view: &View, offset: usize, value: u8) {
        // SAFETY: inside our own writable view.
        unsafe { ((self.at + offset) as *mut u8).write_volatile(value) };
        title_memory_written(view.at + offset, 1, true);
    }
}

impl Drop for Beside {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Memory::{MEMORY_MAPPED_VIEW_ADDRESS, UnmapViewOfFile};
        // SAFETY: our own view.
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.at as *mut _,
            })
        };
    }
}

fn read_only(at: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEMORY_BASIC_INFORMATION, PAGE_READONLY, VirtualQuery,
    };
    // SAFETY: a plain query into a local.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let n = unsafe { VirtualQuery(at as *const _, &mut info, std::mem::size_of_val(&info)) };
    n != 0 && info.Protect == PAGE_READONLY
}

/// With the switch: the blocks written beside are told written at the next refresh, once, and
/// stay read-only throughout; a title write afterwards still faults and is told.
#[test]
fn a_write_beside_is_told_with_the_guards_left_in_place() {
    for four_k in [false, true] {
        let _reset = Reset;
        setup(true, four_k);
        let view = View::new(4);
        let beside = Beside::new(&view);
        let (asked, _) = view.refresh(0);
        assert!(
            read_only(view.at + BLOCK) && read_only(view.at + 2 * BLOCK),
            "guarded"
        );
        let before = ds_mark::counts_for_test();
        beside.write(&view, BLOCK + 100, 7);
        beside.write(&view, 2 * BLOCK + 40_000, 9);
        assert!(
            ds_mark::counts_for_test()[1] >= before[1] + 2,
            "noted, not opened"
        );
        assert!(
            read_only(view.at + BLOCK) && read_only(view.at + 2 * BLOCK),
            "still read-only (4K={four_k})"
        );
        let (asked, pages) = view.refresh(asked);
        assert_eq!(pages, vec![1, 2], "4K={four_k}");
        let (asked, pages) = view.refresh(asked);
        assert_eq!(pages, Vec::<usize>::new(), "told once (4K={four_k})");
        view.write(1, 3);
        let (_, pages) = view.refresh(asked);
        assert_eq!(
            pages,
            vec![1],
            "a title write after it still faults and is told (4K={four_k})"
        );
    }
}

/// A block whose 4 KiB pages are open (noted written alone so far) and then written beside
/// elsewhere is told written whole, not at the open pages alone.
#[test]
fn a_write_beside_a_block_with_open_4k_pages_counts_whole() {
    let _reset = Reset;
    setup(true, true);
    let view = View::new(2);
    let beside = Beside::new(&view);
    let (asked, _) = told(&view, 0);
    view.write(1, 1);
    let (asked, pages) = told(&view, asked);
    assert_eq!(pages, vec![(1, Some(1))], "a title write alone: its 4 KiB page");
    view.write(0, 1);
    beside.write(&view, 60_000, 5);
    let (_, pages) = told(&view, asked);
    assert_eq!(pages, vec![(0, None)], "written beside too: the whole block");
}

/// Writers beside and title writers race refreshes: with and without the switch, with and
/// without 4 KiB guards, a copy kept up to date from what the refreshes tell ends equal to memory.
#[test]
fn racing_writes_beside_lose_nothing() {
    use std::sync::atomic::{AtomicBool, Ordering};
    const BLOCKS: usize = 8;
    for (mark, four_k) in [(false, false), (false, true), (true, false), (true, true)] {
        let _reset = Reset;
        setup(mark, four_k);
        let view = View::new(BLOCKS);
        let beside = Beside::new(&view);
        let (mut since, _) = told(&view, 0);
        // SAFETY: our live view, read only.
        let memory = unsafe { std::slice::from_raw_parts(view.at as *const u8, view.len) };
        let mut copy = memory.to_vec();
        let stop = AtomicBool::new(false);
        std::thread::scope(|s| {
            for w in 0..3u64 {
                let (view, beside, stop) = (&view, &beside, &stop);
                s.spawn(move || {
                    setup(mark, four_k);
                    let mut x = 0x9e37_79b9_7f4a_7c15u64 ^ (w + 1);
                    while !stop.load(Ordering::Relaxed) {
                        x ^= x << 13;
                        x ^= x >> 7;
                        x ^= x << 17;
                        let offset = (x as usize >> 8) % view.len;
                        if w == 0 {
                            // The title itself: faults on guarded blocks.
                            // SAFETY: inside our live view; the guards' handler opens it.
                            unsafe { ((view.at + offset) as *mut u8).write_volatile(x as u8 | 1) };
                        } else {
                            beside.write(view, offset, x as u8 | 1);
                        }
                    }
                });
            }
            for _ in 0..300 {
                let (asked, pages) = told(&view, since);
                take(&mut copy, memory, &pages);
                since = asked;
            }
            stop.store(true, Ordering::Relaxed);
        });
        let (_, pages) = told(&view, since);
        take(&mut copy, memory, &pages);
        let lost = copy.iter().zip(memory).filter(|(a, b)| a != b).count();
        assert_eq!(lost, 0, "DS_MARK={mark} GUARD_4K={four_k}: bytes the refreshes never told");
    }
}
