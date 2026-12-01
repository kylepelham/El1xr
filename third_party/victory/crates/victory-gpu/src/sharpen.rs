//! Sharpening after DLSS: NVIDIA Image Scaling's NVSharpen (the SDK's
//! sharpen-only pass, `NIS_SCALER=0`, output the size of its input) on the
//! texture DLSS upscaled into, recorded right after the DLSS evaluation in
//! the title's list ([`crate::upscale::upscale`]).
//!
//! Port of trustno1-coder/VIctory-NVIDIA pull request #3689 (Jesper
//! Andersson), with our runtime-made root signature (`crate::stretch`,
//! #188) and live setting in place of its own.
//!
//! `VICTORY_SHARPEN=0..1` (a float; default 0): the NIS sharpness. 0, unset
//! or anything that is not a number: off, and nothing is recorded (two
//! atomic loads per upscaling). Live. It does nothing without DLSS: the
//! title's own upscalers sharpen by themselves.
//!
//! DLSS writes the title's FidelityFX output texture, which the title then
//! tone-maps and draws its interface over, so the pass runs before both and
//! before frame generation tags its inputs. That texture is linear HDR
//! (R16G16B16A16_FLOAT), so NIS's HDR linear mode is used for float
//! textures and its SDR mode for UNORM ones; `VICTORY_SHARPEN_HDR=0`/`1`
//! (read once) forces SDR or linear.
//!
//! The output (in the unordered access state DLSS left it in) is copied into
//! a texture of ours of the same size and format, NVSharpen reads that copy
//! and writes the output back. One copy and one dispatch per upscaling; one
//! output-sized texture more (66 MB at 3840x2160 in RGBA16F), made the first
//! time the pass runs. The shader is the SDK's, unchanged (`sharpen/`, MIT,
//! see its LICENSE), compiled by `D3DCompile` (`cs_5_1`) on a thread of its
//! own the first time it is needed; until then upscalings are not sharpened.
//! The constants are NIS_Config.h's `NVSharpenUpdateConfig`, ported in
//! [`config`].

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

const SWITCH: &str = "VICTORY_SHARPEN";

const MAIN: &str = include_str!("sharpen/NIS_Main.hlsl");
const SCALER: &str = include_str!("sharpen/NIS_Scaler.hlsli");

/// Pixels of a thread group's block (width and height) and its threads:
/// NIS_Config.h's `NISOptimizer` for sharpening only on NVIDIA (32x32, 128).
const BLOCK: u32 = 32;
const THREADS: u32 = 128;

/// The 32-bit words of NIS's constant buffer (`NISConfig`).
const WORDS: usize = 28;

/// The sharpness the switch names: a number in 0..=1 (clamped); anything
/// else is 0, off.
pub(crate) fn parse(value: &str) -> f32 {
    value
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
        .map_or(0.0, |v| v.clamp(0.0, 1.0))
}

fn strength_bits(value: Option<&str>) -> u64 {
    u64::from(parse(value.unwrap_or("")).to_bits())
}

static STRENGTH: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_SHARPEN", strength_bits);

/// The sharpness now (`VICTORY_SHARPEN`, live).
pub(crate) fn strength() -> f32 {
    f32::from_bits(STRENGTH.get() as u32)
}

/// `VICTORY_SHARPEN_HDR`: `0` SDR mode, `1` HDR linear mode, unset: by the
/// texture's format (float: linear).
fn hdr_switch() -> Option<bool> {
    static SWITCH_HDR: OnceLock<Option<bool>> = OnceLock::new();
    *SWITCH_HDR.get_or_init(|| {
        match std::env::var("VICTORY_SHARPEN_HDR")
            .ok()
            .as_deref()
            .map(str::trim)
        {
            Some("0") => Some(false),
            Some("1") => Some(true),
            _ => None,
        }
    })
}

/// Whether textures of `format` hold linear float colour (NIS's HDR linear
/// mode), not UNORM display colour.
fn is_float(format: DXGI_FORMAT) -> bool {
    matches!(format.0, 1 | 2 | 9 | 10 | 26)
}

/// The typed format a shader reads and writes `format` as, if a compute
/// shader can store to it.
fn shader_format(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    let typed = crate::stretch::typed(format);
    matches!(typed.0, 2 | 10 | 24 | 26 | 28).then_some(typed)
}

