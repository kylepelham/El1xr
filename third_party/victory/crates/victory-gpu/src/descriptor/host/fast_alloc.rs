//! (entryhitch, #16) `VICTORY_TABLE_FAST_ALLOC=1` (Live, off by default):
//! cuts the remaining non-CBV per-table and per-slot overhead in `State::tables`:
//! 1. **Pre-made null descriptors**: a single process-wide read-only CPU-only
//!    descriptor heap holds pre-made null views of every kind (including 8
//!    adjacent null 2D SRVs so runs of empty table slots copy together via
//!    `CopyDescriptorsSimple(run_len)` at ~0.8 ns/slot instead of ~40 ns per
//!    `CreateShaderResourceView(None)`).
//! 2. **Lock-free per-list chunked dynamic table allocator** (`DynamicChunk`):
//!    grabs a 256-slot chunk from `HostHeap` under one lock with zero
//!    `Instant::now()` calls on the fast path, then bumps locally with zero
//!    mutexes, zero `Instant::now()`, and zero per-table `State::dynamic` pushes.
//!    Unused tail slots are returned on chunk switch or list close; low-free or
//!    fragmented heaps fall back to `HostHeap::dynamic(n)` so wait-timeout,
//!    wrap, `too_long` and `timed_out_frame` behave identically.
//! 3. **Leaner table-content hashing & per-group lookup reuse** in `State::tables`.

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_TYPELESS;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_UINT;

use super::{
    HostHeap, View, host, made_null_buffer_view as null_buffer_view, made_null_like as null_like, null_uav_desc,
    made_null_view as null_view,
};

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_TABLE_FAST_ALLOC");

/// Whether fast null copies, chunked per-list dynamic allocation and fast table
/// hashing are enabled (`VICTORY_TABLE_FAST_ALLOC`).
#[inline]
pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Slots grabbed per chunk from `HostHeap` for lock-free per-list bump
/// allocation.
pub(crate) const CHUNK_SLOTS: u32 = 256;

/// Consecutive identical null 2D texture SRVs in [`NullDescriptors`] so runs of
/// empty slots in a fresh table copy in one `CopyDescriptorsSimple(run_len)`.
const NULL_TEX2D_RUN: u32 = 8;

const SLOT_TEX2D_BASE: u32 = 0;
const SLOT_BUFFER_SRV: u32 = NULL_TEX2D_RUN;
const SLOT_BUFFER_UAV: u32 = SLOT_BUFFER_SRV + 1;
const SLOT_RAW_BUFFER_UAV: u32 = SLOT_BUFFER_UAV + 1;
const SLOT_CBV: u32 = SLOT_RAW_BUFFER_UAV + 1;
/// Texture SRV dimensions `2..=10` (9 slots).
const SLOT_TEX_SRV_DIM_BASE: u32 = SLOT_CBV + 1;
/// Texture UAV dimensions: 1D, 1DArray, 2D, 2DArray, 3D (5 slots).
const SLOT_TEX_UAV_DIM_BASE: u32 = SLOT_TEX_SRV_DIM_BASE + 9;
const TOTAL_NULL_SLOTS: u32 = SLOT_TEX_UAV_DIM_BASE + 5;

/// Flush thread-local counters to [`COUNTS`] every N operations to avoid
/// per-slot/per-table atomic RMWs.
const STAT_FLUSH: u64 = 64;

/// `[local_bumps, chunk_grabs, chunk_slots_taken, fast_nulls, fast_null_calls]`.
static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

