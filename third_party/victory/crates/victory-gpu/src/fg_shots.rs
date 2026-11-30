//! `VICTORY_FG_SHOTS=<every s>[,<count>]` (diagnostic, read at start, off by
//! default): pictures of the frames the display actually received, generated
//! ones included. Our snaps (`snap.rs`) copy the title's plane in our own
//! present, before Streamline interpolates, so no snap can show a frame
//! DLSS-G made. A thread of its own duplicates the desktop output the game
//! window is on (DXGI desktop duplication, a D3D11 device on that adapter)
//! and every `every` seconds saves `count` (default 8, at most 32) frames in
//! a row, cut to the game window's client area, at half size, as
//! `fgshot-<seconds>s-<burst>-<i>.png` in `VICTORY_SNAP_DIR` (default
//! `snaps`). With 2x frame generation every other picture of a burst is a
//! generated one. Line per burst: `fg shots: burst ...` with each frame's
//! `accumulated` (presents the compositor folded into it: more than 1 means
//! one was not seen) and its gap from the one before.

use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

const DEFAULT_COUNT: usize = 8;
const MAX_COUNT: usize = 32;
const MIN_EVERY: Duration = Duration::from_secs(2);
/// How long one frame of a burst is waited for.
const FRAME_WAIT_MS: u32 = 250;

/// The game window (as an address), set when DLSS-G starts.
static WINDOW: AtomicIsize = AtomicIsize::new(0);

#[derive(Debug, PartialEq)]
pub(crate) struct Config {
    pub every: Duration,
    pub count: usize,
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
        .and_then(|c| c.trim().parse::<usize>().ok())
        .unwrap_or(DEFAULT_COUNT)
        .clamp(1, MAX_COUNT);
    Some(Config {
        every: Duration::from_secs_f64(secs).max(MIN_EVERY),
        count,
    })
}

/// The part of an output's picture (`output`: its desktop rectangle) the
/// window's client area (`client`: left, top, width, height on the desktop)
/// covers, as (x, y, width, height) in the picture; `None` when it is not on it.
pub(crate) fn crop(output: [i32; 4], client: [i32; 4]) -> Option<[usize; 4]> {
    let [ol, ot, or, ob] = output;
    let [cl, ct, cw, ch] = client;
    let (l, t) = (cl.max(ol), ct.max(ot));
    let (r, b) = ((cl + cw).min(or), (ct + ch).min(ob));
    (r > l && b > t).then(|| {
        [
            (l - ol) as usize,
            (t - ot) as usize,
            (r - l) as usize,
            (b - t) as usize,
        ]
    })
}

/// Starts the thread once (`VICTORY_FG_SHOTS` set) for `window`.
pub(crate) fn start(window: isize) {
    WINDOW.store(window, Ordering::Relaxed);
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let Some(config) = std::env::var("VICTORY_FG_SHOTS").ok().as_deref().and_then(parse) else {
            return;
        };
        let folder = std::env::var_os("VICTORY_SNAP_DIR").map_or_else(|| PathBuf::from("snaps"), PathBuf::from);
        tracing::info!(every_s = config.every.as_secs_f64(), count = config.count, folder = %folder.display(), "fg shots on (VICTORY_FG_SHOTS): presented frames from the desktop");
        let _ = std::thread::Builder::new()
            .name("victory-fg-shots".into())
            .spawn(move || run(config, folder));
    });
}

fn client() -> Option<[i32; 4]> {
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect;
    let w = WINDOW.load(Ordering::Relaxed) as windows_sys::Win32::Foundation::HWND;
    // SAFETY: plain queries on a window handle (a dead one just fails).
    unsafe {
        let mut r = std::mem::zeroed::<RECT>();
        let mut o = POINT { x: 0, y: 0 };
        (GetClientRect(w, &mut r) != 0
            && ClientToScreen(w, &mut o) != 0
            && r.right > 0
            && r.bottom > 0)
            .then_some([o.x, o.y, r.right, r.bottom])
    }
}

