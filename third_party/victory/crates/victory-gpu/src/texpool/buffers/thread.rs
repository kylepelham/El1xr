//! (entryhitch, #16) `VICTORY_BUFFER_BLOCK_THREAD=1` (restart; off unless `1`; with any of
//! `VICTORY_CARD_BUFFER_BLOCKS`, `VICTORY_SHARED_BUFFER_BLOCKS`, `VICTORY_UPLOAD_BLOCKS`): the
//! buffer pools' blocks made ahead are made by one thread of their own
//! (`victory-buffer-blocks`, on the background cores), never by the thread that took a piece.
//! Off: as before.
//!
//! Before, a take that cut a piece and found fewer than `KEPT` empty blocks made the next block
//! itself, after its cut: `CreateHeap`, `MakeResident`, a wait for the card to map it and the
//! mapping, 23-52 ms each. At world entry those takers are the binding threads making the first
//! frame's shadow copies: in Part AC's 5 s around the first world frame the shared pool made 21
//! blocks in 488 ms and the upload pool 14 in 727 ms, most of it inside the first frame's
//! 2.0-2.9 s of binding. Here a take that would have made one rings the thread and goes on; the
//! thread keeps the pool's blocks ahead filled, and starts filling on the pool's first take, so
//! the blocks for world entry are mostly made while the title loads. A take that finds no room at
//! all makes its block inline as before, or, while the thread makes one, places a committed
//! buffer this once (the pool's rule for a block being made).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, Once, OnceLock};

use super::super::{Pool, Ripe, Which, lock, make_into, now, switch};
use super::{KEPT, Kind, block, kept};

/// The switch, read once.
pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switch("VICTORY_BUFFER_BLOCK_THREAD"))
}

/// Kinds rung and not yet filled, one bit each.
static MAIL: Mutex<u8> = Mutex::new(0);
static BELL: Condvar = Condvar::new();
/// Since the last line, per kind: blocks made, their microseconds, rings.
static STATS: [[AtomicU64; 3]; 3] = [const { [const { AtomicU64::new(0) }; 3] }; 3];

/// Hands `kind`'s blocks ahead to the thread, once, and rings it so it fills them now.
pub(super) fn adopt(kind: Kind) {
    static ADOPTED: [Once; 3] = [const { Once::new() }; 3];
    ADOPTED[kind.at()].call_once(|| {
        lock(kind.pool()).aside = Some([ring_card as fn(), ring_shared, ring_upload][kind.at()]);
        ring(kind);
    });
}

fn ring_card() {
    ring(Kind::Card);
}

fn ring_shared() {
    ring(Kind::Shared);
}

fn ring_upload() {
    ring(Kind::Upload);
}

fn ring(kind: Kind) {
    start();
    STATS[kind.at()][2].fetch_add(1, Ordering::Relaxed);
    *lock(&MAIL) |= 1 << kind.at();
    BELL.notify_one();
}

fn start() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        match std::thread::Builder::new()
            .name("victory-buffer-blocks".into())
            .spawn(run)
        {
            Ok(_) => tracing::info!(
                kept = KEPT,
                "buffer blocks made ahead on a thread of their own (VICTORY_BUFFER_BLOCK_THREAD=1)"
            ),
            Err(e) => tracing::warn!(error = %e, "the buffer block thread could not be started"),
        }
    });
}

