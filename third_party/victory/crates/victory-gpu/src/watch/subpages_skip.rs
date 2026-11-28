//! (feedcard, #88) `VICTORY_SUBPAGES_SKIP=1` (Live, off by default): when `VICTORY_WATCH_4K=1`
//! is active, skips all reads, writes, and clears of the legacy `SUB_PAGES` `RwLock<BTreeMap>`
//! maintained for `VICTORY_DIRTY_4K`.
//!
//! Why: the launcher enables both `VICTORY_WATCH_4K=1` (lock-free per-4-KiB `SUBS`/`WHOLE`
//! atomics read via `watch::stale_mask`) and `VICTORY_DIRTY_4K=1` (`SUB_PAGES` global
//! `RwLock<BTreeMap>` read via `watch::subpages`). In `Shadow::copy_stale`, when `watch_4k()` is
//! true, `page_mask` always calls `stale_mask` and never reads `subs`. Yet every frame:
//! - `Shadow::update_free` calls `watch::subpages(from, to)` ~4,036 times across 17 threads
//!   (acquiring `SUB_PAGES.read()`, walking the `BTreeMap`, and heap-allocating a `Vec`),
//!   previously timed inside `StaleCopyUs` ("stale copy bytes").
//! - Every guard-found written page (`written_set`), `GetWriteWatch` batch (`note_kernel_batch`),
//!   and remap (`clear_subpages_range`) takes `SUB_PAGES.write()` exclusively, blocking all 17
//!   reader threads and inflating `noting after it`.
//!
//! Because `VICTORY_WATCH_4K` is fixed for the process (`OnceLock`), skipping `SUB_PAGES` while
//! `watch_4k()` is true eliminates 100% unread work with identical copy masks and zero visual
//! risk, and stays completely inert when `VICTORY_WATCH_4K=0`. Not in the cache key.

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_SUBPAGES_SKIP");

#[cfg(test)]
thread_local! {
    pub(crate) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Live: whether `VICTORY_SUBPAGES_SKIP=1` is set.
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED.with(std::cell::Cell::get) {
        return forced;
    }
    ON.get_bool()
}

