//! Console `ClearUnorderedAccessViewUint` / `ClearUnorderedAccessViewFloat`
//! (command list slots 53 and 54): both console handles name records in title
//! memory. D3D12 needs a CPU descriptor and a matching GPU descriptor in the
//! currently bound shader-visible heap. The queued recording owns the latter
//! until the list retires.
//!
//! [`record`] is shared with `VICTORY_ZERO_OUT` (`crate::zero_out`), which clears a named
//! program's outputs instead of running its dispatch.

use super::{Rect, This};
use crate::descriptor::{View, host as views};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use windows::Win32::Graphics::Direct3D12::*;

pub(super) const fn table(newer: bool) -> [*const (); 160] {
    let mut slots = super::list_table(newer);
    slots[53] = clear::<false> as *const ();
    slots[54] = clear::<true> as *const ();
    slots
}

extern "system" fn clear<const FLOAT: bool>(
    this: This,
    gpu: u64,
    cpu: u64,
    resource: This,
    values: *const [u32; 4],
    count: u32,
    rects: *const Rect,
) {
    static DONE: AtomicU64 = AtomicU64::new(0);
    static SKIPPED: AtomicU64 = AtomicU64::new(0);
    let mut recorded = false;
    super::with_state(this, |list, state| {
        let (Some(_), Some(values)) = (crate::host::host(), unsafe { values.as_ref() }) else {
            return;
        };
        if resource.is_null() || count != 0 && rects.is_null() {
            return;
        }
        let mut words = [0; 12];
        if !crate::host::read_into(cpu as *const u8, &mut words) {
            return;
        }
        let Some(view) = crate::descriptor::view(words.as_ptr() as u64) else {
            return;
        };
        match &view {
            View::Unordered(r, _, _) if *r == resource as usize => {}
            View::Placed(true, ..)
                if views::buffer_extent(&view)
                    == crate::resource::buffer_bytes(resource).map(|(p, n)| (p as u64, n))
                    && views::buffer_extent(&view).is_some() => {}
            _ => return,
        }
        let rects: &[Rect] = if count == 0 {
            &[]
        } else {
            // SAFETY: the title passes `count` rectangles.
            unsafe { std::slice::from_raw_parts(rects, count as usize) }
        };
        recorded = record(list, state, gpu, &view, Some(resource), values, rects, FLOAT);
    });
    let n = if recorded { &DONE } else { &SKIPPED }.fetch_add(1, Relaxed) + 1;
    if n.is_power_of_two() {
        tracing::info!(
            recorded = DONE.load(Relaxed),
            skipped = SKIPPED.load(Relaxed),
            "console UAV clears"
        );
    }
}

/// (hitchfree, audit round 3 #24) `VICTORY_UAV_CLEAR_REUSE=1`, Live, off unless set: [`record`]
/// writes the clear's CPU descriptor into one non-shader-visible slot kept per recording thread
/// instead of creating and destroying a one-slot heap for every console UAV clear and every
/// `VICTORY_ZERO_OUT` clear. A clear and `CopyDescriptorsSimple` read that slot when they are
/// recorded, so the next clear on the thread may write it again.
static REUSE: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_UAV_CLEAR_REUSE");

thread_local! {
    static KEPT: std::cell::OnceCell<ID3D12DescriptorHeap> = const { std::cell::OnceCell::new() };
}

/// The one-slot CPU heap a clear's descriptor is written to: this thread's kept one with
/// `reuse`, else one made for this clear (dropped after it, as before the switch).
fn slot(device: &ID3D12Device, reuse: bool) -> Option<ID3D12DescriptorHeap> {
    if reuse && let Some(kept) = KEPT.with(|k| k.get().cloned()) {
        return Some(kept);
    }
    let desc = D3D12_DESCRIPTOR_HEAP_DESC {
        Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
        NumDescriptors: 1,
        ..Default::default()
    };
    // SAFETY: one CPU-only slot, consumed when recording the clear.
    let made = unsafe { device.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&desc) }.ok()?;
    if reuse {
        KEPT.with(|k| {
            let _ = k.set(made.clone());
        });
    }
    Some(made)
}

