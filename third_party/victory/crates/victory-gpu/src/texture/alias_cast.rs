//! (El1xr, critpath #88) `VICTORY_ALIAS_CAST=1` (Restart, default off): the
//! alias copy ([`super::alias`]) of the title's lighting textures disappears.
//!
//! GTA VI writes its lighting textures as `R32_UINT` (59 of 59 alias pairs in
//! the logs) and reads them through `R9G9B9E5_SHAREDEXP` views placed at the
//! same memory: `ours: alias copy`, 54-68 copies and 1.57-1.71 ms of the card
//! a frame. With the switch, and when the device has relaxed format casting
//! (`D3D12_FEATURE_D3D12_OPTIONS12::RelaxedFormatCastingSupported`; the RTX
//! 5090 and WARP do):
//! - an `R32_UINT` / `R32_SINT` render target or unordered-access texture is
//!   made by `CreateCommittedResource3` with `R9G9B9E5_SHAREDEXP` among its
//!   castable formats ([`create`]), and tagged so ([`castable`]);
//! - an `R9G9B9E5_SHAREDEXP` placed texture of the same size, levels and
//!   layers at its memory takes that host texture as its own host copy
//!   (`crate::resource` `cast_adopt`): its shader views read the target's
//!   texels in `R9G9B9E5_SHAREDEXP`, the list's state tracking is shared, and
//!   [`super::alias`] finds both sides on one texture and copies nothing.
//!
//! Anything else is as before: no relaxed casting, a placed texture made
//! before its target or covering part of it, all keep their alias copy
//! (counted as `copied` in the log line).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{GUID, Interface};

/// `VICTORY_ALIAS_CAST=1`.
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_ON.get() {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_ALIAS_CAST").is_some_and(|v| v == "1"))
}

#[cfg(test)]
thread_local! {
    /// Tests: the switch, and whether the device counts as casting, for this thread.
    pub(crate) static TEST_ON: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    pub(crate) static TEST_SUPPORTED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Marks a host texture made with `R9G9B9E5_SHAREDEXP` among its castable formats.
const TAG: GUID = GUID::from_u128(0x6a1c_2f3e_9b4d_4c71_8e2a_e11a_5ca5_7001);

/// Counts: targets made castable, placed textures that took one, alias copies
/// left out, alias copies still made with the switch on, left-out copies whose
/// target was stale with a newer writer (`VICTORY_ALIAS_STALE_SKIP` would have
/// filled from that writer).
static STATS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// Whether `device` supports D3D12 Relaxed Format Casting (`ID3D12Device10` +
/// `D3D12_FEATURE_D3D12_OPTIONS12::RelaxedFormatCastingSupported`).
pub(crate) fn device_supported(device: &ID3D12Device) -> bool {
    if device.cast::<ID3D12Device10>().is_err() {
        return false;
    }
    let mut o = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
    // SAFETY: plain feature query writing `o` of its exact size.
    let asked = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS12,
            (&raw mut o).cast(),
            size_of_val(&o) as u32,
        )
    };
    asked.is_ok() && o.RelaxedFormatCastingSupported.as_bool()
}

/// [`device_supported`] for the host device, asked once.
fn supported(device: &ID3D12Device) -> bool {
    #[cfg(test)]
    if let Some(s) = TEST_SUPPORTED.get() {
        return s && device_supported(device);
    }
    static OK: OnceLock<bool> = OnceLock::new();
    *OK.get_or_init(|| {
        let ok = device_supported(device);
        tracing::info!(ok, "VICTORY_ALIAS_CAST: relaxed format casting (R32_UINT written, read as R9G9B9E5_SHAREDEXP)");
        ok
    })
}

/// Whether a texture of host `format` and `flags` (render target 1, unordered
/// access 4, denied shader resource 8) with `samples` samples is made castable.
pub(crate) fn target_eligible(format: u32, flags: u32, samples: u32) -> bool {
    const TARGET_OR_UAV: u32 = 0x1 | 0x4;
    const DENY_SRV: u32 = 0x8;
    samples <= 1
        && flags & TARGET_OR_UAV != 0
        && flags & DENY_SRV == 0
        && (format == DXGI_FORMAT_R32_UINT.0 as u32 || format == DXGI_FORMAT_R32_SINT.0 as u32)
}