/// Whether `SUB_PAGES` maintenance and reads are skipped now: switch on and `VICTORY_WATCH_4K=1`
/// active (so `watch::stale_mask` supersedes `watch::subpages`).
#[inline]
pub(crate) fn active() -> bool {
    on() && super::watch_4k()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::watch::{
        DIRTY4K_IN_TEST, KERNEL_PAGE, NOTE_LOCKS, PAGE, WATCH_4K_IN_TEST, dirty4k_kept,
        next_asking, note_kernel_batch, stale_mask, subpages, written_set,
    };

    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            FORCED.set(None);
            DIRTY4K_IN_TEST.set(u8::MAX);
            WATCH_4K_IN_TEST.set(u8::MAX);
            NOTE_LOCKS.set(0);
        }
    }

    #[test]
    fn the_switch_is_live() {
        assert_eq!(
            ON.get_bool(),
            std::env::var_os("VICTORY_SUBPAGES_SKIP").is_some_and(|v| v == "1")
        );
        if std::env::var_os("VICTORY_SUBPAGES_SKIP").is_some() {
            return;
        }
        victory_core::settings::set("VICTORY_SUBPAGES_SKIP", "1").unwrap();
        let now = ON.get_bool();
        victory_core::settings::set("VICTORY_SUBPAGES_SKIP", "").unwrap();
        assert!(now, "a live switch change must take effect immediately");
        assert!(!ON.get_bool());
    }

    #[test]
    fn inert_when_watch_4k_is_off() {
        let _g = Guard;
        WATCH_4K_IN_TEST.set(0);
        DIRTY4K_IN_TEST.set(1);
        FORCED.set(Some(true));
        assert!(!active(), "must never skip SUB_PAGES when WATCH_4K=0");
        assert!(dirty4k_kept(), "DIRTY_4K must stay active when WATCH_4K=0");
    }

    #[test]
    fn skips_subpages_and_preserves_stale_mask_when_watch_4k_is_on() {
        let _g = Guard;
        WATCH_4K_IN_TEST.set(1);
        DIRTY4K_IN_TEST.set(1);

        // Distinct page numbers far from other tests' virtual addresses.
        let base_page_off = 0x1_0000_0000usize / PAGE + 0x4100;
        let base_page_on = 0x1_0000_0000usize / PAGE + 0x4200;

        let run = |base_page: usize, skip: bool| -> (Vec<Option<u16>>, u64, usize) {
            FORCED.set(Some(skip));
            NOTE_LOCKS.set(0);
            let a0 = next_asking();
            let a1 = next_asking();
            let mut addrs = Vec::new();
            for p in 0..8usize {
                // Deterministic pattern of 4 KiB sub-pages per 64 KiB page.
                for k in 0..16usize {
                    if ((p * 7 + k * 3) & 3) == 0 {
                        addrs.push((base_page + p) * PAGE + k * KERNEL_PAGE);
                    }
                }
            }
            note_kernel_batch(&addrs, a1);
            // Whole-page write on pages 2 and 5 (as guards / copy-back do).
            let a2 = next_asking();
            written_set(base_page + 2, a2);
            written_set(base_page + 5, a2);

            let subs = subpages(base_page * PAGE, (base_page + 8) * PAGE);
            let masks: Vec<Option<u16>> = (0..8).map(|p| stale_mask(base_page + p, a0)).collect();
            (masks, NOTE_LOCKS.get(), subs.len())
        };

        let (masks_off, locks_off, subs_off) = run(base_page_off, false);
        let (masks_on, locks_on, subs_on) = run(base_page_on, true);

        assert_eq!(
            masks_off, masks_on,
            "stale_mask must be identical with SUBPAGES_SKIP=1"
        );
        assert!(
            locks_off >= 2,
            "OFF should have taken SUB_PAGES.write() on written_set"
        );
        assert!(subs_off > 0, "OFF should have populated SUB_PAGES");
        assert_eq!(locks_on, 0, "ON must take zero SUB_PAGES.write() locks");
        assert_eq!(
            subs_on, 0,
            "ON must return empty subpages with zero SUB_PAGES reads"
        );
        // The FLUSH_PROF `subpages N/x ms` count and time are taken only while `dirty4k_kept()`
        // (`Shadow::update_free`): in this, the game's case, nothing is counted.
        FORCED.set(Some(true));
        assert!(!dirty4k_kept(), "ON: subpages calls are not counted");
        FORCED.set(Some(false));
        assert!(dirty4k_kept(), "OFF: subpages calls are counted");
        // Verify whole-page writes returned None (copy whole page) and kernel writes returned exact bitmasks.
        assert_eq!(masks_on[2], None);
        assert_eq!(masks_on[5], None);
        assert!(masks_on[0].is_some_and(|m| m != 0));
    }

    /// (#88) Release microbench: 16 threads doing 4,036 `watch::subpages` reads + 600 `written_set`
    /// writes per frame under `WATCH_4K=1` + `DIRTY_4K=1`, with `VICTORY_SUBPAGES_SKIP` off vs on.
    /// Run: `cargo test --release -p victory-gpu --lib bench_subpages_skip -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_subpages_skip() {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        const THREADS: usize = 16;
        const FRAMES: usize = 40;
        const READS: usize = 4036;
        const WRITES: usize = 600;
        const BASE_PAGE: usize = 0x2_0000_0000usize / PAGE;
        const SPAN_PAGES: usize = 4096;

        // Seed SUB_PAGES once so the OFF BTreeMap has realistic depth (~4,096 entries).
        {
            let _g = Guard;
            WATCH_4K_IN_TEST.set(1);
            DIRTY4K_IN_TEST.set(1);
            FORCED.set(Some(false));
            let seed: Vec<usize> = (0..SPAN_PAGES)
                .map(|i| (BASE_PAGE + i * 2) * PAGE + (i % 16) * KERNEL_PAGE)
                .collect();
            note_kernel_batch(&seed, next_asking());
        }

        for skip in [false, true, false, true] {
            let busy_ns = AtomicU64::new(0);
            let wall = std::time::Instant::now();
            std::thread::scope(|sc| {
                for t in 0..THREADS {
                    let busy_ns = &busy_ns;
                    sc.spawn(move || {
                        let _g = Guard;
                        WATCH_4K_IN_TEST.set(1);
                        DIRTY4K_IN_TEST.set(1);
                        FORCED.set(Some(skip));
                        let t0 = std::time::Instant::now();
                        for f in 0..FRAMES {
                            let now = next_asking();
                            for r in (t..READS).step_by(THREADS) {
                                let p = BASE_PAGE + ((r * 16) % (SPAN_PAGES * 2 - 16));
                                let v = subpages(p * PAGE, (p + 16) * PAGE);
                                std::hint::black_box(v);
                                if r < WRITES {
                                    let wp = BASE_PAGE + (((r + f) * 2) % (SPAN_PAGES * 2));
                                    written_set(wp, now);
                                }
                            }
                        }
                        busy_ns.fetch_add(t0.elapsed().as_nanos() as u64, Relaxed);
                    });
                }
            });
            let wall_ms = wall.elapsed().as_secs_f64() * 1e3 / FRAMES as f64;
            let busy_ms = busy_ns.load(Relaxed) as f64 / 1e6 / FRAMES as f64;
            println!(
                "subpages_skip={skip:5} ({THREADS} thr, {READS} reads + {WRITES} writes/frame): \
                 wall={wall_ms:.3} ms/frame, busy={busy_ms:.3} ms/frame"
            );
        }
    }
}
