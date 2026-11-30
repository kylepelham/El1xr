//! (hotswap #457) The translator as a DLL a running title loads anew (`victory-shader-hot`,
//! victory-gpu's `hot_code`, `VICTORY_HOT_CODE`): the narrow C ABI between the two.
//!
//! In: a console shader container and [`Options`] (the host facts the device gave, the
//! per-container choices the shader cache made, the hot switch values), as bytes. Out: the
//! translation in the shader cache's own encoding ([`wire`]) or an error message, in an [`Out`]
//! the DLL made and frees ([`free`]). Both sides are this module compiled at different times:
//! [`ABI`] names the layout of [`Options`] and [`wire`], and changes with either.

use std::sync::Arc;

use super::{HostShader, PixelMask};
use crate::ShaderError;
use crate::hot::Overlay;

/// The layout of [`Options`] and [`wire`]: a DLL of another one is not loaded.
pub const ABI: u32 = 1;

/// The exports a hot translator DLL has (`victory-shader-hot`).
pub const EXPORT_ABI: &str = "victory_hot_abi";
pub const EXPORT_FINGERPRINT: &str = "victory_hot_fingerprint";
pub const EXPORT_TRANSLATE: &str = "victory_hot_translate";
pub const EXPORT_FREE: &str = "victory_hot_free";

/// `extern "C" fn() -> u32`: [`ABI`].
pub type AbiFn = unsafe extern "C" fn() -> u32;
/// `(options, options_len, out) -> 0`: the translator's fingerprint under the options' facts and
/// overlay ([`super::translation_fingerprint`]).
pub type FingerprintFn = unsafe extern "C" fn(*const u8, usize, *mut Out) -> i32;
/// `(container, len, options, options_len, out) -> 0 | 1`: 0 and the [`wire`] encoding, or 1 and
/// the error message.
pub type TranslateFn = unsafe extern "C" fn(*const u8, usize, *const u8, usize, *mut Out) -> i32;
/// Frees what an export put in an [`Out`].
pub type FreeFn = unsafe extern "C" fn(*mut Out);

/// Bytes made on the DLL's side of the boundary, handed back to it to free.
#[repr(C)]
pub struct Out {
    pub ptr: *mut u8,
    pub len: usize,
    pub cap: usize,
}

impl Out {
    pub const EMPTY: Out = Out {
        ptr: std::ptr::null_mut(),
        len: 0,
        cap: 0,
    };

    /// `bytes` handed over (freed by [`free`]).
    pub fn from_vec(bytes: Vec<u8>) -> Out {
        let mut bytes = std::mem::ManuallyDrop::new(bytes);
        Out {
            ptr: bytes.as_mut_ptr(),
            len: bytes.len(),
            cap: bytes.capacity(),
        }
    }

    /// The bytes, copied.
    ///
    /// # Safety
    /// `self` was filled by an export (or is empty).
    pub unsafe fn to_vec(&self) -> Vec<u8> {
        if self.ptr.is_null() {
            return Vec::new();
        }
        // SAFETY: an export filled it from a live Vec of `len` bytes.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }.to_vec()
    }
}

/// The DLL's side of [`EXPORT_FREE`].
///
/// # Safety
/// `out` was filled by [`Out::from_vec`] in this same module (the same allocator).
pub unsafe fn free(out: *mut Out) {
    // SAFETY: the caller's.
    let Some(out) = (unsafe { out.as_mut() }) else {
        return;
    };
    if !out.ptr.is_null() {
        // SAFETY: made by `Out::from_vec` from this Vec's parts.
        drop(unsafe { Vec::from_raw_parts(out.ptr, out.len, out.cap) });
    }
    *out = Out::EMPTY;
}

/// The host facts translations depend on (part of the fingerprint): set by the host in its own
/// copy of this crate, so passed to the DLL's with each call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub host_max_wave: u32,
    pub view_heap_limit: u32,
    pub title_view_limit: u32,
    pub title_remap_full: bool,
    pub title_fault_slot: u32,
    pub title_remap_len: u32,
}

