//! (worldstream, #26) Hand `UpdateTileMappings` calls to the sending thread
//! (`victory-send`, `crate::host::send_thread`) in FIFO order instead of
//! waiting for it before every mapping (`VICTORY_TILES_BATCH_SEND=1`; off by
//! default).
//!
//! Why (batch 5 Part X, `05_ta` vs `06_t0`):
//! With `VICTORY_TILES_AHEAD=1`, the 4 prepare threads and 8 bake threads each
//! called `send_thread::wait_idle()` and then `host.queue.UpdateTileMappings()`
//! directly on the host queue. Two costs stacked into a convoy:
//! 1. Concurrent `UpdateTileMappings` from worker threads collided with
//!    `victory-send`'s `ExecuteCommandLists` on `host.queue` (43-128 ms/frame
//!    in `send_thread` vs 0.4-1.2 ms OFF, and 8,546 ms of worker mapping time).
//! 2. Whenever `victory-send` was busy, every worker thread calling
//!    `send_thread::wait_idle()` blocked until `state.handed == state.done`:
//!    4,579 waits costing 4,823.32 ms (3,766 ms in one window right before
//!    the first bake pass), and waking all workers at once into another
//!    `UpdateTileMappings` collision.
//!
//! With `VICTORY_TILES_BATCH_SEND=1`:
//! - `Tiled::map_locked` builds the mapping op(s) after allocating tiles and
//!   pushes them onto `victory-send`'s FIFO queue without waiting for
//!   `victory-send` to drain (`wait_idle` = 0 calls / 0 ms).
//! - Consecutive tile ops pushed while `victory-send` is busy coalesce into
//!   one batch entry (capped at 32 ops, and never into a batch a waiter is
//!   already waiting on), avoiding extra wakeups and waiter starvation.
//! - `victory-send` executes every `UpdateTileMappings` and every
//!   `ExecuteCommandLists` on the same single thread in strict FIFO order on
//!   `host.queue`:
//!   - Every earlier submission runs before any mapping queued after it (no
//!     earlier list sees newly mapped reused tiles).
//!   - Every mapping queued before a submission (both from `Tiled::ahead`
//!     before a texture is filed ready, and from `Tiled::uploaded`/`card_wrote`
//!     during `Host::submit`) runs before that submission's `ExecuteCommandLists`
//!     (whether sent ahead through `victory-send`, or run inline after
//!     `send_thread::wait_idle()`).
//!   - `UpdateTileMappings` never runs concurrently with another
//!     `UpdateTileMappings` or with `ExecuteCommandLists` on `host.queue`.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;

/// `VICTORY_TILES_BATCH_SEND=1`.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse(std::env::var("VICTORY_TILES_BATCH_SEND").ok().as_deref());
        if on {
            tracing::info!(
                "UpdateTileMappings calls are queued onto victory-send in FIFO order without send-thread waits (VICTORY_TILES_BATCH_SEND=1)"
            );
        }
        on
    })
}

fn parse(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// One queued `UpdateTileMappings` call for one reserved texture and one heap.
pub(crate) struct Op {
    pub(crate) queue: ID3D12CommandQueue,
    pub(crate) texture: ID3D12Resource,
    pub(crate) heap: ID3D12Heap,
    pub(crate) coords: Vec<D3D12_TILED_RESOURCE_COORDINATE>,
    pub(crate) sizes: Vec<D3D12_TILE_REGION_SIZE>,
    pub(crate) flags: Vec<D3D12_TILE_RANGE_FLAGS>,
    pub(crate) starts: Vec<u32>,
    pub(crate) counts: Vec<u32>,
    pub(crate) ahead: bool,
}

// SAFETY: `ID3D12CommandQueue`, `ID3D12Resource`, and `ID3D12Heap` are
// free-threaded D3D12 COM objects kept alive by these owned references until
// `UpdateTileMappings` returns; the Vecs are plain value data.
unsafe impl Send for Op {}

impl Op {
    /// Runs this `UpdateTileMappings` call on the sending thread, holding the
    /// serial lock when `VICTORY_TILES_SERIAL=1` so it stays ordered against
    /// `CreateHeap`/`MakeResident` on the texture block and spare heap threads.
    pub(crate) fn run(&self) {
        crate::submit_gap::op(crate::submit_gap::Op::Tiles);
        let began = super::serial::call(super::serial::on(), || {
            let began = Instant::now();
            // SAFETY: live reserved texture, live heap, and owned slices of
            // matching lengths living through the call.
            unsafe {
                self.queue.UpdateTileMappings(
                    &self.texture,
                    self.coords.len() as u32,
                    Some(self.coords.as_ptr()),
                    Some(self.sizes.as_ptr()),
                    &self.heap,
                    self.starts.len() as u32,
                    Some(self.flags.as_ptr()),
                    Some(self.starts.as_ptr()),
                    Some(self.counts.as_ptr()),
                    D3D12_TILE_MAPPING_FLAG_NONE,
                );
            }
            began
        });
        let us = began.elapsed().as_micros() as u64;
        super::STATS[6].fetch_add(1, Relaxed);
        super::STATS[7].fetch_add(us, Relaxed);
        super::ahead::mapped_on(self.ahead, began);
        STATS[SENT].fetch_add(1, Relaxed);
        STATS[if self.ahead { AHEAD } else { SUBMIT }].fetch_add(1, Relaxed);
        STATS[EXEC_US].fetch_add(us, Relaxed);
    }
}

/// Runs a batch of queued mapping ops in order on `victory-send`.
pub(crate) fn run_batch(ops: &[Op]) {
    if ops.is_empty() {
        return;
    }
    STATS[BATCHES].fetch_add(1, Relaxed);
    for op in ops {
        op.run();
    }
}

const SENT: usize = 0;
const AHEAD: usize = 1;
const SUBMIT: usize = 2;
const BATCHES: usize = 3;
const COALESCED: usize = 4;
const EXEC_US: usize = 5;
const ENQUEUE_US: usize = 6;
const N: usize = 7;

static STATS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];

pub(crate) fn enqueued(began: Instant) {
    STATS[ENQUEUE_US].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
}

pub(crate) fn coalesced(count: usize) {
    STATS[COALESCED].fetch_add(count as u64, Relaxed);
}

pub(super) fn line() {
    let s: [u64; N] = std::array::from_fn(|i| STATS[i].swap(0, Relaxed));
    if s[SENT] == 0 && s[BATCHES] == 0 {
        return;
    }
    let avg = s[EXEC_US] as f64 / s[SENT].max(1) as f64;
    tracing::info!(
        "tiles batch send (VICTORY_TILES_BATCH_SEND=1) since the line before: {} mappings ({} ahead, {} submit) run in {} batches on victory-send in {:.1} ms ({:.0} us/call), {} coalesced into waiting batches; caller enqueue {:.2} ms",
        s[SENT],
        s[AHEAD],
        s[SUBMIT],
        s[BATCHES],
        s[EXEC_US] as f64 / 1000.0,
        avg,
        s[COALESCED],
        s[ENQUEUE_US] as f64 / 1000.0,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_takes_only_one() {
        assert!(parse(Some("1")));
        assert!(parse(Some(" 1 ")));
        assert!(!parse(Some("0")));
        assert!(!parse(Some("")));
        assert!(!parse(None));
    }
}
