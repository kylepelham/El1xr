//! (threadplace, #528, fps audit round 7 #1) `VICTORY_TITLE_SPREAD=0|1|2|3` (Live, off by
//! default): the title's thread affinity masks are given one physical core per processor first.
//!
//! The title pins its threads for the console's fourteen logical processors (seven cores, the two
//! threads of a core adjacent): eight workers at "highest" on `0xff`, eleven threads on `0x1f00`,
//! one time-critical thread on `0x2000`, eight on `0x3fff` (`gpud_17.log`). Passed unchanged, `0xff`
//! is four physical cores here as there, so the eight workers share four cores while the die of
//! processor 0 (the stacked cache on a 9950X3D) has eight. With the switch, console processor `i`
//! is given the `i`-th of: the first logical processor of each core of that die, then the second
//! ones. On a 9950X3D: 0..7 to 0, 2, .., 14 and 8..13 to 1, 3, .., 11. The workers get a core each,
//! the other masks the siblings beside them, and no two console processors share one here. A mask
//! naming a processor beyond the die's count passes unchanged, as does 0 (any processor).
//!
//! - `2`: as `1`, and a thread running below normal priority (the title's own idle and
//!   below-normal threads) may also run on the other die.
//! - `3`: as `2`, and threads at normal priority too.
//!
//! The title is told its own mask back as the previous one, so a mask it restores is spread once.
//! Every thread the title placed is kept (an open handle), and a live change sets them all again
//! (off: the title's own masks). The priority is read when the mask is set (at the title's call or
//! a change of the switch). Not in the cache key: no shader or pipeline output.

// The title's own arguments, passed on as the system's functions take them.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, Once, OnceLock};

use victory_core::settings::Live;
use windows_sys::Win32::System::SystemInformation::GROUP_AFFINITY;

static SPREAD: Live = Live::new("VICTORY_TITLE_SPREAD", parse);

/// How many spread masks are logged one by one.
const LOGGED: u32 = 128;
static NOTED: AtomicU32 = AtomicU32::new(0);

fn parse(v: Option<&str>) -> u64 {
    match v.map(str::trim) {
        Some("1") => 1,
        Some("2") => 2,
        Some("3") => 3,
        _ => 0,
    }
}

/// Where each console processor goes, and the other dies' processors (group 0).
#[derive(Debug, Default, PartialEq)]
struct Map {
    order: Vec<u8>,
    other: u64,
}

fn map_of(all: &[crate::cores::CpuRecord]) -> Map {
    let Some(home) = all.iter().find(|c| c.logical == 0).map(|c| c.cache) else {
        return Map::default();
    };
    let mut cores: std::collections::BTreeMap<u8, Vec<u8>> = std::collections::BTreeMap::new();
    for c in all.iter().filter(|c| c.cache == home && c.logical < 64) {
        cores.entry(c.core).or_default().push(c.logical);
    }
    for lps in cores.values_mut() {
        lps.sort_unstable();
    }
    let mut order: Vec<u8> = cores.values().map(|l| l[0]).collect();
    order.sort_unstable();
    let mut seconds: Vec<u8> = cores.values().filter_map(|l| l.get(1).copied()).collect();
    seconds.sort_unstable();
    order.extend(seconds);
    let other = all
        .iter()
        .filter(|c| c.cache != home && c.logical < 64)
        .fold(0u64, |m, c| m | 1 << c.logical);
    Map { order, other }
}

fn map() -> &'static Map {
    static MAP: OnceLock<Map> = OnceLock::new();
    MAP.get_or_init(|| {
        let map = map_of(&crate::cores::cpu_records());
        tracing::info!(
            order = ?map.order,
            other = format_args!("{:#x}", map.other),
            "title masks' processors when spread (VICTORY_TITLE_SPREAD): console processor i -> order[i]"
        );
        map
    })
}

/// The mask given for the title's `mask` under `mode`, its thread running at `priority`.
fn given(mask: u64, mode: u64, priority: i32, map: &Map) -> u64 {
    let n = map.order.len();
    if mode == 0 || mask == 0 || n == 0 || (n < 64 && mask >> n != 0) {
        return mask;
    }
    let mut out = map
        .order
        .iter()
        .enumerate()
        .filter(|&(i, _)| mask >> i & 1 != 0)
        .fold(0u64, |m, (_, &lp)| m | 1 << lp);
    let low = match mode {
        2 => priority < 0,
        3 => priority <= 0,
        _ => false,
    };
    if low {
        out |= map.other;
    }
    out
}

/// A thread the title placed: its id, a handle kept open (as `usize`), the title's mask, and the
/// one it has now.
struct Kept {
    id: u32,
    handle: usize,
    mask: u64,
    now: u64,
}