impl Facts {
    /// This copy's facts now.
    pub fn now() -> Facts {
        Facts {
            host_max_wave: super::lower::host_max_wave(),
            view_heap_limit: super::view_heap_limit(),
            title_view_limit: super::title_view_limit(),
            title_remap_full: super::title_remap_full(),
            title_fault_slot: super::title_fault_slot(),
            title_remap_len: super::title_remap_len(),
        }
    }

    /// Makes them this copy's (they are the same for every call from one host).
    fn apply(&self) {
        if *self == Facts::now() {
            return;
        }
        super::set_host_max_wave(self.host_max_wave);
        super::set_view_heap_limit(self.view_heap_limit);
        super::set_title_view_limit(self.title_view_limit);
        super::set_title_remap_full(self.title_remap_full);
        super::set_title_fault_slot(self.title_fault_slot);
        super::set_title_remap_len(self.title_remap_len);
    }
}

/// What a translation takes besides the container: what the host's shader cache chose for it
/// (victory-gpu `shader_cache::host_shader_as`, each a `with_*` of this crate) and the hot switch
/// values.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub facts: Facts,
    /// `with_uniform_strict`.
    pub strict: bool,
    /// `without_lane_mask_wide` (a `VICTORY_WAVE_PAIRS_ONLY` container).
    pub pairs: bool,
    /// `with_wave_pairs_vt`.
    pub vt: bool,
    /// `with_rays_missed`.
    pub misses: bool,
    /// `with_pixel_mask`.
    pub mask: Option<PixelMask>,
    /// `crate::hot::with`: the hot switch values (empty: the launch values).
    pub overlay: Vec<(String, Option<String>)>,
}

