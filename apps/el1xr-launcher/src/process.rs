//! Runs the launcher script: the game itself, or `-PrintEnv` to read what it
//! would set. Windows only (PowerShell).

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::launch::{self, Plan};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// `%SystemRoot%\System32\<rel>`: never a same-named program from the current folder or PATH.
pub fn system32(rel: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    root.join("System32").join(rel)
}

fn powershell(command_text: &str, env: &BTreeMap<String, String>) -> Command {
    let mut cmd = Command::new(system32(r"WindowsPowerShell\v1.0\powershell.exe"));
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", command_text]);
    // Only what this launch sets: never a VICTORY_* left in the app's own environment.
    for (k, _) in std::env::vars_os().filter(|(k, _)| k.to_string_lossy().starts_with("VICTORY_")) {
        cmd.env_remove(k);
    }
    cmd.envs(env);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// What the script would give the game for `plan` (`-PrintEnv`).
pub fn print_env(script: &Path, game_dir: &Path, plan: &Plan) -> std::io::Result<BTreeMap<String, String>> {
    let text = launch::command(script, game_dir, plan, &["-PrintEnv"]);
    let out = powershell(&text, &plan.env).stdin(Stdio::null()).output()?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(std::io::Error::other(format!("launcher -PrintEnv failed: {}", err.trim())));
    }
    Ok(launch::parse_print_env(&String::from_utf8_lossy(&out.stdout)))
}

/// A game started from the app.
pub struct Running {
    child: Child,
    pub log: PathBuf,
    pub started: Instant,
}

impl Running {
    /// Starts the script with `plan`; everything it prints goes to a new file in `log_dir`.
    pub fn start(script: &Path, game_dir: &Path, plan: &Plan, log_dir: &Path) -> std::io::Result<Running> {
        std::fs::create_dir_all(log_dir)?;
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let log = log_dir.join(format!("game-{stamp}.log"));
        let file = File::create(&log)?;
        let text = launch::command(script, game_dir, plan, &[]);
        let child = powershell(&text, &plan.env)
            .current_dir(script.parent().unwrap_or(Path::new(".")))
            .stdin(Stdio::null())
            .stdout(Stdio::from(file.try_clone()?))
            .stderr(Stdio::from(file))
            .spawn()?;
        Ok(Running { child, log, started: Instant::now() })
    }

    /// The exit status once the script (and the game it waits for) ended.
    pub fn poll(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().ok().flatten()
    }

    /// Ends the script and every process it started (the game, a build).
    pub fn stop(&mut self) {
        kill_tree(self.child.id());
        let _ = self.child.wait();
    }
}

/// Ends process `pid` and every process it started.
pub fn kill_tree(pid: u32) {
    let mut kill = Command::new(system32("taskkill.exe"));
    kill.args(["/PID", &pid.to_string(), "/T", "/F"]).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        kill.creation_flags(CREATE_NO_WINDOW);
    }
    let _ = kill.status();
}

/// The last `lines` lines of a log, reading at most its last 64 KiB.
pub fn tail(path: &Path, lines: usize) -> Vec<String> {
    const MOST: u64 = 64 * 1024;
    let Ok(mut f) = File::open(path) else { return Vec::new() };
    let len = f.metadata().map_or(0, |m| m.len());
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(MOST)));
    let mut bytes = Vec::new();
    let _ = f.read_to_end(&mut bytes);
    let text = String::from_utf8_lossy(&bytes);
    let all: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    all[all.len().saturating_sub(lines)..].iter().map(|s| s.to_string()).collect()
}

/// What the shader preparation (`-Precompile -Warm -NoGame`) is doing, from its last lines:
/// the step and the shaders translated so far (victory warm prints `   120 s  4000 shaders`).
pub fn prepare_progress(lines: &[String]) -> String {
    let mut step = "Preparing shaders";
    let mut count = None;
    for line in lines {
        if line.contains("Warming the shader cache") {
            step = "Reading the game's archives";
        } else if line.contains("Precompiling the ray tracing") {
            step = "Preparing ray tracing shaders";
        } else if line.contains("Precompiling") {
            step = "Preparing shaders";
        }
        let mut words = line.split_whitespace();
        if let (Some(_), Some("s"), Some(n), Some("shaders")) = (words.next(), words.next(), words.next(), words.next()) {
            count = n.parse::<u64>().ok();
        }
    }
    match count {
        Some(n) => format!("{step}: {n} done"),
        None => step.to_string(),
    }
}

/// The newest `game-*.log` in `log_dir`.
pub fn newest_log(log_dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(log_dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("game-"))
        .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
        .map(|e| e.path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preparation_progress_reads_the_warm_lines() {
        let lines = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(prepare_progress(&[]), "Preparing shaders");
        assert_eq!(
            prepare_progress(&lines(&["Warming the shader cache from 12 archives (about 7 minutes the first time)...", "    41 s  6000 shaders"])),
            "Reading the game's archives: 6000 done"
        );
        assert_eq!(prepare_progress(&lines(&["Precompiling the shaders of shaders.rpf, the game and its DLLs into the cache..."])), "Preparing shaders");
    }

    #[test]
    fn tail_keeps_the_last_lines() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("game-1.log");
        std::fs::write(&p, "a\n\nb\nc\nd\n").unwrap();
        assert_eq!(tail(&p, 2), ["c", "d"]);
        assert_eq!(tail(&p, 10), ["a", "b", "c", "d"]);
        assert!(tail(&dir.path().join("none"), 3).is_empty());
        assert_eq!(newest_log(dir.path()), Some(p));
    }
}
