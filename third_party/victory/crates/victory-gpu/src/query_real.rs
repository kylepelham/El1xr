//! (gpuaudit, #399) `VICTORY_REAL_OCCLUSION_QUERIES=1` (off by default):
//! backs console `D3D12_QUERY_HEAP_TYPE_OCCLUSION` heaps with real host
//! `ID3D12QueryHeap` objects and records real `BeginQuery` / `EndQuery` /
//! `ResolveQueryData` on `DIRECT` command lists, landing the GPU's measured
//! `u64` sample counts into title memory when each submission completes
//! instead of writing the hardcoded `1 << 20` fallback.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

#[cfg(windows)]
use windows::Win32::Graphics::Direct3D12::*;
#[cfg(windows)]
use windows::core::Interface;

/// Whether real host occlusion queries are enabled
/// (`VICTORY_REAL_OCCLUSION_QUERIES=1`; off by default).
#[inline]
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("VICTORY_REAL_OCCLUSION_QUERIES").is_some_and(|v| v == "1");
        if on {
            tracing::info!(
                "real host occlusion queries enabled (VICTORY_REAL_OCCLUSION_QUERIES=1)"
            );
        }
        on
    })
}

/// Statistics since the start.
static HEAPS_CREATED: AtomicU64 = AtomicU64::new(0);
static BEGUN: AtomicU64 = AtomicU64::new(0);
static ENDED: AtomicU64 = AtomicU64::new(0);
static UNCLOSED_AUTO: AtomicU64 = AtomicU64::new(0);
static UNMATCHED_END: AtomicU64 = AtomicU64::new(0);
static RESOLVED_CALLS: AtomicU64 = AtomicU64::new(0);
static RESOLVED_QUERIES: AtomicU64 = AtomicU64::new(0);
static RESOLVED_ZERO: AtomicU64 = AtomicU64::new(0);
static RESOLVED_NONZERO: AtomicU64 = AtomicU64::new(0);
static RESOLVED_IN_SHADOW: AtomicU64 = AtomicU64::new(0);
static MAX_SAMPLES: AtomicU64 = AtomicU64::new(0);
static POOL_HITS: AtomicU64 = AtomicU64::new(0);
static POOL_MISSES: AtomicU64 = AtomicU64::new(0);

#[cfg(windows)]
pub(crate) struct SendHeap(pub(crate) ID3D12QueryHeap);
#[cfg(windows)]
// SAFETY: D3D12 query heaps are free-threaded COM objects.
unsafe impl Send for SendHeap {}
#[cfg(windows)]
// SAFETY: D3D12 query heaps are free-threaded COM objects.
unsafe impl Sync for SendHeap {}

#[cfg(windows)]
struct SendBuf(ID3D12Resource, u64);
#[cfg(windows)]
// SAFETY: D3D12 resources are free-threaded COM objects.
unsafe impl Send for SendBuf {}

/// The queries open on each list (by the list's address): heap, its address, index.
#[cfg(windows)]
static ACTIVE: OnceLock<Mutex<HashMap<usize, Vec<(SendHeap, usize, u32)>>>> = OnceLock::new();

#[cfg(windows)]
fn active() -> &'static Mutex<HashMap<usize, Vec<(SendHeap, usize, u32)>>> {
    ACTIVE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// (auditfix #506) `VICTORY_REAL_OCCLUSION_STRICT=1` (Live; off: as before): a list keeps
/// several queries open at once, as D3D12 allows (off, a `BeginQuery` ends whatever was open,
/// so the earlier query counts only part of its draws and its object may be culled while
/// visible); and a resolve gives the old `1 << 20` (visible) for any index of the range never
/// ended, instead of the heap's undefined bytes.
pub(crate) fn strict() -> bool {
    static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_REAL_OCCLUSION_STRICT");
    ON.get_bool()
}

/// What `1 << 20` stands for: a query the title reads as fully visible.
const VISIBLE: u64 = 1 << 20;

/// The open queries a `BeginQuery` of `(heap, index)` ends first: the same query if open
/// (D3D12 refuses a second begin), and with `strict` off every other.
fn ended_by_begin(open: &[(usize, u32)], heap: usize, index: u32, strict: bool) -> Vec<usize> {
    (0..open.len()).filter(|&i| !strict || open[i] == (heap, index)).collect()
}

