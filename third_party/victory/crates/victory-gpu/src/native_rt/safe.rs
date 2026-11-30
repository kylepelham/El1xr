//! `VICTORY_NATIVE_BVH_SAFE=1` (El1xr rtport, off by default, with
//! `VICTORY_NATIVE_BVH=1`): the host structures' memory is never reused or
//! let go while a list the card may still run reads it, and no build is
//! given inputs DXR leaves undefined.
//!
//! `VICTORY_RAY_TRACING=native` lost the card 3 s after its first host
//! builds (#396 r4, `0x887A0005`). What the native mirror did that the
//! title's own structures never do:
//! - one scratch buffer for every build of every list: two lists recorded
//!   on two title threads, run side by side or one on the compute queue,
//!   built into the same scratch bytes. Here each title call takes an arena
//!   of its own, given back for reuse [`HOLD_FRAMES`] presented frames
//!   after the call ([`Held::take_arena`]).
//! - a bottom level made again bigger, or idled out, was held only by the
//!   list recording the change; a top level built in an earlier list and
//!   traced in a later one still pointed at it. Here such buffers are held
//!   [`HOLD_FRAMES`] frames more ([`Held::bury`]), and a top level asked
//!   for by a trace keeps the bottom levels it names from idling out.
//! - indices past the vertex count, and index, vertex or transform
//!   addresses off DXR's alignment: undefined in a build, refused here
//!   ([`index_range_ok`], [`aligned_ok`]).
//! - instances whose transform is not finite: masked out on the card
//!   (`gpu_instances`).

use std::collections::VecDeque;
use std::sync::OnceLock;

/// Whether the mirror's lifetimes and inputs are kept safe
/// (`VICTORY_NATIVE_BVH_SAFE=1`).
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_NATIVE_BVH_SAFE").is_some_and(|v| v == "1"))
}

/// Presented frames a buffer no structure names any more is held, and a
/// scratch arena rests before another call takes it: more than the frames
/// the card can be behind the title.
pub(super) const HOLD_FRAMES: u64 = 8;

/// Buffers held past their last use, and scratch arenas at rest.
#[derive(Debug)]
pub(super) struct Held<T> {
    /// (frame it was let go, buffer, bytes), oldest first.
    graveyard: VecDeque<(u64, T, u64)>,
    /// (frame its last call ended, buffer, bytes).
    arenas: Vec<(u64, T, u64)>,
}

impl<T> Default for Held<T> {
    fn default() -> Self {
        Self {
            graveyard: VecDeque::new(),
            arenas: Vec::new(),
        }
    }
}

impl<T> Held<T> {
    /// `buffer` (`size` bytes), which no structure names from `frame` on,
    /// held until [`HOLD_FRAMES`] frames later.
    pub(super) fn bury(&mut self, frame: u64, buffer: T, size: u64) {
        self.graveyard.push_back((frame, buffer, size));
    }

    /// Lets go of the buffers held long enough by `frame`.
    pub(super) fn sweep(&mut self, frame: u64) {
        self.sweep_with(frame, |_, _| {});
    }

    /// [`Held::sweep`], telling `gone` of each buffer (and its bytes) let go.
    pub(super) fn sweep_with(&mut self, frame: u64, mut gone: impl FnMut(&T, u64)) {
        while self
            .graveyard
            .front()
            .is_some_and(|g| frame.saturating_sub(g.0) >= HOLD_FRAMES)
        {
            if let Some((_, buffer, size)) = self.graveyard.pop_front() {
                gone(&buffer, size);
            }
        }
    }

    /// An arena of at least `need` bytes that has rested long enough by
    /// `frame` (the smallest such), taken out of the pool.
    pub(super) fn take_arena(&mut self, frame: u64, need: u64) -> Option<(T, u64)> {
        let at = self
            .arenas
            .iter()
            .enumerate()
            .filter(|(_, a)| a.2 >= need && frame.saturating_sub(a.0) >= HOLD_FRAMES)
            .min_by_key(|(_, a)| a.2)
            .map(|(i, _)| i)?;
        let (_, buffer, size) = self.arenas.swap_remove(at);
        Some((buffer, size))
    }

