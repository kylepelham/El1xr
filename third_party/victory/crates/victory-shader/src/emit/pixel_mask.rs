//! Pixel-shader sample-mask lowering for console `OMSetSampleMaskX` (slot 142 / 0x470).
//!
//! Ported from ProjectLeonida/mandy `0807f9cb` (after trustno1-coder/VIctory-NVIDIA `0938dd9`,
//! GPL-3.0-or-later).

use super::super::shader::USER_PIXEL_MASK;
use super::{Attr, Bin, Cast, Input, Lower, RootType, SigElement, Val, Why, flags, pred};

/// The form of a pixel program for draws under the console's sample mask ([`with_pixel_mask`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PixelMask {
    /// The row of the input signature the program reads `SV_Position` from when its own
    /// signature has none: the row the stage before it writes the position in
    /// (`emit::position_row`); `None`, after the program's other rows. The host links a pixel
    /// program's position by its row, as any other input: in another row than the vertex or mesh
    /// program's, the pipeline is refused.
    pub position_row: Option<u32>,
}

thread_local! {
    /// The form pixel programs are translated in for draws under the console's sample mask
    /// ([`with_pixel_mask`]); `None`: the plain one.
    static PIXEL_MASK: std::cell::Cell<Option<PixelMask>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` (a translation, on this thread) with pixel programs made for draws under the
/// console's sample mask (`OMSetSampleMaskX`): at entry each pixel whose place in its 2x2 quad
/// has its bit clear in the dword the host sets ([`USER_PIXEL_MASK`]) is discarded, and the
/// program loses D3D12's early depth test, which would write the depth of the pixels it discards.
/// Other stages are left alone.
pub fn with_pixel_mask<R>(mask: PixelMask, f: impl FnOnce() -> R) -> R {
    struct Back(Option<PixelMask>);
    impl Drop for Back {
        fn drop(&mut self) {
            PIXEL_MASK.set(self.0);
        }
    }
    let _back = Back(PIXEL_MASK.replace(Some(mask)));
    f()
}

/// The active [`PixelMask`] form on this thread, if any.
pub(super) fn current() -> Option<PixelMask> {
    PIXEL_MASK.get()
}

impl<'a> Lower<'a> {
    /// The sample mask's test at entry ([`with_pixel_mask`]): the pixel's place in its 2x2 quad
    /// from `SV_Position` (an input the program is given when its signature lacks one, in the row
    /// `mask` names), its bit in the host's dword, and a discard where the bit is clear.
    pub(super) fn emit_pixel_mask(&mut self, mask: PixelMask) -> Result<(), Why> {
        self.s.flags &= !flags::EARLY_DEPTH;
        if !self.s.inputs.iter().any(|e| e.kind == 3) {
            let after = self
                .s
                .inputs
                .iter()
                .filter_map(|e| e.row)
                .map(|r| r + 1)
                .max()
                .unwrap_or(0);
            let row = mask.position_row.unwrap_or(after);
            if self.s.inputs.iter().any(|e| e.row == Some(row)) {
                return Err("the row of the position the sample mask reads is another input's");
            }
            // Centroid beside a conservative depth output, as `emit` makes a declared one.
            let interp = if self.s.outputs.iter().any(|e| matches!(e.kind, 18 | 19)) {
                5
            } else {
                4
            };
            self.s.inputs.push(SigElement {
                name: "SV_Position".into(),
                index: 0,
                kind: 3,
                comp: 9,
                interp,
                row: Some(row),
                col: 0,
                cols: 4,
                usage: 0,
                half: false,
            });
        }
        let entry = self.s.entry;
        let one = self.s.m.i32(1);
        let mut parity = [one; 2];
        for (c, bit) in parity.iter_mut().enumerate() {
            let Val::I32(bits) = self.input(Input::Position(c as u8)) else {
                return Err("the pixel's position for the sample mask");
            };
            let f = self.s.m.cast(entry, Cast::Bitcast, bits, self.s.t.f32);
            let i = self.s.m.cast(entry, Cast::FpToUi, f, self.s.t.i32);
            *bit = self.s.m.bin(entry, Bin::And, i, one);
        }
        let y = self.s.m.bin(entry, Bin::Shl, parity[1], one);
        let place = self.s.m.bin(entry, Bin::Or, parity[0], y);
        let mask = self.host_word(RootType::Other(USER_PIXEL_MASK), 0, 0);
        let kept = self.s.m.bin(entry, Bin::LShr, mask, place);
        let kept = self.s.m.bin(entry, Bin::And, kept, one);
        let zero = self.s.m.i32(0);
        let kill = self.s.m.cmp(entry, pred::EQ, kept, zero);
        self.s
            .op(entry, "discard", Attr::NoUnwind, self.s.t.void, 82, &[kill]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dxbc::{Container, FourCC};
    use crate::emit::{container, signature};
    use crate::emit::{emit, position_row, quad_pixels, quad_place};
    use crate::native::{HwStage, NativeProgram, PsInput, StageIo, Usage};
    use crate::{io, ir, resource, structure};

    #[test]
    fn quad_pixels_and_place_match_console_masks() {
        assert_eq!(quad_place(0.5, 0.5), 0);
        assert_eq!(quad_place(1.5, 0.5), 1);
        assert_eq!(quad_place(2.5, 1.5), 2);
        assert_eq!(quad_place(1919.5, 1079.5), 3);
        assert_eq!(quad_pixels(u64::MAX), None);
        assert_eq!(quad_pixels(0x0001_0001_0001_0001), None);
        assert_eq!(quad_pixels(0), Some(0));
        assert_eq!(quad_pixels(0x0000_0000_0000_ffff), Some(0b0001));
        assert_eq!(quad_pixels(0xffff_ffff_ffff_0000), Some(0b1110));
        assert_eq!(quad_pixels(0x0000_ffff_ffff_0000), Some(0b0110));
        assert_eq!(quad_pixels(0xffff_0000_0000_ffff), Some(0b1001));
        assert_eq!(quad_pixels(0xfffe_fffe_fffe_fffe), Some(0));
        for mask in [
            0x0000_ffff_ffff_0000u64,
            0x0000_0000_0000_ffff,
            0x0f0f_f0f0_00ff_ff00,
        ] {
            let (a, b) = (quad_pixels(mask).unwrap(), quad_pixels(!mask).unwrap());
            assert_eq!(a ^ b, 0xf, "{mask:#018x}");
        }
        let (a, b) = (
            quad_pixels(0x0000_ffff_ffff_0000).unwrap(),
            quad_pixels(0xffff_0000_0000_ffff).unwrap(),
        );
        for y in 0..4 {
            for x in 0..4 {
                let place = quad_place(x as f32 + 0.5, y as f32 + 0.5);
                assert_ne!(a >> place & 1, b >> place & 1, "({x}, {y})");
            }
        }
    }

    #[test]
    fn masked_pixel_program_adds_position_and_clears_early_depth() {
        let el = |name: &str, kind: u8, row: u32, interp: u8| SigElement {
            name: name.into(),
            index: 0,
            kind,
            comp: 9,
            interp,
            row: Some(row),
            col: 0,
            cols: 4,
            usage: 15,
            half: false,
        };
        let translate = |inputs: &[SigElement], input_addr: u32, mask: Option<PixelMask>| {
            let words = [
                0xC808_0000u32,
                0xC809_0001,
                0xF800_180F,
                0x0202_0202,
                0xBF81_0000,
            ];
            let native = NativeProgram {
                stage: HwStage::Ps,
                wave64: false,
                vgprs: 4,
                layout: vec![],
                used: vec![],
                io: StageIo::Ps {
                    inputs: vec![PsInput {
                        usage: Usage::Generic,
                        row: 0,
                        mask: 0b1111,
                        attr: 0,
                        flat: false,
                        fp16: false,
                        pack2: false,
                        row2: 0,
                    }],
                    input_addr,
                    // DEPTH_BEFORE_SHADER (bit 12) set: plain keeps EARLY_DEPTH, masked drops it.
                    db_shader_control: 0x1000,
                    patches: vec![],
                },
                code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
            };
            let isg1 = container::signature(inputs, true);
            let osg1 = container::signature(&[el("SV_Target", 16, 0, 0)], false);
            let bytes = crate::dxbc::build(&[(FourCC::ISG1, &isg1), (FourCC::OSG1, &osg1)]);
            let c = Container::parse(&bytes).unwrap();
            let p = ir::build(&native.patched_code(), native.wave64, native.vgprs).unwrap();
            let st = structure::structure(&p).unwrap();
            let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
            let io = io::raise(&p, &native).unwrap();
            let run = || emit(&c, &native, &p, &st, &io, &res);
            let ps = match mask {
                Some(m) => with_pixel_mask(m, run),
                None => run(),
            };
            assert!(current().is_none(), "thread-local mask choice restores");
            ps
        };

        let attr = el("TEXCOORD", 0, 0, 2);
        let pos = el("SV_Position", 3, 1, 4);
        let without = (vec![attr.clone()], 1 << 1);
        let with = (vec![attr.clone(), pos], (1 << 1) | (1 << 8) | (1 << 9));

        // Colliding row is refused.
        assert!(
            translate(
                &without.0,
                without.1,
                Some(PixelMask {
                    position_row: Some(0)
                })
            )
            .is_err()
        );

        for ((inputs, addr), asked, read) in [
            (&without, None, 1),
            (&without, Some(3), 3),
            (&with, None, 1),
            (&with, Some(3), 1),
        ] {
            let plain = translate(inputs, *addr, None).unwrap();
            assert!(
                plain
                    .user_data
                    .iter()
                    .all(|u| u.root != RootType::Other(USER_PIXEL_MASK))
            );
            let masked = translate(
                inputs,
                *addr,
                Some(PixelMask {
                    position_row: asked,
                }),
            )
            .unwrap();
            let words: Vec<_> = masked
                .user_data
                .iter()
                .filter(|u| u.root == RootType::Other(USER_PIXEL_MASK))
                .collect();
            assert_eq!(words.len(), 1);
            assert_eq!((words[0].slot, words[0].dword), (0, 0));
            assert!(masked.user_data_dwords() > words[0].index);
            let out = Container::parse(&masked.dxil).unwrap();
            let sig = signature(out.part(FourCC::ISG1).unwrap().data).unwrap();
            let positions: Vec<_> = sig.iter().filter(|e| e.kind == 3).collect();
            assert_eq!(positions.len(), 1);
            assert_eq!(positions[0].row, Some(read));
            assert_ne!(masked.dxil, plain.dxil);
            // Output signature has no SV_Position, so position_row returns None on PS DXIL.
            assert_eq!(position_row(&masked.dxil), None);
            // Validate with dxil.dll when present.
            #[cfg(windows)]
            if let Some(path) = crate::emit::validator::Validator::default_path()
                && let Ok(mut v) = crate::emit::validator::Validator::load(Some(&path))
            {
                v.validate(&mut masked.dxil.clone()).unwrap();
            }
        }
    }
}
