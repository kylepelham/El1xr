//! (Neptune) Pooled upload memory for transient windows (`VICTORY_CARD_WINDOW_UPLOAD=1`,
//! `crate::shadow::window_upload`): a window with a card side keeps no CPU side; the pages
//! that changed are copied into a [`Chunk`] here and sent from it to the card side.
//!
//! A chunk keeps its slab busy until it is dropped. A chunk is dropped when the copy sends it
//! and its plan is let go (`Host::card_done`, after the submission that copied it has run on
//! the card), or earlier if it was never sent (the copy was let go, or another refresh of the
//! same pages came after). A slab with no chunk left is reused from its start.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

const SLAB: u64 = 16 << 20;
const ALIGN: u64 = 256;

fn most() -> u64 {
    static MOST: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MOST.get_or_init(|| {
        std::env::var("VICTORY_CARD_WINDOW_UPLOAD_MB").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(512) << 20
    })
}

struct Slab {
    buffer: ID3D12Resource,
    base: *mut u8,
    size: u64,
    /// Chunks of the slab not dropped yet. Raised only under the pool's lock.
    live: AtomicU64,
    /// Made beyond the cap for one chunk: not kept by the pool.
    overflow: bool,
}

// SAFETY: a D3D12 resource and its persistent mapping; each chunk's bytes are written by one
// thread (its allocator) before the chunk is shared.
unsafe impl Send for Slab {}
// SAFETY: as above.
unsafe impl Sync for Slab {}

impl Drop for Slab {
    fn drop(&mut self) {
        if self.overflow {
            OVERFLOW_LIVE.fetch_sub(self.size, Ordering::Relaxed);
        }
    }
}

/// A piece of a slab, at `offset`.
pub(crate) struct Chunk {
    slab: Arc<Slab>,
    pub(crate) offset: u64,
}

impl Chunk {
    pub(crate) fn ptr(&self) -> *mut u8 {
        // SAFETY: inside the slab's mapping (`alloc`).
        unsafe { self.slab.base.add(self.offset as usize) }
    }

    pub(crate) fn buffer(&self) -> &ID3D12Resource {
        &self.slab.buffer
    }
}

impl Drop for Chunk {
    fn drop(&mut self) {
        self.slab.live.fetch_sub(1, Ordering::Release);
    }
}

struct Pool {
    slabs: Vec<Arc<Slab>>,
    /// The slab being filled and where.
    cur: usize,
    at: u64,
}

static POOL: Mutex<Pool> = Mutex::new(Pool { slabs: Vec::new(), cur: 0, at: 0 });
/// Bytes of slabs in the pool (peak), of overflow slabs alive (now), allocations that needed one.
static POOLED: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);
static OVERFLOW_LIVE: AtomicU64 = AtomicU64::new(0);
static OVERFLOWS: AtomicU64 = AtomicU64::new(0);
/// Bytes sent from chunks since the last [`stats`].
pub(crate) static SENT: AtomicU64 = AtomicU64::new(0);

fn make(size: u64, overflow: bool) -> Option<Arc<Slab>> {
    let (buffer, base) = crate::host::host()?.upload_buffer(size)?;
    Some(Arc::new(Slab { buffer, base, size, live: AtomicU64::new(0), overflow }))
}

/// `n` bytes of upload memory. Past the cap a slab of its own is made (counted and logged:
/// nothing blocks, and nothing is overwritten while the card may read it); `None` only if
/// the device gives no memory.
pub(crate) fn alloc(n: u64) -> Option<Chunk> {
    let n = n.next_multiple_of(ALIGN);
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    let pool = &mut *pool;
    if n <= SLAB {
        // The slab in hand (a slab with no chunk left starts again), then any idle one, then a new one.
        if pool.slabs.get(pool.cur).is_some_and(|s| s.live.load(Ordering::Acquire) == 0) {
            pool.at = 0;
        }
        let fits = |pool: &Pool| pool.slabs.get(pool.cur).is_some_and(|s| pool.at + n <= s.size);
        if !fits(pool) {
            if let Some(i) = pool.slabs.iter().position(|s| s.live.load(Ordering::Acquire) == 0) {
                (pool.cur, pool.at) = (i, 0);
            } else if POOLED.load(Ordering::Relaxed) + SLAB <= most() {
                if let Some(slab) = make(SLAB, false) {
                    let total = POOLED.fetch_add(SLAB, Ordering::Relaxed) + SLAB;
                    PEAK.fetch_max(total, Ordering::Relaxed);
                    pool.slabs.push(slab);
                    (pool.cur, pool.at) = (pool.slabs.len() - 1, 0);
                }
            }
        }
        if fits(pool) {
            let slab = pool.slabs[pool.cur].clone();
            slab.live.fetch_add(1, Ordering::Relaxed);
            let offset = pool.at;
            pool.at += n;
            return Some(Chunk { slab, offset });
        }
    }
    // (lowmem #463, `VICTORY_WINDOW_OVERFLOW_FLOOR_MB`) Short of commit: wait for the pool.
    if crate::windowup_floor::holds_overflow() {
        return None;
    }
    let said = OVERFLOWS.fetch_add(1, Ordering::Relaxed) + 1;
    if said <= 16 || said.is_power_of_two() {
        tracing::warn!(
            said,
            bytes = n,
            pooled_mb = POOLED.load(Ordering::Relaxed) >> 20,
            "window upload pool is full: a slab of its own (VICTORY_CARD_WINDOW_UPLOAD)"
        );
    }
    let slab = make(n, true)?;
    OVERFLOW_LIVE.fetch_add(n, Ordering::Relaxed);
    slab.live.fetch_add(1, Ordering::Relaxed);
    Some(Chunk { slab, offset: 0 })
}

