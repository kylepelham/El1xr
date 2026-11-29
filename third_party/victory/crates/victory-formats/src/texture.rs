//! Texture layouts of the console GPU (RDNA2, GFX10.3): a texture's size and
//! alignment, where each mip and array slice starts, the address of each
//! element, and copies between tiled memory and linear rows.
//!
//! Units: an element is a texel, or a 4x4 block of a block-compressed
//! format. Mips of one array slice (or one depth slab of a thick 3D texture)
//! are stored together, smallest first: the mip tail (the small mips sharing
//! one block) at offset 0, mip 0 last.
//!
//! The algorithm follows AMD's address library (addrlib), as shipped in Mesa
//! under `src/amd/addrlib`: block dimensions, mip placement and mip tails
//! from `gfx10addrlib.cpp` and `addrlib2.cpp`
//! (`ComputeSurfaceInfoMacroTiled`, `ComputeThinBlockDimension`,
//! `GetMipTailDim`, `GetMaxNumMipsInTail`, `HwlComputeSurfaceInfoLinear`,
//! `ComputeSurfaceAddrFromCoordMacroTiled`), and the 256-byte micro tile
//! patterns in `MICRO` from `gfx10SwizzlePattern.h` (the RB+ tables, as on
//! RDNA2). The pipe and bank XOR modes' addressing (`Layout::for_gpu`,
//! `texture/patterns.rs`) is ported from MiamiGame/XTP (GPL-3.0-or-later,
//! commit 00c60fb), which generated the patterns from addrlib's tables.
//! addrlib carries this notice:
//!
//! Copyright (C) 2007-2026 Advanced Micro Devices, Inc. All rights reserved.
//! SPDX-License-Identifier: MIT
//!
//! Permission is hereby granted, free of charge, to any person obtaining a
//! copy of this software and associated documentation files (the
//! "Software"), to deal in the Software without restriction, including
//! without limitation the rights to use, copy, modify, merge, publish,
//! distribute, sublicense, and/or sell copies of the Software, and to permit
//! persons to whom the Software is furnished to do so, subject to the
//! following conditions: the above copyright notice and this permission
//! notice shall be included in all copies or substantial portions of the
//! Software. THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
//! EXPRESS OR IMPLIED.

/// A swizzle mode, by its hardware number (addrlib's `ADDR_SW_*` order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Swizzle(pub u32);

impl Swizzle {
    /// The mode's name as addrlib writes it, without `ADDR_SW_` (`"?"` for
    /// a number GFX10 has no mode for). (fxceless/victory-fork 3461f52faa.)
    pub fn name(self) -> &'static str {
        match self.0 {
            0 => "LINEAR",
            1 => "256B_S",
            2 => "256B_D",
            5 => "4KB_S",
            6 => "4KB_D",
            9 => "64KB_S",
            10 => "64KB_D",
            17 => "64KB_S_T",
            18 => "64KB_D_T",
            21 => "4KB_S_X",
            22 => "4KB_D_X",
            23 => "4KB_R_X",
            24 => "64KB_Z_X",
            25 => "64KB_S_X",
            26 => "64KB_D_X",
            27 => "64KB_R_X",
            _ => "?",
        }
    }

    pub const LINEAR: Swizzle = Swizzle(0);
    pub const SW_256B_S: Swizzle = Swizzle(1);
    pub const SW_256B_D: Swizzle = Swizzle(2);
    pub const SW_4KB_S: Swizzle = Swizzle(5);
    pub const SW_4KB_D: Swizzle = Swizzle(6);
    pub const SW_64KB_S: Swizzle = Swizzle(9);
    pub const SW_64KB_D: Swizzle = Swizzle(10);
    pub const SW_64KB_S_T: Swizzle = Swizzle(17);
    pub const SW_64KB_D_T: Swizzle = Swizzle(18);
    pub const SW_4KB_S_X: Swizzle = Swizzle(21);
    pub const SW_4KB_D_X: Swizzle = Swizzle(22);
    pub const SW_4KB_R_X: Swizzle = Swizzle(23);
    pub const SW_64KB_Z_X: Swizzle = Swizzle(24);
    pub const SW_64KB_S_X: Swizzle = Swizzle(25);
    pub const SW_64KB_D_X: Swizzle = Swizzle(26);
    pub const SW_64KB_R_X: Swizzle = Swizzle(27);

    /// log2 of the block size in bytes (0 for linear); `None` for modes
    /// GFX10 does not have.
    pub fn block_log2(self) -> Option<u32> {
        Some(match self.0 {
            0 => 0,
            1 | 2 => 8,
            5 | 6 | 21..=23 => 12,
            9 | 10 | 17 | 18 | 24..=27 => 16,
            _ => return None,
        })
    }

    fn standard(self) -> bool {
        matches!(self.0, 1 | 5 | 9 | 17 | 21 | 25)
    }

    fn display(self) -> bool {
        matches!(self.0, 2 | 6 | 10 | 18 | 22 | 26)
    }

    fn z_order(self) -> bool {
        self.0 == 24
    }

    /// Pipe and bank XOR modes (`_T`, `_X`): their addresses depend on the
    /// GPU's pipe configuration.
    pub fn xor(self) -> bool {
        self.0 >= 16
    }
}

/// The GPU's pipe and packer counts (log2), from its address configuration
/// (`GB_ADDR_CONFIG`): the addresses of the XOR modes depend on them, the
/// others' do not. Pipe interleave is 256 bytes on every console.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Pipes {
    pub pipes_log2: u32,
    pub packers_log2: u32,
}

impl Pipes {
    /// Xbox Series X: 32 pipes, 8 packers.
    pub const SERIES_X: Pipes = Pipes { pipes_log2: 5, packers_log2: 3 };
    /// Xbox Series S: 8 pipes, 4 packers.
    pub const SERIES_S: Pipes = Pipes { pipes_log2: 3, packers_log2: 2 };
}

#[rustfmt::skip]
mod patterns;

/// A block's swizzle pattern (generated in `patterns.rs`): for each address
/// bit inside the block, low to high, the element coordinate bits whose
/// parity it takes ([`x`], [`y`] and [`z`] bits; 0 for the bytes inside an
/// element). Coordinates above the block take part in the XOR modes.
struct Pattern {
    swizzle: Swizzle,
    /// The 3D pattern of a thick block; else z is the array or depth slice.
    thick: bool,
    /// The configuration an XOR mode's pattern is for; `None` for the modes
    /// without XOR, whose patterns hold for every one.
    pipes: Option<Pipes>,
    element_log2: u32,
    bits: &'static [u64],
}

/// Coordinate bits of a pattern's address bit: x in bits 0-15, y 16-31, z
/// 32-47.
const fn x(bit: u32) -> u64 {
    1 << bit
}

const fn y(bit: u32) -> u64 {
    1 << (16 + bit)
}

const fn z(bit: u32) -> u64 {
    1 << (32 + bit)
}

/// Bits of a coordinate: every extent is below 2^14 ([`MAX_EXTENT`]).
const COORD_BITS: usize = 14;

/// For each axis and coordinate bit, the address bits inside a block it
/// flips: a pattern's address bits read the other way round.
type Flips = [[u32; COORD_BITS]; 3];

/// The pattern of an XOR mode on `pipes`, if this module has it (all but
/// `4KB_R_X`, for which addrlib has none).
fn flips(swizzle: Swizzle, thick: bool, element_log2: u32, pipes: Pipes) -> Option<Flips> {
    let p = patterns::PATTERNS.iter().find(|p| {
        p.swizzle == swizzle
            && p.thick == thick
            && p.element_log2 == element_log2
            && p.pipes.is_none_or(|q| q == pipes)
    })?;
    let mut flips = [[0; COORD_BITS]; 3];
    for (bit, &coords) in p.bits.iter().enumerate() {
        for (axis, f) in flips.iter_mut().enumerate() {
            let mask = (coords >> (16 * axis)) & 0xffff;
            for (c, f) in f.iter_mut().enumerate() {
                if mask >> c & 1 != 0 {
                    *f |= 1 << bit;
                }
            }
        }
    }
    Some(flips)
}

/// The XOR of the address bits a coordinate's set bits flip.
fn flip(flips: &[u32; COORD_BITS], c: u32) -> u32 {
    flips
        .iter()
        .enumerate()
        .filter(|&(bit, _)| c >> bit & 1 != 0)
        .fold(0, |acc, (_, &f)| acc ^ f)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dimension {
    Tex1d,
    Tex2d,
    Tex3d,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The description makes no texture (zero size, bad element size, a
    /// mode this dimension cannot use, too many mips).
    Invalid,
    /// A valid layout whose addressing is not implemented here.
    Unsupported,
    /// A buffer is smaller than the layout or the rows need.
    TooSmall,
}

/// One plane of a texture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Desc {
    pub dimension: Dimension,
    /// In texels.
    pub width: u32,
    pub height: u32,
    /// Depth of a 3D texture, else the array size.
    pub depth: u32,
    pub mips: u32,
    /// 1, 2, 4, 8 or 16.
    pub element_bytes: u32,
    /// Texels per element side: 1, or 4 for block compression.
    pub block: u32,
    pub samples: u32,
    pub swizzle: Swizzle,
}

/// Elements along one side of mip `mip`, as data and copies see it: texels
/// halve rounding down (to at least 1), then round up to whole elements.
fn dim(texels: u32, mip: u32, block: u32) -> u32 {
    (texels >> mip).max(1).div_ceil(block)
}

/// Elements along one side of mip `mip` for placement (padding, tail,
/// offsets): addrlib halves mip 0's elements rounding up, which can be one
/// more than [`dim`] for odd sizes.
fn padded_dim(texels: u32, mip: u32, block: u32) -> u32 {
    texels.max(1).div_ceil(block).div_ceil(1 << mip)
}

/// Where one mip lives inside a slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mip {
    /// Size in elements (depth 1 unless the texture is 3D).
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    /// Padded size in elements: whole blocks, or the tail's share of one.
    pub pitch: u32,
    pub rows: u32,
    pub depth_pitch: u32,
    /// Byte offset of its first block in the slice (0 in the tail).
    pub offset: u64,
    /// In the mip tail: byte offset inside the tail block and the element
    /// position the mip starts at.
    pub tail: Option<Tail>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tail {
    pub offset: u32,
    pub x: u32,
    pub y: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub desc: Desc,
    /// Block dimensions in elements (linear: the pitch alignment, 1, 1).
    pub block: [u32; 3],
    /// 3D blocks span `block[2]` depth slices (GFX10 3D `S` and `D` modes).
    pub thick: bool,
    /// Array slices, depth slabs of `block[2]` slices (thick), or depth
    /// slices (thin and linear 3D).
    pub slices: u32,
    /// Bytes of one slice: its whole mip chain.
    pub slice_size: u64,
    pub size: u64,
    pub alignment: u64,
    /// The first mip in the tail; `mips.len()` without one.
    pub first_tail_mip: u32,
    pub mips: Vec<Mip>,
    /// Byte offsets inside a block of each element coordinate bit, per
    /// axis; empty for linear and unsupported modes.
    pattern: std::borrow::Cow<'static, [Vec<u32>; 3]>,
    /// The XOR modes' pattern, by coordinate bit, when the layout was made
    /// by [`Layout::for_gpu`]; `None` otherwise (and `pattern` is empty).
    flips: Option<Flips>,
    /// The base swizzle (addrlib's `pipeBankXor`) as it lands in a block's
    /// offset: pipe bits, then bank bits, XORed in from address bit 8.
    xor: u32,
    /// The runs of each mip's rows of a swizzle with flips, once found
    /// (`VICTORY_DETILE_RUN_CACHE`, [`set_run_cache`]).
    runs: RunCache,
}

/// A row's runs: (tiled offset, linear offset, bytes) ([`Layout::walk`]).
type Runs = Vec<(u64, usize, usize)>;

/// Per mip, the runs [`Layout::walk`] finds for a swizzle with flips: they
/// depend on the mip alone (not the slice, the row or what is copied), so a
/// texture refreshed again, or one with many slices, finds them once. Derived
/// from the layout, so no part of its equality; clones share it.
#[derive(Debug, Clone, Default)]
struct RunCache(std::sync::Arc<[std::sync::OnceLock<Runs>]>);

impl RunCache {
    fn new(mips: usize) -> RunCache {
        RunCache((0..mips).map(|_| std::sync::OnceLock::new()).collect())
    }
}

impl PartialEq for RunCache {
    fn eq(&self, _: &RunCache) -> bool {
        true
    }
}

impl Eq for RunCache {}

/// Micro tile (256 bytes) patterns by log2 of the element size: for each
/// address bit, the element coordinate bit it takes (`x0`, `y1`, `z0`...),
/// `--` for the bits inside an element. Thin `S`, thin `D`, thick `S`
/// (also the `D` 3D modes). From addrlib's `GFX10_SW_256_S_RBPLUS`,
/// `GFX10_SW_256_D_RBPLUS` and `GFX10_SW_4K_S3_RBPLUS` patterns; the larger
/// blocks add bits Y, X (thin) or Y, X, Z (thick) in turn.
const MICRO: [[&[u8; 16]; 5]; 3] = [
    [
        b"x0x1x2x3y0y1y2y3",
        b"--x0x1x2y0y1y2x3",
        b"----x0x1y0y1y2x2",
        b"------x0y0y1x1x2",
        b"--------y0y1x0x1",
    ],
    [
        b"x0x1x2y1y0y2x3y3",
        b"--x0x1x2y0y1y2x3",
        b"----x0x1y0y1x2y2",
        b"------x0y0x1x2y1",
        b"--------x0y0x1y1",
    ],
    [
        b"x0x1z0y0z1y1x2z2",
        b"--x0z0y0z1y1x1z2",
        b"----x0y0z0y1x1z1",
        b"------x0z0y0x1z1",
        b"--------z0y0x0z1",
    ],
];

/// For each axis, the address bit each coordinate bit lands on.
fn pattern(kind: usize, element_log2: u32, block_log2: u32) -> [Vec<u32>; 3] {
    let mut axes: [Vec<u32>; 3] = Default::default();
    let micro = MICRO[kind][element_log2 as usize];
    for bit in 0..8u32 {
        let (axis, index) = (micro[2 * bit as usize], micro[2 * bit as usize + 1]);
        let axis = match axis {
            b'x' => 0,
            b'y' => 1,
            b'z' => 2,
            _ => continue,
        };
        let index = usize::from(index - b'0');
        let to = &mut axes[axis];
        if to.len() <= index {
            to.resize(index + 1, 0);
        }
        to[index] = bit;
    }
    let order: &[usize] = if kind == 2 { &[1, 0, 2] } else { &[1, 0] };
    for (bit, axis) in (8..block_log2).zip(order.iter().cycle()) {
        axes[*axis].push(bit);
    }
    axes
}

/// Byte offsets inside a block for coordinates 0..2^bits of one axis.
fn spread(bits: &[u32]) -> Vec<u32> {
    (0..1u32 << bits.len())
        .map(|c| {
            bits.iter()
                .enumerate()
                .map(|(i, &to)| ((c >> i) & 1) << to)
                .sum()
        })
        .collect()
}

/// Only tile kind, element size and block size enter the three coordinate
/// offset tables, so layouts can share the immutable tables instead of
/// allocating three vectors per texture.
fn layout_pattern(
    kind: usize,
    element_log2: u32,
    block_log2: u32,
) -> std::borrow::Cow<'static, [Vec<u32>; 3]> {
    use std::{borrow::Cow, sync::OnceLock};
    type Tables = [Vec<u32>; 3];
    static CACHE: [[[OnceLock<Tables>; 5]; 3]; 3] =
        [const { [const { [const { OnceLock::new() }; 5] }; 3] }; 3];
    let block = ((block_log2 - 8) / 4) as usize;
    Cow::Borrowed(
        CACHE[kind][block][element_log2 as usize]
            .get_or_init(|| pattern(kind, element_log2, block_log2).map(|bits| spread(&bits))),
    )
}