thread_local! {
    static LOCAL_BUMPS: Cell<u64> = const { Cell::new(0) };
    static LOCAL_NULLS: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

#[inline]
fn note_local_bump() {
    LOCAL_BUMPS.with(|c| {
        let next = c.get() + 1;
        if next >= STAT_FLUSH {
            COUNTS[0].fetch_add(next, Relaxed);
            c.set(0);
        } else {
            c.set(next);
        }
    });
}

#[inline]
fn note_fast_null(slots: u64, calls: u64) {
    LOCAL_NULLS.with(|c| {
        let (s, n) = c.get();
        let s = s + slots;
        let n = n + calls;
        if s >= STAT_FLUSH {
            COUNTS[3].fetch_add(s, Relaxed);
            COUNTS[4].fetch_add(n, Relaxed);
            c.set((0, 0));
        } else {
            c.set((s, n));
        }
    });
}

/// Process-wide read-only CPU-only descriptor heap holding pre-made null views.
pub(crate) struct NullDescriptors {
    _heap: ID3D12DescriptorHeap,
    start: usize,
    step: usize,
}

// SAFETY: D3D12 descriptor heaps are free-threaded, and this CPU-only heap is
// strictly read-only after one-time initialization inside `OnceLock`.
unsafe impl Send for NullDescriptors {}
// SAFETY: as above.
unsafe impl Sync for NullDescriptors {}

impl NullDescriptors {
    fn new() -> Option<Self> {
        let host = host()?;
        // SAFETY: plain CPU-only descriptor heap creation and one-time view fills.
        unsafe {
            let heap: ID3D12DescriptorHeap = host
                .device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: TOTAL_NULL_SLOTS,
                    ..Default::default()
                })
                .ok()?;
            let step = host
                .device
                .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
                as usize;
            let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
            let at = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: start + i as usize * step,
            };
            for i in 0..NULL_TEX2D_RUN {
                null_view(at(SLOT_TEX2D_BASE + i));
            }
            null_buffer_view(at(SLOT_BUFFER_SRV));
            let buf_uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_UINT,
                ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                ..Default::default()
            };
            host.device.CreateUnorderedAccessView(
                None::<&ID3D12Resource>,
                None::<&ID3D12Resource>,
                Some(&buf_uav),
                at(SLOT_BUFFER_UAV),
            );
            let raw_buf_uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_UAV {
                        NumElements: 1,
                        Flags: D3D12_BUFFER_UAV_FLAG_RAW,
                        ..Default::default()
                    },
                },
            };
            host.device.CreateUnorderedAccessView(
                None::<&ID3D12Resource>,
                None::<&ID3D12Resource>,
                Some(&raw_buf_uav),
                at(SLOT_RAW_BUFFER_UAV),
            );
            let cbv = D3D12_CONSTANT_BUFFER_VIEW_DESC::default();
            host.device
                .CreateConstantBufferView(Some(&cbv), at(SLOT_CBV));
            for dim in 2..=10u32 {
                let mut w = [0u32; 10];
                w[1] = dim;
                null_like(&w, at(SLOT_TEX_SRV_DIM_BASE + (dim - 2)));
            }
            let uav_dims = [
                Some(D3D12_UAV_DIMENSION_TEXTURE1D.0 as u32),
                Some(D3D12_UAV_DIMENSION_TEXTURE1DARRAY.0 as u32),
                Some(D3D12_UAV_DIMENSION_TEXTURE2D.0 as u32),
                Some(D3D12_UAV_DIMENSION_TEXTURE2DARRAY.0 as u32),
                Some(D3D12_UAV_DIMENSION_TEXTURE3D.0 as u32),
            ];
            for (i, dim) in uav_dims.into_iter().enumerate() {
                let desc = null_uav_desc(dim);
                host.device.CreateUnorderedAccessView(
                    None::<&ID3D12Resource>,
                    None::<&ID3D12Resource>,
                    Some(&desc),
                    at(SLOT_TEX_UAV_DIM_BASE + i as u32),
                );
            }
            Some(NullDescriptors {
                _heap: heap,
                start,
                step,
            })
        }
    }

    #[inline]
    pub(crate) fn slot(&self, index: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        debug_assert!(index < TOTAL_NULL_SLOTS);
        D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: self.start + index as usize * self.step,
        }
    }
}

pub(crate) fn nulls() -> Option<&'static NullDescriptors> {
    static NULLS: OnceLock<Option<NullDescriptors>> = OnceLock::new();
    NULLS.get_or_init(NullDescriptors::new).as_ref()
}

/// (tablereuse, `VICTORY_NULL_COPY`) The pre-made null shader view slot of: the plain 2D null
/// (None), a raw buffer null (`Some(1)`), or a texture null of title dimension `d` in 2..=10.
pub(super) fn null_srv_slot(dimension: Option<u32>) -> Option<u32> {
    match dimension {
        None => Some(SLOT_TEX2D_BASE),
        Some(1) => Some(SLOT_BUFFER_SRV),
        Some(d @ 2..=10) => Some(SLOT_TEX_SRV_DIM_BASE + (d - 2)),
        Some(_) => None,
    }
}

