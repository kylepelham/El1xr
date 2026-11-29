//! (El1xr) `VICTORY_HUD_LAYOUT_4K=1` (off without it): with an output other
//! than 3840x2160 (`VICTORY_OUTPUT`), the title lays its menus, HUD, minimap
//! and pause map out on the 3840x2160 stage they are authored for and scales
//! them onto the output, as Series S does at 1080p. game_scarlett_master.exe
//! 1.0.2.1, image offsets.
//!
//! Everything that lays the interface out asks the settings for the layout
//! size (+0x7b4e10): the legacy UI size (settings +0x1ec/+0x1f0) when the
//! legacy UI flag (settings +0x1e8, a byte) is set, else the output size
//! (+0x204/+0x208). Its readers are the menus and HUD, the title's screen size
//! (+0x92d7924, which places the pause map's icons) and the pause map's
//! targets. Series S's preset sets the flag and 3840x2160; Series X's has the
//! flag at 0, since it always outputs 4K. With `VICTORY_OUTPUT=2560x1440`
//! (`resolution::OUTPUT`) the layout became 2560x1440 while the content stayed
//! 4K-sized: menus and HUD exactly 1.5 times too large (every screen transform
//! of the frontend layer 1.500x, trustno1's captures) and the pause map's
//! icons 1.5 times too far from its corner.
//!
//! Here:
//! - The settings collection's copy (+0x1d70750), which every settings store
//!   goes through (the start-up apply, runtime updates, backups): its last
//!   store of the video block (+0x1d70b98, `vmovups [rsi+638h], ymm0`, then
//!   `vzeroupper`) jumps to code in the `int3` padding at +0x55ff285 that does
//!   the same store, then writes the flag (1), the legacy size (3840x2160) and
//!   the output size asked for (collection +0x638, +0x63c, +0x654: the video
//!   settings start at +0x450), and jumps back.
//! - The UI pool (+0x247ad4a, `mov ecx, 4000000h`, 64 MiB on Series X; Series
//!   S's 0x5200000 is picked by `cmovne` before it) is made room for what the
//!   UI setup makes with the flag: two 3840x2160 legacy surfaces and two
//!   output-sized targets, RGBA8, 64 KiB tiles, rounded to 2 MiB (0x5e00000 at
//!   1440p; at 1080p it gives Series S's own 0x5200000). Without the room the
//!   title's allocator stops on its `int3` (+0x56a2afd).
//! - The SDR display mode (+0x615c100, 3840x2160 at 60 Hz) is only compared:
//!   it stays at 4K, as on Series S.
//!
//! At a 3840x2160 output the layout already is 3840x2160: nothing is written.
//! Every site is compared byte for byte first; all or none are written.
//!
//! Source: trustno1-coder/VIctory-NVIDIA PR #541 ("1440p Native UI Scaling
//! Fix", Remorc-e, merge `f68597bb`), ported onto `resolution::OUTPUT`.

use crate::resolution::{Patched, Site};

/// The switch.
pub const SWITCH: &str = "VICTORY_HUD_LAYOUT_4K";

/// The size the title's interface is authored for.
pub const LAYOUT: (u32, u32) = (3840, 2160);

/// The title's 3840x2160 SDR display mode (its own list, +0x615c0c0).
pub const SDR_MODE: Site = Site {
    at: 0x615c100,
    what: "SDR display mode (3840x2160, compared only)",
    bytes: &[
        0x00, 0x0f, 0x00, 0x00, 0x70, 0x08, 0x00, 0x00, 0x3c, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00,
        0x00,
    ],
};

/// The UI pool's Series X size in the UI setup +0x247ad10.
pub const UI_POOL: Site = Site {
    at: 0x247ad4a,
    what: "UI pool size (Series X)",
    bytes: &[0xb9, 0x00, 0x00, 0x00, 0x04], // mov ecx, 4000000h
};

/// The settings copy's last store of the video block.
pub const SETTINGS_COPY: Site = Site {
    at: 0x1d70b98,
    what: "settings copy: last video block store",
    bytes: &[
        0xc5, 0xfc, 0x11, 0x86, 0x38, 0x06, 0x00, 0x00, // vmovups [rsi+638h], ymm0
        0xc5, 0xf8, 0x77, // vzeroupper
    ],
};

/// `int3` padding between two functions (60 bytes from +0x55ff284; the first
/// is left as it is, after the `ret` before it).
pub const CAVE: Site = Site {
    at: 0x55ff285,
    what: "padding for the settings code",
    bytes: &[0xcc; 59],
};

