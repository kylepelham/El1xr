//! (Neptune) F12 screenshots: the overlay thread calls [`request`]; the next present records a
//! readback of the presented texture ([`read_back`]), and [`finish`] converts it to 8 bits and
//! hands it to a thread that writes `%USERPROFILE%\Pictures\Neptune\neptune-<date>_<time>.png`.
//! The overlay is a window of its own, so the worker draws the same panel ([`crate::overlay::render`])
//! onto the picture, from the stats current at capture time.
//! (El1xr) A `VICTORY_MENU_SELFTEST` picture ([`crate::menu_shot`]) rides the same readback.
//! (El1xr, photomode #502) So does a title's console screenshot ([`request_photo`], asked by the
//! HLE's `XAppCaptureTakeScreenshot` with `VICTORY_PHOTO_SAVE=1`): the presented frame, without
//! the overlay panel, written as a PNG to the path the HLE chose.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use windows::Win32::Graphics::Direct3D12::*;

static WANTED: AtomicBool = AtomicBool::new(false);
/// Where the next present's frame goes for a title screenshot ([`request_photo`]).
static PHOTO: Mutex<Option<std::path::PathBuf>> = Mutex::new(None);
/// What the last [`take`] found asked, for the [`read_back`] that follows it.
static TAKEN: Mutex<Option<Asks>> = Mutex::new(None);

#[derive(Default)]
struct Asks {
    f12: bool,
    menu: Option<crate::menu_shot::Ask>,
    photo: Option<std::path::PathBuf>,
}

pub(crate) fn request() {
    WANTED.store(true, Ordering::Relaxed);
}

/// Saves the next presented frame as a PNG at `path` (its folder made if missing), for a title's
/// console screenshot. A second ask before that present replaces the first.
pub fn request_photo(path: std::path::PathBuf) {
    *PHOTO.lock().unwrap_or_else(PoisonError::into_inner) = Some(path);
}

/// Whether a screenshot (F12 or a menu selftest picture) was asked for (and clears the ask).
pub(crate) fn take() -> bool {
    let f12 = WANTED.swap(false, Ordering::Relaxed);
    let menu = crate::menu_shot::take();
    let photo = PHOTO.lock().unwrap_or_else(PoisonError::into_inner).take();
    let asked = f12 || menu.is_some() || photo.is_some();
    if asked {
        *TAKEN.lock().unwrap_or_else(PoisonError::into_inner) = Some(Asks { f12, menu, photo });
    }
    asked
}

pub(crate) struct Shot {
    buffer: ID3D12Resource,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    asks: Asks,
    /// When [`read_back`] began: the present thread's share runs to the end of [`finish`].
    started: std::time::Instant,
}

/// The readback buffer, mapped and converted on the writer thread.
struct Readback(ID3D12Resource);
// SAFETY: D3D12 resources are free-threaded; the copy into it has finished when it is sent.
unsafe impl Send for Readback {}

/// Records a copy of `texture` (in the copy-source state) into a readback buffer, for what the
/// last [`take`] found asked.
pub(crate) fn read_back(device: &ID3D12Device, list: &ID3D12GraphicsCommandList, texture: &ID3D12Resource) -> Option<Shot> {
    let started = std::time::Instant::now();
    let asks = TAKEN.lock().unwrap_or_else(PoisonError::into_inner).take().unwrap_or_default();
    let copied = copy_out(device, list, texture);
    if copied.is_none()
        && let Some(ask) = &asks.menu
    {
        tracing::warn!("menu selftest: {} not written: the presented texture could not be read back", ask.name);
    }
    if copied.is_none()
        && let Some(path) = &asks.photo
    {
        tracing::warn!(path = %path.display(), "photo save: not written: the presented texture could not be read back");
    }
    copied.map(|(buffer, footprint)| Shot { buffer, footprint, asks, started })
}

fn copy_out(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList,
    texture: &ID3D12Resource,
) -> Option<(ID3D12Resource, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)> {
    let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
    let mut total = 0;
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let mut buffer: Option<ID3D12Resource> = None;
    // SAFETY: a live texture and an open list; one subresource.
    unsafe {
        let desc = texture.GetDesc();
        device.GetCopyableFootprints(&desc, 0, 1, 0, Some(&mut footprint), None, None, Some(&mut total));
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: total,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        device
            .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut buffer)
            .ok()?;
        let buffer = buffer?;
        let to = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&buffer),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(texture),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
        Some((buffer, footprint))
    }
}

