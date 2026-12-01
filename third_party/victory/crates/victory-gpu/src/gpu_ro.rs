//! `VICTORY_GPU_RO_NO_BACK`: shader writes declared over title memory the console has the GPU
//! read only are left out of the copy-back.
//!
//! After ProjectLeonida/mandy `01d7f7f7` (GPL-3.0, `LEONIDA_GPU_READ_ONLY_NO_BACK`): the views
//! the title binds for unordered access reach over the read-only parts of its 32-bit graphics
//! heap (mandy, RTX 4060 Ti, standing at the waterside: 1,340 MB a frame declared written there,
//! frame -0.76 +-0.72 ms without them). On the console no shader can write there, so those bytes
//! need no snapshot, compare, fetch or landing.
//!
//! What "the GPU only reads" rests on is our own record of every protection the title gave:
//! - every `XMemVirtualAlloc` that succeeds (reservations, commits at an address, the parts of a
//!   placeholder the title splits) sets its range anew: read-only by its GPU bits, else not;
//! - every free (`VirtualFree`, `VirtualFreeEx`, `XMemFreeDefault`) forgets what it frees, the
//!   whole allocation when the length is 0;
//! - every title `VirtualProtect`/`VirtualProtectEx` forgets the range it changes, whatever the
//!   new protection (a read-write change through it is not missed; the host does not take the
//!   console's GPU bits, so such a call is logged).
//!
//! Anything not recorded is copied back as before. Off by default; `=check` records and counts
//! but leaves the copy-back alone, and reports any byte in a read-only part that a submission
//! changed (it should stay at 0: a nonzero count disproves the premise). Read at start.

use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The console's GPU access bits of a protection (`PAGE_GRAPHICS_NOACCESS` 0x800, `_READONLY`
/// 0x1000, `_READWRITE` 0x2000, `_EXECUTE` 0x4000, `_EXECUTE_READ` 0x8000,
/// `_EXECUTE_READWRITE` 0x10000), and of them those that let it write.
const GPU_ACCESS: u32 = 0x800 | 0x1000 | 0x2000 | 0x4000 | 0x8000 | 0x1_0000;
const GPU_WRITES: u32 = 0x2000 | 0x1_0000;

/// Whether the console protection `protect` has the GPU reach the memory without writing it.
pub(crate) fn gpu_read_only(protect: u32) -> bool {
    protect & GPU_ACCESS != 0 && protect & GPU_WRITES == 0
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Off,
    On,
    Check,
}

fn parse(raw: Option<&str>) -> Mode {
    match raw.map(str::trim) {
        Some("1") => Mode::On,
        Some("check") => Mode::Check,
        _ => Mode::Off,
    }
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = parse(std::env::var("VICTORY_GPU_RO_NO_BACK").ok().as_deref());
        match mode {
            Mode::On => tracing::info!(
                "VICTORY_GPU_RO_NO_BACK=1: shader writes declared over title memory the console has the GPU read only are not copied back"
            ),
            Mode::Check => tracing::info!(
                "VICTORY_GPU_RO_NO_BACK=check: GPU read-only title memory recorded and checked, copy-back unchanged"
            ),
            Mode::Off => {}
        }
        mode
    })
}

/// GPU read-only title memory, `start -> end`, not overlapping.
static RANGES: RwLock<BTreeMap<u64, u64>> = RwLock::new(BTreeMap::new());
/// Whether [`RANGES`] holds anything (looked at before its lock).
static ANY: AtomicBool = AtomicBool::new(false);
/// Declared ranges cut, bytes left out of the copy-back (or, checking, that would have been),
/// bytes found changed in read-only parts after a submission (checking).
static STATS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Takes `[from, to)` out of `map`, cutting ranges at its edges; true when anything was there.
fn forget_in(map: &mut BTreeMap<u64, u64>, from: u64, to: u64) -> bool {
    if from >= to {
        return false;
    }
    let hit: Vec<(u64, u64)> = map
        .range(..to)
        .rev()
        .take_while(|&(_, &end)| end > from)
        .map(|(&start, &end)| (start, end))
        .collect();
    for &(start, end) in &hit {
        map.remove(&start);
        if start < from {
            map.insert(start, from);
        }
        if end > to {
            map.insert(to, end);
        }
    }
    !hit.is_empty()
}