/// Ever ended, by host heap address: the indices whose data a resolve may read.
static ENDED_INDICES: OnceLock<Mutex<HashMap<usize, std::collections::HashSet<u32>>>> = OnceLock::new();

fn ended_indices() -> std::sync::MutexGuard<'static, HashMap<usize, std::collections::HashSet<u32>>> {
    ENDED_INDICES.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// The positions in `first..first + count` of `heap` never ended (their data is undefined).
fn never_ended(heap: usize, first: u32, count: u32) -> Vec<u32> {
    let ended = ended_indices();
    let set = ended.get(&heap);
    (0..count).filter(|i| !set.is_some_and(|s| s.contains(&(first + i)))).collect()
}

/// Puts [`VISIBLE`] at `positions` of `counts`.
fn fill_never_ended(counts: &mut [u64], positions: &[u32]) {
    for &i in positions {
        if let Some(c) = counts.get_mut(i as usize) {
            *c = VISIBLE;
        }
    }
}

#[cfg(windows)]
const MAX_POOLED: usize = 64;

#[cfg(windows)]
static POOL: OnceLock<Mutex<Vec<SendBuf>>> = OnceLock::new();

#[cfg(windows)]
fn pool() -> &'static Mutex<Vec<SendBuf>> {
    POOL.get_or_init(|| Mutex::new(Vec::new()))
}

fn readback_cap(bytes: u64) -> u64 {
    bytes.max(256).next_multiple_of(4096)
}

#[cfg(windows)]
fn take_readback(bytes: u64) -> Option<(ID3D12Resource, u64)> {
    let want = readback_cap(bytes);
    {
        let mut p = pool().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = p.iter().position(|b| b.1 >= want && b.1 <= want * 4) {
            let b = p.swap_remove(pos);
            POOL_HITS.fetch_add(1, Relaxed);
            return Some((b.0, b.1));
        }
    }
    let host = crate::host::host()?;
    let buf = host.read_back_buffer(want)?;
    crate::host::name(&buf, || format!("occlusion query readback {want:#x}"));
    POOL_MISSES.fetch_add(1, Relaxed);
    Some((buf, want))
}

#[cfg(windows)]
fn return_readback(buf: ID3D12Resource, cap: u64) {
    let mut p = pool().lock().unwrap_or_else(|e| e.into_inner());
    if p.len() < MAX_POOLED {
        p.push(SendBuf(buf, cap));
    }
}

/// Creates a host `D3D12_QUERY_HEAP_TYPE_OCCLUSION` heap when enabled and
/// `kind == 0` (occlusion).
#[cfg(windows)]
pub(crate) fn create_heap(kind: u32, count: u32) -> Option<SendHeap> {
    if !on() || kind != 0 || count == 0 {
        return None;
    }
    let host = crate::host::host()?;
    let desc = D3D12_QUERY_HEAP_DESC {
        Type: D3D12_QUERY_HEAP_TYPE_OCCLUSION,
        Count: count,
        NodeMask: 0,
    };
    let mut out: Option<ID3D12QueryHeap> = None;
    // SAFETY: valid device and desc.
    let hr = unsafe { host.device.CreateQueryHeap(&desc, &mut out) };
    if let (Ok(()), Some(heap)) = (&hr, out) {
        HEAPS_CREATED.fetch_add(1, Relaxed);
        Some(SendHeap(heap))
    } else {
        tracing::warn!(count, ?hr, "query_real: CreateQueryHeap(OCCLUSION) failed");
        None
    }
}