/// NIS_Config.h's `NISConfig` for sharpening a `size` region at the corner
/// of a `texture`-sized input into the same place of the output.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Config {
    pub detect_ratio: f32,
    pub detect_thres: f32,
    pub min_contrast_ratio: f32,
    pub ratio_norm: f32,
    pub contrast_boost: f32,
    pub eps: f32,
    pub sharp_start_y: f32,
    pub sharp_scale_y: f32,
    pub sharp_strength_min: f32,
    pub sharp_strength_scale: f32,
    pub sharp_limit_min: f32,
    pub sharp_limit_scale: f32,
    pub scale: [f32; 2],
    pub dst_norm: [f32; 2],
    pub src_norm: [f32; 2],
    pub size: [u32; 2],
}

impl Config {
    /// The constant buffer's words, in its order (`NIS_Main.hlsl`'s `cb`):
    /// the input viewport and the output viewport are both at 0, 0 and
    /// `size`.
    pub(crate) fn words(&self) -> [u32; WORDS] {
        let f = |v: f32| v.to_bits();
        [
            f(self.detect_ratio),
            f(self.detect_thres),
            f(self.min_contrast_ratio),
            f(self.ratio_norm),
            f(self.contrast_boost),
            f(self.eps),
            f(self.sharp_start_y),
            f(self.sharp_scale_y),
            f(self.sharp_strength_min),
            f(self.sharp_strength_scale),
            f(self.sharp_limit_min),
            f(self.sharp_limit_scale),
            f(self.scale[0]),
            f(self.scale[1]),
            f(self.dst_norm[0]),
            f(self.dst_norm[1]),
            f(self.src_norm[0]),
            f(self.src_norm[1]),
            0,
            0,
            self.size[0],
            self.size[1],
            0,
            0,
            self.size[0],
            self.size[1],
            0,
            0,
        ]
    }
}

/// `NVSharpenUpdateConfig` (NIS_Config.h, SDK v1.0.3) for `sharpness`
/// (clamped to 0..=1), a `size` region of a `texture`-sized input and
/// output, in the HDR linear mode or not. `None` for an empty one.
pub(crate) fn config(
    sharpness: f32,
    size: [u32; 2],
    texture: [u32; 2],
    hdr: bool,
) -> Option<Config> {
    if size.contains(&0) || texture.contains(&0) {
        return None;
    }
    let sharpness = sharpness.clamp(0.0, 1.0);
    // 0..1 to -0.5..0.5, with other ranges below and above the middle: 0
    // sharpens (nearly) nothing, 1 does not over-sharpen.
    let slider = sharpness - 0.5;
    let max_scale = if slider >= 0.0 { 1.25 } else { 1.75 };
    let min_scale = if slider >= 0.0 { 1.25 } else { 1.0 };
    let limit_scale = if slider >= 0.0 { 1.25 } else { 1.0 };
    let detect_ratio = 2.0 * 1127.0 / 1024.0;
    let (
        detect_thres,
        min_contrast,
        max_contrast,
        strength_min,
        strength_max,
        limit_min,
        limit_max,
        start_y,
        end_y,
    ) = if hdr {
        (
            32.0 / 1024.0,
            1.5f32,
            5.0f32,
            (0.4 + slider * min_scale * 1.1f32).max(0.0),
            2.2 + slider * max_scale * 1.8,
            (0.10 + slider * limit_scale * 0.28f32).max(0.06),
            0.6 + slider * limit_scale * 0.6,
            0.3f32,
            0.5f32,
        )
    } else {
        (
            64.0 / 1024.0,
            2.0,
            10.0,
            (0.4 + slider * min_scale * 1.2f32).max(0.0),
            1.6 + slider * max_scale * 1.8,
            (0.14 + slider * limit_scale * 0.32f32).max(0.1),
            0.5 + slider * limit_scale * 0.6,
            0.45,
            0.9,
        )
    };
    let norm = [1.0 / texture[0] as f32, 1.0 / texture[1] as f32];
    Some(Config {
        detect_ratio,
        detect_thres,
        min_contrast_ratio: min_contrast,
        ratio_norm: 1.0 / (max_contrast - min_contrast),
        contrast_boost: 1.0,
        eps: 1.0 / 255.0,
        sharp_start_y: start_y,
        sharp_scale_y: 1.0 / (end_y - start_y),
        sharp_strength_min: strength_min,
        sharp_strength_scale: strength_max - strength_min,
        sharp_limit_min: limit_min,
        sharp_limit_scale: limit_max - limit_min,
        scale: [1.0, 1.0],
        dst_norm: norm,
        src_norm: norm,
        size,
    })
}

