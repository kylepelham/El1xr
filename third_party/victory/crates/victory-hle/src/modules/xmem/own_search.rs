//! (heapcap, after trustno1 issue #3765, victorious-gh) `VICTORY_XMEM_OWN_SEARCH=1`: a title
//! reservation at an address of our choice is placed by our own search of its window instead of
//! the kernel's.
//!
//! The issue's kernel dump: `VirtualAlloc2` with `MEM_ADDRESS_REQUIREMENTS` spent 27 s in
//! `MiFindEmptyAddressRange` (`RtlFindClearBitsEx`) while holding the process address-space lock;
//! the graphics kernel (`dxgmms2`, `VIDMM_RECYCLE_HEAP_MGR`) waited on that lock while holding its
//! own mutex, and every other process's GPU allocation queued behind it. The whole PC stopped
//! starting programs, with no TDR, on a second start with a warm pipeline cache (thousands of
//! pipelines made early, the driver reserving memory in our process at the same time).
//!
//! Here the window is walked with `VirtualQueryEx` (each call holds the lock only briefly) for
//! the first free aligned run that fits, from where the last one in that window ended, wrapping
//! once; the reservation is then made at that base with no address requirements, which the
//! kernel places without a search. Another thread taking the run in between: the walk goes on
//! past it, a few times; every try lost (room seen each time): the caller makes the constrained
//! call as before. A window the walk found with no run that fits is refused here
//! (`ERROR_NOT_ENOUGH_MEMORY`, a null result, as the console and Windows refuse it), never handed
//! to the constrained call: trustno1 #3787 (Lyrnc; repro rlenci99) shows that call with no run
//! that fits in a window of 1 GiB or more staying in the kernel for good, the process unkillable,
//! only a power-off clearing it. Our reservations take turns ([`SEARCHES`]) so one of ours cannot
//! take the run another has just seen. Top-down requests stay with the kernel.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex};

use windows_sys::Win32::System::Memory::{
    MEM_FREE, MEMORY_BASIC_INFORMATION, VirtualAlloc2, VirtualQueryEx,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// The host's allocation granularity: every reservation starts on it.
const GRANULE: usize = 64 << 10;
/// Reservations tried at found bases before the constrained call.
const TRIES: usize = 8;

#[cfg(test)]
thread_local! {
    /// Tests: the switch for this thread.
    pub(super) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether reservations at an address of our choice are placed by our own search.
pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = FORCED.get() {
        return on;
    }
    static ON: LazyLock<bool> =
        LazyLock::new(|| std::env::var_os("VICTORY_XMEM_OWN_SEARCH").is_some_and(|v| v == "1"));
    *ON
}

/// A run of addresses as `VirtualQueryEx` gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Region {
    pub base: usize,
    pub size: usize,
    pub free: bool,
}

/// Reservations placed by our search, those that fell back to the kernel's (room seen, every try
/// lost), those refused because the window had no run that fits, and the microseconds our walks
/// took.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// What [`reserve`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reserved {
    /// Reserved here.
    At(*mut c_void),
    /// The window has no free run that fits: refuse, never make the constrained call.
    Full,
    /// Room seen every time, every try lost to another thread: the constrained call may run.
    Lost,
}

/// Our reservations, one at a time: between the walk that saw a run and the call that takes it,
/// none of ours takes it.
static SEARCHES: Mutex<()> = Mutex::new(());

/// Counts one outcome (0 placed, 1 fell back, 2 refused full); says the totals at the 1st, 4th,
/// 16th, ... reservation and at the 1st, 2nd, 4th, ... fall-back or refusal.
fn count(k: usize, us: u64) {
    let mine = COUNTS[k].fetch_add(1, Relaxed) + 1;
    let walk_us = COUNTS[3].fetch_add(us, Relaxed) + us;
    let [placed, fell_back, refused_full] = [0, 1, 2].map(|k| COUNTS[k].load(Relaxed));
    let n = placed + fell_back + refused_full;
    let power_of_4 = n.is_power_of_two() && n.trailing_zeros() % 2 == 0;
    if power_of_4 || k != 0 && mine.is_power_of_two() {
        tracing::info!(
            placed,
            fell_back,
            refused_full,
            walk_us,
            "xmem own search (VICTORY_XMEM_OWN_SEARCH=1): title reservations placed by our search of the window, not the kernel's"
        );
    }
}

