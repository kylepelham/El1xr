//! The water light's tile lists on a host of 32-lane waves: one list slot a lane.
//!
//! `water_shading:CS_TransmissionVolumetrics_GenerateTiles` (the title, 1.0.2.1) puts every water
//! tile into one of two lists: tiles without lamps from the front, tiles with lamps from the
//! back. The console takes the slots for a whole 64-lane wave at once: the wave's first lane
//! adds the wave's count to the list's counter, and every lane's slot is that lane's rank
//! among the wave's lanes on top of what the counter held. Run as two host waves, the rank of
//! a lane of the second half needs the first half's lane mask, exchanged through group memory.
//! On an RTX 4070 (run 421, frame 2822) the tiles the second half listed overwrote as many
//! slots of the first half, a few slots in: those tiles got no light that frame and the water
//! was dark there (blocks of 16 x 16 pixels around boats and piers).
//!
//! Here every lane of the list takes its own slot: it adds 1 to the counter and its slot is
//! what the counter held. Slots are still each given once and the counters end the same; only
//! the order within a list differs, which nothing reads. No lane mask, no first lane and no
//! exchange between the halves is left in the two appends.
//!
//! The change is made in the console program's own code, before translation: the instructions
//! kept are the program's (its atomic add, its waits, its load of the list's size), moved to
//! the front of each append, with the rest of the append made no-operations. Branch targets
//! and the code after the appends keep their places.
//!
//! After xss3009's "Fix transmission tile allocation on wave32 hosts" (Victory-NVIDIA forks,
//! 69e7e00), as fxceless/victory-fork `cd9355206d` wrote it (GPL-3.0). Ported here behind
//! `VICTORY_WATER_TILE_SLOTS=1` (off by default: the program as it is). It is an alternative to
//! `VICTORY_LOOPS_WAVE=1` for the same program (which keeps the wave's ballot and exchanges it
//! between the halves); with this on, the appends have no ballot left for that to fix.

use crate::native::{HwStage, NativeProgram};

/// The container's digest (bytes 4..20 of the container).
pub(super) const CONTAINER: [u8; 16] = [
    0xf5, 0xd1, 0x0c, 0xde, 0x74, 0x33, 0x37, 0x82, 0xf3, 0x0f, 0x9b, 0xb5, 0x56, 0xc0, 0x73, 0xd4,
];
/// The program's length and the FNV-1a hash of its bytes.
const BYTES: usize = 2112;
const CODE: u64 = 0x377a_8d97_4fb8_631f;

/// `v_mov_b32 v5, 0` (its source becomes the constant 1) and a `s_nop`.
const MOVE_ZERO: usize = 0x6c4;
const NOP: usize = 0x6d8;

/// An append: where it is, and the pieces of it that stay, in order.
struct Append {
    body: std::ops::Range<usize>,
    kept: &'static [std::ops::Range<usize>],
}

/// Tiles without lamps: `buffer_atomic_add v5, .., 0 glc`, `s_waitcnt vmcnt(0)`.
const FRONT: Append = Append { body: 0x6a8..0x704, kept: &[0x6dc..0x6e4, 0x6f0..0x6f4] };
/// Tiles with lamps: `buffer_atomic_add v5, .., offset:32 glc`, the load of the list's size,
/// `s_waitcnt vmcnt(0)`, `s_waitcnt lgkmcnt(0)`. The reversal of the slot that follows stays.
const BACK: Append = Append {
    body: 0x70c..0x774,
    kept: &[0x740..0x748, 0x74c..0x754, 0x75c..0x760, 0x770..0x774],
};

pub(super) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_WATER_TILE_SLOTS").is_ok_and(|v| v.trim() == "1"))
}

/// `VICTORY_WATER_LOCAL_PLAIN=1` (off by default): the tiles with lamps go to the plain list.
///
/// `_Tiled_LocalLights` (`6f225b641c5b0708`), which lights the lamp list, does not end on a
/// host of 32-lane waves: its lanes loop to the translation's round limit, so those tiles keep
/// no light (foxhound, RTX 4070 SUPER capture: 35 of 49 dark, the block beside a lit boat) and
/// the one dispatch takes about 8.5 ms of the card. In the plain list `_Tiled` lights them as
/// any other water tile, without the lamps' glow in the water's volume; the lamp list stays
/// empty, so its indirect dispatch has no groups. Port of louketa/foxhound `85b56b99`
/// (`VICTORY_WATER_LOCAL_PLAIN`, readmet3xt-lab, GPL-3.0).
pub(super) fn local_plain() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_WATER_LOCAL_PLAIN").is_ok_and(|v| v.trim() == "1"))
}

/// The class test, `v_cmpx_eq_u32 exec, 0, v10` (lanes whose tile has no lamp take the plain
/// list), and what it becomes: `v_cmpx_eq_u32 exec, v10, v10`, true for every lane.
const CLASS_TEST: usize = 0x6a0;
const CLASS_WAS: u32 = 0x7DA4_1480;
const CLASS_NOW: u32 = 0x7DA4_150A;

