//! (entryhitch, #16) `VICTORY_TABLE_CBV_FAST=1` (Live, off by default):
//! cuts the per-CBV CPU cost inside fresh descriptor tables (`State::tables`),
//! especially under `VICTORY_PORT_CBV=1`:
//! 1. **Skip `shadow::find` when no matching shadow exists**: `port_cbv::in_place_on()`
//!    is true whenever `VICTORY_PORT_CBV=1`, even when `VICTORY_INPLACE=0` and
//!    `VICTORY_PORT_CONSTANTS=0` (0 in-place shadows alive), which ran
//!    `shadow::find` + `Arc` clone/drop + global `port_cbv::STATS` RMW on all
//!    ~10,869 table CBVs/frame only to miss 100% of the time. Checking
//!    `shadow::any_in_place()` (and `shadow::any_small_written()` for
//!    `VICTORY_PORT_CBV_WRITTEN`) skips `shadow::find` completely when 0 exist.
//! 2. **Per-list staging slab (`TableCbvSlab`)**: grabs a 32 KiB sub-slice from
//!    `HostList::scratch` once (carrying `buffer`, `buf_gpu`, `buf_width`), then
//!    bumps locally with zero `scratch` mutex, zero temporary `ID3D12Resource`
//!    clone/drop, and zero `GetGPUVirtualAddress()` / `GetDesc()` COM calls per CBV.
//! 3. **Per-table batched `defer_constants`** (`PendingCbvFills`): flushes all
//!    new CBV fills of a table in one `list.deferred` mutex acquisition while
//!    preserving exact recorded order relative to `defer_copy` / other commands.
//! 4. **Per-list `(address, size)` CBV descriptor cache (`CbvDescCache`)**:
//!    mirrors `HostList::constant_scratch`'s `cbv_snapshots` reuse for
//!    `VICTORY_PORT_CBV=1` raw SRVs in a thread-local 4,096-slot CPU-only
//!    descriptor heap (invalidated on `list.cbv_epoch()` / `list.reset_gen()` /
//!    list change). Repeated `(address, size)` CBVs in the same list copy the
//!    pre-made raw SRV via `CopyDescriptorsSimple(1)` (~4.2 ns) instead of
//!    allocating scratch bytes, pushing a duplicate `Step::Fill`, and calling
//!    `CreateShaderResourceView` (~86-120 ns).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;

use crate::descriptor::host::{HostHeap, constant_raw_view_known};
use crate::host::{HostList, host, reuse_cbv_snapshots_on};

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_TABLE_CBV_FAST");

/// Whether the fast table-CBV path is enabled (`VICTORY_TABLE_CBV_FAST`).
#[inline]
pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Target slab size sub-allocated from `HostList::scratch` per refill.
pub(crate) const SLAB_WANT: u64 = 32 << 10;

/// Private CPU-only descriptor slots per recording thread for cached table CBV
/// raw SRVs.
const CACHE_SLOTS: u32 = 4096;

/// Maximum cached `(address, size)` entries per list epoch (matches
/// `HostList::constant_scratch`).
const MAX_CACHED: usize = 4096;

/// Inline batch size for deferred constant fills accumulated across one table.
const FILL_BATCH_CAP: usize = 16;

/// Flush thread-local counters to [`COUNTS`] every N CBVs.
const STAT_FLUSH: u64 = 64;

/// `[cache_hits, cache_misses, slabs_taken, shadow_finds_skipped]`.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

thread_local! {
    static LOCAL_STATS: Cell<[u64; 4]> = const { Cell::new([0; 4]) };
}

#[inline]
fn note_stat(idx: usize) {
    LOCAL_STATS.with(|c| {
        let mut s = c.get();
        s[idx] += 1;
        if s[0] + s[1] >= STAT_FLUSH {
            for i in 0..4 {
                if s[i] > 0 {
                    COUNTS[i].fetch_add(s[i], Relaxed);
                    s[i] = 0;
                }
            }
        }
        c.set(s);
    });
}

fn flush_local_stats() {
    LOCAL_STATS.with(|c| {
        let mut s = c.get();
        for i in 0..4 {
            if s[i] > 0 {
                COUNTS[i].fetch_add(s[i], Relaxed);
                s[i] = 0;
            }
        }
        c.set(s);
    });
}

