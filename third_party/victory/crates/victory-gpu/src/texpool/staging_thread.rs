//! (loadfast, #501) `VICTORY_STAGING_BLOCK_THREAD=1` (restart; off unless `1`; with
//! `VICTORY_STAGING_BLOCKS`): the staging pool keeps [`AHEAD`] empty blocks made ahead by a
//! thread of its own (`victory-staging-blocks`, on the background cores). Off: as before, where
//! staging blocks are made only when a take finds no room, by the taking thread.
//!
//! Measured on train (gpud_1, quiet boot): in the 5 s with the loading screen's longest frames
//! (10-12 s, three frames of 390-780 ms, the presenting thread in "submit" for 360-780 ms each),
//! the staging pool made 12 blocks in 799 ms and the texture prepare threads spent 781 of their
//! 936 ms per frame "making staging buffers". Here the takers find a block made ahead; a take
//! that finds no room still makes one inline as before.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, Once, OnceLock};

use super::{Pool, Ripe, STAGING, Upload, Which, lock, make_into, now, switch};

/// Empty staging blocks kept made ahead (under the pool's 8 kept spares).
const AHEAD: usize = 3;

pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switch("VICTORY_STAGING_BLOCK_THREAD"))
}

static MAIL: Mutex<bool> = Mutex::new(false);
static BELL: Condvar = Condvar::new();
/// Since the last line: blocks made, their microseconds, rings.
static STATS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// After a staging take: rings the thread when the pool has fewer than [`AHEAD`] empty blocks.
pub(super) fn after_take() {
    if !lock(&STAGING).wants_ahead(ripe()) {
        return;
    }
    start();
    STATS[2].fetch_add(1, Ordering::Relaxed);
    *lock(&MAIL) = true;
    BELL.notify_one();
}

fn ripe() -> Ripe {
    Ripe {
        ahead: AHEAD,
        ..Ripe::ALL
    }
}

fn start() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        match std::thread::Builder::new()
            .name("victory-staging-blocks".into())
            .spawn(run)
        {
            Ok(_) => tracing::info!(
                ahead = AHEAD,
                "staging blocks made ahead on a thread of their own (VICTORY_STAGING_BLOCK_THREAD=1)"
            ),
            Err(e) => tracing::warn!(error = %e, "the staging block thread could not be started"),
        }
    });
}

fn run() {
    crate::topology::pin_background("victory-staging-blocks");
    loop {
        {
            let mut mail = lock(&MAIL);
            if !*mail {
                mail = BELL
                    .wait_timeout(mail, std::time::Duration::from_millis(250))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
            *mail = false;
        }
        if let Some(host) = crate::host::host() {
            let began = std::time::Instant::now();
            let made = fill(&STAGING, AHEAD, || {
                let (buffer, data) = host.upload_buffer(super::BLOCK)?;
                crate::host::name(&buffer, || "staging of textures (a block)".into());
                super::STATS[5].fetch_add(1, Ordering::Relaxed);
                Some(Upload(buffer, data))
            });
            STATS[0].fetch_add(made, Ordering::Relaxed);
            STATS[1].fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
        }
        line();
    }
}

/// Makes blocks for `pool` with `make`, one at a time outside its lock (`make_into`), until
/// `want` are empty, another thread is making one, or the host refuses one: how many were made.
fn fill<B: Clone>(pool: &'static Mutex<Pool<B>>, want: usize, make: impl Fn() -> Option<B>) -> u64 {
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
        if !make_into(pool, Which::Staging, crate::host::submissions_started(), &make) {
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
    let [made, us, rung] = STATS.each_ref().map(|v| v.swap(0, Ordering::Relaxed));
    if made == 0 && rung == 0 {
        return;
    }
    tracing::info!(
        made,
        ms = us as f64 / 1e3,
        rung,
        "staging block thread over 5 s (VICTORY_STAGING_BLOCK_THREAD=1)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The thread's fill makes blocks outside the pool's lock until `want` are empty, and
    /// makes none while another thread is making one.
    #[test]
    fn fill_keeps_want_blocks_ahead() {
        static ALIVE: AtomicU64 = AtomicU64::new(0);
        static POOL: Mutex<Pool<u64>> = Mutex::new(Pool::new(8, &ALIVE));
        let made = AtomicU64::new(0);
        let make = || {
            assert!(POOL.try_lock().is_ok(), "made outside the lock");
            Some(made.fetch_add(1, Ordering::Relaxed) + 1)
        };
        assert_eq!(fill(&POOL, 3, make), 3);
        assert_eq!(fill(&POOL, 3, make), 0, "three empty already");
        lock(&POOL).making = true;
        assert_eq!(fill(&POOL, 5, make), 0, "another thread makes one");
        lock(&POOL).making = false;
        assert_eq!(fill(&POOL, 5, make), 2);
        assert_eq!(made.load(Ordering::Relaxed), 5);
    }
}
