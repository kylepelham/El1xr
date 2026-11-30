//! Where things are: the game folder, the El1xr folder (a release package or
//! a source checkout) and the launcher script that starts the game.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The launcher script this app was built with, used when the El1xr folder
/// has none of its own (a package holding only victory.exe).
pub const EMBEDDED_LAUNCHER: &str = include_str!("../../../tools/lancer_victory.ps1");

pub const GAME_EXE: &str = "game_scarlett_master.exe";
const LAUNCHER: &str = "lancer_victory.ps1";
const VICTORY_EXE: &str = "victory.exe";

/// What the El1xr folder holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Install {
    /// A release package: victory.exe (and the launcher script) side by side.
    Package { dir: PathBuf, victory: PathBuf, launcher: Option<PathBuf> },
    /// A source checkout: tools\lancer_victory.ps1 and third_party\victory.
    Source { root: PathBuf },
}

impl Install {
    /// Reads `dir` (or its parent folders, for a checkout).
    pub fn find(dir: &Path) -> Option<Install> {
        if let Some(root) = dir.ancestors().find(|d| is_checkout(d)) {
            return Some(Install::Source { root: root.to_path_buf() });
        }
        let victory = dir.join(VICTORY_EXE);
        // The package keeps the script in tools\ (it takes its parent as the package root: VERSION, vendor\).
        let launcher = [dir.join("tools").join(LAUNCHER), dir.join(LAUNCHER)].into_iter().find(|p| p.is_file());
        victory.is_file().then(|| Install::Package { dir: dir.to_path_buf(), victory, launcher })
    }

    pub fn is_source(&self) -> bool {
        matches!(self, Install::Source { .. })
    }

    pub fn dir(&self) -> &Path {
        match self {
            Install::Package { dir, .. } => dir,
            Install::Source { root } => root,
        }
    }

    /// The checkout's own release build.
    pub fn built_exe(&self) -> PathBuf {
        match self {
            Install::Package { victory, .. } => victory.clone(),
            Install::Source { root } => {
                let target = std::env::var_os("CARGO_TARGET_DIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| root.join("third_party").join("victory").join("target"));
                target.join("release").join(VICTORY_EXE)
            }
        }
    }

    /// The launcher script's text, from the folder or the embedded copy.
    pub fn launcher_text(&self) -> String {
        self.launcher_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_else(|| EMBEDDED_LAUNCHER.to_string())
    }

    /// The folder's own launcher script, if it has one.
    pub fn launcher_path(&self) -> Option<PathBuf> {
        match self {
            Install::Package { launcher, .. } => launcher.clone(),
            Install::Source { root } => Some(root.join("tools").join(LAUNCHER)),
        }
    }
}

/// A package's version (its `VERSION` file).
pub fn package_version(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join("VERSION")).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// play.cmd's marker of a version whose shaders were prepared:
/// `%LOCALAPPDATA%\victory\el1xr-warmed-<version>.txt`. Shared, so either start prepares them once.
pub fn warm_marker(local_app_data: &Path, version: &str) -> PathBuf {
    local_app_data.join("victory").join(format!("el1xr-warmed-{version}.txt"))
}

/// Writes the marker as play.cmd does (`echo %VERSION%`).
pub fn write_warm_marker(marker: &Path, version: &str) -> std::io::Result<()> {
    if let Some(dir) = marker.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(marker, format!("{version}\r\n"))
}

/// Where F12 screenshots land: victory-gpu's screenshot.rs writes `%USERPROFILE%\Pictures\Neptune`.
pub fn screenshot_dir(user_profile: &Path) -> PathBuf {
    user_profile.join("Pictures").join("Neptune")
}

/// The El1xr version: `VERSION` beside this app, else the one the release build set, else `dev`.
pub fn version() -> String {
    let beside = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("VERSION")));
    beside
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .or_else(|| option_env!("EL1XR_VERSION").map(str::to_string))
        .unwrap_or_else(|| "dev".into())
}

fn is_checkout(dir: &Path) -> bool {
    dir.join("tools").join(LAUNCHER).is_file() && dir.join("third_party").join("victory").join("Cargo.toml").is_file()
}

/// What is wrong with a game folder, if anything.
pub fn check_game_dir(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Err("This folder does not exist.".into());
    }
    if !dir.join(GAME_EXE).is_file() {
        return Err(format!("No {GAME_EXE} in this folder. Pick the folder that holds it."));
    }
    let rpf = std::fs::read_dir(dir)
        .map(|it| it.filter_map(Result::ok).any(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("rpf"))))
        .unwrap_or(false);
    if !rpf {
        return Err("No .rpf archives here: the game copy looks incomplete.".into());
    }
    Ok(())
}

/// Common places on `roots` (the fixed drives) to look for the game folder before asking.
pub fn guess_game_dir(roots: &[PathBuf]) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    for root in roots {
        for sub in ["Gta6\\Game", "GTA6\\Game", "Games\\GTA VI", "Games\\GTA6", "GTA VI", "GTA6"] {
            candidates.push(root.join(sub));
        }
    }
    candidates.into_iter().find(|d| d.join(GAME_EXE).is_file())
}