/// Whether a view in `view` format of a castable texture of `own` format reads
/// it with no copy.
pub(crate) fn fits_srv(own: u32, view: u32) -> bool {
    view == DXGI_FORMAT_R9G9B9E5_SHAREDEXP.0 as u32
        && (own == DXGI_FORMAT_R32_UINT.0 as u32 || own == DXGI_FORMAT_R32_SINT.0 as u32)
}

/// (`VICTORY_ALIAS_CAST=1`) The host texture of `desc` (host layout),
/// castable to `R9G9B9E5_SHAREDEXP`, in the common layout: legacy barriers
/// only work with a texture made by `CreateCommittedResource3` that starts
/// there (the debug layer refuses one made in `UNORDERED_ACCESS` at the
/// first execution). `None` when the switch is off, the texture or device
/// does not qualify, or the device refuses (the caller makes it as before).
pub(crate) fn create(
    device: &ID3D12Device,
    desc: &D3D12_RESOURCE_DESC,
    clear: Option<*const D3D12_CLEAR_VALUE>,
) -> Option<ID3D12Resource> {
    if !on()
        || !target_eligible(desc.Format.0 as u32, desc.Flags.0 as u32, desc.SampleDesc.Count)
        || !supported(device)
    {
        return None;
    }
    let made = create_committed_castable(device, desc, D3D12_BARRIER_LAYOUT_COMMON, clear)?;
    STATS[0].fetch_add(1, Relaxed);
    Some(made)
}

/// A committed texture of `desc` in `layout` that views may also read as
/// `R9G9B9E5_SHAREDEXP`, tagged [`castable`].
pub(crate) fn create_committed_castable(
    device: &ID3D12Device,
    desc: &D3D12_RESOURCE_DESC,
    layout: D3D12_BARRIER_LAYOUT,
    clear: Option<*const D3D12_CLEAR_VALUE>,
) -> Option<ID3D12Resource> {
    let dev10: ID3D12Device10 = device.cast().ok()?;
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let desc1 = D3D12_RESOURCE_DESC1 {
        Dimension: desc.Dimension,
        Alignment: desc.Alignment,
        Width: desc.Width,
        Height: desc.Height,
        DepthOrArraySize: desc.DepthOrArraySize,
        MipLevels: desc.MipLevels,
        Format: desc.Format,
        SampleDesc: desc.SampleDesc,
        Layout: desc.Layout,
        Flags: desc.Flags,
        SamplerFeedbackMipRegion: D3D12_MIP_REGION::default(),
    };
    let castable = [DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R32_SINT, DXGI_FORMAT_R9G9B9E5_SHAREDEXP];
    let mut resource: Option<ID3D12Resource> = None;
    // SAFETY: a valid description, castable format list and out pointer.
    let made = unsafe {
        crate::resalloc::timed(crate::resalloc::Site::Castable, || dev10.CreateCommittedResource3(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc1,
            layout,
            clear,
            None,
            Some(&castable),
            &mut resource,
        ))
    };
    if let Err(e) = made {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(error = %e, format = desc.Format.0, "VICTORY_ALIAS_CAST: castable texture refused; alias copies as before");
        });
        return None;
    }
    let resource = resource?;
    let one = 1u8;
    // SAFETY: a live resource; one byte of our own.
    unsafe { resource.SetPrivateData(&TAG, 1, Some((&raw const one).cast())) }.ok()?;
    Some(resource)
}

/// Whether `texture` was made by [`create_committed_castable`].
pub(crate) fn castable(texture: &ID3D12Resource) -> bool {
    let (mut size, mut byte) = (1u32, 0u8);
    // SAFETY: a live resource; a one-byte out buffer of our own.
    unsafe { texture.GetPrivateData(&TAG, &mut size, Some((&raw mut byte).cast())) }.is_ok()
        && byte == 1
}