impl Pool {
    /// Drops idle slabs (`live == 0`) beyond `keep_slabs` and returns them so the caller drops
    /// their D3D12 resources outside `POOL`. Active slabs (`live > 0`) are never touched.
    fn take_idle_slabs(&mut self, keep_slabs: usize) -> Vec<Arc<Slab>> {
        let mut kept_idle = 0usize;
        let mut dropped = Vec::new();
        let mut next = Vec::with_capacity(self.slabs.len());
        let mut new_cur = 0usize;
        let mut cur_kept = false;
        for (i, slab) in self.slabs.drain(..).enumerate() {
            let idle = slab.live.load(Ordering::Acquire) == 0;
            if idle && kept_idle >= keep_slabs {
                dropped.push(slab);
            } else {
                if idle {
                    kept_idle += 1;
                }
                if i == self.cur {
                    new_cur = next.len();
                    cur_kept = true;
                }
                next.push(slab);
            }
        }
        self.slabs = next;
        if cur_kept {
            self.cur = new_cur;
        } else {
            self.cur = 0;
            self.at = 0;
        }
        dropped
    }
}

/// Drops idle pooled slabs beyond `keep_slabs`, returning `(slabs_dropped, bytes_dropped)`.
pub(crate) fn trim_idle(keep_slabs: usize) -> (u64, u64) {
    let dropped = POOL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take_idle_slabs(keep_slabs);
    if dropped.is_empty() {
        return (0, 0);
    }
    let count = dropped.len() as u64;
    let bytes: u64 = dropped.iter().map(|s| s.size).sum();
    POOLED.fetch_sub(bytes, Ordering::Relaxed);
    drop(dropped);
    (count, bytes)
}

/// For the ram line: pool bytes now, peak, overflow slabs alive (bytes), overflow allocations so far.
pub(crate) fn stats() -> [u64; 4] {
    [
        POOLED.load(Ordering::Relaxed),
        PEAK.load(Ordering::Relaxed),
        OVERFLOW_LIVE.load(Ordering::Relaxed),
        OVERFLOWS.load(Ordering::Relaxed),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_idle_slabs_keeps_active_and_requested_idle_slabs() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let make_small = |live: u64| {
            let (buffer, base) = host.upload_buffer(64 << 10).expect("small upload buffer");
            Arc::new(Slab {
                buffer,
                base,
                size: 64 << 10,
                live: AtomicU64::new(live),
                overflow: false,
            })
        };
        // 5 slabs: idle, active, idle, idle, active
        let mut pool = Pool {
            slabs: vec![
                make_small(0),
                make_small(2),
                make_small(0),
                make_small(0),
                make_small(1),
            ],
            cur: 4,
            at: 4096,
        };
        let dropped = pool.take_idle_slabs(1);
        assert_eq!(dropped.len(), 2, "two excess idle slabs dropped");
        assert_eq!(pool.slabs.len(), 3, "1 idle + 2 active slabs remain");
        assert_eq!(pool.slabs.iter().filter(|s| s.live.load(Ordering::Relaxed) > 0).count(), 2);
        assert_eq!(pool.cur, 2, "cur remapped to the same active slab");
        assert_eq!(pool.at, 4096, "offset preserved on kept cur slab");
        // If cur itself was an excess idle slab, cur/at reset cleanly.
        pool.slabs[2].live.store(0, Ordering::Relaxed);
        let dropped2 = pool.take_idle_slabs(0);
        assert_eq!(dropped2.len(), 2);
        assert_eq!(pool.slabs.len(), 1);
        assert_eq!(pool.cur, 0);
        assert_eq!(pool.at, 0);
    }
}