/// Copies a single pre-made null descriptor `slot_idx` into `dst`.
#[inline]
pub(super) fn copy_null_slot(dst: D3D12_CPU_DESCRIPTOR_HANDLE, slot_idx: u32) -> bool {
    let (Some(h), Some(n)) = (host(), nulls()) else {
        return false;
    };
    // SAFETY: `dst` is a valid slot of a live heap, `n.slot(slot_idx)` is a live CPU null slot.
    unsafe {
        h.device.CopyDescriptorsSimple(
            1,
            dst,
            n.slot(slot_idx),
            D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
        );
    }
    note_fast_null(1, 1);
    true
}

/// Copies `len` consecutive null 2D texture SRVs starting at `dst_base + first * dst_step`
/// in chunks of up to [`NULL_TEX2D_RUN`].
#[inline]
pub(super) fn copy_null_tex2d_run(dst_base: usize, dst_step: usize, first: u32, len: u32) -> bool {
    if len == 0 {
        return true;
    }
    let (Some(h), Some(n)) = (host(), nulls()) else {
        return false;
    };
    let src0 = n.slot(SLOT_TEX2D_BASE);
    let mut done = 0u32;
    let mut calls = 0u64;
    while done < len {
        let take = (len - done).min(NULL_TEX2D_RUN);
        let dst = D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: dst_base + (first + done) as usize * dst_step,
        };
        // SAFETY: `dst..dst+take` lies in the caller's live heap; `src0..src0+take` lies in `NULLS`.
        unsafe {
            h.device
                .CopyDescriptorsSimple(take, dst, src0, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
        }
        done += take;
        calls += 1;
    }
    note_fast_null(u64::from(len), calls);
    true
}

#[inline]
pub(super) fn copy_null_tex2d(dst: D3D12_CPU_DESCRIPTOR_HANDLE) -> bool {
    copy_null_slot(dst, SLOT_TEX2D_BASE)
}

#[inline]
pub(super) fn copy_null_buffer_srv(dst: D3D12_CPU_DESCRIPTOR_HANDLE) -> bool {
    copy_null_slot(dst, SLOT_BUFFER_SRV)
}

#[inline]
pub(super) fn copy_null_raw_buffer_uav(dst: D3D12_CPU_DESCRIPTOR_HANDLE) -> bool {
    copy_null_slot(dst, SLOT_RAW_BUFFER_UAV)
}

/// Resolves the pre-made null slot matching [`super::null_for`] when
/// `VICTORY_NULL_MAGENTA` does not intercept `view`. Returns `None` if magenta
/// handling must run instead.
pub(super) fn null_slot_for(view: &View) -> Option<u32> {
    let magenta_on = super::NULL_MAGENTA.get_bool();
    let is_buffer = |r: &usize| crate::resource::buffer_bytes(*r as crate::object::This).is_some();
    let (buffer, dimension) = match view {
        View::Unordered(r, _, desc) => (
            is_buffer(r) || desc.is_some_and(|d| d[1] == 1),
            desc.map(|d| d[1]),
        ),
        View::Placed(true, resource, desc) => (resource[0] == 1, Some(desc[1])),
        View::Shader(r, desc) if is_buffer(r) || desc.is_some_and(|d| d[1] == 1) => {
            return Some(SLOT_BUFFER_SRV);
        }
        View::Placed(false, resource, _) if resource[0] == 1 => return Some(SLOT_BUFFER_SRV),
        View::Shader(r, Some(desc)) => {
            if (magenta_on || super::null_neutral::takes_desc(desc)) && *r != 0 {
                return None;
            }
            return Some(tex_srv_slot_for_dim(desc[1]));
        }
        View::Placed(false, _, desc) => {
            if magenta_on || super::null_neutral::takes_desc(desc) {
                return None;
            }
            return Some(tex_srv_slot_for_dim(desc[1]));
        }
        View::Constant(..) => {
            return Some(if crate::port_cbv::on() {
                SLOT_BUFFER_SRV
            } else {
                SLOT_CBV
            });
        }
        _ => return Some(SLOT_TEX2D_BASE),
    };
    if buffer {
        Some(SLOT_BUFFER_UAV)
    } else {
        Some(tex_uav_slot_for_dim(dimension))
    }
}

