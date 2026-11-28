use super::super::guard4k::{FORCED as G4K, open_of};
use super::super::{
    BLOCK, KERNEL_PAGE, VIEWS, guard_shared, install, title_memory_remapped, writable,
};
use super::*;

const PAGES_PER: usize = BLOCK / KERNEL_PAGE;

#[test]
fn runs_are_the_set_bits_without_gaps() {
    assert_eq!(runs(0).collect::<Vec<_>>(), []);
    assert_eq!(runs(0b1).collect::<Vec<_>>(), [(0, 1)]);
    assert_eq!(runs(0b0110_0111).collect::<Vec<_>>(), [(0, 3), (5, 7)]);
    assert_eq!(
        runs(1 << 15 | 1 << 13).collect::<Vec<_>>(),
        [(13, 14), (15, 16)]
    );
    assert_eq!(runs(MASK).collect::<Vec<_>>(), [(0, 16)]);
    // Bits above the block's pages are never opened.
    assert_eq!(runs(1 << 16 | 1 << 3).collect::<Vec<_>>(), [(3, 4)]);
}

/// Observed intervals shift the pattern in; predicted ones keep it and count up to the probe.
#[test]
fn history_learns_keeps_and_probes() {
    let h = next(0, 0b1011);
    assert_eq!(h & MASK, 0b1011);
    let h = next(h, 0b0011);
    assert_eq!((h & MASK, (h >> PREV) & MASK), (0b0011, 0b1011));
    // Predicted interval: a superset was closed; the pattern stays, the run counts.
    let h = next(h | AHEAD, MASK);
    assert_eq!(
        (h & MASK, (h >> PREV) & MASK, (h >> RUN) & 0xFF, h & AHEAD),
        (0b0011, 0b1011, 1, 0)
    );
    // A probe (nothing predicted): learned again from what was written, the run reset.
    let h = next(h, 0b0100);
    assert_eq!(
        (h & MASK, (h >> PREV) & MASK, (h >> RUN) & 0xFF),
        (0b0100, 0b0011, 0)
    );
}

fn view(bytes: usize) -> (usize, usize) {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile, PAGE_READWRITE,
    };
    // SAFETY: a fresh pagefile section mapped once; dropped by `drop_view`.
    unsafe {
        let section = CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            std::ptr::null(),
            PAGE_READWRITE,
            0,
            bytes as u32,
            std::ptr::null(),
        );
        assert!(!section.is_null());
        let at = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, bytes).Value as usize;
        assert_ne!(at, 0);
        crate::inplace::title_memory_view(at, bytes, section as usize, 0);
        (section as usize, at)
    }
}

fn drop_view(section: usize, at: usize, bytes: usize) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Memory::{MEMORY_MAPPED_VIEW_ADDRESS, UnmapViewOfFile};
    title_memory_remapped(at, bytes);
    // SAFETY: the view and section made by `view`.
    unsafe {
        UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
            Value: at as *mut _,
        });
        CloseHandle(section as *mut std::ffi::c_void);
    }
}

fn check(first: usize, last: usize) {
    VIEWS.set_range(first, last);
    let _ = guard_shared(
        first,
        last,
        0,
        crate::queue::presented(),
        false,
        true,
        false,
    );
}

/// SAFETY: `at` is inside a live view.
unsafe fn poke(at: usize, v: u8) {
    unsafe { (at as *mut u8).write_volatile(v) };
}

fn faults() -> u64 {
    FAULTS.with(std::cell::Cell::get)
}