impl Options {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
        word(&mut out, ABI);
        let f = &self.facts;
        for v in [
            f.host_max_wave,
            f.view_heap_limit,
            f.title_view_limit,
            u32::from(f.title_remap_full),
            f.title_fault_slot,
            f.title_remap_len,
        ] {
            word(&mut out, v);
        }
        let flags = u32::from(self.strict)
            | u32::from(self.pairs) << 1
            | u32::from(self.vt) << 2
            | u32::from(self.misses) << 3
            | u32::from(self.mask.is_some()) << 4;
        word(&mut out, flags);
        word(
            &mut out,
            self.mask.and_then(|m| m.position_row).unwrap_or(u32::MAX),
        );
        word(&mut out, self.overlay.len() as u32);
        let text = |out: &mut Vec<u8>, s: &str| {
            word(out, s.len() as u32);
            out.extend(s.as_bytes());
        };
        for (name, value) in &self.overlay {
            text(&mut out, name);
            match value {
                Some(v) => {
                    word(&mut out, 1);
                    text(&mut out, v);
                }
                None => word(&mut out, 0),
            }
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Options> {
        let mut r = wire::Reader(bytes);
        if r.word()? != ABI {
            return None;
        }
        let facts = Facts {
            host_max_wave: r.word()?,
            view_heap_limit: r.word()?,
            title_view_limit: r.word()?,
            title_remap_full: r.word()? != 0,
            title_fault_slot: r.word()?,
            title_remap_len: r.word()?,
        };
        let flags = r.word()?;
        let row = r.word()?;
        let mask = (flags & 16 != 0).then_some(PixelMask {
            position_row: (row != u32::MAX).then_some(row),
        });
        let n = r.word()? as usize;
        let mut overlay = Vec::with_capacity(n.min(64));
        for _ in 0..n {
            let name = r.text()?;
            let value = match r.word()? {
                0 => None,
                _ => Some(r.text()?),
            };
            overlay.push((name, value));
        }
        r.0.is_empty().then_some(Options {
            facts,
            strict: flags & 1 != 0,
            pairs: flags & 2 != 0,
            vt: flags & 4 != 0,
            misses: flags & 8 != 0,
            mask,
            overlay,
        })
    }

    fn overlay(&self) -> Option<Arc<Overlay>> {
        (!self.overlay.is_empty()).then(|| Arc::new(Overlay::new(self.overlay.clone())))
    }
}

/// The translation of `container` under `options`, as the host's shader cache makes it (the
/// `VICTORY_WAVE_WIDE`/`VICTORY_WAVE_PAIRS` overrides of a listed container are the process
/// environment's, which the host sets around the call).
pub fn translate_as(container: &[u8], options: &Options) -> Result<HostShader, ShaderError> {
    options.facts.apply();
    let overlay = options.overlay();
    let run = || {
        crate::hot::with(overlay.as_ref(), || {
            super::with_uniform_strict(options.strict, || match options.mask {
                Some(mask) => super::with_pixel_mask(mask, || super::translate(container)),
                None => super::translate(container),
            })
        })
    };
    let paired = || {
        if options.vt {
            let r = super::with_wave_pairs_vt(true, run);
            let _ = super::take_wave_pairs_vt();
            r
        } else {
            run()
        }
    };
    super::with_rays_missed(options.misses, || {
        if options.pairs {
            super::without_lane_mask_wide(paired)
        } else {
            paired()
        }
    })
}

/// The translator's fingerprint under `options`' facts and overlay.
pub fn fingerprint_as(options: &Options) -> Vec<u8> {
    options.facts.apply();
    crate::hot::with(options.overlay().as_ref(), super::translation_fingerprint)
}

/// [`EXPORT_TRANSLATE`]'s body: 0 and the [`wire`] encoding, or 1 and the message.
pub fn export_translate(container: &[u8], options: &[u8]) -> (i32, Vec<u8>) {
    let Some(options) = Options::decode(options) else {
        return (
            1,
            format!("hot translator: options of another ABI (this DLL: {ABI})").into_bytes(),
        );
    };
    match translate_as(container, &options) {
        Ok(shader) => (0, wire::encode(&shader)),
        Err(e) => (1, e.to_string().into_bytes()),
    }
}

/// [`EXPORT_FINGERPRINT`]'s body.
pub fn export_fingerprint(options: &[u8]) -> (i32, Vec<u8>) {
    match Options::decode(options) {
        Some(options) => (0, fingerprint_as(&options)),
        None => (1, Vec::new()),
    }
}

/// The shader cache's encoding of a [`HostShader`] (victory-gpu `shader_cache`, entries on disk),
/// also what the hot translator DLL hands back.
pub mod wire {
    use crate::emit::{HostShader, StaticSampler, UserData};
    use crate::resource::RootIndexedView;
    use crate::{HwStage, RootType};

    const MAGIC: &[u8; 4] = b"VSH1";
    const STAGES: [HwStage; 8] = [
        HwStage::Ls,
        HwStage::Hs,
        HwStage::Es,
        HwStage::Gs,
        HwStage::Vs,
        HwStage::Ps,
        HwStage::Ms,
        HwStage::Cs,
    ];

    fn root_code(r: RootType) -> u32 {
        match r {
            RootType::Constants => 0,
            RootType::Descriptor => 1,
            RootType::Table => 2,
            RootType::ImmediateSampler => 3,
            RootType::ResourceHeap => 4,
            RootType::SamplerHeap => 5,
            RootType::Other(x) => 6 + x,
        }
    }

    fn root_type(code: u32) -> RootType {
        match code {
            0 => RootType::Constants,
            1 => RootType::Descriptor,
            2 => RootType::Table,
            3 => RootType::ImmediateSampler,
            4 => RootType::ResourceHeap,
            5 => RootType::SamplerHeap,
            x => RootType::Other(x - 6),
        }
    }

