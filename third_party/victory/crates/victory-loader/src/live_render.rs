//! (El1xr) `VICTORY_LIVE_RESOLUTION=1`: finds the title's render size for
//! `victory_core::live_resolution` (game_scarlett_master.exe 1.0.2.1, image
//! offsets). +0x1de4030 is its one writer: `mov [rip+d], eax` at +0x1de40d5
//! (width) and +0x1de40ff (height), into +0x99fecf8/+0x99fecfc in `.data`.
//! Both stores are compared byte for byte first; another build is left alone.
//!
//! The title's target re-make (+0x26191e0, at a session change) and the
//! FidelityFX context (+0x28f0710) size what they make from the render size
//! they read then; a live size smaller than the allocation would shrink them
//! and a later larger one overrun them. [`SIZED_LOADS`] makes those loads
//! read a copy that stays the allocation, as do two more makers that size
//! what they make from it: +0xfebd50 (a target, from +0x1e777e0 and the
//! re-make callback +0x25f35a0) and +0x5a8c1f0 (a buffer of 16x16 tiles).
//!
//! At the whole output (scale 1.0, `VICTORY_TITLE_HEAP_EXTRA_MB` >= 1024),
//! the title takes render == output for no upscale: +0x1edb000 skips the
//! upscale targets (`jne` at +0x1edba18) and two per-frame passes clear
//! their upscaling bit (+0x200ecdf, +0x5577653), so the upscale is not
//! dispatched. [`NATIVE_SITES`] keeps both, so DLAA is DLSS at 1:1.

use crate::resolution::{Patched, Site, asked_ffx_scale, asked_output, asked_upscaler, matches};
use victory_core::render_plan::{TITLE_OUTPUT, title_render_size};

/// The render width's store in +0x1de4030.
pub const WIDTH_STORE: Site = Site {
    at: 0x1de40d5,
    what: "render width store",
    bytes: &[0x89, 0x05, 0x1d, 0xac, 0xc1, 0x07],
};

/// The render height's store in +0x1de4030.
pub const HEIGHT_STORE: Site = Site {
    at: 0x1de40ff,
    what: "render height store",
    bytes: &[0x89, 0x05, 0xf7, 0xab, 0xc1, 0x07],
};

/// The render size: width, then height.
pub const RENDER_SIZE: usize = 0x99fecf8;

/// +0xfebd50's copy of the size of the target it makes (stored at +0xfec0a8
/// and +0xfec0af), read each frame by +0x11a7bd0, +0x11a7dd0 and +0x11a8290
/// for their constants. `VICTORY_LIVE_RES_MIRROR=1` writes the live size
/// there too.
pub const TARGET_COPY: usize = 0x7b97b80;

/// The stores of [`TARGET_COPY`] (checked before it is mirrored).
pub const TARGET_COPY_STORES: [Site; 2] = [
    Site {
        at: 0xfec0a8,
        what: "target copy width store",
        bytes: &[0x44, 0x89, 0x05, 0xd1, 0xba, 0xba, 0x06],
    },
    Site {
        at: 0xfec0af,
        what: "target copy height store",
        bytes: &[0x44, 0x89, 0x0d, 0xce, 0xba, 0xba, 0x06],
    },
];

/// The render == output branches ([`NATIVE_SITES`]): each is made a nop.
pub const NATIVE_SITES: [Site; 3] = [
    Site {
        at: 0x1edba18,
        what: "upscale targets skipped at native",
        bytes: &[0x0f, 0x85, 0xd7, 0x13, 0x00, 0x00],
    },
    Site {
        at: 0x200ecdf,
        what: "upscaling bit cleared at native (a)",
        bytes: &[0x74, 0x17],
    },
    Site {
        at: 0x5577653,
        what: "upscaling bit cleared at native (b)",
        bytes: &[0x74, 0x39],
    },
];

/// A same-length nop for 2 or 6 bytes.
pub fn nop(n: usize) -> Vec<u8> {
    match n {
        2 => vec![0x66, 0x90],
        6 => vec![0x66, 0x0f, 0x1f, 0x44, 0x00, 0x00],
        _ => vec![0x90; n],
    }
}

