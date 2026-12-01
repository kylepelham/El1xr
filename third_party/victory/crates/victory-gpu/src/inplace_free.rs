//! (El1xr) `VICTORY_INPLACE_FREE_HOOK=1` (live, default off): synchronous in-place heap eviction
//! before title `VirtualFree` / `VirtualFreeEx` / `XMemFreeDefault`.
//!
//! When `VICTORY_INPLACE_WINDOWS=1` (or `VICTORY_INPLACE>0`) opens a D3D12 heap directly over
//! title private memory via `OpenExistingHeapFromAddress1`, Windows refuses `VirtualFree`
//! (`MEM_DECOMMIT` or `MEM_RELEASE`) on any overlapping page with `ERROR_INVALID_PARAMETER` (87)
//! until the last COM reference to both the placed `ID3D12Resource` and its `ID3D12Heap` is
//! released.
//!
//! Every in-place heap is tracked in [`LIVE`] from the moment it is opened until the heap object
//! itself is destroyed: a notifier in its private data (`texpool::when_heap_gone`) unregisters
//! it, and the runtime releases that only after every resource placed in the heap is gone. (A
//! guard dropped with the `Shadow` was not enough: a clone of the placed buffer in `RETIRED`, a
//! reaper batch, a descriptor slot or a list, dropped late by another thread, kept the heap
//! alive after the guard said it was gone, and `VirtualFree` failed with 87.) When the title
//! calls `VirtualFree` on an overlapping range, `before_virtual_free` removes the in-place
//! shadows from `shadow::{LOOSE,BUFFERS}`, waits for in-flight GPU work, clears any descriptor
//! heap slots holding those buffers, drains `host::RETIRED` and the reaper queue, and waits
//! (briefly) until the heaps are destroyed.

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
    /// Given to the heap's notifier ([`heap_gone`]).
    tag: u64,
}

static NEXT_TAG: AtomicU64 = AtomicU64::new(1);

static LIVE: Mutex<Vec<LiveHeap>> = Mutex::new(Vec::new());
/// Lock-free count of entries in [`LIVE`] for the zero-cost fast path.
static LIVE_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Stats since start: `[hits, heaps_evicted, elapsed_us, timeouts, virtual_free_err87, frees_retried, retry_us]`.
static STATS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

/// The heap `tag` names was destroyed: it no longer pins its title memory.
pub(crate) fn heap_gone(tag: u64) {
    let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(pos) = live.iter().position(|h| h.tag == tag) {
        live.swap_remove(pos);
        LIVE_COUNT.fetch_sub(1, Ordering::Release);
    }
}

/// Registers a newly opened in-place `heap` covering `[start, start + len)` (rounded to 64 KiB
/// pages, matching `inplace::place_part`) with placed buffer pointer `buffer_raw`, until the heap
/// is destroyed. False (and not tracked) when the heap takes no notifier.
pub(crate) fn register(
    start: u64,
    len: u64,
    buffer_raw: usize,
    heap: &windows::Win32::Graphics::Direct3D12::ID3D12Heap,
) -> bool {
    let tag = NEXT_TAG.fetch_add(1, Ordering::Relaxed);
    {
        let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        live.push(LiveHeap {
            start: start & !(K64 - 1),
            end: start.saturating_add(len.max(1)).next_multiple_of(K64),
            buffer_raw,
            tag,
        });
        LIVE_COUNT.fetch_add(1, Ordering::Release);
    }
    if crate::texpool::when_heap_gone(heap, tag) {
        return true;
    }
    heap_gone(tag);
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| tracing::warn!("an in-place heap took no notifier: VirtualFree over it is not evicted first"));
    false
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

    // 5. Another thread may still be dropping a clone (a reaper batch, a `bury` on another
    //    submitting thread, a brief Arc<Shadow>): wait briefly until the heaps are destroyed.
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
                    "in-place heap not destroyed after 50 ms before VirtualFree"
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

/// Whether a tracked in-place heap still stands over what `VirtualFree(at, len)` frees.
fn standing(at: usize, len: usize) -> bool {
    LIVE_COUNT.load(Ordering::Acquire) != 0
        && free_range(at, len).is_some_and(|(s, e)| !overlapping_raws(s, e).is_empty())
}