/// The adapter and output the point is on.
fn output_at(
    x: i32,
    y: i32,
) -> windows::core::Result<Option<(IDXGIAdapter1, IDXGIOutput1, [i32; 4])>> {
    // SAFETY: plain DXGI enumeration.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut a = 0;
        while let Ok(adapter) = factory.EnumAdapters1(a) {
            let mut o = 0;
            while let Ok(output) = adapter.EnumOutputs(o) {
                let d = output.GetDesc()?;
                let r = d.DesktopCoordinates;
                if x >= r.left && x < r.right && y >= r.top && y < r.bottom {
                    return Ok(Some((
                        adapter,
                        output.cast()?,
                        [r.left, r.top, r.right, r.bottom],
                    )));
                }
                o += 1;
            }
            a += 1;
        }
        Ok(None)
    }
}

struct Dup {
    context: ID3D11DeviceContext,
    device: ID3D11Device,
    dup: IDXGIOutputDuplication,
    rect: [i32; 4],
    staging: Option<(u32, u32, ID3D11Texture2D)>,
}

fn open(client: [i32; 4]) -> Result<Dup, String> {
    let (cx, cy) = (client[0] + client[2] / 2, client[1] + client[3] / 2);
    let (adapter, output, rect) = output_at(cx, cy)
        .map_err(|e| e.to_string())?
        .ok_or("the game window is on no output")?;
    let mut device = None;
    let mut context = None;
    // SAFETY: plain creation on the adapter the window is on.
    unsafe {
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .map_err(|e| format!("D3D11CreateDevice: {e}"))?;
    }
    let (device, context) = (
        device.ok_or("no D3D11 device")?,
        context.ok_or("no D3D11 context")?,
    );
    // SAFETY: a live output and device.
    let dup =
        unsafe { output.DuplicateOutput(&device) }.map_err(|e| format!("DuplicateOutput: {e}"))?;
    Ok(Dup {
        context,
        device,
        dup,
        rect,
        staging: None,
    })
}

/// One frame: (picture in RGB, width, height, accumulated presents).
fn grab(d: &mut Dup, cut: [usize; 4]) -> Result<Option<(Vec<u8>, usize, usize, u32)>, String> {
    let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
    let mut res = None;
    // SAFETY: a live duplication; out parameters.
    match unsafe { d.dup.AcquireNextFrame(FRAME_WAIT_MS, &mut info, &mut res) } {
        Ok(()) => {}
        Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
        Err(e) => return Err(format!("AcquireNextFrame: {e}")),
    }
    let out = (|| -> Result<Option<(Vec<u8>, usize, usize, u32)>, String> {
        if info.LastPresentTime == 0 {
            return Ok(None); // the pointer moved, not the picture
        }
        let tex: ID3D11Texture2D = res
            .ok_or("no desktop texture")?
            .cast()
            .map_err(|e| e.to_string())?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: a live texture.
        unsafe { tex.GetDesc(&mut desc) };
        let staging = match &d.staging {
            Some((w, h, s)) if *w == desc.Width && *h == desc.Height => s.clone(),
            _ => {
                let sd = D3D11_TEXTURE2D_DESC {
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                    ..desc
                };
                let mut s = None;
                // SAFETY: plain creation.
                unsafe { d.device.CreateTexture2D(&sd, None, Some(&mut s)) }
                    .map_err(|e| e.to_string())?;
                let s = s.ok_or("no staging texture")?;
                d.staging = Some((desc.Width, desc.Height, s.clone()));
                s
            }
        };
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: same size and format; the map is read within its rows and undone.
        let rgb = unsafe {
            d.context.CopyResource(&staging, &tex);
            d.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m))
                .map_err(|e| e.to_string())?;
            let pitch = m.RowPitch as usize;
            let [x, y, w, h] = cut;
            let h = h.min((desc.Height as usize).saturating_sub(y));
            let w = w.min((desc.Width as usize).saturating_sub(x));
            let rows =
                std::slice::from_raw_parts(m.pData.cast::<u8>(), pitch * desc.Height as usize);
            let mut cut_rows = Vec::with_capacity(w * 4 * h);
            for r in y..y + h {
                cut_rows.extend_from_slice(&rows[r * pitch + x * 4..r * pitch + (x + w) * 4]);
            }
            d.context.Unmap(&staging, 0);
            crate::screenshot::to_rgb(desc.Format.0 as u32, w, h, w * 4, &cut_rows)
                .map(|v| (v, w, h))
        };
        Ok(rgb.map(|(v, w, h)| (v, w, h, info.AccumulatedFrames)))
    })();
    // SAFETY: the frame acquired above.
    let _ = unsafe { d.dup.ReleaseFrame() };
    out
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

