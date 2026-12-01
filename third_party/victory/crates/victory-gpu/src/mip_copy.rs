//! (El1xr #425) `VICTORY_MIP_COPY_STATE=1` (live, off by default): a title copy between two
//! subresources of one texture (a mip into another, a slice into another) reads its source in
//! `COPY_SOURCE`.
//!
//! `copy_texture_region` (`list.rs`) moves the source texture to `COPY_SOURCE` and then the
//! destination to `COPY_DEST`, both for the whole resource. When both are the same texture the
//! second move takes the source subresource with it, and the copy reads a subresource in
//! `COPY_DEST`: a debug-layer error at submission, and what the copy reads is undefined. With
//! the switch, around such a copy only the source subresource goes `COPY_DEST -> COPY_SOURCE`
//! and back, so the texture's tracked state (`COPY_DEST`, whole) stays true.
//!
//! After trustno1-coder/VIctory-NVIDIA PR #3816 (senduora), GPL-3.0.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_MIP_COPY_STATE");
static COPIES: AtomicU64 = AtomicU64::new(0);

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Whether a copy needs the source subresource moved: one texture on both sides
/// (`same_texture`, both subresource locations), another subresource, the destination's legal
/// copy state `COPY_DEST` (`dest_state`: a texture the host may use in any state needs no
/// barrier), and a real subresource index.
pub(crate) fn between(same_texture: bool, src: u32, dst: u32, dest_state: u32) -> bool {
    same_texture && src != dst && src != u32::MAX && dest_state == D3D12_RESOURCE_STATE_COPY_DEST.0 as u32
}

/// The barrier moving subresource `sub` of `texture` from `before` to `after`.
pub(crate) fn barrier(
    texture: &ID3D12Resource,
    sub: u32,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: a borrowed pointer copy; the barrier does not outlive the call.
                pResource: unsafe { std::mem::transmute_copy(texture) },
                Subresource: sub,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

/// Records the copy `copy` with subresource `sub` of `texture` moved to `COPY_SOURCE` before it
/// and back to `COPY_DEST` after.
///
/// # Safety
/// `list` is open, `texture` live and in `COPY_DEST` as a whole.
pub(crate) unsafe fn around(list: &ID3D12GraphicsCommandList, texture: &ID3D12Resource, sub: u32, copy: impl FnOnce()) {
    // SAFETY: as the caller promises.
    unsafe {
        list.ResourceBarrier(&[barrier(texture, sub, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        copy();
        list.ResourceBarrier(&[barrier(texture, sub, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST)]);
    }
    COPIES.fetch_add(1, Relaxed);
}

/// Logs the copies on the frame-meter cadence while the switch is on, and starts them over.
pub(crate) fn log(frames: f64) {
    if !on() || frames <= 0.0 {
        return;
    }
    let n = COPIES.swap(0, Relaxed);
    if n > 0 {
        tracing::info!(
            "copies between subresources of one texture with the source moved to COPY_SOURCE (VICTORY_MIP_COPY_STATE), per frame: {:.2}",
            n as f64 / frames
        );
    }
}

#[cfg(test)]
mod tests;
