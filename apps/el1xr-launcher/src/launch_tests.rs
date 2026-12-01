use super::*;
use crate::caps::{VENDOR_AMD, VENDOR_NVIDIA};
use crate::config::{RenderQuality, WindowMode};
use crate::install::{EMBEDDED_LAUNCHER, GAME_EXE};

fn card(name: &str, vendor: u32, dxr: u32) -> Adapter {
    Adapter { name: name.into(), vendor, vram_mb: 32768, driver: None, dxr_tier: dxr }
}

fn rtx5090() -> Adapter {
    card("NVIDIA GeForce RTX 5090", VENDOR_NVIDIA, 11)
}

fn info() -> LauncherInfo {
    LauncherInfo::parse(EMBEDDED_LAUNCHER)
}

#[test]
fn defaults_pass_only_ray_tracing_off() {
    let p = plan(&Config::default(), Some(&rtx5090()), &info(), &Runner::default());
    assert!(p.args.is_empty(), "{:?}", p.args);
    assert_eq!(p.overrides, BTreeMap::from([("VICTORY_RAY_TRACING".into(), "off".into())]));
    // The registry's own default: passing it changes nothing.
    assert_eq!(victory_core::settings::info("VICTORY_RAY_TRACING").unwrap().default, "off");
    assert!(p.notes.is_empty());
}

#[test]
fn presets_map_to_the_launchers_switches() {
    let mut cfg = Config::default();
    cfg.apply_preset(Preset::Quality, true);
    assert_eq!(plan(&cfg, Some(&rtx5090()), &info(), &Runner::default()).args, ["-Quality"]);

    cfg.apply_preset(Preset::Performance, true);
    let p = plan(&cfg, Some(&rtx5090()), &info(), &Runner::default());
    assert_eq!(p.args.contains(&"-Fps60".to_string()), info().has("Fps60"));
    assert_eq!(p.overrides["VICTORY_UPSCALE"], "dlss");
    assert_eq!(p.overrides["VICTORY_UPSCALE_QUALITY"], "performance");
    assert_eq!(p.overrides["VICTORY_DLSS_PRESET"], "k");
    assert_eq!(p.overrides[sharpen_variable()], "0.3");

    cfg.apply_preset(Preset::Balanced, true);
    cfg.low_memory = true;
    let low = plan(&cfg, Some(&rtx5090()), &info(), &Runner::default());
    let with_profile = LauncherInfo { low_memory_profile: true, ..info() };
    let low_profile = plan(&cfg, Some(&rtx5090()), &with_profile, &Runner::default());
    assert_eq!(low_profile.env.get("VICTORY_LOW_MEMORY").map(String::as_str), Some("1"));
    assert!(!low_profile.args.contains(&"-Quality".to_string()));
    if !info().low_memory_profile {
        assert!(low.args.contains(&"-Quality".to_string()) && !low.notes.is_empty());
    }
}

#[test]
fn ray_tracing_modes_and_their_gate() {
    let cfg = Config { ray_tracing: RayTracing::Hardware, ..Config::default() };
    let p = plan(&cfg, Some(&rtx5090()), &info(), &Runner::default());
    assert_eq!(p.overrides["VICTORY_RAY_TRACING"], "native");
    assert_eq!(p.overrides["VICTORY_RAY_TRACING_NATIVE"], "1");
    assert_eq!(p.env["VICTORY_RAY_TRACING"], "native");

    let old = card("NVIDIA GeForce GTX 1080", VENDOR_NVIDIA, 10);
    let p = plan(&cfg, Some(&old), &info(), &Runner::default());
    assert_eq!(p.overrides["VICTORY_RAY_TRACING"], "off");
    assert!(!p.overrides.contains_key("VICTORY_RAY_TRACING_NATIVE"));
    assert_eq!(p.notes.len(), 1);

    let cfg = Config { ray_tracing: RayTracing::Software, ..Config::default() };
    let p = plan(&cfg, Some(&old), &info(), &Runner::default());
    assert_eq!(p.overrides["VICTORY_RAY_TRACING"], "on");
}