/// Whether a view in `view` format of `texture` (own format `own`) reads it
/// through relaxed format casting.
pub(crate) fn casts(texture: &ID3D12Resource, own: u32, view: u32) -> bool {
    fits_srv(own, view) && castable(texture)
}

/// A placed texture took a castable target's host texture.
pub(crate) fn note_adopted() {
    STATS[1].fetch_add(1, Relaxed);
}

/// An alias copy left out (both sides one texture), with a line every
/// 10,000.
pub(crate) fn note_left_out() {
    let n = STATS[2].fetch_add(1, Relaxed) + 1;
    if n == 1 || n.is_multiple_of(10_000) {
        tracing::info!(
            targets_castable = STATS[0].load(Relaxed),
            placed_shared = STATS[1].load(Relaxed),
            copies_left_out = n,
            copied = STATS[3].load(Relaxed),
            stale_shared = STATS[4].load(Relaxed),
            "VICTORY_ALIAS_CAST: alias copies"
        );
    }
}

/// Why a placed `R9G9B9E5_SHAREDEXP` texture kept its own host copy
/// (`crate::resource` `cast_adopt::source`).
#[derive(Clone, Copy)]
pub(crate) enum Refused {
    /// No target texture at its memory (`alias_of`).
    NoTarget,
    /// The target is another size, level count or layer count.
    Shape,
    /// The target's host copy was locked by another thread.
    Busy,
    /// The target had no host copy yet (the view's texture came first).
    TargetNotMade,
    /// The target has a twin.
    Twin,
    /// The target is tiled.
    Tiled,
    /// The target's host copy is not castable (made before the switch, or by
    /// a path [`create`] does not cover, or refused by the device).
    NotCastable,
}

/// Counts of [`Refused`], by its order.
static REFUSED: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

/// A placed texture kept its own host copy, for `why`.
pub(crate) fn note_refused(why: Refused) {
    REFUSED[why as usize].fetch_add(1, Relaxed);
}

/// One line a frame window with the switch on: the counts so far.
pub(crate) fn line(frames: f64) {
    if frames <= 0.0 || !on() {
        return;
    }
    let s = STATS.each_ref().map(|a| a.load(Relaxed));
    let r = REFUSED.each_ref().map(|a| a.load(Relaxed));
    tracing::info!(
        "VICTORY_ALIAS_CAST: totals: targets_castable={} placed_shared={} copies_left_out={} copied={} stale_shared={}; placed RGB9E5 kept apart: no_target={} shape={} busy={} target_not_made={} twin={} tiled={} not_castable={}",
        s[0], s[1], s[2], s[3], s[4], r[0], r[1], r[2], r[3], r[4], r[5], r[6],
    );
}

/// An alias copy made with the switch on between a castable pair's formats.
pub(crate) fn note_copied() {
    STATS[3].fetch_add(1, Relaxed);
}

/// A left-out copy whose target was stale with a newer writer.
pub(crate) fn note_stale_shared() {
    STATS[4].fetch_add(1, Relaxed);
}