/// One run of the model: `blocks` guarded blocks, `rounds` frames. Each frame the title writes a
/// stable set of pages in every block, plus now and then pages outside it, and leaves one of the
/// set out; then our check closes what was opened. Before every check: each written page is
/// noted open, and every writable page is noted open (an open page is always noted, so the
/// check closes and notes it). After it: nothing is writable. Returns the faults taken.
fn model(predict: bool, blocks: usize, rounds: usize, seed: u64) -> (u64, f64) {
    G4K.with(|f| f.set(true));
    FORCED.with(|f| f.set(Some(predict)));
    install();
    let size = (blocks + 1) * BLOCK;
    let (section, at) = view(size);
    let base = at.div_ceil(BLOCK) * BLOCK;
    let (first, last) = (at / BLOCK, (at + size) / BLOCK);
    check(first, last);
    check(first, last);
    let mut rng = seed | 1;
    let mut next_rand = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    let stable = [1usize, 2, 3, 5, 9, 15];
    let before = faults();
    let mut write_s = 0.0;
    for round in 0..rounds {
        let mut wrote = vec![0u64; blocks];
        let began = std::time::Instant::now();
        for (b, w) in wrote.iter_mut().enumerate() {
            let skip = if next_rand() % 4 == 0 {
                stable[(next_rand() % 6) as usize]
            } else {
                99
            };
            let mut pages: Vec<usize> = stable.iter().copied().filter(|&k| k != skip).collect();
            if next_rand() % 3 == 0 {
                pages.push((next_rand() % PAGES_PER as u64) as usize);
            }
            for k in pages {
                // SAFETY: the view; guarded pages fault and are opened by the handler.
                unsafe {
                    poke(
                        base + b * BLOCK + k * KERNEL_PAGE + (next_rand() % 4096) as usize,
                        round as u8,
                    )
                };
                *w |= 1 << k;
            }
        }
        write_s += began.elapsed().as_secs_f64();
        for (b, w) in wrote.iter().enumerate() {
            let block = base / BLOCK + b;
            let (open, _) = open_of(block);
            assert_eq!(
                open & w,
                *w,
                "round {round} block {b}: a written page not noted open (missed write)"
            );
            for k in 0..PAGES_PER {
                if writable(base + b * BLOCK + k * KERNEL_PAGE) {
                    assert_ne!(
                        open & 1 << k,
                        0,
                        "round {round} block {b} page {k}: writable but not noted"
                    );
                }
            }
        }
        check(first, last);
        for b in 0..blocks {
            for k in 0..PAGES_PER {
                assert!(
                    !writable(base + b * BLOCK + k * KERNEL_PAGE),
                    "round {round}: open after the check"
                );
            }
        }
    }
    let taken = faults() - before;
    FORCED.with(|f| f.set(None));
    G4K.with(|f| f.set(false));
    drop_view(section, at, size);
    (taken, write_s)
}

/// Randomized: no write is missed with the switch on, and blocks written the same way every frame
/// take far fewer faults.
#[test]
fn predicted_pages_are_always_noted_and_save_faults() {
    let (off, _) = model(false, 16, 60, 0x9E37_79B9_7F4A_7C15);
    let (on, _) = model(true, 16, 60, 0x9E37_79B9_7F4A_7C15);
    assert!(on * 2 < off, "faults off {off}, on {on}");
}

/// Sizes the handler's parts and the switch. Ignored; `--ignored --nocapture`, release for real
/// numbers.
#[test]
#[ignore]
fn bench_fault_predict() {
    use std::time::Instant;
    use windows_sys::Win32::System::Memory::{PAGE_READONLY, PAGE_READWRITE, VirtualProtect};
    // A bare VirtualProtect pair on one 4 KiB page of a view.
    let (section, at) = view(2 * BLOCK);
    let page = at.div_ceil(BLOCK) * BLOCK;
    let n = 20_000;
    let t = Instant::now();
    let mut old = 0;
    for _ in 0..n {
        // SAFETY: our own view page.
        unsafe {
            VirtualProtect(page as *const _, KERNEL_PAGE, PAGE_READONLY, &mut old);
            VirtualProtect(page as *const _, KERNEL_PAGE, PAGE_READWRITE, &mut old);
        }
    }
    println!(
        "VirtualProtect 4 KiB: {:.2} us a call",
        t.elapsed().as_secs_f64() * 1e6 / (2 * n) as f64
    );
    drop_view(section, at, 2 * BLOCK);
    for predict in [false, true, false, true] {
        let (f, write_s) = model(predict, 64, 100, 7);
        println!(
            "VICTORY_FAULT_PREDICT={}: {f} faults over 100 rounds of 64 blocks; the title's writes with their faults {:.0} us a round, {:.2} us a fault",
            u8::from(predict),
            write_s * 1e6 / 100.0,
            write_s * 1e6 / f.max(1) as f64
        );
    }
}