fn run() {
    crate::topology::pin_background("victory-buffer-blocks");
    loop {
        let rung = {
            let mut mail = lock(&MAIL);
            if *mail == 0 {
                mail = BELL
                    .wait_timeout(mail, std::time::Duration::from_millis(250))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
            std::mem::take(&mut *mail)
        };
        if let Some(host) = crate::host::host() {
            for kind in [Kind::Card, Kind::Shared, Kind::Upload] {
                if rung & (1 << kind.at()) != 0 {
                    let began = std::time::Instant::now();
                    let made = fill(kind.pool(), kind.which(), Ripe::ahead(kept(kind)).ahead, || {
                        block(&host.device, kind)
                    });
                    STATS[kind.at()][0].fetch_add(made, Ordering::Relaxed);
                    STATS[kind.at()][1]
                        .fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
                }
            }
        }
        line();
    }
}

/// Makes blocks for `pool` with `make`, one at a time outside its lock (`make_into`), until
/// `want` are empty, another thread is making one, or the host refuses one: how many were made.
fn fill<B: Clone>(
    pool: &'static Mutex<Pool<B>>,
    which: Which,
    want: usize,
    make: impl Fn() -> Option<B>,
) -> u64 {
    let ripe = Ripe {
        ahead: want,
        ..Ripe::ALL
    };
    let mut n = 0;
    loop {
        {
            let mut p = lock(pool);
            if p.making || !p.wants_ahead(ripe) || p.held_back(now()) {
                return n;
            }
            p.making = true;
        }
        if !make_into(pool, which, crate::host::submissions_started(), &make) {
            return n;
        }
        n += 1;
    }
}

/// Every 5 s (from the thread), a line of [`STATS`].
fn line() {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let at = now();
    if at < NEXT.load(Ordering::Relaxed) {
        return;
    }
    NEXT.store(at + 5000, Ordering::Relaxed);
    let s = STATS
        .each_ref()
        .map(|k| k.each_ref().map(|v| v.swap(0, Ordering::Relaxed)));
    if s.iter().flatten().all(|&v| v == 0) {
        return;
    }
    let part = |k: Kind| {
        let [made, us, rung] = s[k.at()];
        format!(
            "{} {made} made in {:.1} ms ({rung} rings)",
            k.name(),
            us as f64 / 1e3
        )
    };
    tracing::info!(
        "buffer block thread (VICTORY_BUFFER_BLOCK_THREAD=1) over 5 s: {}, {}, {}",
        part(Kind::Card),
        part(Kind::Shared),
        part(Kind::Upload),
    );
}

#[cfg(test)]
mod tests {
    use super::super::super::take_from;
    use super::*;

    static RUNG: AtomicU64 = AtomicU64::new(0);

    fn count_ring() {
        RUNG.fetch_add(1, Ordering::Relaxed);
    }

    /// With the pool handed to a thread, a take that leaves too few blocks ahead rings it
    /// instead of making one, leaves `making` to it, and the thread fills to `want`.
    #[test]
    fn a_take_rings_the_thread_instead_of_making_ahead() {
        static ALIVE: AtomicU64 = AtomicU64::new(0);
        static POOL: Mutex<Pool<u64>> = Mutex::new(Pool::new(8, &ALIVE));
        let made = AtomicU64::new(0);
        let make = || {
            assert!(POOL.try_lock().is_ok(), "made outside the lock");
            Some(made.fetch_add(1, Ordering::Relaxed) + 1)
        };
        assert_eq!(fill(&POOL, Which::Upload, 1, make), 1);
        lock(&POOL).aside = Some(count_ring);
        let ripe = Ripe {
            ahead: 2,
            ..Ripe::ALL
        };
        let inline = AtomicU64::new(0);
        let taken = take_from(&POOL, Which::Upload, 65536, 65536, ripe, || {
            inline.fetch_add(1, Ordering::Relaxed);
            Some(99)
        });
        assert_eq!(
            taken.map(|(piece, block, _)| (piece.start, block)),
            Some((0, 1))
        );
        assert_eq!(
            inline.load(Ordering::Relaxed),
            0,
            "no block made by the take"
        );
        assert_eq!(RUNG.load(Ordering::Relaxed), 1);
        assert!(!lock(&POOL).making, "the thread sets it when it makes one");
        assert_eq!(fill(&POOL, Which::Upload, 2, make), 2);
        assert_eq!(fill(&POOL, Which::Upload, 2, make), 0, "enough empty");
        assert_eq!(lock(&POOL).blocks(), 3);
    }

    /// The thread does not make a block while a taker with no room makes one, and a refusal
    /// stops it.
    #[test]
    fn the_thread_leaves_a_block_being_made_and_stops_on_a_refusal() {
        static ALIVE: AtomicU64 = AtomicU64::new(0);
        static POOL: Mutex<Pool<u64>> = Mutex::new(Pool::new(8, &ALIVE));
        let asked = AtomicU64::new(0);
        let refuse = || {
            asked.fetch_add(1, Ordering::Relaxed);
            None
        };
        lock(&POOL).making = true;
        assert_eq!(fill(&POOL, Which::Upload, 4, refuse), 0);
        assert_eq!(asked.load(Ordering::Relaxed), 0);
        lock(&POOL).making = false;
        assert_eq!(fill(&POOL, Which::Upload, 4, refuse), 0);
        assert_eq!(fill(&POOL, Which::Upload, 4, refuse), 0, "held back");
        assert_eq!(asked.load(Ordering::Relaxed), 1);
        assert!(!lock(&POOL).making);
    }

    #[test]
    fn off_by_default() {
        assert!(!on());
    }
}
