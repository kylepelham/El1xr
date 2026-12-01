//! Which processors our own threads run on, where a processor has two kinds
//! of cores or two last-level caches of different sizes (`VICTORY_CACHE_CORES`).
//! Ported from `avatarmanz/VIctory-7900XTX` (`7c3d839c`, GPL-3.0-or-later,
//! building on `fxceless/victory-fork` `0b0074e0`).

/// The system's processor sets of group 0: each one's id, its efficiency
/// class (higher is faster) and its core (which two of them may share).
pub(crate) fn cpu_sets() -> Vec<(u32, u8, u8)> {
    cpu_records()
        .iter()
        .map(|c| (c.id, c.class, c.core))
        .collect()
}

/// One processor set of group 0, as the system describes it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CpuRecord {
    pub id: u32,
    pub class: u8,
    pub core: u8,
    /// Its logical processor number.
    pub logical: u8,
    /// Which last-level cache it shares (its die on a Ryzen of two).
    pub cache: u8,
}

/// The system's processor sets of group 0 ([`CpuRecord`]).
pub(crate) fn cpu_records() -> Vec<CpuRecord> {
    use windows_sys::Win32::System::SystemInformation::{
        GetSystemCpuSetInformation, SYSTEM_CPU_SET_INFORMATION,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut bytes = 0u32;
    // SAFETY: a size query, then the call into a buffer of that size.
    unsafe {
        GetSystemCpuSetInformation(std::ptr::null_mut(), 0, &mut bytes, GetCurrentProcess(), 0)
    };
    let mut buffer = vec![0u64; (bytes as usize).div_ceil(8).max(1)];
    // SAFETY: as above; the buffer holds `bytes` bytes, aligned for the records.
    let ok = unsafe {
        GetSystemCpuSetInformation(
            buffer.as_mut_ptr().cast(),
            bytes,
            &mut bytes,
            GetCurrentProcess(),
            0,
        )
    };
    let mut sets = Vec::new();
    let mut at = 0usize;
    while ok != 0 && at + size_of::<SYSTEM_CPU_SET_INFORMATION>() <= bytes as usize {
        // SAFETY: a record inside the buffer; each says its own size.
        let info = unsafe {
            &*(buffer
                .as_ptr()
                .cast::<u8>()
                .add(at)
                .cast::<SYSTEM_CPU_SET_INFORMATION>())
        };
        if info.Size == 0 {
            break;
        }
        // SAFETY: the record's type is CpuSet (the only one there is).
        let set = unsafe { &info.Anonymous.CpuSet };
        if set.Group == 0 {
            sets.push(CpuRecord {
                id: set.Id,
                class: set.EfficiencyClass,
                core: set.CoreIndex,
                logical: set.LogicalProcessorIndex,
                cache: set.LastLevelCacheIndex,
            });
        }
        at += info.Size as usize;
    }
    sets
}

/// The bytes of the last-level cache each processor set of group 0 shares,
/// by set id (none known: empty).
pub(crate) fn l3_of_sets() -> Vec<(u32, u32)> {
    use windows_sys::Win32::System::SystemInformation::{
        CACHE_RELATIONSHIP, GetLogicalProcessorInformationEx, GetSystemCpuSetInformation,
        RelationCache, SYSTEM_CPU_SET_INFORMATION, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // The largest cache of each logical processor of group 0, by its index.
    let mut by_processor = [0u32; 64];
    let mut bytes = 0u32;
    // SAFETY: a size query, then the call into a buffer of that size.
    unsafe { GetLogicalProcessorInformationEx(RelationCache, std::ptr::null_mut(), &mut bytes) };
    let mut buffer = vec![0u64; (bytes as usize).div_ceil(8).max(1)];
    // SAFETY: as above; the buffer holds `bytes` bytes, aligned for the records.
    let ok = unsafe {
        GetLogicalProcessorInformationEx(RelationCache, buffer.as_mut_ptr().cast(), &mut bytes)
    };
    let rel_off = std::mem::offset_of!(SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX, Relationship);
    let size_off = std::mem::offset_of!(SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX, Size);
    let cache_off = std::mem::offset_of!(SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX, Anonymous);
    let header_size = size_off + size_of::<u32>();
    let min_cache = cache_off + size_of::<CACHE_RELATIONSHIP>();
    let mut at = 0usize;
    while ok != 0 && at + header_size <= bytes as usize {
        let base = buffer.as_ptr().cast::<u8>();
        // SAFETY: `at + header_size <= bytes`; reads the variable-sized record's header.
        let (rel, rec_size) = unsafe {
            let p = base.add(at);
            (
                std::ptr::read_unaligned(p.add(rel_off).cast::<i32>()),
                std::ptr::read_unaligned(p.add(size_off).cast::<u32>()) as usize,
            )
        };
        if rec_size < header_size || at + rec_size > bytes as usize {
            break;
        }
        if rel == RelationCache && rec_size >= min_cache {
            // SAFETY: `at + min_cache <= at + rec_size <= bytes` and the record is `RelationCache`.
            let cache = unsafe {
                std::ptr::read_unaligned(base.add(at + cache_off).cast::<CACHE_RELATIONSHIP>())
            };
            // SAFETY: a cache record (asked for), with at least its first group mask.
            let mask = unsafe { cache.Anonymous.GroupMask };
            if mask.Group == 0 {
                for (p, size) in by_processor.iter_mut().enumerate() {
                    if ((mask.Mask as u64) >> p) & 1 != 0 {
                        *size = (*size).max(cache.CacheSize);
                    }
                }
            }
        }
        at += rec_size;
    }
    // Processor indices to set ids.
    let mut bytes = 0u32;
    // SAFETY: as for `cpu_sets`.
    unsafe {
        GetSystemCpuSetInformation(std::ptr::null_mut(), 0, &mut bytes, GetCurrentProcess(), 0)
    };
    let mut buffer = vec![0u64; (bytes as usize).div_ceil(8).max(1)];
    // SAFETY: as above.
    let ok = unsafe {
        GetSystemCpuSetInformation(
            buffer.as_mut_ptr().cast(),
            bytes,
            &mut bytes,
            GetCurrentProcess(),
            0,
        )
    };
    let mut sizes = Vec::new();
    let mut at = 0usize;
    while ok != 0 && at + size_of::<SYSTEM_CPU_SET_INFORMATION>() <= bytes as usize {
        // SAFETY: a record inside the buffer; each says its own size.
        let info = unsafe {
            &*(buffer
                .as_ptr()
                .cast::<u8>()
                .add(at)
                .cast::<SYSTEM_CPU_SET_INFORMATION>())
        };
        if info.Size == 0 {
            break;
        }
        // SAFETY: the record's type is CpuSet (the only one there is).
        let set = unsafe { &info.Anonymous.CpuSet };
        if set.Group == 0
            && let Some(&size) = by_processor.get(set.LogicalProcessorIndex as usize)
        {
            sizes.push((set.Id, size));
        }
        at += info.Size as usize;
    }
    sizes
}

/// Whether the cores of the largest last-level cache count as the fast
/// ones where all cores are of one class (`VICTORY_CACHE_CORES=1`: opt-in).
/// Off by default: pinning 24+ wide workers plus submit/relay onto CCD0's 8
/// physical cores oversubscribes them on 9950X3D and starves `sync_heaps`.
fn cache_cores() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_CACHE_CORES").is_some_and(|v| v == "1"))
}

/// The sets of the fastest class, if there are slower ones too.
pub(crate) fn fast_by_class(sets: &[(u32, u8, u8)]) -> Vec<u32> {
    let best = sets.iter().map(|c| c.1).max().unwrap_or(0);
    let fast: Vec<u32> = sets.iter().filter(|c| c.1 == best).map(|c| c.0).collect();
    if fast.len() == sets.len() {
        Vec::new()
    } else {
        fast
    }
}

/// The sets on the largest last-level cache (`l3`: bytes by set id), if
/// another one is smaller and the largest serves at least eight sets.
pub(crate) fn fast_by_cache(sets: &[(u32, u8, u8)], l3: &[(u32, u32)]) -> Vec<u32> {
    let size = |id: u32| l3.iter().find(|s| s.0 == id).map_or(0, |s| s.1);
    let sizes: Vec<u32> = sets.iter().map(|s| size(s.0)).collect();
    let (Some(&most), Some(&least)) = (sizes.iter().max(), sizes.iter().min()) else {
        return Vec::new();
    };
    if least == 0 || least == most {
        return Vec::new();
    }
    let fast: Vec<u32> = sets
        .iter()
        .filter(|s| size(s.0) == most)
        .map(|s| s.0)
        .collect();
    if fast.len() < 8 { Vec::new() } else { fast }
}

/// The fast sets: those of the fastest class if there are slower ones, else
/// those of the largest cache ([`cache_cores`]). `now`: as things are at this
/// moment (else whether there could be any, for threads to ask at all).
fn fast_sets(sets: &[(u32, u8, u8)], now: bool) -> Vec<u32> {
    let by_class = fast_by_class(sets);
    if !by_class.is_empty() || (now && !cache_cores()) {
        return by_class;
    }
    static L3: std::sync::OnceLock<Vec<(u32, u32)>> = std::sync::OnceLock::new();
    fast_by_cache(sets, L3.get_or_init(l3_of_sets))
}

fn fast_of(sets: &[(u32, u8, u8)]) -> Vec<u32> {
    fast_sets(sets, true)
}

/// The sets of one fast core of the last, and all the others, for
/// [`lane_core`]; `None` with fewer than six fast cores.
fn one_core(sets: &[(u32, u8, u8)]) -> Option<(Vec<u32>, Vec<u32>)> {
    let best = sets.iter().map(|c| c.1).max()?;
    let mut cores: Vec<u8> = sets.iter().filter(|c| c.1 == best).map(|c| c.2).collect();
    cores.sort_unstable();
    cores.dedup();
    let core = *cores.last().filter(|_| cores.len() >= 6)?;
    let of = |own: bool| {
        sets.iter()
            .filter(|c| (c.2 == core) == own)
            .map(|c| c.0)
            .collect()
    };
    Some((of(true), of(false)))
}

/// Whether the submitting thread has a fast core to itself, as far as this
/// process goes (`VICTORY_LANE_CORE=1`): nothing else of it runs on the
/// core's two threads. It was the one a frame waited for (94 % of it in a
/// street), and shared its core's units with whatever ran beside it.
fn lane_core() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_LANE_CORE").is_some_and(|v| v == "1"))
}

