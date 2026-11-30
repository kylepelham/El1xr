//! `VICTORY_FG_CAPTURE=<every s>[,<count>]` (diagnostic, read at start, off
//! by default): pictures of the frames DLSS-G presented, read from
//! Streamline's own (native) swap chain, never from the screen. Our snaps
//! copy the title's plane in our present, before Streamline interpolates,
//! so they cannot show a generated frame. Every `every` seconds, after
//! `count` (default 4, at most 16) presents in a row, the native chain's
//! buffer presented last is copied on the title's queue (after that
//! present's work) to a readback buffer, and a thread of its own writes it
//! at half size as `fgcap-<seconds>s-<burst>-<i>-<gen|real>.png` into
//! `VICTORY_SNAP_DIR` (default `snaps`, which gpud collects). With
//! `VICTORY_FG_SHOW_GENERATED=1` Streamline presents only generated frames,
//! so every picture taken while generating is one (`gen` in the name);
//! without it the last presented one is the real frame. Line per picture:
//! `fg capture: ...`.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::{GUID, Interface};

const DEFAULT_COUNT: u32 = 4;
const MAX_COUNT: u32 = 16;
const MIN_EVERY: Duration = Duration::from_secs(2);
/// Streamline's id for "the native interface under this proxy"
/// (ProgrammingGuide.md, "obtain native interfaces"); the query adds a reference.
const NATIVE: GUID = GUID::from_u128(0xADEC44E2_61F0_45C3_AD9F_1B37379284FF);

#[derive(Debug, PartialEq)]
pub(crate) struct Config {
    pub every: Duration,
    pub count: u32,
}

/// `<every s>[,<count>]`; `None` (off) for 0, nothing or no number.
pub(crate) fn parse(text: &str) -> Option<Config> {
    let mut parts = text.split(',');
    let secs: f64 = parts.next()?.trim().parse().ok()?;
    if !(secs.is_finite() && secs > 0.0) {
        return None;
    }
    let count = parts
        .next()
        .and_then(|c| c.trim().parse::<u32>().ok())
        .unwrap_or(DEFAULT_COUNT)
        .clamp(1, MAX_COUNT);
    Some(Config {
        every: Duration::from_secs_f64(secs).max(MIN_EVERY),
        count,
    })
}

/// The buffer presented last: the one before the chain's current index.
pub(crate) fn last_presented(current: u32, buffers: u32) -> u32 {
    (current + buffers.max(1) - 1) % buffers.max(1)
}

fn config() -> Option<&'static (Config, PathBuf)> {
    static C: std::sync::OnceLock<Option<(Config, PathBuf)>> = std::sync::OnceLock::new();
    C.get_or_init(|| {
        let config = parse(&std::env::var("VICTORY_FG_CAPTURE").ok()?)?;
        let folder = std::env::var_os("VICTORY_SNAP_DIR").map_or_else(|| PathBuf::from("snaps"), PathBuf::from);
        tracing::info!(every_s = config.every.as_secs_f64(), count = config.count, folder = %folder.display(), "fg capture on (VICTORY_FG_CAPTURE): Streamline's presented buffers");
        Some((config, folder))
    })
    .as_ref()
}

struct State {
    native: Option<IDXGISwapChain3>,
    start: Option<Instant>,
    due: Option<Instant>,
    burst: u32,
    /// Pictures still to take in this burst.
    left: u32,
    /// A picture is being written.
    busy: bool,
}
// SAFETY: DXGI/D3D12 objects are free-threaded; used under the lock.
unsafe impl Send for State {}

static STATE: Mutex<State> = Mutex::new(State {
    native: None,
    start: None,
    due: None,
    burst: 0,
    left: 0,
    busy: false,
});

fn lock() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// At DLSS-G's start: the native chain under Streamline's proxy `proxy`.
pub(crate) fn start(proxy: &IDXGISwapChain3) {
    if config().is_none() {
        return;
    }
    let mut raw = std::ptr::null_mut();
    // SAFETY: a live proxy; the query adds a reference we own.
    let native = unsafe { proxy.query(&NATIVE, &mut raw) }
        .ok()
        .ok()
        .filter(|_| !raw.is_null())
        // SAFETY: an owned IDXGISwapChain pointer (the query's reference).
        .and_then(|()| unsafe { unknown_from(raw) }.cast::<IDXGISwapChain3>().ok());
    if native.is_none() {
        tracing::warn!("fg capture: Streamline gave no native swap chain; off");
    }
    lock().native = native;
}