const MAX_MIPS: u32 = 16;

/// The largest width, height and depth (or array size) accepted, in texels.
/// GFX10's image descriptors hold at most 16384 texels per side, so no
/// texture the GPU can use is refused. The bound also keeps every size
/// computed below within `u64` (and its `u32` steps), which unchecked
/// values from a title would otherwise overflow.
const MAX_EXTENT: u32 = 1 << 14;

/// 256-byte micro tile dimensions by log2 element size, 2D and 3D.
const BLOCK_256_2D: [[u32; 2]; 5] = [[16, 16], [16, 8], [8, 8], [8, 4], [4, 4]];
const BLOCK_256_3D: [[u32; 3]; 5] = [[8, 4, 8], [4, 4, 8], [4, 4, 4], [4, 2, 4], [2, 2, 4]];
const BLOCK_1K_3D: [[u32; 3]; 5] = [[16, 8, 8], [8, 8, 8], [8, 8, 4], [8, 4, 4], [4, 4, 4]];

impl Layout {
    /// The layout as every consumer has had it: the XOR modes have sizes
    /// and offsets of blocks but no addressing ([`Layout::addressable`]).
    pub fn new(desc: &Desc) -> Result<Layout, Error> {
        Layout::build(desc, None)
    }

    /// The layout with addressing for the XOR modes on a GPU of `pipes`,
    /// whose base swizzle is `pipe_bank_xor` (its bits past the
    /// configuration's pipe and bank bits are ignored, as the GPU does).
    pub fn for_gpu(desc: &Desc, pipes: Pipes, pipe_bank_xor: u32) -> Result<Layout, Error> {
        Layout::build(desc, Some((pipes, pipe_bank_xor)))
    }

    fn build(desc: &Desc, gpu: Option<(Pipes, u32)>) -> Result<Layout, Error> {
        let d = *desc;
        // A linear layout reserves storage for a single sample per texel.
        if d.samples > 1 && d.swizzle == Swizzle::LINEAR {
            return Err(Error::Invalid);
        }
        let block_log2 = d.swizzle.block_log2().ok_or(Error::Invalid)?;
        let valid = (1..=MAX_EXTENT).contains(&d.width)
            && (1..=MAX_EXTENT).contains(&d.height)
            && (1..=MAX_EXTENT).contains(&d.depth)
            && (1..=MAX_MIPS).contains(&d.mips)
            && d.element_bytes.is_power_of_two()
            && d.element_bytes <= 16
            && matches!(d.block, 1 | 4)
            && d.samples.is_power_of_two()
            && d.samples <= 8
            && (d.samples == 1 || (d.dimension == Dimension::Tex2d && d.mips == 1))
            && (d.dimension != Dimension::Tex1d || d.height == 1)
            && (d.dimension != Dimension::Tex3d
                || matches!(d.swizzle.0, 0 | 5 | 9 | 17 | 21 | 24..=27));
        if !valid {
            return Err(Error::Invalid);
        }
        if block_log2 == 0 {
            Ok(Layout::linear(d))
        } else {
            Ok(Layout::tiled(d, block_log2, gpu))
        }
    }

    /// `HwlComputeSurfaceInfoLinear`: rows aligned to 256 bytes, mips packed
    /// smallest first, a 3D texture's depth slices each hold the chain.
    fn linear(d: Desc) -> Layout {
        let bpe = u64::from(d.element_bytes);
        let align = 256 / d.element_bytes;
        let three_d = d.dimension == Dimension::Tex3d;
        let mut mips = vec![];
        let mut offset = 0;
        for i in (0..d.mips).rev() {
            let h = padded_dim(d.height, i, d.block);
            let pitch = padded_dim(d.width, i, d.block).next_multiple_of(align);
            mips.push(Mip {
                width: dim(d.width, i, d.block),
                height: dim(d.height, i, d.block),
                depth: if three_d { dim(d.depth, i, 1) } else { 1 },
                pitch,
                rows: h,
                depth_pitch: if three_d { d.depth } else { 1 },
                offset,
                tail: None,
            });
            offset += u64::from(pitch) * u64::from(h) * bpe;
        }
        mips.reverse();
        Layout {
            desc: d,
            block: [align, 1, 1],
            thick: false,
            slices: d.depth,
            slice_size: offset,
            size: offset * u64::from(d.depth),
            alignment: 256,
            first_tail_mip: d.mips,
            mips,
            pattern: Default::default(),
            flips: None,
            xor: 0,
            runs: RunCache::default(),
        }
    }

    fn tiled(d: Desc, block_log2: u32, gpu: Option<(Pipes, u32)>) -> Layout {
        let element_log2 = d.element_bytes.trailing_zeros();
        let bpe = u64::from(d.element_bytes);
        let block_bytes = 1u64 << block_log2;
        let thick = d.dimension == Dimension::Tex3d && (d.swizzle.standard() || d.swizzle.display());
        let block = if thick {
            // ComputeThickBlockDimension
            let amp = (block_log2 - 10) / 3;
            let rest = (block_log2 - 10) % 3;
            let b = BLOCK_1K_3D[element_log2 as usize];
            [b[0] << amp, b[1] << (amp + rest / 2), b[2] << (amp + u32::from(rest != 0))]
        } else {
            // ComputeThinBlockDimension
            let samples_log2 = d.samples.trailing_zeros();
            let elements_log2 = block_log2 - element_log2 - samples_log2;
            let wide = samples_log2 & 1 == 0 || block_log2 & 1 != 0;
            let w = (elements_log2 + u32::from(wide)) / 2;
            [1 << w, 1 << (elements_log2 - w), 1]
        };
        let slices = d.depth.next_multiple_of(block[2]);
        let three_d = d.dimension == Dimension::Tex3d;
        // Mip depths placed by a thick layout (thin ones store depth as
        // slices).
        let mip_depth = |i: u32| if thick { padded_dim(d.depth, i, 1) } else { 1 };
        let depth_of = |i: u32| if three_d { dim(d.depth, i, 1) } else { 1 };
        let (width, height) = (|i| dim(d.width, i, d.block), |i| dim(d.height, i, d.block));
        let padded = |i| {
            (
                padded_dim(d.width, i, d.block),
                padded_dim(d.height, i, d.block),
            )
        };
        let mut mips = Vec::with_capacity(d.mips as usize);
        let mut first_tail_mip = d.mips;
        let mut slice_size = 0u64;
        if d.mips == 1 {
            mips.push(Mip {
                width: width(0),
                height: height(0),
                depth: depth_of(0),
                pitch: width(0).next_multiple_of(block[0]),
                rows: height(0).next_multiple_of(block[1]),
                depth_pitch: if three_d { slices } else { 1 },
                offset: 0,
                tail: None,
            });
            slice_size = u64::from(mips[0].pitch)
                * u64::from(mips[0].rows)
                * bpe
                * u64::from(d.samples);
        } else {
            // GetMipTailDim: the largest mip the tail takes.
            let mut tail_max = block;
            if thick {
                match block_log2 % 3 {
                    0 => tail_max[1] >>= 1,
                    1 => tail_max[0] >>= 1,
                    _ => tail_max[2] >>= 1,
                }
            } else {
                tail_max[0] >>= 1;
            }
            // GetMaxNumMipsInTail; 256-byte blocks have no tail
            // (`ComputeSurfaceInfoMicroTiled`).
            let effective = if thick {
                block_log2 - (block_log2 - 8) / 3
            } else {
                block_log2
            };
            let max_in_tail = match effective {
                8 => 0,
                9..=11 => 1 + (1 << (effective - 9)),
                _ => effective - 4,
            };
            // dsMipmapHtileFix: 8- and 16-bit depth enter the tail as 32-bit.
            let mut fixed = tail_max;
            if d.swizzle.z_order() && element_log2 <= 1 {
                let b = BLOCK_256_2D[element_log2 as usize];
                fixed[0] /= b[0] / BLOCK_256_2D[2][0];
                fixed[1] /= b[1] / BLOCK_256_2D[2][1];
            }
            let mut sizes = vec![];
            for i in 0..d.mips {
                let (w, h) = padded(i);
                if w <= fixed[0] && h <= fixed[1] && d.mips - i <= max_in_tail {
                    first_tail_mip = i;
                    slice_size += block_bytes / u64::from(block[2]);
                    break;
                }
                let pitch = w.next_multiple_of(block[0]);
                let rows = h.next_multiple_of(block[1]);
                let depth = mip_depth(i).next_multiple_of(block[2]);
                let one = u64::from(pitch) * u64::from(rows) * bpe;
                slice_size += one;
                sizes.push(one * u64::from(block[2]));
                mips.push(Mip {
                    width: width(i),
                    height: height(i),
                    depth: depth_of(i),
                    pitch,
                    rows,
                    depth_pitch: if three_d { depth } else { 1 },
                    offset: 0,
                    tail: None,
                });
            }
            // Standard mips from the smallest up, after the tail block.
            let mut offset = if first_tail_mip < d.mips {
                block_bytes
            } else {
                0
            };
            for i in (0..first_tail_mip as usize).rev() {
                mips[i].offset = offset;
                offset += sizes[i];
            }
            let micro = if thick {
                let b = BLOCK_256_3D[element_log2 as usize];
                [b[0], b[1]]
            } else {
                BLOCK_256_2D[element_log2 as usize]
            };
            let (mut pitch, mut rows) = (tail_max[0], tail_max[1]);
            for i in first_tail_mip..d.mips {
                let m = max_in_tail - 1 - (i - first_tail_mip);
                let offset = if m > 6 { 16 << m } else { m << 8 };
                // Address bits 8.. of the offset, odd ones x, even ones y.
                let bits = |from: u32| (0..6).map(|b| ((offset >> (from + 2 * b)) & 1) << b).sum();
                let (mut x, mut y): (u32, u32) = (bits(9), bits(8));
                if block_log2 & 1 != 0 {
                    std::mem::swap(&mut x, &mut y);
                    if element_log2 & 1 != 0 {
                        y = (y << 1) | (x & 1);
                        x >>= 1;
                    }
                }
                mips.push(Mip {
                    width: width(i),
                    height: height(i),
                    depth: depth_of(i),
                    pitch,
                    rows,
                    depth_pitch: if thick {
                        mip_depth(i).next_multiple_of(BLOCK_256_3D[element_log2 as usize][2])
                    } else {
                        1
                    },
                    offset: 0,
                    tail: Some(Tail {
                        offset,
                        x: x * micro[0],
                        y: y * micro[1],
                    }),
                });
                pitch = (pitch >> 1).max(micro[0]);
                rows = (rows >> 1).max(micro[1]);
            }
        }
        // Thick layouts store each depth slab's chain together.
        let slab = if thick { u64::from(block[2]) } else { 1 };
        let slice_size = slice_size * slab;
        let slices = slices / block[2];
        let addressable = !d.swizzle.xor() && d.samples == 1;
        let (flips, xor) = match gpu {
            Some((pipes, base)) if d.swizzle.xor() && d.samples == 1 => {
                // ComputeSurfaceAddrFromCoordMacroTiled: the pipe bits and
                // the bank bits above them (GetBankXorBits, 2 column bits
                // between), shifted past the 256-byte pipe interleave,
                // inside the block.
                let p = pipes.pipes_log2;
                let banks = block_log2.saturating_sub(8 + p + 2).min(4);
                let mask = ((1 << p) - 1) | (((1 << banks) - 1) << (p + 2));
                (
                    flips(d.swizzle, thick, element_log2, pipes),
                    ((base & mask) << 8) & ((1 << block_log2) - 1),
                )
            }
            _ => (None, 0),
        };
        let pattern = if addressable {
            let kind = if thick {
                2
            } else {
                usize::from(d.swizzle.display())
            };
            layout_pattern(kind, element_log2, block_log2)
        } else {
            Default::default()
        };
        Layout {
            desc: d,
            block,
            thick,
            slices,
            slice_size,
            size: slice_size * u64::from(slices),
            alignment: block_bytes,
            first_tail_mip,
            runs: RunCache::new(if flips.is_some() { mips.len() } else { 0 }),
            mips,
            pattern,
            flips,
            xor,
        }
    }