/// Threads that asked: a handle of each, whether it is the submitting one, and whether it is a
/// helper (one a frame's threads share their work with, `VICTORY_FAST_CORES=2`).
static ASKED: std::sync::Mutex<Vec<(usize, bool, bool)>> = std::sync::Mutex::new(Vec::new());

/// (submitpipe, #480) `VICTORY_HELPERS_ANY_CORE=1` (Live, off by default): the helpers that asked
/// for the fast cores (the kept threads of the wide refreshes and merges, the heap-sync threads)
/// drop that ask and may run on any core; the submitting thread and the others a frame waits
/// for one by one keep theirs. On a 9950X3D the 16 kept threads of the submitting thread's
/// refreshes (about 150 ms of CPU a frame) otherwise crowd the 16 processors of the cache die
/// with the title's threads, the submitting thread and the copy-back's 8. Not in any key.
static HELPERS_ANY_CORE: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_HELPERS_ANY_CORE");

/// The value of `VICTORY_HELPERS_ANY_CORE` last applied (`u8::MAX`: none yet).
static HELPERS_APPLIED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(u8::MAX);

/// The processors a thread that asked is told: `own` for the submitting thread when it has a
/// core of its own, none (any) for a helper while `any` holds, else `helpers`.
fn target_for<'a>(lane: bool, helper: bool, own: Option<&'a [u32]>, helpers: &'a [u32], any: bool) -> &'a [u32] {
    match own {
        Some(own) if lane => own,
        _ if helper && any => &[],
        _ => helpers,
    }
}