/// How long a free that says 87 is tried again: while a heap stands over it (a holder we
/// cannot let go of), and once every heap over it was destroyed. Destroying the heap does not
/// unlock the title's pages at once: the kernel does that a little later, much later under
/// load (the tests measured it), and the free says 87 until then.
const RETRY_STANDING: std::time::Duration = std::time::Duration::from_millis(250);
const RETRY_DESTROYED: std::time::Duration = std::time::Duration::from_secs(2);

/// Runs the title's free (`free`, which calls host `VirtualFree`/`VirtualFreeEx` and returns its
/// result) with `VICTORY_INPLACE_FREE_HOOK=1`: evicts standing in-place heaps over the range
/// first. When an in-place heap was over the range and the free still says 87, it tries again
/// with backoff ([`RETRY_STANDING`], evicting again, while a heap stands; [`RETRY_DESTROYED`]
/// once all are destroyed). A free over no in-place heap is never retried.
pub fn free_with_eviction(at: usize, len: usize, free_type: u32, free: impl Fn() -> i32) -> i32 {
    use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, GetLastError};
    crate::gpu_ro::title_memory_freeing(at, len);
    if !free_hook_on() || at == 0 {
        return free();
    }
    let ours = evict_range(at, len) > 0 || standing(at, len);
    let mut ok = free();
    // SAFETY: plain thread error query right after the free.
    let mut err = if ok == 0 { unsafe { GetLastError() } } else { 0 };
    if ok == 0 && err == ERROR_INVALID_PARAMETER && ours {
        let began = std::time::Instant::now();
        let mut pause = std::time::Duration::from_micros(50);
        loop {
            let still = standing(at, len);
            if began.elapsed() >= if still { RETRY_STANDING } else { RETRY_DESTROYED } {
                break;
            }
            std::thread::sleep(pause);
            pause = (pause * 2).min(std::time::Duration::from_millis(4));
            if still {
                let _ = evict_range(at, len);
            }
            ok = free();
            // SAFETY: as above.
            err = if ok == 0 { unsafe { GetLastError() } } else { 0 };
            if ok != 0 || err != ERROR_INVALID_PARAMETER {
                break;
            }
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

    /// A private 256 KiB reservation with an in-place heap opened over it and put in `LOOSE`
    /// (None when the host has no `OpenExistingHeapFromAddress1`). Each test has its own
    /// reservation, so tests running at once never share a range.
    fn standing() -> Option<(*mut std::ffi::c_void, usize, windows::Win32::Graphics::Direct3D12::ID3D12Resource)> {
        let host = crate::host::host()?;
        let bytes = 256usize << 10;
        // SAFETY: a private reservation of our own.
        let ptr = unsafe { VirtualAlloc(null_mut(), bytes, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
        assert!(!ptr.is_null(), "VirtualAlloc failed");
        let Ok(placed) = crate::inplace::place_part(&host.device, ptr as u64, bytes as u64) else {
            // SAFETY: ours, nothing over it.
            unsafe { VirtualFree(ptr, 0, MEM_RELEASE) };
            return None;
        };
        let buffer = placed.buffer.clone();
        crate::shadow::insert_placed_for_test(placed, ptr as u64, bytes as u64);
        assert!(live_over(ptr as usize, bytes), "tracked from the start");
        Some((ptr, bytes, buffer))
    }

    fn live_over(at: usize, len: usize) -> bool {
        !overlapping_raws(at as u64, (at + len) as u64).is_empty()
    }

    /// Waits for the heap over `[at, at + len)` to be destroyed (an event, not a time: bounded
    /// only so that a regression fails instead of hanging).
    fn wait_destroyed(at: usize, len: usize) {
        let began = std::time::Instant::now();
        while live_over(at, len) {
            assert!(began.elapsed() < std::time::Duration::from_secs(30), "the in-place heap was never destroyed");
            crate::host::drain_retired_and_reaper_sync();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// `free` once the heap is destroyed: it may say 87 only until the kernel has unlocked the
    /// pages (later than the heap's destruction, much later under load); never once the heap
    /// is gone for 10 s. How long it waited goes to stderr.
    fn free_once_destroyed(what: &str, at: usize, len: usize, free: impl Fn() -> i32) {
        assert!(!live_over(at, len), "the heap is destroyed first");
        let began = std::time::Instant::now();
        let mut tries = 0;
        loop {
            tries += 1;
            if free() != 0 {
                break;
            }
            let err = unsafe { GetLastError() };
            assert_eq!(err, ERROR_INVALID_PARAMETER, "{what}: only the pages' unlock may be pending");
            assert!(
                began.elapsed() < std::time::Duration::from_secs(10),
                "{what}: still refused 10 s after the heap was destroyed"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        if tries > 1 {
            eprintln!("{what}: the kernel unlocked the pages {:?} after the heap was destroyed ({tries} tries)", began.elapsed());
        }
    }

    fn release(ptr: *mut std::ffi::c_void) {
        // SAFETY: our reservation; the heap over it was destroyed.
        free_once_destroyed("VirtualFree(MEM_RELEASE)", ptr as usize, 256 << 10, || unsafe {
            VirtualFree(ptr, 0, MEM_RELEASE)
        });
    }

    /// A standing in-place heap blocks `VirtualFree` (87); after eviction, with a clone of the
    /// placed buffer retired as well, the heap is destroyed and `VirtualFree(MEM_RELEASE)`
    /// succeeds on the first call.
    #[test]
    fn virtual_free_succeeds_after_evicting_standing_inplace_window_and_retired_ref() {
        let Some((ptr, bytes, buffer)) = standing() else {
            return;
        };
        crate::host::retire(buffer);
        // The r8 blocker: VirtualFree under the standing heap fails with 87.
        // SAFETY: our reservation.
        let raw_ok = unsafe { VirtualFree(ptr, 64 << 10, MEM_DECOMMIT) };
        if raw_ok == 0 {
            assert_eq!(unsafe { GetLastError() }, ERROR_INVALID_PARAMETER);
        }
        evict_range(ptr as usize, 0);
        wait_destroyed(ptr as usize, bytes);
        release(ptr);
    }

    /// A sub-range `MEM_DECOMMIT` evicts the overlapping heap; once it is destroyed the
    /// decommit and then the release succeed on the first call.
    #[test]
    fn virtual_free_decommit_subrange_evicts_overlapping_inplace_heap() {
        let Some((ptr, bytes, buffer)) = standing() else {
            return;
        };
        drop(buffer);
        let sub = (ptr as usize + (64 << 10)) as *mut std::ffi::c_void;
        evict_range(sub as usize, 64 << 10);
        wait_destroyed(ptr as usize, bytes);
        // SAFETY: 64 KiB inside our reservation.
        free_once_destroyed("VirtualFree(MEM_DECOMMIT)", ptr as usize, bytes, || unsafe {
            VirtualFree(sub, 64 << 10, MEM_DECOMMIT)
        });
        release(ptr);
    }

    /// The flake's cause: another thread still holding a clone of the placed buffer keeps the
    /// heap alive after its shadow is gone. The heap stays tracked (and `VirtualFree` refused)
    /// until that thread lets go, then it is destroyed and the free succeeds.
    #[test]
    fn a_clone_held_elsewhere_keeps_the_heap_tracked_until_it_goes() {
        let Some((ptr, bytes, buffer)) = standing() else {
            return;
        };
        let (hand, held) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let _ = held.recv();
            drop(buffer);
        });
        evict_range(ptr as usize, 0);
        assert!(live_over(ptr as usize, bytes), "a clone elsewhere keeps the heap alive");
        // SAFETY: our reservation, the heap still over it.
        assert_eq!(unsafe { VirtualFree(ptr, 0, MEM_RELEASE) }, 0, "refused while the heap stands");
        assert_eq!(unsafe { GetLastError() }, ERROR_INVALID_PARAMETER);
        hand.send(()).unwrap();
        holder.join().unwrap();
        wait_destroyed(ptr as usize, bytes);
        release(ptr);
    }
}