/// Collection offsets the cave writes: the legacy UI flag, the legacy UI size
/// and the output size.
const FLAG_AT: u32 = 0x638;
const LEGACY_AT: u32 = 0x63c;
const OUTPUT_AT: u32 = 0x654;

/// The pool is rounded to this, as the title's left-over check expects
/// (`resolution::POOL_CHECK`).
const POOL_ROUND: u64 = 2 << 20;

/// Whether the switch asks for it.
pub fn asked(value: Option<&str>) -> bool {
    value.map(str::trim) == Some("1")
}

/// Bytes of one RGBA8 surface in 64 KiB tiles (128x128 texels each).
pub fn surface_bytes(width: u32, height: u32) -> u64 {
    const TILE: u32 = 128;
    u64::from(width.div_ceil(TILE)) * u64::from(height.div_ceil(TILE)) * 0x1_0000
}

/// The UI pool for an output of `width` x `height` with the flag set: two
/// legacy surfaces and two output targets, rounded to 2 MiB.
pub fn pool_size(width: u32, height: u32) -> u32 {
    let bytes = 2 * surface_bytes(LAYOUT.0, LAYOUT.1) + 2 * surface_bytes(width, height);
    u32::try_from(bytes.next_multiple_of(POOL_ROUND)).expect("the title's modes fit 32 bits")
}

/// What goes at [`UI_POOL`].
pub fn pool_code(width: u32, height: u32) -> Vec<u8> {
    let mut c = vec![UI_POOL.bytes[0]];
    c.extend(pool_size(width, height).to_le_bytes());
    c
}

fn pair(width: u32, height: u32) -> [u8; 8] {
    (u64::from(height) << 32 | u64::from(width)).to_le_bytes()
}

fn rel(to: usize, next: usize) -> [u8; 4] {
    ((to as i64 - next as i64) as i32).to_le_bytes()
}

/// What goes at [`CAVE`]: the store and `vzeroupper` it replaces, with the
/// three settings written between them, then the jump back.
pub fn cave_code(width: u32, height: u32) -> Vec<u8> {
    let mut c = SETTINGS_COPY.bytes[..8].to_vec(); // vmovups [rsi+638h], ymm0
    c.extend([0xc6, 0x86]); // mov byte [rsi+FLAG_AT], 1
    c.extend(FLAG_AT.to_le_bytes());
    c.push(1);
    c.extend([0x48, 0xb8]); // mov rax, legacy size
    c.extend(pair(LAYOUT.0, LAYOUT.1));
    c.extend([0x48, 0x89, 0x86]); // mov [rsi+LEGACY_AT], rax
    c.extend(LEGACY_AT.to_le_bytes());
    c.extend([0x48, 0xb8]); // mov rax, output size
    c.extend(pair(width, height));
    c.extend([0x48, 0x89, 0x86]); // mov [rsi+OUTPUT_AT], rax
    c.extend(OUTPUT_AT.to_le_bytes());
    c.extend(&SETTINGS_COPY.bytes[8..]); // vzeroupper
    c.push(0xe9); // jmp back
    let next = CAVE.at + c.len() + 4;
    c.extend(rel(SETTINGS_COPY.at + SETTINGS_COPY.bytes.len(), next));
    c
}

/// What goes at [`SETTINGS_COPY`]: `jmp` to the cave, then NOPs.
pub fn copy_code() -> Vec<u8> {
    let mut c = vec![0xe9];
    c.extend(rel(CAVE.at, SETTINGS_COPY.at + 5));
    c.resize(SETTINGS_COPY.bytes.len(), 0x90);
    c
}

/// The writes for an output of `width` x `height`, in the order they are
/// made (the cave before the jump to it); the SDR mode only compared. `None`
/// at 3840x2160, where the layout already is the output.
pub fn patches(width: u32, height: u32) -> Option<Vec<(&'static Site, Option<Vec<u8>>)>> {
    if (width, height) == LAYOUT {
        return None;
    }
    Some(vec![
        (&SDR_MODE, None),
        (&UI_POOL, Some(pool_code(width, height))),
        (&CAVE, Some(cave_code(width, height))),
        (&SETTINGS_COPY, Some(copy_code())),
    ])
}

/// Whether the image holds `code` at `at` (the output patch applied).
///
/// # Safety
/// The image of `size` bytes at `base` is mapped.
#[cfg(windows)]
unsafe fn holds(base: usize, size: usize, at: usize, code: &[u8]) -> bool {
    if at.checked_add(code.len()).is_none_or(|end| end > size) {
        return false;
    }
    // SAFETY: inside the mapped image (checked above).
    unsafe { std::slice::from_raw_parts((base + at) as *const u8, code.len()) == code }
}

