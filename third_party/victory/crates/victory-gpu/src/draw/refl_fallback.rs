//! (El1xr #425) draw.rs's part of `crate::reflect_fallback` (`VICTORY_REFLECT_FALLBACK`): the
//! class image of the title's fallback programs found as `ambient` finds its images, the pass
//! recorded before such a program's dispatch, and the line naming what those programs bind.
//! After crbns/victory-tapin r35 `draw/refl.rs` (GPL-3.0-or-later).

use super::*;
use crate::reflect_fallback::{self, Note};

impl State {
    /// The view program `p` has at `at` of its tables: the host texture's description, a
    /// handle of the view in the heap the list has set, and the host texture (for the line).
    fn refl_entry(
        &self,
        p: &HostPipeline,
        kind: ResourceType,
        (slot, offset): (u8, u32),
    ) -> Option<(D3D12_RESOURCE_DESC, D3D12_GPU_DESCRIPTOR_HANDLE, usize)> {
        let t = p.stages.first()?.translated();
        t.used.iter().find(|u| {
            u.kind == kind
                && u.root == RootType::Table
                && (u.slot, u.table_offset_dwords) == (slot, offset)
        })?;
        let heap = (self.heaps[0] != 0)
            .then(|| crate::descriptor::heap(self.heaps[0] as This).host())
            .flatten()?;
        let Some(Root::Table(table)) = self.roots_ref(true).get(usize::from(slot)) else {
            return None;
        };
        let view = crate::descriptor::view(table + u64::from(offset) * 4)?;
        let view = crate::descriptor::host::placed_texture(&view).unwrap_or(view);
        let (View::Shader(resource, _) | View::Unordered(resource, ..)) = view else {
            return None;
        };
        let start = match self.ambient_tables.iter().find(|m| m.0 == slot) {
            Some(m) => m.1,
            None => self.user_value(true, slot, RootType::Table, 0),
        };
        let host = crate::resource::host_resource(resource as This)?;
        // SAFETY: a live resource.
        let desc = unsafe { host.GetDesc() };
        Some((
            desc,
            heap.gpu_handle((start + offset * 4) / 32),
            host.as_raw() as usize,
        ))
    }

    /// Once per program: what `p` binds in its tables (size, format, dimension and host
    /// texture of each view), so that a run tells where the class image is.
    fn refl_note_tables(&self, p: &HostPipeline, what: &str) {
        let Some(t) = p.stages.first().map(|s| s.translated()) else {
            return;
        };
        let held: Vec<String> = t
            .used
            .iter()
            .filter(|u| {
                u.root == RootType::Table && matches!(u.kind, ResourceType::Uav | ResourceType::Srv)
            })
            .map(|u| {
                let at = (u.slot, u.table_offset_dwords);
                match self.refl_entry(p, u.kind, at) {
                    Some((d, _, r)) => format!(
                        "{:?}{:?} {}x{}x{} f{} dim{} #{:x}",
                        u.kind,
                        at,
                        d.Width,
                        d.Height,
                        d.DepthOrArraySize,
                        d.Format.0,
                        d.Dimension.0,
                        r
                    ),
                    None => format!("{:?}{:?} -", u.kind, at),
                }
            })
            .collect();
        reflect_fallback::note_tables(&format!("{what} [{}]", p.name), &held.join("; "));
    }

    /// Before the binding of a dispatch of `p` (direct or indirect): if it is the title's
    /// fallback program of the glass or the water layer and the switch is on, `p` is bound,
    /// named once, and with its layer wanted the pass that makes the layer's traced texels
    /// fallback texels is recorded. The compute root signature and pipeline are then set again
    /// by the caller's bind. A `p` that cannot be bound is left to that bind, which drops it.
    pub(super) fn refl_fallback(&mut self, list: &HostList, p: &HostPipeline) {
        let Some(layer) = p
            .stages
            .first()
            .and_then(|s| reflect_fallback::layer_of(&s.shader))
        else {
            return;
        };
        if !self.bind(list, p, true) {
            return;
        }
        self.refl_note_tables(p, &format!("{} after pre-pass {:?}", layer.program(), self.ray_pre_pass));
        if !reflect_fallback::wanted(layer) {
            return;
        }
        // The class image: a 2D 32-bit integer image (R32_TYPELESS or R32_UINT).
        let found = self
            .refl_entry(p, ResourceType::Uav, reflect_fallback::CLASS)
            .filter(|(d, _, _)| {
                d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D && matches!(d.Format.0, 39 | 42)
            });
        let Some((d, handle, _)) = found else {
            once!(
                ?layer,
                "reflections from the title's probes: a fallback program whose class image was not found"
            );
            reflect_fallback::note(Note::NoImage(layer));
            return;
        };
        if !reflect_fallback::before_fallback(list, layer, handle, [d.Width as u32, d.Height]) {
            reflect_fallback::note(Note::NoImage(layer));
            return;
        }
        reflect_fallback::note(Note::Made(layer));
        // The pass set its own root signature and pipeline.
        self.host_pipeline = 0;
        self.host_roots[1] = 0;
    }
}
