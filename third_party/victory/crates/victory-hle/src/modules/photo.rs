//! (El1xr, photomode #502) `VICTORY_PHOTO_SAVE=1` (Live, off by default): the title's photos
//! land in the user's Pictures folder (`FOLDERID_Pictures`), as
//! `GTA VI\<date>_<time>.<png|jpg>`. Two ways in:
//!
//! * A console screenshot (`XAppCaptureTakeScreenshot`, [`super::display`]): the next presented
//!   frame, read back by victory-gpu and written as a PNG; the call then succeeds as on a console.
//! * An image the title writes itself: a whole JPEG or PNG found inside a game-save blob
//!   ([`super::xgamesave`]) or inside a file the title wrote on one of its drives
//!   ([`super::files`]), copied out byte for byte (the title's own encoding and resolution).
//!
//! With the switch on, every game-save blob written and every title file opened for writing is
//! logged (`photo save: ...`, with its size and first bytes), so a run shows where a photo went.
//! An image already in the folder (same bytes) is not written again: a gallery container that is
//! rewritten whole with every new photo adds only the new one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use victory_core::settings::Live;

static ON: Live = Live::flag("VICTORY_PHOTO_SAVE");

/// The folder under Pictures.
const FOLDER: &str = "GTA VI";
/// Smaller images are thumbnails or icons, not photos.
const MIN_SIDE: u32 = 320;
/// A title file larger than this is not read for photos.
const MAX_FILE: u64 = 256 << 20;
/// How long a file opened for writing is left before it is read: the title's writes land.
const FILE_SETTLE: Duration = Duration::from_secs(3);

pub fn enabled() -> bool {
    ON.get_bool()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Jpeg,
    Png,
}

impl Kind {
    pub fn ext(self) -> &'static str {
        match self {
            Kind::Jpeg => "jpg",
            Kind::Png => "png",
        }
    }
}

/// A whole image inside some bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub kind: Kind,
    pub range: std::ops::Range<usize>,
    pub width: u32,
    pub height: u32,
}

const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Every whole JPEG and PNG in `data` at least [`MIN_SIDE`] on each side, in order. Images
/// inside a found one (a JPEG's thumbnail) are part of it.
pub fn images(data: &[u8]) -> Vec<Found> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 8 <= data.len() {
        let found = if data[i..].starts_with(&[0xff, 0xd8, 0xff]) {
            jpeg_end(data, i).map(|(end, w, h)| (Kind::Jpeg, end, w, h))
        } else if data[i..].starts_with(PNG_SIGNATURE) {
            png_end(data, i).map(|(end, w, h)| (Kind::Png, end, w, h))
        } else {
            None
        };
        match found {
            Some((kind, end, width, height)) if width >= MIN_SIDE && height >= MIN_SIDE => {
                out.push(Found {
                    kind,
                    range: i..end,
                    width,
                    height,
                });
                i = end;
            }
            Some((_, end, _, _)) => i = end,
            None => i += 1,
        }
    }
    out
}

fn be16(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn be32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// The end of the JPEG starting at `start` (just past its EOI) and its size from the frame
/// header, walking the marker segments and skipping each scan's entropy-coded data.
fn jpeg_end(data: &[u8], start: usize) -> Option<(usize, u32, u32)> {
    let mut i = start + 2;
    let mut size = None;
    loop {
        if *data.get(i)? != 0xff {
            return None;
        }
        while *data.get(i)? == 0xff {
            i += 1;
        }
        let marker = data[i];
        i += 1;
        match marker {
            0xd9 => return size.map(|(w, h)| (i, w, h)),
            0x01 | 0xd0..=0xd8 => continue,
            _ => {}
        }
        let len = usize::from(be16(data, i)?);
        if len < 2 || i + len > data.len() {
            return None;
        }
        // Start of frame: every 0xc0..0xcf but DHT (c4), JPG (c8) and DAC (cc).
        if (0xc0..=0xcf).contains(&marker) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
            let h = u32::from(be16(data, i + 3)?);
            let w = u32::from(be16(data, i + 5)?);
            size = Some((w, h));
        }
        i += len;
        if marker == 0xda {
            // Entropy-coded data: a 0xff is followed by a stuffed 0, a restart marker, or the
            // next marker.
            loop {
                let (b, next) = (*data.get(i)?, *data.get(i + 1)?);
                if b == 0xff && next != 0 && !(0xd0..=0xd7).contains(&next) {
                    break;
                }
                i += 1;
            }
        }
    }
}

