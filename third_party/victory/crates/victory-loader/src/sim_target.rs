//! (El1xr, physdetach #470) `VICTORY_SIM_TARGET_FPS=<30..120>` (Live, the
//! title's own 30 without it): the title's target frame rate, with its game
//! time kept at real speed.
//!
//! game_scarlett_master.exe 1.0.2.1, image offsets; the sites are
//! `frame_rate`'s (`VICTORY_LOAD_FPS`). The title's timers step `clamp(real
//! dt, 1 / rate, 1/15 s)` (+0x2226040, see `sim_step`), so a rate raised
//! only where the frame time is made (the two loads of the setting) leaves
//! the shortest step at 1/30 s and a 60 fps run at twice real speed
//! (marvisak/VIctory issue #2469, GPL-3.0: measured; the Leonida port of
//! VI-Patch patched only those two). Here, as `frame_rate` does while
//! loading, all three reads of the setting load the asked rate: the two
//! loads (+0x1e0fc62, +0x224359a: frame time, interval, the title's own
//! limiter) and +0x2241fd0 (the shortest step); the frame time
//! (+0x98f84ac) and shortest step (+0x6849844) the title already made are
//! made again of the rate. The idea of lowering the shortest step with the
//! rate is also HSgod/ps5-fpsunlocker-gta6's (no licence: the idea only,
//! none of its code).
//!
//! The scripts are told the rate by +0x3eaf5d0 (`1e6 / frame_us`), and
//! +0x234490 scales a per-frame count by it: 1.0 below 60 (0.7 at exactly
//! 40), 0.5 from 60. At 60 asked and 25 run that halves it, so +0x3eaf5d0
//! becomes `mov eax, told ; ret` with `told = min(rate, 59)`
//! (trustno1-coder/VIctory-NVIDIA PR #65, GPL-3.0: 59 told, 0.985x real
//! time measured at 30-36 fps).
//!
//! Every site's bytes are compared first (the title's, or this module's
//! own for another rate); cleared, the title's bytes go back and the frame
//! time and shortest step are made of its 30 again. The title runs the
//! two loads and +0x2241fd0 only when it applies its graphics settings;
//! +0x3eaf5d0 is written with one aligned 8-byte store.

use crate::frame_rate::{
    FRAME_US, Kind, MIN_STEP, PLAYING_RATE, SITES, Site, replacement, title_frame_us,
};
#[cfg(windows)]
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

/// The setting's name.
pub const SETTING: &str = "VICTORY_SIM_TARGET_FPS";

/// Rates that can be asked for.
pub const RATES: std::ops::RangeInclusive<u32> = 30..=120;

/// The most the scripts are told (+0x234490 halves its count from 60).
pub const MOST_TOLD: u32 = 59;

/// +0x3eaf5d0, the rate scripts are told: `mov eax, [+0x98f84ac] ;
/// vmovss xmm1, [1e6] ; vcvtsi2ss ; vdivss ; vcvttss2si rax, xmm0 ; ret`.
pub const SCRIPT_RATE: Site = Site {
    at: 0x3eaf5d0,
    kind: Kind::Load,
    bytes: &[
        0x8b, 0x05, 0xd6, 0x8e, 0xa4, 0x05, 0xc5, 0xfa, 0x10, 0x0d, 0x36, 0xa8, 0x2a, 0x02, 0xc4,
        0xe1, 0xfa, 0x2a, 0xc0, 0xc5, 0xf2, 0x5e, 0xc0, 0xc4, 0xe1, 0xfa, 0x2c, 0xc0, 0xc3,
    ],
};

/// `30` → `Some(Some(30))`; empty or `0` → `Some(None)` (the title's own);
/// anything else `None`.
pub fn parse(spec: &str) -> Option<Option<u32>> {
    match spec.trim() {
        "" | "0" => Some(None),
        v => v
            .parse::<u32>()
            .ok()
            .filter(|r| RATES.contains(r))
            .map(Some),
    }
}

/// (physdetach r7) `VICTORY_SIM_TELL_TARGET=1` (Live, off without it): the
/// scripts and +0x234490 are told the target rate itself, not at most 59.
/// The title has a 60 frames a second path of its own there (0.5 of the
/// per-frame count from 60, 0.7 at 40), right when the frames really come
/// at the target; under it (a 60 target at a real 20) the count per second
/// halves, which is why 59 is told without the switch.
static TELL_TARGET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What the scripts are told at `rate`.
pub fn told(rate: u32) -> u32 {
    if TELL_TARGET.load(std::sync::atomic::Ordering::Relaxed) {
        return rate;
    }
    rate.min(MOST_TOLD)
}

