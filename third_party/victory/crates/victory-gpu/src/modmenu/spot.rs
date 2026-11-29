//! (El1xr) Save this spot: where the player stands and where the camera looks, as one line
//! appended to [`file`] (`%LOCALAPPDATA%\victory\spots.txt`, `VICTORY_TRAINER_SPOTS_FILE`
//! overrides it) and shown on the trainer's rows, so a test run can go back to a spot seen in play:
//!
//! `spot: pos=x,y,z heading=h cam_pos=x,y,z cam_rot=pitch,yaw fov=f at=<UTC> build=<git>`
//!
//! - `pos`: the coords native (cached, confirmed in game) on the player ped.
//! - `heading`: the heading getter Find heading cached, when it has; else `?(needs:...)`.
//! - `cam_rot`, `fov`: from the renderer's own camera ([`crate::camera`]): the velocity pass's view
//!   record, read as the GPU sees it, no native called. `VICTORY_TRAINER_CAMERA=1` turns that
//!   capture on (it is read only). Degrees; yaw on the heading's circle (0 north, 90 west), pitch
//!   up positive, fov vertical.
//! - `cam_pos`: the renderer's matrices are camera-relative, so the absolute position is searched
//!   for in the same frame's view record and pass constants ([`crate::camera_raw`]): the float
//!   triple near the player that the camera looks towards ([`candidates`]); the log names where it
//!   was found so it can be pinned.
//!
//! Going back (`spot=<line or index>` in the trainer script, the Go to saved spot row) teleports
//! and sets the heading (the spot's, else the camera's yaw, so the gameplay camera that follows
//! the player looks the same way); the camera itself is not set: no camera native is mapped.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use super::ped;
use super::teleport::{Native, coords, player};
use crate::camera_raw::Raw;

pub const FILE_VAR: &str = "VICTORY_TRAINER_SPOTS_FILE";
pub const CAMERA_VAR: &str = "VICTORY_TRAINER_CAMERA";
/// Game ticks the save waits for the renderer's next frame before writing without it.
pub const WAIT_TICKS: u32 = 30;
/// A camera position candidate is this far from the player at most (metres).
pub const CAM_NEAR_M: f32 = 0.2;
pub const CAM_FAR_M: f32 = 30.0;
/// ... and the camera looks towards the player within this angle, unless closer than
/// [`CAM_HEAD_M`] (first person).
pub const CAM_ANGLE_DEG: f32 = 45.0;
pub const CAM_HEAD_M: f32 = 1.2;

/// One saved spot; `None`: not readable (the line says what it needs).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spot {
    pub pos: [f32; 3],
    pub heading: Option<f32>,
    pub cam_pos: Option<[f32; 3]>,
    /// Pitch, yaw (degrees).
    pub cam_rot: Option<[f32; 2]>,
    pub fov: Option<f32>,
    pub at: Option<String>,
    pub build: Option<String>,
    /// What each unreadable field needs: heading, cam_pos, cam_rot and fov.
    pub needs: [String; 3],
}

fn xyz([x, y, z]: [f32; 3]) -> String {
    format!("{x:.2},{y:.2},{z:.2}")
}

fn unknown(needs: &str) -> String {
    format!("?(needs:{})", if needs.is_empty() { "?" } else { needs })
}

impl Spot {
    /// The file's line.
    pub fn line(&self) -> String {
        let or = |v: Option<String>, i: usize| v.unwrap_or_else(|| unknown(&self.needs[i]));
        let mut words = vec![
            format!("pos={}", xyz(self.pos)),
            format!("heading={}", or(self.heading.map(|h| format!("{h:.1}")), 0)),
            format!("cam_pos={}", or(self.cam_pos.map(xyz), 1)),
            format!(
                "cam_rot={}",
                or(self.cam_rot.map(|[p, y]| format!("{p:.1},{y:.1}")), 2)
            ),
            format!("fov={}", or(self.fov.map(|f| format!("{f:.1}")), 2)),
        ];
        words.extend(self.at.as_ref().map(|a| format!("at={a}")));
        words.extend(self.build.as_ref().map(|b| format!("build={b}")));
        format!("spot: {}", words.join(" "))
    }