    /// `buffer` (`size` bytes), used by a call that ended in `frame`, back
    /// in the pool. Past `MAX_ARENAS` at rest the oldest is let go instead.
    pub(super) fn give_arena(&mut self, frame: u64, buffer: T, size: u64) {
        self.arenas.push((frame, buffer, size));
        if self.arenas.len() > MAX_ARENAS {
            let oldest = (0..self.arenas.len())
                .min_by_key(|&i| self.arenas[i].0)
                .unwrap_or(0);
            let (f, b, s) = self.arenas.swap_remove(oldest);
            self.bury(f, b, s);
        }
    }

    /// (buffers held, their bytes, arenas at rest, their bytes).
    pub(super) fn counts(&self) -> (usize, u64, usize, u64) {
        (
            self.graveyard.len(),
            self.graveyard.iter().map(|g| g.2).sum(),
            self.arenas.len(),
            self.arenas.iter().map(|a| a.2).sum(),
        )
    }
}

/// Arenas kept at rest at most; more are let go through the graveyard.
/// The house at 11-15 fps made 5-7 calls a frame: with 16, 30-45 arenas
/// at a time went to the graveyard (`mb_held` 640-1,440 MB) instead of
/// being taken again.
const MAX_ARENAS: usize = 64;

/// An arena's least size with these lifetimes: one is held per title call
/// for [`HOLD_FRAMES`] frames, so the 32 MiB of `batch::ARENA_MIN` made
/// 1.5-2 GB of scratch at the house; a call's builds need a few MiB, and
/// one that needs more makes a bigger arena (a barrier first).
pub(super) const ARENA_MIN: u64 = 4 << 20;

/// Whether every index in `bytes` (`size` bytes each, little endian) names
/// one of `vertex_count` vertices.
pub(super) fn index_range_ok(bytes: &[u8], size: usize, vertex_count: u32) -> bool {
    match size {
        2 => bytes
            .chunks_exact(2)
            .all(|c| u32::from(u16::from_le_bytes([c[0], c[1]])) < vertex_count),
        4 => bytes
            .chunks_exact(4)
            .all(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]) < vertex_count),
        _ => false,
    }
}

/// Clears every instance flag but DXR's four standard ones (cull disable,
/// front counter-clockwise, force opaque, force non-opaque) in `raw`
/// (64-byte instance descriptions): the console's instance flags 0x40 and
/// 0xC0 ask its own builder to pull a bottom level's top up into the top
/// level; on the PC 0x10 and 0x20 are opacity micromap controls and the
/// others are undefined. Returns how many instances had more.
pub(super) fn standard_flags(raw: &mut [u8]) -> u64 {
    let mut cleared = 0;
    for inst in raw.chunks_exact_mut(64) {
        if inst[FLAGS_AT] & !STANDARD_FLAGS != 0 {
            inst[FLAGS_AT] &= STANDARD_FLAGS;
            cleared += 1;
        }
    }
    cleared
}

/// The flag byte of an instance description, and DXR's standard flags.
const FLAGS_AT: usize = 55;
const STANDARD_FLAGS: u8 = 0x0f;

/// Bytes of one component of a DXR vertex position format (0: unknown).
fn component_size(format: u32) -> u64 {
    match format {
        // R32G32B32_FLOAT, R32G32_FLOAT.
        6 | 16 => 4,
        // 16-bit formats.
        10 | 11 | 13 | 34 | 35 | 37 => 2,
        // Packed 32-bit formats and 8-bit ones.
        24 => 4,
        28 | 31 | 49 | 51 => 1,
        _ => 0,
    }
}

