use super::super::glass_patch::TTMP0;
use super::super::shadow_patch::{MARKER_ANY, MARKER_FRONT, arm, first_hit_only};
use super::*;

#[test]
fn off_by_default() {
    assert!(!native_vbuffer_near());
}

/// The rows' copied code is the title's straight code: its ranges are word-aligned, in order,
/// and before the resume.
#[test]
fn the_rows_copy_straight_ranges_before_the_resume() {
    for r in ROWS {
        for w in r.walks {
            for o in w.outs {
                if let Out::Copy { from, to } | Out::Misses { from, to } = *o {
                    assert!(from % 4 == 0 && to % 4 == 0 && from < to && to <= w.resume, "{:#x}: {o:?}", r.code);
                }
            }
        }
    }
}

/// The arm asks for the hit kind on its hit marker (the `slc` bit) and for the indices on a
/// second marker, and copies the title's code where the row says.
#[test]
fn the_arm_asks_for_the_hit_kind_and_the_indices() {
    let walk = &PRIMARY.walks[0];
    let mut code = vec![0u8; PRIMARY.bytes];
    // Mark the copied ranges' first words.
    code[0x1944..0x1948].copy_from_slice(&0x1234_5678u32.to_le_bytes());
    code[0x1bbc..0x1bc0].copy_from_slice(&0x8765_4321u32.to_le_bytes());
    let mut w = Vec::new();
    arm(&mut w, walk, 80, 0, &code, 0);
    let markers: Vec<usize> = (0..w.len()).filter(|&k| w[k] & 0xfdff_ffff == 0xf19c_9f07).collect();
    assert_eq!(markers.len(), 2, "{w:x?}");
    assert_ne!(w[markers[0]] & MARKER_FRONT, 0, "the hit marker gives the hit kind");
    assert_eq!(w[markers[1]] & MARKER_FRONT, 0, "the indices marker as before");
    // Hit marker results at v92 (80 + 12), indices at v96, on the first trap temporaries.
    assert_eq!(w[markers[0] + 1], 92 << 8 | 80 | (TTMP0 >> 2) << 16);
    assert_eq!(w[markers[1] + 1], 96 << 8 | 80 | ((TTMP0 + 4) >> 2) << 16);
    let copied = |word| w.iter().position(|&x| x == word).expect("copied");
    assert!(copied(0x1234_5678) < copied(0x8765_4321));
    assert_eq!(w.iter().filter(|&&x| x == 0x1234_5678).count(), 1);
}

/// A walk whose merge restores the hit path's saved mask gets it set to the walk's lanes,
/// after the miss path has run.
#[test]
fn the_merge_mask_is_saved_after_the_miss_path() {
    use super::super::glass_patch::{EXEC_LO, s_mov};
    let outs = [Out::Misses { from: 0x1bbc, to: 0x1c04 }, Out::SaveExec(3)];
    let walk = Walk { outs: &outs, ..PRIMARY.walks[0] };
    let mut code = vec![0u8; PRIMARY.bytes];
    code[0x1bbc..0x1bc0].copy_from_slice(&0x8765_4321u32.to_le_bytes());
    let mut w = Vec::new();
    arm(&mut w, &walk, 80, 0, &code, 0);
    let save = w.iter().position(|&x| x == s_mov(3, EXEC_LO)).expect("s_mov_b32 s3, exec_lo");
    let miss = w.iter().position(|&x| x == 0x8765_4321).expect("the miss path");
    assert!(miss < save);
}

/// `VICTORY_NATIVE_FIRST_HIT`: only a walk whose results read nothing of the closest hit gets
/// the first-hit bit on its hit marker; the rows' walks all read the distance and keep the
/// closest hit.
#[test]
fn only_walks_that_read_hit_or_miss_take_the_first_hit() {
    let only_hit = [Out::Hit(40, 0x81), Out::Always(41, 0x80), Out::Saved(3)];
    assert!(first_hit_only(&only_hit));
    assert!(!first_hit_only(&[Out::Hit(40, 0x81), Out::HitT(9)]));
    assert!(!first_hit_only(&[Out::Index(40, 0)]));
    for r in ROWS {
        for w in r.walks {
            assert!(!first_hit_only(w.outs), "{:#x}", r.code);
        }
    }
    let code = vec![0u8; PRIMARY.bytes];
    let walk = Walk { outs: &only_hit, ..PRIMARY.walks[0] };
    let markers = |on: bool| {
        let mut w = Vec::new();
        super::super::shadow_splice::with_first_hit(on, || arm(&mut w, &walk, 80, 0, &code, 0));
        (0..w.len()).filter(|&k| w[k] & 0xfdff_dfff == 0xf19c_9f07).map(|k| w[k]).collect::<Vec<u32>>()
    };
    let on = markers(true);
    assert_eq!(on.len(), 1, "no indices marker");
    assert_ne!(on[0] & MARKER_ANY, 0);
    assert_eq!(markers(false)[0] & MARKER_ANY, 0, "switch off");
    let reads_t = [Out::Hit(40, 0x81), Out::HitT(9)];
    let walk = Walk { outs: &reads_t, ..walk };
    let mut w = Vec::new();
    super::super::shadow_splice::with_first_hit(true, || arm(&mut w, &walk, 80, 0, &code, 0));
    assert!(w.iter().all(|&x| x & 0xfdff_dfff != 0xf19c_9f07 || x & MARKER_ANY == 0));
}