fn run(config: Config, folder: PathBuf) {
    let start = Instant::now();
    let mut dup: Option<Dup> = None;
    let mut burst = 0u32;
    let mut told = false;
    loop {
        std::thread::sleep(config.every);
        let Some(client) = client() else { continue };
        if dup.is_none() {
            match open(client) {
                Ok(d) => dup = Some(d),
                Err(why) => {
                    if !told {
                        told = true;
                        tracing::warn!(
                            why,
                            "fg shots: no desktop duplication; retrying each period"
                        );
                    }
                    continue;
                }
            }
        }
        let d = dup.as_mut().expect("opened above");
        let Some(cut) = crop(d.rect, client) else {
            continue;
        };
        burst += 1;
        let secs = start.elapsed().as_secs();
        let mut frames = Vec::new();
        let mut last = Instant::now();
        // Drop the frame already waiting (older than the burst).
        let _ = grab(d, cut);
        while frames.len() < config.count {
            match grab(d, cut) {
                Ok(Some(f)) => {
                    let gap = last.elapsed().as_secs_f64() * 1000.0;
                    last = Instant::now();
                    frames.push((f, gap));
                }
                Ok(None) => {}
                Err(why) => {
                    tracing::warn!(why, "fg shots: duplication lost; reopening next period");
                    dup = None;
                    break;
                }
            }
        }
        let mut accumulated = Vec::new();
        let mut gaps = Vec::new();
        for (i, ((rgb, w, h, acc), gap)) in frames.into_iter().enumerate() {
            let (half, hw, hh) = halve(&rgb, w, h);
            let path = folder.join(format!("fgshot-{secs:04}s-{burst}-{i}.png"));
            let png = crate::screenshot::encode_png(hw as u32, hh as u32, &half);
            if let Err(e) =
                std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&path, png))
            {
                tracing::warn!(error = %e, path = %path.display(), "fg shot not saved");
            }
            accumulated.push(acc);
            gaps.push(format!("{gap:.1}"));
        }
        tracing::info!(
            burst,
            secs,
            frames = accumulated.len(),
            ?accumulated,
            gaps_ms = %gaps.join(","),
            status = %crate::dlssg_status::line().unwrap_or_default(),
            "fg shots: burst"
        );
    }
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
            parse("5,4"),
            Some(Config {
                every: Duration::from_secs(5),
                count: 4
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
    fn the_window_is_cut_out_of_its_output() {
        // A 1920x1080 client at (100, 50) on a 2560x1440 output at the origin.
        assert_eq!(
            crop([0, 0, 2560, 1440], [100, 50, 1920, 1080]),
            Some([100, 50, 1920, 1080])
        );
        // Half off the right edge of a second output at x=2560.
        assert_eq!(
            crop([2560, 0, 5120, 1440], [4000, 0, 1920, 1080]),
            Some([1440, 0, 1120, 1080])
        );
        assert_eq!(crop([0, 0, 2560, 1440], [3000, 0, 100, 100]), None);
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