    /// Whether [`Layout::offset`] and the copies work for this layout:
    /// linear, the modes without pipe or bank XOR, and (made by
    /// [`Layout::for_gpu`]) every XOR mode but `4KB_R_X`; single-sampled.
    ///
    /// shortcut: no addressing for MSAA; titles render those on the host
    /// GPU. Add the sample patterns (`*_2xaa` to `*_8xaa`) when a title
    /// copies one through the CPU.
    pub fn addressable(&self) -> bool {
        self.desc.swizzle == Swizzle::LINEAR || !self.pattern[0].is_empty() || self.flips.is_some()
    }

    /// The slice and the depth inside it for `z` (an array slice or a 3D
    /// depth slice).
    fn split(&self, z: u32) -> (u32, u32) {
        if self.thick {
            (z / self.block[2], z % self.block[2])
        } else {
            (z, 0)
        }
    }

    /// Byte offset of element (`x`, `y`) of mip `mip` in array slice or
    /// depth slice `z`. Coordinates must lie inside the mip.
    pub fn offset(&self, mip: u32, x: u32, y: u32, z: u32) -> Result<u64, Error> {
        let m = self.mips.get(mip as usize).ok_or(Error::Invalid)?;
        let depth = if self.desc.dimension == Dimension::Tex3d {
            m.depth
        } else {
            self.slices
        };
        let inside = x < m.width && y < m.height && z < depth;
        if !inside || !self.addressable() {
            return Err(if inside {
                Error::Unsupported
            } else {
                Error::Invalid
            });
        }
        let (slice, inner) = self.split(z);
        let base = u64::from(slice) * self.slice_size + m.offset;
        if self.desc.swizzle == Swizzle::LINEAR {
            let row = u64::from(y) * u64::from(m.pitch) + u64::from(x);
            return Ok(base + row * u64::from(self.desc.element_bytes));
        }
        if let Some(flips) = &self.flips {
            let (row, xor) = self.row_xor(flips, m, y, z);
            return Ok(base + row + (self.column_xor(flips, m, x) ^ u64::from(xor)));
        }
        Ok(base + self.row(m, y, inner) + self.column(m, x))
    }

    /// The XOR modes' part of an address that depends on the row and the
    /// slice: whole blocks, and the bits it XORs into the block offset (y,
    /// slice and the base swizzle). `z` is the array slice or depth slice:
    /// thick blocks take its bits inside the block, the XOR modes its bits
    /// above too.
    fn row_xor(&self, flips: &Flips, m: &Mip, y: u32, z: u32) -> (u64, u32) {
        let [bw, bh, _] = self.block;
        let log2 = self.alignment.trailing_zeros();
        // In the tail the pattern of the shifted position gives the mip's
        // offset inside the tail block.
        let y = y + m.tail.map_or(0, |t| t.y);
        let blocks = u64::from(y / bh) * u64::from(m.pitch / bw);
        (blocks << log2, flip(&flips[1], y) ^ flip(&flips[2], z) ^ self.xor)
    }

    /// The XOR modes' part of an address that depends on the column: whole
    /// blocks plus the bits the column flips inside the block. A row's XOR
    /// applies to the low bits alone, so it combines with this by XOR.
    fn column_xor(&self, flips: &Flips, m: &Mip, x: u32) -> u64 {
        let bw = self.block[0];
        let x = x + m.tail.map_or(0, |t| t.x);
        (u64::from(x / bw) << self.alignment.trailing_zeros()) | u64::from(flip(&flips[0], x))
    }

    /// The part of an address that depends on the row (and depth in a
    /// thick block).
    fn row(&self, m: &Mip, y: u32, z: u32) -> u64 {
        let [bw, bh, _] = self.block;
        let log2 = self.alignment.trailing_zeros();
        // In the tail the pattern of the shifted position gives the mip's
        // offset inside the tail block.
        let y = y + m.tail.map_or(0, |t| t.y);
        let blocks = u64::from(y / bh) * u64::from(m.pitch / bw);
        (blocks << log2) + u64::from(self.pattern[1][(y % bh) as usize] | self.pattern[2][z as usize])
    }

    /// The part of an address that depends on the column.
    fn column(&self, m: &Mip, x: u32) -> u64 {
        let bw = self.block[0];
        let x = x + m.tail.map_or(0, |t| t.x);
        (u64::from(x / bw) << self.alignment.trailing_zeros())
            + u64::from(self.pattern[0][(x % bw) as usize])
    }

    /// What a shader needs to detile one subresource exactly as
    /// [`Layout::detile`] does (`victory-gpu`'s card detiling,
    /// `VICTORY_GPU_DETILE`): the numbers its address arithmetic takes; the
    /// pattern tables it reads are [`Layout::pattern_tables`]. `None` for
    /// what this arithmetic does not cover (the XOR modes, layouts not
    /// addressable) and for layouts whose offsets do not fit 31 bits.
    ///
    /// Source: fxceless/victory-fork 3461f52faa.
    pub fn detile_params(&self, mip: u32, slice: u32) -> Option<DetileParams> {
        let m = self.mips.get(mip as usize)?;
        let first = if self.desc.dimension == Dimension::Tex3d {
            if slice != 0 {
                return None;
            }
            0
        } else {
            slice
        };
        if first >= self.slices
            || !self.addressable()
            || self.flips.is_some()
            || self.size > u64::from(u32::MAX >> 1)
        {
            return None;
        }
        Some(DetileParams {
            linear: self.desc.swizzle == Swizzle::LINEAR,
            element_bytes: self.desc.element_bytes,
            width: m.width,
            height: m.height,
            depth: m.depth,
            first,
            slab: if self.thick { self.block[2] } else { 1 },
            slice_size: self.slice_size as u32,
            mip_offset: m.offset as u32,
            pitch: m.pitch,
            block_w: self.block[0],
            block_h: self.block[1],
            block_log2: self.alignment.trailing_zeros(),
            tail_x: m.tail.map_or(0, |t| t.x),
            tail_y: m.tail.map_or(0, |t| t.y),
        })
    }

    /// The byte offsets inside a block of each element coordinate along x,
    /// y and z (block width, height and depth entries; empty for linear).
    pub fn pattern_tables(&self) -> [&[u32]; 3] {
        [&self.pattern[0], &self.pattern[1], &self.pattern[2]]
    }

    /// Depth slices a subresource of mip `mip` covers: the mip's depth for
    /// 3D textures, else 1 (one array slice).
    pub fn subresource_depth(&self, mip: u32) -> u32 {
        self.mips.get(mip as usize).map_or(0, |m| m.depth)
    }

    /// The bytes from the texture's start that mip `first` and the smaller
    /// ones take: the smaller a mip, the nearer the start it lies, so a
    /// title that streams textures has memory for the smaller mips only and
    /// another texture right behind them. All of the layout where slices
    /// follow each other (each holds its whole chain).
    pub fn bytes_from(&self, first: u32) -> u64 {
        let whole = first == 0
            || self.slices != 1
            || self.thick
            || self.desc.dimension == Dimension::Tex3d
            || self.desc.samples != 1
            || first >= self.desc.mips;
        if whole {
            return self.size;
        }
        self.mips[first as usize..]
            .iter()
            .map(|m| match m.tail {
                Some(_) => self.alignment,
                None => {
                    m.offset
                        + u64::from(m.pitch)
                            * u64::from(m.rows)
                            * u64::from(self.desc.element_bytes)
                }
            })
            .max()
            .unwrap_or(self.size)
            .min(self.size)
    }

    /// Byte ranges (offset, bytes) of the texture to read for a cheap look
    /// at whether its memory changed: one at the start of each mip of each
    /// slice (those in the tail at their places in its block), the first
    /// `window` bytes of the mip, or all of it if it is smaller. A texture
    /// streams in whole mips, so a mip that arrives late changes bytes under
    /// its range. At most `most` ranges: with more mips than that over all
    /// slices, they are taken at evenly spread places in memory order. In
    /// order, inside `size`, with ranges that touch or overlap joined.
    /// (fxceless/victory-fork #559, NickJBc; as darkworldhm carries it.)
    pub fn sample_ranges(&self, window: u64, most: usize) -> Vec<(u64, u64)> {
        if self.slice_size == 0 || self.slices == 0 || window == 0 || most == 0 {
            return Vec::new();
        }
        let mut starts: Vec<u64> = self
            .mips
            .iter()
            .map(|m| m.tail.map_or(m.offset, |t| u64::from(t.offset)))
            .chain([0])
            .filter(|&at| at < self.slice_size)
            .collect();
        starts.sort_unstable();
        starts.dedup();
        let per = starts.len();
        let total = per * self.slices as usize;
        let picked = total.min(most);
        let mut out: Vec<(u64, u64)> = Vec::with_capacity(picked);
        for i in 0..picked {
            let g = if total > most { i * total / most } else { i };
            let (slice, r) = (g / per, g % per);
            let base = slice as u64 * self.slice_size;
            let (from, to) = (starts[r], starts.get(r + 1).copied().unwrap_or(self.slice_size));
            let at = base + from;
            let len = window.min(to - from).min(self.size.saturating_sub(at));
            if len == 0 {
                continue;
            }
            match out.last_mut() {
                Some(last) if at <= last.0 + last.1 => last.1 = last.1.max(at + len - last.0),
                _ => out.push((at, len)),
            }
        }
        out
    }

    /// Copies one subresource out of tiled memory (the whole texture,
    /// [`Layout::size`] bytes, or the [`Layout::bytes_from`] of the mip)
    /// into linear rows: mip `mip` of array slice
    /// `slice` (3D: every depth slice of the mip, `slice` 0). Rows are
    /// `row_pitch` bytes apart, depth slices `depth_pitch`.
    pub fn detile(
        &self,
        tiled: &[u8],
        mip: u32,
        slice: u32,
        linear: &mut [u8],
        row_pitch: usize,
        depth_pitch: usize,
    ) -> Result<(), Error> {
        self.walk::<true>(tiled, linear, mip, slice, row_pitch, depth_pitch)
    }

    /// The reverse of [`Layout::detile`]: linear rows into tiled memory.
    pub fn tile(
        &self,
        tiled: &mut [u8],
        mip: u32,
        slice: u32,
        linear: &[u8],
        row_pitch: usize,
        depth_pitch: usize,
    ) -> Result<(), Error> {
        self.walk::<false>(linear, tiled, mip, slice, row_pitch, depth_pitch)
    }

    /// Copies contiguous runs in one direction between the two layouts.
    ///
    /// Every buffer, pitch and overflow check runs before the first copy,
    /// so a refused copy leaves the destination exactly as it was.
    #[allow(clippy::too_many_arguments)]
    fn walk<const DETILE: bool>(
        &self,
        src: &[u8],
        dst: &mut [u8],
        mip: u32,
        slice: u32,
        row_pitch: usize,
        depth_pitch: usize,
    ) -> Result<(), Error> {
        let m = self.mips.get(mip as usize).ok_or(Error::Invalid)?;
        let depth = m.depth;
        let first = if self.desc.dimension == Dimension::Tex3d {
            if slice != 0 {
                return Err(Error::Invalid);
            }
            0
        } else {
            slice
        };
        if first >= self.slices {
            return Err(Error::Invalid);
        }
        if !self.addressable() {
            return Err(Error::Unsupported);
        }
        let n = self.desc.element_bytes as usize;
        let bytes = m.width as usize * n;
        let slice_bytes = (m.height as usize - 1)
            .checked_mul(row_pitch)
            .and_then(|offset| offset.checked_add(bytes))
            .ok_or(Error::TooSmall)?;
        // Multiple depth slices must not overwrite each other.
        if depth > 1 && depth_pitch < slice_bytes {
            return Err(Error::TooSmall);
        }
        let need = (depth as usize - 1)
            .checked_mul(depth_pitch)
            .and_then(|offset| offset.checked_add(slice_bytes))
            .ok_or(Error::TooSmall)?;
        let (tiled_len, linear_len) = if DETILE {
            (src.len(), dst.len())
        } else {
            (dst.len(), src.len())
        };
        if (tiled_len as u64) < self.bytes_from(mip) || linear_len < need || row_pitch < bytes {
            return Err(Error::TooSmall);
        }
        if let Some(flips) = &self.flips {
            // The row and slice add whole blocks to every column and XOR the
            // same bits into each block offset, so the same runs repeat on
            // every row, including mip tails: no run reaches the lowest bit a
            // row may flip, since that bit is the row's own, which no column
            // sets (XTP checks that for every pattern; see the test here).
            let found;
            let runs: &Runs = match self.runs.0.get(mip as usize) {
                Some(cell) if run_cache() => {
                    cell.get_or_init(|| self.flip_runs(flips, m, n))
                }
                _ => {
                    found = self.flip_runs(flips, m, n);
                    &found
                }
            };
            let width = if FIXED_RUNS.load(std::sync::atomic::Ordering::Relaxed) {
                fixed_width(&runs)
            } else {
                None
            };
            match width {
                Some(16) => {
                    return self.walk_flip_runs::<16, DETILE>(
                        src, dst, flips, m, first, row_pitch, depth_pitch, runs,
                    );
                }
                Some(32) => {
                    return self.walk_flip_runs::<32, DETILE>(
                        src, dst, flips, m, first, row_pitch, depth_pitch, runs,
                    );
                }
                Some(64) => {
                    return self.walk_flip_runs::<64, DETILE>(
                        src, dst, flips, m, first, row_pitch, depth_pitch, runs,
                    );
                }
                _ => {}
            }
            for z in 0..depth {
                let (s, _) = self.split(first + z);
                let base = u64::from(s) * self.slice_size + m.offset;
                for y in 0..m.height {
                    let linear_row = z as usize * depth_pitch + y as usize * row_pitch;
                    let (row, xor) = self.row_xor(flips, m, y, first + z);
                    for &(tiled, linear, len) in runs {
                        let at = base + row + (tiled ^ u64::from(xor));
                        copy_run::<DETILE>(src, dst, at as usize, linear_row + linear, len);
                    }
                }
            }
            return Ok(());
        }
        // All checks are done; the copies below only touch the buffers the
        // checks sized, so an error above leaves `dst` untouched.
        if self.desc.swizzle == Swizzle::LINEAR {
            for z in 0..depth {
                let (s, _) = self.split(first + z);
                let base = u64::from(s) * self.slice_size + m.offset;
                for y in 0..m.height {
                    let tiled_row = (base + u64::from(y) * u64::from(m.pitch) * n as u64) as usize;
                    let linear_row = z as usize * depth_pitch + y as usize * row_pitch;
                    copy_run::<DETILE>(src, dst, tiled_row, linear_row, bytes);
                }
            }
            return Ok(());
        }

        // The swizzle's column table holds equal contiguous runs of `k`
        // elements starting at multiples of `k`, so a row's tiled side is
        // the same runs over and over, shifted by whole blocks (a mip tail
        // shifts the grid). Detect the run width once from `pattern[0]`,
        // precompute every run's column offset, and copy each row as
        // fixed-size chunks of that width.
        let Some(plan) = RowRuns::new(self, m, n) else {
            self.walk_scanned::<DETILE>(src, dst, m, first, row_pitch, depth_pitch, n, bytes);
            return Ok(());
        };
        let row_off: Vec<_> = (0..m.height).map(|y| self.row(m, y, 0)).collect();
        match plan.w {
            4 => self.walk_rows::<4, DETILE>(
                src,
                dst,
                m,
                first,
                row_pitch,
                depth_pitch,
                &plan,
                &row_off,
            ),
            8 => self.walk_rows::<8, DETILE>(
                src,
                dst,
                m,
                first,
                row_pitch,
                depth_pitch,
                &plan,
                &row_off,
            ),
            16 => self.walk_rows::<16, DETILE>(
                src,
                dst,
                m,
                first,
                row_pitch,
                depth_pitch,
                &plan,
                &row_off,
            ),
            _ => self.walk_rows::<32, DETILE>(
                src,
                dst,
                m,
                first,
                row_pitch,
                depth_pitch,
                &plan,
                &row_off,
            ),
        }
        Ok(())
    }

