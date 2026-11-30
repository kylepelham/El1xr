//! What `VICTORY_FRAME_GEN=dlss` needs, added at start for the settings the
//! environment leaves unset, so the menu's Frame generation = On is enough
//! without the launcher: the camera capture and every-frame tagging (DLSS-G
//! generates nothing without them) and the Streamline folder, found beside
//! the executable or in a `vendor\streamline\bin\x64` folder above it.

use std::path::{Path, PathBuf};

pub const NAME: &str = "VICTORY_FRAME_GEN";
const STREAMLINE_DIR: &str = "VICTORY_STREAMLINE_DIR";
const INTERPOSER: &str = "sl.interposer.dll";

/// The Streamline folder for an executable in `exe_dir`: the folder itself
/// or a `vendor\streamline\bin\x64` beside it or above it.
pub fn find_streamline(exe_dir: &Path) -> Option<PathBuf> {
    exe_dir.ancestors().find_map(|dir| {
        [
            dir.to_path_buf(),
            dir.join("vendor")
                .join("streamline")
                .join("bin")
                .join("x64"),
        ]
        .into_iter()
        .find(|d| d.join(INTERPOSER).is_file())
    })
}

/// The settings to add for `value` (`VICTORY_FRAME_GEN`): none unless it is
/// `dlss`, and none the environment sets (`set`).
pub fn expansion(
    value: Option<&str>,
    exe_dir: Option<&Path>,
    set: impl Fn(&str) -> bool,
) -> Vec<(&'static str, String)> {
    if !value.is_some_and(|v| v.trim().eq_ignore_ascii_case("dlss")) {
        return Vec::new();
    }
    let mut out: Vec<(&'static str, String)> = [
        ("VICTORY_CAMERA_CAPTURE", "1"),
        ("VICTORY_DLSSG_EVERY_FRAME", "1"),
    ]
    .into_iter()
    .filter(|(n, _)| !set(n))
    .map(|(n, v)| (n, v.to_string()))
    .collect();
    if !set(STREAMLINE_DIR)
        && let Some(dir) = exe_dir.and_then(find_streamline)
    {
        out.push((STREAMLINE_DIR, dir.display().to_string()));
    }
    out
}

/// The log line for what was added, `None` when nothing was.
pub fn line(added: &[(&str, String)]) -> Option<String> {
    (!added.is_empty()).then(|| {
        let list: Vec<String> = added.iter().map(|(n, v)| format!("{n}={v}")).collect();
        format!(
            "frame generation: VICTORY_FRAME_GEN=dlss adds {}",
            list.join(", ")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dlss_adds_what_the_environment_leaves_unset() {
        let none = |_: &str| false;
        assert!(expansion(None, None, none).is_empty());
        assert!(expansion(Some("fsr"), None, none).is_empty());
        let added = expansion(Some("dlss"), None, none);
        assert_eq!(
            added,
            [
                ("VICTORY_CAMERA_CAPTURE", "1".to_string()),
                ("VICTORY_DLSSG_EVERY_FRAME", "1".to_string())
            ]
        );
        let kept = expansion(Some("DLSS"), None, |n| n == "VICTORY_DLSSG_EVERY_FRAME");
        assert_eq!(kept, [("VICTORY_CAMERA_CAPTURE", "1".to_string())]);
        assert!(line(&added).unwrap().contains("VICTORY_CAMERA_CAPTURE=1"));
        assert_eq!(line(&[]), None);
    }

    #[test]
    fn streamline_is_found_beside_or_above_the_executable() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("El1xr").join("target").join("release");
        std::fs::create_dir_all(&exe).unwrap();
        assert_eq!(find_streamline(&exe), None);
        let vendor = tmp
            .path()
            .join("vendor")
            .join("streamline")
            .join("bin")
            .join("x64");
        std::fs::create_dir_all(&vendor).unwrap();
        std::fs::write(vendor.join(INTERPOSER), b"").unwrap();
        assert_eq!(find_streamline(&exe), Some(vendor.clone()));
        std::fs::write(exe.join(INTERPOSER), b"").unwrap();
        assert_eq!(find_streamline(&exe), Some(exe.clone()));
        let added = expansion(Some("dlss"), Some(&exe), |n| n != STREAMLINE_DIR);
        assert_eq!(added, [(STREAMLINE_DIR, exe.display().to_string())]);
        assert!(expansion(Some("dlss"), Some(&exe), |_| true).is_empty());
    }
}