    /// The heading going back sets: the spot's, else the camera's yaw.
    pub fn go_heading(&self) -> Option<f32> {
        self.heading.or(self.cam_rot.map(|r| r[1]))
    }
}

fn floats<const N: usize>(v: &str) -> Option<[f32; N]> {
    let f: Vec<f32> = v
        .split(',')
        .map(|p| p.trim().parse().ok())
        .collect::<Option<_>>()?;
    let a: [f32; N] = f.try_into().ok()?;
    a.iter().all(|v| v.is_finite()).then_some(a)
}

/// One line as the file holds it (the `spot:` word optional); `pos` is required.
pub fn parse(line: &str) -> Result<Spot, String> {
    let body = line.trim();
    let body = body.find("spot:").map_or(body, |i| &body[i + 5..]);
    let mut spot = Spot::default();
    let mut pos = None;
    for word in body.split_whitespace() {
        let Some((k, v)) = word.split_once('=') else {
            continue;
        };
        if v.starts_with("?(") {
            continue;
        }
        let bad = || format!("{word}: not a number");
        match k {
            "pos" => pos = Some(floats::<3>(v).ok_or_else(bad)?),
            "heading" => spot.heading = Some(floats::<1>(v).ok_or_else(bad)?[0]),
            "cam_pos" => spot.cam_pos = Some(floats::<3>(v).ok_or_else(bad)?),
            "cam_rot" => spot.cam_rot = Some(floats::<2>(v).ok_or_else(bad)?),
            "fov" => spot.fov = Some(floats::<1>(v).ok_or_else(bad)?[0]),
            "at" => spot.at = Some(v.to_string()),
            "build" => spot.build = Some(v.to_string()),
            _ => {}
        }
    }
    spot.pos = pos.ok_or("no pos=x,y,z")?;
    Ok(spot)
}

/// The spots a file holds, in order (lines that do not parse are skipped).
pub fn spots(text: &str) -> Vec<Spot> {
    text.lines()
        .filter(|l| l.trim_start().starts_with("spot:"))
        .filter_map(|l| parse(l).ok())
        .collect()
}

/// `spot=` 's value: a line, or the number of a spot in `file_text` (1 the first, -1 or `last` the
/// latest).
pub fn resolve(
    v: &str,
    file_text: impl FnOnce() -> Result<String, String>,
) -> Result<Spot, String> {
    let v = v.trim();
    let n: Option<i64> = if v.eq_ignore_ascii_case("last") {
        Some(-1)
    } else {
        v.parse().ok()
    };
    let Some(n) = n else {
        return parse(v);
    };
    let all = spots(&file_text()?);
    let i = match n {
        0 => None,
        n if n > 0 => usize::try_from(n - 1).ok(),
        n => usize::try_from(-n)
            .ok()
            .and_then(|k| all.len().checked_sub(k)),
    };
    i.and_then(|i| all.get(i).cloned()).ok_or_else(|| {
        format!(
            "spot {n}: the spots file holds {} spots (1 the first, -1 the latest)",
            all.len()
        )
    })
}

/// The spots file: [`FILE_VAR`], else `%LOCALAPPDATA%\victory\spots.txt`.
pub fn file() -> Option<std::path::PathBuf> {
    file_from(|k| std::env::var_os(k))
}

fn file_from(env: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<std::path::PathBuf> {
    match env(FILE_VAR) {
        Some(p) if !p.is_empty() => Some(p.into()),
        _ => env("LOCALAPPDATA").map(|b| {
            std::path::PathBuf::from(b)
                .join("victory")
                .join("spots.txt")
        }),
    }
}

/// Reads the spots file.
pub fn read_file() -> Result<String, String> {
    let p = file().ok_or("no spots file (no LOCALAPPDATA)")?;
    std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))
}

/// Appends `line` to the file at `path`; the spot's number (its place among the file's spots).
pub fn append(path: &std::path::Path, line: &str) -> Result<usize, String> {
    use std::io::Write;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    writeln!(f, "{line}").map_err(|e| format!("{}: {e}", path.display()))?;
    drop(f);
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    Ok(spots(&text).len())
}

