//! Source mode: an El1xr checkout's branches, and building VIctory with cargo
//! while the window shows how far it got.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn hidden(mut cmd: Command) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.stdin(Stdio::null());
    cmd
}

fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = hidden(Command::new("git"));
    cmd.arg("-C").arg(root).args(args);
    let out = cmd.output().map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The checkout's current branch and its local branches.
pub fn branches(root: &Path) -> Result<(String, Vec<String>), String> {
    let current = git(root, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    let list = git(root, &["branch", "--format=%(refname:short)"])?;
    Ok((current, list.lines().map(str::to_string).collect()))
}

/// Switches the checkout to `branch`, only when nothing is changed in it.
pub fn switch(root: &Path, branch: &str) -> Result<(), String> {
    if !git(root, &["status", "--porcelain", "--untracked-files=no"])?.is_empty() {
        return Err("The checkout has changes: commit or stash them first.".into());
    }
    git(root, &["switch", branch]).map(|_| ())
}

/// What a running build has printed so far.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub compiled: usize,
    pub current: String,
    pub last_line: String,
    /// `Some(true)` once finished, `Some(false)` when it failed.
    pub done: Option<bool>,
}

impl Progress {
    /// Takes one line of cargo's output.
    pub fn take(&mut self, line: &str) {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("Compiling ") {
            self.compiled += 1;
            self.current = rest.split_whitespace().next().unwrap_or("").to_string();
        }
        if !t.is_empty() {
            self.last_line = t.to_string();
        }
    }

    pub fn summary(&self) -> String {
        match self.done {
            Some(true) => "Build finished.".into(),
            Some(false) => format!("Build failed: {}", self.last_line),
            None if self.compiled == 0 => "Starting the build...".into(),
            None => format!("Building: {} crates done, now {}", self.compiled, self.current),
        }
    }
}

/// `cargo build --release -p victory` in a checkout, read on a thread of its own.
pub struct Build {
    child: Child,
    shared: Arc<Mutex<Progress>>,
    pub progress: Progress,
    pub log: PathBuf,
}

impl Build {
    pub fn start(root: &Path, log: PathBuf) -> std::io::Result<Build> {
        let manifest = root.join("third_party").join("victory").join("Cargo.toml");
        let mut cmd = hidden(Command::new("cargo"));
        cmd.args(["build", "--release", "-p", "victory", "--manifest-path"]).arg(&manifest).current_dir(root);
        let mut child = cmd.stdout(Stdio::null()).stderr(Stdio::piped()).spawn()?;
        let shared = Arc::new(Mutex::new(Progress::default()));
        let stderr = child.stderr.take().expect("piped stderr");
        let (sink, file) = (shared.clone(), std::fs::File::create(&log)?);
        std::thread::spawn(move || {
            use std::io::Write;
            let mut file = file;
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let _ = writeln!(file, "{line}");
                if let Ok(mut p) = sink.lock() {
                    p.take(&line);
                }
            }
        });
        Ok(Build { child, shared, progress: Progress::default(), log })
    }

    /// Copies the latest progress; true when it changed.
    pub fn refresh(&mut self) -> bool {
        let mut p = self.shared.lock().map(|p| p.clone()).unwrap_or_default();
        if p.done.is_none()
            && let Ok(Some(status)) = self.child.try_wait()
        {
            p.done = Some(status.success());
            if let Ok(mut s) = self.shared.lock() {
                s.done = p.done;
            }
        }
        let changed = p != self.progress;
        self.progress = p;
        changed
    }

    pub fn running(&self) -> bool {
        self.progress.done.is_none()
    }

    pub fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_counts_crates_and_keeps_the_last_line() {
        let mut p = Progress::default();
        assert_eq!(p.summary(), "Starting the build...");
        p.take("   Compiling serde v1.0.229");
        p.take("   Compiling victory-core v0.1.0 (E:\\El1xr\\third_party\\victory\\crates\\victory-core)");
        assert_eq!(p.summary(), "Building: 2 crates done, now victory-core");
        p.take("error[E0308]: mismatched types");
        p.done = Some(false);
        assert_eq!(p.summary(), "Build failed: error[E0308]: mismatched types");
    }
}