/// The shader's source: the SDK's `NIS_Main.hlsl` with `NIS_Scaler.h` put
/// in place of its `#include` (`crate::host::compile` has no include
/// handler) and the defines for sharpening only.
fn source(hdr: bool) -> String {
    let main = MAIN.replacen("#include \"NIS_Scaler.h\"", SCALER, 1);
    format!(
        "#define NIS_SCALER 0\n#define NIS_HDR_MODE {}\n#define NIS_BLOCK_WIDTH {BLOCK}\n#define NIS_BLOCK_HEIGHT {BLOCK}\n\
         #define NIS_THREAD_GROUP_SIZE {THREADS}\n#define NIS_USE_HALF_PRECISION 0\n{main}",
        u32::from(hdr)
    )
}

/// What one upscaling's pass does, decided from its output texture alone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Plan {
    pub strength: f32,
    pub hdr: bool,
    /// The format the copy is read as and the output written as.
    pub format: DXGI_FORMAT,
    pub groups: [u32; 2],
    pub config: Config,
}

/// Why an upscaling is not sharpened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Skip {
    /// The switch is 0: nothing is recorded.
    Off,
    /// The output cannot take the pass (said once).
    Unsupported(&'static str),
}

/// The pass for an upscaling at `strength` into the whole of `output` (its
/// description; in the unordered access state); `hdr` forces the mode.
pub(crate) fn plan(
    strength: f32,
    output: &D3D12_RESOURCE_DESC,
    hdr: Option<bool>,
) -> Result<Plan, Skip> {
    if strength.is_nan() || strength <= 0.0 {
        return Err(Skip::Off);
    }
    if output.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || output.MipLevels != 1
        || output.DepthOrArraySize != 1
        || output.SampleDesc.Count != 1
    {
        return Err(Skip::Unsupported(
            "the output is not a plain 2D texture (mips, array or samples)",
        ));
    }
    if output.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 == 0 {
        return Err(Skip::Unsupported("the output takes no unordered access"));
    }
    let Some(format) = shader_format(output.Format) else {
        return Err(Skip::Unsupported(
            "the output's format cannot be written by a shader",
        ));
    };
    let size = [
        u32::try_from(output.Width).unwrap_or(u32::MAX),
        output.Height,
    ];
    let hdr = hdr.unwrap_or_else(|| is_float(output.Format));
    let config = config(strength, size, size, hdr).ok_or(Skip::Unsupported("an empty output"))?;
    Ok(Plan {
        strength,
        hdr,
        format,
        groups: [size[0].div_ceil(BLOCK), size[1].div_ceil(BLOCK)],
        config,
    })
}

