//! (lowmem #463) `VICTORY_RESIDENCY_PRIORITY=1` (restart, off by default): the host copies of
//! render targets, depth and memory shaders write, when committed in the card's memory, get
//! `D3D12_RESIDENCY_PRIORITY_HIGH`. Past its budget Windows moves some of the card's memory into
//! the PC's; with every priority normal it moved render targets too, which every frame reads and
//! writes again, where textures the title fills could go first. A hint only: nothing reads or
//! writes differently, and a card under its budget pages nothing.
//!
//! Port of trustno1-coder/VIctory-NVIDIA PR #3804 (RomanFama592, GPL-3.0): RTX 4060 Ti 8 GB,
//! 3.4 -> 14.9 fps and 181 -> 2.3 ms of GPU a frame. Opt-in there too: on a 16 GB-RAM laptop a
//! tester saw the device removed after a 9 s frame (what Windows pages goes to the PC's
//! memory). Placed and reserved textures keep their heap's priority. Line: `residency priority`.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE, D3D12_HEAP_TYPE_CUSTOM, D3D12_HEAP_TYPE_DEFAULT,
    D3D12_MEMORY_POOL, D3D12_MEMORY_POOL_L1, D3D12_RESIDENCY_PRIORITY,
    D3D12_RESIDENCY_PRIORITY_HIGH, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
    D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    D3D12_RESOURCE_FLAGS, ID3D12Device1, ID3D12Pageable, ID3D12Resource,
};
use windows::core::Interface;

static GIVEN: AtomicU64 = AtomicU64::new(0);

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        victory_core::settings::get("VICTORY_RESIDENCY_PRIORITY").is_some_and(|v| v.trim() == "1")
    })
}

/// The priority a resource of `flags` in a heap of `kind` and `pool` gets, if not normal.
fn priority(
    flags: D3D12_RESOURCE_FLAGS,
    kind: D3D12_HEAP_TYPE,
    pool: D3D12_MEMORY_POOL,
) -> Option<D3D12_RESIDENCY_PRIORITY> {
    let written = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
        | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL
        | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    let on_card = kind == D3D12_HEAP_TYPE_DEFAULT
        || (kind == D3D12_HEAP_TYPE_CUSTOM && pool == D3D12_MEMORY_POOL_L1);
    (on_card && (flags & written).0 != 0).then_some(D3D12_RESIDENCY_PRIORITY_HIGH)
}

/// Gives a new host texture its priority. Failures change nothing.
pub(crate) fn made(texture: &ID3D12Resource) {
    if !on() {
        return;
    }
    let mut heap = D3D12_HEAP_PROPERTIES::default();
    // SAFETY: a live resource; fails for placed and reserved ones.
    if unsafe { texture.GetHeapProperties(Some(&mut heap), None) }.is_err() {
        return;
    }
    // SAFETY: a live resource.
    let flags = unsafe { texture.GetDesc() }.Flags;
    let Some(priority) = priority(flags, heap.Type, heap.MemoryPoolPreference) else {
        return;
    };
    // SAFETY: a live resource.
    let Ok(device) = (unsafe {
        let mut device: Option<ID3D12Device1> = None;
        texture.GetDevice(&mut device).map(|()| device)
    }) else {
        return;
    };
    let (Some(device), Ok(pageable)) = (device, texture.cast::<ID3D12Pageable>()) else {
        return;
    };
    let objects = [Some(pageable)];
    // SAFETY: one live object and one priority.
    if unsafe { device.SetResidencyPriority(1, objects.as_ptr(), &priority) }.is_ok() {
        let n = GIVEN.fetch_add(1, Relaxed) + 1;
        if n.is_power_of_two() {
            tracing::info!(
                so_far = n,
                "residency priority high for render targets, depth and memory shaders write (VICTORY_RESIDENCY_PRIORITY)"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_HEAP_TYPE_UPLOAD, D3D12_MEMORY_POOL_L0, D3D12_MEMORY_POOL_UNKNOWN,
        D3D12_RESOURCE_FLAG_NONE,
    };

    #[test]
    fn only_memory_the_card_writes_on_the_card_is_raised() {
        let rt = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
        let high = Some(D3D12_RESIDENCY_PRIORITY_HIGH);
        assert_eq!(
            priority(rt, D3D12_HEAP_TYPE_DEFAULT, D3D12_MEMORY_POOL_UNKNOWN),
            high
        );
        assert_eq!(
            priority(
                D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
                D3D12_HEAP_TYPE_DEFAULT,
                D3D12_MEMORY_POOL_UNKNOWN
            ),
            high
        );
        assert_eq!(
            priority(
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                D3D12_HEAP_TYPE_CUSTOM,
                D3D12_MEMORY_POOL_L1
            ),
            high
        );
        assert_eq!(
            priority(
                D3D12_RESOURCE_FLAG_NONE,
                D3D12_HEAP_TYPE_DEFAULT,
                D3D12_MEMORY_POOL_UNKNOWN
            ),
            None
        );
        assert_eq!(
            priority(rt, D3D12_HEAP_TYPE_CUSTOM, D3D12_MEMORY_POOL_L0),
            None,
            "the PC's memory"
        );
        assert_eq!(
            priority(rt, D3D12_HEAP_TYPE_UPLOAD, D3D12_MEMORY_POOL_UNKNOWN),
            None
        );
    }
}