/// Pitch (up positive) and yaw (0 north = +y, 90 west = -x, on [0, 360)) of a world direction
/// (x east, y north, z up), degrees.
pub fn rotation([x, y, z]: [f32; 3]) -> [f32; 2] {
    let n = (x * x + y * y + z * z).sqrt().max(1e-9);
    let pitch = (z / n).clamp(-1.0, 1.0).asin().to_degrees();
    let yaw = (-x).atan2(y).to_degrees().rem_euclid(360.0);
    [pitch, if yaw >= 359.95 { 0.0 } else { yaw }]
}

/// The direction of a pitch and yaw ([`rotation`]'s inverse).
pub fn direction([pitch, yaw]: [f32; 2]) -> [f32; 3] {
    let (p, y) = (pitch.to_radians(), yaw.to_radians());
    [-y.sin() * p.cos(), y.cos() * p.cos(), p.sin()]
}

/// A float triple in a camera buffer that may be the camera's absolute position.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    /// `record` or `b0`.
    pub src: &'static str,
    pub off: usize,
    /// Bytes between its x, y and z (4: packed; 16: a column of a matrix).
    pub stride: usize,
    pub pos: [f32; 3],
    pub dist: f32,
    /// Between where the camera looks and the player, seen from it (degrees).
    pub angle: f32,
}

