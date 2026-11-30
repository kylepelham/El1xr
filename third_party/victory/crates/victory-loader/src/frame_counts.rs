//! (El1xr, physdetach #470) `VICTORY_SIM_FRAME_COUNTS=1` (Live, off without
//! it): the title's longest timeouts counted in frames scaled to the target
//! rate (`VICTORY_SIM_TARGET_FPS`), so they last as long in seconds at 60 as
//! at 30.
//!
//! game_scarlett_master.exe 1.0.2.1, image offsets, read statically
//! (physdetach r3, dev/re_30fps.md): each site compares `frame - stamp`
//! (the frame counters of the game timers, +0xabbef44 and its kin) with an
//! immediate, or looks back a set number of frames. At 30 fps the counts
//! are seconds (501 frames 16.7 s, 300 10 s, 90 3 s, 59 2 s, 31 1 s, 30 the
//! one-second look-back); at 60 they would run out in half the time. What
//! each guards is not known (no symbols); the count is all that changes,
//! `round(count * rate / 30)`. A one-byte immediate (sign-extended) holds at
//! most 127: a site whose scaled count does not fit keeps the title's and
//! is said so. The 90-frame count (+0x31b2497, one byte) goes through code
//! in padding instead (`frame_count_cave`). Shorter timeouts (3 to 11 frames) and the "every N frames"
//! schedulers are left alone: they work per frame.

#[cfg(windows)]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// A frame count in an instruction: where its immediate is, the bytes of
/// the instruction before it (compared), and the title's count.
pub struct Count {
    pub at: usize,
    pub before: &'static [u8],
    pub wide: bool,
    pub title: u32,
}

/// The six counts in place (the 90-frame one is `frame_count_cave`'s).
pub const COUNTS: [Count; 6] = [
    // cmp eax, 0x1f5 ; jae
    Count {
        at: 0x25e1970,
        before: &[0x3d],
        wide: true,
        title: 501,
    },
    // cmp ecx, 0x12c ; jae
    Count {
        at: 0x5902957,
        before: &[0x81, 0xf9],
        wide: true,
        title: 300,
    },
    // cmp edx, 0x3b
    Count {
        at: 0x3ccb9d9,
        before: &[0x83, 0xfa],
        wide: false,
        title: 59,
    },
    // cmp r8d, 0x3b
    Count {
        at: 0x558bfb9,
        before: &[0x41, 0x83, 0xf8],
        wide: false,
        title: 59,
    },
    // cmp eax, 0x1f
    Count {
        at: 0x2789336,
        before: &[0x83, 0xf8],
        wide: false,
        title: 31,
    },
    // sub ebp, 0x1e ; cmovb (frame - 30, a one-second look-back)
    Count {
        at: 0x4a71eee,
        before: &[0x83, 0xed],
        wide: false,
        title: 30,
    },
];

/// The count for `rate` frames a second; `None` if it does not fit.
pub fn scaled(c: &Count, rate: u32) -> Option<u32> {
    let v = (u64::from(c.title) * u64::from(rate) + 15) / 30;
    let most = if c.wide { i32::MAX as u64 } else { 127 };
    (v <= most).then_some(v as u32)
}

/// What became of a count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Done {
    /// Holds this count now.
    Set(u32),
    /// Too large for its immediate: the title's count.
    TooLarge,
    /// Its bytes are not the ones expected: left alone.
    Differs,
    Failed(&'static str),
}

/// Writes each count of `counts` for `rate` (the title's for 30) in the
/// image of `size` bytes at `base`. A count holding the title's or any
/// earlier scaled value is accepted.
///
/// # Safety
/// The image is mapped. Only the immediates change (one byte, or one 4-byte
/// store), never an opcode.
#[cfg(windows)]
pub unsafe fn write(base: usize, size: usize, counts: &[Count], rate: u32) -> Vec<Done> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    counts
        .iter()
        .map(|c| {
            let width = if c.wide { 4 } else { 1 };
            let start = c.at.wrapping_sub(c.before.len());
            if c.at < c.before.len() || c.at.checked_add(width).is_none_or(|end| end > size) {
                return Done::Failed("outside the image");
            }
            // SAFETY: inside the mapped image (checked above).
            let there = unsafe {
                std::slice::from_raw_parts((base + start) as *const u8, c.before.len() + width)
            };
            if there[..c.before.len()] != *c.before {
                return Done::Differs;
            }
            let now = if c.wide {
                u32::from_le_bytes(there[c.before.len()..].try_into().unwrap_or_default())
            } else {
                u32::from(there[c.before.len()])
            };
            // The title's, or one this module wrote (a scaled count of a rate 30..=120).
            if now != c.title && !(30..=120).any(|r| scaled(c, r) == Some(now)) {
                return Done::Differs;
            }
            let (value, done) = match scaled(c, rate) {
                Some(v) => (v, Done::Set(v)),
                None => (c.title, Done::TooLarge),
            };
            let at = base + c.at;
            let mut old = 0;
            // SAFETY: the immediate's bytes, made writable for this and put back.
            unsafe {
                if VirtualProtect(at as *const _, width, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                    return Done::Failed("Windows would not make it writable");
                }
                if c.wide {
                    (at as *mut u32).write_unaligned(value);
                } else {
                    (at as *mut u8).write_volatile(value as u8);
                }
                VirtualProtect(at as *const _, width, old, &mut old);
                FlushInstructionCache(GetCurrentProcess(), at as *const _, width);
            }
            done
        })
        .collect()
}