    /// [`Layout::walk`] with the kept runs on or off for this call alone.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    fn walk_with_cache<const DETILE: bool>(
        &self,
        cache: bool,
        src: &[u8],
        dst: &mut [u8],
        mip: u32,
        slice: u32,
        row_pitch: usize,
        depth_pitch: usize,
    ) {
        RUN_CACHE_TEST.set(Some(cache));
        let r = self.walk::<DETILE>(src, dst, mip, slice, row_pitch, depth_pitch);
        RUN_CACHE_TEST.set(None);
        r.unwrap();
    }

    /// The runs of mip `m`'s rows of a swizzle with flips, `n` bytes an
    /// element: the row and slice add whole blocks to every column and XOR the
    /// same bits into each block offset, so the same runs repeat on every row.
    fn flip_runs(&self, flips: &Flips, m: &Mip, n: usize) -> Runs {
        let bytes = m.width as usize * n;
        let mut runs = Vec::new();
        let mut first_linear = 0;
        let mut first_tiled = self.column_xor(flips, m, 0);
        for x in 1..m.width {
            let offset = self.column_xor(flips, m, x);
            let at = x as usize * n;
            if offset != first_tiled + (at - first_linear) as u64 {
                runs.push((first_tiled, first_linear, at - first_linear));
                first_tiled = offset;
                first_linear = at;
            }
        }
        runs.push((first_tiled, first_linear, bytes - first_linear));
        runs
    }

    /// The rows of a swizzle with flips ([`Layout::walk`]) when every run is
    /// `W` bytes ([`fixed_width`]): each run is one copy of a known size, not
    /// a call to copy a run of any length. The same bytes as the walk's own
    /// loop.
    #[allow(clippy::too_many_arguments)]
    fn walk_flip_runs<const W: usize, const DETILE: bool>(
        &self,
        src: &[u8],
        dst: &mut [u8],
        flips: &Flips,
        m: &Mip,
        first: u32,
        row_pitch: usize,
        depth_pitch: usize,
        runs: &[(u64, usize, usize)],
    ) -> Result<(), Error> {
        #[cfg(test)]
        FIXED_HITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        for z in 0..m.depth {
            let (s, _) = self.split(first + z);
            let base = u64::from(s) * self.slice_size + m.offset;
            for y in 0..m.height {
                let linear_row = z as usize * depth_pitch + y as usize * row_pitch;
                let (row, xor) = self.row_xor(flips, m, y, first + z);
                let (row, xor) = (base + row, u64::from(xor));
                for &(tiled, linear, _) in runs {
                    let at = (row + (tiled ^ xor)) as usize;
                    let to = linear_row + linear;
                    let (from, to) = if DETILE { (at, to) } else { (to, at) };
                    let run: &[u8; W] = src[from..from + W].try_into().expect("W bytes");
                    let out: &mut [u8; W] = (&mut dst[to..to + W]).try_into().expect("W bytes");
                    *out = *run;
                }
            }
        }
        Ok(())
    }

    /// Copies every row of the subresource with the monomorphized run width
    /// `W`. Narrow runs (4 and 8 bytes) pair two adjacent rows per iteration.
    #[allow(clippy::too_many_arguments)]
    fn walk_rows<const W: usize, const DETILE: bool>(
        &self,
        src: &[u8],
        dst: &mut [u8],
        m: &Mip,
        first: u32,
        row_pitch: usize,
        depth_pitch: usize,
        plan: &RowRuns,
        row_off: &[u64],
    ) {
        let body = &plan.cols;
        // Narrow runs pair two adjacent rows per iteration, but only when
        // detiling: there the linear side is contiguous, so one split
        // separates the two rows for the whole loop. Tiling writes the
        // strided side, where the two rows' runs interleave, so it copies
        // one row per iteration.
        let pair = DETILE && W <= 8 && m.height >= 2;
        for z in 0..m.depth {
            let (s, inner) = self.split(first + z);
            // The depth bits are disjoint from the precomputed row bits.
            let base = u64::from(s) * self.slice_size
                + m.offset
                + u64::from(self.pattern[2][inner as usize]);
            let z_lin = z as usize * depth_pitch;
            let height = m.height as usize;
            let mut y = 0;
            if pair {
                while y + 1 < height {
                    let ta = (base + row_off[y]) as usize;
                    let tb = (base + row_off[y + 1]) as usize;
                    let la = z_lin + y * row_pitch;
                    let lb = z_lin + (y + 1) * row_pitch;
                    copy_row_tail::<DETILE>(src, dst, ta, la, plan);
                    copy_row_tail::<DETILE>(src, dst, tb, lb, plan);
                    copy_body_pair::<W>(src, dst, ta, la, tb, lb, body);
                    y += 2;
                }
            }
            while y < height {
                let tiled_row = (base + row_off[y]) as usize;
                let linear_row = z_lin + y * row_pitch;
                copy_row_tail::<DETILE>(src, dst, tiled_row, linear_row, plan);
                copy_body::<W, DETILE>(src, dst, tiled_row, linear_row, body);
                y += 1;
            }
        }
    }

    /// Fallback for rows without supported, aligned runs: scan the
    /// columns once for contiguous runs and copy them one by one.
    #[allow(clippy::too_many_arguments)]
    fn walk_scanned<const DETILE: bool>(
        &self,
        src: &[u8],
        dst: &mut [u8],
        m: &Mip,
        first: u32,
        row_pitch: usize,
        depth_pitch: usize,
        n: usize,
        bytes: usize,
    ) {
        let mut runs = Vec::new();
        let mut first_linear = 0;
        let mut first_tiled = self.column(m, 0) as usize;
        for x in 1..m.width {
            let offset = self.column(m, x) as usize;
            let at = x as usize * n;
            if offset != first_tiled + (at - first_linear) {
                runs.push((first_tiled, first_linear, at - first_linear));
                first_tiled = offset;
                first_linear = at;
            }
        }
        runs.push((first_tiled, first_linear, bytes - first_linear));
        for z in 0..m.depth {
            let (s, inner) = self.split(first + z);
            let base = u64::from(s) * self.slice_size + m.offset;
            for y in 0..m.height {
                let tiled_row = (base + self.row(m, y, inner)) as usize;
                let linear_row = z as usize * depth_pitch + y as usize * row_pitch;
                for &(tiled, linear, len) in &runs {
                    copy_run::<DETILE>(src, dst, tiled_row + tiled, linear_row + linear, len);
                }
            }
        }
    }
}

/// One tiled row's contiguous runs, detected once per copy from the
/// swizzle pattern's column table: equal runs of `k` elements starting at
/// multiples of `k`, so the row's tiled side repeats the same runs shifted
/// by whole blocks (a mip tail shifts the grid). `cols` holds the tiled
/// byte offsets of the full-width runs, which are contiguous on the linear side.
struct RowRuns {
    w: usize,
    cols: Vec<usize>,
    /// A short last run: (tiled offset, linear offset, bytes).
    tail: Option<(usize, usize, usize)>,
}

impl RowRuns {
    /// Detects the uniform runs of mip `m`'s rows for copy widths 4, 8, 16 or 32.
    fn new(layout: &Layout, m: &Mip, n: usize) -> Option<RowRuns> {
        let pat = &layout.pattern[0];
        let bw = layout.block[0] as usize;
        let mut k = 1usize;
        while k < pat.len() && pat[k] == pat[k - 1] + n as u32 {
            k += 1;
        }
        let uniform = k.is_power_of_two()
            && pat.len() == bw
            && bw.is_multiple_of(k)
            && (1..pat.len()).all(|i| (pat[i] == pat[i - 1] + n as u32) == !i.is_multiple_of(k));
        let w = k * n;
        // GFX10 tail shifts use whole micro tiles, which start on run boundaries.
        let shift = m.tail.map_or(0, |t| t.x as usize);
        if !uniform || !matches!(w, 4 | 8 | 16 | 32) || !shift.is_multiple_of(k) {
            return None;
        }
        let width = m.width as usize;
        let tail_start = width - width % k;
        let column = |x| layout.column(m, x as u32) as usize;
        let cols = (0..tail_start).step_by(k).map(column).collect();
        let tail = (tail_start < width)
            .then(|| (column(tail_start), tail_start * n, (width - tail_start) * n));
        Some(RowRuns { w, cols, tail })
    }
}

