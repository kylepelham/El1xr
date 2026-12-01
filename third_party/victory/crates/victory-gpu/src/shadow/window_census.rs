//! (El1xr, #497) `VICTORY_BVH_WINDOW_CENSUS=1` (off by default, read at
//! start, diagnostics only): how many 64 KiB pages of each window with a
//! card side hold anything. A window's card side is as long as the window
//! (4 MiB cells, `crate::bvh_declare::CELL`), whatever the title keeps in
//! it; with ray tracing on (`VICTORY_BVH_CARD_WINDOWS_MB=8192`) those card
//! sides held about 6 GB. A page arena (a card side made of 64 KiB pages,
//! only for pages that are not all zeros or that shaders write) would hold
//! the pages counted here.
//!
//! Every [`PERIOD`] a thread looks at the CPU side of each window made with
//! a card side: a page once seen with a byte not zero stays counted (a page
//! seen all zeros is looked at again next time). Pages where shaders' writes
//! landed are counted from the landings (`crate::bvh_declare::landed`).
//! Windows past the base (their card side made beyond what windows get
//! without the builder, `builder_windows::more`) are counted apart: they are
//! the builder's. Nothing else changes.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, Weak};
use std::time::Duration;

use super::Shadow;

/// The census page: as the shader directory's (`crate::memory`).
pub(crate) const PAGE: u64 = 64 << 10;

/// How often the CPU sides are looked at.
const PERIOD: Duration = Duration::from_secs(15);

/// `VICTORY_BVH_WINDOW_CENSUS=1`.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_BVH_WINDOW_CENSUS").is_ok_and(|v| v.trim() == "1"))
}

/// One window with a card side.
struct Entry {
    shadow: Weak<Shadow>,
    id: u64,
    len: u64,
    /// Made past the windows' base total (the builder's room).
    past_base: bool,
    /// Pages ever seen not all zeros, one bit each, from the window's start.
    full: Vec<AtomicU64>,
    /// Pages shaders' writes landed in.
    written: Vec<AtomicU64>,
}

fn entries() -> &'static Mutex<Vec<Entry>> {
    static E: OnceLock<Mutex<Vec<Entry>>> = OnceLock::new();
    E.get_or_init(|| {
        std::thread::Builder::new()
            .name("victory-window-census".into())
            .spawn(|| {
                loop {
                    std::thread::sleep(PERIOD);
                    look();
                }
            })
            .ok();
        tracing::info!("bvh window census on (VICTORY_BVH_WINDOW_CENSUS=1): 64 KiB pages of card-side windows, every 15 s");
        Mutex::new(Vec::new())
    })
}

fn bits(len: u64) -> Vec<AtomicU64> {
    (0..pages(len).div_ceil(64))
        .map(|_| AtomicU64::new(0))
        .collect()
}

fn pages(len: u64) -> u64 {
    len.div_ceil(PAGE)
}

fn set(words: &[AtomicU64], page: u64) {
    if let Some(w) = words.get((page / 64) as usize) {
        w.fetch_or(1 << (page % 64), Ordering::Relaxed);
    }
}

fn has(words: &[AtomicU64], page: u64) -> bool {
    words
        .get((page / 64) as usize)
        .is_some_and(|w| w.load(Ordering::Relaxed) & (1 << (page % 64)) != 0)
}

fn count(words: &[AtomicU64]) -> u64 {
    words
        .iter()
        .map(|w| u64::from(w.load(Ordering::Relaxed).count_ones()))
        .sum()
}

/// A window `shadow` was made with a card side; `past_base`: beyond the
/// windows' base total.
pub(super) fn made(shadow: &std::sync::Arc<Shadow>, past_base: bool) {
    if !on() {
        return;
    }
    let len = shadow.len;
    entries()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Entry {
            shadow: std::sync::Arc::downgrade(shadow),
            id: shadow.id,
            len,
            past_base,
            full: bits(len),
            written: bits(len),
        });
}

/// Shaders' writes of copy `id` (from `start`) landed: `bytes` at `address`.
pub(crate) fn landed(id: u64, start: u64, address: u64, bytes: usize) {
    if !on() || bytes == 0 {
        return;
    }
    let list = entries().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(e) = list.iter().find(|e| e.id == id) {
        let from = address.saturating_sub(start) / PAGE;
        let to = (address.saturating_sub(start) + bytes as u64 - 1) / PAGE;
        for p in from..=to.min(pages(e.len).saturating_sub(1)) {
            set(&e.written, p);
        }
    }
}

