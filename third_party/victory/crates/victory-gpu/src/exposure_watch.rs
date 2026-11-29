//! (phonescreen, #115, round 12) `VICTORY_EXPOSURE_WATCH=1` (live, off by
//! default, diag only): the exposure passes the phone screen's emissive
//! gate hangs on.
//!
//! trustno1-coder/VIctory-NVIDIA #545 (RTX 5090, the same diner shot): the
//! screen draw carries the video colour, but its G-buffer emissive bit is
//! set only if texel (0,0) of a 1x1 R32G32B32A32 texture times the
//! emissive luminance reaches 0.25, and that texel is `[2^-10, -10, -10,
//! 0]` (both ping-pong textures). `PS_ResetExposure` (42ac930cbc57650f)
//! writes a 1x1 target with `.y == .z`, and with its frame constants all
//! zero (its constant buffer at heap slot `(b0[2].y + 160) >> 5`, register
//! 65 = 0) its log path is `-10 + 0`: exactly that texel. A constant
//! buffer the host shows as null (a title slot past the capped host heap,
//! 737,855 on the RTX 5090, or a slot not made) gives those zeros.
//!
//! For each draw or dispatch whose program is an exposure or luminance
//! pass (name holds `Exposure`, `avgLuminanceCompute` or `Luminance` and
//! `Histogram`), once per frame and program: its target 0, and for the
//! heap byte offsets in `b0` dwords 5 (register 1.y: the compute passes)
//! and 9 (register 2.y: the pixel passes), each of the slots at `+0` to
//! `+160` (the offsets the passes add): the slot, what the host shows there
//! (`made`, `null`, `other_view`, `past_the_host_heap`) and, for a constant
//! buffer, registers 54-56 and 63-66 (`x` of each) of the title's memory
//! and whether all are zero (`heap find`-style text: `exposure watch:`).
//!
//! The 1x1 targets' texels: with `VICTORY_OCEAN_READBACK=1
//! VICTORY_TEXTURE_BACK=1x1f2` too, a list that draws an exposure pass into
//! a 1x1 R32G32B32A32 target copies it back into title memory when it has
//! run (`crate::texback`, the ocean's copy-back, which otherwise takes only
//! unordered-access writes), and each watched line shows the target's
//! first texel there (`rt0_texel`: what the last run left).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use victory_core::settings::Live;

static WATCH: Live = Live::new("VICTORY_EXPOSURE_WATCH", |v| {
    u64::from(v.map(str::trim) == Some("1"))
});

/// (#337) `VICTORY_EXPOSURE_WATCH_FRAMES` (live): `<start>..<end>` frames or
/// `<start>s..<end>s` seconds, as `VICTORY_PIXEL_WATCH_FRAMES`. Only passes inside it
/// are logged or count against [`MOST_LINES`] (`train_b5ae_diag/11_insA` spent the cap
/// by frame 2399, before the black inspect frame began). Empty: the whole run.
static WINDOW: Live = Live::new("VICTORY_EXPOSURE_WATCH_FRAMES", |v| {
    crate::pixel_watch::pack_window(crate::pixel_watch::parse_window(v))
});

/// Whether `frame` (at `secs` into the run) is inside the window.
fn in_window(frame: u64, secs: impl FnOnce() -> u64) -> bool {
    use crate::pixel_watch::Window;
    match crate::pixel_watch::unpack_window(WINDOW.get()) {
        Window::All => true,
        w @ Window::Frames { .. } => crate::pixel_watch::frame_in_window(frame, 0, 1, w),
        w @ Window::Seconds { .. } => crate::pixel_watch::frame_in_window(frame, secs(), 1, w),
    }
}

/// Lines of one frame at most.
const MOST_FRAME_LINES: usize = 32;
/// Lines of a run at most.
const MOST_LINES: u32 = 4000;
/// The `b0` dwords that hold heap byte offsets: register 1.y (compute
/// passes) and 2.y (pixel passes).
pub(crate) const BASE_DWORDS: [usize; 2] = [5, 9];
/// The offsets the passes add to a base before `>> 5`.
pub(crate) const OFFSETS: [u32; 6] = [0, 32, 64, 96, 128, 160];
/// The constant registers whose `x` is logged (the reset pass's).
pub(crate) const REGISTERS: [usize; 7] = [54, 55, 56, 63, 64, 65, 66];