/// `[from, to)` now has the console protection `protect`.
fn protect_in(map: &mut BTreeMap<u64, u64>, from: u64, to: u64, protect: u32) {
    forget_in(map, from, to);
    if from < to && gpu_read_only(protect) {
        map.insert(from, to);
    }
}

/// The parts of `[start, end)` in `map`, in order and cut to it.
fn parts_in(map: &BTreeMap<u64, u64>, start: u64, end: u64) -> Vec<(u64, u64)> {
    if start >= end {
        return Vec::new();
    }
    let mut parts: Vec<(u64, u64)> = map
        .range(..end)
        .rev()
        .take_while(|&(_, &to)| to > start)
        .map(|(&from, &to)| (from.max(start), to.min(end)))
        .collect();
    parts.reverse();
    parts
}

/// What is left of `[start, end)` once `parts` (in order, inside it) are taken out.
fn rest_of(start: u64, end: u64, parts: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut rest = Vec::new();
    let mut at = start;
    for &(from, to) in parts {
        if from > at {
            rest.push((at, from));
        }
        at = at.max(to);
    }
    if at < end {
        rest.push((at, end));
    }
    rest
}

fn write() -> std::sync::RwLockWriteGuard<'static, BTreeMap<u64, u64>> {
    RANGES.write().unwrap_or_else(|e| e.into_inner())
}

/// `XMemVirtualAlloc` gave `[at, at + len)` the console protection `protect` (as the title asked
/// for it, before the host's masking).
pub fn title_memory_protected(at: usize, len: usize, protect: u32) {
    if mode() == Mode::Off || at == 0 || len == 0 {
        return;
    }
    let (from, to) = (at as u64, (at as u64).saturating_add(len as u64));
    let mut map = write();
    let had = map.len();
    protect_in(&mut map, from, to, protect);
    ANY.store(!map.is_empty(), Ordering::Relaxed);
    if map.len() > had && map.len().is_power_of_two() {
        tracing::info!(
            ranges = map.len(),
            at = format_args!("{at:#x}"),
            len,
            protect = format_args!("{protect:#x}"),
            "VICTORY_GPU_RO_NO_BACK: GPU read-only title memory recorded"
        );
    }
}

/// The title's `VirtualProtect`: what it changes is forgotten, whatever the new protection.
pub fn title_memory_reprotected(at: usize, len: usize, protect: u32) {
    if mode() == Mode::Off || at == 0 {
        return;
    }
    if protect & GPU_ACCESS != 0 {
        static ONCE: AtomicBool = AtomicBool::new(false);
        if !ONCE.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                at = format_args!("{at:#x}"),
                len,
                protect = format_args!("{protect:#x}"),
                "VICTORY_GPU_RO_NO_BACK: the title changed a protection with GPU bits through VirtualProtect"
            );
        }
    }
    if !ANY.load(Ordering::Relaxed) {
        return;
    }
    // `VirtualProtect` takes whole pages: the range's own pages and no more.
    let from = at as u64 & !0xfff;
    let to = (at as u64)
        .saturating_add(len.max(1) as u64)
        .div_ceil(0x1000)
        * 0x1000;
    let mut map = write();
    if forget_in(&mut map, from, to) {
        tracing::info!(
            at = format_args!("{at:#x}"),
            len,
            protect = format_args!("{protect:#x}"),
            "VICTORY_GPU_RO_NO_BACK: GPU read-only title memory reprotected, forgotten"
        );
    }
    ANY.store(!map.is_empty(), Ordering::Relaxed);
}

