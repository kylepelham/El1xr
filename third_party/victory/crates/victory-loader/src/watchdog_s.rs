//! (lowmem #463) `VICTORY_WATCHDOG_S=N` (30, the title's own, unless set):
//! the title's hang watchdog ends a run after N seconds without a frame
//! instead of 30.
//!
//! The watchdog thread (game_scarlett_master.exe 1.0.2.1) sets a countdown
//! to 30 at nine places (a `mov ebp|ebx|eax, 1Eh` each: at its start, after
//! a heartbeat, after a long sleep), takes one off a second while the frame
//! heartbeat stands, and at zero calls the crash handler whose store to
//! address 0 at +0x23cf683 ends the run ([`crate::no_watchdog`]). A PC that
//! pages, or a first start making pipelines, may stand a frame longer than
//! 30 s and then go on; a frame that stands N s still ends the run with the
//! title's own report, which `VICTORY_NO_WATCHDOG=1` would leave hung.
//!
//! The nine places are compared before anything is written: all or none.
//! Concept from voidopcode/vilocity f91166a5 (same sites, read here from the
//! title's bytes; written anew).

/// The countdown's `mov reg, 30`: image offset and opcode (0xbd `mov ebp`,
/// 0xbb `mov ebx`, 0xb8 `mov eax`).
pub const SITES: [(usize, u8); 9] = [
    (0x2215acc, 0xbd),
    (0x2215b3a, 0xbd),
    (0x2215b62, 0xbd),
    (0x2215bfd, 0xbd),
    (0x2215c64, 0xbb),
    (0x2215cde, 0xbd),
    (0x2215d06, 0xbd),
    (0x2215d67, 0xbd),
    (0x2215d78, 0xb8),
];

/// The title's own limit, in seconds.
pub const TITLE_SECONDS: u32 = 30;
const MOST: u32 = 86_400;

/// `VICTORY_WATCHDOG_S`, within 30 s and a day; [`TITLE_SECONDS`] unset.
pub fn asked() -> u32 {
    parse(std::env::var("VICTORY_WATCHDOG_S").ok().as_deref())
}

fn parse(value: Option<&str>) -> u32 {
    value
        .and_then(|v| v.trim().parse::<u32>().ok())
        .map_or(TITLE_SECONDS, |s| s.clamp(TITLE_SECONDS, MOST))
}

/// The bytes at each site: as the title has them (`seconds` 30) or as
/// written.
fn code(op: u8, seconds: u32) -> [u8; 5] {
    let [a, b, c, d] = seconds.to_le_bytes();
    [op, a, b, c, d]
}

/// Whether all of [`SITES`] in the `size` bytes at `base` hold the title's
/// `mov reg, 30`.
///
/// # Safety
/// `size` readable bytes at `base`.
unsafe fn all_match(base: usize, size: usize) -> bool {
    SITES.iter().all(|&(at, op)| {
        at + 5 <= size && {
            // SAFETY: within the `size` bytes (checked), the caller's promise.
            let found = unsafe { std::slice::from_raw_parts((base + at) as *const u8, 5) };
            found == code(op, TITLE_SECONDS)
        }
    })
}

/// Gives the countdown `seconds` in the image of `size` bytes at `base`:
/// all of [`SITES`], or none if any differs (another build). How many were
/// written.
///
/// # Safety
/// The image stays mapped and no thread runs its code yet.
#[cfg(windows)]
pub unsafe fn apply(base: usize, size: usize, seconds: u32) -> usize {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if seconds == TITLE_SECONDS {
        return 0;
    }
    // SAFETY: the caller's promise.
    if !unsafe { all_match(base, size) } {
        tracing::warn!(
            "title watchdog: left at 30 s, the title's bytes are not the ones expected (another build?)"
        );
        println!("title watchdog: left at 30 s (another build?)");
        return 0;
    }
    let mut done = 0;
    for &(at, op) in &SITES {
        let to = (base + at) as *mut u8;
        let mut old = 0;
        // SAFETY: five bytes of the image's code (compared above), made
        // writable for the copy and put back; nothing runs them yet.
        unsafe {
            if VirtualProtect(to.cast(), 5, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                continue;
            }
            std::ptr::copy_nonoverlapping(code(op, seconds).as_ptr(), to, 5);
            VirtualProtect(to.cast(), 5, old, &mut old);
            FlushInstructionCache(GetCurrentProcess(), to.cast(), 5);
        }
        done += 1;
    }
    tracing::info!(
        seconds,
        sites = done,
        "title watchdog: a run ends after this long without a frame, not 30 s (VICTORY_WATCHDOG_S)"
    );
    println!(
        "title watchdog: {seconds} s ({done} of {} sites)",
        SITES.len()
    );
    done
}

/// [`apply`] with [`asked`].
///
/// # Safety
/// As [`apply`].
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize) -> usize {
    // SAFETY: the caller's promise.
    unsafe { apply(base, size, asked()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image() -> Vec<u8> {
        let mut image = vec![0x90u8; SITES[8].0 + 5];
        for &(at, op) in &SITES {
            image[at..at + 5].copy_from_slice(&code(op, TITLE_SECONDS));
        }
        image
    }

    #[test]
    fn the_setting_is_held_between_30_s_and_a_day() {
        assert_eq!(parse(None), 30);
        assert_eq!(parse(Some("x")), 30);
        assert_eq!(parse(Some("5")), 30);
        assert_eq!(parse(Some(" 300 ")), 300);
        assert_eq!(parse(Some("999999")), 86_400);
    }

    /// The countdown sites sit in the watchdog loop `no_watchdog` patches.
    #[test]
    fn the_sites_are_the_watchdog_loops() {
        assert!(
            SITES
                .iter()
                .all(|&(at, _)| (0x2215a60..0x2215e00).contains(&at))
        );
        assert!(
            SITES.iter().any(|&(at, _)| at == 0x2215bfd),
            "no_watchdog's `mov ebp, 1Eh`"
        );
    }

    #[cfg(windows)]
    #[test]
    fn every_site_takes_the_seconds_and_nothing_else_changes() {
        let mut image = image();
        let before = image.clone();
        // SAFETY: a buffer of ours; nothing runs it.
        assert_eq!(
            unsafe { apply(image.as_mut_ptr() as usize, image.len(), 300) },
            9
        );
        for &(at, op) in &SITES {
            assert_eq!(image[at..at + 5], [op, 0x2c, 0x01, 0, 0]);
        }
        assert_eq!(
            image.iter().zip(&before).filter(|(a, b)| a != b).count(),
            9 * 2
        );
    }

    #[cfg(windows)]
    #[test]
    fn another_build_or_30_s_is_left_alone() {
        let mut image = image();
        image[SITES[4].0 + 1] = 31;
        let before = image.clone();
        // SAFETY: a buffer of ours; nothing runs it.
        assert_eq!(
            unsafe { apply(image.as_mut_ptr() as usize, image.len(), 300) },
            0
        );
        assert_eq!(image, before);
        let mut image = self::image();
        // SAFETY: as above.
        assert_eq!(
            unsafe { apply(image.as_mut_ptr() as usize, image.len(), 30) },
            0
        );
        // SAFETY: as above.
        assert!(unsafe { all_match(image.as_ptr() as usize, image.len()) });
        // SAFETY: as above; an image too small for the sites.
        assert!(!unsafe { all_match(image.as_ptr() as usize, SITES[8].0) });
    }
}
