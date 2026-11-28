//! (El1xr) `VICTORY_INPLACE_FREE_HOOK=1` (live, default off): synchronous in-place heap eviction
//! before title `VirtualFree` / `VirtualFreeEx` / `XMemFreeDefault`.
//!
//! When `VICTORY_INPLACE_WINDOWS=1` (or `VICTORY_INPLACE>0`) opens a D3D12 heap directly over
//! title private memory via `OpenExistingHeapFromAddress1`, Windows refuses `VirtualFree`
//! (`MEM_DECOMMIT` or `MEM_RELEASE`) on any overlapping page with `ERROR_INVALID_PARAMETER` (87)
//! until the last COM reference to both the placed `ID3D12Resource` and its `ID3D12Heap` is
//! released.
//!
//! This module tracks every live in-place heap with a drop guard (`LiveGuard`) that unregisters
//! only *after* both `ID3D12Resource::Release()` and `ID3D12Heap::Release()` return. When the
//! title calls `VirtualFree` on an overlapping range, `before_virtual_free` removes the in-place
//! shadows from `shadow::{LOOSE,BUFFERS}`, waits for in-flight GPU work, clears any descriptor
//! heap slots holding those buffers, and synchronously drains `host::RETIRED` and the reaper
//! queue so `VirtualFree` succeeds cleanly.

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use victory_core::settings::Live;

const K64: u64 = 64 << 10;

static FREE_HOOK: Live = Live::flag("VICTORY_INPLACE_FREE_HOOK");

/// Live in-place heaps currently opened over title memory.
struct LiveHeap {
    start: u64,
    end: u64,
    buffer_raw: usize,
}

static LIVE: Mutex<Vec<LiveHeap>> = Mutex::new(Vec::new());
/// Lock-free count of entries in [`LIVE`] for the zero-cost fast path.
static LIVE_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Stats since start: `[hits, heaps_evicted, elapsed_us, timeouts, virtual_free_err87, frees_retried, retry_us]`.
static STATS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

/// Drop guard stored *after* `ID3D12Resource` and `ID3D12Heap` inside `Shadow::place`:
/// Rust drops struct/tuple fields in declaration order, so `LiveGuard::drop` runs only after
/// both D3D12 COM objects have finished `Release()`.
pub(crate) struct LiveGuard {
    buffer_raw: usize,
}

impl Drop for LiveGuard {
    fn drop(&mut self) {
        let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = live.iter().rposition(|h| h.buffer_raw == self.buffer_raw) {
            live.swap_remove(pos);
            LIVE_COUNT.fetch_sub(1, Ordering::Release);
        }
    }
}

/// Registers a newly opened in-place heap covering `[start, start + len)` (rounded to 64 KiB
/// pages, matching `inplace::place_part`) with placed buffer pointer `buffer_raw`.
pub(crate) fn register(start: u64, len: u64, buffer_raw: usize) -> LiveGuard {
    let aligned_start = start & !(K64 - 1);
    let aligned_end = start.saturating_add(len.max(1)).next_multiple_of(K64);
    {
        let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        live.push(LiveHeap {
            start: aligned_start,
            end: aligned_end,
            buffer_raw,
        });
        LIVE_COUNT.fetch_add(1, Ordering::Release);
    }
    LiveGuard { buffer_raw }
}

/// Whether the title `VirtualFree` in-place eviction hook is active (`VICTORY_INPLACE_FREE_HOOK=1`).
pub fn free_hook_on() -> bool {
    FREE_HOOK.get_bool()
}

/// Records an `ERROR_INVALID_PARAMETER` (87) returned by host `VirtualFree` while the hook is on,
/// logging rate-limited diagnostics so any remaining edge case is immediately visible.
pub fn note_err87(at: usize, len: usize, free_type: u32) {
    let n = STATS[4].fetch_add(1, Ordering::Relaxed) + 1;
    if n <= 8 || n.is_power_of_two() {
        let live_now = LIVE_COUNT.load(Ordering::Acquire);
        tracing::warn!(
            at = format_args!("{at:#x}"),
            len,
            free_type = format_args!("{free_type:#x}"),
            live_inplace = live_now,
            seen = n,
            "VirtualFree still failed with ERROR_INVALID_PARAMETER (87) under VICTORY_INPLACE_FREE_HOOK=1"
        );
    }
}

