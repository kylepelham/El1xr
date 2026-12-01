//! (lowmem #463) `VICTORY_SHARED_POOL_SPLIT=1` (restart, off by default): the shared pool
//! (host copies of title memory, in the PC's memory the card reads) cuts the copies of
//! windows outside title buffers from blocks of their own, apart from the copies of title
//! buffers and the rest (those by size class, as `VICTORY_HEAP_POOL_CLASSES` does for
//! textures), the fullest block of a class first.
//!
//! Why: on a 14.4 GB card budget (gpud_19, 2026-11-29) the PC's memory shared with the card
//! went 1.5 -> 7.2 GB in 16 minutes and never came down. Of it the shared pool's blocks were
//! 6.2 GB for 3.7 GB its pieces held: 97 blocks, 54 of them a quarter to three quarters held,
//! 2.4 GB of holes. The pool grows to each teleport's peak (held 5.2 GB) and keeps the blocks:
//! windows (1.9 GB, let go once idle, `shadow::let_go_idle`) are cut first-fit between buffer
//! copies that live on, so no block empties and `VICTORY_HEAP_POOL_TRIM` lets none go. Apart,
//! the windows' blocks empty as their windows go and are let go after the trim's idle time.
//!
//! Line every 30 s: `shared pool split:` (blocks holding windows and others, bytes held,
//! holes). Not a shader or pipeline key.

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::{BLOCK, Pool, lock};

/// The class of windows' pieces (the size classes are 1 to 3).
pub(super) const WINDOW: u8 = 4;

thread_local! {
    /// The class the shared pool cuts for on this thread now (0: by size).
    static HINT: Cell<u8> = const { Cell::new(0) };
}

/// `VICTORY_SHARED_POOL_SPLIT=1`, read once.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        victory_core::settings::get("VICTORY_SHARED_POOL_SPLIT").is_some_and(|v| v.trim() == "1")
    })
}

/// Runs `make` (which makes a window's shared buffer) with the window class asked for.
pub(crate) fn as_window<T>(make: impl FnOnce() -> T) -> T {
    if !on() {
        return make();
    }
    let before = HINT.replace(WINDOW);
    let made = make();
    HINT.set(before);
    made
}

/// The class a classed pool cuts a piece of `len` bytes for: the asked one, else by size.
pub(super) fn class_for(len: u64) -> u8 {
    match HINT.get() {
        0 => super::pool_classes::class_of(len),
        asked => asked,
    }
}

/// Sets the shared pool classed once, if asked.
pub(super) fn configure<B: Clone>(pool: &'static std::sync::Mutex<Pool<B>>) {
    static DONE: OnceLock<()> = OnceLock::new();
    DONE.get_or_init(|| {
        if on() {
            lock(pool).classed = true;
            tracing::info!(
                "shared pool split (VICTORY_SHARED_POOL_SPLIT=1): copies of windows cut from blocks of their own, the rest by size class, the fullest first"
            );
        }
    });
}

/// Blocks holding pieces, bytes held and holes: of windows, of the rest.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Split {
    pub(super) blocks: [u64; 2],
    pub(super) held: [u64; 2],
    pub(super) holes: [u64; 2],
}

impl<B: Clone> Pool<B> {
    pub(super) fn split(&self) -> Split {
        let mut s = Split::default();
        for b in self.blocks.iter().flatten() {
            let free: u64 = b.free.0.values().sum();
            if free >= BLOCK {
                continue;
            }
            let i = usize::from(b.class != WINDOW);
            s.blocks[i] += 1;
            s.held[i] += BLOCK - free;
            s.holes[i] += free;
        }
        s
    }
}

/// The line, every sixth call (the commit line's 5 s), while on.
pub(super) fn tick<B: Clone>(pool: &'static std::sync::Mutex<Pool<B>>) {
    static CALLS: AtomicU64 = AtomicU64::new(0);
    if !on() || !CALLS.fetch_add(1, Relaxed).is_multiple_of(6) {
        return;
    }
    let s = lock(pool).split();
    let mb = |v: u64| v >> 20;
    tracing::info!(
        "shared pool split: windows {} blocks, {} MB held, {} MB holes; the rest {} blocks, {} MB held, {} MB holes",
        s.blocks[0],
        mb(s.held[0]),
        mb(s.holes[0]),
        s.blocks[1],
        mb(s.held[1]),
        mb(s.holes[1]),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::texpool::Ripe;

    static TEST_ALIVE: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn the_hint_names_the_class_only_while_asked() {
        assert_eq!(class_for(1 << 10), 1);
        let before = HINT.replace(WINDOW);
        assert_eq!(class_for(1 << 10), WINDOW);
        assert_eq!(class_for(32 << 20), WINDOW);
        HINT.set(before);
        assert_eq!(class_for(32 << 20), 3);
    }

    /// Windows cut between buffer copies: apart, the windows' block empties when they go,
    /// while first-fit leaves a buffer copy in every block.
    #[test]
    fn windows_apart_leave_their_block_empty_when_they_go() {
        const MIB: u64 = 1 << 20;
        let run = |classed: bool| {
            let mut pool: Pool<u32> = Pool::new(4, &TEST_ALIVE);
            pool.classed = classed;
            let mut n = 0;
            let mut freed = Vec::new();
            let mut cut = |pool: &mut Pool<u32>, len: u64, window: bool| {
                let before = HINT.replace(if window { WINDOW } else { 0 });
                let got = loop {
                    if let Some((p, _, _)) =
                        pool.cut_at(len, 64 << 10, 0, 0, 0, Ripe::ALL, &mut freed)
                    {
                        break p;
                    }
                    n += 1;
                    pool.add(n, 0);
                };
                HINT.set(before);
                got
            };
            let mut windows = Vec::new();
            let mut kept = Vec::new();
            for _ in 0..16 {
                windows.push(cut(&mut pool, 6 * MIB, true));
                kept.push(cut(&mut pool, 2 * MIB, false));
            }
            for w in windows {
                pool.give(w, 0);
            }
            let _ = pool.reclaim_at(1 << 40, 0, 1 << 40, 64);
            let s = pool.split();
            (s.blocks[0] + s.blocks[1], kept.len())
        };
        let (mixed, _) = run(false);
        let (apart, _) = run(true);
        assert!(
            apart < mixed,
            "blocks still held: apart {apart}, mixed {mixed}"
        );
    }
}