/// The end of the PNG starting at `start` (just past its IEND chunk) and its size from IHDR.
fn png_end(data: &[u8], start: usize) -> Option<(usize, u32, u32)> {
    let mut i = start + PNG_SIGNATURE.len();
    if data.get(i + 4..i + 8)? != b"IHDR" {
        return None;
    }
    let (w, h) = (be32(data, i + 8)?, be32(data, i + 12)?);
    loop {
        let len = be32(data, i)? as usize;
        let kind = data.get(i + 4..i + 8)?;
        let end = i.checked_add(12)?.checked_add(len)?;
        if end > data.len() {
            return None;
        }
        if kind == b"IEND" {
            return Some((end, w, h));
        }
        i = end;
    }
}

/// `2026-11-30_14-05-09`: a file name stem that sorts by time.
pub fn stamp_of(year: u16, month: u16, day: u16, hour: u16, minute: u16, second: u16) -> String {
    format!("{year:04}-{month:02}-{day:02}_{hour:02}-{minute:02}-{second:02}")
}

#[cfg(windows)]
fn stamp() -> String {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: a plain struct filled by the call.
    let t = unsafe {
        let mut t = std::mem::zeroed();
        GetLocalTime(&mut t);
        t
    };
    stamp_of(t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// `folder\<stem>.<ext>`, or `<stem>-2.<ext>`, `-3`... when taken.
pub fn fresh_path(folder: &Path, stem: &str, ext: &str) -> PathBuf {
    let mut path = folder.join(format!("{stem}.{ext}"));
    let mut n = 2;
    while path.exists() {
        path = folder.join(format!("{stem}-{n}.{ext}"));
        n += 1;
    }
    path
}

/// The user's Pictures folder (`FOLDERID_Pictures`, so a moved or OneDrive one too), else
/// `%USERPROFILE%\Pictures`.
#[cfg(windows)]
pub fn pictures() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_Pictures, SHGetKnownFolderPath};
    let mut wide: *mut u16 = std::ptr::null_mut();
    // SAFETY: a known folder id and an out pointer; the string is freed below.
    let hr =
        unsafe { SHGetKnownFolderPath(&FOLDERID_Pictures, 0, std::ptr::null_mut(), &mut wide) };
    let known = (hr >= 0 && !wide.is_null()).then(|| {
        // SAFETY: a NUL-terminated string from the call.
        let len = (0..).take_while(|&i| unsafe { *wide.add(i) } != 0).count();
        // SAFETY: `len` characters read above.
        PathBuf::from(std::ffi::OsString::from_wide(unsafe {
            std::slice::from_raw_parts(wide, len)
        }))
    });
    // SAFETY: null or the call's allocation.
    unsafe { CoTaskMemFree(wide.cast()) };
    known.or_else(|| std::env::var_os("USERPROFILE").map(|home| Path::new(&home).join("Pictures")))
}

#[cfg(windows)]
pub fn folder() -> Option<PathBuf> {
    Some(pictures()?.join(FOLDER))
}

/// Where a console screenshot taken now goes (`None` without a Pictures folder); the writer
/// makes the folder.
#[cfg(windows)]
pub fn screenshot_path() -> Option<PathBuf> {
    Some(fresh_path(&folder()?, &stamp(), "png"))
}

/// Whether `folder` already holds a file with exactly these bytes.
fn already_in(folder: &Path, bytes: &[u8]) -> bool {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return false;
    };
    entries.flatten().any(|e| {
        e.metadata()
            .is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64)
            && std::fs::read(e.path()).is_ok_and(|b| b == bytes)
    })
}

/// Writes each new image in `data` to `folder`; returns the paths written.
pub fn save_images(folder: &Path, stem: &str, data: &[u8]) -> std::io::Result<Vec<PathBuf>> {
    let mut written = Vec::new();
    for found in images(data) {
        let bytes = &data[found.range.clone()];
        if already_in(folder, bytes) {
            continue;
        }
        std::fs::create_dir_all(folder)?;
        let path = fresh_path(folder, stem, found.kind.ext());
        std::fs::write(&path, bytes)?;
        tracing::info!(
            path = %path.display(),
            kind = found.kind.ext(),
            width = found.width,
            height = found.height,
            bytes = bytes.len(),
            "photo save: image written"
        );
        written.push(path);
    }
    Ok(written)
}

