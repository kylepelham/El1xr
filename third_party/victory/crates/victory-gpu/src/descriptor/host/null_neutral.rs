//! (El1xr, smallcard #360) `VICTORY_NULL_NEUTRAL=1` (live, off by default): a texture slot
//! whose view the host cannot show yet (waiting for its texture, its copy let go under
//! pressure, or not made) reads one mid-gray texel (0x80 in every channel) instead of a null
//! view's zeros, for colour and normal-map formats viewed as 2D or 2D arrays. Zeros render
//! albedo black and turn a two-channel normal or chroma texture (where the shader subtracts
//! 0.5) bright green; gray is the least visible guess for both. A null view the title wrote on
//! purpose stays null.
//!
//! Source: trustno1-coder/VIctory-NVIDIA PR #1179 ("neutral stand-in instead of a null SRV",
//! green and black textures on 8 GB cards), redone on this tree's `null_for`.
//! GPL-3.0-or-later.

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::host;

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_NULL_NEUTRAL");

/// Whether the switch is on.
pub(super) fn on() -> bool {
    ON.get_bool()
}

/// Whether a title view of DXGI format `format` with shader view dimension `dimension` gets
/// the stand-in: 8-bit unsigned or signed normalised colour (RGBA, BGRA, RG, R) and the block
/// formats BC1 to BC5 and BC7, viewed as 2D or 2D arrays. Integer formats (a shader reads them
/// as integers, which a normalised stand-in does not give), floats (light and depth) and BC6H
/// (sky and light probes) stay null.
fn takes(format: u32, dimension: u32) -> bool {
    let colour = matches!(format, 27..=29 | 31 | 49 | 51 | 61 | 63 | 70..=84 | 87..=93 | 97..=99);
    let flat = dimension == D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32
        || dimension == D3D12_SRV_DIMENSION_TEXTURE2DARRAY.0 as u32;
    colour && flat
}

/// Whether the switch is on and a title view described by `desc` gets the stand-in: the
/// pre-made null slots of `VICTORY_FAST_ALLOC` are passed over only for those.
pub(super) fn takes_desc(desc: &[u32]) -> bool {
    on() && desc.len() >= 2 && takes(desc[0], desc[1])
}

/// The stand-in's view description for a title view of `dimension` (2D or a 2D array).
fn stand_in_desc(dimension: u32) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    let mut desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV {
                MipLevels: 1,
                ..Default::default()
            },
        },
    };
    if dimension == D3D12_SRV_DIMENSION_TEXTURE2DARRAY.0 as u32 {
        desc.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2DARRAY;
        desc.Anonymous.Texture2DArray = D3D12_TEX2D_ARRAY_SRV {
            MipLevels: 1,
            ArraySize: 1,
            ..Default::default()
        };
    }
    desc
}

/// With the switch on, makes slot `at` the gray stand-in for the title view described by
/// `desc` (its format and dimension in the first two words) if [`takes`] says it gets one:
/// whether it did.
pub(super) fn stand_in(desc: &[u32], at: D3D12_CPU_DESCRIPTOR_HANDLE) -> bool {
    if !takes_desc(desc) {
        return false;
    }
    let (Some(host), Some(texture)) = (host(), texture()) else {
        return false;
    };
    let view = stand_in_desc(desc[1]);
    // SAFETY: a slot of our heap and a live texture.
    unsafe {
        host.device
            .CreateShaderResourceView(texture, Some(&view), at)
    };
    true
}