/// Whether `bytes` holds a byte not zero.
pub(crate) fn not_zero(bytes: &[u8]) -> bool {
    // SAFETY: any bytes are a valid `u64`.
    let (head, words, tail) = unsafe { bytes.align_to::<u64>() };
    head.iter().any(|&b| b != 0) || words.iter().any(|&w| w != 0) || tail.iter().any(|&b| b != 0)
}

/// What one look found, for the line.
#[derive(Default, Debug, PartialEq, Eq)]
pub(crate) struct Tally {
    pub(crate) windows: [u64; 2],
    pub(crate) bytes: [u64; 2],
    /// Pages not all zeros or written ([`Entry`]).
    pub(crate) used: [u64; 2],
    pub(crate) written: [u64; 2],
    /// Windows with three quarters of their pages or more used.
    pub(crate) dense: [u64; 2],
}

impl Tally {
    /// Adds a window: `past_base` picks the column.
    pub(crate) fn add(&mut self, past_base: bool, len: u64, used: u64, written: u64) {
        let k = usize::from(past_base);
        self.windows[k] += 1;
        self.bytes[k] += len;
        self.used[k] += used;
        self.written[k] += written;
        if used * 4 >= pages(len) * 3 {
            self.dense[k] += 1;
        }
    }
}

fn look() {
    let mut list = entries().lock().unwrap_or_else(|e| e.into_inner());
    list.retain(|e| e.shadow.strong_count() > 0);
    let mut tally = Tally::default();
    for e in list.iter() {
        let Some(s) = e.shadow.upgrade() else {
            continue;
        };
        if !s.data.is_null() {
            for p in 0..pages(e.len) {
                if has(&e.full, p) {
                    continue;
                }
                let at = p * PAGE;
                let n = PAGE.min(e.len - at) as usize;
                // SAFETY: the CPU side is `len` bytes, alive while `s` is;
                // the title or a landing may be writing it: a byte read
                // stale only delays the count to the next look.
                let page = unsafe { std::slice::from_raw_parts(s.data.add(at as usize), n) };
                if not_zero(page) {
                    set(&e.full, p);
                }
            }
        }
        let used: u64 = (0..pages(e.len))
            .filter(|&p| has(&e.full, p) || has(&e.written, p))
            .count() as u64;
        tally.add(e.past_base, e.len, used, count(&e.written));
    }
    drop(list);
    say(&tally);
}

fn say(t: &Tally) {
    let mb = |pages: u64| (pages * PAGE) >> 20;
    tracing::info!(
        "bvh window census: windows with a card side {} ({} MB) in the base, {} ({} MB) past it (the builder's); \
         64 KiB pages used (not all zeros, or written) {} MB / {} MB, written by shaders {} MB / {} MB; \
         dense windows (3/4 of pages used) {} / {}; a page arena would hold {} MB of the {} MB past the base",
        t.windows[0],
        t.bytes[0] >> 20,
        t.windows[1],
        t.bytes[1] >> 20,
        mb(t.used[0]),
        mb(t.used[1]),
        mb(t.written[0]),
        mb(t.written[1]),
        t.dense[0],
        t.dense[1],
        mb(t.used[1]),
        t.bytes[1] >> 20,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_with_one_byte_set_anywhere_is_not_zero() {
        let mut page = vec![0u8; PAGE as usize + 3];
        assert!(!not_zero(&page[1..]));
        for at in [1, 8, 4096, PAGE as usize + 2] {
            page[at] = 1;
            assert!(not_zero(&page[1..]), "byte {at}");
            page[at] = 0;
        }
    }

    #[test]
    fn pages_are_counted_once_and_dense_windows_from_three_quarters() {
        let words = bits(4 << 20);
        assert_eq!(words.len(), 1);
        set(&words, 3);
        set(&words, 3);
        set(&words, 63);
        set(&words, 64);
        assert_eq!(count(&words), 2);
        assert!(has(&words, 63) && !has(&words, 4));
        let mut t = Tally::default();
        t.add(true, 4 << 20, 48, 2);
        t.add(true, 4 << 20, 47, 0);
        t.add(false, 4 << 20, 64, 0);
        assert_eq!(t.windows, [1, 2]);
        assert_eq!(t.used, [64, 95]);
        assert_eq!(t.dense, [1, 1]);
    }
}