/// `mov eax, told ; ret`.
pub fn script_code(told: u32) -> [u8; 6] {
    let t = told.to_le_bytes();
    [0xb8, t[0], t[1], t[2], t[3], 0xc3]
}

/// What goes at the start of `site` (the script site when `script`):
/// `rate`'s code, or the title's bytes for `None`.
fn code(site: &Site, script: bool, rate: Option<u32>) -> Vec<u8> {
    match (script, rate) {
        (true, Some(r)) => script_code(told(r)).to_vec(),
        (false, Some(r)) => replacement(site.kind, r),
        (_, None) => site.bytes[..if script {
            6
        } else {
            replacement(site.kind, PLAYING_RATE).len()
        }]
            .to_vec(),
    }
}

/// `there` is the site's window as the title has it, or as this module (or
/// `frame_rate`) left it for some rate: only the immediate differs.
fn known(site: &Site, script: bool, there: &[u8]) -> bool {
    let ours = code(site, script, Some(PLAYING_RATE));
    let n = ours.len();
    if there.len() != site.bytes.len() || there[n..] != site.bytes[n..] {
        return false;
    }
    there[..n] == site.bytes[..n] || (there[0] == ours[0] && there[5..n] == ours[5..])
}

/// What became of a site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Done {
    Done,
    /// Its bytes are neither the title's nor ours: left alone.
    Differs,
    Failed(&'static str),
}

/// Writes `rate`'s code (the title's bytes for `None`) at `sites` and at
/// `script`, in the image of `size` bytes at `base`. The script site is
/// written with one 8-byte store and must be 8-aligned in the image.
///
/// # Safety
/// The image is mapped; the sites other than `script` do not run while
/// they are written (the title runs them when it applies its settings).
#[cfg(windows)]
pub unsafe fn write(
    base: usize,
    size: usize,
    sites: &[Site],
    script: &Site,
    rate: Option<u32>,
) -> Vec<Done> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let all = sites.iter().map(|s| (s, false)).chain([(script, true)]);
    all.map(|(site, is_script)| {
        if site
            .at
            .checked_add(site.bytes.len().max(8))
            .is_none_or(|end| end > size)
        {
            return Done::Failed("outside the image");
        }
        let at = base + site.at;
        // SAFETY: inside the mapped image (checked above).
        let there = unsafe { std::slice::from_raw_parts(at as *const u8, site.bytes.len()) };
        if !known(site, is_script, there) {
            return Done::Differs;
        }
        let new = code(site, is_script, rate);
        if is_script && at % 8 != 0 {
            return Done::Failed("not 8-aligned");
        }
        let mut old = 0;
        // SAFETY: the site's bytes, made writable for this and put back.
        unsafe {
            if VirtualProtect(at as *const _, 8, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                return Done::Failed("Windows would not make it writable");
            }
            if is_script {
                // One aligned store: a thread running it sees the old code
                // or the new, never half of each.
                let mut word = (at as *const u64).read_volatile().to_le_bytes();
                word[..6].copy_from_slice(&new);
                (at as *mut u64).write_volatile(u64::from_le_bytes(word));
            } else {
                std::ptr::copy_nonoverlapping(new.as_ptr(), at as *mut u8, new.len());
            }
            VirtualProtect(at as *const _, 8, old, &mut old);
            FlushInstructionCache(GetCurrentProcess(), at as *const _, 8);
        }
        Done::Done
    })
    .collect()
}

/// Makes the title's frame time and shortest step again of `rate`, as it
/// does when it applies its settings; the step only if it holds `1 / n` of
/// a rate `n` (1 to 1000) now. Whether the step was written.
///
/// # Safety
/// The image of `size` bytes at `base` is the title's, mapped.
#[cfg(windows)]
pub unsafe fn remake(base: usize, size: usize, rate: u32) -> bool {
    if FRAME_US + 4 > size || MIN_STEP + 4 > size {
        return false;
    }
    // SAFETY: title data inside the image: a u32 and an f32 it writes.
    unsafe {
        ((base + FRAME_US) as *mut u32).write_volatile(title_frame_us(rate));
        let step = (base + MIN_STEP) as *mut f32;
        let now = step.read_volatile();
        let n = (1.0 / now).round();
        if !(1.0..=1000.0).contains(&n) || (now - 1.0 / n).abs() > 1e-6 {
            return false;
        }
        step.write_volatile(1.0 / rate as f32);
    }
    true
}

#[cfg(windows)]
static BASE: AtomicUsize = AtomicUsize::new(0);
#[cfg(windows)]
static SIZE: AtomicUsize = AtomicUsize::new(0);
/// The rate asked for (0: the title's).
#[cfg(windows)]
static ASKED: AtomicU32 = AtomicU32::new(0);

