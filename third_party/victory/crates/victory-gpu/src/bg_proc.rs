//! (`VICTORY_BG_PROC_FALLBACK=1`, off by default) NVIDIA 512 MiB shader table
//! device-loss protection without Windows Developer Mode (after
//! `ThatRecompDev/five-star-recomp` `BackgroundProcessing.cs`).
//!
//! NVIDIA's driver recompiles hot shaders on `"D3D Background Thread"`s and
//! stores the resulting optional shaders in the same 512 MiB internal shader
//! table as initial compiles, which can fill and trigger
//! `DXGI_ERROR_DEVICE_REMOVED`. `ID3D12Device6::SetBackgroundProcessingMode`
//! with `DISABLE_BACKGROUND_WORK` stops this when Windows Developer Mode is on,
//! but Windows refuses it with `DXGI_ERROR_SDK_COMPONENT_MISSING` (`0x887A002D`)
//! when Developer Mode is off. Falling back to periodic
//! `SetBackgroundProcessingMode(ALLOWED, DISCARD_PREVIOUS)` every 2 s works
//! without Developer Mode and discards accumulated driver measurements before
//! optional shaders bloat the table.

use std::sync::OnceLock;
use std::time::Duration;

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

/// Interval between periodic `DISCARD_PREVIOUS` calls in fallback mode.
pub(crate) const DISCARD_INTERVAL: Duration = Duration::from_secs(2);

/// `DXGI_ERROR_SDK_COMPONENT_MISSING`: returned by `SetBackgroundProcessingMode`
/// for `DISABLE_BACKGROUND_WORK` when Windows Developer Mode is off.
pub(crate) const DXGI_ERROR_SDK_COMPONENT_MISSING: i32 = 0x887A_002D_u32 as i32;

/// Whether `VICTORY_BG_PROC_FALLBACK=1` is enabled (restart, off by default).
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_BG_PROC_FALLBACK").is_some_and(|v| v == "1"))
}

/// Outcome of attempting `DISABLE_BACKGROUND_WORK`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DisableOutcome {
    /// Background shader work is disabled; no fallback thread needed.
    Disabled,
    /// Refused because Windows Developer Mode is off (`0x887A002D`); start discard fallback.
    DevModeOff,
    /// Refused with another HRESULT; still start discard fallback.
    OtherError(i32),
}

fn is_sdk_component_missing(hr: i32) -> bool {
    hr == DXGI_ERROR_SDK_COMPONENT_MISSING
}

fn classify_disable_result(res: Result<(), i32>) -> DisableOutcome {
    match res {
        Ok(()) => DisableOutcome::Disabled,
        Err(hr) if is_sdk_component_missing(hr) => DisableOutcome::DevModeOff,
        Err(hr) => DisableOutcome::OtherError(hr),
    }
}

/// `ID3D12Device6` wrapper for moving to the background discard thread.
struct SendDevice6(ID3D12Device6);

// SAFETY: D3D12 device methods including `SetBackgroundProcessingMode` are
// free-threaded; the wrapper owns a COM reference kept alive for the thread.
unsafe impl Send for SendDevice6 {}