/// Records `BeginQuery(OCCLUSION)` on a `DIRECT` command list when enabled.
#[cfg(windows)]
pub(crate) fn begin(
    list: &crate::host::HostList,
    list_kind: u32,
    heap: crate::object::This,
    kind: u32,
    index: u32,
) {
    if !on() || kind != 0 || list_kind != 0 {
        return;
    }
    let Some((host_heap, count)) = crate::query::host_occlusion_heap(heap) else {
        return;
    };
    if index >= count {
        return;
    }
    let key = std::ptr::from_ref(list) as usize;
    let heap_at = host_heap.as_raw() as usize;
    let prev = {
        let mut map = active().lock().unwrap_or_else(|e| e.into_inner());
        let open = map.entry(key).or_default();
        let pairs: Vec<(usize, u32)> = open.iter().map(|(_, h, i)| (*h, *i)).collect();
        let mut prev = Vec::new();
        for i in ended_by_begin(&pairs, heap_at, index, strict()).into_iter().rev() {
            prev.push(open.remove(i));
        }
        open.push((SendHeap(host_heap.clone()), heap_at, index));
        prev
    };
    for (old_heap, old_at, old_idx) in prev {
        UNCLOSED_AUTO.fetch_add(1, Relaxed);
        crate::query_guard::cut(old_heap.0.as_raw() as usize, old_idx);
        // SAFETY: open direct list and live query heap.
        unsafe {
            list.list
                .EndQuery(&old_heap.0, D3D12_QUERY_TYPE_OCCLUSION, old_idx)
        };
        ended_indices().entry(old_at).or_default().insert(old_idx);
    }
    // SAFETY: open direct list, valid occlusion heap and in-bounds index.
    unsafe {
        list.list
            .BeginQuery(&host_heap, D3D12_QUERY_TYPE_OCCLUSION, index)
    };
    crate::query_guard::begun(host_heap.as_raw() as usize, index);
    BEGUN.fetch_add(1, Relaxed);
}

/// Records `EndQuery(OCCLUSION)` on a `DIRECT` command list when enabled.
#[cfg(windows)]
pub(crate) fn end(
    list: &crate::host::HostList,
    list_kind: u32,
    heap: crate::object::This,
    kind: u32,
    index: u32,
) {
    if !on() || kind != 0 || list_kind != 0 {
        return;
    }
    let Some((host_heap, count)) = crate::query::host_occlusion_heap(heap) else {
        return;
    };
    if index >= count {
        return;
    }
    let key = std::ptr::from_ref(list) as usize;
    let heap_at = host_heap.as_raw() as usize;
    let matched = {
        let mut map = active().lock().unwrap_or_else(|e| e.into_inner());
        let open = map.entry(key).or_default();
        match open.iter().position(|(_, h, i)| (*h, *i) == (heap_at, index)) {
            Some(at) => {
                open.remove(at);
                true
            }
            None => false,
        }
    };
    if !matched {
        UNMATCHED_END.fetch_add(1, Relaxed);
        return;
    }
    // SAFETY: matched an open BeginQuery on this list.
    unsafe {
        list.list
            .EndQuery(&host_heap, D3D12_QUERY_TYPE_OCCLUSION, index)
    };
    ended_indices().entry(heap_at).or_default().insert(index);
    ENDED.fetch_add(1, Relaxed);
}

/// Ensures no occlusion query remains open on `list` before `Close()` / list cut.
#[cfg(windows)]
pub(crate) fn before_close(list: &crate::host::HostList) {
    if !on() {
        return;
    }
    let key = std::ptr::from_ref(list) as usize;
    let leftover = active()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key)
        .unwrap_or_default();
    for (old_heap, old_at, old_idx) in leftover {
        UNCLOSED_AUTO.fetch_add(1, Relaxed);
        crate::query_guard::cut(old_heap.0.as_raw() as usize, old_idx);
        // SAFETY: still-open list closing now.
        unsafe {
            list.list
                .EndQuery(&old_heap.0, D3D12_QUERY_TYPE_OCCLUSION, old_idx)
        };
        ended_indices().entry(old_at).or_default().insert(old_idx);
    }
}

