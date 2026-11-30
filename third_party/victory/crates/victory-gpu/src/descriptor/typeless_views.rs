//! (El1xr) Complete output (RTV/DSV) and inherited-format (`DXGI_FORMAT_UNKNOWN`) views on
//! textures whose host copy is typeless (#273).
//!
//! `resource.rs` converts shader-readable depth textures (`D32_FLOAT`, `D16_UNORM`,
//! `D24_UNORM_S8_UINT`, `D32_FLOAT_S8X24_UINT`) and sRGB UAV textures to typeless host formats
//! so both output and shader/UAV views can alias them. D3D12 forbids null view descriptions and
//! `DXGI_FORMAT_UNKNOWN (0)` on typeless resources.
//!
//! `VICTORY_TYPELESS_VIEW_DESC=1` (restart) fixes three gaps on those typeless host copies:
//! 1. Null RTV/DSV descriptions (`described == 0`) derive the host texture's real view dimension
//!    and slice/depth count (`TEXTURE1D`, `TEXTURE1DARRAY`, `TEXTURE2D`, `TEXTURE2DARRAY`,
//!    `TEXTURE2DMS`, `TEXTURE2DMSARRAY`, `TEXTURE3D`) instead of hardcoding single-slice
//!    `TEXTURE2D`.
//! 2. Explicit RTV/DSV descriptions with `Format == DXGI_FORMAT_UNKNOWN (0)` inherit the
//!    title's concrete format from [`crate::resource::view_format`] instead of passing `0`.
//! 3. Explicit SRV/UAV descriptions with `Format == DXGI_FORMAT_UNKNOWN (0)` inherit the
//!    readable format of [`crate::resource::view_format`] (depth/stencil plane format for depth
//!    textures; linear twin for sRGB UAVs) before `fits()` instead of being rejected as null.

use std::sync::Mutex;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::object::This;

/// `VICTORY_TYPELESS_VIEW_DESC=1`.
pub(crate) fn on() -> bool {
    static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_TYPELESS_VIEW_DESC");
    let on = ON.get_bool();
    if on {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::info!(
                "VICTORY_TYPELESS_VIEW_DESC: completing typeless RTV/DSV dimensions and Format=0 views"
            )
        });
    }
    on
}

