//! (El1xr #425) `VICTORY_REFLECT_FALLBACK` (off by default, live): glass and water lit
//! by the title's own reflection probes instead of the traces' nothing.
//!
//! The title traces reflections in layers, each with an image of the reflected light (`u31`)
//! and one of what each texel is (`u37`, R32_UINT, at half the picture's size): opaque
//! surfaces, the alpha layer (glass, foam, wakes) and water. A texel's class word holds its
//! normal (bits 0 to 23), a few flags, and in its top bits how it is lit:
//! - `01` in bits 31..30 (`0x4000_0000`): a fallback texel. No ray is traced for it;
//!   `CS_DeferredFallbacksAlpha_SkyProbe` (b7953a05b189dfc1, test
//!   `(word & 0xE000_0000) == 0x4000_0000`) and `CS_DeferredFallbacksWater_SkyProbe`
//!   (8673201660135e58, test `(word & 0xF000_0000) == 0x4000_0000`) write the title's sky probe
//!   and reflection probes into `u31` and a hit distance of 10000 into `u32`; `CS_RayMiss`
//!   (`(word >> 30) != 1`) and the screen-space resolve leave it.
//! - anything else but `0xFFFF_FFFF` (no surface): traced. Without the structure builder every
//!   ray misses (`VICTORY_BVH_NO_HIT=1`), and the glass shows what the misses leave.
//!
//! With the switch, right before the title's fallback program of a layer runs, every traced
//! texel of that layer is made a fallback texel, so that program lights it from the title's
//! probes, as the console does for texels it does not trace. What a trace would have found
//! (the street behind the camera) is not there; the probes hold the sky and the baked
//! surroundings.
//!
//! With the launcher's keepers: `CS_RayMiss` of the alpha layer is left out already
//! (`VICTORY_RAYMISS_LEAVE_OUT=1`), so `alpha` changes glass from what the misses left to the
//! probes' light; `VICTORY_AMBIENT_REFLECT=2` still holds the resolved reflections to the light
//! around afterwards. Water's `CS_RayMiss` runs after its fallback program and leaves fallback
//! texels, so `water` replaces the sky light that `VICTORY_WATER_VBUFFER_MISS=1` lets it give
//! near water with the probes' light: try `alpha` with that keeper, `water`/`1` against it.
//!
//! Values: unset, `0`, `off`: nothing. `log`: only the lines naming what the two programs bind.
//! `1`, `on`, `both`: glass and water; `alpha`: the alpha layer only; `water`: water only.
//!
//! Port of crbns/victory-tapin r35 (`reflect.rs`, `draw/refl.rs`, `3dba942c`),
//! GPL-3.0-or-later; hooked before the binding here, so one hook serves direct and indirect
//! dispatches.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::s;

use crate::host::{HostList, host};
use crate::pipeline::Shader;

/// The title's two fallback programs, by the hashes of their containers.
const FALLBACK_ALPHA: &str = "b7953a05b189dfc1";
const FALLBACK_WATER: &str = "8673201660135e58";
/// Where both bind the class image (`u37`; the reflected light `u31` is at (1, 48)).
pub(crate) const CLASS: (u8, u32) = (1, 64);
/// A fallback texel's top bits.
#[cfg_attr(not(test), allow(dead_code))]
const FALLBACK: u32 = 0x4000_0000;
/// No surface.
#[cfg_attr(not(test), allow(dead_code))]
const NONE: u32 = 0xFFFF_FFFF;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub(crate) enum Layer {
    Alpha,
    Water,
}

impl Layer {
    /// The bits of a class word that stay: the alpha program tests bits 31..29, the water
    /// program 31..28.
    fn keep(self) -> u32 {
        match self {
            Layer::Alpha => 0x1FFF_FFFF,
            Layer::Water => 0x0FFF_FFFF,
        }
    }

    fn index(self) -> usize {
        match self {
            Layer::Alpha => 0,
            Layer::Water => 1,
        }
    }

    pub(crate) fn program(self) -> &'static str {
        match self {
            Layer::Alpha => "CS_DeferredFallbacksAlpha_SkyProbe",
            Layer::Water => "CS_DeferredFallbacksWater_SkyProbe",
        }
    }
}

