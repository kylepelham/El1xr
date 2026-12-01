//! (freezeguard #514) The evidence a freeze leaves, in `freeze-<UTC date>-<time>` under the guard's
//! folder: `summary.txt` (why, the heartbeat, memory and video memory at that moment, the window),
//! `log_tail.txt` (the game log's last [`TAIL_LINES`] lines), `hang_watch.txt` (every
//! `hang watch:` line of the log, `VICTORY_HANG_WATCH`) and `game.dmp` (a minidump of the game
//! with every thread's stack). What to send: the whole folder.

use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub const TAIL_LINES: usize = 300;
/// The most of the log read for its tail.
const TAIL_BYTES: u64 = 2 << 20;
/// The most `hang watch:` lines kept (the last ones).
const HANG_LINES: usize = 2000;

/// What the watcher knows at the freeze.
pub struct Facts {
    pub why: String,
    pub beat: String,
    pub memory: String,
    pub vram: String,
    pub window: String,
}

/// `freeze-20261130-142233Z` for a time in ms since 1970 (UTC).
pub fn folder_name(kind: &str, unix_ms: u64) -> String {
    let secs = unix_ms / 1000;
    let (days, rest) = ((secs / 86_400) as i64, secs % 86_400);
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{kind}-{y:04}{m:02}{d:02}-{:02}{:02}{:02}Z",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

/// The last `n` lines of the file (read from its last [`TAIL_BYTES`]).
pub fn tail_lines(path: &Path, n: usize) -> std::io::Result<Vec<String>> {
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let from = len.saturating_sub(TAIL_BYTES);
    f.seek(SeekFrom::Start(from))?;
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut lines: Vec<&str> = text.lines().collect();
    if from > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    let skip = lines.len().saturating_sub(n);
    Ok(lines[skip..].iter().map(|l| l.to_string()).collect())
}

/// Every `hang watch:` line of the file, the last [`HANG_LINES`].
pub fn hang_lines(path: &Path) -> std::io::Result<Vec<String>> {
    let f = std::io::BufReader::new(std::fs::File::open(path)?);
    let mut kept = std::collections::VecDeque::new();
    for line in f.split(b'\n') {
        let line = line?;
        if memchr::memmem::find(&line, b"hang watch:").is_some() {
            if kept.len() == HANG_LINES {
                kept.pop_front();
            }
            kept.push_back(String::from_utf8_lossy(&line).trim_end().to_string());
        }
    }
    Ok(kept.into())
}

pub fn summary(f: &Facts, dump: &str) -> String {
    format!(
        "El1xr freeze guard\nwhy: {}\nheartbeat: {}\nwindow: {}\ndump: {}\n\n[memory]\n{}\n\n[video memory]\n{}\n",
        f.why,
        f.beat,
        f.window,
        dump,
        f.memory.trim_end(),
        f.vram.trim_end()
    )
}

/// Writes the evidence into a new folder under `root`; `dump` writes the minidump to the path it
/// is given and says what it wrote. Returns the folder.
pub fn write(
    root: &Path,
    name: &str,
    facts: &Facts,
    log: Option<&Path>,
    dump: impl FnOnce(&Path) -> Result<String, String>,
) -> std::io::Result<PathBuf> {
    let mut dir = root.join(name);
    let mut n = 1;
    while dir.exists() {
        n += 1;
        dir = root.join(format!("{name}-{n}"));
    }
    std::fs::create_dir_all(&dir)?;
    // The dump first: the game's state, before reading files takes time.
    let dumped = dump(&dir.join("game.dmp")).unwrap_or_else(|e| format!("not written: {e}"));
    let (tail, hang) = match log {
        Some(log) => (
            tail_lines(log, TAIL_LINES).map_or_else(|e| format!("{}: {e}\n", log.display()), lines),
            hang_lines(log).map_or_else(
                |e| format!("{}: {e}\n", log.display()),
                |h| {
                    if h.is_empty() {
                        "no hang watch lines (VICTORY_HANG_WATCH=<s> turns the watch on)\n".into()
                    } else {
                        lines(h)
                    }
                },
            ),
        ),
        None => {
            let none = "no game log given (the launcher passes --log)\n".to_string();
            (none.clone(), none)
        }
    };
    std::fs::write(dir.join("log_tail.txt"), tail)?;
    std::fs::write(dir.join("hang_watch.txt"), hang)?;
    std::fs::write(dir.join("summary.txt"), summary(facts, &dumped))?;
    Ok(dir)
}

fn lines(v: Vec<String>) -> String {
    let mut s = v.join("\n");
    s.push('\n');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts {
        Facts {
            why: "no frame for 30 s".into(),
            beat: "pid=7 frames=5".into(),
            memory: "free RAM 1.0 GB".into(),
            vram: "used 9 GB".into(),
            window: "Not Responding".into(),
        }
    }

    #[test]
    fn folder_names_are_the_utc_time() {
        assert_eq!(folder_name("freeze", 0), "freeze-19700101-000000Z");
        // 2026-11-30 14:22:33 UTC.
        assert_eq!(
            folder_name("freeze", 1_796_048_553_000),
            "freeze-20261130-142233Z"
        );
        assert_eq!(
            folder_name("killed", 951_782_400_000),
            "killed-20000229-000000Z"
        );
    }

    #[test]
    fn the_tail_is_the_last_lines_and_hang_lines_are_all_found() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("game.log");
        let mut text = String::new();
        for i in 0..1000 {
            text.push_str(&format!("line {i}\n"));
            if i % 100 == 0 {
                text.push_str(&format!("WARN hang watch: fence stood {i}\n"));
            }
        }
        std::fs::write(&log, &text).unwrap();
        let tail = tail_lines(&log, 300).unwrap();
        assert_eq!(tail.len(), 300);
        assert_eq!(tail.last().unwrap(), "line 999");
        let hang = hang_lines(&log).unwrap();
        assert_eq!(hang.len(), 10);
        assert_eq!(hang[9], "WARN hang watch: fence stood 900");
    }

    #[test]
    fn a_long_log_is_read_from_its_end_with_whole_lines() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("game.log");
        let line = "x".repeat(99) + "\n";
        std::fs::write(&log, line.repeat(30_000)).unwrap();
        let tail = tail_lines(&log, 300).unwrap();
        assert_eq!(tail.len(), 300);
        assert!(tail.iter().all(|l| l.len() == 99));
    }

    #[test]
    fn the_evidence_folder_holds_every_file_and_names_the_dump() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("game.log");
        std::fs::write(&log, "a\nhang watch: in flight 3\nb\n").unwrap();
        let out = write(dir.path(), "freeze-x", &facts(), Some(&log), |p| {
            std::fs::write(p, b"MDMP").map_err(|e| e.to_string())?;
            Ok("game.dmp, 4 bytes".into())
        })
        .unwrap();
        assert_eq!(out, dir.path().join("freeze-x"));
        let summary = std::fs::read_to_string(out.join("summary.txt")).unwrap();
        assert!(summary.contains("why: no frame for 30 s"));
        assert!(summary.contains("dump: game.dmp, 4 bytes"));
        assert!(summary.contains("[video memory]\nused 9 GB"));
        assert_eq!(
            std::fs::read_to_string(out.join("log_tail.txt")).unwrap(),
            "a\nhang watch: in flight 3\nb\n"
        );
        assert_eq!(
            std::fs::read_to_string(out.join("hang_watch.txt")).unwrap(),
            "hang watch: in flight 3\n"
        );
        assert_eq!(std::fs::read(out.join("game.dmp")).unwrap(), b"MDMP");
        // A second freeze in the same second gets a folder of its own.
        let again = write(dir.path(), "freeze-x", &facts(), None, |_| {
            Err("no process".into())
        })
        .unwrap();
        assert_eq!(again, dir.path().join("freeze-x-2"));
        let summary = std::fs::read_to_string(again.join("summary.txt")).unwrap();
        assert!(summary.contains("dump: not written: no process"));
        assert!(
            std::fs::read_to_string(again.join("log_tail.txt"))
                .unwrap()
                .contains("--log")
        );
    }
}