/// Fast multiply-rotate hasher for `(address: u64, size: u32)` CBV cache keys.
#[derive(Default, Clone)]
struct FastCbvHashState;

struct FastCbvHasher(u64);

impl BuildHasher for FastCbvHashState {
    type Hasher = FastCbvHasher;

    #[inline]
    fn build_hasher(&self) -> FastCbvHasher {
        FastCbvHasher(0)
    }
}

impl Hasher for FastCbvHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = self
                .0
                .wrapping_add(u64::from(b))
                .wrapping_mul(0xf135_7aea_2e62_a9c5);
        }
        self.0 = self.0.rotate_left(26);
    }

    #[inline]
    fn write_u64(&mut self, n: u64) {
        self.0 = n.wrapping_mul(0xf135_7aea_2e62_a9c5).rotate_left(26);
    }

    #[inline]
    fn write_u32(&mut self, n: u32) {
        self.0 = (self.0 ^ u64::from(n).wrapping_mul(0x9e37_79b9_7f4a_7c15)).rotate_left(23);
    }
}

/// Per-`draw::State` staging slab sub-allocated from `HostList::scratch`.
/// Valid only for `(list_ptr, reset_gen)`; dropped on list cut, `tables_done`,
/// `reset`, or `Drop`.
#[derive(Default)]
pub(crate) struct TableCbvSlab {
    list_ptr: usize,
    reset_gen: u64,
    buffer: Option<ID3D12Resource>,
    buf_gpu: u64,
    buf_width: u64,
    offset: u64,
    data: usize,
    rem: u64,
}

impl TableCbvSlab {
    #[inline]
    pub(crate) fn clear(&mut self) {
        self.buffer = None;
        self.list_ptr = 0;
        self.reset_gen = 0;
        self.buf_gpu = 0;
        self.buf_width = 0;
        self.offset = 0;
        self.data = 0;
        self.rem = 0;
    }

    /// Bumps `alloc_len` (already 256-byte aligned) bytes from the active slab,
    /// refilling from `list.scratch_slab` when empty or when `list` changed / reset.
    /// Returns `(&buffer, buf_gpu, buf_width, offset_in_buffer, dst_cpu_ptr)`.
    #[inline]
    pub(crate) fn alloc(
        &mut self,
        list: &HostList,
        alloc_len: u64,
    ) -> Option<(&ID3D12Resource, u64, u64, u64, usize)> {
        let list_ptr = std::ptr::from_ref(list) as usize;
        let reset_gen = list.reset_gen();
        if self.buffer.is_none()
            || self.list_ptr != list_ptr
            || self.reset_gen != reset_gen
            || self.rem < alloc_len
        {
            self.refill(list, list_ptr, reset_gen, alloc_len)?;
        }
        let offset = self.offset;
        let dst = self.data;
        self.offset += alloc_len;
        self.data += alloc_len as usize;
        self.rem -= alloc_len;
        let buf = self.buffer.as_ref()?;
        Some((buf, self.buf_gpu, self.buf_width, offset, dst))
    }

    #[cold]
    #[inline(never)]
    fn refill(
        &mut self,
        list: &HostList,
        list_ptr: usize,
        reset_gen: u64,
        min_len: u64,
    ) -> Option<()> {
        let (buffer, buf_gpu, buf_width, offset, data, slice_len) =
            list.scratch_slab(min_len, SLAB_WANT)?;
        self.list_ptr = list_ptr;
        self.reset_gen = reset_gen;
        self.buffer = Some(buffer);
        self.buf_gpu = buf_gpu;
        self.buf_width = buf_width;
        self.offset = offset;
        self.data = data as usize;
        self.rem = slice_len;
        note_stat(2);
        Some(())
    }
}

/// Inline per-table buffer of deferred constant-buffer fills, flushed to
/// `HostList::defer_constants_batch` once at the end of the table (preserving
/// exact recorded order relative to every other command on the list).
pub(crate) struct PendingCbvFills {
    items: [(usize, usize, usize); FILL_BATCH_CAP],
    len: usize,
}