/// Lays the UI out at 3840x2160 if asked and the output is another size; a
/// line each in the log and on standard output. Returns whether it was
/// written. Runs after `resolution::apply_asked`.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize) -> bool {
    if !asked(std::env::var(SWITCH).ok().as_deref()) {
        return false;
    }
    let output = crate::resolution::asked_output();
    if output.is_none_or(|o| o == LAYOUT) {
        tracing::info!("hud layout: the output is 3840x2160, the UI's own size: nothing to do");
        println!("hud layout: nothing to do (the output is 3840x2160, the UI's own size)");
        return false;
    }
    // SAFETY: the caller's promise.
    match unsafe { apply(base, size, output) } {
        Ok((w, h)) => {
            let pool = pool_size(w, h);
            tracing::info!(output = %format!("{w}x{h}"), pool = %format!("{pool:#x}"), "hud layout: patched");
            println!(
                "hud layout: UI laid out at 3840x2160 on the {w}x{h} output (legacy UI flag 1, UI pool {pool:#x}, settings copy title+{:#x} -> title+{:#x})",
                SETTINGS_COPY.at, CAVE.at
            );
            true
        }
        Err(why) => {
            tracing::warn!(why, "hud layout: not patched");
            println!("hud layout: not patched ({why})");
            false
        }
    }
}

