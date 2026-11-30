//! (lowmem #463) `VICTORY_RESIDENT_ASYNC=1` (Live, off by default): a new block of texture
//! memory made not resident (`VICTORY_WAIT_RESIDENT`) is made resident through the device's
//! residency queue (`ID3D12Device3::EnqueueMakeResident`) and waited for on a fence of its
//! own, not with a synchronous `MakeResident`. The synchronous call holds the driver's
//! residency lock while the system evicts to make room, over a second near the card's budget,
//! and other threads' makes and submissions wait behind it; queued, the driver schedules the
//! evictions and each make waits only for its own fence. The calling thread still returns once
//! the memory is resident.
//!
//! Port of Xyqc/XyVI 7db51885 (GPL-3.0; `VICTORY_RESIDENT_ASYNC` there, on by default) with
//! XyVI 48013f9c's finding: 80 % of their spikes on a 16 GB card were the submit thread
//! waiting for flights stalled on residency. Line: `texture blocks made resident through the
//! residency queue`.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use victory_core::settings::Live;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_FENCE_FLAG_NONE, D3D12_RESIDENCY_FLAG_NONE, ID3D12Device, ID3D12Device3, ID3D12Fence, ID3D12Pageable,
};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::Interface;

static ON: Live = Live::flag("VICTORY_RESIDENT_ASYNC");

/// Makes through the queue, and microseconds waited in all.
static MADE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

pub(super) fn on() -> bool {
    ON.get_bool()
}

/// `object` made resident through the device's residency queue, waited for.
pub(super) fn make(device: &ID3D12Device, object: &ID3D12Pageable) -> windows::core::Result<()> {
    struct Aside(ID3D12Fence, HANDLE, u64);
    // SAFETY: D3D12 objects are free-threaded; the event is waited on under the lock only.
    unsafe impl Send for Aside {}
    static ASIDE: Mutex<Option<Aside>> = Mutex::new(None);
    let began = std::time::Instant::now();
    let device3: ID3D12Device3 = device.cast()?;
    let mut aside = ASIDE.lock().unwrap_or_else(|e| e.into_inner());
    if aside.is_none() {
        // SAFETY: a live device; a fence and an event of ours.
        let fence: ID3D12Fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }?;
        // SAFETY: plain creation of an auto-reset event.
        let event = unsafe { CreateEventW(None, false, false, None) }?;
        *aside = Some(Aside(fence, event, 0));
    }
    let Some(Aside(fence, event, value)) = aside.as_mut() else { unreachable!() };
    *value += 1;
    // SAFETY: the device, the fence and the pageable are live.
    unsafe { device3.EnqueueMakeResident(D3D12_RESIDENCY_FLAG_NONE, &[Some(object.clone())], &*fence, *value) }?;
    // SAFETY: the fence and event are ours, live while the lock is held.
    unsafe {
        if fence.GetCompletedValue() < *value {
            fence.SetEventOnCompletion(*value, *event)?;
            WaitForSingleObject(*event, INFINITE);
        }
    }
    drop(aside);
    let n = MADE[0].fetch_add(1, Relaxed) + 1;
    let us = MADE[1].fetch_add(began.elapsed().as_micros() as u64, Relaxed) + began.elapsed().as_micros() as u64;
    if n.is_power_of_two() {
        tracing::info!(
            made = n,
            us_each = us / n,
            "texture blocks made resident through the residency queue (VICTORY_RESIDENT_ASYNC)"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_heap_made_not_resident_is_made_resident_through_the_queue() {
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS, D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT,
            D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, ID3D12Heap,
        };
        let Some(host) = crate::host::host() else { return };
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: 1 << 20,
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Alignment: 0,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT,
        };
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain creation; the out pointer is ours.
        unsafe { host.device.CreateHeap(&desc, &mut heap) }.unwrap();
        let pageable: ID3D12Pageable = heap.unwrap().cast().unwrap();
        make(&host.device, &pageable).unwrap();
        make(&host.device, &pageable).unwrap();
        assert!(MADE[0].load(Relaxed) >= 2);
    }

    #[test]
    fn the_switch_is_live_and_defaults_off() {
        victory_core::settings::check_live("VICTORY_RESIDENT_ASYNC", "1", || ON.get_bool(), false, true);
    }
}