fn head(data: &[u8]) -> String {
    data.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

#[cfg(windows)]
fn save_from(source: &str, data: &[u8]) {
    let Some(folder) = folder() else {
        tracing::warn!(source, "photo save: no Pictures folder");
        return;
    };
    if let Err(e) = save_images(&folder, &stamp(), data) {
        tracing::warn!(source, error = %e, "photo save: image not written");
    }
}

/// A game-save blob the title wrote (with the switch on): logged, and its images saved.
#[cfg(windows)]
pub fn note_blob(container: &str, blob: &str, data: &[u8]) {
    if !enabled() {
        return;
    }
    tracing::info!(
        container,
        blob,
        bytes = data.len(),
        head = head(data),
        "photo save: game-save blob written"
    );
    save_from(&format!("game save {container}/{blob}"), data);
}

/// A title file opened for writing at host path `path` (with the switch on): logged, and read
/// for images once its writes have settled ([`FILE_SETTLE`] after the last open).
#[cfg(windows)]
pub fn note_file_write(path: &Path) {
    if !enabled() {
        return;
    }
    static WATCH: OnceLock<Mutex<Sender<PathBuf>>> = OnceLock::new();
    let watch = WATCH.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("victory-photo-watch".into())
            .spawn(move || watch_files(rx));
        Mutex::new(tx)
    });
    let _ = watch
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .send(path.to_path_buf());
}

