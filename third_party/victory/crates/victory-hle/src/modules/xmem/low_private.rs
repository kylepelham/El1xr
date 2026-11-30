//! (watchcut, #448) `VICTORY_LOW_PRIVATE_WATCH=1` (read at start; off by default; not with
//! `VICTORY_PORT_CONSTANTS=1`): the title's 32-bit graphics reservation (one of 185 MB in Grand
//! Theft Auto VI: its descriptor heaps, a hot constant ring, skinning) is ordinary private memory
//! under write watch instead of a placeholder that physical pages are mapped into as section views.
//!
//! Ported from POMXARK/victory-pc-opt `4e591ded` (`VICTORY_LOW_PRIVATE_WATCH`, GPL-3.0; portscout
//! r18 item 5). Their numbers (own lab): VirtualProtect 57 -> 8 ms a frame, guard faults 436 -> 125.
//! Section views are guarded page by page (a fault, a `VirtualProtect` to open, another to close
//! on the next asking); write-watched memory is asked of the kernel, with no fault and no protect.
//! The heap-sync pass takes its heaps' changed pages every pass (27-37 a frame), from there.
//!
//! Differences from the original:
//! - A physical page keeps its bytes across maps: mapping it copies in what its slice holds
//!   (nothing for a fresh page), unmapping copies the bytes back into the slice, as a section
//!   view would have kept them. The original committed fresh zeros and decommitted.
//! - A page shown privately and mapped elsewhere as well (an alias), or a page-mapping copy
//!   from or into the reservation, is counted and said once ([`line`]): the two places no
//!   longer share bytes. The original logged an error per page.
//! - Placeholder splits inside the reservation need no hook here: the title does not split this
//!   reservation itself, and `map_pages` (which splits its placeholders) is not reached for it.

use super::{PAGE, Physical, View};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, RwLock};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_DECOMMIT, PAGE_READWRITE, VirtualAlloc, VirtualFree,
};

/// Whether the 32-bit graphics reservation is made private and write-watched.
pub(super) fn on() -> bool {
    #[cfg(test)]
    if FORCED.with(std::cell::Cell::get) {
        return true;
    }
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        !super::port_on()
            && std::env::var("VICTORY_LOW_PRIVATE_WATCH").is_ok_and(|v| v.trim() == "1")
    });
    *ON
}

/// Whether a reservation asked for with `kind` and `flags`, `size` bytes, at an address of our
/// choice (`constrained`), is the 32-bit graphics reservation this makes private.
pub(super) fn wanted(constrained: bool, kind: u32, flags: u64, size: usize) -> bool {
    use windows_sys::Win32::System::Memory::MEM_RESERVE_PLACEHOLDER;
    on() && constrained
        && flags & super::ADDRESS_32BIT != 0
        && flags & super::GRAPHICS != 0
        && kind & MEM_COMMIT == 0
        && kind & MEM_RESERVE_PLACEHOLDER != 0
        && (16 * super::MIB..=512 * super::MIB).contains(&size)
}

#[cfg(test)]
thread_local! {
    /// The switch on for this thread's reservations (tests).
    static FORCED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The private reservations: base and bytes.
static RESERVED: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());
static ANY: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct Maps {
    /// Physical page number to the address showing it.
    by_page: HashMap<usize, usize>,
    /// Address (64 KiB page) to the physical page number it shows.
    by_va: HashMap<usize, usize>,
}

static MAPS: std::sync::LazyLock<RwLock<Maps>> = std::sync::LazyLock::new(Default::default);

/// Since the last line: pages mapped, of them filled from their slice, pages unmapped, of them
/// kept in their slice, physical writes landed privately, aliases and page-mapping copies
/// touching the reservation (not kept in step).
static TOLD: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

/// The reservation `[at, at + size)` was made private and write-watched.
pub(super) fn reserved(at: usize, size: usize) {
    RESERVED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((at, size));
    ANY.store(true, Relaxed);
    tracing::info!(
        at = format_args!("{at:#x}"),
        mib = size >> 20,
        "32-bit graphics reservation is private memory under write watch (VICTORY_LOW_PRIVATE_WATCH=1)"
    );
}