/// Records on `list` a clear of `view` to `values` (`rects`: all of it when empty); `gpu` is
/// where the title keeps the view, in the heap `state` has bound. `resource`: the resource
/// the view is of, for a texture's state (`None`: only a buffer view with a host copy is
/// cleared). Whether it recorded the clear.
#[allow(clippy::too_many_arguments)]
pub(crate) fn record(
    list: &crate::host::HostList,
    state: &mut crate::draw::State,
    gpu: u64,
    view: &View,
    resource: Option<This>,
    values: &[u32; 4],
    rects: &[Rect],
    float: bool,
) -> bool {
    let Some(host) = crate::host::host() else {
        return false;
    };
    let Some(staging) = slot(&host.device, REUSE.get_bool()) else {
        return false;
    };
    let cpu = unsafe { staging.GetCPUDescriptorHandleForHeapStart() };
    let Some((Some(backing), _)) = views::make(view, cpu) else {
        return false;
    };
    let buffer = views::buffer_copy(view);
    if buffer.as_ref().is_some_and(|(s, _, _)| s.buffer != backing) {
        return false;
    }
    if buffer.is_none() && resource.is_none() {
        return false;
    }
    let Some((copy, gpu)) = state.clear_slot(list, gpu, view) else {
        return false;
    };
    if let Some((shadow, address, len)) = buffer {
        shadow.refresh(list, address, len);
        shadow.gpu_writes(list, address, len);
    } else if let Some(resource) = resource
        && !list.twin_use(resource, true, true)
    {
        super::ensure_state(
            list,
            resource,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS.0 as u32,
        );
    }
    list.keep(&backing);
    // SAFETY: both descriptors describe backing. The recording owns the
    // bound heap and its allocated slot. `Rect` is laid out as `RECT`.
    unsafe {
        host.device.CopyDescriptorsSimple(1, copy, cpu, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
        let rects: &[windows::Win32::Foundation::RECT] =
            std::slice::from_raw_parts(rects.as_ptr().cast(), rects.len());
        if float {
            list.list.ClearUnorderedAccessViewFloat(
                gpu,
                cpu,
                &backing,
                &values.map(f32::from_bits),
                rects,
            );
        } else {
            list.list
                .ClearUnorderedAccessViewUint(gpu, cpu, &backing, values, rects);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reuse_switch_is_live() {
        victory_core::settings::check_live("VICTORY_UAV_CLEAR_REUSE", "1", || REUSE.get_bool(), false, true);
    }

    fn warp() -> Option<ID3D12Device> {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter1, IDXGIFactory4};
        // SAFETY: a WARP device for the test.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
            let warp: IDXGIAdapter1 = factory.EnumWarpAdapter().ok()?;
            let mut dev: Option<ID3D12Device> = None;
            crate::no_card::D3D12CreateDevice(&warp, D3D_FEATURE_LEVEL_12_0, &mut dev).ok()?;
            dev
        }
    }

    #[test]
    fn a_thread_keeps_one_slot_only_with_reuse() {
        let Some(dev) = warp() else { return };
        std::thread::spawn(move || {
            let raw = |h: &ID3D12DescriptorHeap| windows::core::Interface::as_raw(h) as usize;
            let a = slot(&dev, false).unwrap();
            let b = slot(&dev, false).unwrap();
            assert_ne!(raw(&a), raw(&b), "without the switch a heap per clear");
            let c = slot(&dev, true).unwrap();
            let d = slot(&dev, true).unwrap();
            assert_eq!(raw(&c), raw(&d), "with it one heap per thread");
            assert_eq!(unsafe { d.GetDesc() }.NumDescriptors, 1);
            let other = std::thread::spawn({
                let dev = dev.clone();
                move || windows::core::Interface::as_raw(&slot(&dev, true).unwrap()) as usize
            });
            assert_ne!(other.join().unwrap(), raw(&c), "another thread has its own");
        })
        .join()
        .unwrap();
    }

    #[test]
    fn integer_and_float_clear_have_the_same_slots_in_both_layouts() {
        for newer in [false, true] {
            let old = super::super::list_table(newer);
            let new = table(newer);
            assert_eq!(new[53], clear::<false> as *const ());
            assert_eq!(new[54], clear::<true> as *const ());
            assert_eq!(new.iter().zip(old).filter(|(a, b)| **a != *b).count(), 2);
        }
    }
}
