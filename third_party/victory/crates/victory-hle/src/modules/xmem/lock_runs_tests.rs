use super::*;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PAGE: usize = 1 << 16;
const SHARD: usize = 1 << 24;

/// What a page shows in the fake: a slice (`Shown(n)`), or nothing between an unmap and a map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Shown(u32),
    Hole,
}

/// The fake page table: pages from `base`, and the pages the GPU side was told of.
struct Fake {
    base: usize,
    pages: Arc<Mutex<Vec<Page>>>,
    told: Vec<usize>,
    map_sleep: Duration,
}

impl Fake {
    fn new(base: usize, n: usize, map_sleep: Duration) -> Self {
        Fake {
            base,
            pages: Arc::new(Mutex::new(vec![Page::Shown(0); n])),
            told: Vec::new(),
            map_sleep,
        }
    }
    fn index(&self, at: usize) -> usize {
        (at - self.base) / PAGE
    }
}

fn lock(_: &Fake, at: usize, len: usize) -> victory_gpu::Remapping {
    victory_gpu::title_memory_remapping_range(at, len)
}

fn unmap(f: &mut Fake, at: usize, len: usize) {
    let lo = f.index(at);
    let mut pages = f.pages.lock().unwrap();
    for k in lo..lo + len / PAGE {
        pages[k] = Page::Hole;
        f.told.push(k);
    }
}

/// Maps `len` bytes from the slice `first` on (`Shown(first + k)`), as one view.
fn map(f: &mut Fake, at: usize, len: usize, first: u32) -> bool {
    std::thread::sleep(f.map_sleep);
    let lo = f.index(at);
    let mut pages = f.pages.lock().unwrap();
    for k in 0..len / PAGE {
        pages[lo + k] = Page::Shown(first + k as u32);
        f.told.push(lo + k);
    }
    true
}

/// The way before the switch: one lock over the range, all unmapped, then the pieces mapped.
fn whole(f: &mut Fake, at: usize, len: usize, pieces: Vec<Piece<u32>>) -> bool {
    let _changing = lock(f, at, len);
    unmap(f, at, len);
    pieces
        .into_iter()
        .all(|(at, len, s)| s.is_none_or(|s| map(f, at, len, s)))
}

/// Each piece a group of its own (no old view crosses a boundary).
fn apart(pieces: Vec<Piece<u32>>) -> Vec<Group<u32>> {
    groups(pieces, |_| false)
}

/// Single-page pieces over `n` pages from `base`, showing slices `first..`.
fn page_pieces(base: usize, n: usize, first: u32) -> Vec<Piece<u32>> {
    (0..n)
        .map(|k| (base + k * PAGE, PAGE, Some(first + k as u32)))
        .collect()
}

/// A reader that reads `[at, at + PAGE)` in place over and over until `stop` (at least once),
/// checking under the lock that the page is not between views; returns how many reads it made.
/// Returns once it has read once, so the calls after it run beside it.
fn reader(
    pages: Arc<Mutex<Vec<Page>>>,
    base: usize,
    at: usize,
    stop: Arc<std::sync::atomic::AtomicBool>,
) -> std::thread::JoinHandle<u64> {
    let first = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = first.clone();
    let handle = std::thread::spawn(move || {
        let mut reads = 0;
        while reads == 0 || !stop.load(Relaxed) {
            let _reading = victory_gpu::title_memory_reading_range(at, PAGE);
            let page = pages.lock().unwrap()[(at - base) / PAGE];
            assert_ne!(page, Page::Hole, "a page was between views while it was read at {at:#x}");
            reads += 1;
            first.store(true, Relaxed);
        }
        reads
    });
    while !seen.load(Relaxed) {
        std::thread::yield_now();
    }
    handle
}

/// The tests that set the switch, one at a time.
static SETTING: Mutex<()> = Mutex::new(());

#[test]
fn the_switch_is_live_and_off_by_default() {
    let _one = SETTING.lock().unwrap_or_else(|e| e.into_inner());
    victory_core::settings::check_live("VICTORY_REMAP_LOCK_RUNS", "1", on, false, true);
}