impl PendingCbvFills {
    #[inline]
    pub(crate) const fn new() -> Self {
        PendingCbvFills {
            items: [(0, 0, 0); FILL_BATCH_CAP],
            len: 0,
        }
    }

    #[inline]
    pub(crate) fn push(&mut self, list: &HostList, dst: usize, src: usize, bytes: usize) {
        if self.len == FILL_BATCH_CAP {
            self.flush(list);
        }
        self.items[self.len] = (dst, src, bytes);
        self.len += 1;
    }

    #[inline]
    pub(crate) fn flush(&mut self, list: &HostList) {
        if self.len > 0 {
            list.defer_constants_batch(&self.items[..self.len]);
            self.len = 0;
        }
    }
}

struct CachedCbv {
    desc_slot: u32,
    gpu: u64,
    buffer: ID3D12Resource,
}

/// Thread-local private CPU-only descriptor heap and `(address, size)` CBV
/// snapshot cache for one `(recording, list_ptr, reset_gen, cbv_epoch)`.
struct CbvDescCache {
    recording: u64,
    list_ptr: usize,
    reset_gen: u64,
    cbv_epoch: u64,
    _heap: ID3D12DescriptorHeap,
    start: usize,
    step: usize,
    next: u32,
    entries: HashMap<(u64, u32), CachedCbv, FastCbvHashState>,
}

impl CbvDescCache {
    fn new() -> Option<Self> {
        let h = host()?;
        // SAFETY: plain CPU-only descriptor heap creation and queries.
        unsafe {
            let heap: ID3D12DescriptorHeap = h
                .device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: CACHE_SLOTS,
                    ..Default::default()
                })
                .ok()?;
            let step = h
                .device
                .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
                as usize;
            let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
            Some(CbvDescCache {
                recording: 0,
                list_ptr: 0,
                reset_gen: 0,
                cbv_epoch: 0,
                _heap: heap,
                start,
                step,
                next: 0,
                entries: HashMap::with_capacity_and_hasher(256, FastCbvHashState),
            })
        }
    }

    #[inline]
    fn slot(&self, i: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        debug_assert!(i < CACHE_SLOTS);
        D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: self.start + i as usize * self.step,
        }
    }

    #[inline]
    fn sync(&mut self, recording: u64, list_ptr: usize, reset_gen: u64, cbv_epoch: u64) {
        if self.recording != recording
            || self.list_ptr != list_ptr
            || self.reset_gen != reset_gen
            || self.cbv_epoch != cbv_epoch
        {
            self.entries.clear();
            self.next = 0;
            self.recording = recording;
            self.list_ptr = list_ptr;
            self.reset_gen = reset_gen;
            self.cbv_epoch = cbv_epoch;
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.next = 0;
        self.recording = 0;
        self.list_ptr = 0;
        self.reset_gen = 0;
        self.cbv_epoch = 0;
    }
}

thread_local! {
    static CBV_CACHE: RefCell<Option<CbvDescCache>> = const { RefCell::new(None) };
}

/// Releases any `ID3D12Resource` handles held by this thread's CBV cache for
/// `recording` (called on `State::reset`, `State::tables_done`, `State::drop`).
pub(crate) fn forget(recording: u64) {
    if recording == 0 {
        return;
    }
    flush_local_stats();
    CBV_CACHE.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut()
            && let Some(cache) = slot.as_mut()
            && cache.recording == recording
        {
            cache.clear();
        }
    });
}

