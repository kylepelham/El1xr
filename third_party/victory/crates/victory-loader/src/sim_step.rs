//! (El1xr, physdetach #470) `VICTORY_SIM_MAX_STEP_MS=<100|125|200|250>` (Live,
//! the title's own 1/15 s without it): the longest step the title's game
//! timers take in one frame.
//!
//! game_scarlett_master.exe 1.0.2.1, image offsets. +0x22264d0 runs once a
//! frame: it measures the real time since the last frame
//! (`QueryPerformanceCounter`), combines the six time-scale slots
//! (+0x6dd88f0..+0x6dd8908, `SET_TIME_SCALE`'s is +0x6dd88f4) and steps each
//! timer with +0x2226040: clipped timers take `clamp(real, floor, ceiling)`
//! times the scale, the floor `1 / rate` (+0x6849844, see `frame_rate`) and
//! the ceiling the constant 1/15 s at +0x6159ec0. The game timer is
//! +0xabbef40 (`+0` ms, `+4` frames, `+0xc` step s, `+0x10` step ms, `+0x14`
//! 1/step). A frame longer than 66.7 ms therefore moves game time only
//! 66.7 ms: below 15 fps, and on every hitch over 66.7 ms, the world runs in
//! slow motion against the wall clock and the audio.
//!
//! Here the two loads of that ceiling (`vmovss xmm, [rip+d]`, +0x2226045 in
//! the step and +0x2226833 for the timer +0x22264d0 steps itself) are
//! pointed at another constant of the image's `.rdata` holding the asked
//! ceiling: only the 4-byte displacement changes, and only after the
//! instruction's bytes and the new constant's value are checked. Back to
//! the title's constant when the switch is cleared.

#[cfg(windows)]
use std::sync::atomic::{AtomicUsize, Ordering};

/// A load of the ceiling: where the instruction starts and its bytes (the
/// last four are the displacement).
pub struct Site {
    pub at: usize,
    pub bytes: [u8; 8],
}

/// The two loads of the title's ceiling.
pub const SITES: [Site; 2] = [
    // +0x2226040: vmovss xmm3, [rip+0x3f33e73]
    Site {
        at: 0x2226045,
        bytes: [0xc5, 0xfa, 0x10, 0x1d, 0x73, 0x3e, 0xf3, 0x03],
    },
    // +0x22264d0: vmovss xmm0, [rip+0x3f33685]
    Site {
        at: 0x2226833,
        bytes: [0xc5, 0xfa, 0x10, 0x05, 0x85, 0x36, 0xf3, 0x03],
    },
];

/// A ceiling: milliseconds, the `.rdata` constant that holds it, its value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ceiling {
    pub ms: u32,
    pub at: usize,
    pub value: f32,
}

/// The title's own ceiling, 1/15 s.
pub const TITLE: Ceiling = Ceiling {
    ms: 67,
    at: 0x6159ec0,
    value: 1.0 / 15.0,
};

/// The ceilings that can be asked for (existing constants of the image).
pub const CEILINGS: [Ceiling; 4] = [
    Ceiling {
        ms: 100,
        at: 0x6159dfc,
        value: 0.1,
    },
    Ceiling {
        ms: 125,
        at: 0x615a6b8,
        value: 0.125,
    },
    Ceiling {
        ms: 200,
        at: 0x6159f8c,
        value: 0.2,
    },
    Ceiling {
        ms: 250,
        at: 0x6159ca4,
        value: 0.25,
    },
];

/// The setting's name.
pub const SETTING: &str = "VICTORY_SIM_MAX_STEP_MS";

/// `100` → that ceiling; empty, `0` or `67` → the title's; anything else
/// `None`.
pub fn parse(spec: &str) -> Option<Ceiling> {
    match spec.trim() {
        "" | "0" | "67" => Some(TITLE),
        v => {
            let ms = v.parse::<u32>().ok()?;
            CEILINGS.iter().copied().find(|c| c.ms == ms)
        }
    }
}

/// The displacement that makes the load at `site_at` (8 bytes long) read
/// `target`.
pub fn displacement(site_at: usize, target: usize) -> Option<i32> {
    i32::try_from(target as i64 - (site_at as i64 + 8)).ok()
}