static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

fn priority_of(thread: *mut core::ffi::c_void) -> i32 {
    use windows_sys::Win32::System::Threading::GetThreadPriority;
    // SAFETY: a thread handle (the title's or one kept open); an error value is not below normal.
    let p = unsafe { GetThreadPriority(thread) };
    if p == i32::MAX { 1 } else { p }
}

/// The title's `SetThreadGroupAffinity`, its mask spread under the switch.
pub(crate) fn set_affinity(
    thread: *mut core::ffi::c_void,
    affinity: *const GROUP_AFFINITY,
    previous: *mut GROUP_AFFINITY,
) -> i32 {
    use windows_sys::Win32::System::Threading::{GetThreadId, SetThreadGroupAffinity};
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        victory_core::settings::on_change("VICTORY_TITLE_SPREAD", |_| apply_all(SPREAD.get()));
    });
    let mode = SPREAD.get();
    // SAFETY: the title passes a GROUP_AFFINITY (or none).
    let asked = unsafe { affinity.as_ref() }.copied();
    let mut give = asked;
    if let Some(g) = give.as_mut().filter(|g| g.Group == 0 && mode != 0) {
        g.Mask = given(g.Mask as u64, mode, priority_of(thread), map()) as usize;
    }
    let at = give
        .as_ref()
        .map_or(affinity, |g| g as *const GROUP_AFFINITY);
    // SAFETY: the title's own arguments (the mask perhaps spread).
    let ok = unsafe { SetThreadGroupAffinity(thread, at, previous) };
    // SAFETY: the title's handle; 0 if it is not a thread's.
    let id = unsafe { GetThreadId(thread) };
    let (Some(asked), Some(give)) = (asked, give) else {
        return ok;
    };
    if ok == 0 || asked.Group != 0 || id == 0 {
        return ok;
    }
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    let entry = kept.iter().position(|k| k.id == id);
    // SAFETY: the system wrote the previous affinity there; the title is told its own mask back.
    if let (Some(at), Some(previous)) = (entry, unsafe { previous.as_mut() })
        && kept[at].now != kept[at].mask
        && previous.Group == 0
        && previous.Mask as u64 == kept[at].now
    {
        previous.Mask = kept[at].mask as usize;
    }
    match entry {
        Some(at) => {
            kept[at].mask = asked.Mask as u64;
            kept[at].now = give.Mask as u64;
        }
        None => {
            if let Some(handle) = open(id) {
                kept.push(Kept {
                    id,
                    handle,
                    mask: asked.Mask as u64,
                    now: give.Mask as u64,
                });
            }
        }
    }
    drop(kept);
    if give.Mask != asked.Mask && NOTED.fetch_add(1, Relaxed) < LOGGED {
        tracing::info!(
            "title thread spread: thread={id} mask={:#x} given={:#x} priority={} (VICTORY_TITLE_SPREAD={mode})",
            asked.Mask,
            give.Mask,
            priority_of(thread)
        );
    }
    ok
}

fn open(id: u32) -> Option<usize> {
    use windows_sys::Win32::System::Threading::{
        OpenThread, THREAD_QUERY_INFORMATION, THREAD_SET_INFORMATION,
    };
    // SAFETY: a thread id of this process; the handle stays open while kept.
    let handle = unsafe { OpenThread(THREAD_SET_INFORMATION | THREAD_QUERY_INFORMATION, 0, id) };
    (!handle.is_null()).then_some(handle as usize)
}