/// Applies `VICTORY_HELPERS_ANY_CORE` when it changed since the last call (once per frame line).
pub(crate) fn helpers_tick() {
    use std::sync::atomic::Ordering::Relaxed;
    let now = u8::from(HELPERS_ANY_CORE.get_bool());
    let last = HELPERS_APPLIED.swap(now, Relaxed);
    if last == now || (last == u8::MAX && now == 0) {
        return;
    }
    settle();
    tracing::info!(
        any = now == 1,
        "helper threads' processors (VICTORY_HELPERS_ANY_CORE={now}): {}",
        if now == 1 { "any core" } else { "the fast cores, as asked" }
    );
}

/// What the threads of the process, and those that asked, are told now.
fn settle() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, SetProcessDefaultCpuSets, SetThreadSelectedCpuSets,
    };
    if stage() == 0 || crate::ccd_place::is_placed() {
        return;
    }
    let sets = cpu_sets();
    let fast = fast_of(&sets);
    let one = one_core(&sets).filter(|_| lane_core());
    let others: &[u32] = one.as_ref().map_or(&[], |o| &o.1);
    let null = std::ptr::null::<u32>();
    // (critpath #88) `VICTORY_OWN_CPUS` owns the process's default sets while it is on.
    if !crate::title_threads::own_active() {
        let at = if others.is_empty() {
            null
        } else {
            others.as_ptr()
        };
        // SAFETY: our own process and the system's own set ids (none: all).
        unsafe { SetProcessDefaultCpuSets(GetCurrentProcess(), at, others.len() as u32) };
    }
    let helpers: Vec<u32> = match &one {
        Some((own, _)) => fast
            .iter()
            .copied()
            .filter(|id| !own.contains(id))
            .collect(),
        None => fast.clone(),
    };
    let any = HELPERS_ANY_CORE.get_bool();
    let asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
    for &(thread, lane, helper) in asked.iter() {
        let target = target_for(lane, helper, one.as_ref().map(|o| o.0.as_slice()), &helpers, any);
        let at = if target.is_empty() {
            null
        } else {
            target.as_ptr()
        };
        // SAFETY: a handle kept open, and the system's own set ids (none: clear).
        unsafe { SetThreadSelectedCpuSets(thread as _, at, target.len() as u32) };
    }
    let threads = asked.len();
    drop(asked);
    tracing::info!(
        on = one.is_some(),
        core = ?one.as_ref().map(|o| &o.0),
        "the submitting thread has a core of its own (VICTORY_LANE_CORE)"
    );
    tracing::info!(
        fast = fast.len(),
        of = sets.len(),
        by_cache = fast_by_class(&sets).is_empty() && !fast.is_empty(),
        threads,
        "our threads' processors (VICTORY_CACHE_CORES)"
    );
}