/// The title's rate once loading is over: the asked one, or its 30.
#[cfg(windows)]
pub fn playing_rate() -> u32 {
    match ASKED.load(Ordering::Relaxed) {
        0 => PLAYING_RATE,
        r => r,
    }
}

/// `VICTORY_LOAD_FPS` holds the three reads until loading is over (its
/// thread then changes them to [`playing_rate`]).
#[cfg(windows)]
fn loading_holds_them() -> bool {
    crate::frame_rate::asked_load_rate().is_some()
        && !victory_core::LOADING_OVER.load(Ordering::Relaxed)
}

#[cfg(windows)]
fn set(spec: &str) {
    let Some(rate) = parse(spec) else {
        tracing::warn!(
            value = spec,
            "{SETTING}: want 30 to 120 (empty: the title's 30); unchanged"
        );
        return;
    };
    ASKED.store(rate.unwrap_or(0), Ordering::Relaxed);
    let (base, size) = (BASE.load(Ordering::Relaxed), SIZE.load(Ordering::Relaxed));
    if base == 0 {
        return;
    }
    let sites: &[Site] = if loading_holds_them() { &[] } else { &SITES };
    // SAFETY: `arm` stored the title's mapped image.
    let done = unsafe { write(base, size, sites, &SCRIPT_RATE, rate) };
    // SAFETY: as above.
    let remade = !sites.is_empty() && unsafe { remake(base, size, rate.unwrap_or(PLAYING_RATE)) };
    crate::frame_counts::refresh();
    let all = done.iter().all(|d| *d == Done::Done);
    let r = rate.unwrap_or(PLAYING_RATE);
    if all {
        tracing::info!(
            rate = r,
            told = told(r),
            frame_us = title_frame_us(r),
            shortest_step_s = 1.0 / r as f32,
            remade,
            sites = done.len(),
            "sim target: the title's frame rate and shortest step ({SETTING})"
        );
    } else {
        tracing::warn!(
            rate = r,
            ?done,
            "sim target: not every site changed ({SETTING})"
        );
    }
}

/// Keeps the title's image for the setting, applies it if set, and changes
/// it live after.
///
/// # Safety
/// The image of `size` bytes at `base` is the title's and stays mapped;
/// nothing of it runs yet.
#[cfg(windows)]
pub unsafe fn arm(base: usize, size: usize) {
    BASE.store(base, Ordering::Relaxed);
    SIZE.store(size, Ordering::Relaxed);
    if let Some(v) = victory_core::settings::get(SETTING).filter(|v| !v.trim().is_empty()) {
        set(&v);
    }
    victory_core::settings::on_change("VICTORY_SIM_TARGET_FPS", set);
    TELL_TARGET.store(tell_target_on(), Ordering::Relaxed);
    victory_core::settings::on_change("VICTORY_SIM_TELL_TARGET", tell_changed);
}

#[cfg(windows)]
fn tell_target_on() -> bool {
    victory_core::settings::get("VICTORY_SIM_TELL_TARGET").is_some_and(|v| v.trim() == "1")
}