static FRAME: Mutex<(u64, Vec<u64>)> = Mutex::new((u64::MAX, Vec::new()));
static LINES: AtomicU32 = AtomicU32::new(0);

/// Whether the switch is on.
pub(crate) fn on() -> bool {
    WATCH.get() != 0
}

/// Whether a program of this name is watched.
pub(crate) fn watched(name: &str) -> bool {
    name.contains("Exposure")
        || name.contains("avgLuminanceCompute")
        || (name.contains("Luminance") && name.contains("Histogram"))
}

/// Whether program `key` gets its line this frame (once per frame and
/// program, within the caps).
pub(crate) fn first_this_frame(frame: u64, key: u64) -> bool {
    if !in_window(frame, || victory_core::settings::started().elapsed().as_secs()) {
        return false;
    }
    let mut f = FRAME.lock().unwrap_or_else(|p| p.into_inner());
    if f.0 != frame {
        *f = (frame, Vec::new());
    }
    if f.1.contains(&key) || f.1.len() >= MOST_FRAME_LINES {
        return false;
    }
    if LINES.fetch_add(1, Ordering::Relaxed) >= MOST_LINES {
        return false;
    }
    f.1.push(key);
    true
}

/// The heap slot a base and an offset name.
pub(crate) fn slot(base: u32, offset: u32) -> u32 {
    base.wrapping_add(offset) >> 5
}

/// `x` of each of [`REGISTERS`] in a constant buffer's words (`None` past
/// its end), and whether every one read is zero.
pub(crate) fn registers(words: &[u32]) -> (Vec<Option<u32>>, bool) {
    let xs: Vec<Option<u32>> = REGISTERS
        .iter()
        .map(|&r| words.get(4 * r).copied())
        .collect();
    let zero = xs.iter().flatten().all(|&w| w == 0);
    (xs, zero)
}

