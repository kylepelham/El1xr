//! (lowmem #463) `VICTORY_CACHE_FILES=1` (Live, off by default): the display driver's shader
//! cache files mapped into the process are taken out of its working set once it has read them,
//! 90 s after the switch is first seen on and every 5 minutes after (`VICTORY_CACHE_FILES_S=
//! <first>,<every>` in seconds: a test), on a thread of its own.
//!
//! NVIDIA's driver maps its compiled-shader files (`*.nvph`, its `DXCache` folder) whole into
//! the process; making the title's pipelines reads most of them and the pages stay resident:
//! 13.1 GB of a 40 GB working set on Neo's test PC. They are a file's pages, unchanged: out of
//! the working set they are free memory at once, and a page read again comes back from
//! Windows' cache of the file. Only mappings of 64 MiB and more above the title's window
//! (`1 << 40`) are asked about, by the name of the file behind them.
//!
//! Port of KyleS98/VIctory-Neo bc395603 (GPL-3.0; there 33,049 -> 27,144 and 16,555 -> 737 MB
//! in 0.8-1.0 s, frames unchanged; off by default there for one run in seven that stood still
//! 7 s after its pass). Line: `driver shader cache files taken out`.
//!
//! Neo later traced a 101 s stand-still to exactly this (18231b9b, c14deeac: the driver's
//! `NvMemMapStoragex.dll` holding its lock over these files' pages just taken out, while
//! pipelines were made) and withdrew it. A pass here waits until no host pipeline was made or
//! loaded for [`QUIET_MS`] and none waits (`driver_quiet`); still not advised.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use victory_core::settings::Live;

static ON: Live = Live::flag("VICTORY_CACHE_FILES");

static BUSY: AtomicBool = AtomicBool::new(false);
/// When the next pass is due (ms; 0: not armed yet).
static NEXT: AtomicU64 = AtomicU64::new(0);
static PASSES: AtomicU64 = AtomicU64::new(0);

/// The driver left alone this long before a pass (Neo's minute).
const QUIET_MS: u64 = 60_000;
const FIRST: u64 = 90_000;
const EVERY: u64 = 300_000;
/// Mappings smaller than this are not asked about.
const SMALLEST: usize = 64 << 20;
/// The title's window ends here (`xmem.rs` `address_range`); the host's mappings lie above.
const HOST_FROM: usize = 1 << 40;

fn times() -> (u64, u64) {
    static TIMES: OnceLock<(u64, u64)> = OnceLock::new();
    *TIMES.get_or_init(|| parse_times(std::env::var("VICTORY_CACHE_FILES_S").ok().as_deref()))
}

fn parse_times(value: Option<&str>) -> (u64, u64) {
    let mut parts = value
        .into_iter()
        .flat_map(|v| v.split(','))
        .map(|p| p.trim().parse::<u64>().ok());
    match (parts.next().flatten(), parts.next().flatten()) {
        (Some(first), Some(every)) if every >= 1 => (first * 1000, every * 1000),
        _ => (FIRST, EVERY),
    }
}

/// Whether a mapped file of that name is a shader cache file of the display driver.
fn is_cache(name: &str) -> bool {
    name.rsplit(['\\', '/'])
        .next()
        .is_some_and(|file| file.len() > 5 && file.to_ascii_lowercase().ends_with(".nvph"))
}

/// Asked every few seconds (the commit line).
pub(crate) fn look(quiet: u64) {
    if !ON.get_bool() {
        NEXT.store(0, Relaxed);
        return;
    }
    let now = crate::host::now_ms().max(1);
    let next = NEXT.load(Relaxed);
    if next == 0 {
        NEXT.store(now + times().0, Relaxed);
        return;
    }
    if now < next || quiet < QUIET_MS || BUSY.swap(true, Relaxed) {
        return;
    }
    NEXT.store(now + times().1, Relaxed);
    let spawned = std::thread::Builder::new()
        .name("victory-cache-files".into())
        .spawn(|| {
            pass();
            BUSY.store(false, Relaxed);
        });
    if spawned.is_err() {
        BUSY.store(false, Relaxed);
    }
}

