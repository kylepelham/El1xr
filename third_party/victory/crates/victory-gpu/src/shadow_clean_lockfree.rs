//! (feedcard, #88) `VICTORY_CLEAN_LOCKFREE=1` (Live, off by default): `watch::nothing_new`
//! clean checks read a host copy's page-stamp mirror (`Arc<[AtomicU64]>`) with `Acquire` loads
//! and zero lock acquisitions, instead of taking `Shadow.copied`'s `RwLock` shared
//! (`VICTORY_COPIED_SHARED=1`).
//!
//! Why: in a wide flush, 17 threads across 2 CCDs hammer `Shadow.copied`'s single `SRWLOCK`
//! cache line (~8,315 clean checks/frame = 2.30 ms busy/frame) while dirty chunks take the same
//! lock exclusively for `plan_stale_subpages` (waiting 0.43-0.83 ms behind shared readers and
//! blocking incoming clean checks). Every mutation of `CopiedPages::at` already goes through
//! `CopiedPages::set` (a single `Release` store on x86_64 = plain `mov`), so keeping an atomic
//! mirror costs virtually zero on writes and lets all clean checks run completely lock-free.
//!
//! Only acts when `VICTORY_COLD_SKIP` is off (the default; cold skip also reads `verified`).
//! Same linearizable answers as `self.copied.look()` + `watch::nothing_new`: concurrent tasks
//! of one copy in a wide flush are page-disjoint, and concurrent `set(idx, 0)` invalidations
//! publish with `Release` and are observed with `Acquire`. Not in the cache key.

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_CLEAN_LOCKFREE");