#[test]
fn pieces_are_runs_of_following_slices_then_the_unknown_rest() {
    let next = |a: &u32, b: &u32| *b == a + 1;
    let (p, ok) = pieces(
        0x1000_0000,
        PAGE,
        &[Some(5), Some(6), Some(9), Some(10), Some(11)],
        next,
    );
    assert!(ok);
    assert_eq!(
        p,
        vec![
            (0x1000_0000, 2 * PAGE, Some(5)),
            (0x1000_0000 + 2 * PAGE, 3 * PAGE, Some(9))
        ]
    );
    let (p, ok) = pieces(0x1000_0000, PAGE, &[Some(5), None, Some(7)], next);
    assert!(!ok);
    assert_eq!(
        p,
        vec![
            (0x1000_0000, PAGE, Some(5)),
            (0x1000_0000 + PAGE, 2 * PAGE, None)
        ]
    );
}

/// A reader of a page the call reaches late gets in before the call ends with the switch, and
/// only after it ends without.
#[test]
fn a_reader_gets_in_before_the_call_ends() {
    use std::sync::atomic::AtomicBool;
    let base = 0x31 * SHARD;
    let n = 32;
    for runs in [false, true] {
        let mut f = Fake::new(base, n, Duration::from_millis(3));
        let pages = f.pages.clone();
        let late = base + (n - 1) * PAGE;
        // Set at the call's first map: the call holds a lock over `late` from then on without the
        // switch, and has 31 runs left with it.
        let mapping = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let call = {
            let mapping = mapping.clone();
            std::thread::spawn(move || {
                let pieces = page_pieces(base, n, 100);
                let map_noted = |f: &mut Fake, at, len, s| {
                    mapping.store(true, Relaxed);
                    map(f, at, len, s)
                };
                let ok = if runs {
                    change(&mut f, apart(pieces), lock, unmap, map_noted)
                } else {
                    let _changing = lock(&f, base, n * PAGE);
                    unmap(&mut f, base, n * PAGE);
                    let map_noted = map_noted;
                    pieces.into_iter().all(|(at, len, s)| map_noted(&mut f, at, len, s.unwrap()))
                };
                assert!(ok);
                Instant::now()
            })
        };
        let read = std::thread::spawn(move || {
            while !mapping.load(Relaxed) {
                std::thread::yield_now();
            }
            let asked = Instant::now();
            let _reading = victory_gpu::title_memory_reading_range(late, PAGE);
            tx.send((asked, Instant::now())).unwrap();
            assert_ne!(pages.lock().unwrap()[n - 1], Page::Hole);
        });
        let ended = call.join().unwrap();
        read.join().unwrap();
        let (asked, got_in) = rx.recv().unwrap();
        if runs {
            if asked >= ended {
                continue; // the reader was not scheduled before the call ended (machine overloaded)
            }
            let (waited, left) = (got_in - asked, ended - asked);
            // One run is 3 ms (more under load); the rest of the call is ~30 runs. Without the
            // switch the reader waits all that is left.
            assert!(waited * 2 < left, "run by run: the reader waited {waited:?} of the {left:?} the call had left");
        } else {
            assert!(got_in + Duration::from_millis(15) >= ended, "one lock for the call: the reader got in {:?} before it ended", ended - got_in);
        }
    }
}

/// Readers all over the range while the call runs never find a page between views, either way.
#[test]
fn a_page_is_never_between_views_while_its_shard_is_read() {
    let base = 0x47 * SHARD;
    let n = 48;
    for runs in [false, true] {
        let mut f = Fake::new(base, n, Duration::from_micros(300));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let readers: Vec<_> = [0, 7, 23, 47]
            .iter()
            .map(|&k| reader(f.pages.clone(), base, base + k * PAGE, stop.clone()))
            .collect();
        for round in 0..4u32 {
            let pieces = page_pieces(base, n, 1000 * (round + 1));
            let ok = if runs {
                change(&mut f, apart(pieces), lock, unmap, |f, at, len, s| {
                    map(f, at, len, s)
                })
            } else {
                whole(&mut f, base, n * PAGE, pieces)
            };
            assert!(ok);
        }
        stop.store(true, Relaxed);
        let reads: u64 = readers.into_iter().map(|r| r.join().unwrap()).sum();
        assert!(reads > 0);
        assert_eq!(f.pages.lock().unwrap()[5], Page::Shown(4005));
    }
}

