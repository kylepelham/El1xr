//! `VICTORY_FG_MV_DUMP=<every s>` (diagnostic, read at start, off by
//! default): every `every` seconds, the motion vectors DLSS-G was given this
//! frame (the velocity pass's texture `dlssg::tag_from_camera` tags) are
//! copied in the same list to a readback buffer and, once that frame's
//! submissions ran, written to `VICTORY_SNAP_DIR` (default `snaps`) as
//! `mv-<seconds>s-f<frame>.png` (red/green: x/y around grey, scaled so the
//! 99th percentile reaches the edge; blue: length) and `.rg32f` (raw
//! little-endian f32 pairs, row by row, for a region check), with a line
//! `fg mv dump: ...` (size, format, gain, the largest and 99th percentile
//! length, share of pixels that move). To check what DLSS-G warps by: a
//! car whose motion vectors miss its deformation shows as its old outline.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

const MIN_EVERY: Duration = Duration::from_secs(1);
const LAND_TIMEOUT: Duration = Duration::from_secs(30);
/// A pixel moves when its vector is longer than this (title units).
const MOVES: f32 = 1e-4;

struct Config {
    every: Duration,
    folder: PathBuf,
}

fn config() -> Option<&'static Config> {
    static C: std::sync::OnceLock<Option<Config>> = std::sync::OnceLock::new();
    C.get_or_init(|| {
        let secs: f64 = std::env::var("VICTORY_FG_MV_DUMP").ok()?.trim().parse().ok()?;
        if !(secs.is_finite() && secs > 0.0) {
            return None;
        }
        let folder = std::env::var_os("VICTORY_SNAP_DIR").map_or_else(|| PathBuf::from("snaps"), PathBuf::from);
        tracing::info!(every_s = secs, folder = %folder.display(), "fg mv dump on (VICTORY_FG_MV_DUMP)");
        Some(Config { every: Duration::from_secs_f64(secs).max(MIN_EVERY), folder })
    })
    .as_ref()
}

struct Pending {
    buffer: ID3D12Resource,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    frame: u64,
    secs: u64,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pending {}

struct State {
    start: Option<Instant>,
    due: Option<Instant>,
    /// Recorded this frame, handed to the writer at the next present.
    recorded: Option<Pending>,
    busy: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    start: None,
    due: None,
    recorded: None,
    busy: false,
});

fn barrier(
    list: &ID3D12GraphicsCommandList,
    t: &ID3D12Resource,
    from: D3D12_RESOURCE_STATES,
    to: D3D12_RESOURCE_STATES,
) {
    let b = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: borrowed for the call; no reference is taken.
                pResource: unsafe { std::mem::transmute_copy(t) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: from,
                StateAfter: to,
            }),
        },
    };
    // SAFETY: an open list; the texture is in `from`.
    unsafe { list.ResourceBarrier(&[b]) };
}

/// In `list`, with `motion` in `state`: records its copy when one is due.
pub(crate) fn record(
    list: &ID3D12GraphicsCommandList,
    motion: &ID3D12Resource,
    state: D3D12_RESOURCE_STATES,
) {
    let Some(config) = config() else { return };
    let now = Instant::now();
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let start = *s.start.get_or_insert(now);
    let due = *s.due.get_or_insert(start + config.every);
    if s.busy || s.recorded.is_some() || now < due {
        return;
    }
    s.due = Some(now + config.every);
    let Some(host) = crate::host::host() else {
        return;
    };
    // SAFETY: a live texture.
    let desc = unsafe { motion.GetDesc() };
    if !matches!(
        desc.Format,
        DXGI_FORMAT_R16G16_FLOAT | DXGI_FORMAT_R32G32_FLOAT
    ) {
        tracing::warn!(format = desc.Format.0, "fg mv dump: motion format not read");
        return;
    }
    let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
    let mut total = 0;
    // SAFETY: outputs for one subresource of a live texture's description.
    unsafe {
        host.device.GetCopyableFootprints(
            &desc,
            0,
            1,
            0,
            Some(&mut footprint),
            None,
            None,
            Some(&mut total),
        )
    };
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
    // SAFETY: plain creation (a dump every few seconds: not on a hot path).
    let made = unsafe {
        host.device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &bd,
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
            &mut buffer,
        )
    };
    let (Ok(()), Some(buffer)) = (made, buffer) else {
        return;
    };
    barrier(list, motion, state, D3D12_RESOURCE_STATE_COPY_SOURCE);
    let to = D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: borrowed for the call.
        pResource: unsafe { std::mem::transmute_copy(&buffer) },
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: footprint,
        },
    };
    let from = D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: as above.
        pResource: unsafe { std::mem::transmute_copy(motion) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: 0,
        },
    };
    // SAFETY: an open list, the texture a copy source, the buffer a copy destination.
    unsafe { list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
    barrier(list, motion, D3D12_RESOURCE_STATE_COPY_SOURCE, state);
    s.recorded = Some(Pending {
        buffer,
        footprint,
        frame: crate::camera::frame(),
        secs: (now - start).as_secs(),
    });
}

/// After a present (the recorded list was sent before it): writes the dump
/// on a thread of its own once every submission so far has run.
pub(crate) fn after_present() {
    let Some(config) = config() else { return };
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = s.recorded.take() else { return };
    s.busy = true;
    drop(s);
    let target = crate::host::submissions_started();
    let folder = config.folder.clone();
    let spawned = std::thread::Builder::new()
        .name("victory-mv-dump".into())
        .spawn(move || {
            let deadline = Instant::now() + LAND_TIMEOUT;
            while crate::host::submissions_finished() < target && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            if crate::host::submissions_finished() >= target {
                write(&p, &folder);
            }
            STATE.lock().unwrap_or_else(|e| e.into_inner()).busy = false;
        });
    if spawned.is_err() {
        STATE.lock().unwrap_or_else(|e| e.into_inner()).busy = false;
    }
}