/// `VICTORY_FAST_CORES`: 0: no thread asks; 1: the threads a frame waits for
/// one by one; 2 (the default): the threads they share their work with too.
fn stage() -> u32 {
    static STAGE: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *STAGE.get_or_init(|| {
        std::env::var("VICTORY_FAST_CORES")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(2)
    })
}

/// Asks the system to run the calling thread, which a frame waits for, on
/// the fast cores only, where the processor has two kinds (or two caches of
/// different sizes, [`cache_cores`]). (A selection of processors is a
/// preference the scheduler keeps unless nothing of it is free.)
pub(crate) fn keep_on_fast_cores() {
    crate::priority::helper();
    if crate::ccd_place::is_placed() {
        return;
    }
    if crate::topology::vcache_pin_enabled() {
        let current = std::thread::current();
        crate::topology::pin_hot(current.name().unwrap_or("thread"));
        return;
    }
    ask(1);
}

/// [`keep_on_fast_cores`] for one of the threads a submission's preparing or
/// a landing shares its work with.
pub(crate) fn keep_helper_on_fast_cores() {
    crate::priority::helper();
    // With V-Cache placement on (`crate::topology`), wide copy/merge worker pools stay unpinned
    // so 24+ bulk workers never oversubscribe CCD0's 8 cores or evict the
    // 96 MiB 3D V-Cache.
    if crate::ccd_place::is_placed() || crate::topology::vcache_pin_enabled() {
        return;
    }
    ask(2);
}

