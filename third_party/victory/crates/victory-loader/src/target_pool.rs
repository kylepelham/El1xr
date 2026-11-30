//! (El1xr) `VICTORY_TITLE_TARGET_POOL_MB=<n>`: the title's pool of physical
//! pages for its aliased render targets made `n` MiB (unset or below the
//! title's own: untouched). game_scarlett_master.exe 1.0.2.1.
//!
//! +0x1d488a0 sizes the pool: 0x2c60 64 KiB pages (710 MiB) on Series X,
//! 0x1290 (296 MiB) on Series S; +0x5b056a0 keeps the count (+0x75eaeb8) and
//! +0x5eb2780 takes the pages with `XMemAllocatePhysicalPages`, their numbers
//! into a static array at +0x75eaee0 (room for 0x4000: the next global is
//! +0x760aee0). Each group of targets is laid out by +0x2473e20 and mapped
//! onto those pages; a group larger than the pool is its `int3` at
//! +0x2473e88. At a 3840x2160 render (native 4K, scale 1.0) the largest group
//! is 0x50d40000 bytes, 1293 MiB (rax at the `int3`, train_b5af_box6 02_n4k;
//! rcx the pool, 0x2c600000), so it cannot boot.
//!
//! The FSR 4 line before it (`maxUpscaleSize must be 1920x1080`) is the
//! title's FSR refusing any output but 1080p; with `VICTORY_UPSCALE` set the
//! dispatch and the jitter query are ours (`victory_hle::modules::ffx`), as
//! at Quality, where the same line is printed and the run goes on.
//!
//! The fix: the Series X page count is made larger (the `mov esi, imm32` at
//! +0x1d488b1), and the page array, too small past 0x4000 pages, is moved to
//! an array of our own near the image: the four `lea` of +0x75eaee0 (three in
//! +0x2473e20, one in +0x5eb2780) are retargeted. All five sites are compared
//! byte for byte first; all or none are written.

use crate::live_render::retarget;
use crate::resolution::{Patched, Site, matches};

/// The switch.
pub const SWITCH: &str = victory_core::live_resolution::POOL_SWITCH;

/// 64 KiB pages.
pub const PAGE: u64 = 0x1_0000;

/// The title's Series X page count.
pub const TITLE_PAGES: u32 = 0x2c60;

/// The pages the title's own array holds.
pub const ARRAY_ROOM: u32 = 0x4000;

/// The largest pool (pages): our array is 8 bytes a page.
pub const MAX_PAGES: u32 = 0x8000;

/// The largest group of targets at a 3840x2160 render (02_n4k).
pub const GROUP_4K: u64 = 0x50d4_0000;

/// The title's page array.
pub const ARRAY: usize = 0x75eaee0;

/// The Series X page count (`mov esi, 0x2c60`).
pub const COUNT: Site = Site {
    at: 0x1d488b1,
    what: "target pool pages (Series X)",
    bytes: &[0xbe, 0x60, 0x2c, 0x00, 0x00],
};

/// The `lea` of the page array.
pub const ARRAY_LEAS: [Site; 4] = [
    Site {
        at: 0x2473fa1,
        what: "page array lea (a)",
        bytes: &[0x4c, 0x8d, 0x1d, 0x38, 0x6f, 0x17, 0x05],
    },
    Site {
        at: 0x2474079,
        what: "page array lea (b)",
        bytes: &[0x4c, 0x8d, 0x1d, 0x60, 0x6e, 0x17, 0x05],
    },
    Site {
        at: 0x24740ec,
        what: "page array lea (c)",
        bytes: &[0x4c, 0x8d, 0x1d, 0xed, 0x6d, 0x17, 0x05],
    },
    Site {
        at: 0x5eb278d,
        what: "page array lea (alloc)",
        bytes: &[0x4c, 0x8d, 0x05, 0x4c, 0x87, 0x73, 0x01],
    },
];

/// The page count asked for: `None` unset, not a number, or not above the
/// title's own; rounded up to 64 MiB, at most [`MAX_PAGES`].
pub fn asked_pages(value: Option<&str>) -> Option<u32> {
    let mb: u64 = value?.trim().parse().ok()?;
    let pages = (mb.next_multiple_of(64) << 20) / PAGE;
    let pages = pages.min(u64::from(MAX_PAGES)) as u32;
    (pages > TITLE_PAGES).then_some(pages)
}

/// The count's instruction for `pages`.
pub fn count_code(pages: u32) -> Vec<u8> {
    let mut code = vec![0xbe];
    code.extend_from_slice(&pages.to_le_bytes());
    code
}

/// Makes the pool `VICTORY_TITLE_TARGET_POOL_MB` large; a line either way
/// when the switch is set.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped, and no thread runs its
/// code yet.
#[cfg(windows)]
pub unsafe fn apply(base: usize, size: usize) -> bool {
    let Some(pages) = asked_pages(std::env::var(SWITCH).ok().as_deref()) else {
        return false;
    };
    // SAFETY: the caller's promise.
    match unsafe { patch(base, size, pages) } {
        Ok(array) => {
            let mb = u64::from(pages) * PAGE >> 20;
            tracing::info!(pages, mb, array = %format_args!("{array:#x}"), "target pool: enlarged");
            println!(
                "target pool: {mb} MiB ({pages:#x} pages, title's 710 MiB), page array moved near the image ({SWITCH})"
            );
            true
        }
        Err(why) => {
            tracing::warn!(why, "target pool: unchanged (another build?)");
            println!("target pool: unchanged ({why})");
            false
        }
    }
}