/// (Tests) The counts of [`STATS`].
#[cfg(test)]
pub(crate) fn stats() -> [u64; 5] {
    STATS.each_ref().map(|s| s.load(Relaxed))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
    use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL_12_0, ID3DBlob};
    use windows::Win32::Graphics::Dxgi::*;
    use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

    fn warp_device() -> Option<ID3D12Device> {
        // SAFETY: plain DXGI and D3D12 queries.
        unsafe {
            crate::test_d3d12_debug::enable();
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
            let adapter: IDXGIAdapter = factory.EnumWarpAdapter().ok()?;
            let mut device: Option<ID3D12Device> = None;
            crate::no_card::D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).ok()?;
            device
        }
    }

    fn compile_cs(hlsl: &str) -> Vec<u8> {
        let mut blob: Option<ID3DBlob> = None;
        let mut err: Option<ID3DBlob> = None;
        // SAFETY: valid HLSL string and entry point.
        let hr = unsafe {
            D3DCompile(
                hlsl.as_ptr().cast(),
                hlsl.len(),
                None,
                None,
                None,
                windows::core::s!("main"),
                windows::core::s!("cs_5_1"),
                0,
                0,
                &mut blob,
                Some(&mut err),
            )
        };
        if let Err(e) = hr {
            let msg = err
                .map(|b| unsafe {
                    std::str::from_utf8_unchecked(std::slice::from_raw_parts(
                        b.GetBufferPointer().cast::<u8>(),
                        b.GetBufferSize(),
                    ))
                    .to_owned()
                })
                .unwrap_or_default();
            panic!("D3DCompile failed: {e}: {msg}");
        }
        let blob = blob.unwrap();
        // SAFETY: valid blob pointer and size.
        unsafe {
            std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
                .to_vec()
        }
    }

    /// Reference IEEE/DXGI decode of `DXGI_FORMAT_R9G9B9E5_SHAREDEXP` bits.
    fn decode_rgb9e5(bits: u32) -> [f32; 3] {
        let r = (bits & 0x1ff) as f32;
        let g = ((bits >> 9) & 0x1ff) as f32;
        let b = ((bits >> 18) & 0x1ff) as f32;
        let e = ((bits >> 27) & 0x1f) as i32;
        let scale = 2.0f32.powi(e - 15 - 9);
        [r * scale, g * scale, b * scale]
    }

    #[test]
    fn eligibility_and_srv_rules() {
        assert!(target_eligible(42, 0x4, 1)); // R32_UINT UAV
        assert!(target_eligible(42, 0x1, 1)); // R32_UINT RTV
        assert!(target_eligible(43, 0x4, 1)); // R32_SINT UAV
        assert!(!target_eligible(42, 0x0, 1)); // CPU-written, not target/UAV
        assert!(!target_eligible(42, 0x4 | 0x8, 1)); // DENY_SHADER_RESOURCE
        assert!(!target_eligible(42, 0x4, 4)); // MSAA
        assert!(!target_eligible(28, 0x4, 1)); // RGBA8, not R32
        assert!(fits_srv(42, 67));
        assert!(fits_srv(43, 67));
        assert!(!fits_srv(42, 28));
        assert!(!fits_srv(41, 67));
    }

    /// Writes `R32_UINT` packed `R9G9B9E5_SHAREDEXP` texels via a compute UAV
    /// into a relaxed-castable texture, transitions `UAV -> SRV`, samples it
    /// directly as `R9G9B9E5_SHAREDEXP` with ZERO copy, and verifies exact
    /// bit-for-bit float parity + clean D3D12 debug layer.
    #[test]
    fn castable_r32_uav_reads_as_rgb9e5_srv_zero_copy() {
        let card = crate::host::host().map(|h| h.device.clone());
        for (label, device) in [("warp", warp_device()), ("card", card)] {
            let Some(device) = device else {
                eprintln!("no {label} device: skipped");
                continue;
            };
            if !device_supported(&device) {
                eprintln!("{label} lacks RelaxedFormatCastingSupported: skipped");
                continue;
            }
            eprintln!("{label}: relaxed format casting supported");
            read_through_cast(&device, label);
        }
    }

    fn read_through_cast(device: &ID3D12Device, label: &str) {
        const W: u32 = 8;
        const H: u32 = 8;
        let tex_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(W),
            Height: H,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R32_UINT,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let tex = create_committed_castable(device, &tex_desc, D3D12_BARRIER_LAYOUT_COMMON, None)
            .expect("CreateCommittedResource3 with R9G9B9E5 castable must succeed");

        // Compute shader 1: write distinct packed RGB9E5 bit patterns as R32_UINT.
        let write_cs = compile_cs(
            r#"
            RWTexture2D<uint> dst : register(u0);
            [numthreads(8, 8, 1)]
            void main(uint3 id : SV_DispatchThreadID) {
                uint idx = id.y * 8 + id.x;
                uint r = (idx * 7u + 13u) & 0x1ffu;
                uint g = (idx * 19u + 5u) & 0x1ffu;
                uint b = (idx * 31u + 29u) & 0x1ffu;
                uint e = (10u + (idx % 12u)) & 0x1fu;
                dst[id.xy] = r | (g << 9) | (b << 18) | (e << 27);
            }
            "#,
        );
        // Compute shader 2: sample the SAME texture directly via R9G9B9E5_SHAREDEXP SRV.
        let read_cs = compile_cs(
            r#"
            Texture2D<float4> src : register(t0);
            RWStructuredBuffer<float4> out_buf : register(u0);
            [numthreads(8, 8, 1)]
            void main(uint3 id : SV_DispatchThreadID) {
                out_buf[id.y * 8 + id.x] = src.Load(int3(id.xy, 0));
            }
            "#,
        );

        let committed_buf = |heap: D3D12_HEAP_TYPE, bytes: u64, flags, state| -> ID3D12Resource {
            let mut out = None;
            // SAFETY: valid buffer desc.
            unsafe {
                device
                    .CreateCommittedResource(
                        &D3D12_HEAP_PROPERTIES {
                            Type: heap,
                            ..Default::default()
                        },
                        D3D12_HEAP_FLAG_NONE,
                        &crate::texpool::buffer_desc(bytes, flags),
                        state,
                        None,
                        &mut out,
                    )
                    .unwrap();
            }
            out.unwrap()
        };

        let out_bytes = u64::from(W * H) * 16;
        let out_uav = committed_buf(
            D3D12_HEAP_TYPE_DEFAULT,
            out_bytes,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COMMON,
        );
        let readback = committed_buf(
            D3D12_HEAP_TYPE_READBACK,
            out_bytes,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_COPY_DEST,
        );

        // SAFETY: test-owned D3D12 objects, synchronized with fence before readback.
        unsafe {
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 3,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .unwrap();
            let step = device
                .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
                as usize;
            let cpu0 = heap.GetCPUDescriptorHandleForHeapStart();
            let gpu0 = heap.GetGPUDescriptorHandleForHeapStart();
            let cpu = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: cpu0.ptr + i * step,
            };
            let gpu = |i: usize| D3D12_GPU_DESCRIPTOR_HANDLE {
                ptr: gpu0.ptr + (i * step) as u64,
            };

            // Slot 0: R32_UINT UAV on `tex`
            let uav_desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_UINT,
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_UAV {
                        MipSlice: 0,
                        PlaneSlice: 0,
                    },
                },
            };
            device.CreateUnorderedAccessView(&tex, None, Some(&uav_desc), cpu(0));

            // Slot 1: R9G9B9E5_SHAREDEXP SRV directly on the SAME `tex`!
            let srv_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R9G9B9E5_SHAREDEXP,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                        PlaneSlice: 0,
                        ResourceMinLODClamp: 0.0,
                    },
                },
            };
            device.CreateShaderResourceView(&tex, Some(&srv_desc), cpu(1));

            // Slot 2: output structured buffer UAV
            let out_desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_UNKNOWN,
                ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_UAV {
                        FirstElement: 0,
                        NumElements: W * H,
                        StructureByteStride: 16,
                        CounterOffsetInBytes: 0,
                        Flags: D3D12_BUFFER_UAV_FLAG_NONE,
                    },
                },
            };
            device.CreateUnorderedAccessView(&out_uav, None, Some(&out_desc), cpu(2));

            let make_rs = |ranges: &[D3D12_DESCRIPTOR_RANGE]| -> ID3D12RootSignature {
                let params: Vec<D3D12_ROOT_PARAMETER> = ranges
                    .iter()
                    .map(|r| D3D12_ROOT_PARAMETER {
                        ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                        Anonymous: D3D12_ROOT_PARAMETER_0 {
                            DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                                NumDescriptorRanges: 1,
                                pDescriptorRanges: r,
                            },
                        },
                        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                    })
                    .collect();
                let desc = D3D12_ROOT_SIGNATURE_DESC {
                    NumParameters: params.len() as u32,
                    pParameters: params.as_ptr(),
                    ..Default::default()
                };
                let mut sig = None;
                D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut sig, None)
                    .unwrap();
                let sig = sig.unwrap();
                device
                    .CreateRootSignature(
                        0,
                        std::slice::from_raw_parts(
                            sig.GetBufferPointer().cast::<u8>(),
                            sig.GetBufferSize(),
                        ),
                    )
                    .unwrap()
            };

            let u0_range = D3D12_DESCRIPTOR_RANGE {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
                NumDescriptors: 1,
                BaseShaderRegister: 0,
                RegisterSpace: 0,
                OffsetInDescriptorsFromTableStart: 0,
            };
            let t0_range = D3D12_DESCRIPTOR_RANGE {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
                NumDescriptors: 1,
                BaseShaderRegister: 0,
                RegisterSpace: 0,
                OffsetInDescriptorsFromTableStart: 0,
            };
            let rs_write = make_rs(&[u0_range]);
            let rs_read = make_rs(&[t0_range, u0_range]);

            let make_pso = |rs: &ID3D12RootSignature, code: &[u8]| -> ID3D12PipelineState {
                device
                    .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                        pRootSignature: std::mem::transmute_copy(rs),
                        CS: D3D12_SHADER_BYTECODE {
                            pShaderBytecode: code.as_ptr().cast(),
                            BytecodeLength: code.len(),
                        },
                        ..Default::default()
                    })
                    .unwrap()
            };
            let pso_write = make_pso(&rs_write, &write_cs);
            let pso_read = make_pso(&rs_read, &read_cs);

            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .unwrap();
            let alloc: ID3D12CommandAllocator = device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .unwrap();
            let list: ID3D12GraphicsCommandList = device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
                .unwrap();

            list.SetDescriptorHeaps(&[Some(heap.clone())]);
            // Legacy transition from COMMON -> UNORDERED_ACCESS on a CreateCommittedResource3 texture
            list.ResourceBarrier(&[crate::host::transition(
                &tex,
                D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            )]);
            list.SetComputeRootSignature(&rs_write);
            list.SetPipelineState(&pso_write);
            list.SetComputeRootDescriptorTable(0, gpu(0));
            list.Dispatch(1, 1, 1);

            // Transition directly UAV -> NON_PIXEL_SHADER_RESOURCE (ZERO COPY!)
            list.ResourceBarrier(&[crate::host::transition(
                &tex,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
            )]);
            list.SetComputeRootSignature(&rs_read);
            list.SetPipelineState(&pso_read);
            list.SetComputeRootDescriptorTable(0, gpu(1));
            list.SetComputeRootDescriptorTable(1, gpu(2));
            list.Dispatch(1, 1, 1);

            list.ResourceBarrier(&[crate::host::transition(
                &out_uav,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            list.CopyBufferRegion(&readback, 0, &out_uav, 0, out_bytes);
            list.Close().unwrap();

            queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let event: HANDLE = CreateEventW(None, false, false, None).unwrap();
            queue.Signal(&fence, 1).unwrap();
            fence.SetEventOnCompletion(1, event).unwrap();
            WaitForSingleObject(event, INFINITE);

            let mut ptr = std::ptr::null_mut();
            readback.Map(0, None, Some(&mut ptr)).unwrap();
            let got = std::slice::from_raw_parts(ptr.cast::<[f32; 4]>(), (W * H) as usize);
            for idx in 0..(W * H) {
                let r = (idx * 7 + 13) & 0x1ff;
                let g = (idx * 19 + 5) & 0x1ff;
                let b = (idx * 31 + 29) & 0x1ff;
                let e = (10 + (idx % 12)) & 0x1f;
                let bits = r | (g << 9) | (b << 18) | (e << 27);
                let want = decode_rgb9e5(bits);
                let px = got[idx as usize];
                assert_eq!(px[0].to_bits(), want[0].to_bits(), "r mismatch at {idx}");
                assert_eq!(px[1].to_bits(), want[1].to_bits(), "g mismatch at {idx}");
                assert_eq!(px[2].to_bits(), want[2].to_bits(), "b mismatch at {idx}");
                assert_eq!(px[3].to_bits(), 1.0f32.to_bits(), "a mismatch at {idx}");
            }
            readback.Unmap(0, None);
            if label == "warp" {
                crate::test_d3d12_debug::assert_clean(device, "texture::alias_cast");
            }
        }
    }
}