/// The title frees `[at, at + len)` (`len` 0: the whole allocation at `at`): forgotten, before
/// the free (the allocation's extent is asked of the host while it stands).
pub(crate) fn title_memory_freeing(at: usize, len: usize) {
    if mode() == Mode::Off || at == 0 || !ANY.load(Ordering::Relaxed) {
        return;
    }
    let end = if len == 0 {
        allocation_end(at)
    } else {
        at.saturating_add(len)
    };
    let mut map = write();
    forget_in(
        &mut map,
        at as u64 & !0xfff,
        (end as u64).div_ceil(0x1000) * 0x1000,
    );
    ANY.store(!map.is_empty(), Ordering::Relaxed);
}

/// The end of the host allocation whose base is `at` (its regions walked); with anything odd,
/// to the end of the address space, so nothing recorded after `at` stays.
#[cfg(windows)]
fn allocation_end(at: usize) -> usize {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    let size = std::mem::size_of::<MEMORY_BASIC_INFORMATION>();
    let mut p = at;
    for _ in 0..65_536 {
        // SAFETY: plain data; zero is a valid value.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a query of our own process into a local.
        if unsafe { VirtualQuery(p as *const _, &mut info, size) } == 0
            || info.AllocationBase as usize != at
        {
            return if p == at { usize::MAX } else { p };
        }
        p = info.BaseAddress as usize + info.RegionSize;
    }
    usize::MAX
}

#[cfg(not(windows))]
fn allocation_end(_: usize) -> usize {
    usize::MAX
}

/// (cpuhot) [`defer`] would pass a range to `defer_gpu_write` whole (the switch off, or
/// nothing read-only known).
pub(crate) fn passes_through() -> bool {
    mode() == Mode::Off || !ANY.load(Ordering::Relaxed)
}

/// Shaders of `list` may write `[address, address + len)` of `shadow`: declared for the
/// copy-back, less the GPU read-only parts with the switch on.
#[cfg(windows)]
pub(crate) fn defer(
    list: &crate::host::HostList,
    shadow: &std::sync::Arc<crate::shadow::Shadow>,
    address: u64,
    len: u64,
) {
    let mode = mode();
    if mode == Mode::Off || !ANY.load(Ordering::Relaxed) {
        return list.defer_gpu_write(shadow, address as usize, len as usize);
    }
    let map = RANGES.read().unwrap_or_else(|e| e.into_inner());
    let parts = parts_in(&map, address, address.saturating_add(len));
    drop(map);
    defer_parts(list, shadow, address, len, mode, &parts);
}

/// [`defer`] with the read-only `parts` of the range found.
#[cfg(windows)]
fn defer_parts(
    list: &crate::host::HostList,
    shadow: &std::sync::Arc<crate::shadow::Shadow>,
    address: u64,
    len: u64,
    mode: Mode,
    parts: &[(u64, u64)],
) {
    let end = address.saturating_add(len);
    if parts.is_empty() || mode != Mode::On {
        if !parts.is_empty() && mode == Mode::Check {
            note_left(parts, mode);
        }
        return list.defer_gpu_write(shadow, address as usize, len as usize);
    }
    note_left(parts, mode);
    for (from, to) in rest_of(address, end, parts) {
        list.defer_gpu_write(shadow, from as usize, (to - from) as usize);
    }
}

fn note_left(parts: &[(u64, u64)], mode: Mode) {
    let bytes: u64 = parts.iter().map(|&(from, to)| to - from).sum();
    let n = STATS[0].fetch_add(1, Ordering::Relaxed) + 1;
    let total = STATS[1].fetch_add(bytes, Ordering::Relaxed) + bytes;
    if n.is_power_of_two() {
        tracing::info!(
            "VICTORY_GPU_RO_NO_BACK: {n} declared ranges reached over GPU read-only title memory, {} MB of it {} so far",
            total >> 20,
            if mode == Mode::On {
                "left out of the copy-back"
            } else {
                "(checking: still copied back)"
            }
        );
    }
}

