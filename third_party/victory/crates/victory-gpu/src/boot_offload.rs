//! (bootfast) `VICTORY_BOOT_OFFLOAD` (restart, off by default): under gpud's
//! `ANYXBOXX_SPLIT_CCD=1` the game starts with its process affinity on the
//! V-Cache CCD (0xFFFF: logical processors 0-15), and our 28 pipeline workers
//! and 4 translate-ahead threads share those 16 processors with the title
//! while the boot's translation burst runs: in pair 013310763 (r13) a launch
//! whose burst fell in frame 2 (41.7 s of "shader translate" over all threads
//! in one second) had a 2.9 s frame 2 and a 1.3 s frame 3, the presenting
//! thread waiting for the title's work; one whose burst came a second later
//! had a 0.27 s frame 2.
//!
//! With it, when the process starts restricted to a part of the machine's
//! processors (and only then: unrestricted, nothing changes):
//! - the process affinity is widened to every processor, and the process
//!   default CPU sets are set to the processors it started on, so every thread
//!   that does not choose (the title's, ours) stays where it was;
//! - the pipeline workers and translate-ahead threads select the other
//!   processors (CCD1, which the builds share at below-normal priority);
//! - `1`: until the world's first frame; each such thread goes back to the
//!   process default at its next piece of work after it. `2`: for good.
//!
//! Nothing a thread makes changes, only where it runs: not in any cache key.
//! Not with `VICTORY_CCD_PLACE` (which places the process itself and refuses a
//! restricted affinity).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) const VAR: &str = "VICTORY_BOOT_OFFLOAD";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Off,
    UntilWorld,
    Always,
}

pub(crate) fn parse_mode(value: Option<&str>) -> Mode {
    match value.map(str::trim) {
        Some("1") => Mode::UntilWorld,
        Some("2") => Mode::Always,
        _ => Mode::Off,
    }
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| parse_mode(std::env::var(VAR).ok().as_deref()))
}

/// The CPU set ids of the processors outside the affinity the process started
/// with, once [`start`] widened it.
static OTHER: OnceLock<Vec<u32>> = OnceLock::new();
static WIDENED: AtomicBool = AtomicBool::new(false);

/// The sets `(id, logical)` split by the starting affinity mask `ours`: those
/// on it (the process default) and the rest (for the offloaded threads). `None`
/// when `ours` covers every set or none.
pub(crate) fn split(sets: &[(u32, u8)], ours: usize) -> Option<(Vec<u32>, Vec<u32>)> {
    let (on, off): (Vec<&(u32, u8)>, Vec<&(u32, u8)>) = sets.iter().partition(|s: &&(u32, u8)| {
        (s.1 as u32) < usize::BITS && ours & (1usize << s.1) != 0
    });
    if on.is_empty() || off.is_empty() {
        return None;
    }
    Some((
        on.iter().map(|s| s.0).collect(),
        off.iter().map(|s| s.0).collect(),
    ))
}