#[inline]
fn tex_srv_slot_for_dim(dim: u32) -> u32 {
    if (2..=10).contains(&dim) {
        SLOT_TEX_SRV_DIM_BASE + (dim - 2)
    } else {
        SLOT_TEX2D_BASE
    }
}

#[inline]
fn tex_uav_slot_for_dim(dim: Option<u32>) -> u32 {
    match dim.map(|d| D3D12_UAV_DIMENSION(d as i32)) {
        Some(D3D12_UAV_DIMENSION_TEXTURE1D) => SLOT_TEX_UAV_DIM_BASE,
        Some(D3D12_UAV_DIMENSION_TEXTURE1DARRAY) => SLOT_TEX_UAV_DIM_BASE + 1,
        Some(D3D12_UAV_DIMENSION_TEXTURE2DARRAY) => SLOT_TEX_UAV_DIM_BASE + 3,
        Some(D3D12_UAV_DIMENSION_TEXTURE3D) => SLOT_TEX_UAV_DIM_BASE + 4,
        _ => SLOT_TEX_UAV_DIM_BASE + 2,
    }
}

/// Per-command-list lock-free dynamic slot chunk allocator owned by `draw::State`.
///
/// Each grabbed chunk is recorded once in `State::dynamic`, so `tables_done`,
/// `reset` and `Drop` release every slot cleanly with no extra tracking. Unused
/// tail slots are trimmed back to `HostHeap` on chunk swap, list close, or when
/// the switch is toggled off live.
#[derive(Default)]
pub(crate) struct DynamicChunk {
    heap_addr: usize,
    host_id: u64,
    dynamic_entry: usize,
    next: u32,
    rem: u32,
}

impl DynamicChunk {
    /// Allocates `n` consecutive dynamic slots on `(heap_addr, host)`, using the
    /// local bump chunk when `VICTORY_TABLE_FAST_ALLOC=1` and falling back to
    /// `host.dynamic(n)` when off, when `n > CHUNK_SLOTS`, or when the heap is
    /// low/fragmented.
    #[inline]
    pub(crate) fn alloc(
        &mut self,
        heap_addr: usize,
        host: &HostHeap,
        n: u32,
        dynamic: &mut Vec<(usize, u64, u32, u32)>,
    ) -> Option<u32> {
        if !on() {
            if self.rem > 0 {
                self.trim(dynamic);
            }
            let first = host.dynamic(n)?;
            dynamic.push((heap_addr, host.id(), first, n));
            return Some(first);
        }
        self.alloc_fast(heap_addr, host, n, dynamic)
    }

    #[inline]
    pub(crate) fn alloc_fast(
        &mut self,
        heap_addr: usize,
        host: &HostHeap,
        n: u32,
        dynamic: &mut Vec<(usize, u64, u32, u32)>,
    ) -> Option<u32> {
        if n == 0 {
            return None;
        }
        let host_id = host.id();
        if self.rem >= n && self.heap_addr == heap_addr && self.host_id == host_id {
            let first = self.next;
            self.next += n;
            self.rem -= n;
            note_local_bump();
            return Some(first);
        }
        if n > CHUNK_SLOTS {
            let first = host.dynamic(n)?;
            dynamic.push((heap_addr, host_id, first, n));
            return Some(first);
        }
        self.refill(heap_addr, host, host_id, n, dynamic)
    }

    #[cold]
    #[inline(never)]
    fn refill(
        &mut self,
        heap_addr: usize,
        host: &HostHeap,
        host_id: u64,
        n: u32,
        dynamic: &mut Vec<(usize, u64, u32, u32)>,
    ) -> Option<u32> {
        let same_heap = self.rem > 0 && self.heap_addr == heap_addr && self.host_id == host_id;
        let return_tail = if same_heap {
            let tail = (self.next, self.rem);
            if let Some(entry) = dynamic.get_mut(self.dynamic_entry) {
                entry.3 = entry.3.saturating_sub(self.rem);
            }
            self.rem = 0;
            Some(tail)
        } else {
            if self.rem > 0 {
                self.trim(dynamic);
            }
            None
        };
        let Some((chunk_first, chunk_len)) = host.dynamic_chunk(n, CHUNK_SLOTS, return_tail) else {
            return None;
        };
        COUNTS[1].fetch_add(1, Relaxed);
        COUNTS[2].fetch_add(u64::from(chunk_len), Relaxed);
        let entry_idx = dynamic.len();
        dynamic.push((heap_addr, host_id, chunk_first, chunk_len));
        self.heap_addr = heap_addr;
        self.host_id = host_id;
        self.dynamic_entry = entry_idx;
        self.next = chunk_first + n;
        self.rem = chunk_len - n;
        Some(chunk_first)
    }

