//! (El1xr, physdetach #470) `VICTORY_SIM_APPROACH_STEP=1` (Live, off without
//! it): two values the title moves toward a target by a fixed 1/30 a frame
//! move by the frame's game step instead.
//!
//! game_scarlett_master.exe 1.0.2.1, image offsets, read statically
//! (physdetach r8): +0x182c5d5 and +0x182c730 add 1/30 (`vaddss xmm1, xmm1,
//! [rip+d]`, the constant +0x615b6b4) to the fields +0x2d8 and +0x2dc of an
//! object while they are under their target; +0x182c5e9 and +0x182c744 add
//! -1/30 (+0x615bb30) while over it; each is clamped at the target after.
//! What the fields are is not known (no symbols). A fixed step per frame
//! makes them approach twice as fast a second at 60 as at 30 (and at 2/3 at
//! 20). Here the four loads read the game timer's step instead (+0xabbef4c,
//! seconds), the two negative ones as `vsubss`: 1.0 a second at any frame
//! rate, the title's own 1/30 a frame at 30.
//!
//! An instruction is 8 bytes on no 8-byte boundary, so it is changed in
//! steps that each leave a whole instruction reading inside the image: the
//! displacement's bytes in the first aligned word, then the rest, then the
//! opcode. A frame that runs between steps reads one other in-image float
//! once, then the clamp holds the value. Every site is compared first; off,
//! the title's bytes go back the same way.

#[cfg(windows)]
use std::sync::atomic::{AtomicUsize, Ordering};

/// The step the loads read once on: the game timer's step in seconds.
pub const STEP: usize = 0xabbef4c;
/// The title's +1/30 and -1/30.
pub const UP: usize = 0x615b6b4;
pub const DOWN: usize = 0x615bb30;

const ADD: u8 = 0x58;
const SUB: u8 = 0x5c;

/// A load of the fixed step: where, and which constant it reads.
#[derive(Debug, Clone, Copy)]
pub struct Site {
    pub at: usize,
    pub constant: usize,
}

pub const SITES: [Site; 4] = [
    Site {
        at: 0x182c5d5,
        constant: UP,
    },
    Site {
        at: 0x182c5e9,
        constant: DOWN,
    },
    Site {
        at: 0x182c730,
        constant: UP,
    },
    Site {
        at: 0x182c744,
        constant: DOWN,
    },
];

fn disp(at: usize, to: usize) -> [u8; 4] {
    ((to as i64 - (at as i64 + 8)) as i32).to_le_bytes()
}

/// The site's 8 bytes: the title's (`on` false) or ours.
pub fn code(s: &Site, on: bool) -> [u8; 8] {
    let (op, to) = match (on, s.constant == DOWN) {
        (false, _) => (ADD, s.constant),
        (true, false) => (ADD, STEP),
        (true, true) => (SUB, STEP),
    };
    let d = disp(s.at, to);
    [0xc5, 0xf2, op, 0x0d, d[0], d[1], d[2], d[3]]
}

/// What became of a site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Done {
    Done,
    Differs,
    Failed(&'static str),
}

/// Writes `new` over the 8 bytes at `at` (which hold `old`), displacement
/// first, a word at a time, the opcode last.
///
/// # Safety
/// `at..at + 8` is mapped code.
#[cfg(windows)]
unsafe fn step_write(at: usize, new: [u8; 8]) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let lo = at & !7;
    let mut old = 0;
    // SAFETY: the two aligned words holding the instruction, made writable
    // and put back; each store is one aligned 8-byte store.
    unsafe {
        if VirtualProtect(lo as *const _, 16, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return false;
        }
        let put = |range: std::ops::Range<usize>| {
            for word in [lo, lo + 8] {
                let mut w = (word as *const u64).read_volatile().to_le_bytes();
                let mut changed = false;
                for i in range.clone() {
                    let a = at + i;
                    if (word..word + 8).contains(&a) {
                        w[a - word] = new[i];
                        changed = true;
                    }
                }
                if changed {
                    (word as *mut u64).write_volatile(u64::from_le_bytes(w));
                    FlushInstructionCache(GetCurrentProcess(), word as *const _, 8);
                }
            }
        };
        put(4..8);
        put(0..4);
        VirtualProtect(lo as *const _, 16, old, &mut old);
    }
    true
}