/// (inspectview, #337) Every register the reset and calculate passes read
/// from their constant buffer, all four lanes as floats (`54:[..] 55:[..]`):
/// the fit (54-56), the curve range (63), the manual/curve switches (64,
/// 65) and the clamp (66: min, max, offset, scale). From these and the
/// luminance texel (`+32`'s `.y`) the reset value can be worked out by
/// hand and set against `rt0_texel`. Registers past the buffer are left out.
pub(crate) fn vectors(words: &[u32]) -> String {
    REGISTERS
        .iter()
        .filter_map(|&r| {
            let w = words.get(4 * r..4 * r + 4)?;
            let v: Vec<f32> = w.iter().map(|&x| f32::from_bits(x)).collect();
            Some(format!("{r}:{v:?}"))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The first texel of a 1x1 R32G32B32A32 target as its title memory holds
/// it (texel (0,0) is at the start in every console layout).
pub(crate) fn texel(words: &[u32]) -> Option<[f32; 4]> {
    let w = words.get(..4)?;
    Some([w[0], w[1], w[2], w[3]].map(f32::from_bits))
}

/// Builds the `b0` user-data dwords a translated shader reads (`USER_DATA_SPACE = 0`,
/// bound as root 32-bit constants) using `resolve(slot, root, dword)`.
pub(crate) fn user_data_words(
    entries: &[victory_shader::emit::UserData],
    dwords: u32,
    mut resolve: impl FnMut(u8, victory_shader::RootType, u32) -> u32,
) -> Vec<u32> {
    let mut out = vec![0u32; dwords as usize];
    for u in entries {
        if matches!(u.root, victory_shader::RootType::Other(_)) {
            continue;
        }
        if let Some(cell) = out.get_mut(u.index as usize) {
            *cell = resolve(u.slot, u.root, u.dword);
        }
    }
    out
}

/// The `(dword_index, base_byte_offset)` pairs in `words` to inspect in the
/// view heap: every `RootType::Table` entry in `entries` (including offset 0)
/// plus any non-zero [`BASE_DWORDS`] entry within `words` (never indexing past
/// `words.len()`, e.g. 8-dword compute `b0`).
pub(crate) fn base_dwords(
    entries: &[victory_shader::emit::UserData],
    words: &[u32],
) -> Vec<(usize, u32)> {
    let mut out: Vec<(usize, u32)> = Vec::new();
    for u in entries {
        if u.root == victory_shader::RootType::Table {
            let d = u.index as usize;
            if let Some(&base) = words.get(d)
                && !out.iter().any(|&(seen, _)| seen == d)
            {
                out.push((d, base));
            }
        }
    }
    for d in BASE_DWORDS {
        if let Some(&base) = words.get(d)
            && base != 0
            && !out.iter().any(|&(seen, _)| seen == d)
        {
            out.push((d, base));
        }
    }
    out.sort_unstable_by_key(|&(d, _)| d);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposure_and_luminance_passes_are_watched() {
        for name in [
            "PS_ResetExposure",
            "PS_CalculateExposure",
            "PS_SetExposurePrevious",
            "avgLuminanceCompute_LuminanceFromHDRBinkCS",
            "CS_ComputeAverageLuminanceFromHistogramCS",
        ] {
            assert!(watched(name), "{name}");
        }
        assert!(!watched("PS_BinkNoAlpha"));
        assert!(!watched("CS_ComputeLuminanceBilateralGrid"));
    }

    /// Once per frame and program; a new frame starts over.
    #[test]
    fn a_program_gets_one_line_a_frame() {
        assert!(first_this_frame(10, 1));
        assert!(!first_this_frame(10, 1));
        assert!(first_this_frame(10, 2));
        assert!(first_this_frame(11, 1));
    }

    /// The reset pass's constant buffer: `(b0[2].y + 160) >> 5`.
    #[test]
    fn slots_are_base_plus_offset_over_32() {
        assert_eq!(slot(32 * 900_000, 160), 900_005);
        assert_eq!(slot(u32::MAX, 160), (u32::MAX.wrapping_add(160)) >> 5);
    }

    /// All-zero constants (a null view) are told apart from real ones;
    /// registers past the buffer are not read.
    #[test]
    fn zero_constants_are_told() {
        let mut words = vec![0u32; 4 * 67];
        assert_eq!(registers(&words).1, true);
        words[4 * 65] = 1;
        let (xs, zero) = registers(&words);
        assert!(!zero);
        assert_eq!(xs[5], Some(1));
        assert_eq!(registers(&words[..4 * 60]).0[3], None);
    }

    #[test]
    fn the_window_keeps_lines_for_its_frames_only() {
        if !victory_core::settings::check_live(
            "VICTORY_EXPOSURE_WATCH_FRAMES",
            "100..200",
            || in_window(50, || 0),
            true,
            false,
        ) {
            return;
        }
        assert!(victory_core::settings::set("VICTORY_EXPOSURE_WATCH_FRAMES", "100..200").is_ok());
        assert!(in_window(100, || 0) && in_window(200, || 0) && !in_window(201, || 0));
        assert!(victory_core::settings::set("VICTORY_EXPOSURE_WATCH_FRAMES", "125s..170s").is_ok());
        assert!(!in_window(5000, || 124) && in_window(5000, || 125) && !in_window(10, || 171));
        assert!(victory_core::settings::set("VICTORY_EXPOSURE_WATCH_FRAMES", "").is_ok());
        assert!(in_window(1, || 0));
    }

    #[test]
    fn vectors_show_every_lane_of_each_register_in_the_buffer() {
        let mut words = vec![0u32; 67 * 4];
        words[4 * 66..4 * 66 + 4].copy_from_slice(&[-10.0f32, 4.0, 0.5, 0.0].map(f32::to_bits));
        let text = vectors(&words);
        assert!(text.starts_with("54:[0.0, 0.0, 0.0, 0.0]"), "{text}");
        assert!(text.ends_with("66:[-10.0, 4.0, 0.5, 0.0]"), "{text}");
        assert!(!vectors(&words[..4 * 60]).contains("63:"));
    }

    /// #545's texel reads back as itself.
    #[test]
    fn the_floor_texel_reads_back() {
        let words = [2f32.powi(-10), -10.0, -10.0, 0.0].map(f32::to_bits);
        assert_eq!(texel(&words), Some([0.000_976_562_5, -10.0, -10.0, 0.0]));
        assert_eq!(texel(&words[..3]), None);
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_EXPOSURE_WATCH", "1", on, false, true);
    }

    /// `b0` is the translated shader's user-data root constants, not a title
    /// CBV: both 12-dword pixel passes (`b0[9]`) and 8-dword compute passes
    /// (`b0[5]`, shorter than `BASE_DWORDS[1] == 9`) produce non-empty `b0`
    /// words and heap bases without panicking.
    #[test]
    fn user_data_b0_and_bases_work_for_pixel_and_compute() {
        use victory_shader::RootType;
        use victory_shader::emit::UserData;

        let ps_entries = [
            UserData { index: 9, slot: 2, root: RootType::Table, dword: 0 },
            UserData { index: 11, slot: 0, root: RootType::Other(1), dword: 0 },
        ];
        let ps_words = user_data_words(&ps_entries, 12, |slot, root, _| {
            assert_eq!((slot, root), (2, RootType::Table));
            32 * 500_000
        });
        assert_eq!(ps_words.len(), 12);
        assert_eq!(ps_words[9], 32 * 500_000);
        assert_eq!(ps_words[11], 0);
        assert_eq!(base_dwords(&ps_entries, &ps_words), vec![(9, 32 * 500_000)]);

        let cs_entries = [UserData { index: 5, slot: 1, root: RootType::Table, dword: 0 }];
        let cs_words = user_data_words(&cs_entries, 8, |slot, root, _| {
            assert_eq!((slot, root), (1, RootType::Table));
            32 * 12_345
        });
        assert_eq!(cs_words.len(), 8);
        assert_eq!(cs_words[5], 32 * 12_345);
        assert_eq!(base_dwords(&cs_entries, &cs_words), vec![(5, 32 * 12_345)]);

        // A table starting at slot 0 (byte offset 0) is still inspected; a
        // root-constant base in BASE_DWORDS is also picked up.
        let zero_table = [UserData { index: 9, slot: 2, root: RootType::Table, dword: 0 }];
        let zero_words = user_data_words(&zero_table, 12, |_, _, _| 0);
        assert_eq!(base_dwords(&zero_table, &zero_words), vec![(9, 0)]);

        let const_base = [UserData { index: 5, slot: 0, root: RootType::Constants, dword: 2 }];
        let const_words = user_data_words(&const_base, 8, |_, _, _| 32 * 42);
        assert_eq!(base_dwords(&const_base, &const_words), vec![(5, 32 * 42)]);
    }

    /// Optional offline check against the title's exposure shaders
    /// (`EXPOSURE_SHADER_DIR` = folder of `.cdxil` containers): confirms each
    /// translates with its heap-base user-data dword in `b0` (`[9]` for PS,
    /// `[5]` for CS).
    #[test]
    fn real_exposure_shaders_expose_their_b0_user_data_bases() {
        let Some(dir) = std::env::var_os("EXPOSURE_SHADER_DIR") else {
            return;
        };
        let files: Vec<_> = std::fs::read_dir(dir)
            .expect("EXPOSURE_SHADER_DIR")
            .flatten()
            .map(|e| e.path())
            .collect();
        for (hash, expected_dword) in [
            ("42ac930cbc57650f", 9usize),
            ("00fae01469d3945d", 9usize),
            ("e622b718b6d9b057", 5usize),
        ] {
            let path = files
                .iter()
                .find(|p| p.to_string_lossy().contains(hash))
                .unwrap_or_else(|| panic!("missing {hash}"));
            let bytes = std::fs::read(path).expect("read container");
            let host = victory_shader::emit::translate(&bytes).expect("translate");
            let words = user_data_words(&host.user_data, host.user_data_dwords(), |slot, _, _| {
                32 * (1000 + u32::from(slot))
            });
            let bases = base_dwords(&host.user_data, &words);
            eprintln!(
                "{hash}: dwords={} user_data={:?} bases={bases:?}",
                host.user_data_dwords(),
                host.user_data
            );
            assert!(
                bases.iter().any(|&(d, _)| d == expected_dword),
                "{hash}: expected base at b0[{expected_dword}], got {bases:?} from {:?}",
                host.user_data
            );
        }
    }
}