/// At title startup (with [`crate::place_process`]): widens a restricted
/// process affinity as the module says.
pub(crate) fn start() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessAffinityMask, SetProcessAffinityMask, SetProcessDefaultCpuSets,
    };
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let m = mode();
        if m == Mode::Off || crate::ccd_place::is_placed() {
            return;
        }
        let (mut ours, mut all) = (0usize, 0usize);
        // SAFETY: queries this process's own affinity masks.
        if unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut ours, &mut all) } == 0 {
            return;
        }
        let sets: Vec<(u32, u8)> = crate::cores::cpu_records()
            .iter()
            .filter(|r| all & (1usize << r.logical) != 0)
            .map(|r| (r.id, r.logical))
            .collect();
        let Some((on, off)) = split(&sets, ours) else {
            tracing::info!(mask = %format!("{ours:#x}"), "{VAR}: the process may use every processor: nothing to offload");
            return;
        };
        // SAFETY: our own process and valid system CPU set ids, then the system's own mask.
        let default_ok = unsafe { SetProcessDefaultCpuSets(GetCurrentProcess(), on.as_ptr(), on.len() as u32) } != 0;
        if !default_ok {
            tracing::warn!(error = %std::io::Error::last_os_error(), "{VAR}: SetProcessDefaultCpuSets refused: not offloaded");
            return;
        }
        // SAFETY: as above.
        if unsafe { SetProcessAffinityMask(GetCurrentProcess(), all) } == 0 {
            tracing::warn!(error = %std::io::Error::last_os_error(), "{VAR}: the affinity could not be widened: not offloaded");
            // SAFETY: clears the default sets again.
            unsafe { SetProcessDefaultCpuSets(GetCurrentProcess(), std::ptr::null(), 0) };
            return;
        }
        let others = off.len();
        let _ = OTHER.set(off);
        WIDENED.store(true, Ordering::Release);
        tracing::info!(
            mask = %format!("{ours:#x}"),
            widened_to = %format!("{all:#x}"),
            others,
            mode = ?m,
            "{VAR}: process default kept on the processors it started on; pipeline workers and translate-ahead threads on the others"
        );
    });
}

thread_local! {
    static OFFLOADED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// On a pipeline worker or translate-ahead thread, before each piece of work:
/// moves it to the other processors (once), or back to the process default
/// once the world is up with mode `1`.
pub(crate) fn place_worker(what: &str) {
    if !WIDENED.load(Ordering::Acquire) {
        return;
    }
    let want = wanted(mode(), crate::load_rate::in_world());
    if OFFLOADED.with(std::cell::Cell::get) == want {
        return;
    }
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadSelectedCpuSets};
    let Some(other) = OTHER.get() else {
        return;
    };
    // SAFETY: our own thread and valid system CPU set ids (or none: the process default).
    let ok = unsafe {
        if want {
            SetThreadSelectedCpuSets(GetCurrentThread(), other.as_ptr(), other.len() as u32)
        } else {
            SetThreadSelectedCpuSets(GetCurrentThread(), std::ptr::null(), 0)
        }
    } != 0;
    if !ok {
        let error = std::io::Error::last_os_error();
        tracing::warn!(what, want, %error, "{VAR}: thread not moved");
    }
    // Once either way: a refused move is not tried again for every piece of work.
    OFFLOADED.with(|o| o.set(want));
}

fn wanted(mode: Mode, in_world: bool) -> bool {
    match mode {
        Mode::Off => false,
        Mode::UntilWorld => !in_world,
        Mode::Always => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mode_reads_one_and_two() {
        assert_eq!(parse_mode(None), Mode::Off);
        assert_eq!(parse_mode(Some("0")), Mode::Off);
        assert_eq!(parse_mode(Some("1")), Mode::UntilWorld);
        assert_eq!(parse_mode(Some(" 2 ")), Mode::Always);
        assert_eq!(parse_mode(Some("yes")), Mode::Off);
    }

    #[test]
    fn workers_go_back_at_the_world_only_with_mode_one() {
        assert!(wanted(Mode::UntilWorld, false));
        assert!(!wanted(Mode::UntilWorld, true));
        assert!(wanted(Mode::Always, true));
        assert!(!wanted(Mode::Off, false));
    }

    #[test]
    fn the_sets_split_by_the_starting_affinity() {
        let sets: Vec<(u32, u8)> = (0..32).map(|i| (256 + i as u32, i)).collect();
        let (on, off) = split(&sets, 0xffff).expect("split");
        assert_eq!(on, (256..272).collect::<Vec<_>>());
        assert_eq!(off, (272..288).collect::<Vec<_>>());
        assert_eq!(
            split(&sets, 0xffff_ffff),
            None,
            "unrestricted: nothing to offload"
        );
        assert_eq!(split(&sets, 0), None);
    }
}
