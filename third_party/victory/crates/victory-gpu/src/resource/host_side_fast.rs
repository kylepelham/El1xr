//! (entryhitch, #16) `VICTORY_HOST_SIDE_FAST=1` (Live, off by default): a draw's read of a
//! title texture's host side (`draw::readable` → [`super::with_host_side`]) without the
//! texture's lock.
//!
//! `resource::host_side` took the texture's `made` lock, wrote its `used` time and cloned the
//! host copy's and twin's `Arc`s (and dropped them after): five interlocked writes to lines every
//! recording thread that reads the texture shares. The multi-thread bench lost 1.3-1.6 µs a call
//! at 8 threads on one texture.
//!
//! With the switch each recording thread keeps the host sides it read in a small cache of its
//! own, each with the texture's `made_gen`: a number taken from one counter each time the
//! texture's `made` changes (under its lock), so no two states of any textures share one. A read
//! whose texture's `made_gen` matches its cached entry uses that entry by reference: one load of
//! the generation, and the `used` time written only when it moved (tenths of a second). Anything
//! else takes the lock as before and caches what it found.
//!
//! A cached entry holds its `Arc`s, which keeps the copy alive (and not idle: `strong_count`)
//! while it is cached, as a list's own hold does. The thread's cache is emptied when it begins
//! another list (`draw::State::reset`), and entries a read replaces while the cache is lent out
//! (a read inside a read) wait in `graveyard` until the outermost read ends.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::{HostTexture, Twin};

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_HOST_SIDE_FAST");

/// Whether reads take the cached path (`VICTORY_HOST_SIDE_FAST`).
#[inline]
pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// The counter `made_gen` values come from (0 is never one).
static NEXT_GEN: AtomicU64 = AtomicU64::new(1);

/// A fresh `made_gen`.
pub(super) fn next_gen() -> u64 {
    NEXT_GEN.fetch_add(1, Relaxed)
}

/// Entries per thread (direct-mapped by texture address).
const WAYS: usize = 128;

/// Boxed: a lent entry's `Arc`s stay where they are when the entry moves to `graveyard`.
type Entry = Box<(usize, u64, Arc<HostTexture>, Option<Arc<Twin>>)>;

#[derive(Default)]
struct Cache {
    entries: Vec<Option<Entry>>,
    /// Reads in progress on this thread (a read inside a read).
    depth: u32,
    /// Replaced entries kept until the outermost read ends.
    graveyard: Vec<Entry>,
    hits: u64,
    misses: u64,
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::default());
}

/// `[hits, misses]`.
static COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

#[inline]
fn way(this: usize) -> usize {
    (this >> 6 ^ this >> 13) % WAYS
}

/// Lends entry `at` (whose texture `this` is at `generation`) to `f`, then ends the read.
fn lend<R>(at: usize, f: impl FnOnce(&Arc<HostTexture>, Option<&Arc<Twin>>) -> R) -> R {
    let (copy, twin) = CACHE.with_borrow_mut(|c| {
        c.depth += 1;
        let (_, _, copy, twin) = &**c.entries[at].as_ref().expect("lent entry");
        (
            std::ptr::from_ref(copy),
            twin.as_ref().map(std::ptr::from_ref),
        )
    });
    // SAFETY: the entry's `Arc`s stay alive until `depth` is back to 0: a replaced entry waits in
    // `graveyard`, `forget` waits for the outermost read, and nothing else drops entries.
    let result = unsafe { f(&*copy, twin.map(|t| &*t)) };
    CACHE.with_borrow_mut(|c| {
        c.depth -= 1;
        if c.depth == 0 {
            c.graveyard.clear();
        }
    });
    result
}

/// [`super::with_host_side`] with the switch: from this thread's cache when texture `this`'s
/// host side is unchanged since it was cached, else as `host_side` and cached.
pub(super) fn with<R>(
    this: usize,
    hosted: &super::Hosted,
    f: impl FnOnce(&Arc<HostTexture>, Option<&Arc<Twin>>) -> R,
    miss: impl FnOnce() -> Option<(super::Made, u64)>,
) -> Option<R> {
    let at = way(this);
    let generation = hosted.made_gen.load(std::sync::atomic::Ordering::Acquire);
    let hit = CACHE.with_borrow_mut(|c| {
        if c.entries.is_empty() {
            c.entries.resize_with(WAYS, || None);
        }
        let hit = c.entries[at]
            .as_ref()
            .is_some_and(|e| e.0 == this && e.1 == generation);
        if hit {
            c.hits += 1;
        } else {
            c.misses += 1;
        }
        if c.hits + c.misses >= 256 {
            COUNTS[0].fetch_add(std::mem::take(&mut c.hits), Relaxed);
            COUNTS[1].fetch_add(std::mem::take(&mut c.misses), Relaxed);
        }
        hit
    });
    if hit {
        let now = crate::host::moment();
        if hosted.used.load(Relaxed) != now {
            hosted.used.store(now, Relaxed);
        }
        return Some(lend(at, f));
    }
    let ((copy, twin), generation) = miss()?;
    CACHE.with_borrow_mut(|c| {
        let old = c.entries[at].replace(Box::new((this, generation, copy, twin)));
        if let Some(old) = old
            && c.depth > 0
        {
            c.graveyard.push(old);
        }
    });
    Some(lend(at, f))
}

/// The recording thread begins another list: its cached host sides are let go (after the
/// outermost read, if one is in progress).
pub(crate) fn forget() {
    CACHE.with_borrow_mut(|c| {
        if c.depth > 0 {
            for e in c.entries.iter_mut() {
                if let Some(e) = e.take() {
                    c.graveyard.push(e);
                }
            }
        } else {
            c.entries.iter_mut().for_each(|e| *e = None);
        }
    });
}

/// One line a second, once the switch was used.
pub(crate) fn line(frames: f64) {
    let [hits, misses] = COUNTS.each_ref().map(|a| a.swap(0, Relaxed));
    if frames <= 0.0 || hits + misses == 0 {
        return;
    }
    tracing::info!(
        "texture host side reads per frame (VICTORY_HOST_SIDE_FAST={}): {:.0} without the lock, {:.0} under it ({:.0}% without)",
        u8::from(on()),
        hits as f64 / frames,
        misses as f64 / frames,
        100.0 * hits as f64 / (hits + misses) as f64,
    );
}

#[cfg(test)]
#[path = "host_side_fast_tests.rs"]
mod tests;