/// One mid-gray texel, written by the processor (as the magenta of `VICTORY_NULL_MAGENTA`).
fn texture() -> Option<&'static ID3D12Resource> {
    static TEXTURE: std::sync::OnceLock<Option<ID3D12Resource>> = std::sync::OnceLock::new();
    TEXTURE
        .get_or_init(|| {
            let heap = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_CUSTOM,
                CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
                MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
                ..Default::default()
            };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: 1,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                ..Default::default()
            };
            let mut texture: Option<ID3D12Resource> = None;
            // SAFETY: valid descriptions and an out pointer; the texel is
            // written while nothing reads the texture.
            unsafe {
                host()?
                    .device
                    .CreateCommittedResource(
                        &heap,
                        D3D12_HEAP_FLAG_NONE,
                        &desc,
                        D3D12_RESOURCE_STATE_COMMON,
                        None,
                        &mut texture,
                    )
                    .ok()?;
                let texture = texture?;
                texture.Map(0, None, None).ok()?;
                let texel = [0x80u8; 4];
                texture
                    .WriteToSubresource(0, None, texel.as_ptr().cast(), 4, 4)
                    .ok()?;
                texture.Unmap(0, None);
                tracing::info!(
                    "null neutral: texture slots waiting for their texture read one gray texel instead of zeros (VICTORY_NULL_NEUTRAL=1)"
                );
                Some(texture)
            }
        })
        .as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEX2D: u32 = 4;
    const TEX2D_ARRAY: u32 = 5;

    #[test]
    fn colour_and_normal_maps_in_2d_get_the_stand_in() {
        assert_eq!(D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32, TEX2D);
        assert_eq!(D3D12_SRV_DIMENSION_TEXTURE2DARRAY.0 as u32, TEX2D_ARRAY);
        for format in [
            DXGI_FORMAT_R8G8B8A8_UNORM,
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            DXGI_FORMAT_BC1_UNORM,
            DXGI_FORMAT_BC3_UNORM_SRGB,
            DXGI_FORMAT_BC4_UNORM,
            DXGI_FORMAT_BC5_UNORM,
            DXGI_FORMAT_BC5_SNORM,
            DXGI_FORMAT_BC7_UNORM,
            DXGI_FORMAT_R8G8_UNORM,
        ] {
            assert!(takes(format.0 as u32, TEX2D), "{format:?}");
            assert!(takes(format.0 as u32, TEX2D_ARRAY), "{format:?}");
        }
    }

    #[test]
    fn integers_floats_depth_and_other_shapes_stay_null() {
        for format in [
            DXGI_FORMAT_R8G8B8A8_UINT,
            DXGI_FORMAT_R16_UINT,
            DXGI_FORMAT_R32_FLOAT,
            DXGI_FORMAT_R16G16B16A16_FLOAT,
            DXGI_FORMAT_R11G11B10_FLOAT,
            DXGI_FORMAT_R24_UNORM_X8_TYPELESS,
            DXGI_FORMAT_BC6H_UF16,
        ] {
            assert!(!takes(format.0 as u32, TEX2D), "{format:?}");
        }
        let bc1 = DXGI_FORMAT_BC1_UNORM.0 as u32;
        for dimension in [
            D3D12_SRV_DIMENSION_TEXTURE3D,
            D3D12_SRV_DIMENSION_TEXTURECUBE,
            D3D12_SRV_DIMENSION_TEXTURE1D,
            D3D12_SRV_DIMENSION_TEXTURE2DMS,
        ] {
            assert!(!takes(bc1, dimension.0 as u32), "{dimension:?}");
        }
    }

    #[test]
    fn the_stand_in_view_has_the_title_views_shape() {
        let flat = stand_in_desc(TEX2D);
        assert_eq!(flat.ViewDimension, D3D12_SRV_DIMENSION_TEXTURE2D);
        // SAFETY: the union member the dimension names.
        assert_eq!(unsafe { flat.Anonymous.Texture2D.MipLevels }, 1);
        let array = stand_in_desc(TEX2D_ARRAY);
        assert_eq!(array.ViewDimension, D3D12_SRV_DIMENSION_TEXTURE2DARRAY);
        // SAFETY: as above.
        let (mips, size) = unsafe {
            (
                array.Anonymous.Texture2DArray.MipLevels,
                array.Anonymous.Texture2DArray.ArraySize,
            )
        };
        assert_eq!((mips, size), (1, 1));
        assert_eq!(array.Format, DXGI_FORMAT_R8G8B8A8_UNORM);
    }
}