/// What became of a site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pointed {
    Done,
    /// Its bytes are not a load of one of the known ceilings: left alone.
    Differs,
    Failed(&'static str),
}

/// Points each of `sites` (as `SITES` lays them out against `title`) at
/// `to`, whichever of `known` it reads now.
///
/// # Safety
/// The image of `size` bytes at `base` is mapped.
#[cfg(windows)]
pub unsafe fn point(
    base: usize,
    size: usize,
    sites: &[Site],
    title: Ceiling,
    known: &[Ceiling],
    to: Ceiling,
) -> Vec<Pointed> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if to.at.checked_add(4).is_none_or(|end| end > size) {
        return vec![Pointed::Failed("ceiling outside the image"); sites.len()];
    }
    // SAFETY: inside the mapped image (checked above), an f32 of `.rdata`.
    let value = unsafe { ((base + to.at) as *const f32).read_unaligned() };
    if value.to_bits() != to.value.to_bits() {
        return vec![
            Pointed::Failed("the ceiling's constant is not the value expected");
            sites.len()
        ];
    }
    sites
        .iter()
        .map(|site| {
            if site.at.checked_add(8).is_none_or(|end| end > size) {
                return Pointed::Failed("outside the image");
            }
            let at = base + site.at;
            // SAFETY: inside the mapped image (checked above).
            let there = unsafe { std::slice::from_raw_parts(at as *const u8, 8) };
            let reads = |c: &Ceiling| {
                displacement(site.at, c.at).is_some_and(|d| there[4..] == d.to_le_bytes())
            };
            if there[..4] != site.bytes[..4] || !(reads(&title) || known.iter().any(reads)) {
                return Pointed::Differs;
            }
            let Some(d) = displacement(site.at, to.at) else {
                return Pointed::Failed("ceiling out of reach");
            };
            let mut old = 0;
            // SAFETY: the displacement's 4 bytes, made writable for this and
            // put back; one aligned-or-not store inside a cache line.
            unsafe {
                if VirtualProtect((at + 4) as *const _, 4, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                    return Pointed::Failed("Windows would not make it writable");
                }
                ((at + 4) as *mut [u8; 4]).write_volatile(d.to_le_bytes());
                VirtualProtect((at + 4) as *const _, 4, old, &mut old);
                FlushInstructionCache(GetCurrentProcess(), at as *const _, 8);
            }
            Pointed::Done
        })
        .collect()
}

#[cfg(windows)]
static BASE: AtomicUsize = AtomicUsize::new(0);
#[cfg(windows)]
static SIZE: AtomicUsize = AtomicUsize::new(0);

/// Applies `spec` to the title's image armed by [`arm`].
#[cfg(windows)]
fn set(spec: &str) {
    let (base, size) = (BASE.load(Ordering::Relaxed), SIZE.load(Ordering::Relaxed));
    let Some(to) = parse(spec) else {
        tracing::warn!(
            value = spec,
            "{SETTING}: want 100, 125, 200 or 250 (empty: the title's 67); unchanged"
        );
        return;
    };
    if base == 0 {
        return;
    }
    // SAFETY: `arm` stored the title's mapped image.
    let done = unsafe { point(base, size, &SITES, TITLE, &CEILINGS, to) };
    let pointed = done.iter().filter(|d| **d == Pointed::Done).count();
    if pointed == SITES.len() {
        tracing::info!(
            ceiling_ms = to.ms,
            step_s = to.value,
            "sim step: the title's game timers take at most this step per frame ({SETTING})"
        );
    } else {
        tracing::warn!(
            ceiling_ms = to.ms,
            ?done,
            "sim step: not every load of the ceiling changed ({SETTING})"
        );
    }
}