/// Fast path for a `View::Constant(address, size)` slot inside `State::tables`
/// when `VICTORY_TABLE_CBV_FAST=1`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn bind_table_cbv(
    recording: u64,
    list: &HostList,
    host_heap: &HostHeap,
    index: u32,
    address: u64,
    size: u32,
    cbv_epoch: u64,
    scratch_epoch: &mut Option<u64>,
    slab: &mut TableCbvSlab,
    pending_fills: &mut PendingCbvFills,
    copied_unshadowed: &mut u64,
) {
    // 1. Small shader-written buffers (`VICTORY_PORT_CBV_WRITTEN=1|2`).
    let written = crate::port_cbv::written_level();
    let mut found_shadow: Option<Option<std::sync::Arc<crate::shadow::Shadow>>> = None;
    if written > 0 && crate::shadow::any_small_written() {
        let shadow = crate::shadow::find(address, u64::from(size));
        if let Some(ref s) = shadow
            && crate::port_cbv::written_fits(
                s.in_place(),
                s.window(),
                s.shaders_wrote(),
                s.span().1,
            )
        {
            if host_heap.constant_raw_at(index, &s.buffer, s.gpu(address), size) {
                if written < 2 {
                    s.refresh(list, address, u64::from(size));
                } else {
                    list.keep(&s.buffer);
                }
                crate::port_cbv::viewed(s);
                crate::port_cbv::from_written();
                return;
            }
            crate::port_cbv::not_from_written();
        }
        found_shadow = Some(shadow);
    }

    // 2. Renderer port 5 in-place / host-copy direct view.
    let in_place = crate::port_cbv::in_place_on();
    let copies = crate::port_cbv::copies_on();
    if in_place || copies {
        if !copies && !crate::shadow::any_in_place() {
            // Zero in-place shadows exist anywhere: skip `shadow::find` completely.
            *copied_unshadowed += 1;
            note_stat(3);
        } else {
            let shadow =
                found_shadow.unwrap_or_else(|| crate::shadow::find(address, u64::from(size)));
            let choice = crate::port_cbv::table_use(
                in_place,
                copies,
                shadow.is_some(),
                shadow.as_ref().is_some_and(|s| s.in_place()),
            );
            match (choice, shadow) {
                (crate::port_cbv::TableUse::InPlace, Some(shadow)) => {
                    if host_heap.constant_raw_at(index, &shadow.buffer, shadow.gpu(address), size) {
                        crate::port_cbv::in_place(size);
                        return;
                    }
                    crate::port_cbv::copied(false);
                }
                (crate::port_cbv::TableUse::HostCopy, Some(shadow)) => {
                    if host_heap.constant_raw_at(index, &shadow.buffer, shadow.gpu(address), size) {
                        shadow.refresh(list, address, u64::from(size));
                        crate::port_cbv::in_copy(size);
                        crate::port_cbv::viewed(&shadow);
                        return;
                    }
                    crate::port_cbv::copied(false);
                }
                _ => *copied_unshadowed += 1,
            }
        }
    }

    // 3. Card-copy constant snapshot (`VICTORY_CARD_COPY_CONSTANTS=1`).
    if let Some((buffer, gpu)) = crate::card_constants::snapshot(list, address, u64::from(size))
        && host_heap.constant_raw_at(index, &buffer, gpu, size)
    {
        *scratch_epoch = Some(u64::MAX);
        return;
    }

    // 4. Scratch snapshot path (port_cbv raw SRV or standard CBV), with per-list
    //    `(address, size)` reuse, per-list staging slab, and batched defer.
    bind_scratch_cbv(
        recording,
        list,
        host_heap,
        index,
        address,
        size,
        cbv_epoch,
        crate::port_cbv::on(),
        scratch_epoch,
        slab,
        pending_fills,
    );
}

