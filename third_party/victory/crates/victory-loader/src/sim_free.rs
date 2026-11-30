//! (El1xr, physdetach #470) `VICTORY_SIM_FREE_STEP=1` (Live, off without
//! it): the title's game timers step the real frame time at any frame rate,
//! with no shortest step of `1 / rate`.
//!
//! game_scarlett_master.exe 1.0.2.1, image offsets (see `sim_step`): a
//! clipped timer takes `clamp(real dt, floor, 1/15 s)`, the floor loaded
//! from +0x6849844 (`1 / rate`, 1/30 by default) by `vmovss xmm, [rip+d]`
//! at +0x222605a (the step, +0x2226040) and +0x2226854 (the frame tick,
//! +0x22264d0). A frame faster than the rate therefore moves game time a
//! whole `1 / rate`: at 30 a 60 fps frame runs the world at twice real
//! speed, and while `VICTORY_LOAD_FPS=60` runs the loading screen unpaced
//! (500+ frames a second, measured, physdetach r4) game time runs 7 to 10
//! times real time. Here both loads point at a constant of the image's
//! `.rdata` holding 1/3000 s (+0x615b34c), the shortest step the title
//! itself uses on its other path (+0x6847660): the step is the real frame
//! time from 0.33 ms (3000 fps) to the ceiling, whatever the target rate
//! (`VICTORY_SIM_TARGET_FPS` then only paces frames). The idea of a 1/3000
//! floor is also HSgod/ps5-fpsunlocker-gta6's (no licence: the idea only).
//!
//! Set while `VICTORY_LOAD_FPS` holds the loading rate, it waits for the
//! loading to end (the loading screen's race is left as it is: the boot
//! time measured with it). Cleared, the loads read +0x6849844 again.

use crate::sim_step::{Ceiling, Pointed, Site};
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// The two loads of the floor.
pub const SITES: [Site; 2] = [
    // +0x2226040: vmovss xmm4, [rip+0x46237e2]
    Site {
        at: 0x222605a,
        bytes: [0xc5, 0xfa, 0x10, 0x25, 0xe2, 0x37, 0x62, 0x04],
    },
    // +0x22264d0: vmovss xmm1, [rip+0x4622fe8]
    Site {
        at: 0x2226854,
        bytes: [0xc5, 0xfa, 0x10, 0x0d, 0xe8, 0x2f, 0x62, 0x04],
    },
];

/// The title's floor, `1 / rate` (its value changes with the rate).
pub const FLOOR: usize = 0x6849844;

/// 1/3000 s in `.rdata`.
pub const FREE: Ceiling = Ceiling {
    ms: 0,
    at: 0x615b34c,
    value: 1.0 / 3000.0,
};

#[cfg(windows)]
static BASE: AtomicUsize = AtomicUsize::new(0);
#[cfg(windows)]
static SIZE: AtomicUsize = AtomicUsize::new(0);
#[cfg(windows)]
static WAITING: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
fn on() -> bool {
    victory_core::settings::get("VICTORY_SIM_FREE_STEP").is_some_and(|v| v.trim() == "1")
}

/// Points the floor loads at 1/3000 (`free`) or back at the title's floor.
///
/// # Safety
/// The title's image of `size` bytes is mapped at `base`.
#[cfg(windows)]
pub unsafe fn point(base: usize, size: usize, free: bool) -> Vec<Pointed> {
    if FLOOR + 4 > size {
        return vec![Pointed::Failed("outside the image"); SITES.len()];
    }
    // SAFETY: title data inside the image.
    let now = unsafe { ((base + FLOOR) as *const f32).read_volatile() };
    let title = Ceiling {
        ms: 0,
        at: FLOOR,
        value: now,
    };
    let to = if free { FREE } else { title };
    // SAFETY: as above.
    unsafe { crate::sim_step::point(base, size, &SITES, title, &[FREE], to) }
}

#[cfg(windows)]
fn apply() {
    let (base, size) = (BASE.load(Ordering::Relaxed), SIZE.load(Ordering::Relaxed));
    if base == 0 {
        return;
    }
    let free = on();
    // SAFETY: `arm` stored the title's mapped image.
    let done = unsafe { point(base, size, free) };
    if done.iter().all(|d| *d == Pointed::Done) {
        tracing::info!(
            free,
            "sim free step: the game timers' shortest step is {} (VICTORY_SIM_FREE_STEP)",
            if free {
                "1/3000 s"
            } else {
                "the title's 1 / rate"
            }
        );
    } else {
        tracing::warn!(
            free,
            ?done,
            "sim free step: not every load of the floor changed (VICTORY_SIM_FREE_STEP)"
        );
    }
}

#[cfg(windows)]
fn changed(_: &str) {
    let loading = crate::frame_rate::asked_load_rate().is_some()
        && !victory_core::LOADING_OVER.load(Ordering::Relaxed);
    if !loading {
        apply();
        return;
    }
    if !WAITING.swap(true, Ordering::Relaxed) {
        tracing::info!("sim free step: waits for the loading to end (VICTORY_LOAD_FPS)");
        std::thread::spawn(|| {
            while !victory_core::LOADING_OVER.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            apply();
        });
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
        changed("1");
    }
    victory_core::settings::on_change("VICTORY_SIM_FREE_STEP", changed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim_step::displacement;

    /// The sites load the title's floor and can reach the free constant;
    /// the constant is 1/3000 as the title writes it (0x39aec33e).
    #[test]
    fn the_sites_load_the_floor() {
        for site in &SITES {
            assert_eq!(&site.bytes[..3], &[0xc5, 0xfa, 0x10]);
            assert_eq!(site.bytes[3] & 0xc7, 0x05, "rip-relative");
            assert_eq!(
                Some(i32::from_le_bytes(site.bytes[4..].try_into().unwrap())),
                displacement(site.at, FLOOR)
            );
            assert!(displacement(site.at, FREE.at).is_some());
        }
        assert_eq!(FREE.value.to_bits(), 0x39ae_c33e);
    }
}