/// Says the first title calls on a private reservation (what the title does with it).
pub(super) fn said(call: &str, at: usize, len: usize, kind: u32, result: usize) {
    static SAID: AtomicU64 = AtomicU64::new(0);
    if SAID.fetch_add(1, Relaxed) < 24 {
        tracing::info!(
            call,
            at = format_args!("{at:#x}"),
            len,
            kind = format_args!("{kind:#x}"),
            result = format_args!("{result:#x}"),
            "VICTORY_LOW_PRIVATE_WATCH: a title call on the private 32-bit reservation"
        );
    }
}

/// The title's `VirtualFree` of `[at, at + len)` with `kind`: `Some` when it splits or joins
/// placeholders in a private reservation (no placeholders there: nothing to do, success), or
/// releases one (forgotten, then freed by the caller: `None`).
pub fn virtual_free(at: usize, len: usize, kind: u32) -> Option<i32> {
    use windows_sys::Win32::System::Memory::{MEM_PRESERVE_PLACEHOLDER, MEM_RELEASE};
    if !ANY.load(Relaxed) {
        return None;
    }
    let mut reserved = RESERVED.lock().unwrap_or_else(|e| e.into_inner());
    let inside = reserved.iter().any(|&(base, size)| at >= base && at.saturating_add(len) <= base + size);
    if !inside {
        return None;
    }
    if kind & (MEM_PRESERVE_PLACEHOLDER | 1 /* MEM_COALESCE_PLACEHOLDERS */) != 0 {
        drop(reserved);
        said("VirtualFree (placeholder split or join: nothing to do)", at, len, kind, 1);
        return Some(1);
    }
    if kind & MEM_RELEASE != 0 {
        reserved.retain(|&(base, _)| base != at);
    }
    drop(reserved);
    said("VirtualFree", at, len, kind, 0);
    None
}

/// Whether `[at, at + len)` lies in a private reservation.
pub(super) fn holds(at: usize, len: usize) -> bool {
    if !ANY.load(Relaxed) {
        return false;
    }
    let Some(end) = at.checked_add(len.max(1)) else {
        return false;
    };
    RESERVED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|&(base, size)| at >= base && end <= base + size)
}

/// Copies the bytes of 64 KiB page `va` into the slice of physical page `page`, if known.
fn keep(physical: &Physical, page: usize, va: usize) -> bool {
    let Some(slice) = physical.pages.get(&page) else {
        return false;
    };
    let Some(mut view) = View::map(slice, 1) else {
        return false;
    };
    // SAFETY: `va` is a committed page of the private reservation.
    let bytes = unsafe { std::slice::from_raw_parts(va as *const u8, PAGE) };
    view.bytes_range(0, PAGE).copy_from_slice(bytes);
    slice.section.mark_touched(slice.index, 1);
    true
}

