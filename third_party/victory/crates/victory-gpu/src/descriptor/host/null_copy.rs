//! (tablereuse, #434) `VICTORY_NULL_COPY=1` (Live, off by default): a null shader view made
//! outside the table slot paths `VICTORY_TABLE_FAST_ALLOC` already covers (`descriptor::make`'s
//! fallbacks when a view cannot be made: no host copy yet, a refused or unknown view; a dynamic
//! block's first slot; a slot nulled by its record) is copied from one prebuilt null of its shape
//! instead of made by `CreateShaderResourceView`.
//!
//! Port of POMXARK/victory-pc-opt 7b3fec43 via CubeB/paradise-fork f34b36d1 (GPL-3.0): one null
//! SRV made once in a CPU heap and copied with `CopyDescriptorsSimple` (descriptor making 7.60 ->
//! 5.57 ms a frame there). Here the prebuilt set is `fast_alloc`'s (`NullDescriptors`: the plain
//! 2D null, the raw buffer null and one null per title texture dimension), made by the same
//! functions as the views it replaces, so the bytes are the same.
//! Line: `null shader views per frame (VICTORY_NULL_COPY=...)`: copied, made.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::D3D12_CPU_DESCRIPTOR_HANDLE;

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_NULL_COPY");

/// Whether null shader views are copied from the prebuilt ones (`VICTORY_NULL_COPY`).
#[inline]
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED.get() {
        return forced;
    }
    ON.get_bool()
}

#[cfg(test)]
thread_local! {
    static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn force_for_test(on: Option<bool>) {
    FORCED.set(on);
}

/// The shape of a null shader view.
#[derive(Clone, Copy)]
pub(crate) enum Shape {
    /// The plain 2D null (`null_view`).
    Plain,
    /// The raw buffer null (`null_buffer_view`).
    Buffer,
    /// A texture null of title dimension 2..=10 (`null_like`).
    Dimension(u32),
}

/// Copied, made (with the switch on: a copy that could not be made; off: every null).
static COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Whether `at` now holds the prebuilt null of `shape` (false: the caller makes it).
#[inline]
pub(crate) fn copied(at: D3D12_CPU_DESCRIPTOR_HANDLE, shape: Shape) -> bool {
    let done = on()
        && super::fast_alloc::null_srv_slot(match shape {
            Shape::Plain => None,
            Shape::Buffer => Some(1),
            Shape::Dimension(d) => Some(d),
        })
        .is_some_and(|slot| super::fast_alloc::copy_null_slot(at, slot));
    COUNTS[usize::from(!done)].fetch_add(1, Relaxed);
    done
}

/// With the frame line (`draw::bind_split_line`).
pub(crate) fn line(frames: f64) {
    let c = COUNTS.each_ref().map(|a| a.swap(0, Relaxed));
    if frames <= 0.0 || c == [0, 0] {
        return;
    }
    tracing::info!(
        "null shader views per frame (VICTORY_NULL_COPY={}): {:.0} copied from the prebuilt ones, {:.0} made",
        u8::from(on()),
        c[0] as f64 / frames,
        c[1] as f64 / frames
    );
}

#[cfg(test)]
mod tests {
    use super::super::{made_null_buffer_view, made_null_like, made_null_view, null_buffer_view, null_like, null_view};
    use super::*;
    use windows::Win32::Graphics::Direct3D12::*;

    #[test]
    fn the_switch_is_live_and_off_by_default() {
        victory_core::settings::check_live("VICTORY_NULL_COPY", "1", on, false, true);
    }

    /// Every shape copied with the switch is byte for byte the view the device makes.
    #[test]
    fn a_copied_null_is_the_made_one() {
        let Some(host) = crate::host::host() else {
            return;
        };
        // SAFETY: a CPU heap of two slots, read back through its CPU handles.
        let (heap, start, step) = unsafe {
            let heap: ID3D12DescriptorHeap = host
                .device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 2,
                    ..Default::default()
                })
                .unwrap();
            let step = host.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
            let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
            (heap, start, step)
        };
        let at = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + i * step };
        // SAFETY: slots of the live heap above.
        let bytes = |i: usize| unsafe { std::slice::from_raw_parts((start + i * step) as *const u8, step).to_vec() };
        force_for_test(Some(true));
        let before = COUNTS[0].load(Relaxed);
        null_view(at(0));
        made_null_view(at(1));
        assert_eq!(bytes(0), bytes(1), "plain");
        null_buffer_view(at(0));
        made_null_buffer_view(at(1));
        assert_eq!(bytes(0), bytes(1), "buffer");
        for d in 2..=10u32 {
            let mut w = [0u32; 10];
            w[1] = d;
            null_like(&w, at(0));
            made_null_like(&w, at(1));
            assert_eq!(bytes(0), bytes(1), "dimension {d}");
        }
        assert!(COUNTS[0].load(Relaxed) >= before + 11, "every shape was copied");
        force_for_test(None);
        drop(heap);
    }
}