#[test]
fn dlss_and_frame_generation_only_where_the_card_has_them() {
    let cfg = Config { upscaler: Upscaler::Dlss, render_quality: RenderQuality::Dlaa, frame_gen: 4, ..Config::default() };
    let p = plan(&cfg, Some(&rtx5090()), &info(), &Runner::default());
    assert_eq!(p.overrides["VICTORY_UPSCALE_QUALITY"], "dlaa");
    assert_eq!(p.args, ["-FrameGenMult", "4"]);

    let rtx40 = card("NVIDIA GeForce RTX 4070 SUPER", VENDOR_NVIDIA, 11);
    let p = plan(&cfg, Some(&rtx40), &info(), &Runner::default());
    assert_eq!(p.args, ["-FrameGenMult", "2"]);
    assert_eq!(p.notes.len(), 1);

    let amd = card("AMD Radeon RX 9070 XT", VENDOR_AMD, 11);
    let p = plan(&cfg, Some(&amd), &info(), &Runner::default());
    assert!(p.args.is_empty());
    assert!(!p.overrides.contains_key("VICTORY_UPSCALE"));
    assert_eq!(p.notes.len(), 2);
}

#[test]
fn runner_window_and_advanced_values() {
    let mut cfg = Config { window_mode: WindowMode::Borderless, skip_intro: true, ..Config::default() };
    cfg.overrides.insert("VICTORY_PRESENT_CAP".into(), "60".into());
    cfg.overrides.insert("VICTORY_RAY_TRACING".into(), "on".into());
    let runner = Runner { victory_exe: Some(r"C:\El1xr\victory.exe".into()), ..Runner::default() };
    let p = plan(&cfg, None, &info(), &runner);
    assert_eq!(p.args, ["-VictoryExe", r"C:\El1xr\victory.exe", "-WindowMode", "borderless", "-SkipIntro"]);
    assert_eq!(p.overrides["VICTORY_PRESENT_CAP"], "60");
    // The Advanced page wins, as -Override wins on the command line.
    assert_eq!(p.overrides["VICTORY_RAY_TRACING"], "on");
    let skip = plan(&Config::default(), None, &info(), &Runner { skip_build: true, ..Runner::default() });
    assert_eq!(skip.args, ["-SkipBuild"]);
}

#[test]
fn the_command_quotes_paths_and_values() {
    let mut p = Plan::default();
    p.param("VictoryExe", r"C:\Kyle's games\victory.exe");
    p.flag("Quality");
    p.set("VICTORY_AMBIENT_DAY", "0.25,cap=8");
    let text = command(Path::new(r"C:\x\lancer_victory.ps1"), Path::new(r"D:\GTA VI"), &p, &["-PrintEnv"]);
    assert_eq!(
        text,
        r"[Console]::OutputEncoding = [Text.Encoding]::UTF8; & 'C:\x\lancer_victory.ps1' -GameDir 'D:\GTA VI' -VictoryExe 'C:\Kyle''s games\victory.exe' -Quality -PrintEnv -Override @{ VICTORY_AMBIENT_DAY = '0.25,cap=8' }; exit $LASTEXITCODE"
    );
    assert_eq!(ps_quote("D:\\It\u{2019}s [1]"), "'D:\\It\u{2019}\u{2019}s [1]'");
    assert_eq!(ps_quote("\u{2018}a\u{201B}'"), "'\u{2018}\u{2018}a\u{201B}\u{201B}'''");
    assert_eq!(format_amount(0.3), "0.3");
    assert_eq!(format_amount(1.0), "1");
    assert_eq!(format_amount(0.0), "0");
}

/// The launcher script itself, run with `-PrintEnv` on a made-up game folder.
#[cfg(windows)]
mod script {
    use super::*;
    use crate::process::print_env;

    struct Fake {
        _dir: tempfile::TempDir,
        script: PathBuf,
        game: PathBuf,
        exe: PathBuf,
    }