    /// Returns any unused tail of the active chunk back to its `HostHeap` and
    /// shrinks the matching `dynamic` range so unused slots are not pinned while
    /// the list is in flight.
    pub(crate) fn trim(&mut self, dynamic: &mut [(usize, u64, u32, u32)]) {
        if self.rem == 0 {
            return;
        }
        let tail = (self.heap_addr, self.host_id, self.next, self.rem);
        if let Some(entry) = dynamic.get_mut(self.dynamic_entry)
            && entry.0 == self.heap_addr
            && entry.1 == self.host_id
        {
            entry.3 = entry.3.saturating_sub(self.rem);
        }
        self.rem = 0;
        crate::descriptor::release_dynamic_many(&[tail]);
    }

    /// Drops local chunk bookkeeping after `State::dynamic` has been released
    /// and cleared (`tables_done` / `reset`).
    #[inline]
    pub(crate) fn clear(&mut self) {
        self.heap_addr = 0;
        self.host_id = 0;
        self.dynamic_entry = 0;
        self.next = 0;
        self.rem = 0;
    }

    #[cfg(test)]
    pub(crate) fn remaining(&self) -> u32 {
        self.rem
    }
}

/// Fast table-content hash for `State::tables`: reads the 3 record words per
/// slot as `(u64, u32)` with one serial multiply per slot and skips per-slot
/// `group.has_half` checks when `half` is empty.
///
/// # Safety
/// Caller guarantees `[table, table + n * 32)` lies inside readable title
/// descriptor heap storage (same invariant as the default hash loop).
#[inline]
pub(crate) unsafe fn table_content_hash(
    table: u64,
    n: u32,
    half: &[u32],
    cbv_by_address: bool,
) -> u64 {
    const K1: u64 = 0x517c_c1b7_2722_0a95;
    const K2: u64 = 0x9e37_79b9_7f4a_7c15;
    const SALT: u64 = 0xa076_1d64_78bd_642f;
    let mut hash = (u64::from(n) ^ SALT).wrapping_mul(K1);
    for k in 0..n {
        let at = table + u64::from(k) * 32;
        // SAFETY: caller guarantees `[table, table + n * 32)` is readable title memory.
        let (w01, w2) = unsafe {
            (
                (at as *const u64).read_unaligned(),
                ((at + 8) as *const u32).read_unaligned(),
            )
        };
        let mixed = w01 ^ u64::from(w2).wrapping_mul(K2);
        hash = (hash.rotate_left(5) ^ mixed).wrapping_mul(K1);
    }
    if !half.is_empty() {
        let limit = n.saturating_mul(8);
        for &at in half {
            if at < limit {
                hash = (hash.rotate_left(5) ^ (u64::from(at) | 0x8000_0000)).wrapping_mul(K1);
            }
        }
    }
    (hash.rotate_left(5) ^ u64::from(cbv_by_address)).wrapping_mul(K1)
}

/// One line a second, once fast alloc / fast nulls were used.
pub(crate) fn line(frames: f64) {
    let c = COUNTS.each_ref().map(|a| a.swap(0, Relaxed));
    if frames <= 0.0 || c.iter().all(|&n| n == 0) {
        return;
    }
    let avg_chunk = if c[1] > 0 {
        c[2] as f64 / c[1] as f64
    } else {
        0.0
    };
    let avg_null = if c[4] > 0 {
        c[3] as f64 / c[4] as f64
    } else {
        0.0
    };
    tracing::info!(
        "table fast alloc per frame (VICTORY_TABLE_FAST_ALLOC={}): {:.0} local bumps, {:.0} chunks ({:.0} slots/chunk), \
         {:.0} fast nulls ({:.0} copy calls, {:.1} nulls/call)",
        u8::from(on()),
        c[0] as f64 / frames,
        c[1] as f64 / frames,
        avg_chunk,
        c[3] as f64 / frames,
        c[4] as f64 / frames,
        avg_null,
    );
}

#[cfg(test)]
#[path = "fast_alloc_tests.rs"]
mod tests;