/// Checking (`=check`): of the bytes a submission's shaders changed, as runs `(offset, len)` from
/// title address `start` (what the copy-back lands), those in GPU read-only parts are counted
/// and reported.
pub(crate) fn checked(start: usize, differing: &[(usize, usize)]) {
    if mode() != Mode::Check || differing.is_empty() || !ANY.load(Ordering::Relaxed) {
        return;
    }
    let map = RANGES.read().unwrap_or_else(|e| e.into_inner());
    let bytes: u64 = differing
        .iter()
        .flat_map(|&(at, n)| {
            let from = (start + at) as u64;
            parts_in(&map, from, from + n as u64)
        })
        .map(|(from, to)| to - from)
        .sum();
    if bytes > 0 {
        let total = STATS[2].fetch_add(bytes, Ordering::Relaxed) + bytes;
        if (total - bytes == 0) || total.ilog2() != (total - bytes).ilog2() {
            tracing::warn!(
                "VICTORY_GPU_RO_NO_BACK=check: {total} bytes of GPU read-only title memory changed after shaders ran \
                 (the premise does not hold: keep the switch off)"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The console protections the title asks for, by whether the GPU only reads them.
    #[test]
    fn gpu_read_only_protections() {
        for (protect, read_only) in [
            (0x1004, true),
            (0x1404, true),
            (0x8404, true),
            (0x4004, true),
            (0x801, true),
            (0x2404, false),
            (0x2004, false),
            (0x22004, false),
            (0x42404, false),
            (0x1_0004, false),
            (0x3004, false),
            (0x4, false),
            (0, false),
        ] {
            assert_eq!(gpu_read_only(protect), read_only, "{protect:#x}");
        }
    }

    #[test]
    fn the_switch_reads() {
        assert_eq!(parse(None), Mode::Off);
        assert_eq!(parse(Some("0")), Mode::Off);
        assert_eq!(parse(Some("1")), Mode::On);
        assert_eq!(parse(Some(" check ")), Mode::Check);
    }

    /// A reservation read-only for the GPU, then a commit read-write over its middle: only the
    /// two ends stay read-only; a later read-only commit there makes it whole again.
    #[test]
    fn later_protections_replace_earlier_ones() {
        let mut map = BTreeMap::new();
        protect_in(&mut map, 0x10000, 0x20000, 0x1004);
        assert_eq!(parts_in(&map, 0, u64::MAX), [(0x10000, 0x20000)]);
        protect_in(&mut map, 0x14000, 0x18000, 0x2004);
        assert_eq!(
            parts_in(&map, 0, u64::MAX),
            [(0x10000, 0x14000), (0x18000, 0x20000)]
        );
        protect_in(&mut map, 0x13000, 0x19000, 0x8404);
        // The new range cuts the old ones at its edges.
        assert_eq!(
            parts_in(&map, 0, u64::MAX),
            [(0x10000, 0x13000), (0x13000, 0x19000), (0x19000, 0x20000)]
        );
        assert_eq!(
            rest_of(0x10000, 0x20000, &parts_in(&map, 0x10000, 0x20000)),
            []
        );
        // CPU-only memory over all of it: nothing read-only is left.
        protect_in(&mut map, 0x10000, 0x20000, 0x4);
        assert!(map.is_empty());
    }

    /// A declared range is cut into the parts in read-only memory, clipped to it, and the rest.
    #[test]
    fn a_declared_range_is_cut_around_the_read_only_parts() {
        let mut map = BTreeMap::new();
        protect_in(&mut map, 0x3000, 0x5000, 0x1004);
        protect_in(&mut map, 0x0, 0x1000, 0x801);
        let parts = parts_in(&map, 0x800, 0x4000);
        assert_eq!(parts, [(0x800, 0x1000), (0x3000, 0x4000)]);
        assert_eq!(rest_of(0x800, 0x4000, &parts), [(0x1000, 0x3000)]);
        assert_eq!(parts_in(&map, 0x1000, 0x3000), [], "between them");
        assert_eq!(rest_of(0x1000, 0x3000, &[]), [(0x1000, 0x3000)]);
        assert_eq!(parts_in(&map, 0x4000, 0x4000), [], "an empty range");
        let all = parts_in(&map, 0x3000, 0x5000);
        assert_eq!(rest_of(0x3000, 0x5000, &all), [], "all of it read-only");
        let parts = parts_in(&map, 0x0, 0x6000);
        assert_eq!(
            rest_of(0x0, 0x6000, &parts),
            [(0x1000, 0x3000), (0x5000, 0x6000)]
        );
    }

    /// What is freed or reprotected is forgotten, cut at its edges.
    #[test]
    fn forgetting_cuts_at_the_edges() {
        let mut map = BTreeMap::new();
        protect_in(&mut map, 0x10000, 0x20000, 0x1004);
        assert!(forget_in(&mut map, 0x12000, 0x13000));
        assert_eq!(
            parts_in(&map, 0, u64::MAX),
            [(0x10000, 0x12000), (0x13000, 0x20000)]
        );
        assert!(!forget_in(&mut map, 0x12000, 0x13000), "nothing left there");
        assert!(forget_in(&mut map, 0, u64::MAX));
        assert!(map.is_empty());
    }

    /// Through a real list: a declared range over a read-only part is declared without it (on),
    /// whole while checking or off.
    #[cfg(windows)]
    #[test]
    fn the_read_only_part_is_not_declared_written() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
        };
        let Some(h) = crate::host::host() else { return };
        // SAFETY: a fresh private allocation standing for a title buffer, freed at the end.
        let at = unsafe {
            VirtualAlloc(std::ptr::null(), 0x4000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE)
        } as usize;
        assert_ne!(at, 0);
        crate::shadow::register(0x7cb0_7700, at as u64, 0x4000);
        let shadow = crate::shadow::find(at as u64, 0x4000).expect("its shadow");
        let mut map = BTreeMap::new();
        protect_in(&mut map, at as u64 + 0x1000, at as u64 + 0x3000, 0x1404);
        let parts = parts_in(&map, at as u64, at as u64 + 0x4000);
        for (mode, middle) in [(Mode::On, false), (Mode::Check, true), (Mode::Off, true)] {
            let list = h.new_list().unwrap();
            defer_parts(&list, &shadow, at as u64, 0x4000, mode, &parts);
            assert!(list.gpu_written(at, 0x1000), "{mode:?}: the first page");
            assert!(list.gpu_written(at + 0x3000, 0x1000), "{mode:?}: the last page");
            assert_eq!(list.gpu_written(at + 0x1000, 0x2000), middle, "{mode:?}: the read-only pages");
            list.close();
            list.reset();
        }
        drop(shadow);
        // SAFETY: our own allocation.
        unsafe { VirtualFree(at as *mut _, 0, MEM_RELEASE) };
    }

    /// The host allocation's extent is found from its regions, and an address that is no
    /// allocation's base forgets to the end.
    #[cfg(windows)]
    #[test]
    fn the_allocation_end_is_the_hosts() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READONLY, PAGE_READWRITE, VirtualAlloc,
            VirtualFree,
        };
        // SAFETY: a reservation of our own, committed in two parts of different protection (two
        // regions), freed at the end.
        unsafe {
            let at = VirtualAlloc(std::ptr::null(), 0x40000, MEM_RESERVE, PAGE_READWRITE) as usize;
            assert_ne!(at, 0);
            assert!(!VirtualAlloc(at as *const _, 0x10000, MEM_COMMIT, PAGE_READWRITE).is_null());
            assert!(
                !VirtualAlloc(
                    (at + 0x10000) as *const _,
                    0x10000,
                    MEM_COMMIT,
                    PAGE_READONLY
                )
                .is_null()
            );
            assert_eq!(allocation_end(at), at + 0x40000);
            assert_eq!(allocation_end(at + 0x10000), usize::MAX);
            VirtualFree(at as *mut _, 0, MEM_RELEASE);
        }
    }
}
