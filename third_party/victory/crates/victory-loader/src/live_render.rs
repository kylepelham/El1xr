//! (El1xr) `VICTORY_LIVE_RESOLUTION=1`: finds the title's render size for
//! `victory_core::live_resolution` (game_scarlett_master.exe 1.0.2.1, image
//! offsets). +0x1de4030 is its one writer: `mov [rip+d], eax` at +0x1de40d5
//! (width) and +0x1de40ff (height), into +0x99fecf8/+0x99fecfc in `.data`.
//! Both stores are compared byte for byte first; another build is left alone.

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

/// Where a `mov [rip+d32], eax` at `site` stores.
pub fn store_target(site: &Site) -> usize {
    let d = i32::from_le_bytes(site.bytes[2..6].try_into().unwrap());
    (site.at as i64 + site.bytes.len() as i64 + i64::from(d)) as usize
}

/// Why live changes cannot be armed with these switches, if they cannot.
pub fn refused(upscaler: Option<u32>, dispatch_ours: bool) -> Option<&'static str> {
    if upscaler != Some(7) {
        return Some("the title's upscaler is not FidelityFX (VICTORY_UPSCALER=7)");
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

/// Arms live changes when the switch is on and the title's bytes are the
/// expected ones; a line in the log and on standard output either way.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped for the run.
pub unsafe fn arm(base: usize, size: usize, dispatch_ours: bool) -> bool {
    if !victory_core::live_resolution::enabled() {
        return false;
    }
    if let Some(why) = refused(asked_upscaler(), dispatch_ours) {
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
    // SAFETY: two aligned u32s in the title's `.data`, mapped and writable
    // for the run (the stores above write them).
    unsafe { victory_core::live_resolution::arm(base + RENDER_SIZE, output, alloc) };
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
    fn the_stores_write_the_render_size() {
        assert_eq!(store_target(&WIDTH_STORE), RENDER_SIZE);
        assert_eq!(store_target(&HEIGHT_STORE), RENDER_SIZE + 4);
        assert_eq!(RENDER_SIZE % 8, 0);
    }

    #[test]
    fn arming_needs_fidelityfx_and_the_dispatch() {
        assert!(refused(Some(7), true).is_none());
        assert!(refused(Some(6), true).is_some());
        assert!(refused(None, true).is_some());
        assert!(refused(Some(7), false).is_some());
        assert_eq!(allocation((3840, 2160), None), (3840, 2160));
        assert_eq!(allocation((3840, 2160), Some(1.0)), (3840, 2160));
        assert_eq!(allocation((3840, 2160), Some(0.667)), (2561, 1440));
    }
}