/// Where the last reservation in each window ended: the next walk starts there.
static NEXT: LazyLock<Mutex<HashMap<(usize, usize), usize>>> = LazyLock::new(Default::default);

/// The first base from `from` on (`from` at least `lowest`) of a free run in
/// [`lowest`, `highest`] that holds `size` bytes at `align`, the runs given by `query` (the run
/// holding an address); `None` if none before `highest`.
pub(super) fn find(
    mut query: impl FnMut(usize) -> Option<Region>,
    lowest: usize,
    highest: usize,
    size: usize,
    align: usize,
    from: usize,
) -> Option<usize> {
    if size == 0 || align == 0 || !align.is_power_of_two() {
        return None;
    }
    let mut at = from.max(lowest);
    while at <= highest {
        let r = query(at)?;
        let end = r.base.checked_add(r.size)?;
        if end <= at {
            return None;
        }
        if r.free {
            let start = at.max(r.base).checked_add(align - 1)? & !(align - 1);
            if let Some(last) = start.checked_add(size - 1)
                && last < end
                && last <= highest
                && start >= lowest
            {
                return Some(start);
            }
        }
        at = end;
    }
    None
}

/// [`find`] from `from`, then from `lowest` up to where the first walk began.
fn find_wrapping(
    mut query: impl FnMut(usize) -> Option<Region>,
    lowest: usize,
    highest: usize,
    size: usize,
    align: usize,
    from: usize,
) -> Option<usize> {
    find(&mut query, lowest, highest, size, align, from).or_else(|| {
        let upto = from.saturating_add(size).min(highest);
        (from > lowest)
            .then(|| find(&mut query, lowest, upto, size, align, lowest))
            .flatten()
    })
}