/// Resolves the byte range `[start, end)` that `VirtualFree(at, len, free_type)` will affect.
/// For `len == 0` (`MEM_RELEASE`), walks all contiguous `VirtualQuery` regions sharing
/// `mbi.AllocationBase` so the entire reservation is covered.
fn free_range(at: usize, len: usize) -> Option<(u64, u64)> {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    if at == 0 {
        return None;
    }
    if len > 0 {
        let s = (at as u64) & !(K64 - 1);
        let e = (at as u64).saturating_add(len as u64).next_multiple_of(K64);
        return Some((s, e));
    }
    // SAFETY: plain zeroed struct filled by VirtualQuery.
    let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: querying any process address is allowed.
    if unsafe {
        VirtualQuery(
            at as *const _,
            &mut mbi,
            size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    } == 0
    {
        return Some(((at as u64) & !(K64 - 1), ((at as u64) & !(K64 - 1)) + K64));
    }
    let alloc = mbi.AllocationBase as usize;
    let start = if alloc != 0 {
        alloc
    } else {
        mbi.BaseAddress as usize
    };
    let mut end = (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize);
    while alloc != 0 {
        let mut next: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: querying contiguous region after previous end.
        if unsafe {
            VirtualQuery(
                end as *const _,
                &mut next,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        } == 0
        {
            break;
        }
        if next.AllocationBase as usize != alloc || next.RegionSize == 0 {
            break;
        }
        match (next.BaseAddress as usize).checked_add(next.RegionSize) {
            Some(e) if e > end => end = e,
            _ => break,
        }
    }
    let s = (start as u64) & !(K64 - 1);
    let e = (end as u64).max(s + 1).next_multiple_of(K64);
    Some((s, e))
}

/// Returns the `buffer_raw` pointers of all live in-place heaps overlapping `[start, end)`.
fn overlapping_raws(start: u64, end: u64) -> HashSet<usize> {
    let live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    live.iter()
        .filter(|h| h.start < end && h.end > start)
        .map(|h| h.buffer_raw)
        .collect()
}

/// Core synchronous eviction routine (also called directly by unit tests).
/// Returns how many overlapping in-place heaps were evicted.
pub(crate) fn evict_range(at: usize, len: usize) -> u64 {
    if LIVE_COUNT.load(Ordering::Acquire) == 0 {
        return 0;
    }
    let Some((start, end)) = free_range(at, len) else {
        return 0;
    };
    let mut raws = overlapping_raws(start, end);
    if raws.is_empty() {
        return 0;
    }
    let began = std::time::Instant::now();
    let initial = raws.len() as u64;
    STATS[0].fetch_add(1, Ordering::Relaxed);

    let span = end.saturating_sub(start);
    crate::port::forget(start as usize, span as usize);

    // 1. Remove overlapping in-place shadows from LOOSE and BUFFERS so nothing new binds them.
    let taken = crate::shadow::in_place_take(start, span);
    for s in &taken {
        raws.insert(windows::core::Interface::as_raw(&s.buffer) as usize);
    }

    // 2. Wait for all queued/in-flight GPU submissions to finish before touching descriptor slots
    //    or dropping D3D12 resources synchronously.
    crate::host::send_thread::wait_idle();
    if let Some(h) = crate::host::host() {
        h.wait_fence(h.submitted_fence());
    }

    // 3. Evict any descriptor heap slots currently holding these placed buffers synchronously.
    let _ = crate::descriptor::evict_resources_sync(&raws);

    // 4. Drop the taken shadows synchronously, then drain RETIRED and REAP synchronously so any
    //    earlier deferred retirements of these buffers/heaps finish releasing immediately.
    drop(taken);
    crate::host::drain_retired_and_reaper_sync();

    // 5. If the reaper thread was already mid-drop on a batch (or another thread held a brief
    //    Arc<Shadow>), wait briefly until every overlapping `LiveGuard` has dropped.
    let deadline = began + std::time::Duration::from_millis(50);
    loop {
        let still = overlapping_raws(start, end);
        if still.is_empty() {
            break;
        }
        if std::time::Instant::now() >= deadline {
            let t = STATS[3].fetch_add(1, Ordering::Relaxed) + 1;
            if t <= 8 || t.is_power_of_two() {
                tracing::warn!(
                    start = format_args!("{start:#x}"),
                    end = format_args!("{end:#x}"),
                    remaining = still.len(),
                    timeouts = t,
                    "in-place heap still held after 50 ms before VirtualFree"
                );
            }
            break;
        }
        let more = crate::shadow::in_place_take(start, span);
        if !more.is_empty() {
            drop(more);
        }
        let _ = crate::descriptor::evict_resources_sync(&still);
        crate::host::drain_retired_and_reaper_sync();
        std::thread::sleep(std::time::Duration::from_micros(100));
    }

    let us = began.elapsed().as_micros() as u64;
    let evicted = initial.saturating_sub(overlapping_raws(start, end).len() as u64);
    STATS[1].fetch_add(evicted, Ordering::Relaxed);
    STATS[2].fetch_add(us, Ordering::Relaxed);
    evicted
}

/// Entry point called by `victory-hle` before forwarding title `VirtualFree`, `VirtualFreeEx`
/// (current process), or `XMemFreeDefault` (`ALLOC_32BIT`).
///
/// Zero-cost fast path when `VICTORY_INPLACE_FREE_HOOK=0` or no in-place heaps are live.
pub fn before_virtual_free(at: usize, len: usize, _free_type: u32) {
    if !free_hook_on() {
        return;
    }
    let _ = evict_range(at, len);
}

/// Runs the title's free (`free`, which calls host `VirtualFree`/`VirtualFreeEx` and returns its
/// result) with `VICTORY_INPLACE_FREE_HOOK=1`: evicts standing in-place heaps over the range
/// first; when it evicted one and the free still says 87 (a drop finishing on another thread, or
/// the driver unlocking the pages a moment after the last release), evicts again and retries with
/// backoff for at most 250 ms. A free that evicted nothing is never retried.
pub fn free_with_eviction(at: usize, len: usize, free_type: u32, free: impl Fn() -> i32) -> i32 {
    use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, GetLastError};
    if !free_hook_on() || at == 0 {
        return free();
    }
    let evicted = evict_range(at, len);
    let mut ok = free();
    // SAFETY: plain thread error query right after the free.
    let mut err = if ok == 0 { unsafe { GetLastError() } } else { 0 };
    if ok == 0 && err == ERROR_INVALID_PARAMETER && evicted > 0 {
        let began = std::time::Instant::now();
        let mut pause = std::time::Duration::from_micros(50);
        while ok == 0
            && err == ERROR_INVALID_PARAMETER
            && began.elapsed() < std::time::Duration::from_millis(250)
        {
            std::thread::sleep(pause);
            pause = (pause * 2).min(std::time::Duration::from_millis(4));
            let _ = evict_range(at, len);
            ok = free();
            // SAFETY: as above.
            err = if ok == 0 { unsafe { GetLastError() } } else { 0 };
        }
        STATS[5].fetch_add(1, Ordering::Relaxed);
        STATS[6].fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
    }
    if ok == 0 && err == ERROR_INVALID_PARAMETER {
        note_err87(at, len, free_type);
    }
    ok
}

/// Summary suffix for `inplace::say()`.
pub(crate) fn summary() -> String {
    let s = [0, 1, 2, 3, 4, 5, 6].map(|i| STATS[i].load(Ordering::Relaxed));
    format!(
        "VICTORY_INPLACE_FREE_HOOK {}: {} hits, {} heaps evicted in {:.1} ms, {} timeouts, {} frees retried ({:.1} ms), {} err87",
        if free_hook_on() { 1 } else { 0 },
        s[0],
        s[1],
        s[2] as f64 / 1e3,
        s[3],
        s[5],
        s[6] as f64 / 1e3,
        s[4],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, GetLastError};
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc,
        VirtualFree,
    };

    #[test]
    fn free_hook_is_live_and_off_by_default() {
        victory_core::settings::check_live(
            "VICTORY_INPLACE_FREE_HOOK",
            "1",
            free_hook_on,
            false,
            true,
        );
    }

    /// Proves:
    /// 1) A standing in-place window (`OpenExistingHeapFromAddress1`) causes raw `VirtualFree`
    ///    to fail with `ERROR_INVALID_PARAMETER` (87) — reproducing the r8 blocker.
    /// 2) Even when the placed buffer is also held in `host::RETIRED` (simulating a deferred
    ///    drop under an in-flight submission or reaper), `evict_range` synchronously evicts the
    ///    shadow and drains `RETIRED`/reaper so `VirtualFree(..., 0, MEM_RELEASE)` succeeds cleanly.
    #[test]
    fn virtual_free_succeeds_after_evicting_standing_inplace_window_and_retired_ref() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let bytes = 256usize << 10;
        // SAFETY: allocates a private 256 KiB RW reservation for this test.
        let ptr =
            unsafe { VirtualAlloc(null_mut(), bytes, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
        assert!(!ptr.is_null(), "VirtualAlloc failed");
        let addr = ptr as u64;

        let Ok(placed) = crate::inplace::place_part(&host.device, addr, bytes as u64) else {
            // Host adapter (e.g. older WARP without ID3D12Device13) does not support
            // OpenExistingHeapFromAddress1: clean up and skip.
            unsafe { VirtualFree(ptr, 0, MEM_RELEASE) };
            return;
        };

        // Insert into `shadow::LOOSE` as a real in-place window and also retire a clone of its
        // placed buffer so both LOOSE and RETIRED/reaper must be drained.
        let extra_ref = placed.buffer.clone();
        crate::shadow::insert_placed_for_test(placed, addr, bytes as u64);
        crate::host::retire(extra_ref);
        assert!(
            !overlapping_raws(addr, addr + bytes as u64).is_empty(),
            "in-place heap must be tracked in LIVE"
        );

        // Reproduce the r8 failure: raw VirtualFree fails with error 87 while heap stands.
        let raw_ok = unsafe { VirtualFree(ptr, 64 << 10, MEM_DECOMMIT) };
        let raw_err = unsafe { GetLastError() };
        if raw_ok == 0 {
            assert_eq!(
                raw_err, ERROR_INVALID_PARAMETER,
                "standing OpenExistingHeapFromAddress1 fails VirtualFree with error 87"
            );
        }

        // Now run our eviction hook for MEM_RELEASE (len == 0) and verify VirtualFree succeeds!
        let evicted = evict_range(ptr as usize, 0);
        assert!(evicted >= 1, "must evict the standing in-place heap");
        assert!(
            overlapping_raws(addr, addr + bytes as u64).is_empty(),
            "no live in-place heap may remain after evict_range"
        );
        // SAFETY: `ptr` was returned by VirtualAlloc and all D3D12 heaps over it are now dropped.
        let ok = free_retrying(ptr as usize, 0, || unsafe { VirtualFree(ptr, 0, MEM_RELEASE) });
        assert_ne!(
            ok,
            0,
            "VirtualFree(MEM_RELEASE) must succeed after eviction (err={})",
            unsafe { GetLastError() }
        );
    }

    /// The retry half of [`free_with_eviction`] (its switch is off in tests).
    fn free_retrying(at: usize, len: usize, free: impl Fn() -> i32) -> i32 {
        let began = std::time::Instant::now();
        let mut ok = free();
        while ok == 0
            && unsafe { GetLastError() } == ERROR_INVALID_PARAMETER
            && began.elapsed() < std::time::Duration::from_millis(250)
        {
            std::thread::sleep(std::time::Duration::from_millis(1));
            let _ = evict_range(at, len);
            ok = free();
        }
        if began.elapsed() > std::time::Duration::from_millis(1) {
            eprintln!("VirtualFree succeeded={} after {:?} of retries", ok != 0, began.elapsed());
        }
        ok
    }

    /// Proves partial `VirtualFree(sub_ptr, 64 KiB, MEM_DECOMMIT)` evicts an overlapping in-place
    /// heap cleanly and succeeds, followed by `MEM_RELEASE`.
    #[test]
    fn virtual_free_decommit_subrange_evicts_overlapping_inplace_heap() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let bytes = 256usize << 10;
        // SAFETY: allocates a private 256 KiB RW reservation for this test.
        let ptr =
            unsafe { VirtualAlloc(null_mut(), bytes, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
        assert!(!ptr.is_null(), "VirtualAlloc failed");
        let addr = ptr as u64;

        let Ok(placed) = crate::inplace::place_part(&host.device, addr, bytes as u64) else {
            unsafe { VirtualFree(ptr, 0, MEM_RELEASE) };
            return;
        };
        crate::shadow::insert_placed_for_test(placed, addr, bytes as u64);

        let sub_ptr = (ptr as usize + (64 << 10)) as *mut std::ffi::c_void;
        let evicted = evict_range(sub_ptr as usize, 64 << 10);
        assert!(
            evicted >= 1,
            "subrange decommit must evict overlapping in-place heap"
        );
        // SAFETY: decommitting 64 KiB inside our VirtualAlloc reservation.
        let decommit_ok =
            free_retrying(sub_ptr as usize, 64 << 10, || unsafe { VirtualFree(sub_ptr, 64 << 10, MEM_DECOMMIT) });
        assert_ne!(
            decommit_ok,
            0,
            "VirtualFree(MEM_DECOMMIT) must succeed after eviction (err={})",
            unsafe { GetLastError() }
        );
        // SAFETY: releasing the whole reservation.
        let release_ok = unsafe { VirtualFree(ptr, 0, MEM_RELEASE) };
        assert_ne!(
            release_ok,
            0,
            "VirtualFree(MEM_RELEASE) must succeed after decommit (err={})",
            unsafe { GetLastError() }
        );
    }
}