/// Render size loads (`mov r32, [rip+d32]`) that size targets.
pub const SIZED_LOADS: [Site; 10] = [
    Site {
        at: 0x1edb033,
        what: "target height load",
        bytes: &[0x8b, 0x1d, 0xc3, 0x3c, 0xb2, 0x07],
    },
    Site {
        at: 0x1edb040,
        what: "target width load",
        bytes: &[0x8b, 0x3d, 0xb2, 0x3c, 0xb2, 0x07],
    },
    Site {
        at: 0x28f0735,
        what: "FidelityFX context width load",
        bytes: &[0x8b, 0x05, 0xbd, 0xe5, 0x10, 0x07],
    },
    Site {
        at: 0x28f074b,
        what: "FidelityFX context height load",
        bytes: &[0x8b, 0x05, 0xab, 0xe5, 0x10, 0x07],
    },
    Site {
        at: 0x28f095b,
        what: "FidelityFX target height load",
        bytes: &[0x44, 0x8b, 0x0d, 0x9a, 0xe3, 0x10, 0x07],
    },
    Site {
        at: 0x28f0962,
        what: "FidelityFX target width load",
        bytes: &[0x44, 0x8b, 0x05, 0x8f, 0xe3, 0x10, 0x07],
    },
    Site {
        at: 0xfec093,
        what: "+0xfebd50 target width load",
        bytes: &[0x44, 0x8b, 0x05, 0x5e, 0x2c, 0xa1, 0x08],
    },
    Site {
        at: 0xfec09a,
        what: "+0xfebd50 target height load",
        bytes: &[0x44, 0x8b, 0x0d, 0x5b, 0x2c, 0xa1, 0x08],
    },
    Site {
        at: 0x5a8c318,
        what: "+0x5a8c1f0 tile buffer load (a)",
        bytes: &[0x44, 0x8b, 0x35, 0xdd, 0x29, 0xf7, 0x03],
    },
    Site {
        at: 0x5a8c31f,
        what: "+0x5a8c1f0 tile buffer load (b)",
        bytes: &[0x8b, 0x05, 0xd3, 0x29, 0xf7, 0x03],
    },
];

/// Where a `mov r32, [rip+d32]` (its last four bytes the displacement) at
/// `site` loads from.
pub fn load_target(site: &Site) -> usize {
    let n = site.bytes.len();
    let d = i32::from_le_bytes(site.bytes[n - 4..].try_into().unwrap());
    (site.at as i64 + n as i64 + i64::from(d)) as usize
}

/// `site`'s load retargeted to `to` (an image offset): the same bytes with
/// the displacement changed; `None` out of `rel32` reach.
pub fn retarget(site: &Site, to: i64) -> Option<Vec<u8>> {
    let n = site.bytes.len();
    let d = i32::try_from(to - (site.at as i64 + n as i64)).ok()?;
    let mut code = site.bytes.to_vec();
    code[n - 4..].copy_from_slice(&d.to_le_bytes());
    Some(code)
}

/// Where a `mov [rip+d32], eax` at `site` stores.
pub fn store_target(site: &Site) -> usize {
    let d = i32::from_le_bytes(site.bytes[2..6].try_into().unwrap());
    (site.at as i64 + site.bytes.len() as i64 + i64::from(d)) as usize
}

/// Why live changes cannot be armed with these switches, if they cannot.
pub fn refused(
    upscaler: Option<u32>,
    dispatch_ours: bool,
    ffx_scale: Option<f32>,
    full: bool,
) -> Option<&'static str> {
    if upscaler != Some(7) {
        return Some("the title's upscaler is not FidelityFX (VICTORY_UPSCALER=7)");
    }
    if !full && ffx_scale.is_none_or(|s| s >= 1.0) {
        return Some(
            "the title would start at its whole output (VICTORY_FFX_SCALE unset or 1): its heap runs out at 4K",
        );
    }
    if !dispatch_ours {
        return Some("the title's upscale dispatch is not ours");
    }
    None
}

/// The size the title's targets are made at: the output times the
/// FidelityFX scale it starts at.
pub fn allocation(output: (u32, u32), ffx_scale: Option<f32>) -> (u32, u32) {
    title_render_size(output, ffx_scale.unwrap_or(1.0))
}

/// `VICTORY_TITLE_HEAP_EXTRA_MB` >= 1024 and `VICTORY_TITLE_TARGET_POOL_MB`
/// >= 1344.
pub fn heap_full() -> bool {
    use victory_core::live_resolution::{HEAP_SWITCH, POOL_SWITCH, full_allocation};
    full_allocation(
        std::env::var(HEAP_SWITCH).ok().as_deref(),
        std::env::var(POOL_SWITCH).ok().as_deref(),
    )
}

/// Whether [`NATIVE_SITES`] are written: the upscale is ours, through
/// FidelityFX at scale 1.0, with the heap large enough.
pub fn wants_native(upscaler: Option<u32>, dispatch_ours: bool, ffx_scale: Option<f32>, full: bool) -> bool {
    full && dispatch_ours && upscaler == Some(7) && ffx_scale.is_some_and(|s| s >= 1.0)
}