fn ask(from: u32) {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThreadId, OpenThread, THREAD_SET_LIMITED_INFORMATION,
    };
    if stage() < from {
        return;
    }
    thread_local! {
        static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if DONE.with(|done| done.replace(true)) {
        return;
    }
    static FAST: std::sync::OnceLock<(Vec<u32>, usize)> = std::sync::OnceLock::new();
    let (fast, of) = FAST.get_or_init(|| {
        let sets = cpu_sets();
        (fast_of(&sets), sets.len())
    });
    // All alike (or nothing known, or `VICTORY_CACHE_CORES=0`): nothing to ask for.
    if fast.is_empty() {
        return;
    }
    let current = std::thread::current();
    let what = current.name().unwrap_or("thread");
    // SAFETY: our own thread; the handle stays open.
    let thread = unsafe { OpenThread(THREAD_SET_LIMITED_INFORMATION, 0, GetCurrentThreadId()) };
    if thread.is_null() {
        tracing::warn!(what, error = %std::io::Error::last_os_error(), "the thread could not be kept on the fast cores");
        return;
    }
    ASKED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((thread as usize, what == "victory-submit", from == 2));
    settle();
    tracing::info!(
        what,
        fast = fast.len(),
        of,
        "the thread is kept on the fast cores (VICTORY_FAST_CORES=0: not)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fast_cores_are_those_of_the_best_class_if_there_is_a_worse_one() {
        assert_eq!(
            fast_by_class(&[(256, 1, 0), (257, 1, 0), (258, 0, 2)]),
            [256, 257]
        );
        assert!(fast_by_class(&[(256, 0, 0), (257, 0, 1)]).is_empty());
        assert!(one_core(&[(256, 1, 0), (257, 1, 0), (258, 0, 2)]).is_none());
        let eight: Vec<(u32, u8, u8)> = (0..16)
            .map(|n| (n, 1, n as u8 / 2 * 2))
            .chain((16..24).map(|n| (n, 0, n as u8)))
            .collect();
        let (own, others) = one_core(&eight).unwrap();
        assert_eq!((own, others.len()), (vec![14, 15], 22));
        assert!(fast_by_class(&[]).is_empty());
        assert!(!cpu_sets().is_empty());
        std::thread::Builder::new()
            .name("test".into())
            .spawn(keep_on_fast_cores)
            .unwrap()
            .join()
            .unwrap();
        std::thread::Builder::new()
            .name("test-helper".into())
            .spawn(keep_helper_on_fast_cores)
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn helpers_run_anywhere_only_with_the_switch_and_the_lane_keeps_its_core() {
        let own = [14u32, 15];
        let helpers = [0u32, 1, 2, 3];
        assert_eq!(target_for(false, true, None, &helpers, false), helpers);
        assert!(target_for(false, true, None, &helpers, true).is_empty());
        assert!(target_for(false, true, Some(&own), &helpers, true).is_empty());
        // The threads a frame waits for one by one keep the fast cores.
        assert_eq!(target_for(false, false, None, &helpers, true), helpers);
        assert_eq!(target_for(true, false, Some(&own), &helpers, true), own);
        assert_eq!(target_for(true, false, None, &helpers, true), helpers);
    }

    const MB: u32 = 1 << 20;

    /// `n` sets of one class, two to a core, from id 256.
    fn alike(n: u32) -> Vec<(u32, u8, u8)> {
        (0..n).map(|i| (256 + i, 0, (i / 2) as u8)).collect()
    }

    #[test]
    fn the_largest_cache_is_fast_only_where_the_caches_differ() {
        // Two complexes, one with the stacked cache (9950X3D: 16 sets each).
        let sets = alike(32);
        let l3: Vec<(u32, u32)> = (0..32)
            .map(|i| (256 + i, if i < 16 { 96 * MB } else { 32 * MB }))
            .collect();
        assert_eq!(fast_by_cache(&sets, &l3), (256..272).collect::<Vec<_>>());
        // The stacked cache on the second complex: that one.
        let flipped: Vec<(u32, u32)> = (0..32)
            .map(|i| (256 + i, if i < 16 { 32 * MB } else { 96 * MB }))
            .collect();
        assert_eq!(
            fast_by_cache(&sets, &flipped),
            (272..288).collect::<Vec<_>>()
        );
        // Two complexes alike (9950X): nothing.
        let even: Vec<(u32, u32)> = (0..32).map(|i| (256 + i, 32 * MB)).collect();
        assert!(fast_by_cache(&sets, &even).is_empty());
        // One complex (7800X3D, 9800X3D): nothing.
        let one: Vec<(u32, u32)> = (0..16).map(|i| (256 + i, 96 * MB)).collect();
        assert!(fast_by_cache(&alike(16), &one).is_empty());
        // Caches not known: nothing.
        assert!(fast_by_cache(&sets, &[]).is_empty());
        assert!(fast_by_cache(&sets, &l3[..16]).is_empty());
        // A larger cache of under eight sets: nothing.
        let few: Vec<(u32, u32)> = (0..32)
            .map(|i| (256 + i, if i < 4 { 64 * MB } else { 32 * MB }))
            .collect();
        assert!(fast_by_cache(&sets, &few).is_empty());
    }

    #[test]
    fn two_kinds_of_cores_still_go_by_their_class() {
        // Eight fast cores (two sets each) and eight slow ones, the caches
        // told to differ too: the class decides, whatever the caches say.
        let sets: Vec<(u32, u8, u8)> = (0..16)
            .map(|n| (n, 1, n as u8 / 2 * 2))
            .chain((16..24).map(|n| (n, 0, n as u8)))
            .collect();
        assert_eq!(fast_sets(&sets, true), (0..16).collect::<Vec<_>>());
        assert_eq!(fast_sets(&sets, false), (0..16).collect::<Vec<_>>());
    }
}