/// `VICTORY_DETILE_FIXED_RUNS` (set by the GPU crate, [`set_fixed_runs`]):
/// rows of swizzles with flips whose runs are all 16, 32 or 64 bytes copy
/// each as one fixed-size copy ([`Layout::walk_flip_runs`]).
static FIXED_RUNS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
static FIXED_HITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Turns [`FIXED_RUNS`] on or off; the bytes copied are the same either way.
pub fn set_fixed_runs(on: bool) {
    FIXED_RUNS.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// `VICTORY_DETILE_RUN_CACHE` (set by the GPU crate, [`set_run_cache`]): a
/// layout keeps the runs it finds for each mip of a swizzle with flips
/// ([`RunCache`]) instead of finding them again for every slice and upload.
/// From the idea of TaynanGT/Vice-Tay `5636d87` (its proof of micro-tile
/// offsets kept per swizzle pattern), for this detiler's runs.
static RUN_CACHE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    /// A test's choice of [`RUN_CACHE`] for its own thread.
    static RUN_CACHE_TEST: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

fn run_cache() -> bool {
    #[cfg(test)]
    if let Some(on) = RUN_CACHE_TEST.get() {
        return on;
    }
    RUN_CACHE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Turns [`RUN_CACHE`] on or off; the bytes copied are the same either way.
pub fn set_run_cache(on: bool) {
    RUN_CACHE.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// The length of every run of a row when they are all one of the widths
/// [`Layout::walk_flip_runs`] is made for.
fn fixed_width(runs: &[(u64, usize, usize)]) -> Option<usize> {
    let w = runs.first()?.2;
    (matches!(w, 16 | 32 | 64) && runs.iter().all(|r| r.2 == w)).then_some(w)
}

fn copy_run<const DETILE: bool>(
    src: &[u8],
    dst: &mut [u8],
    tiled: usize,
    linear: usize,
    len: usize,
) {
    let (from, to) = if DETILE {
        (tiled, linear)
    } else {
        (linear, tiled)
    };
    dst[to..][..len].copy_from_slice(&src[from..][..len]);
}

/// Copies the last run if the row ends partway through it.
fn copy_row_tail<const DETILE: bool>(
    src: &[u8],
    dst: &mut [u8],
    tiled_row: usize,
    linear_row: usize,
    plan: &RowRuns,
) {
    if let Some((off, lin, len)) = plan.tail {
        copy_run::<DETILE>(src, dst, tiled_row + off, linear_row + lin, len);
    }
}

/// Copies one row's uniform runs: `W` bytes each, contiguous on the linear
/// side, at the precomputed column offsets on the tiled side.
fn copy_body<const W: usize, const DETILE: bool>(
    src: &[u8],
    dst: &mut [u8],
    tiled_row: usize,
    lin_base: usize,
    cols: &[usize],
) {
    if DETILE {
        let linear = &mut dst[lin_base..][..cols.len() * W];
        let (chunks, _) = linear.as_chunks_mut::<W>();
        let tiled = &src[tiled_row..];
        for (out, &off) in chunks.iter_mut().zip(cols) {
            out.copy_from_slice(&tiled[off..][..W]);
        }
    } else {
        let linear = &src[lin_base..][..cols.len() * W];
        let (chunks, _) = linear.as_chunks::<W>();
        let tiled = &mut dst[tiled_row..];
        for (input, &off) in chunks.iter().zip(cols) {
            tiled[off..][..W].copy_from_slice(input);
        }
    }
}

/// Copies the uniform runs of two adjacent rows in one loop while
/// detiling: with narrow runs the per-copy loop overhead matters, and the
/// two rows' linear bodies are a whole row apart, so one split separates
/// them and the loop hands the core two independent read streams.
#[allow(clippy::too_many_arguments)]
fn copy_body_pair<const W: usize>(
    src: &[u8],
    dst: &mut [u8],
    ta: usize,
    la: usize,
    tb: usize,
    lb: usize,
    cols: &[usize],
) {
    let len = cols.len() * W;
    let (da, db) = dst.split_at_mut(lb);
    let (ca, _) = da[la..][..len].as_chunks_mut::<W>();
    let (cb, _) = db[..len].as_chunks_mut::<W>();
    let sa = &src[ta..];
    let sb = &src[tb..];
    for ((oa, ob), &off) in ca.iter_mut().zip(cb.iter_mut()).zip(cols) {
        oa.copy_from_slice(&sa[off..][..W]);
        ob.copy_from_slice(&sb[off..][..W]);
    }
}

/// What a DXGI format stores per element: bytes, texels per element side
/// (4 for block compression), and whether its stencil is a second plane
/// (the GPU keeps depth and stencil apart).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub bytes: u32,
    pub block: u32,
    pub stencil: bool,
}

/// By DXGI format number. `None` for 96-bit, 1-bit, packed 4:2:2 and video
/// formats.
///
/// shortcut: those formats have no layout here; add them when a title uses
/// one.
pub fn format(dxgi: u32) -> Option<Format> {
    let (bytes, block, stencil) = match dxgi {
        1..=4 => (16, 1, false),
        9..=18 => (8, 1, false),
        19..=22 | 44..=47 => (4, 1, true),
        23..=43 | 67 | 87..=93 | 116 | 117 => (4, 1, false),
        48..=59 | 85 | 86 | 115 => (2, 1, false),
        118..=120 => (2, 1, true),
        60..=65 => (1, 1, false),
        70..=72 | 79..=81 => (8, 4, false),
        73..=78 | 82..=84 | 94..=99 => (16, 4, false),
        _ => return None,
    };
    Some(Format {
        bytes,
        block,
        stencil,
    })
}

/// A texture as the console allocates it: a D3D12-style description with
/// a swizzle mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureDesc {
    pub dimension: Dimension,
    /// In texels.
    pub width: u32,
    pub height: u32,
    /// Depth of a 3D texture, else the array size.
    pub depth_or_array: u32,
    /// 0: the full chain.
    pub mips: u32,
    /// DXGI format number.
    pub format: u32,
    pub samples: u32,
    pub swizzle: Swizzle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plane {
    /// From the start of the texture.
    pub offset: u64,
    pub stencil: bool,
    pub layout: Layout,
}

/// Every data plane of a texture (depth, then stencil), placed one after
/// the other.
///
/// shortcut: no compression metadata planes (HTILE, CMASK, FMASK, DCC);
/// the console adds them to render targets and depth buffers unless the
/// description denies them, so those are smaller here than on the console.
/// The host GPU renders them, so nothing reads that memory; add the planes
/// if a title sizes a pool from console sizes and runs out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Texture {
    pub planes: Vec<Plane>,
    pub size: u64,
    pub alignment: u64,
}

impl Texture {
    pub fn new(desc: &TextureDesc) -> Result<Texture, Error> {
        Texture::build(desc, |d| Layout::new(d))
    }

    /// The texture with addressing for the XOR modes ([`Layout::for_gpu`]);
    /// every plane takes base swizzle `pipe_bank_xor`.
    pub fn for_gpu(desc: &TextureDesc, pipes: Pipes, pipe_bank_xor: u32) -> Result<Texture, Error> {
        Texture::build(desc, |d| Layout::for_gpu(d, pipes, pipe_bank_xor))
    }

    fn build(desc: &TextureDesc, layout: impl Fn(&Desc) -> Result<Layout, Error>) -> Result<Texture, Error> {
        let f = format(desc.format).ok_or(Error::Invalid)?;
        let depth3d = if desc.dimension == Dimension::Tex3d {
            desc.depth_or_array
        } else {
            1
        };
        let mips = match desc.mips {
            0 => {
                32 - desc
                    .width
                    .max(desc.height)
                    .max(depth3d)
                    .max(1)
                    .leading_zeros()
            }
            n => n,
        };
        let plane = |bytes| Desc {
            dimension: desc.dimension,
            width: desc.width,
            height: desc.height,
            depth: desc.depth_or_array,
            mips,
            element_bytes: bytes,
            block: f.block,
            samples: desc.samples.max(1),
            swizzle: desc.swizzle,
        };
        let mut planes = vec![Plane {
            offset: 0,
            stencil: false,
            layout: layout(&plane(f.bytes))?,
        }];
        if f.stencil {
            let layout = layout(&plane(1))?;
            let offset = planes[0].layout.size.next_multiple_of(layout.alignment);
            planes.push(Plane {
                offset,
                stencil: true,
                layout,
            });
        }
        let last = &planes[planes.len() - 1];
        let size = last.offset + last.layout.size;
        let alignment = planes.iter().map(|p| p.layout.alignment).max().unwrap_or(1);
        Ok(Texture {
            planes,
            size,
            alignment,
        })
    }
}

/// One subresource's detiling as a shader does it ([`Layout::detile_params`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetileParams {
    pub linear: bool,
    pub element_bytes: u32,
    /// The subresource in elements.
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    /// The array slice (0 for 3D).
    pub first: u32,
    /// Depth slices a slice of the layout holds (thick 3D: the block's
    /// depth; else 1).
    pub slab: u32,
    pub slice_size: u32,
    pub mip_offset: u32,
    /// The mip's padded width in elements.
    pub pitch: u32,
    pub block_w: u32,
    pub block_h: u32,
    pub block_log2: u32,
    pub tail_x: u32,
    pub tail_y: u32,
}