/// Keeps the title's image for the setting, applies it if set, and changes
/// it live after.
///
/// # Safety
/// The image of `size` bytes at `base` is the title's and stays mapped.
#[cfg(windows)]
pub unsafe fn arm(base: usize, size: usize) {
    BASE.store(base, Ordering::Relaxed);
    SIZE.store(size, Ordering::Relaxed);
    if let Some(v) = victory_core::settings::get(SETTING).filter(|v| !v.trim().is_empty()) {
        set(&v);
    }
    victory_core::settings::on_change("VICTORY_SIM_MAX_STEP_MS", set);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ceilings_parse() {
        assert_eq!(parse(""), Some(TITLE));
        assert_eq!(parse(" 67 "), Some(TITLE));
        assert_eq!(parse("0"), Some(TITLE));
        assert_eq!(parse("125").map(|c| c.ms), Some(125));
        assert_eq!(parse("90"), None);
        assert_eq!(parse("fast"), None);
    }

    /// The sites' displacements read the title's ceiling, and every ceiling
    /// is in reach of both.
    #[test]
    fn the_sites_load_the_titles_ceiling() {
        for site in &SITES {
            assert_eq!(&site.bytes[..3], &[0xc5, 0xfa, 0x10], "vmovss xmm, m32");
            assert_eq!(site.bytes[3] & 0xc7, 0x05, "rip-relative");
            assert_eq!(
                Some(i32::from_le_bytes(site.bytes[4..].try_into().unwrap())),
                displacement(site.at, TITLE.at)
            );
            for c in &CEILINGS {
                assert!(displacement(site.at, c.at).is_some());
            }
        }
        assert!(
            CEILINGS
                .iter()
                .all(|c| (c.value * 1000.0).round() as u32 == c.ms)
        );
    }

    /// In a small image of our own: a load of the title's constant moves to
    /// the asked one and back, a load of something else is left alone, and
    /// a constant of the wrong value changes nothing.
    #[cfg(windows)]
    #[test]
    fn loads_move_between_ceilings() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree,
        };
        const SIZE: usize = 0x10000;
        let title = Ceiling {
            ms: 67,
            at: 0x8000,
            value: 1.0 / 15.0,
        };
        let known = [
            Ceiling {
                ms: 100,
                at: 0x8010,
                value: 0.1,
            },
            Ceiling {
                ms: 200,
                at: 0x8020,
                value: 0.2,
            },
        ];
        let load = |at: usize, reg: u8, target: usize| {
            let d = displacement(at, target).unwrap().to_le_bytes();
            Site {
                at,
                bytes: [0xc5, 0xfa, 0x10, reg, d[0], d[1], d[2], d[3]],
            }
        };
        let sites = [
            load(0x100, 0x1d, title.at),
            load(0x200, 0x05, title.at),
            load(0x300, 0x05, 0x8030),
        ];
        // SAFETY: fresh memory of our own.
        unsafe {
            let place = VirtualAlloc(
                std::ptr::null(),
                SIZE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            ) as *mut u8;
            assert!(!place.is_null());
            for s in &sites {
                std::ptr::copy_nonoverlapping(s.bytes.as_ptr(), place.add(s.at), 8);
            }
            for c in [title, known[0], known[1]] {
                (place.add(c.at) as *mut f32).write(c.value);
            }
            (place.add(0x8030) as *mut f32).write(0.5);
            let base = place as usize;
            let read = |at: usize| std::slice::from_raw_parts(place.add(at + 4), 4).to_vec();
            let done = point(base, SIZE, &sites, title, &known, known[1]);
            assert_eq!(done, [Pointed::Done, Pointed::Done, Pointed::Differs]);
            assert_eq!(
                read(0x100),
                displacement(0x100, known[1].at).unwrap().to_le_bytes()
            );
            assert_eq!(
                read(0x200),
                displacement(0x200, known[1].at).unwrap().to_le_bytes()
            );
            assert_eq!(read(0x300), sites[2].bytes[4..]);
            // Back to the title's.
            assert_eq!(
                point(base, SIZE, &sites[..2], title, &known, title),
                [Pointed::Done, Pointed::Done]
            );
            assert_eq!(read(0x100), sites[0].bytes[4..]);
            // A constant that does not hold its value: nothing moves.
            let wrong = Ceiling {
                ms: 125,
                at: 0x8030,
                value: 0.125,
            };
            assert!(matches!(
                point(base, SIZE, &sites[..2], title, &known, wrong)[0],
                Pointed::Failed(_)
            ));
            assert_eq!(read(0x100), sites[0].bytes[4..]);
            VirtualFree(place.cast(), 0, MEM_RELEASE);
        }
    }
}