/// Sets every kept thread again under `mode` (0: the title's own masks).
fn apply_all(mode: u64) {
    use windows_sys::Win32::System::Threading::SetThreadGroupAffinity;
    let map = map();
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    let (mut moved, mut ok) = (0usize, 0usize);
    for k in kept.iter_mut().filter(|k| k.mask != 0) {
        let want = given(k.mask, mode, priority_of(k.handle as _), map);
        if want == k.now {
            continue;
        }
        moved += 1;
        let affinity = GROUP_AFFINITY {
            Mask: want as usize,
            Group: 0,
            Reserved: [0; 3],
        };
        // SAFETY: a handle opened by `open` and never closed; a plain struct.
        if unsafe { SetThreadGroupAffinity(k.handle as _, &affinity, std::ptr::null_mut()) } != 0 {
            k.now = want;
            ok += 1;
        }
    }
    let spread = kept.iter().filter(|k| k.now != k.mask).count();
    tracing::info!(
        mode,
        threads = kept.len(),
        moved,
        ok,
        spread,
        "title threads' masks set again (VICTORY_TITLE_SPREAD)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cores::CpuRecord;

    /// A 9950X3D: 32 logical processors, siblings adjacent, two caches of eight cores.
    fn ryzen() -> Vec<CpuRecord> {
        (0..32u8)
            .map(|n| CpuRecord {
                id: 256 + u32::from(n),
                class: 0,
                core: n / 2 * 2,
                logical: n,
                cache: n / 16,
            })
            .collect()
    }

    #[test]
    fn console_processors_get_a_core_each_first() {
        let map = map_of(&ryzen());
        assert_eq!(
            map.order,
            [0, 2, 4, 6, 8, 10, 12, 14, 1, 3, 5, 7, 9, 11, 13, 15]
        );
        assert_eq!(map.other, 0xffff_0000);
        // The workers' four cores become eight; the rest take the siblings beside them.
        assert_eq!(given(0xff, 1, 2, &map), 0x5555);
        assert_eq!(given(0x1f00, 1, 2, &map), 0x2aa);
        assert_eq!(given(0x2000, 1, 15, &map), 0x800);
        assert_eq!(given(0x3fff, 1, 0, &map), 0x5555 | 0xaaa);
        // No two console processors share one here.
        let all: Vec<u64> = (0..16).map(|i| given(1 << i, 1, 0, &map)).collect();
        assert_eq!(all.iter().fold(0, |m, b| m | b), 0xffff);
        assert!(all.iter().all(|b| b.count_ones() == 1));
        // Off, any processor, or beyond the die: unchanged.
        assert_eq!(given(0xff, 0, 2, &map), 0xff);
        assert_eq!(given(0, 1, 2, &map), 0);
        assert_eq!(given(0x1_0000, 1, 2, &map), 0x1_0000);
        assert_eq!(given(0xff, 1, 2, &Map::default()), 0xff);
        // The other die for threads below normal (2), and at normal too (3).
        assert_eq!(given(0x3fff, 2, -15, &map), 0x5555 | 0xaaa | 0xffff_0000);
        assert_eq!(given(0x3fff, 2, 0, &map), 0x5555 | 0xaaa);
        assert_eq!(given(0x1f00, 3, 0, &map), 0x2aa | 0xffff_0000);
        assert_eq!(given(0xff, 3, 2, &map), 0x5555);
        assert_eq!(parse(Some(" 2 ")), 2);
        assert_eq!(parse(Some("on")), 0);
        assert_eq!(parse(None), 0);
    }

    #[test]
    fn the_title_s_mask_is_spread_and_told_back() {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, GetCurrentThreadId, GetThreadGroupAffinity,
        };
        if std::env::var_os("VICTORY_TITLE_SPREAD").is_some() || map().order.len() < 2 {
            return;
        }
        let read = || SPREAD.get();
        assert!(victory_core::settings::check_live(
            "VICTORY_TITLE_SPREAD",
            "1",
            read,
            0,
            1
        ));
        std::thread::spawn(|| {
            // SAFETY: no arguments.
            let (me, id) = unsafe { (GetCurrentThread(), GetCurrentThreadId()) };
            let order = &map().order;
            let asked = GROUP_AFFINITY {
                Mask: 0b11,
                Group: 0,
                Reserved: [0; 3],
            };
            // SAFETY: a zeroed plain struct.
            let mut previous: GROUP_AFFINITY = unsafe { std::mem::zeroed() };
            assert_ne!(set_affinity(me, &asked, &mut previous), 0);
            let now = || {
                // SAFETY: a zeroed plain struct, filled in by the call.
                let mut a: GROUP_AFFINITY = unsafe { std::mem::zeroed() };
                // SAFETY: the calling thread's pseudo handle.
                unsafe { GetThreadGroupAffinity(GetCurrentThread(), &mut a) };
                a.Mask as u64
            };
            assert_eq!(now(), 0b11, "off: the title's mask");
            victory_core::settings::set("VICTORY_TITLE_SPREAD", "1").unwrap();
            let spread = 1u64 << order[0] | 1u64 << order[1];
            assert_eq!(now(), spread, "a live change sets the kept threads again");
            // The title restores what it was told: its own mask, spread once.
            assert_ne!(set_affinity(me, &asked, &mut previous), 0);
            assert_eq!(previous.Mask as u64, 0b11);
            assert_eq!(now(), spread);
            victory_core::settings::set("VICTORY_TITLE_SPREAD", "").unwrap();
            assert_eq!(now(), 0b11, "cleared: the title's own mask again");
            assert!(
                KEPT.lock()
                    .unwrap()
                    .iter()
                    .any(|k| k.id == id && k.now == 0b11)
            );
        })
        .join()
        .unwrap();
    }
}