/// Hands the finished readback to a thread of its own, which maps it, converts it to RGB and
/// saves it: the present thread pays only for the readback buffer, the copy and the wait for it
/// (logged as `present_ms` for a title photo).
pub(crate) fn finish(shot: Shot) {
    let Shot { buffer, footprint, asks, started } = shot;
    let stats = asks.f12.then(crate::overlay::snapshot).flatten();
    let buffer = Readback(buffer);
    let present_ms = started.elapsed().as_secs_f64() * 1e3;
    if asks.photo.is_some() {
        tracing::info!(present_ms = format!("{present_ms:.1}"), "photo save: present thread's share (readback buffer, copy, wait)");
    }
    let _ = std::thread::Builder::new().name("victory-screenshot".into()).spawn(move || {
        let started = std::time::Instant::now();
        let Some((w, h, rgb)) = convert(&buffer.0, footprint, &asks) else {
            return;
        };
        let Asks { f12, menu, photo } = asks;
        let mut rgb = rgb;
        if let Some(path) = photo {
            match write_photo(&path, &encode_png(w as u32, h as u32, &rgb)) {
                Ok(()) => tracing::info!(
                    path = %path.display(),
                    w,
                    h,
                    writer_ms = format!("{:.1}", started.elapsed().as_secs_f64() * 1e3),
                    "photo save: console screenshot written (presented frame)"
                ),
                Err(e) => tracing::warn!(path = %path.display(), error = %e, "photo save: console screenshot not written"),
            }
        }
        if let Some(ask) = menu {
            crate::menu_shot::write(ask, w, h, if f12 { rgb.clone() } else { std::mem::take(&mut rgb) });
        }
        if !f12 {
            return;
        }
        if let Some(panel) = stats.and_then(|s| crate::overlay::render(&s, h)) {
            let m = crate::overlay::margin(h);
            crate::pixels::blend_onto_rgb(&mut rgb, w, h, &panel, m, m);
        }
        let png = encode_png(w as u32, h as u32, &rgb);
        match save(&png) {
            Ok(path) => tracing::info!(path = %path.display(), "screenshot saved"),
            Err(e) => tracing::warn!(error = %e, "screenshot not saved"),
        }
    });
}

/// The readback as RGB (width, height, pixels); `None`, with a warning per ask, when it cannot
/// be mapped or its format is not handled.
fn convert(buffer: &ID3D12Resource, footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT, asks: &Asks) -> Option<(usize, usize, Vec<u8>)> {
    let f = footprint.Footprint;
    let (w, h, pitch) = (f.Width as usize, f.Height as usize, f.RowPitch as usize);
    let mut data = std::ptr::null_mut();
    // SAFETY: the copy finished (`Host::execute` waits); the mapping spans the footprint's rows.
    let rgb = unsafe {
        if buffer.Map(0, None, Some(&mut data)).is_err() {
            return None;
        }
        let rows = std::slice::from_raw_parts(data.cast::<u8>(), readback_len(buffer, pitch, h));
        let rgb = to_rgb(f.Format.0 as u32, w, h, pitch, rows);
        buffer.Unmap(0, None);
        rgb
    };
    if rgb.is_none() {
        tracing::warn!(format = f.Format.0, "screenshot not saved: format not handled");
        if let Some(ask) = &asks.menu {
            tracing::warn!(format = f.Format.0, "menu selftest: {} not written: presented format not handled", ask.name);
        }
        if let Some(path) = &asks.photo {
            tracing::warn!(format = f.Format.0, path = %path.display(), "photo save: not written: presented format not handled");
        }
    }
    Some((w, h, rgb?))
}

fn write_photo(path: &std::path::Path, png: &[u8]) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(path, png)
}