/// Whether a geometry's host addresses meet DXR's alignment: the index
/// buffer to its index size, the vertices to their component size, the
/// transform to 16 bytes (0: none).
pub(super) fn aligned_ok(
    index: u64,
    index_size: u64,
    vertex: u64,
    format: u32,
    transform: u64,
) -> bool {
    let comp = component_size(format);
    (index == 0 || index_size == 0 || index % index_size == 0)
        && comp != 0
        && vertex % comp == 0
        && transform % 16 == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_by_default() {
        assert!(std::env::var_os("VICTORY_NATIVE_BVH_SAFE").is_none());
        assert!(!on());
    }

    #[test]
    fn buried_buffers_outlive_the_frames_in_flight() {
        let mut h = Held::<u32>::default();
        h.bury(10, 1, 100);
        h.bury(12, 2, 50);
        h.sweep(17);
        assert_eq!(h.counts().0, 2, "7 frames on: both held");
        h.sweep(18);
        assert_eq!(h.counts(), (1, 50, 0, 0), "8 frames on: the first let go");
        h.sweep(100);
        assert_eq!(h.counts().0, 0);
    }

    #[test]
    fn a_sweep_tells_each_buffer_it_lets_go() {
        let mut h = Held::<u32>::default();
        h.bury(10, 1, 100);
        h.bury(12, 2, 50);
        let mut gone = Vec::new();
        h.sweep_with(18, |b, size| gone.push((*b, size)));
        assert_eq!(gone, [(1, 100)]);
        h.sweep_with(20, |b, size| gone.push((*b, size)));
        assert_eq!(gone, [(1, 100), (2, 50)]);
    }

    #[test]
    fn an_arena_is_not_taken_again_while_its_lists_may_run() {
        let mut h = Held::<u32>::default();
        h.give_arena(5, 7, 32 << 20);
        assert!(
            h.take_arena(6, 1 << 20).is_none(),
            "the next frame: still resting"
        );
        assert!(h.take_arena(13, 1 << 20).is_some(), "8 frames on: free");
        assert!(h.take_arena(13, 1).is_none(), "taken out of the pool");
        h.give_arena(5, 8, 1 << 20);
        h.give_arena(5, 9, 64 << 20);
        assert!(
            h.take_arena(20, 32 << 20).is_some_and(|a| a.0 == 9),
            "big enough"
        );
        assert!(h.take_arena(20, 1).is_some_and(|a| a.0 == 8));
    }

    #[test]
    fn arenas_past_the_cap_go_to_the_graveyard() {
        let mut h = Held::<u32>::default();
        for k in 0..(MAX_ARENAS as u64 + 1) {
            h.give_arena(k, k as u32, 1);
        }
        let (held, _, rest, _) = h.counts();
        assert_eq!((held, rest), (1, MAX_ARENAS));
    }

    #[test]
    fn only_the_standard_instance_flags_are_kept() {
        let mut raw = vec![0u8; 3 * 64];
        raw[55] = 0x05;
        raw[64 + 55] = 0xc4;
        raw[64 + 52] = 0xff;
        raw[128 + 55] = 0x40;
        assert_eq!(standard_flags(&mut raw), 2);
        assert_eq!([raw[55], raw[64 + 55], raw[128 + 55]], [0x05, 0x04, 0x00]);
        assert_eq!(raw[64 + 52], 0xff, "the contribution is left alone");
    }

    #[test]
    fn indices_past_the_vertices_are_refused() {
        let r16: Vec<u8> = [0u16, 1, 2].iter().flat_map(|i| i.to_le_bytes()).collect();
        assert!(index_range_ok(&r16, 2, 3));
        assert!(!index_range_ok(&r16, 2, 2));
        let r32: Vec<u8> = [0u32, 70_000, 5]
            .iter()
            .flat_map(|i| i.to_le_bytes())
            .collect();
        assert!(index_range_ok(&r32, 4, 70_001));
        assert!(!index_range_ok(&r32, 4, 70_000));
        assert!(!index_range_ok(&r32, 3, 1 << 20), "an unknown index size");
    }

    #[test]
    fn misaligned_inputs_are_refused() {
        assert!(aligned_ok(0x100, 2, 0x204, 6, 0));
        assert!(!aligned_ok(0x101, 2, 0x204, 6, 0), "index");
        assert!(!aligned_ok(0x100, 4, 0x202, 6, 0), "R32 index on 2");
        assert!(!aligned_ok(0x100, 2, 0x202, 6, 0), "float vertices on 2");
        assert!(aligned_ok(0x100, 2, 0x202, 10, 0), "half vertices on 2");
        assert!(!aligned_ok(0x100, 2, 0x200, 6, 0x108), "transform");
        assert!(aligned_ok(0, 0, 0x200, 6, 0x110), "no index buffer");
        assert!(!aligned_ok(0, 0, 0x200, 2, 0), "not a DXR position format");
    }
}