#[cfg(windows)]
static BASE: AtomicUsize = AtomicUsize::new(0);
#[cfg(windows)]
static SIZE: AtomicUsize = AtomicUsize::new(0);
/// The counts were changed at least once (off and never changed: nothing to put back).
#[cfg(windows)]
static CHANGED: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
fn on() -> bool {
    victory_core::settings::get("VICTORY_SIM_FRAME_COUNTS").is_some_and(|v| v.trim() == "1")
}

/// Writes the counts for the target rate now (the title's when the switch
/// is off). `sim_target` calls it after each change of the rate.
#[cfg(windows)]
pub fn refresh() {
    let (base, size) = (BASE.load(Ordering::Relaxed), SIZE.load(Ordering::Relaxed));
    if base == 0 {
        return;
    }
    if !on() && !CHANGED.load(Ordering::Relaxed) {
        return;
    }
    CHANGED.store(true, Ordering::Relaxed);
    let rate = if on() {
        crate::sim_target::playing_rate()
    } else {
        crate::frame_rate::PLAYING_RATE
    };
    // SAFETY: `arm` stored the title's mapped image.
    let done = unsafe { write(base, size, &COUNTS, rate) };
    // SAFETY: as above.
    let cave = unsafe { crate::frame_count_cave::write(base, size, rate) };
    let cave_bad = matches!(cave, crate::frame_count_cave::Done::Differs | crate::frame_count_cave::Done::Failed(_));
    if cave_bad
        || done
            .iter()
            .any(|d| matches!(d, Done::Differs | Done::Failed(_)))
    {
        tracing::warn!(
            rate,
            ?done,
            ?cave,
            "sim frame counts: not every count changed (VICTORY_SIM_FRAME_COUNTS)"
        );
    } else {
        tracing::info!(
            rate,
            ?done,
            ?cave,
            "sim frame counts: the title's frame-counted timeouts for this rate (VICTORY_SIM_FRAME_COUNTS)"
        );
    }
}

/// Keeps the title's image, applies the switch if on, and follows it live.
///
/// # Safety
/// The image of `size` bytes at `base` is the title's and stays mapped.
#[cfg(windows)]
pub unsafe fn arm(base: usize, size: usize) {
    BASE.store(base, Ordering::Relaxed);
    SIZE.store(size, Ordering::Relaxed);
    if on() {
        refresh();
    }
    victory_core::settings::on_change("VICTORY_SIM_FRAME_COUNTS", |_| refresh());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_scale_and_fit() {
        let c = |title, wide| Count {
            at: 0,
            before: &[],
            wide,
            title,
        };
        assert_eq!(scaled(&c(501, true), 60), Some(1002));
        assert_eq!(scaled(&c(300, true), 45), Some(450));
        assert_eq!(scaled(&c(90, false), 30), Some(90));
        assert_eq!(
            scaled(&c(90, false), 60),
            None,
            "180 is not a one-byte immediate"
        );
        assert_eq!(scaled(&c(90, false), 42), Some(126));
        assert_eq!(scaled(&c(59, false), 60), Some(118));
        assert_eq!(scaled(&c(59, false), 45), Some(89));
        assert_eq!(scaled(&c(30, false), 120), Some(120));
        for c in &COUNTS {
            assert_eq!(scaled(c, 30), Some(c.title), "30 is the title's");
        }
    }

    /// In memory of our own: the counts go to 60's, back to the title's,
    /// and a site of other bytes is left alone.
    #[cfg(windows)]
    #[test]
    fn counts_written_and_put_back() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
        };
        // SAFETY: fresh memory of our own.
        unsafe {
            let place = VirtualAlloc(
                std::ptr::null(),
                0x1000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!place.is_null());
            let mine = [
                Count {
                    at: 0x101,
                    before: &[0x3d],
                    wide: true,
                    title: 501,
                },
                Count {
                    at: 0x202,
                    before: &[0x83, 0xf8],
                    wide: false,
                    title: 90,
                },
                Count {
                    at: 0x302,
                    before: &[0x83, 0xfa],
                    wide: false,
                    title: 59,
                },
                Count {
                    at: 0x402,
                    before: &[0x83, 0xf8],
                    wide: false,
                    title: 31,
                },
            ];
            let code: [(usize, &[u8]); 4] = [
                (0x100, &[0x3d, 0xf5, 0x01, 0x00, 0x00]),
                (0x200, &[0x83, 0xf8, 0x5a]),
                (0x300, &[0x83, 0xfa, 0x3b]),
                (0x400, &[0x83, 0xf9, 0x1f]),
            ];
            for (at, b) in code {
                std::ptr::copy_nonoverlapping(b.as_ptr(), place.add(at), b.len());
            }
            let base = place as usize;
            let done = write(base, 0x1000, &mine, 60);
            assert_eq!(
                done,
                [
                    Done::Set(1002),
                    Done::TooLarge,
                    Done::Set(118),
                    Done::Differs
                ]
            );
            assert_eq!(
                std::slice::from_raw_parts(place.add(0x101), 4),
                1002u32.to_le_bytes()
            );
            assert_eq!(*place.add(0x202), 90);
            assert_eq!(*place.add(0x302), 118);
            assert_eq!(*place.add(0x402), 0x1f);
            assert_eq!(
                write(base, 0x1000, &mine, 45)[..3],
                [Done::Set(752), Done::TooLarge, Done::Set(89)]
            );
            assert_eq!(
                write(base, 0x1000, &mine, 30)[..3],
                [Done::Set(501), Done::Set(90), Done::Set(59)]
            );
            assert_eq!(
                std::slice::from_raw_parts(place.add(0x101), 4),
                501u32.to_le_bytes()
            );
            assert_eq!(*place.add(0x302), 59);
            VirtualFree(place.cast(), 0, MEM_RELEASE);
        }
    }
}
