//! Reads the PC: graphics cards (DXGI, D3D12 ray tracing tier, driver
//! version), memory and page file, free disk, the GPU timeout and the
//! Pictures folder.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::{
    D3D12CreateDevice, D3D12_FEATURE_D3D12_OPTIONS5, D3D12_FEATURE_DATA_D3D12_OPTIONS5, ID3D12Device,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1,
};
use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::UI::Shell::{FOLDERID_Pictures, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
use windows::core::{HSTRING, Interface, w};

use crate::caps::{Adapter, VENDOR_NVIDIA};
use crate::system::Memory;

const MB: u64 = 1024 * 1024;

/// Every hardware graphics card, in DXGI's order: the first is the default adapter, the one
/// VIctory's device is made on (`D3D12CreateDevice(None, ..)` in victory-gpu's host.rs).
pub fn adapters() -> Vec<Adapter> {
    // SAFETY: plain DXGI calls; every returned interface is owned and released on drop.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return Vec::new() };
        let mut out = Vec::new();
        let mut i = 0;
        while let Ok(adapter) = factory.EnumAdapters1(i) {
            i += 1;
            let Ok(desc) = adapter.GetDesc1() else { continue };
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            let len = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
            out.push(Adapter {
                name: String::from_utf16_lossy(&desc.Description[..len]),
                vendor: desc.VendorId,
                vram_mb: desc.DedicatedVideoMemory as u64 / MB,
                driver: driver_version(&adapter, desc.VendorId),
                dxr_tier: dxr_tier(&adapter),
            });
        }
        out
    }
}

/// The user-mode driver version; NVIDIA's as its own number (32.0.15.9144 -> 591.44).
fn driver_version(adapter: &IDXGIAdapter1, vendor: u32) -> Option<String> {
    // SAFETY: CheckInterfaceSupport only fills the version.
    let v = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }.ok()? as u64;
    let parts = [(v >> 48) & 0xffff, (v >> 32) & 0xffff, (v >> 16) & 0xffff, v & 0xffff];
    Some(if vendor == VENDOR_NVIDIA {
        let n = (parts[2] % 10) * 10000 + parts[3];
        format!("{}.{:02}", n / 100, n % 100)
    } else {
        format!("{}.{}.{}.{}", parts[0], parts[1], parts[2], parts[3])
    })
}

/// D3D12's ray tracing tier times ten (0 when the card has no device or no DXR).
fn dxr_tier(adapter: &IDXGIAdapter1) -> u32 {
    // SAFETY: a device made only to ask one feature question, released at once.
    unsafe {
        let mut device: Option<ID3D12Device> = None;
        if D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_12_0, &mut device).is_err() {
            return 0;
        }
        let Some(device) = device else { return 0 };
        let mut opts = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
        let size = std::mem::size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS5>() as u32;
        if device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS5, &mut opts as *mut _ as *mut _, size).is_err() {
            return 0;
        }
        opts.RaytracingTier.0.max(0) as u32
    }
}

pub fn memory() -> Memory {
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: dwLength is set as the call requires.
    if unsafe { GlobalMemoryStatusEx(&mut m) }.is_err() {
        return Memory::default();
    }
    Memory { ram_mb: m.ullTotalPhys / MB, commit_limit_mb: m.ullTotalPageFile / MB, commit_free_mb: m.ullAvailPageFile / MB }
}

/// Free space on the drive holding `path` (or its nearest existing parent).
pub fn free_disk_mb(path: &Path) -> Option<u64> {
    let existing = path.ancestors().find(|p| p.exists())?;
    let mut free = 0u64;
    // SAFETY: the path is a NUL-terminated HSTRING; only the first count is asked.
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(existing.as_os_str()), Some(&mut free), None, None) }.ok()?;
    Some(free / MB)
}

/// `TdrDelay` in seconds, `None` when unset (Windows' 2 s).
pub fn tdr_delay() -> Option<u32> {
    let mut value = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: a DWORD read into a DWORD-sized buffer.
    let err = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers"),
            w!("TdrDelay"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut _),
            Some(&mut size),
        )
    };
    (err == ERROR_SUCCESS).then_some(value)
}

/// The user's Pictures folder (where the game's photos go, under `GTA VI`).
pub fn pictures_dir() -> PathBuf {
    // SAFETY: the returned string is copied, then freed with CoTaskMemFree as documented.
    unsafe {
        if let Ok(p) = SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DEFAULT, None) {
            let path = p.to_string().ok().map(PathBuf::from);
            CoTaskMemFree(Some(p.0 as *const _));
            if let Some(path) = path {
                return path;
            }
        }
    }
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default().join("Pictures")
}

/// Whether the shader validator is on this PC (the Windows SDK's, or one beside victory.exe). Only a source
/// checkout's shader tests use it; the game does not load it.
pub fn dxil_found(victory_dir: Option<&Path>) -> bool {
    if victory_dir.is_some_and(|d| d.join("dxil.dll").is_file()) || std::env::var_os("VICTORY_DXIL").is_some() {
        return true;
    }
    std::fs::read_dir(r"C:\Program Files (x86)\Windows Kits\10\bin")
        .map(|it| it.filter_map(Result::ok).any(|e| e.path().join(r"x64\dxil.dll").is_file()))
        .unwrap_or(false)
}

/// The roots of the fixed drives (no network, removable or optical drive is touched).
pub fn fixed_drives() -> Vec<PathBuf> {
    const DRIVE_FIXED: u32 = 3;
    // SAFETY: plain queries on drive letters.
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| PathBuf::from(format!("{}:\\", (b'A' + i) as char)))
        .filter(|root| unsafe { GetDriveTypeW(&HSTRING::from(root.as_os_str())) } == DRIVE_FIXED)
        .collect()
}

/// The process ids of every running `victory.exe`.
pub fn victory_processes() -> Vec<u32> {
    let mut out = Vec::new();
    // SAFETY: a process snapshot walked with a sized entry, closed after.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut entry).is_ok();
        while more {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            if String::from_utf16_lossy(&entry.szExeFile[..len]).eq_ignore_ascii_case("victory.exe") {
                out.push(entry.th32ProcessID);
            }
            more = Process32NextW(snap, &mut entry).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// A plain error box, for failures before or outside the window.
pub fn error_box(text: &str) {
    // SAFETY: two NUL-terminated strings; no owner window.
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), &HSTRING::from("El1xr"), MB_OK | MB_ICONERROR);
    }
}
