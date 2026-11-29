//! (El1xr) `VICTORY_UNORDERED_NOW_KB=<n>` (0, off, by default; 1024 is
//! trustno1-coder/VIctory-NVIDIA #1183's default): a small texture written
//! through unordered access alone gets its host copy when a view of it is
//! written into a view heap, instead of on its first use.
//!
//! A host copy is made when a list names its texture; a slot written with a
//! view of a texture that has none waits for it
//! (`crate::descriptor::wait_for`). A target or depth texture is always
//! named, by the list that binds it. One written through unordered access
//! may never be: the title's programs can take both the view they write and
//! the view they read from the heap by an index read from a buffer. The
//! tessellated terrain's virtual texture does: its page table (256x256
//! R16_UINT, six levels) is written by
//! `terrain_indirection_texture:CS_UpdateIndirection` and read by
//! `PS_TexturedDeferred` that way. Its slot waited for the whole run and
//! read as a null view, every lookup gave page 0: one tile of the atlas
//! repeated in strips over the ground next to water.
//!
//! The size keeps this to tables: of the textures nothing else made in
//! their measured session, 33 were under 1 MiB (1.9 MiB together), the
//! other six took 91 MiB.

use std::sync::atomic::{AtomicU64, Ordering};

use super::{BUFFER, ResourceDesc, element, resource};
use crate::object::This;

/// Whether a texture described by `desc` is made with its view: written
/// through unordered access alone (no target or depth flag), its texels
/// taking `most` bytes or fewer (all levels a third more than the first).
pub(super) fn made_with_view(desc: &ResourceDesc, most: u64) -> bool {
    const TARGET_DEPTH_UNORDERED: u32 = 0x7;
    const UNORDERED: u32 = 0x4;
    if desc.dimension == BUFFER || desc.flags & TARGET_DEPTH_UNORDERED != UNORDERED {
        return false;
    }
    let Some((bytes, block)) = element(desc.format) else {
        return false;
    };
    let first = desc.width.div_ceil(block)
        * u64::from(desc.height).div_ceil(block)
        * bytes
        * u64::from(desc.depth_or_array_size.max(1))
        * u64::from(desc.sample_count.max(1));
    let all = if desc.mip_levels == 1 {
        first
    } else {
        first + first / 3
    };
    all <= most
}

/// The most bytes for a setting in KiB; 0 (none) when unset.
fn most_of(kb: Option<u64>) -> u64 {
    kb.unwrap_or(0).min(1 << 20) << 10
}

/// The switch, read once: the most bytes a texture made with its view takes.
fn most() -> u64 {
    static MOST: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MOST.get_or_init(|| {
        let kb = std::env::var("VICTORY_UNORDERED_NOW_KB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok());
        let most = most_of(kb);
        if most > 0 {
            tracing::info!(
                "unordered-access textures of {} KiB or less get their host copies with their views (VICTORY_UNORDERED_NOW_KB)",
                most >> 10
            );
        }
        most
    })
}

/// Host copies made with their views since the start.
static MADE: AtomicU64 = AtomicU64::new(0);

/// Whether texture `this` gets its host copy now that a view of it was
/// written into a view heap ([`made_with_view`]); counted, the count logged
/// at powers of two.
pub(crate) fn made_with_its_view(this: This) -> bool {
    let most = most();
    if this.is_null() || most == 0 || !made_with_view(&resource(this).desc, most) {
        return false;
    }
    let n = MADE.fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        let d = &resource(this).desc;
        tracing::info!(
            "unordered now: {n} host copies made for small unordered-access textures when their views were written, since the start (last {}x{}x{} format {} levels {})",
            d.width,
            d.height,
            d.depth_or_array_size,
            d.format,
            d.mip_levels
        );
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desc(format: u32, width: u64, height: u32, levels: u16, flags: u32) -> ResourceDesc {
        ResourceDesc {
            dimension: 3,
            alignment: 0,
            width,
            height,
            depth_or_array_size: 1,
            mip_levels: levels,
            format,
            sample_count: 1,
            sample_quality: 0,
            layout: 0,
            flags,
        }
    }

    /// The terrain's page table (256x256 R16_UINT, six levels: 170 KiB) is
    /// made with its view; targets, depth, textures the title fills,
    /// buffers and textures over the limit are not.
    #[test]
    fn small_unordered_textures_are_made_with_their_views() {
        const R16_UINT: u32 = 57;
        let most = most_of(Some(1024));
        assert_eq!(most, 1 << 20);
        assert!(made_with_view(&desc(R16_UINT, 256, 256, 6, 0x4), most));
        assert!(
            !made_with_view(&desc(R16_UINT, 256, 256, 6, 0x5), most),
            "target"
        );
        assert!(
            !made_with_view(&desc(R16_UINT, 256, 256, 6, 0x6), most),
            "depth"
        );
        assert!(
            !made_with_view(&desc(R16_UINT, 256, 256, 6, 0), most),
            "the title fills it"
        );
        assert!(
            !made_with_view(&desc(28, 1024, 1024, 1, 0x4), most),
            "4 MiB"
        );
        assert!(
            made_with_view(&desc(28, 512, 512, 1, 0x4), most),
            "1 MiB exactly"
        );
        assert!(
            !made_with_view(&desc(28, 512, 512, 2, 0x4), most),
            "1 MiB and its levels"
        );
        let mut buffer = desc(0, 4096, 1, 1, 0x4);
        buffer.dimension = BUFFER;
        assert!(!made_with_view(&buffer, most));
        // Off: none.
        assert_eq!(most_of(None), 0);
        assert_eq!(most_of(Some(0)), 0);
        assert!(!made_with_view(
            &desc(R16_UINT, 256, 256, 6, 0x4),
            most_of(None)
        ));
    }
}