/// Resolves `count` occlusion queries via the host GPU into a pooled readback
/// buffer and lands the exact `u64` sample counts into `dst` when `list`
/// finishes on the GPU. Returns `true` if handled.
#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve(
    list: &crate::host::HostList,
    list_kind: u32,
    heap: crate::object::This,
    kind: u32,
    first: u32,
    count: u32,
    dst: *mut u8,
) -> bool {
    if !on() || kind != 0 || list_kind != 0 || count == 0 || dst.is_null() {
        return false;
    }
    let Some((host_heap, heap_count)) = crate::query::host_occlusion_heap(heap) else {
        return false;
    };
    if first.saturating_add(count) > heap_count {
        return false;
    }
    let bytes = usize::try_from(u64::from(count) * 8).ok().unwrap_or(0);
    if bytes == 0 {
        return false;
    }
    let Some((rb, cap)) = take_readback(bytes as u64) else {
        return false;
    };
    // SAFETY: open direct list, live query heap, readback buffer >= bytes.
    unsafe {
        list.list
            .ResolveQueryData(&host_heap, D3D12_QUERY_TYPE_OCCLUSION, first, count, &rb, 0);
    }
    let unknown = if strict() { never_ended(host_heap.as_raw() as usize, first, count) } else { Vec::new() };
    crate::shadow::lazy_pin_range(dst as usize, bytes);
    if crate::shadow::find(dst as u64, bytes as u64).is_some() {
        RESOLVED_IN_SHADOW.fetch_add(1, Relaxed);
    }
    RESOLVED_CALLS.fetch_add(1, Relaxed);
    let cut = crate::query_guard::take_cut(host_heap.as_raw() as usize, first, count);
    let dst_addr = dst as usize;
    let holder = Mutex::new(Some(SendBuf(rb, cap)));
    list.defer_after(move || {
        let Some(SendBuf(buf, cap)) = holder.lock().unwrap_or_else(|e| e.into_inner()).take()
        else {
            return;
        };
        let mut ptr = std::ptr::null_mut();
        let range = D3D12_RANGE {
            Begin: 0,
            End: bytes,
        };
        // SAFETY: list has finished on the GPU; readback buffer holds `bytes` of u64 counts.
        unsafe {
            if buf.Map(0, Some(&range), Some(&mut ptr)).is_ok() && !ptr.is_null() {
                let mut src = std::slice::from_raw_parts(ptr.cast::<u64>(), count as usize).to_vec();
                fill_never_ended(&mut src, &unknown);
                let mut zero = 0u64;
                let mut nonzero = 0u64;
                let mut hi = 0u64;
                for &v in &src {
                    if v == 0 {
                        zero += 1;
                    } else {
                        nonzero += 1;
                        if v > hi {
                            hi = v;
                        }
                    }
                }
                // (`crate::query_guard`) What the title culls on.
                let mut counts = src.to_vec();
                crate::query_guard::apply(&mut counts, &cut);
                std::ptr::copy_nonoverlapping(counts.as_ptr().cast::<u8>(), dst_addr as *mut u8, bytes);
                let empty = D3D12_RANGE { Begin: 0, End: 0 };
                buf.Unmap(0, Some(&empty));
                RESOLVED_QUERIES.fetch_add(u64::from(count), Relaxed);
                RESOLVED_ZERO.fetch_add(zero, Relaxed);
                RESOLVED_NONZERO.fetch_add(nonzero, Relaxed);
                MAX_SAMPLES.fetch_max(hi, Relaxed);
            }
        }
        return_readback(buf, cap);
    });
    true
}