    /// Little-endian words and length-prefixed lists.
    pub fn encode(s: &HostShader) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
        let stage = STAGES.iter().position(|&x| x == s.stage).unwrap_or(0) as u32;
        word(&mut out, stage);
        word(&mut out, s.dxil.len() as u32);
        out.extend(&s.dxil);
        word(&mut out, s.user_data.len() as u32);
        for u in &s.user_data {
            for v in [u.index, u32::from(u.slot), root_code(u.root), u.dword] {
                word(&mut out, v);
            }
        }
        word(&mut out, s.samplers.len() as u32);
        for sampler in &s.samplers {
            for &v in sampler {
                word(&mut out, v);
            }
        }
        word(&mut out, s.static_samplers.len() as u32);
        for t in &s.static_samplers {
            let [u, v, w] = t.address;
            let words = [
                t.filter,
                u,
                v,
                w,
                t.mip_lod_bias.to_bits(),
                t.max_anisotropy,
                t.comparison,
                t.border,
                t.min_lod.to_bits(),
                t.max_lod.to_bits(),
            ];
            for v in words {
                word(&mut out, v);
            }
        }
        for slots in [&s.root_cbvs, &s.root_srvs, &s.root_uavs] {
            word(&mut out, slots.len() as u32);
            out.extend(slots);
        }
        word(&mut out, s.root_indexed_views.len() as u32);
        for view in &s.root_indexed_views {
            for value in [
                u32::from(view.table_slot),
                u32::from(view.constant_slot),
                view.constant_dword,
                view.byte_offset,
                u32::from(view.shift),
            ] {
                word(&mut out, value);
            }
        }
        word(&mut out, s.half_views.len() as u32);
        for &(slot, dword) in &s.half_views {
            word(&mut out, u32::from(slot));
            word(&mut out, dword);
        }
        word(&mut out, s.table_address_srvs.len() as u32);
        for &(slot, dword) in &s.table_address_srvs {
            word(&mut out, u32::from(slot));
            word(&mut out, dword);
        }
        word(&mut out, s.table_address_places.len() as u32);
        for &(slot, dword) in &s.table_address_places {
            word(&mut out, u32::from(slot));
            word(&mut out, dword);
        }
        out
    }