/// Applies background-processing protection on `device` when
/// `VICTORY_BG_PROC_FALLBACK=1`.
pub(crate) fn apply(device: &ID3D12Device) {
    let device6 = match device.cast::<ID3D12Device6>() {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!(
                error = %e,
                "bg_proc: ID3D12Device6 unavailable; driver background shader work stays on (VICTORY_BG_PROC_FALLBACK=1)"
            );
            return;
        }
    };
    // SAFETY: valid `ID3D12Device6` and plain enum arguments.
    let disable_res = unsafe {
        device6.SetBackgroundProcessingMode(
            D3D12_BACKGROUND_PROCESSING_MODE_DISABLE_BACKGROUND_WORK,
            D3D12_MEASUREMENTS_ACTION_KEEP_ALL,
            None,
            None,
        )
    };
    match classify_disable_result(disable_res.map_err(|e| e.code().0)) {
        DisableOutcome::Disabled => {
            tracing::info!(
                "bg_proc: driver background shader work disabled (DISABLE_BACKGROUND_WORK, VICTORY_BG_PROC_FALLBACK=1)"
            );
            return;
        }
        DisableOutcome::DevModeOff => {
            tracing::warn!(
                hr = format_args!("{:#010x}", DXGI_ERROR_SDK_COMPONENT_MISSING as u32),
                discard_s = DISCARD_INTERVAL.as_secs(),
                "bg_proc: DISABLE_BACKGROUND_WORK refused (DXGI_ERROR_SDK_COMPONENT_MISSING: Windows Developer Mode is off); starting periodic ALLOWED + DISCARD_PREVIOUS fallback (VICTORY_BG_PROC_FALLBACK=1)"
            );
        }
        DisableOutcome::OtherError(hr) => {
            tracing::warn!(
                hr = format_args!("{:#010x}", hr as u32),
                discard_s = DISCARD_INTERVAL.as_secs(),
                "bg_proc: DISABLE_BACKGROUND_WORK refused; starting periodic ALLOWED + DISCARD_PREVIOUS fallback (VICTORY_BG_PROC_FALLBACK=1)"
            );
        }
    }
    let kept = SendDevice6(device6);
    if let Err(e) = std::thread::Builder::new()
        .name("victory-bg-proc".into())
        .spawn(move || {
            let device6 = kept;
            let mut first = true;
            let calls = run_discard_loop(
                || {
                    // SAFETY: live `ID3D12Device6` owned by this thread.
                    let res = unsafe {
                        device6.0.SetBackgroundProcessingMode(
                            D3D12_BACKGROUND_PROCESSING_MODE_ALLOWED,
                            D3D12_MEASUREMENTS_ACTION_DISCARD_PREVIOUS,
                            None,
                            None,
                        )
                    }
                    .map_err(|e| e.code().0);
                    if first {
                        first = false;
                        match res {
                            Ok(()) => tracing::info!(
                                discard_s = DISCARD_INTERVAL.as_secs(),
                                "bg_proc: fallback discarding driver measurements (ALLOWED, DISCARD_PREVIOUS) -> S_OK"
                            ),
                            Err(hr) => tracing::warn!(
                                hr = format_args!("{:#010x}", hr as u32),
                                "bg_proc: fallback DISCARD_PREVIOUS refused; stopping fallback thread"
                            ),
                        }
                    }
                    res
                },
                || std::thread::sleep(DISCARD_INTERVAL),
            );
            tracing::info!(calls, "bg_proc: fallback discard thread exited");
        })
    {
        tracing::warn!(error = %e, "bg_proc: failed to spawn fallback discard thread");
    }
}

/// Calls `discard` immediately and then after each `sleep` until `discard`
/// returns `Err`; returns total calls made.
fn run_discard_loop(mut discard: impl FnMut() -> Result<(), i32>, mut sleep: impl FnMut()) -> u64 {
    let mut calls = 1u64;
    let mut res = discard();
    while res.is_ok() {
        sleep();
        calls += 1;
        res = discard();
    }
    calls
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_defaults_off() {
        if std::env::var_os("VICTORY_BG_PROC_FALLBACK").is_none() {
            assert!(!enabled());
        }
    }

    #[test]
    fn disable_outcome_classifies_ok_dev_mode_off_and_other() {
        assert_eq!(classify_disable_result(Ok(())), DisableOutcome::Disabled);
        assert_eq!(
            classify_disable_result(Err(DXGI_ERROR_SDK_COMPONENT_MISSING)),
            DisableOutcome::DevModeOff
        );
        assert_eq!(
            classify_disable_result(Err(0x8000_4005_u32 as i32)),
            DisableOutcome::OtherError(0x8000_4005_u32 as i32)
        );
        assert_eq!(DXGI_ERROR_SDK_COMPONENT_MISSING as u32, 0x887A_002D);
    }

    #[test]
    fn discard_loop_repeats_until_error_then_exits() {
        let mut sleeps = 0u64;
        let mut remaining = 3u64;
        let calls = run_discard_loop(
            || {
                if remaining > 0 {
                    remaining -= 1;
                    Ok(())
                } else {
                    Err(0x887A_0005_u32 as i32) // DXGI_ERROR_DEVICE_REMOVED
                }
            },
            || {
                sleeps += 1;
            },
        );
        assert_eq!(calls, 4);
        assert_eq!(sleeps, 3);
    }

    #[test]
    fn discard_loop_stops_immediately_on_first_failure() {
        let mut sleeps = 0u64;
        let calls = run_discard_loop(
            || Err(0x8000_4001_u32 as i32),
            || {
                sleeps += 1;
            },
        );
        assert_eq!(calls, 1);
        assert_eq!(sleeps, 0);
    }
}