/// Periodic status line when `VICTORY_REAL_OCCLUSION_QUERIES=1`.
pub(crate) fn log() {
    if !on() {
        return;
    }
    let q = RESOLVED_QUERIES.load(Relaxed);
    let z = RESOLVED_ZERO.load(Relaxed);
    let nz = RESOLVED_NONZERO.load(Relaxed);
    let pct_occluded = if q > 0 {
        100.0 * z as f64 / q as f64
    } else {
        0.0
    };
    tracing::info!(
        "real occlusion queries (VICTORY_REAL_OCCLUSION_QUERIES=1): heaps={} begun={} ended={} unclosed={} unmatched={} resolves={} queries={} occluded={} ({pct_occluded:.1}%) visible={} max_samples={} in_shadow={} pool(hits={} misses={}); {}",
        HEAPS_CREATED.load(Relaxed),
        BEGUN.load(Relaxed),
        ENDED.load(Relaxed),
        UNCLOSED_AUTO.load(Relaxed),
        UNMATCHED_END.load(Relaxed),
        RESOLVED_CALLS.load(Relaxed),
        q,
        z,
        nz,
        MAX_SAMPLES.load(Relaxed),
        RESOLVED_IN_SHADOW.load(Relaxed),
        POOL_HITS.load(Relaxed),
        POOL_MISSES.load(Relaxed),
        crate::query_guard::line(),
    );
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Graphics::Direct3D::{
        D3D_FEATURE_LEVEL_12_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_D32_FLOAT, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIFactory4,
    };
    use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

    fn test_device() -> Option<ID3D12Device> {
        // SAFETY: standard D3D12 WARP device creation for unit tests.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
            let warp: windows::Win32::Graphics::Dxgi::IDXGIAdapter1 = factory.EnumWarpAdapter().ok()?;
            let mut dev: Option<ID3D12Device> = None;
            crate::no_card::D3D12CreateDevice(&warp, D3D_FEATURE_LEVEL_12_0, &mut dev).ok()?;
            dev
        }
    }

    #[test]
    fn host_occlusion_query_distinguishes_visible_and_occluded_draws() {
        let Some(dev) = test_device() else {
            return;
        };
        // SAFETY: self-contained WARP D3D12 smoke test of OCCLUSION query heap + resolve.
        unsafe {
            let queue: ID3D12CommandQueue = dev
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .unwrap();
            let alloc: ID3D12CommandAllocator = dev
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .unwrap();
            let list: ID3D12GraphicsCommandList = dev
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
                .unwrap();

            let mut qheap: Option<ID3D12QueryHeap> = None;
            dev.CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC {
                    Type: D3D12_QUERY_HEAP_TYPE_OCCLUSION,
                    Count: 4,
                    NodeMask: 0,
                },
                &mut qheap,
            )
            .unwrap();
            let qheap = qheap.unwrap();

            let mut rb: Option<ID3D12Resource> = None;
            dev.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_READBACK,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: 256,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut rb,
            )
            .unwrap();
            let rb = rb.unwrap();

            // Empty occlusion query (no draws between BeginQuery and EndQuery) must resolve to 0.
            let _ = (D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, DXGI_FORMAT_D32_FLOAT);
            list.BeginQuery(&qheap, D3D12_QUERY_TYPE_OCCLUSION, 0);
            list.EndQuery(&qheap, D3D12_QUERY_TYPE_OCCLUSION, 0);
            list.BeginQuery(&qheap, D3D12_QUERY_TYPE_OCCLUSION, 1);
            list.EndQuery(&qheap, D3D12_QUERY_TYPE_OCCLUSION, 1);
            list.ResolveQueryData(&qheap, D3D12_QUERY_TYPE_OCCLUSION, 0, 2, &rb, 0);
            list.Close().unwrap();

            let cl: ID3D12CommandList = windows::core::Interface::cast(&list).unwrap();
            queue.ExecuteCommandLists(&[Some(cl)]);
            let fence: ID3D12Fence = dev.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let ev: HANDLE = CreateEventW(None, false, false, None).unwrap();
            queue.Signal(&fence, 1).unwrap();
            fence.SetEventOnCompletion(1, ev).unwrap();
            WaitForSingleObject(ev, INFINITE);

            let mut ptr = std::ptr::null_mut();
            rb.Map(0, Some(&D3D12_RANGE { Begin: 0, End: 16 }), Some(&mut ptr))
                .unwrap();
            let got = std::slice::from_raw_parts(ptr.cast::<u64>(), 2);
            assert_eq!(
                got,
                &[0, 0],
                "empty occlusion queries must report 0 passed samples"
            );
            rb.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
        }
    }

    /// (auditfix #506) Strict, a begin ends only the same query; off, every open one (as
    /// before). A resolve fills indices never ended with the visible count.
    #[test]
    fn overlapping_queries_stay_open_and_unended_ones_read_visible() {
        let open = [(1, 0), (1, 1), (2, 0)];
        assert_eq!(ended_by_begin(&open, 1, 2, true), Vec::<usize>::new());
        assert_eq!(ended_by_begin(&open, 1, 1, true), vec![1]);
        assert_eq!(ended_by_begin(&open, 1, 2, false), vec![0, 1, 2]);
        let heap = 0x5150_0000;
        ended_indices().entry(heap).or_default().extend([4, 6]);
        assert_eq!(never_ended(heap, 4, 4), vec![1, 3]);
        let mut counts = vec![7, 0xdead, 0, 0xbeef];
        fill_never_ended(&mut counts, &never_ended(heap, 4, 4));
        assert_eq!(counts, [7, VISIBLE, 0, VISIBLE]);
        victory_core::settings::check_live("VICTORY_REAL_OCCLUSION_STRICT", "1", strict, false, true);
    }

    #[test]
    fn readback_capacity_rounds_to_4k() {
        assert_eq!(readback_cap(8), 4096);
        assert_eq!(readback_cap(256), 4096);
        assert_eq!(readback_cap(4096), 4096);
        assert_eq!(readback_cap(4104), 8192);
    }
}