    pub(super) struct Reader<'a>(pub(super) &'a [u8]);

    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, rest) = self.0.split_at_checked(n)?;
            self.0 = rest;
            Some(head)
        }
        pub(super) fn word(&mut self) -> Option<u32> {
            Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
        }
        fn list(&mut self) -> Option<Vec<u8>> {
            let n = self.word()? as usize;
            Some(self.take(n)?.to_vec())
        }
        pub(super) fn text(&mut self) -> Option<String> {
            String::from_utf8(self.list()?).ok()
        }
    }

    pub fn decode(bytes: &[u8]) -> Option<HostShader> {
        let mut r = Reader(bytes);
        if r.take(4)? != MAGIC {
            return None;
        }
        let stage = *STAGES.get(r.word()? as usize)?;
        let dxil = r.list()?;
        let n = r.word()? as usize;
        let mut user_data = Vec::with_capacity(n.min(256));
        for _ in 0..n {
            user_data.push(UserData {
                index: r.word()?,
                slot: u8::try_from(r.word()?).ok()?,
                root: root_type(r.word()?),
                dword: r.word()?,
            });
        }
        let n = r.word()? as usize;
        let mut samplers = Vec::with_capacity(n.min(256));
        for _ in 0..n {
            samplers.push([r.word()?, r.word()?, r.word()?, r.word()?]);
        }
        let n = r.word()? as usize;
        let mut static_samplers = Vec::with_capacity(n.min(256));
        for _ in 0..n {
            static_samplers.push(StaticSampler {
                filter: r.word()?,
                address: [r.word()?, r.word()?, r.word()?],
                mip_lod_bias: f32::from_bits(r.word()?),
                max_anisotropy: r.word()?,
                comparison: r.word()?,
                border: r.word()?,
                min_lod: f32::from_bits(r.word()?),
                max_lod: f32::from_bits(r.word()?),
            });
        }
        let root_cbvs = r.list()?;
        let root_srvs = r.list()?;
        let root_uavs = r.list()?;
        let n = r.word()? as usize;
        let mut root_indexed_views = Vec::with_capacity(n.min(256));
        for _ in 0..n {
            root_indexed_views.push(RootIndexedView {
                table_slot: u8::try_from(r.word()?).ok()?,
                constant_slot: u8::try_from(r.word()?).ok()?,
                constant_dword: r.word()?,
                byte_offset: r.word()?,
                shift: u8::try_from(r.word()?).ok().filter(|&s| s < 32)?,
            });
        }
        let n = r.word()? as usize;
        let mut half_views = Vec::with_capacity(n.min(256));
        for _ in 0..n {
            half_views.push((u8::try_from(r.word()?).ok()?, r.word()?));
        }
        let n = r.word()? as usize;
        let mut table_address_srvs = Vec::with_capacity(n.min(256));
        for _ in 0..n {
            table_address_srvs.push((u8::try_from(r.word()?).ok()?, r.word()?));
        }
        let n = r.word()? as usize;
        let mut table_address_places = Vec::with_capacity(n.min(256));
        for _ in 0..n {
            table_address_places.push((u8::try_from(r.word()?).ok()?, r.word()?));
        }
        r.0.is_empty().then_some(HostShader {
            stage,
            dxil,
            user_data,
            samplers,
            static_samplers,
            root_cbvs,
            root_srvs,
            root_uavs,
            root_indexed_views,
            half_views,
            table_address_srvs,
            table_address_places,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_round_trip_and_refuse_another_abi() {
        let options = Options {
            facts: Facts {
                host_max_wave: 32,
                view_heap_limit: 999_999,
                title_view_limit: 7,
                title_remap_full: true,
                title_fault_slot: 3,
                title_remap_len: 5,
            },
            strict: true,
            pairs: false,
            vt: true,
            misses: true,
            mask: Some(PixelMask {
                position_row: Some(2),
            }),
            overlay: vec![
                ("VICTORY_WAVE_COLLAPSE".into(), Some("1".into())),
                ("VICTORY_SELECT_ARMS".into(), None),
            ],
        };
        let bytes = options.encode();
        assert_eq!(Options::decode(&bytes), Some(options.clone()));
        let none = Options {
            mask: Some(PixelMask { position_row: None }),
            ..Options::default()
        };
        assert_eq!(Options::decode(&none.encode()), Some(none));
        let mut other = bytes.clone();
        other[0] ^= 0xff;
        assert_eq!(Options::decode(&other), None);
        assert_eq!(Options::decode(&bytes[..bytes.len() - 1]), None);
    }

    #[test]
    fn an_out_hands_its_bytes_back_and_frees_once() {
        let mut out = Out::from_vec(b"translated".to_vec());
        // SAFETY: made by from_vec just above.
        assert_eq!(unsafe { out.to_vec() }, b"translated");
        // SAFETY: as above; a second free sees it empty.
        unsafe {
            free(&mut out);
            free(&mut out);
            assert!(out.to_vec().is_empty());
        }
        let (code, message) = export_translate(b"not a container", &[0, 0, 0, 0]);
        assert_eq!(code, 1);
        assert!(String::from_utf8(message).unwrap().contains("another ABI"));
    }

    #[test]
    fn the_fingerprint_under_the_launch_facts_is_the_launch_fingerprint() {
        let options = Options {
            facts: Facts::now(),
            ..Options::default()
        };
        assert_eq!(
            fingerprint_as(&options),
            super::super::translation_fingerprint()
        );
        let (code, bytes) = export_fingerprint(&options.encode());
        assert_eq!(code, 0);
        assert_eq!(bytes, super::super::translation_fingerprint());
    }
}