/// Unique `(kind, dim, own, host, resolved, slices, samples)` logged once.
type NoteKey = (&'static str, u32, u32, u32, u32, u32, u32);
static SEEN: Mutex<Vec<NoteKey>> = Mutex::new(Vec::new());

fn note(
    kind: &'static str,
    dim: u32,
    own: u32,
    host: u32,
    resolved: u32,
    slices: u32,
    samples: u32,
) {
    let key = (kind, dim, own, host, resolved, slices, samples);
    {
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        if seen.len() >= 64 || seen.contains(&key) {
            return;
        }
        seen.push(key);
    }
    tracing::info!(
        kind,
        dim,
        own_format = own,
        host_format = host,
        resolved_format = resolved,
        slices,
        samples,
        "typeless view desc: completed view on typeless host texture"
    );
}

fn is_typeless(format: u32) -> bool {
    let fam = crate::resource::family(format);
    fam == format && crate::resource::family(format + 1) == format
}

/// Readable shader/UAV format for a title texture created with concrete format `own`,
/// viewed on `plane` (0 for depth/colour, 1 for stencil).
pub(crate) fn readable_format(own: u32, plane: u32, unordered: bool) -> u32 {
    match (own, plane) {
        (20, 1) => 22, // X32_TYPELESS_G8X24_UINT
        (45, 1) => 47, // X24_TYPELESS_G8_UINT
        (20, _) => 21, // R32_FLOAT_X8X24_TYPELESS
        (40, _) => 41, // R32_FLOAT
        (45, _) => 46, // R24_UNORM_X8_TYPELESS
        (55, _) => 56, // R16_UNORM
        (f, _) if unordered => crate::resource::SRGB
            .iter()
            .find(|&&(srgb, _)| srgb == f)
            .map_or(f, |&(_, linear)| linear),
        (f, _) => f,
    }
}

/// Whole-resource RTV matching D3D12's default null-`pDesc` behaviour for `d` in `format`.
pub(crate) fn whole_rtv(d: &D3D12_RESOURCE_DESC, format: u32) -> D3D12_RENDER_TARGET_VIEW_DESC {
    let mut v = D3D12_RENDER_TARGET_VIEW_DESC {
        Format: DXGI_FORMAT(format as i32),
        ..Default::default()
    };
    let slices = u32::from(d.DepthOrArraySize).max(1);
    match (d.Dimension, slices > 1, d.SampleDesc.Count > 1) {
        (D3D12_RESOURCE_DIMENSION_TEXTURE1D, false, _) => {
            v.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE1D;
            v.Anonymous.Texture1D = D3D12_TEX1D_RTV { MipSlice: 0 };
        }
        (D3D12_RESOURCE_DIMENSION_TEXTURE1D, true, _) => {
            v.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE1DARRAY;
            v.Anonymous.Texture1DArray = D3D12_TEX1D_ARRAY_RTV {
                MipSlice: 0,
                FirstArraySlice: 0,
                ArraySize: slices,
            };
        }
        (D3D12_RESOURCE_DIMENSION_TEXTURE3D, ..) => {
            v.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE3D;
            v.Anonymous.Texture3D = D3D12_TEX3D_RTV {
                MipSlice: 0,
                FirstWSlice: 0,
                WSize: slices,
            };
        }
        (_, false, true) => {
            v.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE2DMS;
        }
        (_, true, true) => {
            v.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE2DMSARRAY;
            v.Anonymous.Texture2DMSArray = D3D12_TEX2DMS_ARRAY_RTV {
                FirstArraySlice: 0,
                ArraySize: slices,
            };
        }
        (_, false, false) => {
            v.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE2D;
            v.Anonymous.Texture2D = D3D12_TEX2D_RTV {
                MipSlice: 0,
                PlaneSlice: 0,
            };
        }
        (_, true, false) => {
            v.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE2DARRAY;
            v.Anonymous.Texture2DArray = D3D12_TEX2D_ARRAY_RTV {
                MipSlice: 0,
                FirstArraySlice: 0,
                ArraySize: slices,
                PlaneSlice: 0,
            };
        }
    }
    v
}

/// Whole-resource DSV matching D3D12's default null-`pDesc` behaviour for `d` in `format`.
pub(crate) fn whole_dsv(d: &D3D12_RESOURCE_DESC, format: u32) -> D3D12_DEPTH_STENCIL_VIEW_DESC {
    let mut v = D3D12_DEPTH_STENCIL_VIEW_DESC {
        Format: DXGI_FORMAT(format as i32),
        Flags: D3D12_DSV_FLAG_NONE,
        ..Default::default()
    };
    let slices = u32::from(d.DepthOrArraySize).max(1);
    match (d.Dimension, slices > 1, d.SampleDesc.Count > 1) {
        (D3D12_RESOURCE_DIMENSION_TEXTURE1D, false, _) => {
            v.ViewDimension = D3D12_DSV_DIMENSION_TEXTURE1D;
            v.Anonymous.Texture1D = D3D12_TEX1D_DSV { MipSlice: 0 };
        }
        (D3D12_RESOURCE_DIMENSION_TEXTURE1D, true, _) => {
            v.ViewDimension = D3D12_DSV_DIMENSION_TEXTURE1DARRAY;
            v.Anonymous.Texture1DArray = D3D12_TEX1D_ARRAY_DSV {
                MipSlice: 0,
                FirstArraySlice: 0,
                ArraySize: slices,
            };
        }
        (_, false, true) => {
            v.ViewDimension = D3D12_DSV_DIMENSION_TEXTURE2DMS;
        }
        (_, true, true) => {
            v.ViewDimension = D3D12_DSV_DIMENSION_TEXTURE2DMSARRAY;
            v.Anonymous.Texture2DMSArray = D3D12_TEX2DMS_ARRAY_DSV {
                FirstArraySlice: 0,
                ArraySize: slices,
            };
        }
        (_, false, false) => {
            v.ViewDimension = D3D12_DSV_DIMENSION_TEXTURE2D;
            v.Anonymous.Texture2D = D3D12_TEX2D_DSV { MipSlice: 0 };
        }
        (_, true, false) => {
            v.ViewDimension = D3D12_DSV_DIMENSION_TEXTURE2DARRAY;
            v.Anonymous.Texture2DArray = D3D12_TEX2D_ARRAY_DSV {
                MipSlice: 0,
                FirstArraySlice: 0,
                ArraySize: slices,
            };
        }
    }
    v
}

fn is_plain_2d(d: &D3D12_RESOURCE_DESC) -> bool {
    d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && d.DepthOrArraySize <= 1
        && d.SampleDesc.Count <= 1
}

/// Complete host RTV description for an [`super::RtvRecord`] when `VICTORY_TYPELESS_VIEW_DESC=1`.
pub(crate) fn rtv_desc(
    resource: This,
    described: u32,
    mut words: [u32; 6],
) -> Option<D3D12_RENDER_TARGET_VIEW_DESC> {
    if described == 0 {
        let own = crate::resource::view_format(resource)?;
        let resolved = crate::resource::target_format(crate::resource::pc_format(own));
        let host = crate::resource::host_resource(resource)?;
        // SAFETY: a live host resource.
        let d = unsafe { host.GetDesc() };
        let view = whole_rtv(&d, resolved);
        if !is_plain_2d(&d) {
            note(
                "rtv_whole",
                view.ViewDimension.0 as u32,
                own,
                d.Format.0 as u32,
                resolved,
                u32::from(d.DepthOrArraySize),
                d.SampleDesc.Count,
            );
        }
        return Some(view);
    }
    if words[0] == 0
        && let Some(own) = crate::resource::view_format(resource)
    {
        words[0] = crate::resource::target_format(crate::resource::pc_format(own));
        let (host_fmt, slices, samples) = crate::resource::host_resource(resource)
            .map(|h| {
                // SAFETY: a live host resource.
                let d = unsafe { h.GetDesc() };
                (
                    d.Format.0 as u32,
                    u32::from(d.DepthOrArraySize),
                    d.SampleDesc.Count,
                )
            })
            .unwrap_or((0, 0, 0));
        note(
            "rtv_inherited",
            words[1],
            own,
            host_fmt,
            words[0],
            slices,
            samples,
        );
    } else {
        words[0] = crate::resource::target_format(crate::resource::pc_format(words[0]));
    }
    // SAFETY: D3D12_RENDER_TARGET_VIEW_DESC is 24 bytes in this layout.
    Some(unsafe {
        (&raw const words)
            .cast::<D3D12_RENDER_TARGET_VIEW_DESC>()
            .read_unaligned()
    })
}

/// Complete host DSV description for an [`super::RtvRecord`] when `VICTORY_TYPELESS_VIEW_DESC=1`.
pub(crate) fn dsv_desc(
    resource: This,
    described: u32,
    mut words: [u32; 6],
) -> Option<D3D12_DEPTH_STENCIL_VIEW_DESC> {
    if described == 0 {
        let own = crate::resource::view_format(resource)?;
        let resolved = crate::resource::target_format(crate::resource::pc_format(own));
        let host = crate::resource::host_resource(resource)?;
        // SAFETY: a live host resource.
        let d = unsafe { host.GetDesc() };
        let view = whole_dsv(&d, resolved);
        if !is_plain_2d(&d) {
            note(
                "dsv_whole",
                view.ViewDimension.0 as u32,
                own,
                d.Format.0 as u32,
                resolved,
                u32::from(d.DepthOrArraySize),
                d.SampleDesc.Count,
            );
        }
        return Some(view);
    }
    if words[0] == 0
        && let Some(own) = crate::resource::view_format(resource)
    {
        words[0] = crate::resource::target_format(crate::resource::pc_format(own));
        let (host_fmt, slices, samples) = crate::resource::host_resource(resource)
            .map(|h| {
                // SAFETY: a live host resource.
                let d = unsafe { h.GetDesc() };
                (
                    d.Format.0 as u32,
                    u32::from(d.DepthOrArraySize),
                    d.SampleDesc.Count,
                )
            })
            .unwrap_or((0, 0, 0));
        note(
            "dsv_inherited",
            words[1],
            own,
            host_fmt,
            words[0],
            slices,
            samples,
        );
    } else {
        words[0] = crate::resource::target_format(crate::resource::pc_format(words[0]));
    }
    // SAFETY: D3D12_DEPTH_STENCIL_VIEW_DESC is 24 bytes in this layout.
    Some(unsafe {
        (&raw const words)
            .cast::<D3D12_DEPTH_STENCIL_VIEW_DESC>()
            .read_unaligned()
    })
}

fn srv_plane_slice(desc: &D3D12_SHADER_RESOURCE_VIEW_DESC) -> u32 {
    match desc.ViewDimension {
        // SAFETY: the union member matches ViewDimension.
        D3D12_SRV_DIMENSION_TEXTURE2D => unsafe { desc.Anonymous.Texture2D.PlaneSlice },
        // SAFETY: the union member matches ViewDimension.
        D3D12_SRV_DIMENSION_TEXTURE2DARRAY => unsafe { desc.Anonymous.Texture2DArray.PlaneSlice },
        _ => 0,
    }
}

fn apply_inherited_srv(
    own: u32,
    host_desc: &D3D12_RESOURCE_DESC,
    desc: &mut D3D12_SHADER_RESOURCE_VIEW_DESC,
) -> Option<u32> {
    if desc.Format.0 != 0 {
        return None;
    }
    let host_fmt = host_desc.Format.0 as u32;
    if !is_typeless(host_fmt) {
        return None;
    }
    let plane = srv_plane_slice(desc);
    let resolved = readable_format(own, plane, false);
    desc.Format = DXGI_FORMAT(resolved as i32);
    Some(resolved)
}

fn apply_inherited_uav(
    own: u32,
    host_desc: &D3D12_RESOURCE_DESC,
    desc: &mut D3D12_UNORDERED_ACCESS_VIEW_DESC,
) -> Option<u32> {
    if desc.Format.0 != 0 {
        return None;
    }
    let host_fmt = host_desc.Format.0 as u32;
    if !is_typeless(host_fmt) {
        return None;
    }
    let resolved = readable_format(own, 0, true);
    desc.Format = DXGI_FORMAT(resolved as i32);
    Some(resolved)
}

/// If `desc` names `DXGI_FORMAT_UNKNOWN (0)` on a host-typeless texture, fill in the readable
/// format of `resource`'s title format before `fits()` checks it.
pub(crate) fn fill_inherited_srv(
    resource: This,
    texture: &ID3D12Resource,
    desc: &mut D3D12_SHADER_RESOURCE_VIEW_DESC,
) {
    if desc.Format.0 != 0 || !on() {
        return;
    }
    let Some(own) = crate::resource::view_format(resource) else {
        return;
    };
    // SAFETY: a live host resource.
    let d = unsafe { texture.GetDesc() };
    if let Some(resolved) = apply_inherited_srv(own, &d, desc) {
        note(
            "srv_inherited",
            desc.ViewDimension.0 as u32,
            own,
            d.Format.0 as u32,
            resolved,
            u32::from(d.DepthOrArraySize),
            d.SampleDesc.Count,
        );
    }
}

/// If `desc` names `DXGI_FORMAT_UNKNOWN (0)` on a host-typeless texture, fill in the readable
/// linear format of `resource`'s title format before `fits()` checks it.
pub(crate) fn fill_inherited_uav(
    resource: This,
    texture: &ID3D12Resource,
    desc: &mut D3D12_UNORDERED_ACCESS_VIEW_DESC,
) {
    if desc.Format.0 != 0 || !on() {
        return;
    }
    let Some(own) = crate::resource::view_format(resource) else {
        return;
    };
    // SAFETY: a live host resource.
    let d = unsafe { texture.GetDesc() };
    if let Some(resolved) = apply_inherited_uav(own, &d, desc) {
        note(
            "uav_inherited",
            desc.ViewDimension.0 as u32,
            own,
            d.Format.0 as u32,
            resolved,
            u32::from(d.DepthOrArraySize),
            d.SampleDesc.Count,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tex_desc(
        dim: D3D12_RESOURCE_DIMENSION,
        format: i32,
        slices: u16,
        samples: u32,
    ) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: dim,
            Width: 64,
            Height: if dim == D3D12_RESOURCE_DIMENSION_TEXTURE1D {
                1
            } else {
                64
            },
            DepthOrArraySize: slices,
            MipLevels: 1,
            Format: DXGI_FORMAT(format),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: samples,
                Quality: 0,
            },
            ..Default::default()
        }
    }

    #[test]
    fn whole_dsv_matches_resource_dimensions() {
        let d1 = tex_desc(D3D12_RESOURCE_DIMENSION_TEXTURE1D, 39, 1, 1);
        assert_eq!(
            whole_dsv(&d1, 40).ViewDimension,
            D3D12_DSV_DIMENSION_TEXTURE1D
        );

        let d1a = tex_desc(D3D12_RESOURCE_DIMENSION_TEXTURE1D, 39, 4, 1);
        let v1a = whole_dsv(&d1a, 40);
        assert_eq!(v1a.ViewDimension, D3D12_DSV_DIMENSION_TEXTURE1DARRAY);
        // SAFETY: ViewDimension is TEXTURE1DARRAY.
        let a1 = unsafe { v1a.Anonymous.Texture1DArray };
        assert_eq!((a1.MipSlice, a1.FirstArraySlice, a1.ArraySize), (0, 0, 4));

        let d2 = tex_desc(D3D12_RESOURCE_DIMENSION_TEXTURE2D, 39, 1, 1);
        assert_eq!(
            whole_dsv(&d2, 40).ViewDimension,
            D3D12_DSV_DIMENSION_TEXTURE2D
        );

        let d2a = tex_desc(D3D12_RESOURCE_DIMENSION_TEXTURE2D, 39, 6, 1);
        let v2a = whole_dsv(&d2a, 40);
        assert_eq!(v2a.Format.0, 40);
        assert_eq!(v2a.ViewDimension, D3D12_DSV_DIMENSION_TEXTURE2DARRAY);
        // SAFETY: ViewDimension is TEXTURE2DARRAY.
        let a2 = unsafe { v2a.Anonymous.Texture2DArray };
        assert_eq!((a2.MipSlice, a2.FirstArraySlice, a2.ArraySize), (0, 0, 6));

        let d2ms = tex_desc(D3D12_RESOURCE_DIMENSION_TEXTURE2D, 39, 1, 4);
        assert_eq!(
            whole_dsv(&d2ms, 40).ViewDimension,
            D3D12_DSV_DIMENSION_TEXTURE2DMS
        );

        let d2msa = tex_desc(D3D12_RESOURCE_DIMENSION_TEXTURE2D, 39, 3, 4);
        let v2msa = whole_dsv(&d2msa, 40);
        assert_eq!(v2msa.ViewDimension, D3D12_DSV_DIMENSION_TEXTURE2DMSARRAY);
        // SAFETY: ViewDimension is TEXTURE2DMSARRAY.
        let ams = unsafe { v2msa.Anonymous.Texture2DMSArray };
        assert_eq!((ams.FirstArraySlice, ams.ArraySize), (0, 3));
    }

    #[test]
    fn whole_rtv_matches_resource_dimensions() {
        let r1 = tex_desc(D3D12_RESOURCE_DIMENSION_TEXTURE1D, 27, 1, 1);
        assert_eq!(
            whole_rtv(&r1, 29).ViewDimension,
            D3D12_RTV_DIMENSION_TEXTURE1D
        );

        let r1a = tex_desc(D3D12_RESOURCE_DIMENSION_TEXTURE1D, 27, 3, 1);
        let vr1a = whole_rtv(&r1a, 29);
        assert_eq!(vr1a.ViewDimension, D3D12_RTV_DIMENSION_TEXTURE1DARRAY);
        // SAFETY: ViewDimension is TEXTURE1DARRAY.
        let a1 = unsafe { vr1a.Anonymous.Texture1DArray };
        assert_eq!((a1.MipSlice, a1.FirstArraySlice, a1.ArraySize), (0, 0, 3));

        let r2 = tex_desc(D3D12_RESOURCE_DIMENSION_TEXTURE2D, 27, 1, 1);
        assert_eq!(
            whole_rtv(&r2, 29).ViewDimension,
            D3D12_RTV_DIMENSION_TEXTURE2D
        );

        let r2a = tex_desc(D3D12_RESOURCE_DIMENSION_TEXTURE2D, 27, 6, 1);
        let vr2a = whole_rtv(&r2a, 29);
        assert_eq!(vr2a.Format.0, 29);
        assert_eq!(vr2a.ViewDimension, D3D12_RTV_DIMENSION_TEXTURE2DARRAY);
        // SAFETY: ViewDimension is TEXTURE2DARRAY.
        let a2 = unsafe { vr2a.Anonymous.Texture2DArray };
        assert_eq!(
            (a2.MipSlice, a2.FirstArraySlice, a2.ArraySize, a2.PlaneSlice),
            (0, 0, 6, 0)
        );

        let r2ms = tex_desc(D3D12_RESOURCE_DIMENSION_TEXTURE2D, 27, 1, 4);
        assert_eq!(
            whole_rtv(&r2ms, 29).ViewDimension,
            D3D12_RTV_DIMENSION_TEXTURE2DMS
        );

        let r2msa = tex_desc(D3D12_RESOURCE_DIMENSION_TEXTURE2D, 27, 2, 4);
        let vr2msa = whole_rtv(&r2msa, 29);
        assert_eq!(vr2msa.ViewDimension, D3D12_RTV_DIMENSION_TEXTURE2DMSARRAY);
        // SAFETY: ViewDimension is TEXTURE2DMSARRAY.
        let ams = unsafe { vr2msa.Anonymous.Texture2DMSArray };
        assert_eq!((ams.FirstArraySlice, ams.ArraySize), (0, 2));

        let r3 = tex_desc(D3D12_RESOURCE_DIMENSION_TEXTURE3D, 27, 8, 1);
        let vr3 = whole_rtv(&r3, 28);
        assert_eq!(vr3.ViewDimension, D3D12_RTV_DIMENSION_TEXTURE3D);
        // SAFETY: ViewDimension is TEXTURE3D.
        let a3 = unsafe { vr3.Anonymous.Texture3D };
        assert_eq!((a3.MipSlice, a3.FirstWSlice, a3.WSize), (0, 0, 8));
    }

    #[test]
    fn readable_format_handles_depth_planes_and_srgb_uav() {
        assert_eq!(readable_format(40, 0, false), 41);
        assert_eq!(readable_format(55, 0, false), 56);
        assert_eq!(readable_format(45, 0, false), 46);
        assert_eq!(readable_format(45, 1, false), 47);
        assert_eq!(readable_format(20, 0, false), 21);
        assert_eq!(readable_format(20, 1, false), 22);
        assert_eq!(readable_format(29, 0, false), 29);
        assert_eq!(readable_format(29, 0, true), 28);
        assert_eq!(readable_format(91, 0, true), 87);
        assert_eq!(readable_format(93, 0, true), 88);
    }

    #[test]
    fn inherited_srv_and_uav_fill_unknown_format_on_typeless_only() {
        let typeless_depth = tex_desc(D3D12_RESOURCE_DIMENSION_TEXTURE2D, 44, 4, 1);
        let mut srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT(0),
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2DARRAY,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2DArray: D3D12_TEX2D_ARRAY_SRV {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                    FirstArraySlice: 2,
                    ArraySize: 1,
                    PlaneSlice: 1,
                    ResourceMinLODClamp: 0.0,
                },
            },
        };
        assert_eq!(apply_inherited_srv(45, &typeless_depth, &mut srv), Some(47));
        assert_eq!(srv.Format.0, 47);
        // Non-zero format is untouched.
        assert_eq!(apply_inherited_srv(45, &typeless_depth, &mut srv), None);

        // Typed host texture is untouched even when Format == 0.
        let typed = tex_desc(D3D12_RESOURCE_DIMENSION_TEXTURE2D, 28, 1, 1);
        let mut typed_srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT(0),
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            ..Default::default()
        };
        assert_eq!(apply_inherited_srv(28, &typed, &mut typed_srv), None);
        assert_eq!(typed_srv.Format.0, 0);

        // Typeless sRGB UAV with Format == 0 inherits linear twin (28).
        let typeless_rgba = tex_desc(D3D12_RESOURCE_DIMENSION_TEXTURE2D, 27, 2, 1);
        let mut uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT(0),
            ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2DARRAY,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Texture2DArray: D3D12_TEX2D_ARRAY_UAV {
                    MipSlice: 0,
                    FirstArraySlice: 1,
                    ArraySize: 1,
                    PlaneSlice: 0,
                },
            },
        };
        assert_eq!(apply_inherited_uav(29, &typeless_rgba, &mut uav), Some(28));
        assert_eq!(uav.Format.0, 28);
    }

    /// Real D3D12 verification: on a typeless 2-slice `Texture2DArray` depth target (`R32_TYPELESS`),
    /// the old hardcoded `TEXTURE2D` DSV clears only slice 0 (leaving slice 1 at 0.0), whereas
    /// `whole_dsv` clears both slices to 0.75. Same for a typeless 2-slice `Texture2DArray` RTV
    /// (`R8G8B8A8_TYPELESS`) and 2-slice `Texture3D` RTV.
    #[test]
    fn d3d12_typeless_array_dsv_and_rtv_clear_all_slices() {
        let Some(host) = crate::host::host() else {
            return; // no host GPU here
        };
        let device = &host.device;

        let make_committed = |desc: &D3D12_RESOURCE_DESC,
                              heap_ty: D3D12_HEAP_TYPE,
                              state: D3D12_RESOURCE_STATES|
         -> ID3D12Resource {
            let heap = D3D12_HEAP_PROPERTIES {
                Type: heap_ty,
                ..Default::default()
            };
            let mut res: Option<ID3D12Resource> = None;
            // SAFETY: valid device and resource desc.
            unsafe {
                device
                    .CreateCommittedResource(
                        &heap,
                        D3D12_HEAP_FLAG_NONE,
                        desc,
                        state,
                        None,
                        &mut res,
                    )
                    .unwrap();
            }
            res.unwrap()
        };

        let run_one = |record: &dyn Fn(&ID3D12GraphicsCommandList)| {
            // SAFETY: valid device and direct queue.
            unsafe {
                let alloc: ID3D12CommandAllocator = device
                    .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                    .unwrap();
                let list: ID3D12GraphicsCommandList = device
                    .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
                    .unwrap();
                record(&list);
                list.Close().unwrap();
                let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
                let cmd: ID3D12CommandList = windows::core::Interface::cast(&list).unwrap();
                host.queue.ExecuteCommandLists(&[Some(cmd)]);
                host.queue.Signal(&fence, 1).unwrap();
                while fence.GetCompletedValue() < 1 {
                    std::thread::yield_now();
                }
            }
        };

        let barrier = |res: &ID3D12Resource,
                       before: D3D12_RESOURCE_STATES,
                       after: D3D12_RESOURCE_STATES|
         -> D3D12_RESOURCE_BARRIER {
            D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        // SAFETY: borrowed pointer never released.
                        pResource: unsafe { std::mem::transmute_copy(res) },
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: before,
                        StateAfter: after,
                    }),
                },
            }
        };

        // --- 1. Typeless Texture2DArray DSV (shadow cascade array shape: R32_TYPELESS x 2) ---
        let d_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 4,
            Height: 4,
            DepthOrArraySize: 2,
            MipLevels: 1,
            Format: DXGI_FORMAT_R32_TYPELESS,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
            ..Default::default()
        };
        let depth = make_committed(
            &d_desc,
            D3D12_HEAP_TYPE_DEFAULT,
            D3D12_RESOURCE_STATE_DEPTH_WRITE,
        );
        let mut footprints = [D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); 2];
        let mut total = 0u64;
        // SAFETY: valid device and desc.
        unsafe {
            device.GetCopyableFootprints(
                &d_desc,
                0,
                2,
                0,
                Some(footprints.as_mut_ptr()),
                None,
                None,
                Some(&mut total),
            );
        }
        let rb_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: total,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let readback = make_committed(
            &rb_desc,
            D3D12_HEAP_TYPE_READBACK,
            D3D12_RESOURCE_STATE_COPY_DEST,
        );

        let dsv_heap: ID3D12DescriptorHeap = unsafe {
            device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_DSV,
                    NumDescriptors: 2,
                    ..Default::default()
                })
                .unwrap()
        };
        let step =
            unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_DSV) };
        let h_old = unsafe { dsv_heap.GetCPUDescriptorHandleForHeapStart() };
        let h_new = D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: h_old.ptr + step as usize,
        };
        let old_dsv = D3D12_DEPTH_STENCIL_VIEW_DESC {
            Format: DXGI_FORMAT_D32_FLOAT,
            ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2D,
            Flags: D3D12_DSV_FLAG_NONE,
            ..Default::default()
        };
        let new_dsv = whole_dsv(&d_desc, DXGI_FORMAT_D32_FLOAT.0 as u32);
        unsafe {
            device.CreateDepthStencilView(&depth, Some(&old_dsv), h_old);
            device.CreateDepthStencilView(&depth, Some(&new_dsv), h_new);
        }

        let copy_two_slices =
            |list: &ID3D12GraphicsCommandList,
             tex: &ID3D12Resource,
             dst: &ID3D12Resource,
             fps: &[D3D12_PLACED_SUBRESOURCE_FOOTPRINT; 2]| {
                for (slice, fp) in fps.iter().enumerate() {
                    let dst_loc = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: unsafe { std::mem::transmute_copy(dst) },
                        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                            PlacedFootprint: *fp,
                        },
                    };
                    let src_loc = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: unsafe { std::mem::transmute_copy(tex) },
                        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                            SubresourceIndex: slice as u32,
                        },
                    };
                    unsafe { list.CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, None) };
                }
            };

        // First clear both slices to 0.0 using new_dsv, then clear to 0.75 using old_dsv (buggy):
        // slice 0 becomes 0.75 while slice 1 stays 0.0!
        run_one(&|list| unsafe {
            list.ClearDepthStencilView(h_new, D3D12_CLEAR_FLAG_DEPTH, 0.0, 0, None);
            list.ClearDepthStencilView(h_old, D3D12_CLEAR_FLAG_DEPTH, 0.75, 0, None);
            list.ResourceBarrier(&[barrier(
                &depth,
                D3D12_RESOURCE_STATE_DEPTH_WRITE,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            copy_two_slices(list, &depth, &readback, &footprints);
            list.ResourceBarrier(&[barrier(
                &depth,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
                D3D12_RESOURCE_STATE_DEPTH_WRITE,
            )]);
        });
        let read_depth = || -> (f32, f32) {
            let mut ptr = std::ptr::null_mut();
            unsafe {
                readback.Map(0, None, Some(&mut ptr)).unwrap();
                let base = ptr.cast::<u8>();
                let s0 = base
                    .add(footprints[0].Offset as usize)
                    .cast::<f32>()
                    .read_unaligned();
                let s1 = base
                    .add(footprints[1].Offset as usize)
                    .cast::<f32>()
                    .read_unaligned();
                readback.Unmap(0, None);
                (s0, s1)
            }
        };
        let (old_s0, old_s1) = read_depth();
        assert!((old_s0 - 0.75).abs() < 1e-5, "old DSV slice 0={old_s0}");
        assert!(
            old_s1.abs() < 1e-5,
            "old hardcoded 2D DSV missed slice 1: {old_s1}"
        );

        // Now clear with whole_dsv: BOTH slice 0 and slice 1 become 0.75!
        run_one(&|list| unsafe {
            list.ClearDepthStencilView(h_new, D3D12_CLEAR_FLAG_DEPTH, 0.75, 0, None);
            list.ResourceBarrier(&[barrier(
                &depth,
                D3D12_RESOURCE_STATE_DEPTH_WRITE,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            copy_two_slices(list, &depth, &readback, &footprints);
        });
        let (new_s0, new_s1) = read_depth();
        assert!((new_s0 - 0.75).abs() < 1e-5, "whole DSV slice 0={new_s0}");
        assert!((new_s1 - 0.75).abs() < 1e-5, "whole DSV slice 1={new_s1}");

        // --- 2. Typeless Texture2DArray RTV (sRGB+UAV array shape: R8G8B8A8_TYPELESS x 2) ---
        let r_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 4,
            Height: 4,
            DepthOrArraySize: 2,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_TYPELESS,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
                | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let rt = make_committed(
            &r_desc,
            D3D12_HEAP_TYPE_DEFAULT,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
        );
        let mut r_fps = [D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); 2];
        let mut r_total = 0u64;
        unsafe {
            device.GetCopyableFootprints(
                &r_desc,
                0,
                2,
                0,
                Some(r_fps.as_mut_ptr()),
                None,
                None,
                Some(&mut r_total),
            );
        }
        let r_rb = make_committed(
            &D3D12_RESOURCE_DESC {
                Width: r_total,
                ..rb_desc
            },
            D3D12_HEAP_TYPE_READBACK,
            D3D12_RESOURCE_STATE_COPY_DEST,
        );
        let rtv_heap: ID3D12DescriptorHeap = unsafe {
            device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: 2,
                    ..Default::default()
                })
                .unwrap()
        };
        let r_step =
            unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) };
        let rh_old = unsafe { rtv_heap.GetCPUDescriptorHandleForHeapStart() };
        let rh_new = D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: rh_old.ptr + r_step as usize,
        };
        let old_rtv = D3D12_RENDER_TARGET_VIEW_DESC {
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let new_rtv = whole_rtv(&r_desc, DXGI_FORMAT_R8G8B8A8_UNORM.0 as u32);
        unsafe {
            device.CreateRenderTargetView(&rt, Some(&old_rtv), rh_old);
            device.CreateRenderTargetView(&rt, Some(&new_rtv), rh_new);
        }
        run_one(&|list| unsafe {
            list.ClearRenderTargetView(rh_new, &[0.0, 0.0, 0.0, 0.0], None);
            list.ClearRenderTargetView(rh_old, &[1.0, 0.0, 0.0, 1.0], None);
            list.ResourceBarrier(&[barrier(
                &rt,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            copy_two_slices(list, &rt, &r_rb, &r_fps);
            list.ResourceBarrier(&[barrier(
                &rt,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
            )]);
        });
        let read_rt = || -> ([u8; 4], [u8; 4]) {
            let mut ptr = std::ptr::null_mut();
            unsafe {
                r_rb.Map(0, None, Some(&mut ptr)).unwrap();
                let base = ptr.cast::<u8>();
                let s0 = base
                    .add(r_fps[0].Offset as usize)
                    .cast::<[u8; 4]>()
                    .read_unaligned();
                let s1 = base
                    .add(r_fps[1].Offset as usize)
                    .cast::<[u8; 4]>()
                    .read_unaligned();
                r_rb.Unmap(0, None);
                (s0, s1)
            }
        };
        let (ro0, ro1) = read_rt();
        assert_eq!(ro0, [255, 0, 0, 255]);
        assert_eq!(ro1, [0, 0, 0, 0], "old hardcoded 2D RTV missed slice 1");

        run_one(&|list| unsafe {
            list.ClearRenderTargetView(rh_new, &[1.0, 0.0, 0.0, 1.0], None);
            list.ResourceBarrier(&[barrier(
                &rt,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            copy_two_slices(list, &rt, &r_rb, &r_fps);
        });
        let (rn0, rn1) = read_rt();
        assert_eq!(rn0, [255, 0, 0, 255]);
        assert_eq!(rn1, [255, 0, 0, 255]);
    }
}