#[derive(Clone)]
struct Pipe {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

enum Built {
    Compiling,
    Ready(Pipe),
    Failed,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Built {}

/// The SDR and the HDR linear pass, made at the first ask on a thread of their own.
static PIPES: Mutex<[Option<Built>; 2]> = Mutex::new([None, None]);

/// The pass in the mode asked for, if made; the first ask starts making it.
fn pipe(device: &ID3D12Device, hdr: bool) -> Option<Pipe> {
    let mut pipes = PIPES.lock().unwrap_or_else(|e| e.into_inner());
    match &pipes[usize::from(hdr)] {
        Some(Built::Ready(p)) => return Some(p.clone()),
        Some(_) => return None,
        None => {}
    }
    pipes[usize::from(hdr)] = Some(Built::Compiling);
    drop(pipes);
    let device = device.clone();
    let device = SendDevice(device);
    let spawned = std::thread::Builder::new()
        .name("victory-sharpen-compile".into())
        .spawn(move || {
            let device = device;
            let made = make(&device.0, hdr);
            let mut pipes = PIPES.lock().unwrap_or_else(|e| e.into_inner());
            pipes[usize::from(hdr)] = Some(made.map_or(Built::Failed, Built::Ready));
        });
    if spawned.is_err() {
        PIPES.lock().unwrap_or_else(|e| e.into_inner())[usize::from(hdr)] = Some(Built::Failed);
    }
    None
}

struct SendDevice(ID3D12Device);
// SAFETY: D3D12 devices are free-threaded.
unsafe impl Send for SendDevice {}

fn mode_name(hdr: bool) -> &'static str {
    if hdr { "HDR linear" } else { "SDR" }
}

fn make(device: &ID3D12Device, hdr: bool) -> Option<Pipe> {
    use windows::core::s;
    let began = std::time::Instant::now();
    let made = crate::host::compile(&source(hdr), s!("main"), s!("cs_5_1")).and_then(|code| {
        let root = root_signature(device)?;
        // SAFETY: the description points at live data and never releases
        // its pointer.
        let pso = unsafe {
            device.CreateComputePipelineState::<ID3D12PipelineState>(
                &D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: code.as_ptr().cast(),
                        BytecodeLength: code.len(),
                    },
                    ..Default::default()
                },
            )?
        };
        Ok(Pipe { root, pso })
    });
    let ms = began.elapsed().as_secs_f64() * 1000.0;
    match made {
        Ok(p) => {
            tracing::info!(
                ms = format_args!("{ms:.0}"),
                mode = mode_name(hdr),
                "{SWITCH}: NIS sharpen shader made; upscalings are sharpened from now on"
            );
            Some(p)
        }
        Err(e) => {
            tracing::warn!(error = %e, mode = mode_name(hdr), "{SWITCH}: the NIS sharpen pass was not made; no sharpening");
            None
        }
    }
}

/// NIS_Main.hlsl's bindings: its constant buffer as root constants at b0,
/// a table of its input (t0) and output (u0), a linear clamping sampler at s0.
fn root_signature(device: &ID3D12Device) -> windows::core::Result<ID3D12RootSignature> {
    let views = [
        crate::stretch::range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 0),
        crate::stretch::range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1),
    ];
    let constants = D3D12_ROOT_PARAMETER {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        Anonymous: D3D12_ROOT_PARAMETER_0 {
            Constants: D3D12_ROOT_CONSTANTS {
                ShaderRegister: 0,
                RegisterSpace: 0,
                Num32BitValues: WORDS as u32,
            },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    crate::stretch::root_signature(
        device,
        &[
            constants,
            crate::stretch::table(&views, D3D12_SHADER_VISIBILITY_ALL),
        ],
        D3D12_SHADER_VISIBILITY_ALL,
        D3D12_ROOT_SIGNATURE_FLAG_NONE,
    )
}

/// Views are kept this many passes (two each): the title upscales once a
/// frame and keeps far fewer frames in flight.
const RING: u32 = 32;

struct Pass {
    views: ID3D12DescriptorHeap,
    step: u32,
    next: u32,
    /// The copy of the output, with the (width, height, format) it was made for.
    copy: Option<(ID3D12Resource, (u64, u32, i32))>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}

static PASS: Mutex<Option<Pass>> = Mutex::new(None);
static SHARPENED: AtomicU64 = AtomicU64::new(0);

/// Sharpens `output` (DLSS's, in the unordered access state) in `list`
/// right after the DLSS evaluation, when `VICTORY_SHARPEN` asks for it and
/// the pass is made. Leaves the output in the unordered access state; sets
/// the list's descriptor heap, compute root signature and pipeline and puts
/// none back (the caller replays the title's). True if recorded.
pub(crate) fn after_dlss(
    device: &ID3D12Device,
    list: &crate::host::HostList,
    output: &ID3D12Resource,
) -> bool {
    let strength = strength();
    if strength <= 0.0 {
        return false;
    }
    // SAFETY: a live resource.
    let desc = unsafe { output.GetDesc() };
    let plan = match plan(strength, &desc, hdr_switch()) {
        Ok(p) => p,
        Err(Skip::Off) => return false,
        Err(Skip::Unsupported(why)) => {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                tracing::warn!(
                    format = desc.Format.0,
                    "{SWITCH}: the DLSS output is not sharpened: {why}"
                )
            });
            return false;
        }
    };
    let Some(pipe) = pipe(device, plan.hdr) else {
        return false;
    };
    let recorded = record(device, list, output, &desc, &plan, &pipe);
    if recorded && SHARPENED.fetch_add(1, Relaxed) == 0 {
        tracing::info!(
            strength = plan.strength,
            format = desc.Format.0,
            mode = mode_name(plan.hdr),
            width = desc.Width,
            height = desc.Height,
            "{SWITCH}: first upscaling sharpened (NIS NVSharpen on the DLSS output, before tone mapping and the interface)"
        );
    }
    recorded
}