/// [`super::map_pages`] for `[base, base + n pages)` in a private reservation: `None` if it
/// is not in one. Maps `pages` (none: unmaps), each page's bytes copied in from its slice (or
/// from where it shows privately), the bytes shown before copied back into theirs.
pub(super) fn map(
    physical: &mut Physical,
    base: usize,
    n: usize,
    pages: Option<&[usize]>,
) -> Option<bool> {
    let len = n.checked_mul(PAGE)?;
    if n == 0 || !holds(base, len) {
        return None;
    }
    let _changing = victory_gpu::title_memory_remapping_range(base, len);
    let mut maps = MAPS.write().unwrap_or_else(|e| e.into_inner());
    // What shows there now goes back into its slice.
    for k in 0..n {
        let va = base + k * PAGE;
        if let Some(old) = maps.by_va.remove(&va) {
            if maps.by_page.get(&old) == Some(&va) {
                maps.by_page.remove(&old);
            }
            if keep(physical, old, va) {
                TOLD[3].fetch_add(1, Relaxed);
            }
            TOLD[2].fetch_add(1, Relaxed);
        }
    }
    let ok = match pages {
        None => {
            // SAFETY: decommitting pages of our own private reservation.
            unsafe { VirtualFree(base as *mut c_void, len, MEM_DECOMMIT) };
            true
        }
        Some(pages) => 'map: {
            let Some(pages) = pages.get(..n) else {
                break 'map false;
            };
            // SAFETY: committing pages of our own private reservation.
            if unsafe { VirtualAlloc(base as *const c_void, len, MEM_COMMIT, PAGE_READWRITE) }
                .is_null()
            {
                tracing::warn!(
                    at = format_args!("{base:#x}"),
                    len,
                    error = %std::io::Error::last_os_error(),
                    "VICTORY_LOW_PRIVATE_WATCH: committing private 32-bit pages failed"
                );
                break 'map false;
            }
            for (k, &page) in pages.iter().enumerate() {
                let va = base + k * PAGE;
                // SAFETY: `va` was committed above.
                let to = unsafe { std::slice::from_raw_parts_mut(va as *mut u8, PAGE) };
                if let Some(&other) = maps.by_page.get(&page) {
                    // Shown privately elsewhere too: its bytes from there.
                    // SAFETY: `other` is a committed page of a private reservation.
                    to.copy_from_slice(unsafe {
                        std::slice::from_raw_parts(other as *const u8, PAGE)
                    });
                    alias();
                } else if let Some(slice) = physical.pages.get(&page) {
                    if slice.section.is_fresh(slice.index) {
                        to.fill(0);
                    } else if let Some(mut view) = View::map(slice, 1) {
                        to.copy_from_slice(view.bytes_range(0, PAGE));
                        TOLD[1].fetch_add(1, Relaxed);
                    }
                    if physical
                        .shown
                        .get(&slice.key(0))
                        .is_some_and(|at| !at.is_empty())
                    {
                        alias();
                    }
                } else {
                    break 'map false;
                }
                maps.by_page.insert(page, va);
                maps.by_va.insert(va, page);
                TOLD[0].fetch_add(1, Relaxed);
            }
            true
        }
    };
    drop(maps);
    victory_gpu::title_memory_remapped(base, len);
    Some(ok)
}

fn alias() {
    if TOLD[5].fetch_add(1, Relaxed) == 0 {
        tracing::warn!(
            "VICTORY_LOW_PRIVATE_WATCH: a physical page shown in the private 32-bit reservation is shown elsewhere too; \
             the two places no longer share bytes"
        );
    }
}

/// A page-mapping copy from or into `[at, at + len)` (`map_alias`): counted; true if it
/// touches a private reservation.
pub(super) fn alias_touches(to: usize, from: usize, len: usize) -> bool {
    let touches = holds(to, len) || from != 0 && holds(from, len);
    if touches && TOLD[6].fetch_add(1, Relaxed) == 0 {
        tracing::warn!(
            to = format_args!("{to:#x}"),
            from = format_args!("{from:#x}"),
            len,
            "VICTORY_LOW_PRIVATE_WATCH: a page-mapping copy touches the private 32-bit reservation (refused)"
        );
    }
    touches
}

/// The private address of each page of `pages[offset / PAGE..]` covering `len` bytes, if any is
/// shown privately: `None` if none is.
fn shown(pages: &[usize], offset: usize, len: usize) -> Option<Vec<Option<usize>>> {
    if !ANY.load(Relaxed) {
        return None;
    }
    let end = offset.checked_add(len)?;
    let touched = pages.get(offset / PAGE..end.div_ceil(PAGE))?;
    let maps = MAPS.read().unwrap_or_else(|e| e.into_inner());
    let vas: Vec<Option<usize>> = touched
        .iter()
        .map(|p| maps.by_page.get(p).copied())
        .collect();
    vas.iter().any(Option::is_some).then_some(vas)
}

/// [`super::write_physical`] where a page is shown privately: `None` if none is. Pages shown
/// privately are written there (write watch sees it); the others through their slice.
pub(super) fn write(pages: &[usize], offset: usize, data: &[u8]) -> Option<bool> {
    let vas = shown(pages, offset, data.len())?;
    let first = offset / PAGE;
    let end = offset + data.len();
    let mut done = 0;
    for (i, va) in vas.into_iter().enumerate() {
        let lo = if i == 0 { offset % PAGE } else { 0 };
        let hi = (end - (first + i) * PAGE).min(PAGE);
        let piece = &data[done..done + hi - lo];
        match va {
            Some(va) => {
                // SAFETY: `va` is a committed page of a private reservation.
                unsafe {
                    std::ptr::copy_nonoverlapping(piece.as_ptr(), (va + lo) as *mut u8, piece.len())
                };
                TOLD[4].fetch_add(1, Relaxed);
            }
            None => {
                let page = first + i;
                if !super::write_physical_slices(&pages[page..=page], lo, piece) {
                    return Some(false);
                }
            }
        }
        done += hi - lo;
    }
    Some(true)
}