/// Writes every site for `on` in the image of `size` bytes at `base`.
///
/// # Safety
/// The title's image is mapped at `base`.
#[cfg(windows)]
pub unsafe fn write(base: usize, size: usize, sites: &[Site], on: bool) -> Vec<Done> {
    sites
        .iter()
        .map(|s| {
            if (s.at & !7) + 16 > size {
                return Done::Failed("outside the image");
            }
            // SAFETY: inside the mapped image (checked above).
            let there: [u8; 8] = unsafe { ((base + s.at) as *const [u8; 8]).read_unaligned() };
            if there != code(s, false) && there != code(s, true) {
                return Done::Differs;
            }
            // SAFETY: as above.
            if unsafe { step_write(base + s.at, code(s, on)) } {
                Done::Done
            } else {
                Done::Failed("Windows would not make it writable")
            }
        })
        .collect()
}

#[cfg(windows)]
static BASE: AtomicUsize = AtomicUsize::new(0);
#[cfg(windows)]
static SIZE: AtomicUsize = AtomicUsize::new(0);

#[cfg(windows)]
fn changed(v: &str) {
    let (base, size) = (BASE.load(Ordering::Relaxed), SIZE.load(Ordering::Relaxed));
    if base == 0 {
        return;
    }
    let on = v.trim() == "1";
    // SAFETY: `arm` stored the title's mapped image.
    let done = unsafe { write(base, size, &SITES, on) };
    if done.iter().all(|d| *d == Done::Done) {
        tracing::info!(
            on,
            "sim approach step: two values approach their target by the game step, not 1/30 a frame (VICTORY_SIM_APPROACH_STEP)"
        );
    } else {
        tracing::warn!(
            on,
            ?done,
            "sim approach step: not every site changed (VICTORY_SIM_APPROACH_STEP)"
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
    if let Some(v) =
        victory_core::settings::get("VICTORY_SIM_APPROACH_STEP").filter(|v| v.trim() == "1")
    {
        changed(&v);
    }
    victory_core::settings::on_change("VICTORY_SIM_APPROACH_STEP", changed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_code_reads_its_constants() {
        for s in &SITES {
            let c = code(s, false);
            assert_eq!(&c[..4], &[0xc5, 0xf2, ADD, 0x0d]);
            let d = i32::from_le_bytes(c[4..].try_into().unwrap());
            assert_eq!(s.at as i64 + 8 + i64::from(d), s.constant as i64);
            let ours = code(s, true);
            assert_eq!(ours[2], if s.constant == DOWN { SUB } else { ADD });
            let d = i32::from_le_bytes(ours[4..].try_into().unwrap());
            assert_eq!(s.at as i64 + 8 + i64::from(d), STEP as i64);
        }
    }

    /// Run in memory laid out as the title's: `xmm1 = x; <site>; return xmm1`.
    /// Off: x ± 1/30. On: x ± the step (0.05 here). Back off: ± 1/30 again.
    #[cfg(windows)]
    #[test]
    fn the_sites_step_by_the_game_step() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree,
        };
        const SIZE: usize = STEP + 0x1000;
        // SAFETY: fresh memory of our own, run inside it.
        unsafe {
            let place = VirtualAlloc(
                std::ptr::null(),
                SIZE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            ) as *mut u8;
            assert!(!place.is_null());
            let base = place as usize;
            (place.add(UP) as *mut f32).write(1.0 / 30.0);
            (place.add(DOWN) as *mut f32).write(-1.0 / 30.0);
            (place.add(STEP) as *mut f32).write(0.05);
            let sites = [SITES[0], SITES[1]];
            let mut runs = Vec::new();
            for s in &sites {
                let at = s.at - 4;
                let mut f = vec![0xc5, 0xf8, 0x28, 0xc8]; // vmovaps xmm1, xmm0
                f.extend(code(s, false));
                f.extend([0xc5, 0xf8, 0x28, 0xc1, 0xc3]); // vmovaps xmm0, xmm1 ; ret
                std::ptr::copy_nonoverlapping(f.as_ptr(), place.add(at), f.len());
                let run: extern "system" fn(f32) -> f32 = std::mem::transmute(place.add(at));
                runs.push(run);
            }
            let near = |a: f32, b: f32| (a - b).abs() < 1e-6;
            assert!(near(runs[0](1.0), 1.0 + 1.0 / 30.0));
            assert!(near(runs[1](1.0), 1.0 - 1.0 / 30.0));
            assert_eq!(write(base, SIZE, &sites, true), [Done::Done; 2]);
            assert!(near(runs[0](1.0), 1.05));
            assert!(near(runs[1](1.0), 0.95));
            assert_eq!(write(base, SIZE, &sites, false), [Done::Done; 2]);
            assert!(near(runs[1](1.0), 1.0 - 1.0 / 30.0));
            *place.add(sites[0].at + 3) ^= 1;
            assert_eq!(write(base, SIZE, &sites[..1], true), [Done::Differs]);
            VirtualFree(place.cast(), 0, MEM_RELEASE);
        }
    }
}