/// Keeps the upscale at render == output ([`NATIVE_SITES`]) when
/// [`wants_native`]; all three or none. A line either way when it applies.
///
/// # Safety
/// As [`arm`].
#[cfg(windows)]
pub unsafe fn keep_native_upscale(base: usize, size: usize, dispatch_ours: bool) -> bool {
    use crate::resolution::write;
    if !wants_native(asked_upscaler(), dispatch_ours, asked_ffx_scale(), heap_full()) {
        return false;
    }
    for site in &NATIVE_SITES {
        // SAFETY: the caller's promise.
        let found = unsafe { matches(base, size, site) };
        if found != Patched::Done {
            tracing::warn!(site = %format_args!("{:#x}", site.at), what = site.what, ?found, "native upscale: unchanged (another build?)");
            println!("native upscale: unchanged ({} at title+{:#x}: {found:?})", site.what, site.at);
            return false;
        }
    }
    for site in &NATIVE_SITES {
        // SAFETY: the caller's promise; every site matched above.
        let done = unsafe { write(base, size, site, &nop(site.bytes.len())) };
        if done != Patched::Done {
            println!("native upscale: {} at title+{:#x}: {done:?}", site.what, site.at);
            return false;
        }
    }
    tracing::info!("native upscale: the upscale stays on at render == output (DLAA is DLSS at 1:1)");
    println!("native upscale: kept at render == output (title+0x1edba18, +0x200ecdf, +0x5577653)");
    true
}

/// One writable page within `rel32` reach of `[base, base + size)`. Leaked:
/// the title's loads read it for the life of the process.
#[cfg(windows)]
fn near_page(base: usize, size: usize) -> Option<usize> {
    near_alloc(base, size, 4096)
}

/// `bytes` of zeroed, writable memory within `rel32` reach of the image
/// (`[base, base + size)`), never freed.
#[cfg(windows)]
pub(crate) fn near_alloc(base: usize, size: usize, bytes: usize) -> Option<usize> {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc,
    };
    const GRANULE: usize = 0x1_0000;
    if size >= 1 << 30 {
        return None;
    }
    let above = (base + size).next_multiple_of(GRANULE);
    for k in 0..(1usize << 14) {
        for hint in [base.checked_sub((k + 1) * GRANULE), Some(above + k * GRANULE)] {
            let Some(hint) = hint else { continue };
            // SAFETY: a fresh allocation at a free address, or null.
            let p = unsafe {
                VirtualAlloc(hint as *const _, bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE)
            };
            if !p.is_null() {
                return Some(p as usize);
            }
        }
    }
    None
}

/// Writes the patches above (all, or none if any site differs); the
/// allocation copy is placed at a fresh page near the image.
///
/// # Safety
/// As [`arm`].
#[cfg(windows)]
unsafe fn patch(base: usize, size: usize, alloc: (u32, u32)) -> Result<(), String> {
    use crate::resolution::write;
    for site in &SIZED_LOADS {
        // SAFETY: the caller's promise.
        let found = unsafe { matches(base, size, site) };
        if found != Patched::Done {
            return Err(format!("{} at title+{:#x}: {found:?}", site.what, site.at));
        }
    }
    let page = near_page(base, size).ok_or("no free page near the image")?;
    // SAFETY: a fresh, committed, writable page of our own.
    unsafe {
        *(page as *mut [u32; 2]) = [alloc.0, alloc.1];
    }
    let copy = page as i64 - base as i64;
    for site in &SIZED_LOADS {
        let code = retarget(site, copy + (load_target(site) - RENDER_SIZE) as i64)
            .ok_or("the page is out of reach")?;
        // SAFETY: the caller's promise; every site matched above.
        let done = unsafe { write(base, size, site, &code) };
        if done != Patched::Done {
            return Err(format!("{} at title+{:#x}: {done:?}", site.what, site.at));
        }
    }
    Ok(())
}