/// Whether a page of `[offset, offset + len)` of `pages` is shown privately ([`super::page_window`]
/// gives no window then).
pub(super) fn any_shown(pages: &[usize], offset: usize, len: usize) -> bool {
    shown(pages, offset, len).is_some()
}

/// The private addresses showing bytes `[offset, offset + len)` of `pages` (for
/// [`super::shown_at`]), as pieces (address, bytes).
pub(super) fn pieces(pages: &[usize], offset: usize, len: usize) -> Vec<(usize, usize)> {
    let Some(vas) = shown(pages, offset, len) else {
        return Vec::new();
    };
    let first = offset / PAGE;
    let end = offset + len;
    vas.into_iter()
        .enumerate()
        .filter_map(|(i, va)| {
            let lo = if i == 0 { offset % PAGE } else { 0 };
            let hi = (end - (first + i) * PAGE).min(PAGE);
            va.map(|va| (va + lo, hi - lo))
        })
        .collect()
}

/// With xmem's work line, while the switch is on.
pub(super) fn line() {
    if !ANY.load(Relaxed) {
        return;
    }
    let [mapped, filled, unmapped, kept, writes, aliases, copies] =
        TOLD.each_ref().map(|n| n.swap(0, Relaxed));
    if mapped + unmapped + writes + aliases + copies == 0 {
        return;
    }
    tracing::info!(
        "private 32-bit graphics pages since the last line (VICTORY_LOW_PRIVATE_WATCH=1): {mapped} mapped ({filled} filled \
         from their slice), {unmapped} unmapped ({kept} kept in their slice), {writes} physical writes landed there, \
         {aliases} shown elsewhere too, {copies} page-mapping copies touching it (refused)"
    );
}

#[cfg(test)]
mod tests {
    use super::super::tests::allocate_whole;
    use super::super::{
        ADDRESS_32BIT, GRAPHICS, MIB, XMemMapPhysicalPages, XMemVirtualAlloc, page_window, shown_at, write_physical,
    };
    use super::*;
    use windows_sys::Win32::System::Memory::{GetWriteWatch, MEM_RESERVE, MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS};

    fn reserve(private: bool) -> usize {
        FORCED.with(|f| f.set(private));
        let base = XMemVirtualAlloc(
            std::ptr::null_mut(),
            16 * MIB,
            MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
            GRAPHICS | ADDRESS_32BIT,
            PAGE_NOACCESS,
        ) as usize;
        FORCED.with(|f| f.set(false));
        assert!(base != 0 && base < 1 << 32);
        base
    }

    fn written(at: usize, len: usize) -> usize {
        let mut found = [std::ptr::null_mut(); 64];
        let (mut count, mut granularity) = (found.len(), 0u32);
        // SAFETY: plain out-parameters; `at` is a write-watched reservation.
        let rc = unsafe {
            GetWriteWatch(1, at as *const c_void, len, found.as_mut_ptr(), &mut count, &mut granularity)
        };
        assert_eq!(rc, 0, "GetWriteWatch on the private 32-bit reservation");
        count
    }

    fn read(at: usize, len: usize) -> Vec<u8> {
        // SAFETY: committed pages of the reservation.
        unsafe { std::slice::from_raw_parts(at as *const u8, len) }.to_vec()
    }