fn save(png: &[u8]) -> std::io::Result<std::path::PathBuf> {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    let home = std::env::var_os("USERPROFILE").ok_or_else(|| std::io::Error::other("no USERPROFILE"))?;
    let folder = std::path::Path::new(&home).join("Pictures").join("Neptune");
    std::fs::create_dir_all(&folder)?;
    // SAFETY: a plain struct filled by the call.
    let t = unsafe {
        let mut t = std::mem::zeroed();
        GetLocalTime(&mut t);
        t
    };
    let stem = format!("neptune-{:04}-{:02}-{:02}_{:02}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    let mut path = folder.join(format!("{stem}.png"));
    for n in 2.. {
        if !path.exists() {
            break;
        }
        path = folder.join(format!("{stem}-{n}.png"));
    }
    std::fs::write(&path, png)?;
    Ok(path)
}

/// 8-bit RGB rows of a readback in DXGI format `format`; `None` for a format not handled.
/// Float formats are clamped to 0..1 (no tone mapping).
/// (El1xr #425, audit r3 #16) The bytes of a readback of `h` rows `pitch` apart that lie in
/// `buffer`: its last row ends at its pixels (`GetCopyableFootprints`' total), so `pitch * h`
/// ran past the buffer when a row is not a multiple of 256 bytes. [`to_rgb`] reads only the
/// pixels of each row, so the picture is the same.
pub(crate) fn readback_len(buffer: &ID3D12Resource, pitch: usize, h: usize) -> usize {
    // SAFETY: a live resource.
    rows_len(pitch, h, unsafe { buffer.GetDesc() }.Width)
}

fn rows_len(pitch: usize, h: usize, buffer_width: u64) -> usize {
    (pitch * h).min(usize::try_from(buffer_width).unwrap_or(usize::MAX))
}

pub(crate) fn to_rgb(format: u32, w: usize, h: usize, pitch: usize, rows: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(w * h * 3);
    let half = |b: &[u8]| {
        let v = f32_from_half(u16::from_le_bytes([b[0], b[1]]));
        (if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) } * 255.0 + 0.5) as u8
    };
    for y in 0..h {
        let row = rows.get(y * pitch..)?;
        for x in 0..w {
            match format {
                // R8G8B8A8 typeless, unorm, srgb
                27..=29 => out.extend_from_slice(row.get(x * 4..x * 4 + 3)?),
                // B8G8R8A8 / B8G8R8X8 typeless, unorm, srgb
                87..=88 | 90..=93 => {
                    let p = row.get(x * 4..x * 4 + 3)?;
                    out.extend([p[2], p[1], p[0]]);
                }
                // R10G10B10A2 typeless, unorm
                23 | 24 => {
                    let v = u32::from_le_bytes(row.get(x * 4..x * 4 + 4)?.try_into().ok()?);
                    out.extend([0, 10, 20].map(|s| ((v >> s & 0x3ff) * 255 + 511) / 1023).map(|c| c as u8));
                }
                // R16G16B16A16 typeless, float
                9 | 10 => {
                    let p = row.get(x * 8..x * 8 + 6)?;
                    out.extend([half(&p[0..2]), half(&p[2..4]), half(&p[4..6])]);
                }
                _ => return None,
            }
        }
    }
    Some(out)
}