/// `VICTORY_SIM_TELL_TARGET` changed: the scripts' rate written again for
/// the target now (only while one is asked; the title's own code tells its
/// 30 itself).
#[cfg(windows)]
fn tell_changed(v: &str) {
    TELL_TARGET.store(v.trim() == "1", Ordering::Relaxed);
    let target = victory_core::settings::get(SETTING).unwrap_or_default();
    if !target.trim().is_empty() {
        set(&target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_parse() {
        assert_eq!(parse(""), Some(None));
        assert_eq!(parse("0"), Some(None));
        assert_eq!(parse(" 60 "), Some(Some(60)));
        assert_eq!(parse("120"), Some(Some(120)));
        assert_eq!(parse("29"), None);
        assert_eq!(parse("121"), None);
        assert_eq!(parse("fast"), None);
        assert_eq!(
            (told(30), told(40), told(59), told(60), told(120)),
            (30, 40, 59, 59, 59)
        );
    }

    /// The script site is the title's function: the frame time's load
    /// (rip-relative, +0x98f84ac), its division, `ret`; 8-aligned.
    #[test]
    fn the_script_site_reads_the_frame_time() {
        let b = SCRIPT_RATE.bytes;
        assert_eq!(&b[..2], &[0x8b, 0x05]);
        let disp = i32::from_le_bytes(b[2..6].try_into().unwrap());
        assert_eq!(SCRIPT_RATE.at as i64 + 6 + i64::from(disp), FRAME_US as i64);
        assert_eq!(*b.last().unwrap(), 0xc3);
        assert_eq!(SCRIPT_RATE.at % 8, 0);
        assert_eq!(script_code(59), [0xb8, 59, 0, 0, 0, 0xc3]);
    }

    /// The title's bytes and ours for any rate are known; others are not.
    #[test]
    fn known_windows() {
        for site in &SITES {
            assert!(known(site, false, site.bytes));
            let mut ours = site.bytes.to_vec();
            let code = replacement(site.kind, 77);
            ours[..code.len()].copy_from_slice(&code);
            assert!(known(site, false, &ours));
            let mut other = site.bytes.to_vec();
            *other.last_mut().unwrap() ^= 1;
            assert!(!known(site, false, &other));
        }
        let mut s = SCRIPT_RATE.bytes.to_vec();
        assert!(known(&SCRIPT_RATE, true, &s));
        s[..6].copy_from_slice(&script_code(45));
        assert!(known(&SCRIPT_RATE, true, &s));
        s[6] = 0x90;
        assert!(!known(&SCRIPT_RATE, true, &s));
    }

    /// In memory of our own laid out as the title's code: 60 asked, the
    /// shortest-step function returns 60 and the scripts' 59; 45 after it;
    /// cleared, the title's bytes again and its functions return its 30.
    #[cfg(windows)]
    #[test]
    fn rates_written_run_and_cleared() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree,
        };
        // SAFETY: fresh memory of our own, written and run inside it.
        unsafe {
            let place = VirtualAlloc(
                std::ptr::null(),
                0x10000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            ) as *mut u8;
            assert!(!place.is_null());
            let base = place as usize;
            let settings = [30u32; 0x100];
            // rax = settings (+0x210 = 30), the shortest step's window, ret.
            let mut f = vec![0x48, 0xb8];
            f.extend((settings.as_ptr() as u64).to_le_bytes());
            let window_at = f.len();
            f.extend(SITES[2].bytes);
            f.push(0xc3);
            std::ptr::copy_nonoverlapping(f.as_ptr(), place.add(0x100), f.len());
            std::ptr::copy_nonoverlapping(
                SITES[0].bytes.as_ptr(),
                place.add(0x200),
                SITES[0].bytes.len(),
            );
            // The scripts' rate: the title's function reading a frame time
            // of 33,333 us at 0x800 instead of +0x98f84ac, its 1e6 at 0x810.
            let mut script = SCRIPT_RATE.bytes.to_vec();
            script[2..6].copy_from_slice(&(0x800i32 - 0x406).to_le_bytes());
            script[10..14].copy_from_slice(&(0x810i32 - 0x40e).to_le_bytes());
            std::ptr::copy_nonoverlapping(script.as_ptr(), place.add(0x400), script.len());
            (place.add(0x800) as *mut u32).write(33_333);
            (place.add(0x810) as *mut f32).write(1e6);
            let sites = [
                Site {
                    at: 0x100 + window_at,
                    kind: Kind::SimRate,
                    bytes: SITES[2].bytes,
                },
                Site {
                    at: 0x200,
                    kind: Kind::Load,
                    bytes: SITES[0].bytes,
                },
            ];
            let script_site = Site {
                at: 0x400,
                kind: Kind::Load,
                bytes: Box::leak(script.clone().into_boxed_slice()),
            };
            let sim: extern "system" fn() -> f32 = std::mem::transmute(place.add(0x100));
            let told_now: extern "system" fn() -> u32 = std::mem::transmute(place.add(0x400));
            // (The title's window calls out of it unless patched: run only ours.)
            assert_eq!(told_now(), 30);
            assert_eq!(
                write(base, 0x10000, &sites, &script_site, Some(60)),
                [Done::Done; 3]
            );
            assert_eq!((sim(), told_now()), (60.0, 59));
            assert_eq!(
                std::slice::from_raw_parts(place.add(0x200), 6),
                &replacement(Kind::Load, 60)[..]
            );
            assert_eq!(
                write(base, 0x10000, &sites, &script_site, Some(45)),
                [Done::Done; 3]
            );
            assert_eq!((sim(), told_now()), (45.0, 45));
            assert_eq!(
                write(base, 0x10000, &sites, &script_site, None),
                [Done::Done; 3]
            );
            assert_eq!(told_now(), 30);
            assert_eq!(std::slice::from_raw_parts(place.add(0x100 + window_at), SITES[2].bytes.len()), SITES[2].bytes);
            assert_eq!(
                std::slice::from_raw_parts(place.add(0x200), SITES[0].bytes.len()),
                SITES[0].bytes
            );
            assert_eq!(
                std::slice::from_raw_parts(place.add(0x400), script.len()),
                &script[..]
            );
            // Bytes of something else: left alone.
            *place.add(0x200 + SITES[0].bytes.len() - 1) ^= 1;
            assert_eq!(
                write(base, 0x10000, &sites[1..], &script_site, Some(60))[0],
                Done::Differs
            );
            VirtualFree(place.cast(), 0, MEM_RELEASE);
        }
    }
}