/// A class word made a fallback texel's (as the pass, `to_fallback`, does): no surface (all
/// ones) and an empty word (0) stay.
#[cfg_attr(not(test), allow(dead_code))]
fn reclass(word: u32, layer: Layer) -> u32 {
    if word == NONE || word == 0 {
        word
    } else {
        (word & layer.keep()) | FALLBACK
    }
}

/// Whether the title's fallback program of `layer` takes the word as its own (its test).
#[cfg_attr(not(test), allow(dead_code))]
fn is_fallback(word: u32, layer: Layer) -> bool {
    word != NONE && (word & !layer.keep()) == FALLBACK
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct Set {
    log: bool,
    alpha: bool,
    water: bool,
}

fn parse(set: &str) -> Set {
    let all = |alpha, water| Set {
        log: true,
        alpha,
        water,
    };
    match set.trim().to_ascii_lowercase().as_str() {
        "log" => all(false, false),
        "alpha" => all(true, false),
        "water" => all(false, true),
        "1" | "on" | "both" => all(true, true),
        _ => Set::default(),
    }
}

impl Set {
    fn bits(self) -> u64 {
        u64::from(self.log) | u64::from(self.alpha) << 1 | u64::from(self.water) << 2
    }

    fn from_bits(bits: u64) -> Set {
        Set {
            log: bits & 1 != 0,
            alpha: bits & 2 != 0,
            water: bits & 4 != 0,
        }
    }
}

/// The switch, live.
static SET: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_REFLECT_FALLBACK", |v| parse(v.unwrap_or_default()).bits());

fn set() -> Set {
    let set = Set::from_bits(SET.get());
    static SAID: AtomicU64 = AtomicU64::new(0);
    if set.log && SAID.swap(set.bits(), Relaxed) != set.bits() {
        tracing::info!(
            alpha = set.alpha,
            water = set.water,
            "reflections of glass and water from the title's probes (VICTORY_REFLECT_FALLBACK): traced texels of these layers made fallback texels before the title's fallback program"
        );
    }
    set
}

/// Whether anything here runs (the lines at least).
pub(crate) fn on() -> bool {
    set().log
}

/// Whether the texels of `layer` are made fallback texels.
pub(crate) fn wanted(layer: Layer) -> bool {
    let s = set();
    match layer {
        Layer::Alpha => s.alpha,
        Layer::Water => s.water,
    }
}

/// The layer whose fallback program the hash or the name says.
fn layer_by(hash: &str, named: impl Fn(&[u8]) -> bool) -> Option<Layer> {
    if hash == FALLBACK_ALPHA || named(b"CS_DeferredFallbacksAlpha_SkyProbe") {
        Some(Layer::Alpha)
    } else if hash == FALLBACK_WATER || named(b"CS_DeferredFallbacksWater_SkyProbe") {
        Some(Layer::Water)
    } else {
        None
    }
}

/// The layer whose fallback program `shader` is, if it is one (switch on): by the hash of the
/// title's container, or by the program's name (other variants). Looked up once per shader.
pub(crate) fn layer_of(shader: &Shader) -> Option<Layer> {
    if !on() || shader.stage != "compute" {
        return None;
    }
    static SEEN: Mutex<Option<HashMap<String, Option<Layer>>>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let seen = seen.get_or_insert_with(HashMap::new);
    if let Some(layer) = seen.get(shader.hash.as_str()) {
        return *layer;
    }
    let layer = layer_by(&shader.hash, |name| shader.holds_name(name));
    if seen.len() < 65536 {
        seen.insert(shader.hash.clone(), layer);
    }
    layer
}

/// What came of a dispatch of a fallback program, counted for the line.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Note {
    /// Its traced texels made fallback texels.
    Made(Layer),
    /// Its class image was not found (or not a 2D 32-bit integer image), or the pass failed.
    NoImage(Layer),
}