/// # Safety
/// As [`apply`].
#[cfg(windows)]
unsafe fn patch(base: usize, size: usize, pages: u32) -> Result<usize, String> {
    use crate::resolution::write;
    let sites = std::iter::once(&COUNT).chain(ARRAY_LEAS.iter());
    for site in sites.clone() {
        // SAFETY: the caller's promise.
        let found = unsafe { matches(base, size, site) };
        if found != Patched::Done {
            return Err(format!("{} at title+{:#x}: {found:?}", site.what, site.at));
        }
    }
    let bytes = MAX_PAGES as usize * 8;
    let array = crate::live_render::near_alloc(base, size, bytes)
        .ok_or("no free memory near the image for the page array")?;
    let to = array as i64 - base as i64;
    let mut codes = vec![(&COUNT, count_code(pages))];
    for site in &ARRAY_LEAS {
        codes.push((
            site,
            retarget(site, to).ok_or("the page array is out of reach")?,
        ));
    }
    write_in_order(
        &codes,
        // SAFETY: the caller's promise; every site matched above.
        |site, code| unsafe { write(base, size, site, code) },
        // SAFETY: the caller's promise; a site written just now, back to the title's bytes.
        |site| unsafe { restore(base + site.at, site.bytes) },
    )?;
    Ok(array)
}

/// (auditfix #506) Writes `codes` (the count first in the list) with the count last, and on
/// a failure puts the sites already written back: the title never runs a raised count with
/// a `lea` still at its smaller array, nor half its `lea`s at each array.
fn write_in_order(
    codes: &[(&Site, Vec<u8>)],
    mut write: impl FnMut(&Site, &[u8]) -> Patched,
    mut restore: impl FnMut(&Site),
) -> Result<(), String> {
    let order = codes.iter().skip(1).chain(codes.iter().take(1));
    let mut written: Vec<&Site> = Vec::new();
    for (site, code) in order {
        let done = write(site, code);
        if done != Patched::Done {
            for site in written.into_iter().rev() {
                restore(site);
            }
            return Err(format!("{} at title+{:#x}: {done:?}", site.what, site.at));
        }
        written.push(site);
    }
    Ok(())
}

/// Puts `bytes` back at `at` (code this module wrote over them).
///
/// # Safety
/// `at..at + bytes.len()` is the title's mapped code and no thread runs it yet.
#[cfg(windows)]
unsafe fn restore(at: usize, bytes: &[u8]) {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut old = 0;
    // SAFETY: the caller's promise.
    unsafe {
        if VirtualProtect(at as *const _, bytes.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            tracing::error!(at = %format_args!("{at:#x}"), "target pool: a site could not be put back");
            return;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len());
        VirtualProtect(at as *const _, bytes.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, bytes.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live_render::load_target;

    #[test]
    fn the_pages_asked_are_rounded_and_capped() {
        assert_eq!(asked_pages(None), None);
        assert_eq!(asked_pages(Some("x")), None);
        assert_eq!(asked_pages(Some("512")), None, "not above the title's");
        assert_eq!(asked_pages(Some("1536")), Some(0x6000));
        assert_eq!(asked_pages(Some("1500")), Some(0x6000));
        assert_eq!(asked_pages(Some("99999")), Some(MAX_PAGES));
    }

    /// 02_n4k: the 4K group (rax) is larger than the title's pool (rcx) and
    /// than its page array's room; 1536 MiB holds it.
    #[test]
    fn the_4k_group_fits_1536_mib_and_not_the_titles_pool() {
        assert_eq!(u64::from(TITLE_PAGES) * PAGE, 0x2c60_0000);
        assert!(GROUP_4K > u64::from(TITLE_PAGES) * PAGE);
        assert!(
            GROUP_4K > u64::from(ARRAY_ROOM) * PAGE,
            "the array must move"
        );
        let pages = asked_pages(Some("1536")).unwrap();
        assert!(GROUP_4K <= u64::from(pages) * PAGE);
        assert!(pages <= MAX_PAGES);
    }

    /// (auditfix #506) The count goes last; a failed site puts back what was written.
    #[test]
    fn the_count_is_written_last_and_a_failure_undoes() {
        let mut codes = vec![(&COUNT, count_code(0x6000))];
        for site in &ARRAY_LEAS {
            codes.push((site, retarget(site, 0x2000_0000).unwrap()));
        }
        let log = std::cell::RefCell::new(Vec::new());
        let ok = write_in_order(
            &codes,
            |s, _| {
                log.borrow_mut().push(("w", s.at));
                Patched::Done
            },
            |s| log.borrow_mut().push(("r", s.at)),
        );
        assert!(ok.is_ok());
        assert_eq!(log.borrow().last(), Some(&("w", COUNT.at)));
        assert_eq!(log.borrow().len(), 5);
        log.borrow_mut().clear();
        let failing = ARRAY_LEAS[2].at;
        let r = write_in_order(
            &codes,
            |s, _| {
                log.borrow_mut().push(("w", s.at));
                if s.at == failing { Patched::Failed("refused") } else { Patched::Done }
            },
            |s| log.borrow_mut().push(("r", s.at)),
        );
        assert!(r.is_err());
        let log = log.into_inner();
        assert!(!log.contains(&("w", COUNT.at)), "the count never raised");
        let a = |i: usize| ARRAY_LEAS[i].at;
        assert_eq!(log, [("w", a(0)), ("w", a(1)), ("w", a(2)), ("r", a(1)), ("r", a(0))]);
    }

    #[test]
    fn the_sites_are_the_titles() {
        for site in &ARRAY_LEAS {
            assert_eq!(load_target(site), ARRAY, "{}", site.what);
            let moved = retarget(site, 0x2000_0000).unwrap();
            assert_eq!(moved[..3], site.bytes[..3]);
        }
        assert_eq!(count_code(TITLE_PAGES), COUNT.bytes);
        assert_eq!(count_code(0x6000), [0xbe, 0x00, 0x60, 0x00, 0x00]);
    }
}