/// Arms live changes when the switch is on and the title's bytes are the
/// expected ones; a line in the log and on standard output either way.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped for the run, and no
/// thread runs its code yet.
#[cfg(windows)]
pub unsafe fn arm(base: usize, size: usize, dispatch_ours: bool) -> bool {
    if !victory_core::live_resolution::enabled() {
        return false;
    }
    if let Some(why) = refused(asked_upscaler(), dispatch_ours, asked_ffx_scale(), heap_full()) {
        tracing::warn!(why, "live resolution: off");
        println!("live resolution: off ({why})");
        return false;
    }
    for site in [&WIDTH_STORE, &HEIGHT_STORE] {
        // SAFETY: the caller's promise.
        let found = unsafe { matches(base, size, site) };
        if found != Patched::Done {
            tracing::warn!(site = %format_args!("{:#x}", site.at), what = site.what, ?found, "live resolution: off, the title's bytes there are not the ones expected (another build?)");
            println!(
                "live resolution: off ({} at title+{:#x}: {found:?})",
                site.what, site.at
            );
            return false;
        }
    }
    let output = asked_output().unwrap_or(TITLE_OUTPUT);
    let alloc = allocation(output, asked_ffx_scale());
    // SAFETY: the caller's promise.
    if let Err(why) = unsafe { patch(base, size, alloc) } {
        tracing::warn!(why, "live resolution: off, a site could not be patched (another build?)");
        println!("live resolution: off ({why})");
        return false;
    }
    // SAFETY: two aligned u32s in the title's `.data`, mapped and writable
    // for the run (the stores above write them).
    unsafe { victory_core::live_resolution::arm(base + RENDER_SIZE, output, alloc) };
    if victory_core::live_resolution::mirror_enabled() {
        // SAFETY: the caller's promise.
        let ok = TARGET_COPY_STORES.iter().all(|s| unsafe { matches(base, size, s) } == Patched::Done);
        if ok {
            // SAFETY: as above: the title's `.data`, written by those stores.
            unsafe { victory_core::live_resolution::mirror(base + TARGET_COPY) };
            println!("live resolution: mirroring the size into title+{TARGET_COPY:#x}");
        } else {
            println!("live resolution: not mirroring (the target copy stores differ)");
        }
    }
    tracing::info!(?output, ?alloc, "live resolution: armed");
    println!(
        "live resolution: armed (output {}x{}, targets {}x{}; resolution, upscaler and quality apply live)",
        output.0, output.1, alloc.0, alloc.1
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_copy_stores_write_the_target_copy() {
        // `mov [rip+d32], r8d/r9d`: seven bytes, the displacement last.
        assert_eq!(load_target(&TARGET_COPY_STORES[0]), TARGET_COPY);
        assert_eq!(load_target(&TARGET_COPY_STORES[1]), TARGET_COPY + 4);
    }

    #[test]
    fn the_stores_write_the_render_size() {
        assert_eq!(store_target(&WIDTH_STORE), RENDER_SIZE);
        assert_eq!(store_target(&HEIGHT_STORE), RENDER_SIZE + 4);
        assert_eq!(RENDER_SIZE % 8, 0);
    }

    #[test]
    fn the_sized_loads_read_the_render_size_and_move_to_the_copy() {
        for site in &SIZED_LOADS {
            let t = load_target(site);
            assert!(t == RENDER_SIZE || t == RENDER_SIZE + 4, "{}", site.what);
            let copy = 0x6000_0000_i64;
            let moved = Site {
                at: site.at,
                what: site.what,
                bytes: retarget(site, copy + (t - RENDER_SIZE) as i64).unwrap().leak(),
            };
            assert_eq!(moved.bytes[..moved.bytes.len() - 4], site.bytes[..site.bytes.len() - 4]);
            assert_eq!(load_target(&moved) as i64, copy + (t - RENDER_SIZE) as i64);
        }
        assert!(retarget(&SIZED_LOADS[0], 0x1_0000_0000).is_none());
    }

    #[test]
    fn arming_needs_fidelityfx_and_the_dispatch() {
        let q = Some(0.6666667);
        assert!(refused(Some(7), true, q, false).is_none());
        assert!(refused(Some(6), true, q, false).is_some());
        assert!(refused(None, true, q, false).is_some());
        assert!(refused(Some(7), false, q, false).is_some());
        // The 05_lr crash: FidelityFX at scale 1.0 on a 4K output.
        assert!(refused(Some(7), true, Some(1.0), false).is_some());
        assert!(refused(Some(7), true, None, false).is_some());
        // Unless the heap is enlarged.
        assert!(refused(Some(7), true, Some(1.0), true).is_none());
        assert!(wants_native(Some(7), true, Some(1.0), true));
        assert!(!wants_native(Some(7), true, Some(1.0), false));
        assert!(!wants_native(Some(7), true, q, true));
        assert!(!wants_native(Some(7), false, Some(1.0), true));
        for site in &NATIVE_SITES {
            assert_eq!(nop(site.bytes.len()).len(), site.bytes.len());
        }
        assert_eq!(allocation((3840, 2160), None), (3840, 2160));
        assert_eq!(allocation((3840, 2160), Some(1.0)), (3840, 2160));
        assert_eq!(allocation((3840, 2160), Some(0.667)), (2561, 1440));
    }
}