/// # Safety
/// `raw` is an owned COM pointer.
unsafe fn unknown_from(raw: *mut std::ffi::c_void) -> windows::core::IUnknown {
    // SAFETY: as the caller says.
    unsafe { windows::core::IUnknown::from_raw(raw) }
}

struct Shot {
    buffer: ID3D12Resource,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    fence: ID3D12Fence,
    // Kept alive until the copy ran.
    _list: ID3D12GraphicsCommandList,
    _alloc: ID3D12CommandAllocator,
    name: String,
    index: u32,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Shot {}

/// After the proxy's present: takes a picture when one is due. `generated`:
/// DLSS-G generated this frame and shows only generated frames.
pub(crate) fn after_present(generated: bool) {
    let Some((config, folder)) = config() else {
        return;
    };
    let now = Instant::now();
    let mut s = lock();
    let Some(native) = s.native.clone() else {
        return;
    };
    let start = *s.start.get_or_insert(now);
    let due = *s.due.get_or_insert(start + config.every);
    if s.left == 0 {
        if now < due {
            return;
        }
        s.burst += 1;
        s.left = config.count;
        s.due = Some(now + config.every);
    }
    if s.busy {
        return; // the burst goes on at the next present
    }
    let i = config.count - s.left;
    s.left -= 1;
    let name = format!(
        "fgcap-{:04}s-{}-{}-{}.png",
        (now - start).as_secs(),
        s.burst,
        i,
        if generated { "gen" } else { "real" }
    );
    match record(&native, name) {
        Ok(shot) => {
            s.busy = true;
            drop(s);
            let folder = folder.clone();
            let spawned = std::thread::Builder::new()
                .name("victory-fg-capture".into())
                .spawn(move || {
                    write(shot, &folder);
                    lock().busy = false;
                });
            if spawned.is_err() {
                lock().busy = false;
            }
        }
        Err(why) => tracing::warn!(why, "fg capture: not taken"),
    }
}

fn record(native: &IDXGISwapChain3, name: String) -> Result<Shot, String> {
    let host = crate::host::host().ok_or("no host")?;
    let e = |e: windows::core::Error| e.to_string();
    // SAFETY: plain queries and creation on live objects; the list is
    // recorded, closed and sent on the title's queue (after the present's
    // work), then fenced.
    unsafe {
        let desc = native.GetDesc1().map_err(e)?;
        let index = last_presented(native.GetCurrentBackBufferIndex(), desc.BufferCount);
        let back: ID3D12Resource = native.GetBuffer(index).map_err(e)?;
        let tdesc = back.GetDesc();
        let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let mut total = 0;
        host.device.GetCopyableFootprints(
            &tdesc,
            0,
            1,
            0,
            Some(&mut footprint),
            None,
            None,
            Some(&mut total),
        );
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_READBACK,
            ..Default::default()
        };
        let bd = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: total,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        host.device
            .CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &bd,
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut buffer,
            )
            .map_err(e)?;
        let buffer = buffer.ok_or("no readback buffer")?;
        let alloc: ID3D12CommandAllocator = host
            .device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            .map_err(e)?;
        let list: ID3D12GraphicsCommandList = host
            .device
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
            .map_err(e)?;
        let barrier = |from, to| D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: std::mem::transmute_copy(&back),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: from,
                    StateAfter: to,
                }),
            },
        };
        list.ResourceBarrier(&[barrier(
            D3D12_RESOURCE_STATE_PRESENT,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
        let to = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&buffer),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: footprint,
            },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&back),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: 0,
            },
        };
        list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
        list.ResourceBarrier(&[barrier(
            D3D12_RESOURCE_STATE_COPY_SOURCE,
            D3D12_RESOURCE_STATE_PRESENT,
        )]);
        list.Close().map_err(e)?;
        let fence: ID3D12Fence = host
            .device
            .CreateFence(0, D3D12_FENCE_FLAG_NONE)
            .map_err(e)?;
        host.queue
            .ExecuteCommandLists(&[Some(list.cast().map_err(e)?)]);
        host.queue.Signal(&fence, 1).map_err(e)?;
        Ok(Shot {
            buffer,
            footprint,
            fence,
            _list: list,
            _alloc: alloc,
            name,
            index,
        })
    }
}