static MADE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static MISSED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Counts a dispatch of a fallback program; every ten seconds a line.
pub(crate) fn note(note: Note) {
    let (to, layer) = match note {
        Note::Made(l) => (&MADE, l),
        Note::NoImage(l) => (&MISSED, l),
    };
    to[layer.index()].fetch_add(1, Relaxed);
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    let Some(since) = *last else {
        *last = Some(now);
        return;
    };
    if now.duration_since(since).as_secs_f32() < 10.0 {
        return;
    }
    *last = Some(now);
    let take = |a: &[AtomicU64; 2], i: usize| a[i].swap(0, Relaxed);
    tracing::info!(
        "reflections from the title's probes (VICTORY_REFLECT_FALLBACK) in the last {:.0} s: glass/alpha layer {} dispatches with traced texels made fallback texels, {} with no class image; water {} made, {} no class image",
        now.duration_since(since).as_secs_f32(),
        take(&MADE, 0),
        take(&MISSED, 0),
        take(&MADE, 1),
        take(&MISSED, 1),
    );
}

/// Once per program: the line naming what it binds (`tables`, made by draw.rs).
pub(crate) fn note_tables(what: &str, tables: &str) {
    static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.len() >= 32 || seen.iter().any(|w| w == what) {
        return;
    }
    seen.push(what.to_owned());
    tracing::info!(program = what, %tables, "reflections: what a fallback program of the glass or water layer binds (VICTORY_REFLECT_FALLBACK)");
}

const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=4, b0), DescriptorTable(UAV(u0))"
cbuffer Set : register(b0) { uint keep; uint pad0; uint pad1; uint pad2; };
RWTexture2D<uint> classes : register(u0);
// As `reclass` in reflect_fallback.rs.
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void to_fallback(uint3 at : SV_DispatchThreadID) {
    uint w, h;
    classes.GetDimensions(w, h);
    if (at.x >= w || at.y >= h) return;
    uint v = classes[at.xy];
    if (v == 0xFFFFFFFFu || v == 0u) return;
    uint now = (v & keep) | 0x40000000u;
    if (now != v) classes[at.xy] = now;
}
"#;

struct Pass {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

fn make(device: &ID3D12Device) -> windows::core::Result<Pass> {
    let code = crate::host::compile(SOURCE, s!("to_fallback"), s!("cs_5_1"))?;
    // SAFETY: the root signature is inside the shader; plain creations.
    unsafe {
        let root: ID3D12RootSignature = device.CreateRootSignature(0, &code)?;
        let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: code.as_ptr().cast(),
                BytecodeLength: code.len(),
            },
            ..Default::default()
        };
        let pso = device.CreateComputePipelineState(&desc)?;
        Ok(Pass { root, pso })
    }
}

fn pass() -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let host = host()?;
        make(&host.device)
            .inspect_err(|e| tracing::warn!(error = %e, "no reflections from the title's probes (VICTORY_REFLECT_FALLBACK)"))
            .ok()
    })
    .as_ref()
}

/// Before the title's fallback program of `layer`, in `list` with the title's view heap set
/// and that program bound (so the image is in the unordered access state): its class image
/// (`classes`, a view of it in that heap, `size` its size) made fallback texels where traced.
/// Replaces the list's compute root signature and pipeline; false if it recorded nothing.
pub(crate) fn before_fallback(
    list: &HostList,
    layer: Layer,
    classes: D3D12_GPU_DESCRIPTOR_HANDLE,
    size: [u32; 2],
) -> bool {
    if !wanted(layer) {
        return false;
    }
    let Some(pass) = pass() else {
        return false;
    };
    // SAFETY: an open list with the heap of the view set, the image in the unordered access
    // state the title's program is bound with.
    unsafe { record(&list.list, pass, layer, classes, size) };
    true
}

/// Records the pass over the class image `classes` (a view in the list's heap) of `size`.
///
/// # Safety
/// `l` is open, with the view's heap set, and the image in the unordered access state.
unsafe fn record(
    l: &ID3D12GraphicsCommandList,
    pass: &Pass,
    layer: Layer,
    classes: D3D12_GPU_DESCRIPTOR_HANDLE,
    size: [u32; 2],
) {
    let words = [layer.keep(), 0, 0, 0];
    let barrier = crate::indirect::uav_barrier();
    // SAFETY: as the caller promises.
    unsafe {
        l.ResourceBarrier(std::slice::from_ref(&barrier));
        l.SetComputeRootSignature(&pass.root);
        l.SetComputeRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, classes);
        l.SetPipelineState(&pass.pso);
        l.Dispatch(size[0].div_ceil(8), size[1].div_ceil(8), 1);
        l.ResourceBarrier(std::slice::from_ref(&barrier));
    }
}

#[cfg(test)]
mod tests;
