//! `VICTORY_CLOSE_DROP=1` (live): a host command list that will not close (the host refused a
//! command recorded into it, `0x80070057`) gives up its frame's work, and the run goes on: one bad
//! command costs a glitch, not the run. After the device went, or after [`KEPT`] refusals (the same
//! fault again and again is not a glitch), the run ends as before. Off: it ends at the first.
//!
//! A list whose `Close` failed can never be reset (D3D12: "If a call to Close fails, the command
//! list can never be reset"; on WARP `Reset` then fails with `E_INVALIDARG`), so it is not closed
//! empty and reused as #3975 does (whose reset would end the run with "did not reset"): it is
//! marked dead ([`dead`]). A submission leaves a dead list out, its reset skips the D3D12 reset,
//! and a title list's dead host list is let go for a fresh one at the title's reset and when the
//! pool would keep it (`crate::list`).
//!
//! Source: trustno1-coder/VIctory-NVIDIA PR #3975 (dragoncello357): a run that ended after nine
//! minutes in the prologue on an RTX 5060 Ti 16 GB; issue #3987 (RTX 5080 16 GB, DLSS FG 4x: the
//! close fails after 15.5 min, after a 0x8007000E pipeline and the descriptor cap) and #3823.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12GraphicsCommandList};

use crate::host::HostList;

/// Refusals the run goes on after.
pub(crate) const KEPT: u64 = 1000;

/// Refusals since the start.
static REFUSED: AtomicU64 = AtomicU64::new(0);

/// The dead lists (held, so no new list takes the address of one), and how many there are.
static DEAD: Mutex<Vec<ID3D12GraphicsCommandList>> = Mutex::new(Vec::new());
static DEAD_COUNT: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn on() -> bool {
    static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_CLOSE_DROP");
    ON.get_bool()
}

/// Whether the run goes on after its `times`-th refusal.
fn goes_on(times: u64, removed: bool) -> bool {
    !removed && times <= KEPT
}

/// `list`'s `Close` failed with `error`: marks it dead, or ends the run (see the module).
pub(crate) fn refused(list: &HostList, error: &windows::core::Error) {
    let times = REFUSED.fetch_add(1, Relaxed) + 1;
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: plain queries of the list's device; `device` is ours.
    let removed = unsafe { list.list.GetDevice(&mut device) }.is_ok()
        && device.is_some_and(|d| unsafe { d.GetDeviceRemovedReason() }.is_err());
    if !goes_on(times, removed) {
        crate::host::fail(format_args!(
            "a host command list did not close ({error}): a command recorded into it was invalid (VICTORY_CLOSE_DROP=1: refusal {times}, device removed: {removed})"
        ));
    }
    if times <= 8 || times.is_power_of_two() {
        tracing::warn!(
            %error,
            times,
            "a host command list did not close: its work this frame is given up and the list let go (VICTORY_CLOSE_DROP=1; trustno1 #3975; VICTORY_D3D12_DEBUG=1 in a diagnostics build names the command)"
        );
    }
    let mut dead = DEAD.lock().unwrap_or_else(|e| e.into_inner());
    if !dead.contains(&list.list) {
        dead.push(list.list.clone());
        DEAD_COUNT.store(dead.len(), Relaxed);
    }
}

/// Whether `list` would not close: it cannot run, nor be reset.
pub(crate) fn dead(list: &HostList) -> bool {
    DEAD_COUNT.load(Relaxed) != 0 && DEAD.lock().unwrap_or_else(|e| e.into_inner()).contains(&list.list)
}

/// Lets go of `list` if it is dead (forgotten here; the caller drops it); whether it was.
pub(crate) fn let_go(list: &HostList) -> bool {
    if DEAD_COUNT.load(Relaxed) == 0 {
        return false;
    }
    let mut dead = DEAD.lock().unwrap_or_else(|e| e.into_inner());
    let Some(at) = dead.iter().position(|l| *l == list.list) else { return false };
    dead.swap_remove(at);
    DEAD_COUNT.store(dead.len(), Relaxed);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

    #[test]
    fn the_run_goes_on_until_the_device_goes_or_too_many_refusals() {
        assert!(goes_on(1, false));
        assert!(goes_on(KEPT, false));
        assert!(!goes_on(KEPT + 1, false));
        assert!(!goes_on(1, true));
    }

    fn buffer(device: &ID3D12Device, size: u64) -> ID3D12Resource {
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: a plain creation; `made` is ours.
        unsafe {
            device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: size,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut made,
            )
        }
        .expect("a buffer");
        made.expect("a buffer")
    }

    /// The switch is live and off by default; on, a list with a command the host refuses (a copy
    /// past a buffer's end: `Close` fails with 0x80070057) is left out of its submission, its reset
    /// does not end the run, and the next list runs. One test: both set the switch.
    #[test]
    fn a_list_that_will_not_close_is_left_out_and_the_run_goes_on() {
        victory_core::settings::check_live("VICTORY_CLOSE_DROP", "1", on, false, true);
        let Some(host) = crate::host::Host::new_warp() else { return };
        let (big, small) = (buffer(&host.device, 65536), buffer(&host.device, 4096));
        let bad = host.new_list().expect("a list");
        let good = host.new_list().expect("a list");
        // SAFETY: open lists; the first copy is invalid on purpose.
        unsafe {
            bad.list.CopyBufferRegion(&small, 0, &big, 0, 65536);
            good.list.CopyBufferRegion(&big, 0, &small, 0, 4096);
        }
        let _ = victory_core::settings::set("VICTORY_CLOSE_DROP", "1");
        let before = REFUSED.load(Relaxed);
        bad.close();
        good.close();
        let _ = victory_core::settings::set("VICTORY_CLOSE_DROP", "");
        assert_eq!(REFUSED.load(Relaxed), before + 1, "one close refused and given up");
        assert!(dead(&bad) && !dead(&good));
        host.execute(&[&bad, &good]);
        host.wait_fence_for_test(host.submitted_fence());
        // SAFETY: a plain query.
        assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok(), "the device lives");
        // a dead list's reset does not end the run; the good one goes on as before
        bad.reset();
        good.reset();
        // SAFETY: an open list, a valid copy.
        unsafe { good.list.CopyBufferRegion(&big, 0, &small, 0, 4096) };
        good.close();
        host.execute(&[&good]);
        host.wait_fence_for_test(host.submitted_fence());
        good.reset();
        assert!(let_go(&bad) && !dead(&bad) && !let_go(&bad));
    }
}