    fn fake() -> Fake {
        // A curly apostrophe (a PowerShell quote), brackets (a PowerShell wildcard) and non-ASCII in every path.
        let dir = tempfile::Builder::new().prefix("El1xr It\u{2019}s [1] \u{e9}t\u{e9} ").tempdir().unwrap();
        let script = dir.path().join("lancer_victory.ps1");
        std::fs::write(&script, EMBEDDED_LAUNCHER).unwrap();
        let game = dir.path().join("game");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(game.join(GAME_EXE), b"").unwrap();
        let exe = dir.path().join("victory.exe");
        std::fs::write(&exe, b"").unwrap();
        Fake { script, game, exe, _dir: dir }
    }

    /// What the command line gives for these parameters (as a player would type them).
    fn cli(f: &Fake, args: &[&str]) -> BTreeMap<String, String> {
        let mut p = Plan::default();
        p.param("VictoryExe", &f.exe.display().to_string());
        p.args.extend(args.iter().map(|s| s.to_string()));
        settings_file(f, &mut p);
        print_env(&f.script, &f.game, &p).unwrap()
    }

    fn settings_file(f: &Fake, p: &mut Plan) {
        // Never the player's own settings file.
        let none = f.game.join("no-settings.toml").display().to_string();
        p.env.insert("VICTORY_SETTINGS_FILE".into(), none);
    }

    fn app(f: &Fake, cfg: &Config, card: &Adapter) -> BTreeMap<String, String> {
        let runner = Runner { victory_exe: Some(f.exe.clone()), ..Runner::default() };
        let mut p = plan(cfg, Some(card), &info(), &runner);
        settings_file(f, &mut p);
        print_env(&f.script, &f.game, &p).unwrap()
    }

    fn without_rt(mut env: BTreeMap<String, String>) -> BTreeMap<String, String> {
        assert_eq!(env.remove("VICTORY_RAY_TRACING").as_deref(), Some("off"));
        env
    }

    fn powershell() -> bool {
        std::process::Command::new("powershell.exe").arg("-?").output().is_ok()
    }

    #[test]
    fn defaults_and_presets_equal_the_command_lines() {
        if !powershell() {
            return;
        }
        let f = fake();
        let card = rtx5090();
        let base = cli(&f, &[]);
        assert!(base.len() > 100, "{} variables", base.len());
        assert_eq!(base["VICTORY_WAVE_PAIRS"], "0");
        assert_eq!(base["VICTORY_THREAD_TICKET"], "0");
        assert_eq!(without_rt(app(&f, &Config::default(), &card)), base);

        let mut cfg = Config::default();
        cfg.apply_preset(Preset::Quality, true);
        assert_eq!(without_rt(app(&f, &cfg, &card)), cli(&f, &["-Quality"]));

        if info().has("Fps60") {
            cfg.apply_preset(Preset::Performance, true);
            assert_eq!(without_rt(app(&f, &cfg, &card)), cli(&f, &["-Fps60"]));
        }

        let cfg = Config { frame_gen: 3, ..Config::default() };
        let fg = app(&f, &cfg, &card);
        assert_eq!(fg["VICTORY_FRAME_GEN"], "dlss");
        assert_eq!(fg["VICTORY_FRAME_GEN_MULT"], "3");
        assert_eq!(fg["VICTORY_CAMERA_CAPTURE"], "1");
        assert_eq!(without_rt(fg), cli(&f, &["-FrameGenMult", "3"]));
    }

    #[test]
    fn ray_tracing_reaches_the_game() {
        if !powershell() {
            return;
        }
        let f = fake();
        let hw = app(&f, &Config { ray_tracing: RayTracing::Hardware, ..Config::default() }, &rtx5090());
        assert_eq!(hw["VICTORY_RAY_TRACING"], "native");
        assert_eq!(hw["VICTORY_RAY_TRACING_NATIVE"], "1");
        let sw = app(&f, &Config { ray_tracing: RayTracing::Software, ..Config::default() }, &rtx5090());
        assert_eq!(sw["VICTORY_RAY_TRACING"], "on");
        assert!(!sw.contains_key("VICTORY_RAY_TRACING_NATIVE"));
    }
}