pub(crate) fn f32_from_half(h: u16) -> f32 {
    let (sign, exp, man) = (u32::from(h >> 15), u32::from(h >> 10 & 0x1f), u32::from(h & 0x3ff));
    let magnitude = match exp {
        0 => man as f32 * 2f32.powi(-24),
        31 => if man == 0 { f32::INFINITY } else { f32::NAN },
        _ => (1.0 + man as f32 / 1024.0) * 2f32.powi(exp as i32 - 15),
    };
    if sign == 1 { -magnitude } else { magnitude }
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

fn chunk(png: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    png.extend((data.len() as u32).to_be_bytes());
    let start = png.len();
    png.extend(kind);
    png.extend(data);
    let crc = crc32(&png[start..]);
    png.extend(crc.to_be_bytes());
}

/// A PNG of 8-bit RGB `rgb` (`w * h * 3` bytes): per-row filters, deflated by zlib-rs at level 6.
pub(crate) fn encode_png(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
    let raw = crate::pixels::filter_image(rgb, w as usize * 3, 3);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::new();
    header.extend(w.to_be_bytes());
    header.extend(h.to_be_bytes());
    header.extend([8, 2, 0, 0, 0]);
    chunk(&mut png, b"IHDR", &header);
    let mut packed = vec![0u8; zlib_rs::compress_bound(raw.len())];
    let (idat, rc) = zlib_rs::compress_slice(&mut packed, &raw, zlib_rs::DeflateConfig::new(6));
    debug_assert_eq!(rc, zlib_rs::ReturnCode::Ok);
    chunk(&mut png, b"IDAT", idat);
    chunk(&mut png, b"IEND", &[]);
    png
}

#[cfg(test)]
mod tests {
    /// A 100-pixel RGBA8 readback of 2 rows: pitch 512, buffer 912 bytes (512 + 400). The
    /// slice stops at the buffer and the picture is the one read from the longer slice.
    #[test]
    fn readback_slice_stays_in_its_buffer() {
        let (w, h, pitch) = (100, 2, 512);
        assert_eq!(super::rows_len(pitch, h, 912), 912);
        assert_eq!(super::rows_len(pitch, h, 4096), 1024);
        let long: Vec<u8> = (0..pitch * h).map(|i| i as u8).collect();
        let exact = super::to_rgb(28, w, h, pitch, &long[..912]).unwrap();
        assert_eq!(exact.len(), w * h * 3);
        assert_eq!(Some(exact), super::to_rgb(28, w, h, pitch, &long));
    }

    use super::*;

    #[test]
    fn crc_of_the_check_string() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn png_structure() {
        let png = encode_png(2, 2, &[7; 12]);
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[8..16], b"\0\0\0\x0dIHDR");
        assert_eq!(&png[16..24], b"\0\0\0\x02\0\0\0\x02");
        assert_eq!(&png[png.len() - 12..], b"\0\0\0\0IEND\xae\x42\x60\x82");
        // IHDR's crc covers its type and data.
        assert_eq!(u32::from_be_bytes(png[29..33].try_into().unwrap()), crc32(&png[12..29]));
    }

    #[test]
    fn pixel_formats() {
        // B8G8R8A8: swapped to RGB.
        assert_eq!(to_rgb(87, 1, 1, 4, &[1, 2, 3, 255]).unwrap(), [3, 2, 1]);
        // R10G10B10A2: full red, no green, half blue.
        let v: u32 = 0x3ff | 512 << 20;
        assert_eq!(to_rgb(24, 1, 1, 4, &v.to_le_bytes()).unwrap(), [255, 0, 128]);
        // R16G16B16A16_FLOAT: 1.0, 2.0 (clamped), -1.0 (clamped).
        let px: Vec<u8> = [0x3c00u16, 0x4000, 0xbc00, 0x3c00].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(to_rgb(10, 1, 1, 8, &px).unwrap(), [255, 255, 0]);
        assert!(to_rgb(2, 1, 1, 16, &[0; 16]).is_none());
    }

    /// (photomode #502) A title's console screenshot: asked with [`request_photo`], taken at the
    /// next present, and written from the readback as a PNG at the asked path, its folder made.
    /// The presented texture's copy into the buffer is the card's; here the buffer is filled by
    /// hand.
    #[test]
    fn a_console_screenshot_lands_as_a_png_at_the_asked_path() {
        let Some(host) = crate::host::host() else { return };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("GTA VI").join("2026-11-30_16-00-00.png");
        request_photo(path.clone());
        assert!(take(), "the ask is seen at the present");
        let asks = TAKEN.lock().unwrap().take().unwrap();
        assert_eq!(asks.photo.as_deref(), Some(path.as_path()));
        assert!(!take(), "one ask, one picture");
        const PITCH: u32 = 256;
        let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: 0,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(87),
                Width: 3,
                Height: 2,
                Depth: 1,
                RowPitch: PITCH,
            },
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: u64::from(PITCH) * 2,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: a readback buffer of the device, filled through its mapping.
        let buffer = unsafe {
            host.device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut buffer)
                .unwrap();
            let buffer = buffer.unwrap();
            let mut data = std::ptr::null_mut();
            buffer.Map(0, None, Some(&mut data)).unwrap();
            let rows = std::slice::from_raw_parts_mut(data.cast::<u8>(), PITCH as usize * 2);
            for (i, px) in rows.chunks_exact_mut(4).enumerate() {
                px.copy_from_slice(&[i as u8, (2 * i) as u8, (3 * i) as u8, 255]);
            }
            buffer.Unmap(0, None);
            buffer
        };
        finish(Shot { buffer, footprint, asks, started: std::time::Instant::now() });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let png = loop {
            if let Ok(png) = std::fs::read(&path)
                && png.ends_with(b"IEND\xae\x42\x60\x82")
            {
                break png;
            }
            assert!(std::time::Instant::now() < deadline, "no picture at {}", path.display());
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        // B8G8R8A8 rows of pitch 256: pixel x of row y is texel y * 64 + x, written as RGB.
        let rgb: Vec<u8> = [0u32, 1, 2, 64, 65, 66].iter().flat_map(|&i| [(3 * i) as u8, (2 * i) as u8, i as u8]).collect();
        assert_eq!(png, encode_png(3, 2, &rgb));
    }
}
