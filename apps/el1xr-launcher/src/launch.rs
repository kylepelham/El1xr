//! From the player's choices to a `lancer_victory.ps1` call: the same
//! launcher the command line uses, with the same parameters.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::caps::Adapter;
use crate::config::{Config, Preset, RayTracing, Upscaler, WindowMode};
use crate::install::LauncherInfo;

/// The NIS sharpening switch when this tree has it, else DLSS's own.
pub fn sharpen_variable() -> &'static str {
    if victory_core::settings::info("VICTORY_SHARPEN").is_some() { "VICTORY_SHARPEN" } else { "VICTORY_DLSS_SHARPNESS" }
}

/// One launch: the script's parameters, its `-Override` table and the
/// variables set on its process (those the script itself reads).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub args: Vec<String>,
    pub overrides: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
    /// Plain notes for the player about what was changed or left out.
    pub notes: Vec<String>,
}

impl Plan {
    fn flag(&mut self, name: &str) {
        self.args.push(format!("-{name}"));
    }

    fn param(&mut self, name: &str, value: &str) {
        self.args.push(format!("-{name}"));
        self.args.push(value.to_string());
    }

    fn set(&mut self, name: &str, value: &str) {
        self.overrides.insert(name.to_string(), value.to_string());
    }
}

/// How the game is started: which victory.exe and which extra steps.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Runner {
    /// Run this victory.exe (a package); `None` lets the checkout's script build or use its own.
    pub victory_exe: Option<PathBuf>,
    /// Checkout only: skip cargo and run the existing build.
    pub skip_build: bool,
    /// Checkout only: precompile the shaders (both ray tracing variants) before the game.
    pub precompile: bool,
    pub streamline_dir: Option<PathBuf>,
}

/// The launch for `cfg` on `card` with this copy of the script.
pub fn plan(cfg: &Config, card: Option<&Adapter>, info: &LauncherInfo, runner: &Runner) -> Plan {
    let mut p = Plan::default();
    let dlss = card.is_some_and(Adapter::dlss);
    if let Some(exe) = &runner.victory_exe {
        p.param("VictoryExe", &exe.display().to_string());
    } else if runner.skip_build {
        p.flag("SkipBuild");
    }
    if runner.precompile {
        p.flag("Precompile");
        p.flag("PrecompileRayTracing");
    }
    match cfg.preset {
        Preset::Quality => p.flag("Quality"),
        Preset::Balanced => {}
        Preset::Performance => {
            if dlss && cfg.upscaler == Upscaler::Dlss && info.has("Fps60") {
                p.flag("Fps60");
            }
        }
    }
    if cfg.low_memory {
        if info.low_memory_profile {
            p.env.insert("VICTORY_LOW_MEMORY".into(), "1".into());
        } else if cfg.preset != Preset::Quality {
            p.flag("Quality");
            p.notes.push("Low memory uses the Best looking set's smaller pools here.".into());
        }
    }

    let rt = match cfg.ray_tracing {
        RayTracing::Hardware if !card.is_some_and(Adapter::hardware_rt) => {
            p.notes.push("This card has no DXR 1.1: ray tracing is off.".into());
            RayTracing::Off
        }
        rt => rt,
    };
    // Set on the script's process too: it reads the mode before -Override applies.
    p.env.insert("VICTORY_RAY_TRACING".into(), rt.value().into());
    p.set("VICTORY_RAY_TRACING", rt.value());
    if rt == RayTracing::Hardware {
        p.env.insert("VICTORY_RAY_TRACING_NATIVE".into(), "1".into());
        p.set("VICTORY_RAY_TRACING_NATIVE", "1");
    }

    match cfg.upscaler {
        Upscaler::Game => {}
        Upscaler::Dlss if !dlss => p.notes.push("DLSS needs an NVIDIA RTX card: the game's own upscale is used.".into()),
        Upscaler::Stretch => {
            p.set("VICTORY_UPSCALE", "stretch");
            p.set("VICTORY_UPSCALE_QUALITY", cfg.render_quality.value());
        }
        Upscaler::Dlss => {
            p.set("VICTORY_UPSCALE", "dlss");
            p.set("VICTORY_UPSCALE_QUALITY", cfg.render_quality.value());
            p.set("VICTORY_DLSS_PRESET", &cfg.dlss_model);
            p.set(sharpen_variable(), &format_amount(cfg.sharpen));
        }
    }

    let fg_max = card.map_or(0, Adapter::frame_gen_max);
    let fg = cfg.frame_gen.min(fg_max);
    if cfg.frame_gen > fg {
        p.notes.push(format!("This card does frame generation up to {}x.", fg_max.max(1)));
    }
    if fg >= 2 {
        p.param("FrameGenMult", &fg.to_string());
        if let Some(dir) = &runner.streamline_dir {
            p.param("StreamlineDir", &dir.display().to_string());
        }
    }

    match cfg.window_mode {
        WindowMode::Game => {}
        WindowMode::Borderless => p.param("WindowMode", "borderless"),
        WindowMode::Windowed => p.param("WindowMode", "windowed"),
    }
    if cfg.skip_intro {
        p.flag("SkipIntro");
    }
    if let Some(dir) = &cfg.cache_dir {
        p.env.insert("VICTORY_CACHE_DIR".into(), dir.display().to_string());
    }
    for (name, value) in &cfg.overrides {
        p.set(name, value);
    }
    p
}

/// A switch amount as the launcher writes it (`0.3`, `1`).
pub fn format_amount(v: f32) -> String {
    let s = format!("{:.2}", v.clamp(0.0, 1.0));
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// PowerShell's single-quoted string. PowerShell also takes U+2018..U+201B as single quotes, so
/// those are doubled too.
pub fn ps_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for c in s.chars() {
        if matches!(c, '\'' | '\u{2018}'..='\u{201B}') {
            out.push(c);
        }
        out.push(c);
    }
    out.push('\'');
    out
}

/// The `-Command` text that runs `script` for `game_dir` with `plan`, plus `extra` parameters.
pub fn command(script: &Path, game_dir: &Path, plan: &Plan, extra: &[&str]) -> String {
    // UTF-8 output: paths and names outside ASCII come back as they are.
    let mut cmd = format!("[Console]::OutputEncoding = [Text.Encoding]::UTF8; & {} -GameDir {}", ps_quote(&script.display().to_string()), ps_quote(&game_dir.display().to_string()));
    for arg in &plan.args {
        cmd.push(' ');
        if arg.starts_with('-') && !arg.contains(' ') {
            cmd.push_str(arg);
        } else {
            cmd.push_str(&ps_quote(arg));
        }
    }
    for e in extra {
        cmd.push(' ');
        cmd.push_str(e);
    }
    if !plan.overrides.is_empty() {
        let table: Vec<String> = plan.overrides.iter().map(|(k, v)| format!("{k} = {}", ps_quote(v))).collect();
        cmd.push_str(&format!(" -Override @{{ {} }}", table.join("; ")));
    }
    cmd.push_str("; exit $LASTEXITCODE");
    cmd
}

/// The `NAME=value` lines of `-PrintEnv`.
pub fn parse_print_env(out: &str) -> BTreeMap<String, String> {
    out.lines()
        .filter(|l| l.starts_with("VICTORY_"))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_string(), v.trim_end().to_string()))
        .collect()
}

#[cfg(test)]
#[path = "launch_tests.rs"]
mod tests;