/// The GPU side is told of the same pages, and the call ends with the same mapping, either way.
#[test]
fn the_pages_told_and_the_end_state_do_not_change() {
    let base = 0x5a * SHARD;
    let n = 40;
    let pieces = || {
        vec![
            (base, 3 * PAGE, Some(10u32)),
            (base + 3 * PAGE, PAGE, Some(70)),
            (base + 4 * PAGE, 36 * PAGE, Some(200)),
        ]
    };
    let mut off = Fake::new(base, n, Duration::ZERO);
    assert!(whole(&mut off, base, n * PAGE, pieces()));
    let mut runs = Fake::new(base, n, Duration::ZERO);
    assert!(change(&mut runs, apart(pieces()), lock, unmap, |f, at, len, s| {
        map(f, at, len, s)
    }));
    let (mut a, mut b) = (off.told.clone(), runs.told.clone());
    a.sort_unstable();
    b.sort_unstable();
    assert_eq!(a, b, "the same pages told, as often");
    assert_eq!(off.told.len(), 2 * n);
    assert_eq!(*off.pages.lock().unwrap(), *runs.pages.lock().unwrap());
}

/// The 265 ms call of `09_b0b` frame 615 in small: 13,000 single-page views is replayed as 512
/// pages, notices counted: one unmap and one map notice per page, with or without the switch.
#[test]
fn a_long_call_tells_each_page_once_unmapped_and_once_mapped() {
    let base = 0x63 * SHARD;
    let n = 512;
    for runs in [false, true] {
        let mut f = Fake::new(base, n, Duration::ZERO);
        let pieces = page_pieces(base, n, 1);
        let ok = if runs {
            change(&mut f, apart(pieces), lock, unmap, |f, at, len, s| {
                map(f, at, len, s)
            })
        } else {
            whole(&mut f, base, n * PAGE, pieces)
        };
        assert!(ok);
        let mut per = vec![0u32; n];
        for &k in &f.told {
            per[k] += 1;
        }
        assert!(
            per.iter().all(|&c| c == 2),
            "runs={runs}: each page told twice"
        );
    }
}

/// A range over three 16 MB shards with runs that cross the shard boundaries: readers on both
/// sides of each boundary never find a page between views, and the mapping ends right.
#[test]
fn runs_crossing_shard_boundaries_keep_readers_safe() {
    let base = 0x70 * SHARD - 4 * PAGE;
    let n = 2 * SHARD / PAGE + 8;
    let mut f = Fake::new(base, n, Duration::from_micros(200));
    let per_shard = SHARD / PAGE;
    // Runs of 8 pages, starting 4 pages before the first boundary: each boundary is crossed.
    let pieces: Vec<Piece<u32>> = (0..n / 8)
        .map(|r| (base + r * 8 * PAGE, 8 * PAGE, Some(r as u32 * 8)))
        .collect();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let edges = [3, 4, per_shard + 3, per_shard + 4, n - 1];
    let readers: Vec<_> = edges
        .iter()
        .map(|&k| reader(f.pages.clone(), base, base + k * PAGE, stop.clone()))
        .collect();
    assert!(change(&mut f, apart(pieces), lock, unmap, |f, at, len, s| map(
        f, at, len, s
    )));
    stop.store(true, Relaxed);
    for r in readers {
        r.join().unwrap();
    }
    let pages = f.pages.lock().unwrap();
    assert!((0..n).all(|k| pages[k] == Page::Shown(k as u32)));
}

