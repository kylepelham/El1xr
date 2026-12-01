//! `VICTORY_ALIAS_REFIT=1` (live): an alias copy's layouts ([`super::alias`], kept per placed
//! view in `THROUGH`) are made again when the two textures they were made for changed. They were
//! kept by the view alone; the texture the view is read from is the newest the host writes at its
//! memory, and one the title made there later, of the same size, may be of another format of the
//! same width, or the view's host copy may have fewer levels. The copy into the old layouts is one
//! the host refuses: the list does not close (E_INVALIDARG, `did not close (0x80070057)`), a crash
//! seen at the chapter 2 load, on an RTX 4070 Ti SUPER among others (trustno1 #3776, Lyrnc;
//! reports #3135, #3254).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;

/// One part of an alias copy: its layout in the written texture's format, then in the read one's.
pub(super) type AliasPart = (
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
);

pub(super) fn on() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_ALIAS_REFIT");
    ON.get_bool()
}

/// Levels times layers of a texture of `d` (a volume's slices are one part).
pub(super) fn parts_of(d: &D3D12_RESOURCE_DESC) -> u32 {
    let layers = if d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D {
        1
    } else {
        u32::from(d.DepthOrArraySize)
    };
    u32::from(d.MipLevels) * layers
}

/// Whether layouts `parts` (and a buffer, `buffered`) still hold for copies from a written texture
/// of `written` into the view's texture of `read`: as many parts on both sides, each side's format
/// the one its layouts name, and a buffer exactly when the formats do not copy straight across
/// (`direct`).
pub(super) fn fits(
    parts: &[AliasPart],
    buffered: bool,
    written: &D3D12_RESOURCE_DESC,
    read: &D3D12_RESOURCE_DESC,
    direct: bool,
) -> bool {
    let Some((w, r)) = parts.first() else {
        return false;
    };
    parts.len() == parts_of(written) as usize
        && parts.len() == parts_of(read) as usize
        && w.Footprint.Format == written.Format
        && r.Footprint.Format == read.Format
        && buffered != direct
}

static STALE: AtomicU64 = AtomicU64::new(0);

/// Says that layouts kept for `view` were made for other textures and are made again (the first 8
/// times, then at powers of two).
pub(super) fn stale(
    view: usize,
    parts: &[AliasPart],
    written: &D3D12_RESOURCE_DESC,
    read: &D3D12_RESOURCE_DESC,
) {
    let n = STALE.fetch_add(1, Relaxed) + 1;
    if n <= 8 || n.is_power_of_two() {
        tracing::info!(
            times = n,
            view = format_args!("{view:#x}"),
            parts = parts.len(),
            made_for = ?parts.first().map(|(w, r)| (w.Footprint.Format.0, r.Footprint.Format.0)),
            formats_now = ?(written.Format.0, read.Format.0),
            parts_now = ?(parts_of(written), parts_of(read)),
            "alias refit (VICTORY_ALIAS_REFIT=1): an alias copy's layouts were made for other textures: made again (trustno1 #3776)"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Dxgi::Common::*;

    fn texture(format: DXGI_FORMAT, levels: u16) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 256,
            Height: 256,
            DepthOrArraySize: 1,
            MipLevels: levels,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..Default::default()
        }
    }

    /// The layouts `alias` makes for `written` into `read`: one pair a level.
    fn layouts(written: &D3D12_RESOURCE_DESC, read: &D3D12_RESOURCE_DESC) -> Vec<AliasPart> {
        let part = |d: &D3D12_RESOURCE_DESC, level: u32| D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: 0,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                Format: d.Format,
                Width: (d.Width >> level) as u32,
                Height: d.Height >> level,
                Depth: 1,
                RowPitch: 1024,
            },
        };
        (0..u32::from(written.MipLevels))
            .map(|level| (part(written, level), part(read, level)))
            .collect()
    }

    #[test]
    fn the_switch_is_live_and_off_by_default() {
        victory_core::settings::check_live("VICTORY_ALIAS_REFIT", "1", on, false, true);
    }

    #[test]
    fn layouts_hold_only_for_the_textures_they_were_made_for() {
        let written = texture(DXGI_FORMAT_R32_UINT, 3);
        let read = texture(DXGI_FORMAT_R9G9B9E5_SHAREDEXP, 3);
        let parts = layouts(&written, &read);
        assert!(fits(&parts, true, &written, &read, false));
        // another target at the view's memory, of the same size and width
        let other = texture(DXGI_FORMAT_R16G16_FLOAT, 3);
        assert!(!fits(&parts, true, &other, &read, false));
        // the same format with another level count, either side
        assert!(!fits(
            &parts,
            true,
            &texture(DXGI_FORMAT_R32_UINT, 2),
            &read,
            false
        ));
        assert!(!fits(
            &parts,
            true,
            &written,
            &texture(DXGI_FORMAT_R9G9B9E5_SHAREDEXP, 1),
            false
        ));
        // a buffer exactly when the copy is not direct
        assert!(!fits(&parts, false, &written, &read, false));
        assert!(fits(&parts, false, &written, &read, true));
        assert!(!fits(&parts, true, &written, &read, true));
        assert!(!fits(&[], true, &written, &read, false));
    }

    #[test]
    fn a_volume_is_one_part_a_level_and_an_array_one_a_layer() {
        let mut d = texture(DXGI_FORMAT_R32_UINT, 4);
        d.DepthOrArraySize = 6;
        assert_eq!(parts_of(&d), 24);
        d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE3D;
        assert_eq!(parts_of(&d), 4);
    }
}