fn working_set() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: our own process and a sized structure.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    c.WorkingSetSize as u64
}

fn pass() {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_MAPPED, MEMORY_BASIC_INFORMATION, VirtualQuery, VirtualUnlock,
    };
    use windows_sys::Win32::System::ProcessStatus::K32GetMappedFileNameW;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let began = std::time::Instant::now();
    let before = working_set();
    let (mut files, mut bytes) = (0u32, 0u64);
    let mut at = HOST_FROM;
    // SAFETY (the whole loop): questions about our own address space; for a mapping of a cache
    // file, `VirtualUnlock` of pages not locked takes them out of the working set and changes
    // nothing they hold.
    unsafe {
        let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
        while VirtualQuery(
            at as *const _,
            &mut info,
            size_of::<MEMORY_BASIC_INFORMATION>(),
        ) != 0
        {
            let (base, size) = (info.BaseAddress as usize, info.RegionSize);
            if info.State == MEM_COMMIT && info.Type == MEM_MAPPED && size >= SMALLEST {
                let mut name = [0u16; 520];
                let n = K32GetMappedFileNameW(
                    GetCurrentProcess(),
                    base as *const _,
                    name.as_mut_ptr(),
                    name.len() as u32,
                ) as usize;
                if n > 0 && is_cache(&String::from_utf16_lossy(&name[..n.min(name.len())])) {
                    files += 1;
                    bytes += size as u64;
                    // In pieces: no other thread's memory call waits long behind one.
                    let mut piece = base;
                    while piece < base + size {
                        let len = (base + size - piece).min(64 << 20);
                        VirtualUnlock(piece as *mut _, len);
                        piece += len;
                    }
                }
            }
            let Some(next) = base.checked_add(size.max(0x1000)) else {
                break;
            };
            at = next;
        }
    }
    let n = PASSES.fetch_add(1, Relaxed) + 1;
    let after = working_set();
    if n == 1 || before.saturating_sub(after) >= 1 << 30 {
        tracing::info!(
            "driver shader cache files taken out of the process's memory (VICTORY_CACHE_FILES): {files} mapped, {} MB, in {} ms; {} -> {} MB in the working set, {} MB of the PC free now (pass {n})",
            bytes >> 20,
            began.elapsed().as_millis(),
            before >> 20,
            after >> 20,
            crate::host::available_physical_ram().unwrap_or(0) >> 20,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_drivers_shader_cache_files_are_told_by_their_name() {
        assert!(is_cache(
            r"\Device\HarddiskVolume3\Users\x\AppData\Local\NVIDIA\DXCache\0002a9ddd953f4b6.nvph"
        ));
        assert!(is_cache("33CBA9DDD953F4B6.NVPH"));
        assert!(!is_cache(
            r"\Device\HarddiskVolume3\cache\host-pipelines.bin"
        ));
        assert!(!is_cache(r"\Device\HarddiskVolume3\a.nvph\shaders.rpf"));
        assert!(!is_cache(".nvph"));
        assert!(!is_cache(""));
    }

    #[test]
    fn the_times_default_to_90_s_and_5_minutes() {
        assert_eq!(parse_times(None), (90_000, 300_000));
        assert_eq!(parse_times(Some("5, 6")), (5_000, 6_000));
        assert_eq!(parse_times(Some("5,0")), (90_000, 300_000));
    }

    /// A pass over this process (no driver cache mapped) finds nothing and changes nothing.
    #[test]
    fn a_pass_without_cache_files_takes_nothing() {
        pass();
        assert!(PASSES.load(Relaxed) >= 1);
    }

    #[test]
    fn the_switch_is_live_and_defaults_off() {
        victory_core::settings::check_live(
            "VICTORY_CACHE_FILES",
            "1",
            || ON.get_bool(),
            false,
            true,
        );
    }
}