fn word(b: &[u8], at: usize) -> Option<f32> {
    Some(f32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Every float triple of `buffers` within [`CAM_NEAR_M`]..[`CAM_FAR_M`] of the player that the
/// camera looks towards (within [`CAM_ANGLE_DEG`], or closer than [`CAM_HEAD_M`]); best first.
pub fn candidates(
    buffers: &[(&'static str, &[u8])],
    player: [f32; 3],
    forward: [f32; 3],
) -> Vec<Candidate> {
    let mut out = Vec::new();
    for &(src, b) in buffers {
        for stride in [4usize, 16] {
            for off in (0..b.len()).step_by(4) {
                let (Some(x), Some(y), Some(z)) = (
                    word(b, off),
                    word(b, off + stride),
                    word(b, off + 2 * stride),
                ) else {
                    break;
                };
                let pos = [x, y, z];
                if !pos.iter().all(|v| v.is_finite() && v.abs() < 1e5) {
                    continue;
                }
                let d = [player[0] - x, player[1] - y, player[2] - z];
                let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                if !(CAM_NEAR_M..=CAM_FAR_M).contains(&dist) {
                    continue;
                }
                let f =
                    (forward[0] * forward[0] + forward[1] * forward[1] + forward[2] * forward[2])
                        .sqrt();
                let cos = (d[0] * forward[0] + d[1] * forward[1] + d[2] * forward[2])
                    / (dist * f.max(1e-9));
                let angle = cos.clamp(-1.0, 1.0).acos().to_degrees();
                if angle <= CAM_ANGLE_DEG || dist <= CAM_HEAD_M {
                    out.push(Candidate {
                        src,
                        off,
                        stride,
                        pos,
                        dist,
                        angle,
                    });
                }
            }
        }
    }
    out.sort_by(|a, b| a.angle.total_cmp(&b.angle).then(a.stride.cmp(&b.stride)));
    out
}

/// The floats above `least` in size, with their offsets: for pinning the camera position offline
/// when no candidate passed.
pub fn big_floats(b: &[u8], least: f32, most: usize) -> String {
    (0..b.len() / 4)
        .filter_map(|i| word(b, i * 4).map(|v| (i * 4, v)))
        .filter(|(_, v)| v.is_finite() && v.abs() >= least)
        .take(most)
        .map(|(o, v)| format!("{o:#x}={v:.2}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// UTC `YYYY-MM-DDThh:mm:ssZ` of seconds since 1970.
pub fn utc(secs: u64) -> String {
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Civil date from days (H. Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

/// Builds a spot from what the game thread read and the renderer's frame (`raw`, else the last
/// camera); the log lines about the camera position search come back too.
pub fn compose(
    pos: [f32; 3],
    heading: Option<f32>,
    heading_needs: &str,
    raw: Option<&Raw>,
    latest: Option<crate::camera::Derived>,
    capture_on: bool,
) -> (Spot, Vec<String>) {
    let mut spot = Spot {
        pos,
        heading,
        ..Spot::default()
    };
    spot.needs[0] = heading_needs.to_string();
    let mut logs = Vec::new();
    let cam = raw.and_then(|r| r.camera).or(latest);
    match cam {
        Some(c) => {
            spot.cam_rot = Some(rotation(c.forward));
            spot.fov = Some(c.fov_y.to_degrees());
        }
        None if !capture_on => spot.needs[2] = format!("{CAMERA_VAR}=1"),
        None => spot.needs[2] = "scene-camera-this-frame".into(),
    }
    spot.needs[1] = if capture_on {
        "camera-position-search".into()
    } else {
        format!("{CAMERA_VAR}=1")
    };
    if let (Some(r), Some(c)) = (raw, cam) {
        let found = candidates(
            &[("record", &r.record), ("b0", &r.constants)],
            pos,
            c.forward,
        );
        match found.first() {
            Some(best) => {
                spot.cam_pos = Some(best.pos);
                let others: Vec<String> = found
                    .iter()
                    .skip(1)
                    .take(3)
                    .map(|o| {
                        format!(
                            "{}+{:#x}/{} {:.1} m {:.0} deg",
                            o.src, o.off, o.stride, o.dist, o.angle
                        )
                    })
                    .collect();
                logs.push(format!(
                    "spot camera position {}+{:#x} stride {} at {} ({:.2} m from the player, {:.1} deg off the view; {} candidates; next: {})",
                    best.src,
                    best.off,
                    best.stride,
                    xyz(best.pos),
                    best.dist,
                    best.angle,
                    found.len(),
                    if others.is_empty() { "none".into() } else { others.join(", ") }
                ));
            }
            None => {
                spot.needs[1] = "camera-position-not-in-view-constants".into();
                logs.push(format!(
                    "spot camera position not found in frame {} (record {} B at {:#x}, b0 {} B at {:#x}); record floats {}; b0 floats {}",
                    r.frame,
                    r.record.len(),
                    r.sources[0],
                    r.constants.len(),
                    r.sources[1],
                    big_floats(&r.record, 20.0, 48),
                    big_floats(&r.constants, 20.0, 96)
                ));
            }
        }
    }
    (spot, logs)
}

struct Pending {
    ticks: u32,
    pos: [f32; 3],
    heading: Option<f32>,
}

static ASKED: AtomicBool = AtomicBool::new(false);
static PENDING: Mutex<Option<Pending>> = Mutex::new(None);
/// What the rows show: the last spot's number and position, its camera.
static LAST: Mutex<(String, String)> = Mutex::new((String::new(), String::new()));
/// The last written line, for the script's check (taken).
static WRITTEN: Mutex<Option<Result<String, String>>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Save this spot: asks the game thread to read and write it.
pub fn save_set(_: &str) {
    *lock(&WRITTEN) = None;
    ASKED.store(true, Relaxed);
}

pub fn save_get() -> String {
    let l = lock(&LAST);
    if l.0.is_empty() {
        "save".into()
    } else {
        l.0.clone()
    }
}

/// The last saved spot's camera, for its row.
pub fn camera_get() -> String {
    let l = lock(&LAST);
    if l.1.is_empty() {
        "-".into()
    } else {
        l.1.clone()
    }
}

/// The line the last save wrote (or why it did not), once.
pub fn take_written() -> Option<Result<String, String>> {
    lock(&WRITTEN).take()
}

/// The game-thread step: starts an asked-for save, and writes it once the renderer's next frame
/// has been read (or after [`WAIT_TICKS`]).
pub fn tick(call: &mut Native) {
    if ASKED.swap(false, Relaxed) {
        let ped = player(call);
        match ped.and_then(|p| coords(call, p)) {
            Some(pos) => {
                let heading = ped.and_then(|p| ped::heading(call, p));
                if crate::camera::on() {
                    crate::camera_raw::request();
                }
                *lock(&PENDING) = Some(Pending {
                    ticks: 0,
                    pos,
                    heading,
                });
            }
            None => done(Err("no player position".into())),
        }
    }
    let ready = {
        let mut p = lock(&PENDING);
        let raw = match p.as_mut() {
            None => return,
            Some(p) => {
                p.ticks += 1;
                if crate::camera::on() {
                    crate::camera_raw::take()
                } else {
                    None
                }
            }
        };
        let waited = p.as_ref().is_some_and(|p| p.ticks > WAIT_TICKS);
        if raw.is_some() || waited || !crate::camera::on() {
            p.take().map(|p| (p, raw))
        } else {
            None
        }
    };
    let Some((p, raw)) = ready else { return };
    let latest = crate::camera::latest().and_then(|c| c.camera);
    let needs = if ped::heading_found().is_some() {
        "heading-getter-read"
    } else {
        "find-heading"
    };
    let (mut spot, logs) = compose(
        p.pos,
        p.heading,
        needs,
        raw.as_ref(),
        latest,
        crate::camera::on(),
    );
    for l in logs {
        tracing::info!("mod menu: {l}");
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    spot.at = Some(utc(secs));
    spot.build = Some(env!("VICTORY_BUILD").to_string());
    let line = spot.line();
    let n = file()
        .ok_or_else(|| "no spots file (no LOCALAPPDATA)".to_string())
        .and_then(|f| append(&f, &line).map(|n| (n, f)));
    let short = |n: String| {
        let [x, y, z] = spot.pos;
        let h = spot
            .heading
            .map_or_else(String::new, |h| format!(" hdg {h:.0}"));
        format!("{n} {x:.1} {y:.1} {z:.1}{h}")
    };
    let cam = match (spot.cam_rot, spot.fov) {
        (Some([p, y]), Some(f)) => {
            let at = spot
                .cam_pos
                .map_or_else(String::new, |[x, y, z]| format!(" at {x:.1} {y:.1} {z:.1}"));
            format!("pitch {p:.1} yaw {y:.1} fov {f:.1}{at}")
        }
        _ => "camera not read".into(),
    };
    match n {
        Ok((n, f)) => {
            tracing::info!("mod menu: spot {n} saved to {}: {line}", f.display());
            *lock(&LAST) = (short(format!("#{n}")), cam);
            done(Ok(format!("#{n} {line}")));
        }
        Err(e) => {
            tracing::warn!("mod menu: spot not saved ({e}): {line}");
            *lock(&LAST) = (short("not saved".into()), cam);
            done(Err(format!("not saved ({e}): {line}")));
        }
    }
}

fn done(r: Result<String, String>) {
    if let Err(e) = &r
        && !e.starts_with("not saved")
    {
        tracing::warn!("mod menu: spot not saved ({e})");
        lock(&LAST).0 = format!("not saved: {e}");
    }
    *lock(&WRITTEN) = Some(r);
}

/// Go to saved spot: `<number>`, `last` or a line; teleports and turns the player
/// ([`Spot::go_heading`]).
pub fn go_set(v: &str) {
    match resolve(v, read_file) {
        Ok(s) => {
            let [x, y, z] = s.pos;
            super::teleport::to_set(&format!("{x},{y},{z}"));
            if let Some(h) = s.go_heading() {
                ped::heading_set(&h.to_string());
            }
            *lock(&GO) = format!("going to {x:.1} {y:.1} {z:.1}");
            tracing::info!(
                "mod menu: spot go {v}: {} (camera not set: no camera native)",
                s.line()
            );
        }
        Err(e) => {
            tracing::warn!("mod menu: spot go {v}: {e}");
            *lock(&GO) = e;
        }
    }
}

static GO: Mutex<String> = Mutex::new(String::new());

pub fn go_get() -> String {
    let g = lock(&GO);
    if g.is_empty() {
        "number or last".into()
    } else {
        g.clone()
    }
}

#[cfg(test)]
#[path = "spot_tests.rs"]
mod tests;
