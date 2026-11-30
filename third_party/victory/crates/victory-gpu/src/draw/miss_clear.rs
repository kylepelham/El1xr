//! `VICTORY_RAYMISS_CLEAR=1` (off by default, live): in place of a dispatch of the reflections'
//! miss program that `VICTORY_RAYMISS_LEAVE_OUT` leaves out, its image is cleared to zero. Left
//! out, the texels the screen-space passes resolve nothing for keep what the memory held before
//! (earlier frames, or another target's bytes where targets share memory): red, green and blue
//! blocks and glitter on windows and car glass, which the title draws in the opaque layer with
//! the floors. Cleared, they get no reflected light, and the floors keep the white-grain fix.
//!
//! Port of trustno1-coder/VIctory-NVIDIA PR #2764 (milesah3ad), #2872 (Kam471) and #3411
//! commit 4, GPL-3.0-or-later.

use super::*;

/// Whether `VICTORY_RAYMISS_CLEAR=1`.
pub(crate) fn miss_clear_on() -> bool {
    static SET: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_RAYMISS_CLEAR");
    SET.get_bool()
}

/// DXGI_FORMAT_R11G11B10_FLOAT: the miss program's image where it is not at the usual place.
const MISS_FORMAT: i32 = 26;

impl State {
    /// In place of a left-out dispatch of the miss program `p`, with `VICTORY_RAYMISS_CLEAR=1`:
    /// its image (the view at `crate::ambient::MISS_LIGHT`, else the first 2D R11G11B10 image
    /// it writes through its tables) cleared to zero. Whether it was.
    pub(super) fn clear_left_out_miss(&mut self, list: &HostList, p: &HostPipeline) -> bool {
        if !miss_clear_on() {
            return false;
        }
        let Some(stage) = p.stages.first() else {
            return false;
        };
        let images: Vec<(u64, View, This, (u8, u32))> = stage
            .translated()
            .used
            .iter()
            .filter(|u| u.kind == ResourceType::Uav && u.root == RootType::Table)
            .filter_map(|u| {
                let Some(&Root::Table(table)) = self.roots_ref(true).get(usize::from(u.slot))
                else {
                    return None;
                };
                let gpu = table + u64::from(u.table_offset_dwords) * 4;
                let view = crate::descriptor::view(gpu)?;
                let View::Unordered(r, ..) = view else {
                    return None;
                };
                (r != 0).then_some((gpu, view, r as This, (u.slot, u.table_offset_dwords)))
            })
            .collect();
        let usual = images
            .iter()
            .position(|i| i.3 == crate::ambient::MISS_LIGHT);
        let at = usual.or_else(|| {
            images.iter().position(|i| {
                crate::resource::host_resource(i.2).is_some_and(|host| {
                    // SAFETY: a live resource.
                    let desc = unsafe { host.GetDesc() };
                    desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
                        && desc.Format.0 == MISS_FORMAT
                })
            })
        });
        let Some((gpu, view, resource, _)) = at.map(|i| images[i].clone()) else {
            once!(
                "reflections' miss program left out, its image not found: left as it was (VICTORY_RAYMISS_CLEAR)"
            );
            return false;
        };
        let cleared = crate::list::uav_clear::record(
            list,
            self,
            gpu,
            &view,
            Some(resource),
            &[0; 4],
            &[],
            true,
        );
        if cleared {
            once!(
                "reflections' miss program left out: its image cleared to zero instead (VICTORY_RAYMISS_CLEAR=1)"
            );
        } else {
            once!(
                "reflections' miss program left out, its image could not be cleared: left as it was (VICTORY_RAYMISS_CLEAR)"
            );
        }
        cleared
    }
}