#[cfg(test)]
thread_local! {
    pub(crate) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Live: whether `VICTORY_CLEAN_LOCKFREE=1` is set.
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED.with(std::cell::Cell::get) {
        return forced;
    }
    ON.get_bool()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shadow::copied_shared::CopiedLock;
    use crate::shadow::{CopiedPages, PAGE};
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            FORCED.set(None);
        }
    }

    #[test]
    fn the_switch_is_live() {
        assert_eq!(
            ON.get_bool(),
            std::env::var_os("VICTORY_CLEAN_LOCKFREE").is_some_and(|v| v == "1")
        );
        if std::env::var_os("VICTORY_CLEAN_LOCKFREE").is_some() {
            return;
        }
        victory_core::settings::set("VICTORY_CLEAN_LOCKFREE", "1").unwrap();
        let now = ON.get_bool();
        victory_core::settings::set("VICTORY_CLEAN_LOCKFREE", "").unwrap();
        assert!(now, "a live switch change must take effect immediately");
        assert!(!ON.get_bool());
    }

    #[test]
    fn atomic_mirror_tracks_set_and_plans_identically() {
        let base = 0x3_0000_0000usize / PAGE;
        let pages = 96usize;
        let lock = CopiedLock::new(CopiedPages::with_base(pages, base));
        let start = base * PAGE;
        let end = (base + pages) * PAGE;

        // Initially all zero.
        for i in 0..pages {
            assert_eq!(lock.atomic_at()[i].load(Ordering::Acquire), 0);
        }

        // Direct set + plan_stale + plan_stale_subpages + invalidation.
        {
            let mut g = lock.lock().unwrap();
            g.set(0, 10);
            g.set(5, 25);
            let _ = g.plan_stale(
                base,
                start,
                end,
                start + 2 * PAGE,
                start + 8 * PAGE,
                40,
                &[],
            );
            let _ = g.plan_stale_subpages(
                base,
                start,
                end,
                start + 10 * PAGE,
                start + 20 * PAGE,
                55,
                &[(base + 12, 50)],
                &[],
                |_, _, _| Some(0b0101),
                |_| false,
            );
            // Partial page (sub-64K request): `at[idx]` must stay 0 in both `at` and `atomic_at`.
            let _ = g.plan_stale_subpages(
                base,
                start,
                end,
                start + 30 * PAGE + 4096,
                start + 30 * PAGE + 8192,
                60,
                &[],
                &[],
                |_, _, _| None,
                |_| false,
            );
            g.set(5, 0);
        }

        let g = lock.read();
        assert_eq!(g.at[30], 0, "partial page must leave whole-page stamp 0");
        for i in 0..pages {
            assert_eq!(
                lock.atomic_at()[i].load(Ordering::Acquire),
                g.at[i],
                "atomic mirror diverged at page {i}"
            );
        }
    }

    /// Synthetic watched range with every block published clean (`BLOCK == PAGE`), far from the
    /// address ranges other tests use.
    fn published_range(first_page: usize, pages: usize) -> u64 {
        let epoch = crate::watch::asking_for_test();
        crate::watch::publish_for_test(first_page, first_page + pages, epoch);
        epoch
    }

    #[test]
    fn nothing_new_atomic_matches_locked_randomized() {
        let _g = Guard;
        const PAGES: usize = 96;
        let base = 0x5_0000_0000usize / PAGE + 0x3100;
        published_range(base, PAGES);
        let lock = CopiedLock::new(CopiedPages::with_base(PAGES, base));
        let t0 = crate::watch::asking_for_test();
        {
            let mut g = lock.lock().unwrap();
            for i in 0..PAGES {
                g.set(i, t0);
            }
        }

        // Deterministic xorshift64: writes, refreshes, invalidations, unpublishing, and queries
        // over short (1..=32 pages, stack path) and long (65..=95 pages) spans.
        let mut seed = 0xfeed_c4d0_9950_3d01u64;
        let mut next = || -> usize {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize
        };

        let (mut trues, mut falses) = (0usize, 0usize);
        for round in 0..2000usize {
            match next() % 6 {
                0 => {
                    crate::watch::written_for_test(base + next() % PAGES);
                }
                1 | 2 => {
                    let now = crate::watch::asking_for_test();
                    let a = next() % PAGES;
                    let b = (a + 1 + next() % 48).min(PAGES);
                    let mut g = lock.lock().unwrap();
                    for i in a..b {
                        g.set(i, now);
                    }
                }
                3 => {
                    lock.lock().unwrap().set(next() % PAGES, 0);
                }
                4 if round % 5 == 0 => {
                    let b = base + next() % PAGES;
                    crate::watch::publish_for_test(b, b + 1, 0);
                }
                4 => {
                    let b = base + next() % PAGES;
                    let epoch = crate::watch::asking_for_test();
                    crate::watch::publish_for_test(b, b + 1, epoch);
                }
                _ => {}
            }
            for long_span in [false, true] {
                let len_pages = if long_span { 65 + next() % (PAGES - 65) } else { 1 + next() % 32 };
                let lo = next() % (PAGES - len_pages + 1);
                // Unaligned byte ends inside the first and last pages, as refresh ranges are.
                let q_from = (base + lo) * PAGE + (next() % PAGE);
                let q_to = (base + lo + len_pages - 1) * PAGE + 1 + (next() % (PAGE - 1));
                let locked = {
                    let g = lock.read();
                    crate::watch::nothing_new(q_from, q_to, base, &g.at)
                };
                let atomic =
                    crate::watch::nothing_new_atomic(q_from, q_to, base, lock.atomic_at());
                assert_eq!(
                    locked, atomic,
                    "round={round} long={long_span} lo={lo} len={len_pages}"
                );
                if atomic {
                    trues += 1;
                } else {
                    falses += 1;
                }
            }
        }
        // Out-of-range queries agree too.
        let below = (base - 1) * PAGE;
        let g = lock.read();
        assert_eq!(
            crate::watch::nothing_new(below, below + 2 * PAGE, base, &g.at),
            crate::watch::nothing_new_atomic(below, below + 2 * PAGE, base, lock.atomic_at())
        );
        let past = (base + PAGES - 1) * PAGE;
        assert_eq!(
            crate::watch::nothing_new(past, past + 2 * PAGE, base, &g.at),
            crate::watch::nothing_new_atomic(past, past + 2 * PAGE, base, lock.atomic_at())
        );
        assert!(
            trues > 100 && falses > 100,
            "must exercise clean ({trues}) and dirty ({falses}) outcomes"
        );
    }

    /// (#88) Release microbench of the real functions: 16 threads, 8,315 clean checks of 16
    /// pages plus one exclusive plan (16 `set`s) per 7 chunks per frame, on a 174 MiB
    /// (2,784-page) published heap: `look()`-style `read()` + `nothing_new` vs
    /// `nothing_new_atomic` with no lock.
    /// Run: `cargo test --release -p victory-gpu --lib bench_clean_lockfree -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_clean_lockfree() {
        use std::sync::atomic::Ordering::Relaxed;
        const PAGES: usize = 2784;
        const THREADS: usize = 16;
        const CHUNKS: usize = 8315;
        const FRAMES: usize = 40;
        let base = 0x6_0000_0000usize / PAGE;
        published_range(base, PAGES);
        let lock = CopiedLock::new(CopiedPages::with_base(PAGES, base));
        let t0 = crate::watch::asking_for_test();
        {
            let mut g = lock.lock().unwrap();
            for p in 0..PAGES {
                g.set(p, t0);
            }
        }

        for lockfree in [false, true, false, true] {
            let clean_ns = AtomicU64::new(0);
            let plan_ns = AtomicU64::new(0);
            let cleans = AtomicU64::new(0);
            let wall = std::time::Instant::now();
            std::thread::scope(|sc| {
                for t in 0..THREADS {
                    let (lock, clean_ns, plan_ns, cleans) = (&lock, &clean_ns, &plan_ns, &cleans);
                    sc.spawn(move || {
                        let (mut c_ns, mut p_ns, mut n) = (0u64, 0u64, 0u64);
                        for f in 0..FRAMES {
                            for c in (t..CHUNKS).step_by(THREADS) {
                                let off = (c * 16) % (PAGES - 16);
                                if (c + f) % 7 == 0 {
                                    let tp = std::time::Instant::now();
                                    let now = crate::watch::asking_for_test();
                                    let mut g = lock.lock().unwrap();
                                    for p in off..off + 16 {
                                        g.set(p, now);
                                    }
                                    drop(g);
                                    p_ns += tp.elapsed().as_nanos() as u64;
                                } else {
                                    let (a, e) = ((base + off) * PAGE, (base + off + 16) * PAGE);
                                    let tc = std::time::Instant::now();
                                    let clean = if lockfree {
                                        crate::watch::nothing_new_atomic(a, e, base, lock.atomic_at())
                                    } else {
                                        let g = lock.read();
                                        crate::watch::nothing_new(a, e, base, &g.at)
                                    };
                                    c_ns += tc.elapsed().as_nanos() as u64;
                                    n += u64::from(clean);
                                }
                            }
                        }
                        clean_ns.fetch_add(c_ns, Relaxed);
                        plan_ns.fetch_add(p_ns, Relaxed);
                        cleans.fetch_add(n, Relaxed);
                    });
                }
            });
            let wall_ms = wall.elapsed().as_secs_f64() * 1e3 / FRAMES as f64;
            let c_ms = clean_ns.load(Relaxed) as f64 / 1e6 / FRAMES as f64;
            let p_ms = plan_ns.load(Relaxed) as f64 / 1e6 / FRAMES as f64;
            println!(
                "clean_lockfree={lockfree:5} ({THREADS} thr, {CHUNKS} checks/frame): \
                 wall={wall_ms:.3} ms/frame, clean_busy={c_ms:.3} ms, plan_busy={p_ms:.3} ms, \
                 clean={}",
                cleans.load(Relaxed) / FRAMES as u64
            );
        }
    }
}
