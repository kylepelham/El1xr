//! `VICTORY_NATIVE_VBUFFER_NEAR=1` (with `VICTORY_NATIVE_BVH=1`): the near (closest-hit) walks
//! of the VBuffer traces take an inline ray query on the host top level, and the arm writes the
//! committed hit in the title's own record, as the title's code after the walk would have made
//! it from the console nodes.
//!
//! `CS_Primary_GatherVBuffer_WithFar` (`3592426e3e9142d8`), its first walk (skip at 0x97c, per
//! wave on `s12`, instance mask 0x58): after the walk the title reads the hit's instance node
//! (`v21`) and leaf (`v22`) from console memory and merges at 0x1c04 with the record
//!
//! - `v20` the distance (-1.0 on a miss), `v19` 0 (-1 on a miss: the far walk goes on);
//! - `v24` the instance index (instance node + 0x70, low 16 bits), `v23` the primitive
//!   (the leaf's slot), `v21` the geometry index (leaf + 48 >> 8), `v30` the geometry index plus
//!   the instance's contribution (instance node + 52, low 24 bits);
//! - `v26`, `v25` barycentric x and y (the loop's `v13`, `v14`), `v12` the DXR hit kind (0xfe
//!   front face, 0xff back face; the loop's flip by the instance's winding included), `v27` 1
//!   for a front face.
//!
//! The arm sets the loop's results (distance, a leaf that is a triangle, no exhaustion), runs
//! the title's own tests after the walk (0x1944..0x1994: `v10`, `v11`, `v16`, `v25`), writes
//! the record on the lanes with a hit, runs the title's miss path (0x1bbc..0x1c04) on the
//! others and goes on at the merge. Opaque geometry only, as the other arms: the title's
//! non-opaque candidates (`v19`, `v15`, `v23`) stay as set up, so none is ahead of the hit.

use super::glass_patch::{ONE, ZERO};
use super::shadow_patch::{Out, Walk};
use crate::native::NativeProgram;

/// Whether the near walks are spliced (see the module notes): 1 the rows' walks, 2 every walk
/// of the record's shape (`walk_splice`'s near derivation), else 0.
pub fn native_vbuffer_near_level() -> u8 {
    static LEVEL: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *LEVEL.get_or_init(|| {
        let bvh = std::env::var_os("VICTORY_NATIVE_BVH").is_some_and(|v| v == "1");
        match std::env::var("VICTORY_NATIVE_VBUFFER_NEAR").as_deref() {
            Ok("1") if bvh => 1,
            Ok("2") if bvh => 2,
            _ => 0,
        }
    })
}

/// Whether any near walk is spliced ([`native_vbuffer_near_level`]).
pub fn native_vbuffer_near() -> bool {
    native_vbuffer_near_level() > 0
}

/// A program whose near walks are spliced: its container digest, program length and code
/// hash, its walks.
pub(super) struct Row {
    pub container: [u8; 16],
    pub bytes: usize,
    pub code: u64,
    pub walks: &'static [Walk<'static>],
}

const PRIMARY: Row = Row {
    container: [
        0x28, 0x83, 0x0a, 0x01, 0x14, 0xad, 0xcf, 0x5a, 0xea, 0xf0, 0x13, 0x3e, 0xfc, 0x45, 0xbd,
        0x9f,
    ],
    bytes: 39552,
    code: 0xdae5_0fc2_de7a_7f82,
    walks: &[Walk {
        cmp: 0,
        skip: 0x97c,
        past: 0,
        head: 0xe58,
        resume: 0x1c04,
        lanes: 0,
        body: Some(0xe60),
        structure: 0,
        choose: Some(12),
        origin: [7, 8, 9],
        direction: [5, 6, 4],
        extent: 20,
        tmin: None,
        mask: 0x58,
        outs: &[
            Out::HitT(20),
            Out::Hit(22, ONE),
            Out::Always(44, ZERO),
            Out::Copy {
                from: 0x1944,
                to: 0x1994,
            },
            Out::Index(24, 0),
            Out::Index(23, 1),
            Out::Index(21, 2),
            Out::Material(30),
            Out::HitKind(12),
            Out::Front(27),
            Out::Barycentric(13, 0),
            Out::Barycentric(14, 1),
            Out::Barycentric(26, 0),
            Out::Barycentric(25, 1),
            Out::Hit(19, ZERO),
            Out::Misses {
                from: 0x1bbc,
                to: 0x1c04,
            },
        ],
    }],
};

/// `CS_IrradianceCache_GatherVBuffer_WithFar` (`b58eb3ca6ee46427`), its first walk: the same
/// code as [`PRIMARY`]'s with other registers (skip at 0x898, per wave on `s22`, merge at
/// 0x1b24): `v21` distance, `v20` 0, `v25` instance index, `v24` primitive, `v22` geometry,
/// `v31` material, `v28`, `v26` barycentric x and y, `v12` hit kind, `v27` front face, and
/// `v16` 0 (the non-opaque candidate's material, kept in the candidate's distance register
/// during the walk).
const IRRADIANCE: Row = Row {
    container: [0xd8, 0x04, 0x07, 0x51, 0x92, 0x28, 0xb4, 0xa6, 0x88, 0x85, 0x2a, 0x87, 0x17, 0x68, 0x25, 0x64],
    bytes: 37440,
    code: 0xf3eb_404a_ec06_02bc,
    walks: &[Walk {
        cmp: 0,
        skip: 0x898,
        past: 0,
        head: 0xd78,
        resume: 0x1b24,
        lanes: 0,
        body: Some(0xd80),
        structure: 0,
        choose: Some(22),
        origin: [9, 8, 10],
        direction: [7, 6, 5],
        extent: 21,
        tmin: None,
        mask: 0x58,
        outs: &[
            Out::HitT(21),
            Out::Hit(23, ONE),
            Out::Always(45, ZERO),
            Out::Copy { from: 0x1864, to: 0x18b4 },
            Out::Index(25, 0),
            Out::Index(24, 1),
            Out::Index(22, 2),
            Out::Material(31),
            Out::HitKind(12),
            Out::Front(27),
            Out::Barycentric(13, 0),
            Out::Barycentric(14, 1),
            Out::Barycentric(28, 0),
            Out::Barycentric(26, 1),
            Out::Hit(16, ZERO),
            Out::Hit(20, ZERO),
            Out::Misses { from: 0x1adc, to: 0x1b24 },
        ],
    }],
};

pub(super) const ROWS: &[Row] = &[PRIMARY, IRRADIANCE];

/// The row of `native`'s program, byte for byte, if any.
pub(super) fn row(digest: &[u8; 16], native: &NativeProgram) -> Option<&'static Row> {
    ROWS.iter().find(|r| {
        *digest == r.container
            && native.code.len() == r.bytes
            && super::glass_patch::fnv(&native.code) == r.code
    })
}

#[cfg(test)]
#[path = "vbuffer_near_tests.rs"]
mod tests;