/// Two calls racing over overlapping ranges, each holding the page table for its call as the
/// title's calls do: no deadlock, no reader finds a hole, and the overlap shows the call that ran
/// last.
#[test]
fn two_calls_racing_on_overlapping_ranges() {
    let base = 0x88 * SHARD;
    let n = 96;
    let table = Arc::new(Mutex::new(Fake::new(base, n, Duration::from_micros(200))));
    let pages = table.lock().unwrap().pages.clone();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let readers: Vec<_> = [10, 40, 60, 90]
        .iter()
        .map(|&k| reader(pages.clone(), base, base + k * PAGE, stop.clone()))
        .collect();
    let order = Arc::new(Mutex::new(Vec::new()));
    let calls: Vec<_> = [(0usize, 64usize, 1000u32), (32, 64, 5000)]
        .into_iter()
        .map(|(lo, len, first)| {
            let (table, order) = (table.clone(), order.clone());
            std::thread::spawn(move || {
                for _ in 0..5 {
                    let mut f = table.lock().unwrap();
                    let pieces = page_pieces(base + lo * PAGE, len, first);
                    assert!(change(&mut *f, apart(pieces), lock, unmap, |f, at, len, s| map(
                        f, at, len, s
                    )));
                    order.lock().unwrap().push(first);
                }
            })
        })
        .collect();
    for c in calls {
        c.join().unwrap();
    }
    stop.store(true, Relaxed);
    for r in readers {
        r.join().unwrap();
    }
    let last = *order.lock().unwrap().last().unwrap();
    let pages = pages.lock().unwrap();
    let want_48 = if last == 1000 {
        Page::Shown(1048)
    } else {
        Page::Shown(5016)
    };
    assert_eq!(pages[48], want_48, "the overlap shows the last call");
    assert_eq!(pages[10], Page::Shown(1010));
    assert_eq!(pages[90], Page::Shown(5058));
}

/// A piece that cannot be mapped fails the call and leaves it and the rest unmapped, as the
/// whole-range unmap did.
#[test]
fn a_failed_piece_leaves_the_rest_unmapped() {
    let base = 0x99 * SHARD;
    let mut f = Fake::new(base, 6, Duration::ZERO);
    let pieces = vec![
        (base, 2 * PAGE, Some(1u32)),
        (base + 2 * PAGE, 2 * PAGE, Some(9)),
        (base + 4 * PAGE, 2 * PAGE, None),
    ];
    let ok = change(&mut f, apart(pieces), lock, unmap, |f, at, len, s| {
        s != 9 && map(f, at, len, s)
    });
    assert!(!ok);
    let pages = f.pages.lock().unwrap();
    assert_eq!(pages[..2], [Page::Shown(1), Page::Shown(2)]);
    assert!(pages[2..].iter().all(|&p| p == Page::Hole));
}

/// Pieces an old view crosses between stay one group (one lock, one unmap); others are apart.
#[test]
fn pieces_an_old_view_crosses_stay_together() {
    let b = 0x1000_0000;
    let pieces: Vec<Piece<u32>> = (0..6).map(|k| (b + k * PAGE, PAGE, Some(k as u32))).collect();
    // An old view over pages 1..4 crosses the boundaries at pages 2 and 3.
    let g = groups(pieces, |at| at == b + 2 * PAGE || at == b + 3 * PAGE);
    let spans: Vec<(usize, usize, usize)> = g.iter().map(|g| ((g.at - b) / PAGE, g.len / PAGE, g.pieces.len())).collect();
    assert_eq!(spans, vec![(0, 1, 1), (1, 3, 3), (4, 1, 1), (5, 1, 1)]);
}