/// The parameters a launcher script takes (its `param(...)` block) and the
/// profiles it knows, so the app offers only what that copy can do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LauncherInfo {
    pub params: BTreeSet<String>,
    /// The script detects low memory itself and takes `VICTORY_LOW_MEMORY`.
    pub low_memory_profile: bool,
}

impl LauncherInfo {
    pub fn parse(script: &str) -> LauncherInfo {
        let mut params = BTreeSet::new();
        if let Some(start) = script.find("param(") {
            let block = &script[start..];
            let end = block.find("\n)").unwrap_or(block.len());
            for line in block[..end].lines() {
                if let Some(at) = line.rfind('$') {
                    let name: String = line[at + 1..].chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
                    if !name.is_empty() {
                        params.insert(name);
                    }
                }
            }
        }
        LauncherInfo { params, low_memory_profile: script.contains("$env:VICTORY_LOW_MEMORY") }
    }

    pub fn has(&self, param: &str) -> bool {
        self.params.contains(param)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_launcher_takes_what_the_app_passes() {
        let info = LauncherInfo::parse(EMBEDDED_LAUNCHER);
        for p in ["GameDir", "Quality", "FrameGenMult", "Override", "VictoryExe", "PrintEnv", "SkipIntro", "WindowMode"] {
            assert!(info.has(p), "{p}");
        }
        assert!(!info.has("NotAParam"));
    }

    #[test]
    fn a_folder_is_a_package_or_a_checkout() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = tmp.path().join("pkg");
        std::fs::create_dir_all(&pkg).unwrap();
        assert_eq!(Install::find(&pkg), None);
        std::fs::write(pkg.join("victory.exe"), b"").unwrap();
        let found = Install::find(&pkg).unwrap();
        assert!(!found.is_source());
        assert_eq!(found.built_exe(), pkg.join("victory.exe"));
        assert_eq!(found.launcher_text(), EMBEDDED_LAUNCHER);
        std::fs::write(pkg.join("lancer_victory.ps1"), "beside").unwrap();
        assert_eq!(Install::find(&pkg).unwrap().launcher_text(), "beside");
        std::fs::create_dir_all(pkg.join("tools")).unwrap();
        std::fs::write(pkg.join("tools/lancer_victory.ps1"), "tools").unwrap();
        assert_eq!(Install::find(&pkg).unwrap().launcher_path(), Some(pkg.join("tools/lancer_victory.ps1")));

        let repo = tmp.path().join("El1xr");
        std::fs::create_dir_all(repo.join("tools")).unwrap();
        std::fs::create_dir_all(repo.join("third_party/victory/crates")).unwrap();
        std::fs::write(repo.join("tools/lancer_victory.ps1"), "param(\n    [switch]$Quality\n)\n").unwrap();
        std::fs::write(repo.join("third_party/victory/Cargo.toml"), "").unwrap();
        let inner = repo.join("third_party/victory/crates");
        let found = Install::find(&inner).unwrap();
        assert_eq!(found, Install::Source { root: repo.clone() });
        assert!(LauncherInfo::parse(&found.launcher_text()).has("Quality"));
    }

    #[test]
    fn the_game_is_guessed_on_the_given_drives_only() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path().join("Games").join("GTA VI");
        std::fs::create_dir_all(&game).unwrap();
        assert_eq!(guess_game_dir(&[tmp.path().to_path_buf()]), None);
        std::fs::write(game.join(GAME_EXE), b"").unwrap();
        assert_eq!(guess_game_dir(&[tmp.path().to_path_buf()]), Some(game));
        assert_eq!(guess_game_dir(&[]), None);
    }

    #[test]
    fn the_warm_marker_is_play_cmds() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = warm_marker(tmp.path(), "0.4.0");
        assert_eq!(marker, tmp.path().join("victory").join("el1xr-warmed-0.4.0.txt"));
        write_warm_marker(&marker, "0.4.0").unwrap();
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "0.4.0\r\n");
        assert_eq!(package_version(tmp.path()), None);
        std::fs::write(tmp.path().join("VERSION"), "0.4.0\r\n").unwrap();
        assert_eq!(package_version(tmp.path()).as_deref(), Some("0.4.0"));
        assert_eq!(screenshot_dir(Path::new(r"C:\Users\k")), Path::new(r"C:\Users\k\Pictures\Neptune"));
    }

    #[test]
    fn a_game_folder_needs_the_executable_and_archives() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(check_game_dir(&tmp.path().join("nope")).is_err());
        assert!(check_game_dir(tmp.path()).unwrap_err().contains(GAME_EXE));
        std::fs::write(tmp.path().join(GAME_EXE), b"").unwrap();
        assert!(check_game_dir(tmp.path()).unwrap_err().contains(".rpf"));
        std::fs::write(tmp.path().join("common.rpf"), b"").unwrap();
        assert_eq!(check_game_dir(tmp.path()), Ok(()));
    }
}