impl DetileParams {
    /// The tiled byte offset of element (`x`, `y`, `z`) of the subresource,
    /// by the arithmetic the shader does, with the tables of
    /// [`Layout::pattern_tables`].
    pub fn address(&self, tables: [&[u32]; 3], x: u32, y: u32, z: u32) -> u64 {
        let z = self.first + z;
        let (slice, inner) = (z / self.slab, z % self.slab);
        let base = u64::from(slice) * u64::from(self.slice_size) + u64::from(self.mip_offset);
        let n = u64::from(self.element_bytes);
        if self.linear {
            return base + (u64::from(y) * u64::from(self.pitch) + u64::from(x)) * n;
        }
        let (x, y) = (x + self.tail_x, y + self.tail_y);
        let row = (u64::from(y / self.block_h) * u64::from(self.pitch / self.block_w))
            << self.block_log2;
        let column = u64::from(x / self.block_w) << self.block_log2;
        base + row
            + column
            + u64::from(tables[1][(y % self.block_h) as usize] | tables[2][inner as usize])
            + u64::from(tables[0][(x % self.block_w) as usize])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shader's arithmetic ([`DetileParams::address`]) lands every
    /// element where [`Layout::offset`] does, in every mode it covers, mip
    /// tails, arrays and thick 3D included; the XOR modes are refused.
    /// (fxceless/victory-fork 3461f52faa's test.)
    #[test]
    fn detile_params_address_every_element_as_offset_does() {
        let mut cases = vec![
            Desc { block: 4, ..desc(4096, 4096, 13, 16, Swizzle::SW_64KB_S) },
            Desc { block: 4, ..desc(1000, 600, 10, 8, Swizzle::SW_64KB_D) },
            Desc { block: 4, ..desc(256, 256, 9, 16, Swizzle::SW_4KB_S) },
            desc(300, 200, 9, 4, Swizzle::SW_4KB_D),
            desc(129, 65, 8, 1, Swizzle::SW_64KB_S),
            desc(77, 33, 7, 2, Swizzle::SW_256B_S),
            desc(64, 64, 7, 8, Swizzle::SW_256B_D),
            desc(30, 20, 5, 4, Swizzle::LINEAR),
            Desc { depth: 6, ..desc(128, 128, 8, 4, Swizzle::SW_4KB_S) },
            Desc {
                dimension: Dimension::Tex3d,
                depth: 16,
                ..desc(64, 32, 7, 4, Swizzle::SW_4KB_S)
            },
            Desc {
                dimension: Dimension::Tex3d,
                depth: 40,
                ..desc(33, 20, 6, 2, Swizzle::SW_64KB_S)
            },
            Desc {
                dimension: Dimension::Tex3d,
                depth: 5,
                ..desc(20, 12, 3, 4, Swizzle::LINEAR)
            },
        ];
        for e in 0..5 {
            cases.push(desc(97, 61, 7, 1 << e, Swizzle::SW_64KB_S));
        }
        for d in cases {
            let l = Layout::new(&d).unwrap();
            let tables = l.pattern_tables();
            let slices = if d.dimension == Dimension::Tex3d { 1 } else { d.depth };
            for slice in 0..slices {
                for mip in 0..l.mips.len() as u32 {
                    let p = l.detile_params(mip, slice).unwrap();
                    let step = (p.width / 64).max(1);
                    for z in 0..p.depth {
                        for y in (0..p.height).step_by(step as usize) {
                            for x in 0..p.width {
                                assert_eq!(
                                    p.address(tables, x, y, z),
                                    l.offset(mip, x, y, slice + z).unwrap(),
                                    "{d:?} mip {mip} slice {slice} ({x},{y},{z})"
                                );
                            }
                        }
                    }
                }
            }
        }
        // Where this arithmetic does not reach: the XOR modes, either way
        // the layout was made, and past the mips or slices.
        let xor = Layout::new(&desc(64, 64, 1, 4, Swizzle::SW_64KB_S_X)).unwrap();
        assert_eq!(xor.detile_params(0, 0), None);
        let xor = Layout::for_gpu(&desc(64, 64, 1, 4, Swizzle::SW_64KB_S_X), Pipes::SERIES_X, 0)
            .unwrap();
        assert!(xor.addressable());
        assert_eq!(xor.detile_params(0, 0), None);
        let l = Layout::new(&desc(64, 64, 3, 4, Swizzle::SW_4KB_S)).unwrap();
        assert_eq!(l.detile_params(3, 0), None);
        assert_eq!(l.detile_params(0, 1), None);
    }

    fn desc(w: u32, h: u32, mips: u32, bpe: u32, swizzle: Swizzle) -> Desc {
        Desc {
            dimension: Dimension::Tex2d,
            width: w,
            height: h,
            depth: 1,
            mips,
            element_bytes: bpe,
            block: 1,
            samples: 1,
            swizzle,
        }
    }

    /// Sizes past the hardware's 16384 texels per side are refused instead
    /// of overflowing the size arithmetic (found by random-input testing).
    #[test]
    fn extents_past_the_hardware_limit_are_invalid() {
        for swizzle in [Swizzle::LINEAR, Swizzle::SW_64KB_D_X] {
            let largest = Layout::new(&desc(MAX_EXTENT, MAX_EXTENT, 15, 16, swizzle)).unwrap();
            assert!(largest.size >= u64::from(MAX_EXTENT) * u64::from(MAX_EXTENT) * 16);
            for (w, h) in [
                (MAX_EXTENT + 1, 1),
                (1, MAX_EXTENT + 1),
                (u32::MAX, u32::MAX),
            ] {
                let result = Layout::new(&desc(w, h, 1, 16, swizzle));
                assert_eq!(result, Err(Error::Invalid), "{w}x{h}");
            }
            let mut deep = desc(1, 1, 1, 16, swizzle);
            deep.depth = u32::MAX;
            assert_eq!(Layout::new(&deep), Err(Error::Invalid));
        }
    }

    #[test]
    fn blocks_hold_their_size_in_elements() {
        for log2 in [8u32, 12, 16] {
            let swizzle = match log2 {
                8 => Swizzle::SW_256B_S,
                12 => Swizzle::SW_4KB_S,
                _ => Swizzle::SW_64KB_D,
            };
            for e in 0..5 {
                let l = Layout::new(&desc(1, 1, 1, 1 << e, swizzle)).unwrap();
                let [w, h, d] = l.block;
                assert_eq!(u64::from(w * h * d) << e, 1 << log2, "{log2} {e}");
                // The pattern covers exactly the block's coordinates.
                assert_eq!(l.pattern[0].len() as u32, w);
                assert_eq!(l.pattern[1].len() as u32, h);
            }
        }
        // 64 KiB, 16-byte elements: 64x64 (a 256x256 BC7 texture).
        let l = Layout::new(&desc(64, 64, 1, 16, Swizzle::SW_64KB_D)).unwrap();
        assert_eq!(l.block, [64, 64, 1]);
        assert_eq!((l.size, l.alignment), (65536, 65536));
    }

    /// Every element of every mip and slice lands on its own address, inside
    /// the texture, and tiling then detiling gives the rows back.
    /// `VICTORY_DETILE_FIXED_RUNS`: the fixed-size run copies give the same
    /// bytes as the walk's own loop, both ways, for every swizzle with flips
    /// the pipes have, every element size, odd sizes, mips, slices and 3D,
    /// with odd pitches (the only test that turns the switch).
    #[test]
    fn fixed_run_copies_are_byte_exact() {
        use std::sync::atomic::Ordering::Relaxed;
        let swizzles = [
            Swizzle::SW_4KB_S_X,
            Swizzle::SW_4KB_D_X,
            Swizzle::SW_4KB_R_X,
            Swizzle::SW_64KB_Z_X,
            Swizzle::SW_64KB_S_X,
            Swizzle::SW_64KB_D_X,
            Swizzle::SW_64KB_R_X,
            Swizzle::SW_64KB_S_T,
            Swizzle::SW_64KB_D_T,
        ];
        let hits = FIXED_HITS.load(Relaxed);
        let mut compared = 0;
        for swizzle in swizzles {
            for (bpe, block) in [(16, 4), (8, 4), (4, 1), (8, 1), (16, 1), (1, 1), (2, 1)] {
                for (w, h, mips, depth, dim) in [
                    (1024, 512, 4, 1, Dimension::Tex2d),
                    (300, 172, 9, 2, Dimension::Tex2d),
                    (64, 64, 7, 1, Dimension::Tex2d),
                    (128, 64, 3, 8, Dimension::Tex3d),
                ] {
                    for (pipes, xor) in [(Pipes::SERIES_X, 0x55), (Pipes::SERIES_S, 0x2d)] {
                        let d = Desc { block, depth, dimension: dim, ..desc(w, h, mips, bpe, swizzle) };
                        let Ok(l) = Layout::for_gpu(&d, pipes, xor) else { continue };
                        if l.flips.is_none() {
                            continue;
                        }
                        let tiled: Vec<u8> =
                            (0..l.size as usize).map(|i| (i * 31 + i / 251) as u8).collect();
                        let slices = if dim == Dimension::Tex3d { 1 } else { depth };
                        for slice in 0..slices {
                            for mip in 0..mips {
                                let m = l.mips[mip as usize];
                                let row = m.width as usize * bpe as usize + 48;
                                let plane = row * m.height as usize + 16;
                                let len = plane * m.depth as usize;
                                let mut out = [vec![0xa5u8; len], vec![0xa5u8; len]];
                                let mut back = [vec![0x5au8; tiled.len()], vec![0x5au8; tiled.len()]];
                                for (on, (out, back)) in out.iter_mut().zip(&mut back).enumerate() {
                                    set_fixed_runs(on == 1);
                                    l.detile(&tiled, mip, slice, out, row, plane).unwrap();
                                    l.tile(back, mip, slice, out, row, plane).unwrap();
                                }
                                set_fixed_runs(false);
                                assert!(out[0] == out[1], "{d:?} mip {mip} slice {slice} detile");
                                assert!(back[0] == back[1], "{d:?} mip {mip} slice {slice} tile");
                                compared += 1;
                            }
                        }
                    }
                }
            }
        }
        assert!(compared > 100, "{compared}");
        assert!(FIXED_HITS.load(Relaxed) > hits + 50, "the fixed copies ran");
    }

    /// `cargo test --release -p victory-formats --lib detile_fixed_runs_bench
    /// -- --ignored --nocapture`: MB/s of large BC levels with and without
    /// `VICTORY_DETILE_FIXED_RUNS`.
    #[test]
    #[ignore]
    fn detile_fixed_runs_bench() {
        for (name, w, bpe, swizzle) in [
            ("bc7 2048 64KB_S_X", 2048, 16, Swizzle::SW_64KB_S_X),
            ("bc7 2048 64KB_R_X", 2048, 16, Swizzle::SW_64KB_R_X),
            ("bc7 2048 64KB_D_X", 2048, 16, Swizzle::SW_64KB_D_X),
            ("bc1 2048 64KB_S_X", 2048, 8, Swizzle::SW_64KB_S_X),
            ("bc7 512 4KB_S_X", 512, 16, Swizzle::SW_4KB_S_X),
        ] {
            let d = Desc { block: 4, ..desc(w, w, 1, bpe, swizzle) };
            let l = Layout::for_gpu(&d, Pipes::SERIES_X, 0x55).unwrap();
            let tiled: Vec<u8> = (0..l.size as usize).map(|i| i as u8).collect();
            let m = l.mips[0];
            let row = m.width as usize * bpe as usize;
            let len = row * m.height as usize;
            let mut lin = vec![0u8; len];
            let mut rates = [0.0; 2];
            for _ in 0..3 {
                for (on, rate) in rates.iter_mut().enumerate() {
                    set_fixed_runs(on == 1);
                    l.detile(&tiled, 0, 0, &mut lin, row, len).unwrap();
                    let t = std::time::Instant::now();
                    for _ in 0..50 {
                        l.detile(&tiled, 0, 0, &mut lin, row, len).unwrap();
                    }
                    let r = (len * 50) as f64 / 1e6 / t.elapsed().as_secs_f64();
                    *rate = f64::max(*rate, r);
                }
            }
            set_fixed_runs(false);
            println!("{name}: {:.0} MB/s off, {:.0} MB/s on ({:.2}x)", rates[0], rates[1], rates[1] / rates[0]);
        }
    }

    /// `VICTORY_DETILE_RUN_CACHE`: detiling and tiling with the runs a layout
    /// kept give the same bytes as finding them on each call, for every swizzle
    /// with flips, element size, odd sizes, mips, array slices and 3D, with odd
    /// pitches, called twice so the second call takes the kept runs; a clone
    /// shares them and stays equal.
    #[test]
    fn kept_runs_are_byte_exact() {
        let swizzles = [
            Swizzle::SW_4KB_S_X,
            Swizzle::SW_4KB_D_X,
            Swizzle::SW_64KB_Z_X,
            Swizzle::SW_64KB_S_X,
            Swizzle::SW_64KB_D_X,
            Swizzle::SW_64KB_R_X,
            Swizzle::SW_64KB_S_T,
            Swizzle::SW_64KB_D_T,
        ];
        let mut compared = 0;
        for swizzle in swizzles {
            for (bpe, block) in [(16, 4), (8, 4), (4, 1), (16, 1), (1, 1)] {
                for (w, h, mips, depth, dim) in [
                    (1024, 512, 4, 1, Dimension::Tex2d),
                    (300, 172, 9, 6, Dimension::Tex2d),
                    (128, 64, 3, 8, Dimension::Tex3d),
                ] {
                    let d = Desc { block, depth, dimension: dim, ..desc(w, h, mips, bpe, swizzle) };
                    let Ok(plain) = Layout::for_gpu(&d, Pipes::SERIES_X, 0x55) else { continue };
                    if plain.flips.is_none() {
                        continue;
                    }
                    let kept = plain.clone();
                    assert_eq!(kept, plain);
                    let tiled: Vec<u8> =
                        (0..plain.size as usize).map(|i| (i * 37 + i / 241) as u8).collect();
                    let slices = if dim == Dimension::Tex3d { 1 } else { depth };
                    for slice in 0..slices {
                        for mip in 0..mips {
                            let m = plain.mips[mip as usize];
                            let row = m.width as usize * bpe as usize + 48;
                            let plane = row * m.height as usize + 16;
                            let len = plane * m.depth as usize;
                            let mut want = vec![0xa5u8; len];
                            let mut want_back = vec![0x5au8; tiled.len()];
                            // The plain path: the layout's cache is never filled when off,
                            // and `plain` is only ever walked with it off.
                            let fresh = Layout::for_gpu(&d, Pipes::SERIES_X, 0x55).unwrap();
                            fresh.walk_with_cache::<true>(false, &tiled, &mut want, mip, slice, row, plane);
                            fresh.walk_with_cache::<false>(false, &want, &mut want_back, mip, slice, row, plane);
                            for _ in 0..2 {
                                let mut out = vec![0xa5u8; len];
                                let mut back = vec![0x5au8; tiled.len()];
                                kept.walk_with_cache::<true>(true, &tiled, &mut out, mip, slice, row, plane);
                                kept.walk_with_cache::<false>(true, &out, &mut back, mip, slice, row, plane);
                                assert!(out == want, "{d:?} mip {mip} slice {slice} detile");
                                assert!(back == want_back, "{d:?} mip {mip} slice {slice} tile");
                            }
                            assert!(kept.runs.0[mip as usize].get().is_some(), "kept");
                            assert!(fresh.runs.0[mip as usize].get().is_none(), "not kept when off");
                            compared += 1;
                        }
                    }
                    assert_eq!(kept, plain);
                }
            }
        }
        assert!(compared > 100, "{compared}");
    }

    /// `cargo test --release -p victory-formats --lib detile_run_cache_bench
    /// -- --ignored --nocapture`: a whole mip chain detiled again (as a texture
    /// refreshed again is), with and without the kept runs.
    #[test]
    #[ignore]
    fn detile_run_cache_bench() {
        set_fixed_runs(true);
        for (name, w, bpe, block, slices, swizzle) in [
            ("bc7 2048 64KB_S_X", 2048u32, 16u32, 4u32, 1u32, Swizzle::SW_64KB_S_X),
            ("bc1 1024 64KB_S_X", 1024, 8, 4, 1, Swizzle::SW_64KB_S_X),
            ("bc7 512 cube 64KB_S_X", 512, 16, 4, 6, Swizzle::SW_64KB_S_X),
            ("bc7 256 4KB_S_X", 256, 16, 4, 1, Swizzle::SW_4KB_S_X),
            ("bc1 128 4KB_S_X", 128, 8, 4, 1, Swizzle::SW_4KB_S_X),
            ("rgba8 512 64KB_R_X", 512, 4, 1, 1, Swizzle::SW_64KB_R_X),
        ] {
            let mips = (w / block).trailing_zeros() + 1;
            let d = Desc { block, depth: slices, ..desc(w, w, mips, bpe, swizzle) };
            let l = Layout::for_gpu(&d, Pipes::SERIES_X, 0x55).unwrap();
            let tiled: Vec<u8> = (0..l.size as usize).map(|i| i as u8).collect();
            let bufs: Vec<(usize, Vec<u8>)> = l
                .mips
                .iter()
                .map(|m| {
                    let row = m.width as usize * bpe as usize;
                    (row, vec![0u8; row * m.height as usize])
                })
                .collect();
            let mut best = [f64::MAX; 2];
            for _ in 0..5 {
                for (on, best) in best.iter_mut().enumerate() {
                    set_run_cache(on == 1);
                    let mut bufs = bufs.clone();
                    let t = std::time::Instant::now();
                    for _ in 0..40 {
                        for slice in 0..slices {
                            for (mip, (row, lin)) in bufs.iter_mut().enumerate() {
                                let len = lin.len();
                                l.detile(&tiled, mip as u32, slice, lin, *row, len).unwrap();
                            }
                        }
                    }
                    *best = best.min(t.elapsed().as_secs_f64() / 40.0);
                }
            }
            set_run_cache(false);
            println!(
                "{name}: {mips} mips x {slices}: {:.1} us found each time, {:.1} us kept ({:.1}% less)",
                best[0] * 1e6,
                best[1] * 1e6,
                100.0 * (1.0 - best[1] / best[0])
            );
        }
        set_fixed_runs(false);
    }

    #[test]
    fn addresses_are_a_bijection_and_copies_round_trip() {
        let cases = [
            desc(64, 64, 7, 16, Swizzle::SW_64KB_D),
            desc(100, 60, 7, 4, Swizzle::SW_64KB_D),
            desc(250, 175, 8, 8, Swizzle::SW_4KB_S),
            desc(33, 17, 6, 1, Swizzle::SW_4KB_D),
            desc(40, 9, 3, 2, Swizzle::SW_64KB_S),
            desc(30, 20, 5, 4, Swizzle::LINEAR),
            desc(83, 31, 6, 1, Swizzle::SW_256B_S),
            Desc {
                block: 4,
                ..desc(109, 71, 6, 16, Swizzle::SW_256B_D)
            },
            Desc {
                depth: 3,
                ..desc(70, 70, 4, 16, Swizzle::SW_4KB_S)
            },
            Desc {
                dimension: Dimension::Tex3d,
                depth: 16,
                ..desc(64, 32, 7, 4, Swizzle::SW_4KB_S)
            },
        ];
        for d in cases {
            let l = Layout::new(&d).unwrap();
            let mut seen = vec![false; l.size as usize];
            let mut tiled = vec![0u8; l.size as usize];
            let n = d.element_bytes as usize;
            let slices = if d.dimension == Dimension::Tex3d { 1 } else { d.depth };
            for slice in 0..slices {
                for mip in 0..d.mips {
                    let m = l.mips[mip as usize];
                    let active = m.width as usize * n;
                    let row = active + 13;
                    let plane = row * m.height as usize + 11;
                    let linear: Vec<u8> = (0..plane * m.depth as usize)
                        .map(|i| (i * 7 + mip as usize * 13 + slice as usize) as u8)
                        .collect();
                    l.tile(&mut tiled, mip, slice, &linear, row, plane).unwrap();
                    let mut back = vec![0xcc; linear.len()];
                    l.detile(&tiled, mip, slice, &mut back, row, plane).unwrap();
                    for z in 0..m.depth {
                        let base = z as usize * plane;
                        for y in 0..m.height {
                            let start = base + y as usize * row;
                            assert_eq!(back[start..start + active], linear[start..start + active]);
                            assert!(back[start + active..start + row].iter().all(|&b| b == 0xcc));
                            for x in 0..m.width {
                                let at = l.offset(mip, x, y, slice + z).unwrap() as usize;
                                let source = start + x as usize * n;
                                assert_eq!(tiled[at..at + n], linear[source..source + n]);
                                assert!(at + n <= seen.len(), "{d:?} mip {mip} outside");
                                assert!(at.is_multiple_of(n));
                                assert!(!seen[at], "{d:?} mip {mip} ({x},{y},{z}) twice");
                                seen[at] = true;
                            }
                        }
                        assert!(back[base + plane - 11..base + plane].iter().all(|&b| b == 0xcc));
                    }
                }
            }
        }
    }

    #[test]
    fn tiled_chunks_match_element_offsets_with_odd_row_pitches() {
        for swizzle in [
            Swizzle::SW_256B_S,
            Swizzle::SW_256B_D,
            Swizzle::SW_4KB_S,
            Swizzle::SW_4KB_D,
            Swizzle::SW_64KB_S,
            Swizzle::SW_64KB_D,
        ] {
            for n in [1, 2, 4, 8, 16] {
                let l = Layout::new(&Desc {
                    depth: 2,
                    ..desc(73, 39, 7, n, swizzle)
                })
                .unwrap();
                let n = n as usize;
                let tiled: Vec<_> = (0..l.size)
                    .map(|i| (i.wrapping_mul(0x9e37_79b9) >> 24) as u8)
                    .collect();
                let mut retiled = vec![0xbb; tiled.len()];
                let mut expected_tiled = retiled.clone();
                for slice in 0..l.slices {
                    for (mip, m) in l.mips.iter().enumerate() {
                        let mip = mip as u32;
                        let bytes = m.width as usize * n;
                        let pitch = bytes + 3;
                        // Keep padding between rows, with exactly the active
                        // bytes in the last row.
                        let len = (m.height as usize - 1) * pitch + bytes;
                        let mut linear = vec![0xcc; len];
                        let mut expected = linear.clone();
                        for y in 0..m.height {
                            for x in 0..m.width {
                                let src = l.offset(mip, x, y, slice).unwrap() as usize;
                                let dst = y as usize * pitch + x as usize * n;
                                expected[dst..][..n].copy_from_slice(&tiled[src..][..n]);
                                expected_tiled[src..][..n].copy_from_slice(&tiled[src..][..n]);
                            }
                        }
                        l.detile(&tiled, mip, slice, &mut linear, pitch, len)
                            .unwrap();
                        assert_eq!(linear, expected, "{swizzle:?} {n} mip {mip} slice {slice}");
                        l.tile(&mut retiled, mip, slice, &expected, pitch, len)
                            .unwrap();
                    }
                }
                assert_eq!(retiled, expected_tiled, "{swizzle:?} {n}");
            }
        }
    }

    /// Hand-checked: in a 64 KiB `D` block of 4-byte elements, x bits go to
    /// address bits 2, 3, 6, 9, 11, 13, 15 and y bits to 4, 5, 7, 8, 10, 12,
    /// 14; a 4 KiB `S` block of 16-byte elements is 16x16 with y first.
    #[test]
    fn hand_checked_addresses() {
        let l = Layout::new(&desc(128, 128, 1, 4, Swizzle::SW_64KB_D)).unwrap();
        assert_eq!(l.offset(0, 1, 0, 0), Ok(1 << 2));
        assert_eq!(l.offset(0, 4, 0, 0), Ok(1 << 6));
        assert_eq!(l.offset(0, 0, 4, 0), Ok(1 << 7));
        assert_eq!(l.offset(0, 0, 8, 0), Ok(1 << 8));
        assert_eq!(l.offset(0, 64, 64, 0), Ok((1 << 15) | (1 << 14)));
        let l = Layout::new(&desc(32, 32, 1, 16, Swizzle::SW_4KB_S)).unwrap();
        assert_eq!(l.block, [16, 16, 1]);
        assert_eq!(l.offset(0, 0, 1, 0), Ok(1 << 4));
        assert_eq!(l.offset(0, 1, 0, 0), Ok(1 << 6));
        // Blocks row by row: (16, 0) is the second block, (0, 16) the third.
        assert_eq!(l.offset(0, 16, 0, 0), Ok(4096));
        assert_eq!(l.offset(0, 0, 16, 0), Ok(8192));
    }

    /// A 256x256 BC7 chain in 64 KiB `D`: one tail block holding mips 1-8,
    /// then mip 0; mip 1 sits at x = 32 elements, 32 KiB into the tail.
    #[test]
    fn mip_tail_comes_first() {
        let l = Layout::new(&desc(64, 64, 9, 16, Swizzle::SW_64KB_D)).unwrap();
        assert_eq!(l.first_tail_mip, 1);
        assert_eq!(l.size, 2 * 65536);
        assert_eq!(l.mips[0].offset, 65536);
        assert_eq!(
            l.mips[1].tail,
            Some(Tail {
                offset: 32768,
                x: 32,
                y: 0
            })
        );
        assert_eq!(l.offset(1, 0, 0, 0), Ok(32768));
        // 4 KiB blocks hold fewer tail mips: 16x16 BC7 mips stay outside.
        let l = Layout::new(&desc(64, 64, 9, 16, Swizzle::SW_4KB_S)).unwrap();
        assert_eq!(l.first_tail_mip, 3);
        assert_eq!(l.mips[2].offset, 4096);
        assert_eq!(l.mips[1].offset, 8192);
        assert_eq!(l.mips[0].offset, 8192 + 16384);
    }

    /// The smaller mips lie first: they are read from the memory that holds
    /// them alone, as from the whole texture's.
    #[test]
    fn smaller_mips_need_only_the_start_of_the_texture() {
        // 1024x1024 BC1 (8-byte elements) in 4 KiB blocks: the tail (from
        // 64x64 on), then 128x128 in two blocks, 256x256 in eight.
        let l = Layout::new(&Desc { block: 4, ..desc(1024, 1024, 9, 8, Swizzle::SW_4KB_S) }).unwrap();
        assert_eq!(l.bytes_from(0), l.size);
        let needs: Vec<u64> = (0..9).map(|mip| l.bytes_from(mip)).collect();
        assert!(needs.windows(2).all(|w| w[0] >= w[1]), "{needs:?}");
        assert_eq!((l.bytes_from(4), l.bytes_from(8)), (4096, 4096));
        let tiled: Vec<u8> = (0..l.size).map(|i| ((i * 7) >> 3) as u8).collect();
        for mip in 1..9 {
            let m = l.mips[mip as usize];
            let pitch = m.width as usize * 8;
            let read = |tiled: &[u8]| {
                let mut linear = vec![0; pitch * m.height as usize];
                l.detile(tiled, mip, 0, &mut linear, pitch, pitch * m.height as usize).map(|()| linear)
            };
            let len = l.bytes_from(mip) as usize;
            assert_eq!(read(&tiled[..len]), read(&tiled));
            assert_eq!(read(&tiled[..len - 1]), Err(Error::TooSmall));
        }
        // Slices each hold their chain: the whole texture.
        let l = Layout::new(&Desc { depth: 2, block: 4, ..desc(1024, 1024, 9, 8, Swizzle::SW_4KB_S) }).unwrap();
        assert_eq!(l.bytes_from(4), l.size);
    }

    #[test]
    fn depth_stencil_is_two_planes() {
        let t = Texture::new(&TextureDesc {
            dimension: Dimension::Tex2d,
            width: 1920,
            height: 1080,
            depth_or_array: 1,
            mips: 1,
            format: 20,
            samples: 1,
            swizzle: Swizzle::SW_64KB_Z_X,
        })
        .unwrap();
        assert_eq!(t.planes.len(), 2);
        // 4-byte depth in 128x128 blocks, 1-byte stencil in 256x256 blocks.
        assert_eq!(t.planes[0].layout.size, 1920 * 1152 * 4);
        assert_eq!(t.planes[1].offset, t.planes[0].layout.size);
        assert_eq!(t.planes[1].layout.size, 2048 * 1280);
        assert!(!t.planes[0].layout.addressable());
    }

    #[test]
    fn texture_copies_reject_overflowing_pitches() {
        let layout = Layout::new(&desc(4, 2, 1, 4, Swizzle::LINEAR)).unwrap();
        let mut tiled = vec![0; layout.size as usize];
        let mut linear = [0; 32];
        assert_eq!(
            layout.detile(&tiled, 0, 0, &mut linear, usize::MAX, 0),
            Err(Error::TooSmall)
        );
        assert_eq!(
            layout.tile(&mut tiled, 0, 0, &linear, usize::MAX, 0),
            Err(Error::TooSmall)
        );
    }

    #[test]
    fn volume_copy_rejects_overflowing_depth_pitch() {
        let layout = Layout::new(&Desc {
            dimension: Dimension::Tex3d,
            depth: 3,
            ..desc(4, 2, 1, 4, Swizzle::LINEAR)
        })
        .unwrap();
        let tiled = vec![0; layout.size as usize];
        let mut linear = [0; 96];
        assert_eq!(
            layout.detile(&tiled, 0, 0, &mut linear, 16, usize::MAX),
            Err(Error::TooSmall)
        );
    }

    #[test]
    fn bad_descriptions_and_buffers_are_refused() {
        assert_eq!(
            Layout::new(&desc(0, 4, 1, 4, Swizzle::SW_4KB_S)),
            Err(Error::Invalid)
        );
        assert_eq!(
            Layout::new(&desc(4, 4, 1, 12, Swizzle::SW_4KB_S)),
            Err(Error::Invalid)
        );
        assert_eq!(
            Layout::new(&desc(4, 4, 1, 4, Swizzle(3))),
            Err(Error::Invalid)
        );
        let l = Layout::new(&desc(64, 64, 1, 4, Swizzle::SW_4KB_S)).unwrap();
        let mut out = vec![0; 64 * 64 * 4];
        assert_eq!(
            l.detile(&[0; 100], 0, 0, &mut out, 256, 0),
            Err(Error::TooSmall)
        );
        assert_eq!(l.offset(0, 64, 0, 0), Err(Error::Invalid));
    }

    /// Hand-checked by MiamiGame/XTP from addrlib's
    /// `GFX10_SW_64K_R_X_1xaa_RBPLUS_PATINFO` row for 32 pipes, 8 packers,
    /// 4-byte elements: address bits 8-15 are y4^x7^y7, z2^x4^y4,
    /// z1^y5^x6, z0^x5^y6, x6^x8^y8, x3, y3, y6^x7. Blocks are 128 x 128.
    #[test]
    fn hand_checked_xor_addresses() {
        let d = Desc { depth: 2, ..desc(512, 256, 1, 4, Swizzle::SW_64KB_R_X) };
        let l = Layout::for_gpu(&d, Pipes::SERIES_X, 0).unwrap();
        assert_eq!(l.block, [128, 128, 1]);
        assert_eq!(l.offset(0, 1, 0, 0), Ok(1 << 2));
        assert_eq!(l.offset(0, 0, 16, 0), Ok((1 << 8) | (1 << 9)));
        // x7 is the next block, and flips bits 8 and 15 inside it.
        assert_eq!(l.offset(0, 128, 0, 0), Ok(65536 | (1 << 8) | (1 << 15)));
        // y = 128: the row of blocks below (4 blocks a row); y7 flips bit 8.
        assert_eq!(l.offset(0, 0, 128, 0), Ok((4 * 65536) | (1 << 8)));
        // The array slice flips bit 11 (z0).
        assert_eq!(l.offset(0, 0, 0, 1), Ok(l.slice_size | (1 << 11)));
        // A base swizzle of pipe 1 flips bit 8 of every element.
        let l2 = Layout::for_gpu(&d, Pipes::SERIES_X, 1).unwrap();
        assert_eq!(l2.offset(0, 0, 16, 0), Ok(1 << 9));
        // 64 KiB blocks of 32 pipes have one bank bit: base swizzle bit 7
        // lands on address bit 15; bits above it are ignored.
        let l3 = Layout::for_gpu(&d, Pipes::SERIES_X, 0x180).unwrap();
        assert_eq!(l3.offset(0, 0, 0, 0), Ok(1 << 15));
        // `Layout::new` keeps the XOR modes without addressing.
        let n = Layout::new(&d).unwrap();
        assert_eq!(n.offset(0, 0, 0, 0), Err(Error::Unsupported));
    }

    /// In every XOR mode, on both consoles, each element of every mip lands
    /// on its own address inside the texture, `offset` agrees with the
    /// copies, and tile then detile gives the rows back (the ocean maps:
    /// 256x256 of 4 and 8 bytes).
    #[test]
    fn xor_modes_are_a_bijection_and_copies_round_trip() {
        for swizzle in [
            Swizzle::SW_64KB_S_T,
            Swizzle::SW_64KB_D_T,
            Swizzle::SW_4KB_S_X,
            Swizzle::SW_4KB_D_X,
            Swizzle::SW_64KB_Z_X,
            Swizzle::SW_64KB_S_X,
            Swizzle::SW_64KB_D_X,
            Swizzle::SW_64KB_R_X,
        ] {
            for (pipes, base) in [(Pipes::SERIES_X, 0), (Pipes::SERIES_S, 0x2d), (Pipes::SERIES_X, 0x1f3)] {
                for (w, h, bpe, mips) in [(256, 256, 4, 1), (256, 256, 8, 1), (100, 60, 4, 7), (33, 17, 1, 6)] {
                    let l = Layout::for_gpu(&desc(w, h, mips, bpe, swizzle), pipes, base).unwrap();
                    assert!(l.addressable(), "{swizzle:?}");
                    let n = bpe as usize;
                    let mut seen = vec![false; l.size as usize];
                    let mut tiled = vec![0u8; l.size as usize];
                    for mip in 0..mips {
                        let m = &l.mips[mip as usize];
                        let (mw, mh) = (m.width as usize, m.height as usize);
                        let linear: Vec<u8> = (0..mw * mh * n).map(|i| (i * 7 + mip as usize) as u8).collect();
                        l.tile(&mut tiled, mip, 0, &linear, mw * n, mw * mh * n).unwrap();
                        let mut back = vec![0u8; linear.len()];
                        l.detile(&tiled, mip, 0, &mut back, mw * n, mw * mh * n).unwrap();
                        assert_eq!(back, linear, "{swizzle:?} {w}x{h} mip {mip}");
                        for y in 0..mh as u32 {
                            for x in 0..mw as u32 {
                                let at = l.offset(mip, x, y, 0).unwrap() as usize;
                                assert!(at + n <= seen.len());
                                let want = &linear[(y as usize * mw + x as usize) * n..][..n];
                                assert_eq!(&tiled[at..at + n], want, "{swizzle:?} mip {mip} ({x},{y})");
                                assert!(!seen[at], "{swizzle:?} mip {mip} ({x},{y}) twice");
                                seen[at..at + n].fill(true);
                            }
                        }
                    }
                }
            }
        }
    }

    /// trustno1-coder/VIctory-NVIDIA PR #892/#932: 256x256, 4-byte, 1-mip
    /// `SW_64KB_R_X` ocean map tiled from padded linear rows (pitch 1040)
    /// matches XCL's golden FNV-1a 64 digest on both Series S and Series X.
    #[test]
    fn render_xor_water_matches_both_consoles_with_padded_rows() {
        let d = desc(256, 256, 1, 4, Swizzle::SW_64KB_R_X);
        let pitch = 1040usize;
        let mut linear = vec![0xfe_u8; 256 * pitch];
        for y in 0..256usize {
            for x in 0..256usize {
                let v = (y * 256 + x) as u32;
                linear[y * pitch + x * 4..][..4].copy_from_slice(&v.to_le_bytes());
            }
        }
        for (pipes, want_fnv) in [
            (Pipes::SERIES_S, 0xc0e9_4c4e_1b16_af25_u64),
            (Pipes::SERIES_X, 0x4952_7ce7_01b6_e325_u64),
        ] {
            let l = Layout::for_gpu(&d, pipes, 0).unwrap();
            let mut tiled = vec![0xbc_u8; l.size as usize];
            l.tile(&mut tiled, 0, 0, &linear, pitch, 256 * pitch).unwrap();
            let mut h = 0xcbf2_9ce4_8422_2325_u64;
            for &b in &tiled {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
            assert_eq!(h, want_fnv, "XCL SW_64KB_R_X digest mismatch for {pipes:?}");
            for y in 0..256u32 {
                for x in 0..256u32 {
                    let at = l.offset(0, x, y, 0).unwrap() as usize;
                    let got = u32::from_le_bytes(tiled[at..at + 4].try_into().unwrap());
                    assert_eq!(got, y * 256 + x);
                }
            }
            let mut back = vec![0xfe_u8; 256 * pitch];
            l.detile(&tiled, 0, 0, &mut back, pitch, 256 * pitch).unwrap();
            assert_eq!(back, linear);
        }
    }

    /// What lets copies repeat one row's runs on every row: the lowest
    /// address bit a row can flip (its y or slice bits, or the base swizzle
    /// from bit 8 up) is one no column flips.
    #[test]
    fn rows_flip_a_low_bit_of_their_own() {
        for p in patterns::PATTERNS.iter().filter(|p| p.swizzle.xor()) {
            let d = Desc {
                dimension: if p.thick { Dimension::Tex3d } else { Dimension::Tex2d },
                ..desc(1, 1, 1, 1 << p.element_log2, p.swizzle)
            };
            let l = Layout::for_gpu(&d, p.pipes.unwrap_or(Pipes::SERIES_X), u32::MAX).unwrap();
            let flips = l.flips.unwrap();
            let rows = flips[1..].as_flattened().iter().fold(l.xor, |a, &f| a | f);
            let columns = flips[0].iter().fold(0, |a, &f| a | f);
            assert_eq!(columns & (rows & rows.wrapping_neg()), 0, "{d:?} {:?}", p.pipes);
        }
    }

    /// addrlib has no `4KB_R_X` pattern: such a layout has a size only. The
    /// pipe configuration changes the XOR modes' addresses, not their sizes.
    #[test]
    fn xor_edge_cases() {
        let l = Layout::for_gpu(&desc(64, 64, 1, 4, Swizzle::SW_4KB_R_X), Pipes::SERIES_X, 0).unwrap();
        assert!(!l.addressable());
        let d = desc(256, 256, 1, 4, Swizzle::SW_64KB_R_X);
        let x = Layout::for_gpu(&d, Pipes::SERIES_X, 0).unwrap();
        let s = Layout::for_gpu(&d, Pipes::SERIES_S, 0).unwrap();
        assert_eq!((x.size, x.block), (s.size, s.block));
        assert_ne!(x.offset(0, 77, 91, 0), s.offset(0, 77, 91, 0));
    }

    #[test]
    fn shared_swizzle_offsets_are_reused_across_layouts() {
        for (kind, blocks) in [
            (0, &[8, 12, 16][..]),
            (1, &[8, 12, 16][..]),
            (2, &[12, 16][..]),
        ] {
            for &block in blocks {
                for element in 0..5 {
                    let shared = super::layout_pattern(kind, element, block);
                    let again = super::layout_pattern(kind, element, block);
                    let owned =
                        super::pattern(kind, element, block).map(|bits| super::spread(&bits));
                    assert_eq!(shared.as_ref(), &owned);
                    assert!(std::ptr::eq(shared.as_ref(), again.as_ref()));
                }
            }
        }
    }

    #[test]
    fn linear_multisampling_is_rejected_while_tiled_msaa_succeeds() {
        let linear = desc(64, 64, 1, 4, Swizzle::LINEAR);
        assert!(Layout::new(&linear).is_ok());
        for samples in [2, 4, 8] {
            let d = Desc { samples, ..linear };
            assert!(Layout::new(&d).is_err());
            assert!(
                Layout::new(&Desc {
                    swizzle: Swizzle::SW_64KB_R_X,
                    ..d
                })
                .is_ok()
            );
        }
    }

    #[test]
    fn overlapping_volume_slices_are_rejected_without_touching_buffers() {
        for swizzle in [Swizzle::LINEAR, Swizzle::SW_4KB_S] {
            let layout = Layout::new(&Desc {
                dimension: Dimension::Tex3d,
                depth: 2,
                ..desc(4, 2, 1, 4, swizzle)
            })
            .unwrap();
            let mut tiled = vec![0x42; layout.size as usize];
            let mut linear = [0x55; 72];
            for pitch in [0, 35] {
                assert!(layout.detile(&tiled, 0, 0, &mut linear, 20, pitch).is_err());
                assert!(layout.tile(&mut tiled, 0, 0, &linear, 20, pitch).is_err());
                assert_eq!(linear, [0x55; 72]);
                assert!(tiled.iter().all(|&v| v == 0x42));
            }
            assert!(layout.detile(&tiled, 0, 0, &mut linear, 20, 36).is_ok());
        }
    }

    #[test]
    fn texture_copies_reject_truncated_large_arrays_before_writing() {
        let layout = Layout::new(&Desc {
            depth: MAX_EXTENT,
            ..desc(256, 1024, 1, 1, Swizzle::LINEAR)
        })
        .unwrap();
        assert_eq!(layout.size, 1 << 32);
        let mut tiled = [0x5a; 256];
        let mut linear = vec![0xa5; 256 * 1024];
        assert_eq!(
            layout.detile(&tiled, 0, 0, &mut linear, 256, 0),
            Err(Error::TooSmall)
        );
        assert!(linear.iter().all(|&byte| byte == 0xa5));
        assert_eq!(
            layout.tile(&mut tiled, 0, 0, &linear, 256, 0),
            Err(Error::TooSmall)
        );
        assert_eq!(tiled, [0x5a; 256]);
    }

    #[test]
    fn copy_errors_precede_writes_in_both_directions() {
        use Error::{Invalid, TooSmall, Unsupported};

        let check = |l: &Layout, (mip, slice), (row, plane), (tiled_len, linear_len), error| {
            let mut tiled = vec![0x5a; tiled_len];
            let mut linear = vec![0xa5; linear_len];
            assert_eq!(
                l.detile(&tiled, mip, slice, &mut linear, row, plane),
                Err(error)
            );
            assert!(linear.iter().all(|&byte| byte == 0xa5));
            assert_eq!(
                l.tile(&mut tiled, mip, slice, &linear, row, plane),
                Err(error)
            );
            assert!(tiled.iter().all(|&byte| byte == 0x5a));
        };

        for swizzle in [
            Swizzle::LINEAR,
            Swizzle::SW_256B_S,
            Swizzle::SW_256B_D,
            Swizzle::SW_4KB_S,
            Swizzle::SW_4KB_D,
            Swizzle::SW_64KB_S,
            Swizzle::SW_64KB_D,
        ] {
            let l = Layout::new(&desc(64, 48, 3, 4, swizzle)).unwrap();
            let row = 64 * 4;
            let plane = 48 * row;
            let tiled = l.size as usize;
            check(&l, (0, 0), (row, plane), (tiled - 1, plane), TooSmall);
            check(&l, (0, 0), (row, plane), (tiled, plane - 1), TooSmall);
            check(&l, (0, 0), (row - 1, plane), (tiled, plane), TooSmall);
            check(&l, (0, 0), (usize::MAX, 0), (tiled, plane), TooSmall);
            check(&l, (3, 0), (row, plane), (tiled, plane), Invalid);
            check(&l, (0, 9), (row, plane), (tiled, plane), Invalid);
        }

        let l = Layout::new(&desc(64, 48, 1, 4, Swizzle::SW_4KB_R_X)).unwrap();
        let row = 64 * 4;
        let plane = 48 * row;
        let lengths = (l.size as usize, plane);
        check(&l, (0, 0), (row, plane), lengths, Unsupported);

        let l = Layout::new(&Desc {
            dimension: Dimension::Tex3d,
            depth: 4,
            ..desc(8, 6, 1, 4, Swizzle::SW_4KB_S)
        })
        .unwrap();
        let row = 8 * 4;
        let plane = 6 * row;
        let lengths = (l.size as usize, 4 * plane);
        check(&l, (0, 0), (row, plane - 1), lengths, TooSmall);
        check(&l, (0, 0), (row, usize::MAX), lengths, TooSmall);
        check(&l, (0, 1), (row, plane), lengths, Invalid);
    }

    #[allow(clippy::too_many_arguments)]
    fn plane(
        dimension: Dimension,
        width: u32,
        height: u32,
        depth: u32,
        mips: u32,
        element_bytes: u32,
        block: u32,
        swizzle: Swizzle,
    ) -> Desc {
        Desc { dimension, width, height, depth, mips, element_bytes, block, samples: 1, swizzle }
    }

    /// Each mip of each slice, tail mips included, has a sampled range over
    /// bytes its elements are stored at (found through `offset`, not through
    /// the mip offsets `sample_ranges` uses). (fxceless #559's test.)
    #[test]
    fn sample_ranges_cover_every_mip_of_every_slice() {
        use Dimension::*;
        let cases = [
            plane(Tex2d, 2048, 2048, 1, 12, 16, 4, Swizzle::SW_64KB_D),
            plane(Tex2d, 1024, 512, 1, 11, 4, 1, Swizzle::SW_64KB_S),
            plane(Tex2d, 512, 512, 6, 10, 8, 4, Swizzle::SW_64KB_D),
            plane(Tex2d, 300, 200, 1, 9, 4, 1, Swizzle::LINEAR),
            plane(Tex2d, 256, 256, 4, 9, 4, 1, Swizzle::SW_4KB_S),
            plane(Tex2d, 4096, 64, 1, 13, 2, 1, Swizzle::SW_64KB_D),
        ];
        for desc in cases {
            let l = Layout::new(&desc).unwrap();
            let ranges = l.sample_ranges(1024, 10_000);
            for z in 0..l.slices {
                for (i, m) in l.mips.iter().enumerate() {
                    let (w, h) = (m.width, m.height);
                    let xs: Vec<u32> = (0..w).step_by((w as usize / 16).max(1)).chain([w - 1]).collect();
                    let ys: Vec<u32> = (0..h).step_by((h as usize / 16).max(1)).chain([h - 1]).collect();
                    let (mut lo, mut hi) = (u64::MAX, 0);
                    for &y in &ys {
                        for &x in &xs {
                            let at = l.offset(i as u32, x, y, z).unwrap();
                            lo = lo.min(at);
                            hi = hi.max(at + u64::from(desc.element_bytes));
                        }
                    }
                    assert!(
                        ranges.iter().any(|&(at, n)| at < hi && at + n > lo),
                        "{desc:?}: mip {i} of slice {z} ({lo:#x}..{hi:#x}) has no range in {ranges:x?}"
                    );
                }
            }
        }
    }

    /// Ranges are in order, apart, inside the texture, at most `most` and at
    /// most `window` bytes each before joining, for every mode.
    #[test]
    fn sample_ranges_are_ordered_and_bounded() {
        use Dimension::*;
        let swizzles = [
            Swizzle::LINEAR,
            Swizzle::SW_4KB_S,
            Swizzle::SW_64KB_D,
            Swizzle::SW_64KB_S_X,
            Swizzle::SW_64KB_D_X,
            Swizzle::SW_64KB_R_X,
            Swizzle::SW_4KB_S_X,
        ];
        for swizzle in swizzles {
            for (dimension, w, h, depth, mips, bpe, block) in [
                (Tex2d, 4096, 4096, 1, 13, 16, 4),
                (Tex2d, 1000, 300, 64, 10, 4, 1),
                (Tex2d, 1, 1, 1, 1, 4, 1),
                (Tex2d, 64, 64, 6, 7, 8, 4),
            ] {
                let desc = plane(dimension, w, h, depth, mips, bpe, block, swizzle);
                let Ok(l) = Layout::new(&desc) else { continue };
                for (window, most) in [(1024u64, 32usize), (256, 4), (1 << 20, 1000)] {
                    let r = l.sample_ranges(window, most);
                    assert!(!r.is_empty() && r.len() <= most, "{desc:?}");
                    let bytes: u64 = r.iter().map(|x| x.1).sum();
                    assert!(bytes <= window * most as u64, "{desc:?}");
                    for pair in r.windows(2) {
                        assert!(pair[0].0 + pair[0].1 < pair[1].0, "{desc:?}: {r:x?}");
                    }
                    let last = r[r.len() - 1];
                    assert!(last.1 > 0 && last.0 + last.1 <= l.size, "{desc:?}");
                }
            }
        }
    }

    /// With more mips over all slices than ranges, the ranges spread over the
    /// slices instead of staying in the first ones.
    #[test]
    fn capped_sample_ranges_spread_over_the_slices() {
        let l = Layout::new(&plane(Dimension::Tex2d, 256, 256, 64, 9, 4, 1, Swizzle::SW_64KB_D)).unwrap();
        let r = l.sample_ranges(512, 16);
        let slices: Vec<u64> = r.iter().map(|&(at, _)| at / l.slice_size).collect();
        assert_eq!(slices.first(), Some(&0));
        assert!(*slices.last().unwrap() >= 56, "{slices:?}");
    }
}
