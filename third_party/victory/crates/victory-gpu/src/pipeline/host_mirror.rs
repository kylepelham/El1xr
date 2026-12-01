//! (mirrorfix, #532) `VICTORY_MIRROR_FIX=1` (restart): the title's planar mirror composite,
//! `PS_ResolvePortalReflection`, gets its pipeline with the stencil test always passing.
//!
//! The composite samples the mirror image (`ps_mirror_taa_default`'s output) and writes it into
//! the screen reflection signal through UAVs, under a stencil test `EQUAL` 6 with read mask 7 on
//! the main depth. At the mirror's pixels the main depth's stencil holds 0x00, 0x08 or 0x48
//! (low bits 0, never 6), so the composite writes nothing and the mirror, which shows only its
//! reflection (albedo 0), stays black. The composite's own program tests that each pixel lies on
//! the mirror's plane and inside its edges, and its mesh covers only the mirror.

use std::sync::Arc;
use windows::Win32::Graphics::Direct3D12::D3D12_COMPARISON_FUNC_ALWAYS;

use super::super::Shader;
use super::GraphicsState;

/// The state `g` with the stencil test always passing, if `VICTORY_MIRROR_FIX` is on and `shaders`
/// are the mirror composite's (a mesh pipeline: no input elements); else none.
pub(super) fn unstenciled(g: &GraphicsState, shaders: &[Arc<Shader>]) -> Option<GraphicsState> {
    if !crate::mirror_watch::fix_on() || !g.inputs.is_empty() || !g.depth.StencilEnable.as_bool() {
        return None;
    }
    let pixel = shaders.iter().find(|s| s.stage == "pixel")?;
    if !crate::mirror_watch::unstenciled(&pixel.camera_name()) {
        return None;
    }
    let mut depth = g.depth;
    depth.FrontFace.StencilFunc = D3D12_COMPARISON_FUNC_ALWAYS;
    depth.BackFace.StencilFunc = D3D12_COMPARISON_FUNC_ALWAYS;
    tracing::info!(pixel = %pixel.hash, "mirror fix: the mirror composite's stencil test always passes");
    Some(GraphicsState {
        blend: g.blend,
        sample_mask: g.sample_mask,
        rasterizer: g.rasterizer,
        depth,
        depth_bounds: g.depth_bounds,
        inputs: Vec::new(),
        names: Vec::new(),
        strip_cut: g.strip_cut,
        topology: g.topology,
        targets: g.targets,
        depth_format: g.depth_format,
        samples: g.samples,
    })
}
