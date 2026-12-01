//! The player's choices, kept in `%APPDATA%\El1xr\launcher.toml`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    Quality,
    #[default]
    Balanced,
    Performance,
}

impl Preset {
    pub const ALL: [Preset; 3] = [Preset::Quality, Preset::Balanced, Preset::Performance];

    pub fn label(self) -> &'static str {
        match self {
            Preset::Quality => "Best looking",
            Preset::Balanced => "Balanced",
            Preset::Performance => "Smoothest",
        }
    }

    pub fn help(self) -> &'static str {
        match self {
            Preset::Quality => "Sharpest picture, fewer frames",
            Preset::Balanced => "Recommended",
            Preset::Performance => "More frames, softer picture",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RayTracing {
    #[default]
    Off,
    Software,
    Hardware,
}

impl RayTracing {
    pub fn label(self) -> &'static str {
        match self {
            RayTracing::Off => "Off",
            RayTracing::Software => "Software",
            RayTracing::Hardware => "Hardware",
        }
    }

    /// `VICTORY_RAY_TRACING`'s value.
    pub fn value(self) -> &'static str {
        match self {
            RayTracing::Off => "off",
            RayTracing::Software => "on",
            RayTracing::Hardware => "native",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Upscaler {
    /// The game's own upscale; nothing is set.
    #[default]
    Game,
    Stretch,
    Dlss,
}

impl Upscaler {
    pub fn label(self) -> &'static str {
        match self {
            Upscaler::Game => "Game",
            Upscaler::Stretch => "Simple",
            Upscaler::Dlss => "DLSS",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenderQuality {
    Dlaa,
    #[default]
    Quality,
    Balanced,
    Performance,
    UltraPerformance,
}

impl RenderQuality {
    pub const ALL: [RenderQuality; 5] = [
        RenderQuality::Dlaa,
        RenderQuality::Quality,
        RenderQuality::Balanced,
        RenderQuality::Performance,
        RenderQuality::UltraPerformance,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RenderQuality::Dlaa => "DLAA",
            RenderQuality::Quality => "Quality",
            RenderQuality::Balanced => "Balanced",
            RenderQuality::Performance => "Performance",
            RenderQuality::UltraPerformance => "Ultra perf.",
        }
    }

    /// `VICTORY_UPSCALE_QUALITY`'s value (`render_plan::QUALITIES`).
    pub fn value(self) -> &'static str {
        match self {
            RenderQuality::Dlaa => "dlaa",
            RenderQuality::Quality => "quality",
            RenderQuality::Balanced => "balanced",
            RenderQuality::Performance => "performance",
            RenderQuality::UltraPerformance => "ultra_performance",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowMode {
    /// As saved in the game's own menu (else windowed); nothing is set.
    #[default]
    Game,
    Borderless,
    Windowed,
}

/// The player's choices.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub game_dir: Option<PathBuf>,
    /// The El1xr folder: a release package (victory.exe) or a source checkout.
    pub el1xr_dir: Option<PathBuf>,
    /// `VICTORY_CACHE_DIR`; unset: `%LOCALAPPDATA%\victory\cache`.
    pub cache_dir: Option<PathBuf>,
    pub preset: Preset,
    /// Smaller pools and caches, for 32 GB PCs and 12 GB cards.
    pub low_memory: bool,
    /// The first-run setup was finished once.
    pub setup_done: bool,
    pub ray_tracing: RayTracing,
    pub upscaler: Upscaler,
    pub render_quality: RenderQuality,
    /// `VICTORY_DLSS_PRESET`.
    pub dlss_model: String,
    /// Sharpening after DLSS, 0 to 1.
    pub sharpen: f32,
    /// 0 off, else the frame generation factor.
    pub frame_gen: u8,
    pub window_mode: WindowMode,
    pub skip_intro: bool,
    /// Source checkout only: rebuild with cargo at launch (else the existing build).
    pub build_on_launch: bool,
    /// Source checkout only: precompile the shaders before the game.
    pub precompile: bool,
    pub show_expert: bool,
    /// Advanced page values, passed as `-Override`.
    pub overrides: BTreeMap<String, String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            game_dir: None,
            el1xr_dir: None,
            cache_dir: None,
            preset: Preset::Balanced,
            low_memory: false,
            setup_done: false,
            ray_tracing: RayTracing::Off,
            upscaler: Upscaler::Game,
            render_quality: RenderQuality::Quality,
            dlss_model: "default".into(),
            sharpen: 0.0,
            frame_gen: 0,
            window_mode: WindowMode::Game,
            skip_intro: false,
            build_on_launch: true,
            precompile: false,
            show_expert: false,
            overrides: BTreeMap::new(),
        }
    }
}

impl Config {
    /// Picks `preset` and puts the graphics choices it stands for in place.
    pub fn apply_preset(&mut self, preset: Preset, dlss: bool) {
        self.preset = preset;
        match preset {
            Preset::Performance if dlss => {
                self.upscaler = Upscaler::Dlss;
                self.render_quality = RenderQuality::Performance;
                self.dlss_model = "k".into();
                self.sharpen = 0.3;
            }
            Preset::Performance => {
                self.upscaler = Upscaler::Stretch;
                self.render_quality = RenderQuality::Performance;
            }
            _ => {
                self.upscaler = Upscaler::Game;
                self.dlss_model = "default".into();
                self.sharpen = 0.0;
            }
        }
    }

    /// Everything back to the defaults, keeping the folders and the finished setup.
    pub fn reset_choices(&mut self) {
        let keep = (self.game_dir.take(), self.el1xr_dir.take(), self.cache_dir.take());
        *self = Config {
            game_dir: keep.0,
            el1xr_dir: keep.1,
            cache_dir: keep.2,
            setup_done: self.setup_done,
            ..Config::default()
        };
    }

    pub fn load(path: &Path) -> Config {
        Config::load_noting(path).0
    }

    /// Reads the file, keeping every value it understands: a value of a wrong type or an unknown choice (a file
    /// from a newer or older app) resets that value only. A file that is not TOML is set aside as
    /// `launcher.toml.bad`. Returns a short note for the player when anything was dropped.
    pub fn load_noting(path: &Path) -> (Config, Option<String>) {
        let Ok(text) = std::fs::read_to_string(path) else { return (Config::default(), None) };
        let table: toml::Table = match text.parse() {
            Ok(t) => t,
            Err(_) => {
                let bad = path.with_extension("toml.bad");
                let _ = std::fs::rename(path, &bad);
                return (Config::default(), Some("The settings file was unreadable: defaults are used (old file kept as launcher.toml.bad)".into()));
            }
        };
        if let Ok(cfg) = Config::deserialize(toml::Value::Table(table.clone())) {
            return (cfg, None);
        }
        let mut kept = toml::Table::new();
        let mut dropped = Vec::new();
        for (key, value) in table {
            let one = toml::Table::from_iter([(key.clone(), value.clone())]);
            if Config::deserialize(toml::Value::Table(one)).is_ok() {
                kept.insert(key, value);
            } else {
                dropped.push(key);
            }
        }
        let cfg = Config::deserialize(toml::Value::Table(kept)).unwrap_or_default();
        (cfg, Some(format!("Some settings were reset: {}", dropped.join(", "))))
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("toml.part");
        std::fs::write(&tmp, text)?;
        std::fs::rename(tmp, path)
    }
}

/// `%APPDATA%\El1xr`.
pub fn app_dir() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("El1xr")
}

pub fn config_path() -> PathBuf {
    app_dir().join("launcher.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trips_through_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("El1xr").join("launcher.toml");
        let mut cfg = Config {
            game_dir: Some(r"E:\Gta6\Game".into()),
            ray_tracing: RayTracing::Hardware,
            frame_gen: 3,
            ..Config::default()
        };
        cfg.apply_preset(Preset::Performance, true);
        cfg.overrides.insert("VICTORY_PRESENT_CAP".into(), "60".into());
        cfg.save(&path).unwrap();
        assert_eq!(Config::load(&path), cfg);
    }

    #[test]
    fn a_missing_or_broken_file_gives_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Config::load(&dir.path().join("none.toml")), Config::default());
        let bad = dir.path().join("bad.toml");
        std::fs::write(&bad, "preset = 12\n[[").unwrap();
        let (cfg, note) = Config::load_noting(&bad);
        assert_eq!(cfg, Config::default());
        assert!(note.unwrap().contains("launcher.toml.bad"));
        assert!(!bad.exists() && dir.path().join("bad.toml.bad").exists());
        let partial = dir.path().join("partial.toml");
        std::fs::write(&partial, "ray_tracing = \"software\"\n").unwrap();
        assert_eq!(Config::load(&partial).ray_tracing, RayTracing::Software);
    }

    #[test]
    fn values_it_does_not_understand_reset_alone_and_the_folders_stay() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher.toml");
        let text = "game_dir = 'D:\\GTA VI'\npreset = 'low_memory'\nray_tracing = 'path_traced'\nframe_gen = 'four'\n\
                    skip_intro = true\nsomething_new = 3\n";
        std::fs::write(&path, text).unwrap();
        let (cfg, note) = Config::load_noting(&path);
        assert_eq!(cfg.game_dir.as_deref(), Some(Path::new("D:\\GTA VI")));
        assert!(cfg.skip_intro);
        assert_eq!((cfg.preset, cfg.ray_tracing, cfg.frame_gen), (Preset::Balanced, RayTracing::Off, 0));
        assert_eq!(note.as_deref(), Some("Some settings were reset: frame_gen, preset, ray_tracing"));
        assert!(path.exists());
    }

    #[test]
    fn reset_keeps_the_folders_only() {
        let mut cfg = Config { game_dir: Some("g".into()), el1xr_dir: Some("e".into()), frame_gen: 2, ..Config::default() };
        cfg.apply_preset(Preset::Performance, true);
        cfg.overrides.insert("VICTORY_X".into(), "1".into());
        cfg.reset_choices();
        assert_eq!(cfg, Config { game_dir: Some("g".into()), el1xr_dir: Some("e".into()), ..Config::default() });
    }

    #[test]
    fn performance_without_dlss_uses_the_simple_upscaler() {
        let mut cfg = Config::default();
        cfg.apply_preset(Preset::Performance, false);
        assert_eq!((cfg.upscaler, cfg.render_quality), (Upscaler::Stretch, RenderQuality::Performance));
        cfg.apply_preset(Preset::Balanced, false);
        assert_eq!(cfg.upscaler, Upscaler::Game);
    }
}