    /// The reservation is private and write-watched; a page keeps its bytes across an unmap and
    /// a map elsewhere in it; physical writes land where it shows and are seen by the write
    /// watch; `shown_at` names that address and `page_window` gives no window over it.
    #[test]
    fn a_private_32_bit_reservation_keeps_physical_pages_and_is_write_watched() {
        let base = reserve(true);
        assert!(holds(base, 16 * MIB));
        let pages = allocate_whole(4);
        // Written before it is mapped: through its slice.
        assert!(write_physical(&pages, 16, b"before"));
        assert_eq!(XMemMapPhysicalPages(base as *mut c_void, 4, pages.as_ptr()), base as *mut c_void);
        assert_eq!(read(base + 16, 6), b"before", "the slice's bytes are copied in");
        written(base, 4 * PAGE);
        // SAFETY: committed by the map.
        unsafe { ((base + 2 * PAGE) as *mut u32).write_volatile(0x1234_5678) };
        assert_eq!(written(base, 4 * PAGE), 1, "a CPU write is seen by the write watch");
        assert!(write_physical(&pages, PAGE + 8, b"after"));
        assert_eq!(read(base + PAGE + 8, 5), b"after", "a physical write lands where the page shows");
        assert_eq!(written(base, 4 * PAGE), 1, "and is seen by the write watch");
        assert_eq!(shown_at(&pages, PAGE + 8, 5), vec![(base + PAGE + 8, 5)]);
        assert!(page_window(&pages, 0, 16).is_none());
        // Unmapped, then mapped at another place in the reservation: the same bytes.
        assert_eq!(XMemMapPhysicalPages(base as *mut c_void, 4, std::ptr::null()), base as *mut c_void);
        let again = base + 8 * PAGE;
        assert_eq!(XMemMapPhysicalPages(again as *mut c_void, 4, pages.as_ptr()), again as *mut c_void);
        assert_eq!(read(again + 16, 6), b"before");
        assert_eq!(read(again + PAGE + 8, 5), b"after");
        assert_eq!(read(again + 2 * PAGE, 4), 0x1234_5678u32.to_le_bytes());
        // Broken on purpose: decommitting and committing again, as the original port did,
        // loses them.
        // SAFETY: pages of our own reservation.
        unsafe {
            VirtualFree(again as *mut c_void, 4 * PAGE, MEM_DECOMMIT);
            VirtualAlloc(again as *const c_void, 4 * PAGE, MEM_COMMIT, PAGE_READWRITE);
        }
        assert_ne!(read(again + 16, 6), b"before", "broken on purpose and the bytes are still there");
    }

    /// The title splits its placeholder before it maps (batch: the switch crashed at boot, a
    /// breakpoint in the title right after the reservation): a split or a join is a success
    /// that changes nothing, a sub-reservation or commit inside is answered, and the
    /// pages still map. Broken on purpose: the host refuses the split on private memory.
    #[test]
    fn placeholder_splits_and_sub_allocations_inside_succeed() {
        use windows_sys::Win32::System::Memory::{MEM_PRESERVE_PLACEHOLDER, MEM_RELEASE, MEM_REPLACE_PLACEHOLDER};
        let base = reserve(true);
        let split = MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER;
        // SAFETY: broken on purpose: the host's own VirtualFree on our private reservation.
        assert_eq!(unsafe { VirtualFree(base as *mut c_void, 2 * MIB, split) }, 0, "broken on purpose and the host split it");
        assert_eq!(virtual_free(base, 2 * MIB, split), Some(1));
        assert_eq!(virtual_free(base + 2 * MIB, 2 * MIB, MEM_RELEASE | 1), Some(1));
        assert_eq!(virtual_free(0x7000_0000_0000, PAGE, split), None, "outside: the host's");
        let inner = base + 4 * MIB;
        let replace = MEM_RESERVE | MEM_REPLACE_PLACEHOLDER;
        assert_eq!(
            XMemVirtualAlloc(inner as *mut c_void, 2 * MIB, replace, GRAPHICS | ADDRESS_32BIT, PAGE_READWRITE) as usize,
            inner
        );
        let committed = XMemVirtualAlloc(inner as *mut c_void, PAGE, MEM_COMMIT, GRAPHICS | ADDRESS_32BIT, PAGE_READWRITE);
        assert_eq!(committed as usize, inner);
        // SAFETY: committed above.
        unsafe { (inner as *mut u8).write_volatile(7) };
        let pages = allocate_whole(2);
        assert_eq!(XMemMapPhysicalPages(base as *mut c_void, 2, pages.as_ptr()), base as *mut c_void);
    }

    #[test]
    fn without_the_switch_the_reservation_stays_a_placeholder() {
        let base = reserve(false);
        assert!(!holds(base, PAGE));
        assert!(!alias_touches(base, 0, PAGE));
    }

    #[test]
    fn page_mapping_copies_touching_it_are_refused() {
        let base = reserve(true);
        assert!(alias_touches(base, 0, PAGE));
        assert!(alias_touches(0x7000_0000_0000, base, PAGE));
        assert!(!super::super::map_alias(base as u64, 0, PAGE as u64));
    }
}