#[cfg(windows)]
fn watch_files(rx: Receiver<PathBuf>) {
    let mut due: HashMap<PathBuf, Instant> = HashMap::new();
    loop {
        let wait = due.values().min().map_or(Duration::from_secs(3600), |t| {
            t.saturating_duration_since(Instant::now())
        });
        match rx.recv_timeout(wait) {
            Ok(path) => {
                if !due.contains_key(&path) {
                    tracing::info!(path = %path.display(), "photo save: title file opened for writing");
                }
                due.insert(path, Instant::now() + FILE_SETTLE);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let now = Instant::now();
        let ready: Vec<PathBuf> = due
            .iter()
            .filter(|(_, t)| **t <= now)
            .map(|(p, _)| p.clone())
            .collect();
        for path in ready {
            due.remove(&path);
            let small = std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= MAX_FILE);
            let Some(data) = small.then(|| std::fs::read(&path).ok()).flatten() else {
                continue;
            };
            tracing::info!(path = %path.display(), bytes = data.len(), head = head(&data), "photo save: title file read");
            save_from(&path.display().to_string(), &data);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal baseline JPEG of `w` x `h`: SOI, an APP0, SOF0, SOS with entropy bytes that hold
    /// a stuffed 0xff and a restart marker, EOI.
    fn jpeg(w: u16, h: u16) -> Vec<u8> {
        let mut j = vec![0xff, 0xd8];
        j.extend([0xff, 0xe0, 0, 7, b'J', b'F', b'I', b'F', 0]);
        j.extend([0xff, 0xc0, 0, 11, 8]);
        j.extend(h.to_be_bytes());
        j.extend(w.to_be_bytes());
        j.extend([1, 1, 0x11, 0]);
        j.extend([0xff, 0xda, 0, 8, 1, 1, 0, 0, 0x3f, 0]);
        j.extend([0x12, 0xff, 0x00, 0x34, 0xff, 0xd0, 0x56, 0xff, 0xd9]);
        j
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut p = PNG_SIGNATURE.to_vec();
        let mut chunk = |kind: &[u8; 4], body: &[u8]| {
            p.extend((body.len() as u32).to_be_bytes());
            p.extend(kind);
            p.extend(body);
            p.extend([0; 4]);
        };
        let mut ihdr = w.to_be_bytes().to_vec();
        ihdr.extend(h.to_be_bytes());
        ihdr.extend([8, 2, 0, 0, 0]);
        chunk(b"IHDR", &ihdr);
        chunk(b"IDAT", &[1, 2, 3]);
        chunk(b"IEND", &[]);
        p
    }

    #[test]
    fn finds_a_jpeg_and_a_png_inside_a_blob() {
        let (j, p) = (jpeg(1920, 1080), png(3840, 2160));
        let mut blob = b"PHOTOHDR".to_vec();
        blob.extend(&j);
        blob.extend([0xff, 0xd8, 0x00]);
        blob.extend(&p);
        blob.extend(b"tail");
        let found = images(&blob);
        assert_eq!(
            found,
            [
                Found {
                    kind: Kind::Jpeg,
                    range: 8..8 + j.len(),
                    width: 1920,
                    height: 1080
                },
                Found {
                    kind: Kind::Png,
                    range: 11 + j.len()..11 + j.len() + p.len(),
                    width: 3840,
                    height: 2160
                },
            ]
        );
        assert_eq!(&blob[found[0].range.clone()], &j[..]);
        assert_eq!(&blob[found[1].range.clone()], &p[..]);
    }

    #[test]
    fn a_thumbnail_inside_a_jpeg_is_part_of_it_and_small_images_are_left_out() {
        let thumb = jpeg(160, 120);
        let mut outer = vec![0xff, 0xd8, 0xff, 0xe1];
        outer.extend(((thumb.len() + 2) as u16).to_be_bytes());
        outer.extend(&thumb);
        outer.extend(&jpeg(1280, 720)[2..]);
        let found = images(&outer);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].range, 0..outer.len());
        assert_eq!((found[0].width, found[0].height), (1280, 720));
        assert!(images(&jpeg(160, 120)).is_empty());
        assert!(images(&png(64, 64)).is_empty());
    }

    #[test]
    fn a_cut_image_is_not_found() {
        let j = jpeg(1920, 1080);
        assert!(images(&j[..j.len() - 1]).is_empty());
        let p = png(1920, 1080);
        assert!(images(&p[..p.len() - 3]).is_empty());
    }

    #[test]
    fn names_sort_by_time_and_never_overwrite() {
        assert_eq!(stamp_of(2026, 11, 30, 9, 5, 7), "2026-11-30_09-05-07");
        let dir = tempfile::tempdir().unwrap();
        let first = fresh_path(dir.path(), "s", "png");
        assert_eq!(first, dir.path().join("s.png"));
        std::fs::write(&first, b"x").unwrap();
        assert_eq!(
            fresh_path(dir.path(), "s", "png"),
            dir.path().join("s-2.png")
        );
    }

    #[test]
    fn a_rewritten_gallery_adds_only_new_photos() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (jpeg(1920, 1080), jpeg(1080, 1920));
        let one = [&b"G"[..], &a].concat();
        assert_eq!(save_images(dir.path(), "t", &one).unwrap().len(), 1);
        let two = [&b"G"[..], &a, &b].concat();
        let written = save_images(dir.path(), "t", &two).unwrap();
        assert_eq!(written, [dir.path().join("t-2.jpg")]);
        assert_eq!(std::fs::read(&written[0]).unwrap(), b);
    }

    #[cfg(windows)]
    #[test]
    fn pictures_is_a_folder_named_by_the_shell() {
        let pictures = pictures().expect("a Pictures folder");
        assert!(pictures.is_absolute());
        assert_eq!(folder().unwrap(), pictures.join("GTA VI"));
        // A console screenshot goes there as `yyyy-mm-dd_hh-mm-ss.png` (or `-N` when taken).
        let shot = screenshot_path().unwrap();
        assert_eq!(shot.parent(), Some(folder().unwrap().as_path()));
        let name = shot.file_name().unwrap().to_str().unwrap();
        let stem = name.strip_suffix(".png").unwrap();
        let stamp = stem.split('-').take(5).collect::<Vec<_>>().join("-");
        assert_eq!(stamp.len(), "2026-11-30_09-05-07".len(), "{name}");
        assert!(stamp.bytes().all(|b| b.is_ascii_digit() || b == b'-' || b == b'_'), "{name}");
    }

    /// The switch is live and off by default; checked in the same test as the call, since both
    /// set the switch.
    #[cfg(windows)]
    #[test]
    fn a_console_screenshot_succeeds_only_with_the_switch() {
        use crate::modules::display::CAPTURE_OBJECT;
        use crate::modules::xgameruntime::{HRESULT, NOT_SUPPORTED, Object, S_OK, method};
        type Take = extern "system" fn(*const Object, *const std::ffi::c_void, *mut std::ffi::c_void) -> HRESULT;
        let take = method::<Take>(&CAPTURE_OBJECT, 0x28);
        let mut result = [0xaau8; 256];
        let call = |result: &mut [u8; 256]| take(&CAPTURE_OBJECT, std::ptr::null(), result.as_mut_ptr().cast());
        if std::env::var_os("VICTORY_PHOTO_SAVE").is_some() {
            return;
        }
        assert_eq!(call(&mut result), NOT_SUPPORTED);
        assert_eq!(result[0], 0xaa);
        assert!(victory_core::settings::check_live("VICTORY_PHOTO_SAVE", "1", enabled, false, true));
        victory_core::settings::set("VICTORY_PHOTO_SAVE", "1").unwrap();
        let hr = call(&mut result);
        victory_core::settings::set("VICTORY_PHOTO_SAVE", "").unwrap();
        assert_eq!(hr, S_OK);
        assert_eq!(&result[..12], b"el1xr-photo\0");
        assert_eq!(result[12], 0xaa, "the id's array past its NUL is left");
        assert_eq!(u32::from_le_bytes(result[252..256].try_into().unwrap()), 1, "the SDR flag");
    }
}