/// Sends every tile to the plain list ([`local_plain`]) in the known program (before or after
/// [`rewrite`], which leaves the class test alone). Returns whether it changed the program.
pub(super) fn local_to_plain(native: &mut NativeProgram) -> bool {
    let known = native.stage == HwStage::Cs && native.wave64 && native.code.len() == BYTES;
    let at = CLASS_TEST..CLASS_TEST + 4;
    if !known || native.code[at.clone()] != CLASS_WAS.to_le_bytes() {
        return false;
    }
    native.code[at].copy_from_slice(&CLASS_NOW.to_le_bytes());
    true
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// Whether `native` is the program this change knows byte for byte.
fn known(native: &NativeProgram) -> bool {
    native.stage == HwStage::Cs && native.wave64 && native.code.len() == BYTES && fnv(&native.code) == CODE
}

/// Rewrites the two appends of the known program; any other program is left as it is.
/// Returns whether it changed the program.
pub(super) fn rewrite(native: &mut NativeProgram) -> bool {
    if !known(native) {
        return false;
    }
    apply(&mut native.code);
    true
}

/// The rewrite of the two appends, on code of the known layout.
fn apply(code: &mut [u8]) {
    let before = code.to_vec();
    let mut one: [u8; 4] = before[MOVE_ZERO..MOVE_ZERO + 4].try_into().expect("four bytes");
    // The source operand's nine bits: 0x80 is the constant 0, 0x81 the constant 1.
    one[0] |= 1;
    let nop: [u8; 4] = before[NOP..NOP + 4].try_into().expect("four bytes");
    for append in [FRONT, BACK] {
        let mut new = one.to_vec();
        for piece in append.kept {
            new.extend_from_slice(&before[piece.clone()]);
        }
        let body = &mut code[append.body];
        debug_assert!(new.len() <= body.len() && body.len() % 4 == 0);
        body[..new.len()].copy_from_slice(&new);
        for word in body[new.len()..].chunks_exact_mut(4) {
            word.copy_from_slice(&nop);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program of the known length with the two instructions the rewrite copies and marks
    /// in the pieces it keeps, so the result can be read back piece by piece.
    fn stand_in() -> Vec<u8> {
        let mut code = vec![0xaa; BYTES];
        code[MOVE_ZERO..MOVE_ZERO + 4].copy_from_slice(&0x7e0a_0280u32.to_le_bytes());
        code[NOP..NOP + 4].copy_from_slice(&0xbf80_0000u32.to_le_bytes());
        for (n, piece) in FRONT.kept.iter().chain(BACK.kept).enumerate() {
            code[piece.clone()].fill(n as u8 + 1);
        }
        code
    }

    #[test]
    fn the_class_test_sends_every_tile_to_the_plain_list() {
        let mut code = stand_in();
        code[CLASS_TEST..CLASS_TEST + 4].copy_from_slice(&CLASS_WAS.to_le_bytes());
        let before = code.clone();
        let mut native = NativeProgram {
            stage: HwStage::Cs,
            wave64: true,
            vgprs: 32,
            layout: Vec::new(),
            used: Vec::new(),
            io: crate::native::StageIo::Cs(crate::native::ComputeIo { rsrc2: 0, threads: [8, 8, 1] }),
            code,
        };
        assert!(local_to_plain(&mut native));
        assert_eq!(&native.code[CLASS_TEST..CLASS_TEST + 4], &CLASS_NOW.to_le_bytes());
        assert_eq!(&native.code[..CLASS_TEST], &before[..CLASS_TEST]);
        assert_eq!(&native.code[CLASS_TEST + 4..], &before[CLASS_TEST + 4..]);
        // Done once: a second call finds no class test to change.
        assert!(!local_to_plain(&mut native));
        // The appends' rewrite keeps the class test.
        apply(&mut native.code);
        assert_eq!(&native.code[CLASS_TEST..CLASS_TEST + 4], &CLASS_NOW.to_le_bytes());
    }

    #[test]
    fn another_program_is_left_as_it_is() {
        let code = stand_in();
        let mut native = NativeProgram {
            stage: HwStage::Cs,
            wave64: true,
            vgprs: 32,
            layout: Vec::new(),
            used: Vec::new(),
            io: crate::native::StageIo::Cs(crate::native::ComputeIo { rsrc2: 0, threads: [8, 8, 1] }),
            code: code.clone(),
        };
        assert!(!rewrite(&mut native));
        assert_eq!(native.code, code);
    }

    #[test]
    fn an_append_becomes_one_add_a_lane_and_keeps_its_length() {
        let before = stand_in();
        let mut code = before.clone();
        let one = 0x7e0a_0281u32.to_le_bytes();
        let nop = 0xbf80_0000u32.to_le_bytes();
        apply(&mut code);
        assert_eq!(code.len(), before.len());
        // Front: the move of 1, the add (8 bytes of mark 1), the wait (4 bytes of mark 2).
        assert_eq!(&code[0x6a8..0x6ac], &one);
        assert_eq!(&code[0x6ac..0x6b4], &[1; 8]);
        assert_eq!(&code[0x6b4..0x6b8], &[2; 4]);
        assert!(code[0x6b8..0x704].chunks_exact(4).all(|w| w == nop));
        // Back: the move, the add (mark 3), the size (mark 4), the two waits (marks 5, 6).
        assert_eq!(&code[0x70c..0x710], &one);
        assert_eq!(&code[0x710..0x718], &[3; 8]);
        assert_eq!(&code[0x718..0x720], &[4; 8]);
        assert_eq!(&code[0x720..0x724], &[5; 4]);
        assert_eq!(&code[0x724..0x728], &[6; 4]);
        assert!(code[0x728..0x774].chunks_exact(4).all(|w| w == nop));
        // Nothing outside the two appends moved.
        assert_eq!(&code[..0x6a8], &before[..0x6a8]);
        assert_eq!(&code[0x704..0x70c], &before[0x704..0x70c]);
        assert_eq!(&code[0x774..], &before[0x774..]);
    }
}