/// The run of addresses holding `at` in this process.
fn query(at: usize) -> Option<Region> {
    // SAFETY: plain data, filled by the call.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is an out-parameter of the size passed.
    let n = unsafe {
        VirtualQueryEx(
            GetCurrentProcess(),
            at as *const c_void,
            &mut info,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    (n != 0).then(|| Region {
        base: info.BaseAddress as usize,
        size: info.RegionSize,
        free: info.State == MEM_FREE,
    })
}

/// Reserves `size` bytes (`kind`, `protect` as `VirtualAlloc2` takes them) at a base our search
/// finds in [`lowest`, `highest`] at `align` (at least the host's granularity); `None`: none
/// found, or every try lost its run to another thread (the caller makes the constrained call).
pub(super) fn reserve(
    size: usize,
    kind: u32,
    protect: u32,
    lowest: usize,
    highest: usize,
    align: usize,
) -> Reserved {
    let _turn = SEARCHES.lock().unwrap_or_else(|e| e.into_inner());
    let started = std::time::Instant::now();
    let r = place(size, kind, protect, lowest, highest, align);
    let k = match r {
        Reserved::At(_) => 0,
        Reserved::Lost => 1,
        Reserved::Full => 2,
    };
    count(k, started.elapsed().as_micros() as u64);
    r
}

fn place(
    size: usize,
    kind: u32,
    protect: u32,
    lowest: usize,
    highest: usize,
    align: usize,
) -> Reserved {
    let align = align.max(GRANULE);
    let window = (lowest, highest);
    let mut from = NEXT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&window)
        .copied()
        .unwrap_or(lowest);
    for _ in 0..TRIES {
        let Some(base) = find_wrapping(query, lowest, highest, size, align, from) else {
            return Reserved::Full;
        };
        // SAFETY: a reservation at a base we chose, with no extended parameters.
        let at = unsafe {
            VirtualAlloc2(
                GetCurrentProcess(),
                base as *const c_void,
                size,
                kind,
                protect,
                std::ptr::null_mut(),
                0,
            )
        };
        if !at.is_null() {
            NEXT.lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(window, base.saturating_add(size));
            return Reserved::At(at);
        }
        // Taken since the walk: on past it.
        from = base.saturating_add(align);
    }
    Reserved::Lost
}

#[cfg(test)]
impl Reserved {
    fn at(self) -> *mut c_void {
        match self {
            Reserved::At(at) => at,
            other => panic!("not reserved: {other:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The runs of a made-up address space: `used` runs (base, size), free between them, up to
    /// `top`.
    fn space(used: &[(usize, usize)], top: usize) -> impl FnMut(usize) -> Option<Region> + '_ {
        move |at| {
            if at >= top {
                return None;
            }
            let mut start = 0;
            for &(b, s) in used {
                if at < b {
                    return Some(Region {
                        base: start,
                        size: b - start,
                        free: true,
                    });
                }
                if at < b + s {
                    return Some(Region {
                        base: b,
                        size: s,
                        free: false,
                    });
                }
                start = b + s;
            }
            Some(Region {
                base: start,
                size: top - start,
                free: true,
            })
        }
    }

    const G: usize = GRANULE;

    #[test]
    fn the_first_free_aligned_run_that_fits_is_found() {
        let used = [(0x1_0000_0000, 3 * G), (0x1_0000_0000 + 4 * G, 10 * G)];
        let top = 0x2_0000_0000;
        let lo = 0x1_0000_0000;
        // a 1-granule hole after the first run
        assert_eq!(
            find(space(&used, top), lo, top - 1, G, G, lo),
            Some(lo + 3 * G)
        );
        // 2 granules do not fit in it: after the second run
        assert_eq!(
            find(space(&used, top), lo, top - 1, 2 * G, G, lo),
            Some(lo + 14 * G)
        );
        // 2 MiB alignment
        let two = 2 << 20;
        assert_eq!(
            find(space(&used, top), lo, top - 1, G, two, lo),
            Some(lo + two)
        );
    }

    #[test]
    fn nothing_past_the_window_is_given() {
        let lo = 0x1_0000_0000;
        let hi = lo + 8 * G - 1;
        let used = [(lo, 4 * G)];
        assert_eq!(
            find(space(&used, 1 << 40), lo, hi, 4 * G, G, lo),
            Some(lo + 4 * G)
        );
        assert_eq!(
            find(space(&used, 1 << 40), lo, hi, 5 * G, G, lo),
            None,
            "runs past highest"
        );
        assert_eq!(
            find(space(&used, 1 << 40), lo, hi, 0, G, lo),
            None,
            "size 0"
        );
        assert_eq!(
            find(space(&used, 1 << 40), lo, hi, G, 3 * G, lo),
            None,
            "alignment not a power of two"
        );
    }

    #[test]
    fn a_walk_from_the_last_end_wraps_to_the_window_start() {
        let lo = 0x1_0000_0000;
        let hi = lo + 64 * G - 1;
        // free only at the start of the window
        let used = [(lo + 2 * G, 62 * G)];
        let q = space(&used, 1 << 40);
        assert_eq!(find_wrapping(q, lo, hi, 2 * G, G, lo + 40 * G), Some(lo));
        let q = space(&used, 1 << 40);
        assert_eq!(find_wrapping(q, lo, hi, 3 * G, G, lo + 40 * G), None);
    }

    #[test]
    fn a_reservation_lands_in_its_window_at_its_alignment() {
        use windows_sys::Win32::System::Memory::{
            MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, VirtualFree,
        };
        let (lo, hi) = (1usize << 32, (1usize << 40) - 1);
        let mut kept = Vec::new();
        for (size, align) in [(64 << 20, 0usize), (3 * G, G), (8 << 20, 2 << 20)] {
            let at = reserve(size, MEM_RESERVE, PAGE_NOACCESS, lo, hi, align).at() as usize;
            assert!(at >= lo && at + size - 1 <= hi, "{at:#x} in the window");
            assert_eq!(at % align.max(GRANULE), 0, "{at:#x} aligned to {align:#x}");
            kept.push(at);
        }
        // the next walk starts past the last: a second reservation does not overlap the first
        let a = reserve(G, MEM_RESERVE, PAGE_NOACCESS, lo, hi, 0).at() as usize;
        let b = reserve(G, MEM_RESERVE, PAGE_NOACCESS, lo, hi, 0).at() as usize;
        assert_ne!(a, b);
        kept.extend([a, b]);
        for at in kept {
            // SAFETY: our own reservations.
            unsafe { VirtualFree(at as *mut c_void, 0, MEM_RELEASE) };
        }
    }

    #[test]
    fn a_run_taken_since_the_walk_is_passed_over() {
        use windows_sys::Win32::System::Memory::{
            MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, VirtualFree,
        };
        // a window of our own, high up, so the test owns what is in it
        let lo = 0x7e_0000_0000usize;
        let hi = lo + (64 << 20) - 1;
        let first = find_wrapping(query, lo, hi, G, G, lo).expect("free");
        // another thread takes the run the walk would give
        // SAFETY: a reservation at a free base.
        let taken = unsafe {
            VirtualAlloc2(
                GetCurrentProcess(),
                first as *const c_void,
                G,
                MEM_RESERVE,
                PAGE_NOACCESS,
                std::ptr::null_mut(),
                0,
            )
        } as usize;
        assert_eq!(taken, first);
        let at = reserve(G, MEM_RESERVE, PAGE_NOACCESS, lo, hi, 0).at() as usize;
        assert_ne!(at, first);
        assert!(at >= lo && at <= hi);
        for p in [taken, at] {
            // SAFETY: our own reservations.
            unsafe { VirtualFree(p as *mut c_void, 0, MEM_RELEASE) };
        }
    }

    #[test]
    fn a_window_with_no_run_that_fits_is_refused_not_searched() {
        use windows_sys::Win32::System::Memory::{MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, VirtualFree};
        // a window of our own, filled whole
        let lo = 0x7d_0000_0000usize;
        let len = 16 << 20;
        let hi = lo + len - 1;
        // SAFETY: a reservation at a free base (the test's own window).
        let filled = unsafe {
            VirtualAlloc2(GetCurrentProcess(), lo as *const c_void, len, MEM_RESERVE, PAGE_NOACCESS, std::ptr::null_mut(), 0)
        } as usize;
        assert_eq!(filled, lo, "the test's window is free");
        let started = std::time::Instant::now();
        assert_eq!(reserve(G, MEM_RESERVE, PAGE_NOACCESS, lo, hi, 0), Reserved::Full);
        assert!(started.elapsed() < std::time::Duration::from_secs(1), "refused at once");
        // a run that is free but too small: still full
        // SAFETY: our own reservation.
        unsafe { VirtualFree(filled as *mut c_void, 0, MEM_RELEASE) };
        // SAFETY: as above.
        let half = unsafe {
            VirtualAlloc2(GetCurrentProcess(), lo as *const c_void, len - G, MEM_RESERVE, PAGE_NOACCESS, std::ptr::null_mut(), 0)
        } as usize;
        assert_eq!(half, lo);
        assert_eq!(reserve(2 * G, MEM_RESERVE, PAGE_NOACCESS, lo, hi, 0), Reserved::Full);
        let one = reserve(G, MEM_RESERVE, PAGE_NOACCESS, lo, hi, 0).at() as usize;
        assert_eq!(one, lo + len - G, "the last granule fits");
        for p in [half, one] {
            // SAFETY: our own reservations.
            unsafe { VirtualFree(p as *mut c_void, 0, MEM_RELEASE) };
        }
    }
}