/// Lays the UI out at 3840x2160 on the `output` asked for (`VICTORY_OUTPUT`).
///
/// # Safety
/// As [`apply_asked`].
#[cfg(windows)]
unsafe fn apply(base: usize, size: usize, output: Option<(u32, u32)>) -> Result<(u32, u32), String> {
    let Some((w, h)) = output else {
        return Err("no VICTORY_OUTPUT: the output is the title's 3840x2160".into());
    };
    let Some(sites) = patches(w, h) else {
        return Err(format!(
            "{w}x{h} is the size the UI is authored for: nothing to do"
        ));
    };
    let output = crate::resolution::output_code(w, h);
    // SAFETY: the caller's promise.
    if !unsafe { holds(base, size, crate::resolution::OUTPUT.at, &output) } {
        return Err(format!("the {w}x{h} output patch is not in place"));
    }
    for (site, _) in &sites {
        // SAFETY: the caller's promise.
        let found = unsafe { crate::resolution::matches(base, size, site) };
        if found != Patched::Done {
            return Err(format!("{} at title+{:#x}: {found:?}", site.what, site.at));
        }
    }
    for (site, code) in &sites {
        let Some(code) = code else { continue };
        // SAFETY: the caller's promise; every site matched above.
        let done = unsafe { crate::resolution::write(base, size, site, code) };
        if done != Patched::Done {
            return Err(format!("{} at title+{:#x}: {done:?}", site.what, site.at));
        }
        tracing::info!(site = %format!("{:#x}", site.at), what = site.what, "hud layout: site written");
    }
    Ok((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_parses() {
        assert!(asked(Some("1")));
        assert!(asked(Some(" 1 ")));
        assert!(!asked(Some("0")));
        assert!(!asked(Some("")));
        assert!(!asked(None));
    }

    /// The stock bytes are those trustno1's port checks by BLAKE3.
    #[test]
    fn the_settings_copy_is_pr541s() {
        assert_eq!(
            blake3::hash(SETTINGS_COPY.bytes).to_hex().as_str(),
            "9d8829e6720f7624fd7004b8905ccfd6e1d9c6610ec186100f8350e091344038"
        );
        assert_eq!(
            blake3::hash(SDR_MODE.bytes).to_hex().as_str(),
            "abfb5438d8153b6a0b8d08f33f4f0066e5383925b55aacc5f669131f3f51d4cf"
        );
    }

    /// PR #541's 0x5e00000 at 1440p, and Series S's own 0x5200000 at 1080p.
    #[test]
    fn the_pool_holds_the_legacy_surfaces() {
        assert_eq!(pool_size(2560, 1440), 0x5e0_0000);
        assert_eq!(pool_code(2560, 1440), [0xb9, 0x00, 0x00, 0xe0, 0x05]);
        assert_eq!(pool_size(1920, 1080), 0x520_0000);
        for (w, h) in crate::resolution::MODES {
            let used = 2 * surface_bytes(LAYOUT.0, LAYOUT.1) + 2 * surface_bytes(w, h);
            let pool = u64::from(pool_size(w, h));
            assert!(pool >= used && pool - used < POOL_ROUND, "{w}x{h}");
            assert!(pool > 0x400_0000, "{w}x{h}: larger than Series X's");
        }
    }

    #[test]
    fn the_cave_does_the_store_then_the_settings() {
        let c = cave_code(2560, 1440);
        assert!(c.len() <= CAVE.bytes.len());
        assert_eq!(c.len(), 57);
        assert_eq!(c[..8], SETTINGS_COPY.bytes[..8]);
        assert_eq!(c[8..15], [0xc6, 0x86, 0x38, 0x06, 0, 0, 1]);
        assert_eq!(c[15..17], [0x48, 0xb8]);
        assert_eq!(c[17..25], [0x00, 0x0f, 0, 0, 0x70, 0x08, 0, 0]);
        assert_eq!(c[25..32], [0x48, 0x89, 0x86, 0x3c, 0x06, 0, 0]);
        assert_eq!(c[32..34], [0x48, 0xb8]);
        assert_eq!(c[34..42], [0x00, 0x0a, 0, 0, 0xa0, 0x05, 0, 0]);
        assert_eq!(c[42..49], [0x48, 0x89, 0x86, 0x54, 0x06, 0, 0]);
        assert_eq!(c[49..52], [0xc5, 0xf8, 0x77]);
        assert_eq!(c[52], 0xe9);
        let back = i32::from_le_bytes(c[53..57].try_into().unwrap());
        assert_eq!(
            (CAVE.at + c.len()).wrapping_add_signed(back as isize),
            SETTINGS_COPY.at + SETTINGS_COPY.bytes.len()
        );
    }

    #[test]
    fn the_copy_jumps_to_the_cave() {
        let c = copy_code();
        assert_eq!(c.len(), SETTINGS_COPY.bytes.len());
        assert_eq!(c[0], 0xe9);
        let to = i32::from_le_bytes(c[1..5].try_into().unwrap());
        assert_eq!(
            (SETTINGS_COPY.at + 5).wrapping_add_signed(to as isize),
            CAVE.at
        );
        assert!(c[5..].iter().all(|&b| b == 0x90));
    }

    #[test]
    fn nothing_at_4k_and_the_cave_before_its_jump() {
        assert!(patches(3840, 2160).is_none());
        let p = patches(2560, 1440).unwrap();
        let order: Vec<usize> = p.iter().map(|(s, _)| s.at).collect();
        assert_eq!(order, [SDR_MODE.at, UI_POOL.at, CAVE.at, SETTINGS_COPY.at]);
        assert!(p[0].1.is_none(), "the SDR mode is only compared");
        for (site, code) in &p {
            if let Some(code) = code {
                assert!(code.len() <= site.bytes.len(), "{}", site.what);
            }
        }
    }

    /// A fake image with the stock bytes and the output patch is written at
    /// every site; one site different and nothing is written.
    #[cfg(windows)]
    #[test]
    fn all_or_none() {
        use crate::resolution::{OUTPUT, output_code};
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
        };
        let size = SDR_MODE.at + SDR_MODE.bytes.len();
        // SAFETY: fresh memory of our own.
        unsafe {
            let base = VirtualAlloc(
                std::ptr::null(),
                size,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as usize;
            assert_ne!(base, 0);
            let put = |at: usize, b: &[u8]| {
                std::ptr::copy_nonoverlapping(b.as_ptr(), (base + at) as *mut u8, b.len())
            };
            for s in [&SDR_MODE, &UI_POOL, &SETTINGS_COPY, &CAVE] {
                put(s.at, s.bytes);
            }
            put(OUTPUT.at, &output_code(2560, 1440));
            let check = |s: &Site, b: &[u8]| holds(base, size, s.at, b);
            let sites = patches(2560, 1440).unwrap();
            // One site off: nothing written.
            put(UI_POOL.at, &[0xb9, 0, 0, 0, 5]);
            let asked = Some((2560, 1440));
            assert!(apply(base, size, asked).is_err());
            assert!(check(&SETTINGS_COPY, SETTINGS_COPY.bytes));
            assert!(check(&CAVE, CAVE.bytes));
            put(UI_POOL.at, UI_POOL.bytes);
            assert_eq!(apply(base, size, asked), Ok((2560, 1440)));
            for (s, code) in &sites {
                assert!(check(s, code.as_deref().unwrap_or(s.bytes)), "{}", s.what);
            }
            // Written once: refused the second time.
            assert!(apply(base, size, asked).is_err());
            VirtualFree(base as *mut _, 0, MEM_RELEASE);
        }
    }
}
