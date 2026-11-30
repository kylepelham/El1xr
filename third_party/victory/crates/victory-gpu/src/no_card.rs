//! Test runs beside a game that holds the card: with `ANYXBOXX_TEST_NO_CARD=1`
//! (`dev.py gate` sets it while gpud runs the game) every hardware D3D12
//! device the crate asks for is refused, so the tests that need one skip as
//! where there is no card, and WARP devices still run. Unset (the game, a
//! gate that holds the gpu lock) it is `D3D12CreateDevice` itself.

use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL;
use windows::Win32::Graphics::Dxgi::{DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_UNSUPPORTED, IDXGIAdapter1};
use windows::core::{IUnknown, Interface, Param};

/// Why a hardware device is refused, for the tests' skip lines.
pub(crate) const REFUSED: &str =
    "skipped: the card is held by gpud (ANYXBOXX_TEST_NO_CARD=1); hardware tests run in train's gate";

fn on() -> bool {
    std::env::var_os("ANYXBOXX_TEST_NO_CARD").is_some_and(|v| v == "1")
}

/// Whether `adapter` (null: the default one) is WARP.
fn software(adapter: *mut std::ffi::c_void) -> bool {
    // SAFETY: a borrowed adapter pointer the caller holds for the call.
    let Some(unknown) = (unsafe { IUnknown::from_raw_borrowed(&adapter) }) else {
        return false;
    };
    unknown
        .cast::<IDXGIAdapter1>()
        .ok()
        // SAFETY: a plain query of the adapter's description.
        .and_then(|a| unsafe { a.GetDesc1() }.ok())
        .is_some_and(|d| d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0)
}

/// `D3D12CreateDevice`, refused for hardware adapters while the card is
/// held by gpud (see the module).
///
/// # Safety
/// As `D3D12CreateDevice`.
#[allow(non_snake_case)]
pub(crate) unsafe fn D3D12CreateDevice<P0, T>(
    adapter: P0,
    level: D3D_FEATURE_LEVEL,
    device: *mut Option<T>,
) -> windows::core::Result<()>
where
    P0: Param<IUnknown>,
    T: Interface,
{
    // SAFETY: as this function's.
    unsafe { create(adapter, level, device, on()) }
}

/// [`D3D12CreateDevice`] with the switch given.
unsafe fn create<P0, T>(
    adapter: P0,
    level: D3D_FEATURE_LEVEL,
    device: *mut Option<T>,
    no_card: bool,
) -> windows::core::Result<()>
where
    P0: Param<IUnknown>,
    T: Interface,
{
    // SAFETY: the caller's adapter, held through the call.
    let adapter = unsafe { adapter.param() };
    let raw = adapter.abi();
    if no_card && !software(raw) {
        return Err(windows::core::Error::new(DXGI_ERROR_UNSUPPORTED, REFUSED));
    }
    // SAFETY: as above; the caller's out pointer.
    unsafe {
        windows::Win32::Graphics::Direct3D12::D3D12CreateDevice(
            IUnknown::from_raw_borrowed(&raw),
            level,
            device,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Direct3D12::ID3D12Device;
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory4};

    /// With the switch on, the default (hardware) adapter is refused with
    /// the skip reason and WARP still makes a device.
    #[test]
    fn hardware_is_refused_and_warp_runs_while_gpud_holds_the_card() {
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain device creation.
        let refused = unsafe { create(None, D3D_FEATURE_LEVEL_12_0, &mut device, true) };
        let warp = (|| {
            // SAFETY: plain DXGI calls.
            let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory1() }.ok()?;
            let adapter: IDXGIAdapter1 = unsafe { factory.EnumWarpAdapter() }.ok()?;
            let mut device: Option<ID3D12Device> = None;
            // SAFETY: plain device creation on WARP.
            unsafe { create(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device, true) }.ok()?;
            device
        })();
        let err = refused.unwrap_err();
        assert_eq!(err.code(), DXGI_ERROR_UNSUPPORTED);
        assert!(err.message().contains("held by gpud"), "{}", err.message());
        assert!(device.is_none());
        assert!(warp.is_some(), "WARP still makes a device");
    }
}