/// The real xmem calls with the switch on: map, copy and scatter leave the same views and bytes
/// as with it off, a big old view is unmapped once (no tail mapped again per run), and a reader in
/// place on the range never faults while the calls run.
#[test]
fn the_real_calls_match_the_whole_range_way() {
    use super::super::tests::{allocate_pages, reserve_pages, views_of};
    use super::super::{XMemFreePhysicalPages, XMemMapPhysicalPages, XMemMapPhysicalPagesScatter, map_alias};
    use std::ffi::c_void;
    if std::env::var_os("VICTORY_REMAP_LOCK_RUNS").is_some() {
        return;
    }
    let _one = SETTING.lock().unwrap_or_else(|e| e.into_inner());
    let n = 24;
    let run = |on: bool| {
        victory_core::settings::set("VICTORY_REMAP_LOCK_RUNS", if on { "1" } else { "" }).unwrap();
        assert_eq!(super::on(), on);
        let pages = allocate_pages(n);
        let (a, b) = (reserve_pages(n), reserve_pages(n));
        let at = |base: *mut c_void, k: usize| base.wrapping_byte_add(k * PAGE).cast::<u32>();
        // One big view, then mapped again in a scattered order: the old view is crossed everywhere.
        assert_eq!(XMemMapPhysicalPages(a, n, pages.as_ptr()), a);
        for k in 0..n {
            // SAFETY: mapped read-write.
            unsafe { at(a, k).write(k as u32) };
        }
        let order: Vec<usize> = (0..n).map(|k| pages[(k * 7) % n]).collect();
        // Another order of single pages (a run over pages left as one-page placeholders is not
        // mapped either way: the title maps the pages it scatters one by one).
        let other: Vec<usize> = (0..n).map(|k| pages[(k * 5) % n]).collect();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let first = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader = {
            let (stop, first, addr) = (stop.clone(), first.clone(), at(a, 5) as usize);
            std::thread::spawn(move || {
                let mut reads = 0u64;
                while !stop.load(Relaxed) || reads == 0 {
                    let _reading = victory_gpu::title_memory_reading_range(addr, PAGE);
                    // SAFETY: under the read lock the page is mapped (the invariant under test).
                    std::hint::black_box(unsafe { (addr as *const u32).read_volatile() });
                    reads += 1;
                    first.store(true, Relaxed);
                }
                reads
            })
        };
        while !first.load(Relaxed) {
            std::thread::yield_now();
        }
        for i in 0..20 {
            assert_eq!(XMemMapPhysicalPages(a, n, order.as_ptr()), a, "on={on} round {i} scattered, views {:?}", views_of(a, n));
            assert_eq!(XMemMapPhysicalPages(a, n, other.as_ptr()), a, "on={on} round {i} other, views {:?}", views_of(a, n));
        }
        assert_eq!(XMemMapPhysicalPages(a, n, order.as_ptr()), a);
        stop.store(true, Relaxed);
        assert!(reader.join().expect("the reader never faulted") > 0);
        let mapped_a = views_of(a, n);
        // SAFETY: mapped.
        let bytes_a: Vec<u32> = (0..n).map(|k| unsafe { at(a, k).read() }).collect();
        assert!(map_alias(b as u64, a as u64, (n * PAGE) as u64));
        let mapped_b = views_of(b, n);
        // SAFETY: mapped.
        let bytes_b: Vec<u32> = (0..n).map(|k| unsafe { at(b, k).read() }).collect();
        let addresses: Vec<*mut c_void> = (0..6).map(|k| a.wrapping_byte_add(k * PAGE)).collect();
        let want = [pages[3], 0, pages[1], pages[0], 0, pages[2]];
        assert_eq!(XMemMapPhysicalPagesScatter(addresses.as_ptr(), 6, want.as_ptr()), 1);
        let mapped_s = views_of(a, n);
        assert_eq!(XMemMapPhysicalPages(a, n, std::ptr::null()), a);
        assert!(map_alias(b as u64, 0, (n * PAGE) as u64));
        assert_eq!(XMemFreePhysicalPages(n, pages.as_ptr()), 1);
        (mapped_a, bytes_a, mapped_b, bytes_b, mapped_s)
    };
    let off = run(false);
    let on = run(true);
    victory_core::settings::set("VICTORY_REMAP_LOCK_RUNS", "").unwrap();
    assert_eq!(off.0, on.0, "views after map");
    assert_eq!(off.1, on.1, "bytes after map");
    assert_eq!(off.2, on.2, "views after copy");
    assert_eq!(off.3, on.3, "bytes after copy");
    assert_eq!(off.4, on.4, "views after scatter");
    assert_eq!(on.1, (0..n).map(|k| ((k * 7) % n) as u32).collect::<Vec<_>>());
}
