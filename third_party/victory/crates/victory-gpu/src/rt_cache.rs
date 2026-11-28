//! (El1xr) Prewarm status for each `VICTORY_RAY_TRACING` shader cache variant
//! (`off`, `on`, `native`), read by the F9 Display tab and written by
//! `victory warm` (`host_facts::mark_rt_warm`).
//!
//! Kept in its own module (never touching `shader_cache.rs` or
//! `victory-shader`) so it never invalidates existing shader cache entries.

use std::path::{Path, PathBuf};

use victory_core::settings::ray_tracing::{self, Mode};

/// Whether a ray-tracing mode's shader cache variant is warm on disk for the
/// current translator build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Prewarmed for this translator build (or currently running with cache hits).
    Warm,
    /// Cache folder exists, but no matching warm marker for this mode was found.
    Cold,
    /// No shader cache folder is known.
    Unknown,
}

/// Tag identifying the translator source build (independent of the active RT
/// mode's switches): the 32-hex-char source hash + diag/debug flags at the
/// start of [`victory_shader::emit::translation_fingerprint`].
pub fn translator_tag() -> String {
    let fp = victory_shader::emit::translation_fingerprint();
    let hash = fp
        .get(..32)
        .and_then(|b| std::str::from_utf8(b).ok())
        .unwrap_or("unknown");
    let diag = fp.get(32).copied().unwrap_or(0);
    let dbg = fp.get(33).copied().unwrap_or(0);
    format!("{hash}-{diag}-{dbg}")
}

/// Default shader cache folder (`VICTORY_CACHE_DIR/shaders`, else
/// `%LOCALAPPDATA%/victory/cache/shaders`), matching `victory_core::Config`.
pub fn shaders_dir() -> Option<PathBuf> {
    shaders_dir_from(|k| std::env::var_os(k))
}

fn shaders_dir_from(env: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    if let Some(dir) = env("VICTORY_CACHE_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir).join("shaders"));
    }
    env("LOCALAPPDATA").filter(|v| !v.is_empty()).map(|base| {
        PathBuf::from(base)
            .join("victory")
            .join("cache")
            .join("shaders")
    })
}

fn marker_path(shaders: &Path, mode: Mode) -> PathBuf {
    shaders
        .join("rt_warm")
        .join(format!("{}.txt", mode.as_str()))
}

/// Records that `mode` was warmed for `tag` inside `shaders`.
pub fn write_marker(shaders: &Path, mode: Mode, tag: &str) -> std::io::Result<()> {
    let path = marker_path(shaders, mode);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, format!("{tag}\n"))
}

/// Records the active `VICTORY_RAY_TRACING` mode as warm in the open shader
/// cache (called at the end of `victory warm`).
#[cfg(windows)]
pub fn mark_active_warm() {
    let Some(cache) = crate::shader_cache::cache() else {
        return;
    };
    let mode = ray_tracing::active_mode();
    let tag = translator_tag();
    if let Err(e) = write_marker(cache.root(), mode, &tag) {
        tracing::debug!(error = %e, mode = mode.as_str(), "rt warm marker not written");
    }
}

/// Checks whether `mode` is warm in `shaders` for `tag`; if `mode == active`
/// and `active_hits > 0`, the live session already proves it is warm.
pub fn status_in(
    shaders: Option<&Path>,
    mode: Mode,
    active: Mode,
    active_hits: u64,
    tag: &str,
) -> Status {
    if mode == active && active_hits > 0 {
        return Status::Warm;
    }
    let Some(dir) = shaders else {
        return Status::Unknown;
    };
    if let Ok(text) = std::fs::read_to_string(marker_path(dir, mode))
        && text.trim() == tag
    {
        return Status::Warm;
    }
    if dir.is_dir() {
        Status::Cold
    } else {
        Status::Unknown
    }
}

/// Current warm status of `mode` on this machine.
pub fn status(mode: Mode) -> Status {
    #[cfg(windows)]
    let (shaders, hits) = match crate::shader_cache::cache() {
        Some(c) => (
            Some(c.root().to_path_buf()),
            crate::shader_cache::counts().0,
        ),
        None => (shaders_dir(), 0),
    };
    #[cfg(not(windows))]
    let (shaders, hits) = (shaders_dir(), 0u64);
    status_in(
        shaders.as_deref(),
        mode,
        ray_tracing::active_mode(),
        hits,
        &translator_tag(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_distinguishes_warm_stale_cold_and_active_hits() {
        let dir =
            std::env::temp_dir().join(format!("victory-rt-cache-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let tag = "0123456789abcdef0123456789abcdef-0-1";
        assert_eq!(
            status_in(None, Mode::Off, Mode::Off, 0, tag),
            Status::Unknown
        );
        assert_eq!(
            status_in(Some(&dir), Mode::Off, Mode::Off, 0, tag),
            Status::Cold
        );
        assert_eq!(
            status_in(Some(&dir), Mode::Off, Mode::Off, 12, tag),
            Status::Warm
        );
        assert_eq!(
            status_in(Some(&dir), Mode::Native, Mode::Off, 12, tag),
            Status::Cold
        );

        write_marker(&dir, Mode::Native, tag).unwrap();
        assert_eq!(
            status_in(Some(&dir), Mode::Native, Mode::Off, 0, tag),
            Status::Warm
        );
        assert_eq!(
            status_in(Some(&dir), Mode::Console, Mode::Off, 0, tag),
            Status::Cold
        );
        assert_eq!(
            status_in(Some(&dir), Mode::Native, Mode::Off, 0, "other-tag"),
            Status::Cold
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn translator_tag_starts_with_32_hex_chars() {
        let tag = translator_tag();
        let hex = tag.split('-').next().unwrap();
        assert_eq!(hex.len(), 32, "{tag}");
        assert!(hex.bytes().all(|b| b.is_ascii_hexdigit()), "{tag}");
    }
}