fn record(
    device: &ID3D12Device,
    list: &crate::host::HostList,
    output: &ID3D12Resource,
    desc: &D3D12_RESOURCE_DESC,
    plan: &Plan,
    pipe: &Pipe,
) -> bool {
    let mut pass = PASS.lock().unwrap_or_else(|e| e.into_inner());
    if pass.is_none() {
        // SAFETY: a plain description.
        let made = unsafe {
            device.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 2 * RING,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
        };
        match made {
            Ok(views) => {
                // SAFETY: a plain query.
                let step = unsafe {
                    device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
                };
                *pass = Some(Pass {
                    views,
                    step,
                    next: 0,
                    copy: None,
                });
            }
            Err(e) => {
                static SAID: std::sync::Once = std::sync::Once::new();
                SAID.call_once(|| tracing::warn!(error = %e, "{SWITCH}: no descriptor heap for the sharpen pass"));
                return false;
            }
        }
    }
    let Some(p) = pass.as_mut() else { return false };
    let key = (desc.Width, desc.Height, desc.Format.0);
    if p.copy.as_ref().is_none_or(|(_, k)| *k != key) {
        p.copy = None;
        let copy_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Alignment: 0,
            Width: desc.Width,
            Height: desc.Height,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: desc.Format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_NONE,
        };
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: plain descriptions; the out pointer is ours.
        let result = unsafe {
            device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &copy_desc,
                D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                None,
                &mut made,
            )
        };
        match (result, made) {
            (Ok(()), Some(texture)) => p.copy = Some((texture, key)),
            (result, _) => {
                static SAID: std::sync::Once = std::sync::Once::new();
                SAID.call_once(|| tracing::warn!(error = ?result.err(), "{SWITCH}: the sharpen copy texture was not made; no sharpening"));
                return false;
            }
        }
    }
    let Some((copy, _)) = p.copy.as_ref() else {
        return false;
    };
    let slot = p.next % RING;
    p.next = p.next.wrapping_add(1);
    let words = plan.config.words();
    let l = &list.list;
    // A copy remade at another size is released while lists that used the
    // old one may still run: each keeps it alive until it is reset.
    list.keep(copy);
    use crate::host::transition;
    let (uav, source, dest, read) = (
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        D3D12_RESOURCE_STATE_COPY_SOURCE,
        D3D12_RESOURCE_STATE_COPY_DEST,
        D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
    );
    let whole = |r: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed pointer; the location never releases it.
        pResource: unsafe { std::mem::transmute_copy(r) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: 0,
        },
    };
    // SAFETY: an open list; slots of our heap; live resources and objects
    // (the pass's own live as long as the process, the copy kept by the list).
    unsafe {
        l.ResourceBarrier(&[
            transition(output, uav, source),
            transition(copy, read, dest),
        ]);
        l.CopyTextureRegion(&whole(copy), 0, 0, 0, &whole(output), None);
        l.ResourceBarrier(&[
            transition(output, source, uav),
            transition(copy, dest, read),
        ]);
        let cpu = p.views.GetCPUDescriptorHandleForHeapStart();
        let gpu = p.views.GetGPUDescriptorHandleForHeapStart();
        let at = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: cpu.ptr + ((2 * slot + i) * p.step) as usize,
        };
        let srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: plan.format,
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_SRV {
                    MipLevels: 1,
                    ..Default::default()
                },
            },
        };
        device.CreateShaderResourceView(copy, Some(&srv), at(0));
        let uav_desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: plan.format,
            ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        device.CreateUnorderedAccessView(output, None, Some(&uav_desc), at(1));
        l.SetDescriptorHeaps(&[Some(p.views.clone())]);
        l.SetComputeRootSignature(&pipe.root);
        l.SetPipelineState(&pipe.pso);
        l.SetComputeRoot32BitConstants(0, WORDS as u32, words.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(
            1,
            D3D12_GPU_DESCRIPTOR_HANDLE {
                ptr: gpu.ptr + u64::from(2 * slot * p.step),
            },
        );
        l.Dispatch(plan.groups[0], plan.groups[1], 1);
        l.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::transmute_copy(output),
                }),
            },
        }]);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-5
    }

    fn texture(format: DXGI_FORMAT) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 1920,
            Height: 1080,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        }
    }

    #[test]
    fn the_switch_is_a_clamped_float_and_junk_is_off() {
        assert_eq!(parse("0.35"), 0.35);
        assert_eq!(parse(" 1 "), 1.0);
        assert_eq!(parse("2"), 1.0);
        assert_eq!(parse("-1"), 0.0);
        assert_eq!(parse(""), 0.0);
        assert_eq!(parse("on"), 0.0);
        assert_eq!(parse("NaN"), 0.0);
        assert_eq!(parse("inf"), 0.0);
        assert_eq!(f32::from_bits(strength_bits(None) as u32), 0.0);
        assert_eq!(f32::from_bits(strength_bits(Some("0.3")) as u32), 0.3);
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live(SWITCH, "0.4", strength, 0.0, 0.4);
    }

    /// NIS_Config.h's numbers at the middle of the slider, SDR and HDR linear.
    #[test]
    fn the_middle_matches_nis_config() {
        let c = config(0.5, [1920, 1080], [1920, 1080], false).unwrap();
        assert!(close(c.detect_ratio, 2.201_171_9));
        assert!(close(c.detect_thres, 0.0625));
        assert!(close(c.min_contrast_ratio, 2.0));
        assert!(close(c.ratio_norm, 0.125));
        assert!(close(c.contrast_boost, 1.0));
        assert!(close(c.eps, 1.0 / 255.0));
        assert!(close(c.sharp_start_y, 0.45));
        assert!(close(c.sharp_scale_y, 1.0 / 0.45));
        assert!(close(c.sharp_strength_min, 0.4));
        assert!(close(c.sharp_strength_scale, 1.2));
        assert!(close(c.sharp_limit_min, 0.14));
        assert!(close(c.sharp_limit_scale, 0.36));
        assert_eq!(c.scale, [1.0, 1.0]);
        assert!(close(c.src_norm[0], 1.0 / 1920.0) && close(c.dst_norm[1], 1.0 / 1080.0));
        let h = config(0.5, [1920, 1080], [1920, 1080], true).unwrap();
        assert!(close(h.detect_thres, 32.0 / 1024.0));
        assert!(close(h.min_contrast_ratio, 1.5));
        assert!(close(h.ratio_norm, 1.0 / 3.5));
        assert!(close(h.sharp_start_y, 0.3));
        assert!(close(h.sharp_scale_y, 5.0));
        assert!(close(h.sharp_strength_min, 0.4));
        assert!(close(h.sharp_strength_scale, 1.8));
        assert!(close(h.sharp_limit_min, 0.10));
        assert!(close(h.sharp_limit_scale, 0.5));
    }

    #[test]
    fn the_ends_of_the_slider() {
        let lo = config(0.0, [8, 8], [8, 8], false).unwrap();
        assert!(close(lo.sharp_strength_min, 0.0));
        assert!(close(lo.sharp_strength_scale, 0.025));
        assert!(close(lo.sharp_limit_min, 0.1));
        assert!(close(lo.sharp_limit_scale, 0.1));
        let hi = config(1.0, [8, 8], [8, 8], false).unwrap();
        assert!(close(hi.sharp_strength_min, 1.15));
        assert!(close(hi.sharp_strength_scale, 2.725 - 1.15));
        assert!(close(hi.sharp_limit_min, 0.34));
        assert!(close(hi.sharp_limit_scale, 0.875 - 0.34));
        assert_eq!(config(7.0, [8, 8], [8, 8], false), Some(hi));
        let mut strengths = [0.0, 0.2, 0.35, 0.5, 0.7, 1.0]
            .map(|s| config(s, [8, 8], [8, 8], true).unwrap().sharp_strength_min);
        let sorted = strengths;
        strengths.sort_by(f32::total_cmp);
        assert_eq!(strengths, sorted, "stronger values sharpen more");
        assert_eq!(config(0.5, [0, 8], [8, 8], false), None);
    }

    /// The words are NIS_Main.hlsl's constant buffer, in its order.
    #[test]
    fn the_words_follow_the_constant_buffer() {
        let c = config(0.5, [1600, 900], [1920, 1080], false).unwrap();
        let w = c.words();
        assert_eq!(f32::from_bits(w[0]), c.detect_ratio);
        assert_eq!(f32::from_bits(w[7]), c.sharp_scale_y);
        assert_eq!(f32::from_bits(w[11]), c.sharp_limit_scale);
        assert_eq!(f32::from_bits(w[16]), 1.0 / 1920.0);
        assert_eq!(&w[18..26], &[0, 0, 1600, 900, 0, 0, 1600, 900]);
        let cb = &MAIN[MAIN.find("cbuffer cb").unwrap()..];
        let cb = &cb[..cb.find("};").unwrap()];
        assert_eq!(cb.matches(';').count(), WORDS);
        assert!(cb.trim_end().ends_with("float reserved1;"));
    }

    #[test]
    fn off_is_not_recorded_and_the_mode_follows_the_format() {
        let float = texture(DXGI_FORMAT_R16G16B16A16_FLOAT);
        assert_eq!(plan(0.0, &float, None), Err(Skip::Off));
        assert_eq!(plan(f32::NAN, &float, None), Err(Skip::Off));
        let p = plan(0.35, &float, None).unwrap();
        assert!(p.hdr);
        assert_eq!(p.groups, [60, 34]);
        assert_eq!(p.format, DXGI_FORMAT_R16G16B16A16_FLOAT);
        assert_eq!(
            plan(0.35, &texture(DXGI_FORMAT_R16G16B16A16_TYPELESS), None)
                .unwrap()
                .format,
            DXGI_FORMAT_R16G16B16A16_FLOAT
        );
        assert!(!plan(0.35, &float, Some(false)).unwrap().hdr);
        assert!(
            !plan(0.35, &texture(DXGI_FORMAT_R8G8B8A8_UNORM), None)
                .unwrap()
                .hdr
        );
        assert!(
            plan(0.35, &texture(DXGI_FORMAT_R11G11B10_FLOAT), None)
                .unwrap()
                .hdr
        );
    }

    #[test]
    fn unsupported_outputs_are_skipped() {
        let float = texture(DXGI_FORMAT_R16G16B16A16_FLOAT);
        let unsupported = |r: Result<Plan, Skip>| matches!(r, Err(Skip::Unsupported(_)));
        assert!(unsupported(plan(
            0.5,
            &D3D12_RESOURCE_DESC {
                MipLevels: 2,
                ..float
            },
            None
        )));
        assert!(unsupported(plan(
            0.5,
            &D3D12_RESOURCE_DESC {
                Flags: D3D12_RESOURCE_FLAG_NONE,
                ..float
            },
            None
        )));
        assert!(unsupported(plan(
            0.5,
            &texture(DXGI_FORMAT_R8G8B8A8_UNORM_SRGB),
            None
        )));
        assert!(unsupported(plan(
            0.5,
            &D3D12_RESOURCE_DESC { Width: 0, ..float },
            None
        )));
    }

    #[test]
    fn the_source_is_assembled_from_the_sdk() {
        for hdr in [false, true] {
            let s = source(hdr);
            assert!(!s.contains("#include"));
            assert!(s.contains("void NVSharpen(NVU2 blockIdx, NVU threadIdx)"));
            assert!(s.starts_with("#define NIS_SCALER 0\n"));
            assert!(s.contains(&format!("#define NIS_HDR_MODE {}\n", u32::from(hdr))));
        }
        assert!(
            SCALER.contains("NVIDIA Image Scaling SDK  - v1.0.3")
                && SCALER.contains("The MIT License")
        );
    }

    /// Both modes compile with the system's compiler (on the CPU: no card).
    #[test]
    fn both_modes_compile() {
        use windows::core::s;
        for hdr in [false, true] {
            let code = crate::host::compile(&source(hdr), s!("main"), s!("cs_5_1"))
                .unwrap_or_else(|e| panic!("hdr={hdr}: {e}"));
            assert_eq!(&code[..4], b"DXBC");
        }
    }
}
