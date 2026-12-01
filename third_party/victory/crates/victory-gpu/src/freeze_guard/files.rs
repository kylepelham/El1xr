//! (freezeguard #514) The small files the game and the watcher (`victory guard`) share in the
//! guard's folder ([`super::dir`]): the heartbeat the game rewrites once a second, and the place
//! the player was last seen at. Plain `key=value` words on one line, so a person can read them.

use std::path::Path;

/// The heartbeat: rewritten once a second by the game while the guard is on.
pub const HEARTBEAT: &str = "heartbeat.txt";
/// Where the player was last seen (every [`super::resume::EVERY`] in the world).
pub const POSITION: &str = "position.txt";
/// The launcher copies [`POSITION`] here before it starts the game again after a freeze.
pub const RESUME: &str = "resume.txt";
/// [`RESUME`] once the game has read it (kept for the evidence, never offered twice).
pub const RESUME_USED: &str = "resume.used.txt";
/// The watcher writes it when the player said yes to going back: the game then jumps there.
pub const RESUME_GO: &str = "resume_go.txt";
/// The watcher writes it before it ends a frozen game: the launcher then starts the game again.
pub const RELAUNCH: &str = "relaunch";

/// One heartbeat.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Beat {
    pub pid: u32,
    /// Frames presented since the start.
    pub frames: u64,
    /// Shaders translated or read from the cache plus host pipelines made or loaded: what a
    /// first start or a loading screen does while no frame comes.
    pub work: u64,
    /// The world's first frame has been seen, and how many seconds ago.
    pub world: bool,
    pub world_s: u64,
    /// A place to go back to was read at start and the player has not been sent there yet.
    pub resume: bool,
    /// When it was written (ms since 1970).
    pub unix_ms: u64,
}

impl Beat {
    pub fn format(&self) -> String {
        format!(
            "pid={} frames={} work={} world={} world_s={} resume={} unix_ms={}",
            self.pid,
            self.frames,
            self.work,
            u8::from(self.world),
            self.world_s,
            u8::from(self.resume),
            self.unix_ms
        )
    }

    /// `None` for a file half written or of another shape.
    pub fn parse(text: &str) -> Option<Beat> {
        let mut b = Beat::default();
        let mut seen = 0;
        for (k, v) in text.split_whitespace().filter_map(|w| w.split_once('=')) {
            seen += 1;
            match k {
                "pid" => b.pid = v.parse().ok()?,
                "frames" => b.frames = v.parse().ok()?,
                "work" => b.work = v.parse().ok()?,
                "world" => b.world = v == "1",
                "world_s" => b.world_s = v.parse().ok()?,
                "resume" => b.resume = v == "1",
                "unix_ms" => b.unix_ms = v.parse().ok()?,
                _ => seen -= 1,
            }
        }
        (seen == 7 && b.pid != 0).then_some(b)
    }
}

/// Where the player was.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub at: [f32; 3],
    /// Degrees, when the trainer's heading getter is known (Find heading).
    pub heading: Option<f32>,
    /// The game clock, minutes of the day.
    pub minutes: Option<i64>,
    pub unix_ms: u64,
}

impl Spot {
    pub fn format(&self) -> String {
        let [x, y, z] = self.at;
        let heading = self
            .heading
            .map_or_else(|| "-".into(), |h| format!("{h:.1}"));
        let time = self.minutes.map_or_else(
            || "-".into(),
            |m| format!("{:02}:{:02}", m / 60 % 24, m % 60),
        );
        format!(
            "at={x:.2},{y:.2},{z:.2} heading={heading} time={time} unix_ms={}",
            self.unix_ms
        )
    }

    pub fn parse(text: &str) -> Option<Spot> {
        let mut at = None;
        let mut heading = None;
        let mut minutes = None;
        let mut unix_ms = 0;
        for (k, v) in text.split_whitespace().filter_map(|w| w.split_once('=')) {
            match k {
                "at" => {
                    let f: Vec<f32> = v
                        .split(',')
                        .map(str::parse)
                        .collect::<Result<_, _>>()
                        .ok()?;
                    match f.as_slice() {
                        [x, y, z] if f.iter().all(|v| v.is_finite()) => at = Some([*x, *y, *z]),
                        _ => return None,
                    }
                }
                "heading" => heading = v.parse::<f32>().ok().filter(|h| h.is_finite()),
                "time" => {
                    minutes = v.split_once(':').and_then(|(h, m)| {
                        let (h, m) = (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?);
                        ((0..24).contains(&h) && (0..60).contains(&m)).then_some(h * 60 + m)
                    })
                }
                "unix_ms" => unix_ms = v.parse().ok()?,
                _ => {}
            }
        }
        Some(Spot {
            at: at?,
            heading,
            minutes,
            unix_ms,
        })
    }
}

/// Writes `text` to `dir/name` through a temporary file, so a reader never sees half of it.
pub fn write(dir: &Path, name: &str, text: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{name}.tmp"));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, dir.join(name))
}

pub fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_heartbeat_reads_back_and_a_torn_one_is_refused() {
        let b = Beat {
            pid: 42,
            frames: 9001,
            work: 77,
            world: true,
            world_s: 12,
            resume: true,
            unix_ms: 5,
        };
        assert_eq!(Beat::parse(&b.format()), Some(b));
        assert_eq!(
            Beat::parse("pid=42 frames=9001 work=7"),
            None,
            "half written"
        );
        assert_eq!(Beat::parse(""), None);
        assert_eq!(Beat::parse(&b.format().replace("pid=42", "pid=0")), None);
    }

    #[test]
    fn a_spot_reads_back_with_or_without_heading_and_time() {
        let s = Spot {
            at: [-2350.7, -5527.5, 7.0],
            heading: Some(123.5),
            minutes: Some(14 * 60 + 5),
            unix_ms: 9,
        };
        let text = s.format();
        assert_eq!(
            text,
            "at=-2350.70,-5527.50,7.00 heading=123.5 time=14:05 unix_ms=9"
        );
        assert_eq!(Spot::parse(&text), Some(s));
        let bare = Spot {
            heading: None,
            minutes: None,
            ..s
        };
        assert_eq!(Spot::parse(&bare.format()), Some(bare));
        assert_eq!(Spot::parse("at=1,2 heading=3"), None);
        assert_eq!(Spot::parse("heading=3"), None);
        assert_eq!(Spot::parse("at=1,2,NaN"), None);
    }

    #[test]
    fn a_written_file_replaces_the_old_one_whole() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), HEARTBEAT, "one").unwrap();
        write(dir.path(), HEARTBEAT, "two").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join(HEARTBEAT)).unwrap(),
            "two"
        );
        assert!(!dir.path().join("heartbeat.txt.tmp").exists());
    }
}