fn write(shot: Shot, folder: &std::path::Path) {
    // SAFETY: a fence we made; the event is waited for and closed with the process.
    let landed = unsafe {
        match CreateEventW(None, false, false, None) {
            Ok(event) => {
                shot.fence.SetEventOnCompletion(1, event).is_ok()
                    && WaitForSingleObject(event, INFINITE).0 == 0
            }
            Err(_) => false,
        }
    };
    if !landed {
        tracing::warn!(name = shot.name, "fg capture: the copy did not land");
        return;
    }
    let f = shot.footprint.Footprint;
    let (w, h, pitch) = (f.Width as usize, f.Height as usize, f.RowPitch as usize);
    let mut data = std::ptr::null_mut();
    // SAFETY: the copy ran; the mapping spans the footprint's rows.
    let rgb = unsafe {
        if shot.buffer.Map(0, None, Some(&mut data)).is_err() || data.is_null() {
            return;
        }
        let rows = std::slice::from_raw_parts(data.cast::<u8>(), pitch * h);
        let rgb = crate::screenshot::to_rgb(f.Format.0 as u32, w, h, pitch, rows);
        shot.buffer.Unmap(0, None);
        rgb
    };
    let Some(rgb) = rgb else {
        tracing::warn!(
            format = f.Format.0,
            "fg capture: presented format not converted"
        );
        return;
    };
    let (half, hw, hh) = halve(&rgb, w, h);
    let path = folder.join(&shot.name);
    let png = crate::screenshot::encode_png(hw as u32, hh as u32, &half);
    let saved = std::fs::create_dir_all(folder).and_then(|()| std::fs::write(&path, png));
    tracing::info!(path = %path.display(), buffer = shot.index, saved = saved.is_ok(), "fg capture: picture");
}

/// 8-bit RGB at half size (every other pixel of every other row).
fn halve(rgb: &[u8], w: usize, h: usize) -> (Vec<u8>, usize, usize) {
    let (hw, hh) = ((w / 2).max(1), (h / 2).max(1));
    let mut out = Vec::with_capacity(hw * hh * 3);
    for y in 0..hh {
        let row = (2 * y).min(h - 1) * w * 3;
        for x in 0..hw {
            let at = row + (2 * x).min(w - 1) * 3;
            out.extend_from_slice(&rgb[at..at + 3]);
        }
    }
    (out, hw, hh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_is_a_period_and_a_count() {
        assert_eq!(
            parse("10"),
            Some(Config {
                every: Duration::from_secs(10),
                count: DEFAULT_COUNT
            })
        );
        assert_eq!(
            parse("5,8"),
            Some(Config {
                every: Duration::from_secs(5),
                count: 8
            })
        );
        assert_eq!(
            parse("0.5,99"),
            Some(Config {
                every: MIN_EVERY,
                count: MAX_COUNT
            })
        );
        for off in ["", "0", "-1", "x", "NaN"] {
            assert_eq!(parse(off), None, "{off:?}");
        }
    }

    #[test]
    fn the_last_presented_buffer_is_the_one_before_the_current() {
        assert_eq!(last_presented(0, 3), 2);
        assert_eq!(last_presented(2, 3), 1);
        assert_eq!(last_presented(0, 0), 0);
    }

    #[test]
    fn halving_keeps_every_other_pixel() {
        let rgb: Vec<u8> = (0..16u8).flat_map(|i| [i; 3]).collect();
        assert_eq!(
            halve(&rgb, 4, 4),
            (vec![0, 0, 0, 2, 2, 2, 8, 8, 8, 10, 10, 10], 2, 2)
        );
    }
}