/// Core scratch-snapshot CBV binder (factored out so unit tests and
/// microbenchmarks can exercise both `port_cbv = true` and `port_cbv = false`
/// directly).
#[allow(clippy::too_many_arguments)]
pub(crate) fn bind_scratch_cbv(
    recording: u64,
    list: &HostList,
    host_heap: &HostHeap,
    index: u32,
    address: u64,
    size: u32,
    cbv_epoch: u64,
    port_on: bool,
    scratch_epoch: &mut Option<u64>,
    slab: &mut TableCbvSlab,
    pending_fills: &mut PendingCbvFills,
) {
    *scratch_epoch = scratch_epoch.or(Some(cbv_epoch));
    let reuse = reuse_cbv_snapshots_on()
        && recording != 0
        && if port_on {
            (1..=65_536).contains(&size)
        } else {
            (256..=65_536).contains(&size) && size.is_multiple_of(256)
        };
    let list_ptr = std::ptr::from_ref(list) as usize;
    let reset_gen = list.reset_gen();
    let key = (address, size);

    if reuse {
        let hit = CBV_CACHE.with(|cell| {
            let mut slot = cell.borrow_mut();
            let Some(cache) = slot.as_mut() else {
                return false;
            };
            cache.sync(recording, list_ptr, reset_gen, cbv_epoch);
            let Some(entry) = cache.entries.get(&key) else {
                return false;
            };
            if port_on {
                let Some(h) = host() else {
                    return false;
                };
                // SAFETY: `host_heap.cpu(index)` is a live destination slot; `cache.slot(desc_slot)`
                // holds the pre-made raw SRV in this thread's live CPU-only heap.
                unsafe {
                    h.device.CopyDescriptorsSimple(
                        1,
                        host_heap.cpu(index),
                        cache.slot(entry.desc_slot),
                        D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    );
                }
                host_heap.keep_ref(index, &entry.buffer);
            } else {
                host_heap.constant_at(index, entry.gpu, size);
            }
            true
        });
        if hit {
            note_stat(0);
            return;
        }
    }

    note_stat(1);
    let alloc_len = u64::from(size).max(1).next_multiple_of(256);
    let Some((buffer, buf_gpu, buf_width, offset, dst_ptr)) = slab.alloc(list, alloc_len) else {
        if port_on {
            host_heap.make_null_buffer(index);
        } else {
            host_heap.make_null(index);
        }
        return;
    };
    pending_fills.push(list, dst_ptr, address as usize, size as usize);

    if port_on {
        if reuse {
            let cached = CBV_CACHE.with(|cell| {
                let mut slot = cell.borrow_mut();
                if slot.is_none() {
                    *slot = CbvDescCache::new();
                }
                let Some(cache) = slot.as_mut() else {
                    return false;
                };
                cache.sync(recording, list_ptr, reset_gen, cbv_epoch);
                if cache.entries.len() >= MAX_CACHED {
                    return false;
                }
                if cache.next >= CACHE_SLOTS {
                    cache.entries.clear();
                    cache.next = 0;
                }
                let desc_slot = cache.next;
                let dst_cpu = cache.slot(desc_slot);
                if !constant_raw_view_known(buffer, offset, buf_width, size, dst_cpu) {
                    host_heap.make_null_buffer(index);
                    return true;
                }
                cache.next += 1;
                if let Some(h) = host() {
                    // SAFETY: both handles point to live descriptors in live heaps.
                    unsafe {
                        h.device.CopyDescriptorsSimple(
                            1,
                            host_heap.cpu(index),
                            dst_cpu,
                            D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                        );
                    }
                }
                host_heap.keep_ref(index, buffer);
                cache.entries.insert(
                    key,
                    CachedCbv {
                        desc_slot,
                        gpu: buf_gpu + offset,
                        buffer: buffer.clone(),
                    },
                );
                true
            });
            if cached {
                return;
            }
        }
        if !host_heap.constant_raw_known_at(index, buffer, offset, buf_width, size) {
            host_heap.make_null_buffer(index);
        }
    } else {
        let gpu = buf_gpu + offset;
        host_heap.constant_at(index, gpu, size);
        if reuse {
            CBV_CACHE.with(|cell| {
                let mut slot = cell.borrow_mut();
                if slot.is_none() {
                    *slot = CbvDescCache::new();
                }
                if let Some(cache) = slot.as_mut() {
                    cache.sync(recording, list_ptr, reset_gen, cbv_epoch);
                    if cache.entries.len() < MAX_CACHED {
                        cache.entries.insert(
                            key,
                            CachedCbv {
                                desc_slot: u32::MAX,
                                gpu,
                                buffer: buffer.clone(),
                            },
                        );
                    }
                }
            });
        }
    }
}

/// One line a second, once the fast table-CBV path was used.
pub(crate) fn line(frames: f64) {
    let c = COUNTS.each_ref().map(|a| a.swap(0, Relaxed));
    if frames <= 0.0 || c.iter().all(|&n| n == 0) {
        return;
    }
    tracing::info!(
        "table cbv fast per frame (VICTORY_TABLE_CBV_FAST={}): {:.0} cache hits, {:.0} misses ({:.1} slabs, {:.0} shadow finds skipped)",
        u8::from(on()),
        c[0] as f64 / frames,
        c[1] as f64 / frames,
        c[2] as f64 / frames,
        c[3] as f64 / frames,
    );
}

#[cfg(test)]
#[path = "table_cbv_fast_tests.rs"]
mod tests;