fn f16(bits: u16) -> f32 {
    crate::pixel_watch::f16_to_f32(bits)
}

/// The vectors as f32 pairs from rows of `format` (`pitch` bytes apart).
pub(crate) fn vectors(
    format: DXGI_FORMAT,
    w: usize,
    h: usize,
    pitch: usize,
    rows: &[u8],
) -> Vec<[f32; 2]> {
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        let row = &rows[y * pitch..];
        for x in 0..w {
            out.push(if format == DXGI_FORMAT_R16G16_FLOAT {
                let b = &row[x * 4..x * 4 + 4];
                [
                    f16(u16::from_le_bytes([b[0], b[1]])),
                    f16(u16::from_le_bytes([b[2], b[3]])),
                ]
            } else {
                let b = &row[x * 8..x * 8 + 8];
                [
                    f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                    f32::from_le_bytes([b[4], b[5], b[6], b[7]]),
                ]
            });
        }
    }
    out
}

/// (largest length, 99th percentile length, share of pixels that move).
pub(crate) fn stats(v: &[[f32; 2]]) -> (f32, f32, f32) {
    let mut len: Vec<f32> = v
        .iter()
        .map(|[x, y]| (x * x + y * y).sqrt())
        .filter(|l| l.is_finite())
        .collect();
    if len.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    len.sort_by(f32::total_cmp);
    let moving = len.iter().filter(|&&l| l > MOVES).count() as f32 / len.len() as f32;
    (len[len.len() - 1], len[(len.len() - 1) * 99 / 100], moving)
}

/// The picture: x and y around grey in red and green, length in blue, `gain` per unit.
pub(crate) fn picture(v: &[[f32; 2]], gain: f32) -> Vec<u8> {
    let c = |f: f32| (128.0 + f * gain).clamp(0.0, 255.0) as u8;
    v.iter()
        .flat_map(|&[x, y]| {
            let l = (x * x + y * y).sqrt();
            [c(x), c(y), (l * gain * 2.0).clamp(0.0, 255.0) as u8]
        })
        .collect()
}

fn write(p: &Pending, folder: &std::path::Path) {
    let f = p.footprint.Footprint;
    let (w, h, pitch) = (f.Width as usize, f.Height as usize, f.RowPitch as usize);
    let mut data = std::ptr::null_mut();
    // SAFETY: the copy ran; the mapping spans the footprint's rows.
    let v = unsafe {
        if p.buffer.Map(0, None, Some(&mut data)).is_err() || data.is_null() {
            return;
        }
        let rows = std::slice::from_raw_parts(data.cast::<u8>(), pitch * h);
        let v = vectors(f.Format, w, h, pitch, rows);
        p.buffer.Unmap(0, None);
        v
    };
    let (max, p99, moving) = stats(&v);
    let gain = if p99 > 0.0 { 127.0 / p99 } else { 1.0 };
    let base = folder.join(format!("mv-{:04}s-f{}", p.secs, p.frame));
    let png = crate::screenshot::encode_png(w as u32, h as u32, &picture(&v, gain));
    let raw: Vec<u8> = v
        .iter()
        .flat_map(|[x, y]| x.to_le_bytes().into_iter().chain(y.to_le_bytes()))
        .collect();
    let saved = std::fs::create_dir_all(folder)
        .and_then(|()| std::fs::write(base.with_extension("png"), png))
        .and_then(|()| std::fs::write(base.with_extension("rg32f"), raw));
    tracing::info!(
        path = %base.display(),
        frame = p.frame,
        size = ?[w, h],
        format = f.Format.0,
        gain,
        max,
        p99,
        moving = format_args!("{:.3}", moving),
        saved = saved.is_ok(),
        "fg mv dump"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vectors_read_both_formats() {
        // 2x1 of R16G16_FLOAT: (1, -2), (0, 0.5); a padded pitch of 12.
        let mut rows = vec![0u8; 12];
        rows[0..2].copy_from_slice(&0x3c00u16.to_le_bytes());
        rows[2..4].copy_from_slice(&0xc000u16.to_le_bytes());
        rows[6..8].copy_from_slice(&0x3800u16.to_le_bytes());
        assert_eq!(
            vectors(DXGI_FORMAT_R16G16_FLOAT, 2, 1, 12, &rows),
            [[1.0, -2.0], [0.0, 0.5]]
        );
        let rows: Vec<u8> = [3.0f32, -4.0]
            .iter()
            .flat_map(|f| f.to_le_bytes())
            .collect();
        assert_eq!(
            vectors(DXGI_FORMAT_R32G32_FLOAT, 1, 1, 8, &rows),
            [[3.0, -4.0]]
        );
    }

    #[test]
    fn stats_and_picture() {
        let mut v = vec![[0.0f32, 0.0]; 99];
        v.push([3.0, 4.0]);
        let (max, p99, moving) = stats(&v);
        assert_eq!((max, p99), (5.0, 0.0));
        assert!((moving - 0.01).abs() < 1e-6);
        assert_eq!(
            picture(&[[0.0, 0.0], [1.0, -1.0]], 100.0),
            [128, 128, 0, 228, 28, 255]
        );
    }
}
