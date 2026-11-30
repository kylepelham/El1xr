//! The launcher window: its state, the work it starts in the background, and
//! the three views: first-run setup, home (Play) and settings.

mod advanced;
mod firstrun;
mod help;
mod home;
mod motion;
mod pc;
mod settings;
pub mod theme;
mod titlebar;
mod widgets;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use el1xr_launcher::caps::{self, Adapter};
use el1xr_launcher::config::{self, Config};
use el1xr_launcher::install::{self, Install, LauncherInfo};
use el1xr_launcher::launch::{self, Plan, Runner};
use el1xr_launcher::probe;
use el1xr_launcher::process::{self, Running};
use el1xr_launcher::source::Build;
use el1xr_launcher::system::{self, Finding, Memory};
use el1xr_launcher::textedit::TextEdit;
use gpui::{
    AnimationExt, Context, FocusHandle, IntoElement, ParentElement, PathPromptOptions, Render, SharedString, Styled,
    Window, div, px,
};

use motion::{MEDIUM, Motion, anim};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    FirstRun,
    Home,
    Settings,
}

/// Where the window opens (`--tab`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    Default,
    Home,
    FirstRun,
    Settings(Section),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Graphics,
    Game,
    Pc,
    Source,
    Advanced,
    Help,
}

impl Section {
    pub fn label(self) -> &'static str {
        match self {
            Section::Graphics => "Graphics",
            Section::Game => "Game",
            Section::Pc => "Folders and PC",
            Section::Source => "Source",
            Section::Advanced => "Advanced",
            Section::Help => "If it crashes",
        }
    }
}

/// What the PC probe found (read once, off the window's thread).
#[derive(Clone, Default)]
pub struct Pc {
    pub adapters: Vec<Adapter>,
    pub memory: Memory,
    pub tdr: Option<u32>,
    pub pictures: PathBuf,
    /// The game folder found on a fixed drive, when none was chosen.
    pub guessed_game: Option<PathBuf>,
}

/// What the running script does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunKind {
    /// A package's first start of a version: `-Precompile -Warm -NoGame`, then the game.
    Prepare,
    Game,
}

/// A text being typed into an Advanced switch.
pub struct Edit {
    pub name: &'static str,
    pub text: TextEdit,
}

pub struct Launcher {
    pub cfg: Config,
    pub view: View,
    pub section: Section,
    pub step: usize,
    pub pc: Option<Pc>,
    pub install: Option<Install>,
    pub info: LauncherInfo,
    /// What the launcher script gives the game with no choices made (`-PrintEnv`).
    pub baseline: BTreeMap<String, String>,
    pub running: Option<Running>,
    pub run_kind: RunKind,
    /// `victory.exe` processes this app did not start (a game from play.cmd, or one left over).
    pub others: Vec<u32>,
    /// Cached disk checks (never read during a render): the game folder, the PC findings.
    pub game_check: Result<(), String>,
    pub findings: Option<Vec<Finding>>,
    checked_at: Instant,
    others_at: Instant,
    pub last_log: Option<PathBuf>,
    pub ended: Option<String>,
    pub tail: Vec<String>,
    pub group: &'static str,
    pub edit: Option<Edit>,
    pub focus: FocusHandle,
    pub build: Option<Build>,
    pub branches: Option<Result<(String, Vec<String>), String>>,
    pub note: Option<String>,
    pub motion: Motion,
    pub version: String,
}

impl Launcher {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (mut cfg, load_note) = Config::load_noting(&config::config_path());
        if cfg.el1xr_dir.is_none() {
            cfg.el1xr_dir = default_el1xr_dir();
        }
        let mut this = Launcher {
            cfg,
            view: View::Home,
            section: Section::Graphics,
            step: 0,
            pc: None,
            install: None,
            info: LauncherInfo::parse(install::EMBEDDED_LAUNCHER),
            baseline: BTreeMap::new(),
            running: None,
            run_kind: RunKind::Game,
            others: Vec::new(),
            game_check: Err(String::new()),
            findings: None,
            checked_at: Instant::now(),
            others_at: Instant::now(),
            last_log: process::newest_log(&log_dir()),
            ended: None,
            tail: Vec::new(),
            group: "Display",
            edit: None,
            focus: cx.focus_handle(),
            build: None,
            branches: None,
            note: load_note,
            motion: Motion::default(),
            version: install::version(),
        };
        this.find_install(cx);
        this.refresh_checks();
        this.others = probe::victory_processes();
        if !this.cfg.setup_done || this.missing().is_some() {
            this.view = View::FirstRun;
        }
        this.probe(cx);
        this.ticker(cx);
        this
    }

    pub fn start_at(&mut self, start: Start) {
        match start {
            Start::Default => {}
            Start::Home => self.view = View::Home,
            Start::FirstRun => self.view = View::FirstRun,
            Start::Settings(s) => {
                self.view = View::Settings;
                self.section = s;
            }
        }
    }

    pub fn go(&mut self, view: View) {
        if self.view != view {
            self.view = view;
            self.edit = None;
            self.motion.view_seq += 1;
        }
    }

    pub fn open_section(&mut self, section: Section) {
        self.section = section;
        self.edit = None;
        self.motion.section_seq += 1;
    }

    fn probe(&mut self, cx: &mut Context<Self>) {
        let guess = self.cfg.game_dir.is_none();
        let task = cx.background_executor().spawn(async move {
            Pc {
                adapters: probe::adapters(),
                memory: probe::memory(),
                tdr: probe::tdr_delay(),
                pictures: probe::pictures_dir(),
                guessed_game: if guess { install::guess_game_dir(&probe::fixed_drives()) } else { None },
            }
        });
        cx.spawn(async move |this, cx| {
            let pc = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.cfg.game_dir.is_none() && pc.guessed_game.is_some() {
                    this.cfg.game_dir = pc.guessed_game.clone();
                }
                this.pc = Some(pc);
                this.refresh_checks();
                cx.notify();
            });
        })
        .detach();
    }

    /// Re-reads the folders and the PC findings (on a folder change, after the probe, every few seconds).
    pub fn refresh_checks(&mut self) {
        self.checked_at = Instant::now();
        self.game_check = match &self.cfg.game_dir {
            None => Err("Game folder not found".into()),
            Some(dir) => install::check_game_dir(dir),
        };
        let source = self.install.as_ref().is_some_and(Install::is_source);
        self.findings = self.pc.as_ref().map(|pc| {
            let victory_dir = self.install.as_ref().map(Install::built_exe).and_then(|e| e.parent().map(PathBuf::from));
            system::findings(&system::Pc {
                card: caps::pick(&pc.adapters),
                memory: pc.memory,
                cache_free_mb: probe::free_disk_mb(&self.cache_dir()),
                tdr_delay: pc.tdr,
                dxil: source.then(|| probe::dxil_found(victory_dir.as_deref())),
            })
        });
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.cfg.cache_dir.clone().unwrap_or_else(|| local_app_data().join("victory").join("cache"))
    }

    /// Reads the El1xr folder and what its launcher script can do.
    pub fn find_install(&mut self, cx: &mut Context<Self>) {
        self.install = self.cfg.el1xr_dir.as_deref().and_then(Install::find);
        self.refresh_checks();
        let text = self.install.as_ref().map_or_else(|| install::EMBEDDED_LAUNCHER.to_string(), Install::launcher_text);
        self.info = LauncherInfo::parse(&text);
        let Ok(script) = self.script_path() else { return };
        let probe_dir = config::app_dir().join("probe");
        let task = cx.background_executor().spawn(async move {
            let game = probe_dir.join("game");
            std::fs::create_dir_all(&game).ok()?;
            std::fs::write(game.join(install::GAME_EXE), b"").ok()?;
            let exe = probe_dir.join("victory.exe");
            std::fs::write(&exe, b"").ok()?;
            let plan = Plan { args: vec!["-VictoryExe".into(), exe.display().to_string()], ..Plan::default() };
            process::print_env(&script, &game, &plan).ok()
        });
        cx.spawn(async move |this, cx| {
            let env = task.await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.baseline = env;
                cx.notify();
            });
        })
        .detach();
    }

    /// The script to run: the El1xr folder's own, else the copy built into this app,
    /// written into the package's tools\ (so it finds VERSION and vendor\) or the app's folder.
    pub fn script_path(&self) -> std::io::Result<PathBuf> {
        if let Some(p) = self.install.as_ref().and_then(Install::launcher_path).filter(|p| p.is_file()) {
            return Ok(p);
        }
        let write = |dir: PathBuf| -> std::io::Result<PathBuf> {
            std::fs::create_dir_all(&dir)?;
            let p = dir.join("lancer_victory.ps1");
            if std::fs::read_to_string(&p).ok().as_deref() != Some(install::EMBEDDED_LAUNCHER) {
                std::fs::write(&p, install::EMBEDDED_LAUNCHER)?;
            }
            Ok(p)
        };
        if let Some(Install::Package { dir, .. }) = &self.install
            && let Ok(p) = write(dir.join("tools"))
        {
            return Ok(p);
        }
        write(config::app_dir())
    }

    /// Twice a second while something runs: the game, the build and the log's last lines.
    fn ticker(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        if self.checked_at.elapsed() >= Duration::from_secs(5) {
            let before = (self.game_check.clone(), self.findings.clone());
            self.refresh_checks();
            changed |= before != (self.game_check.clone(), self.findings.clone());
        }
        // A process list every 2 s: cheap, and Play turns into Stop soon after a game starts elsewhere.
        if self.others_at.elapsed() >= Duration::from_secs(2) {
            self.others_at = Instant::now();
            let others = self.other_victories();
            changed |= others != self.others;
            self.others = others;
        }
        if let Some(run) = self.running.as_mut() {
            self.tail = process::tail(&run.log, 6);
            if let Some(status) = run.poll() {
                self.running = None;
                match (self.run_kind, status.code()) {
                    (RunKind::Prepare, Some(0)) => {
                        if let Some((marker, version)) = self.warm_marker() {
                            let _ = install::write_warm_marker(&marker, &version);
                        }
                        self.start(RunKind::Game);
                    }
                    (RunKind::Prepare, code) => {
                        self.ended = Some(format!("Preparing shaders stopped (code {}). See If it crashes", code.unwrap_or(-1)));
                    }
                    (RunKind::Game, Some(0)) => self.ended = Some("Game closed".into()),
                    (RunKind::Game, Some(c)) => self.ended = Some(format!("The game stopped (code {c})")),
                    (RunKind::Game, None) => self.ended = Some("Stopped".into()),
                }
                self.others = self.other_victories();
            }
            changed = true;
        }
        if let Some(b) = self.build.as_mut() {
            changed |= b.refresh();
        }
        if changed {
            cx.notify();
        }
    }

    pub fn card(&self) -> Option<&Adapter> {
        self.pc.as_ref().and_then(|pc| caps::pick(&pc.adapters))
    }

    pub fn save(&mut self) {
        if let Err(e) = self.cfg.save(&config::config_path()) {
            self.note = Some(format!("Could not save the settings: {e}"));
        }
    }

    pub fn game_ok(&self) -> Result<(), String> {
        self.game_check.clone()
    }

    /// Running `victory.exe` processes this app did not start.
    fn other_victories(&self) -> Vec<u32> {
        if self.running.is_some() {
            return Vec::new();
        }
        probe::victory_processes()
    }

    /// A package's warm marker and version, when its shaders were not prepared yet.
    fn warm_marker(&self) -> Option<(PathBuf, String)> {
        let Some(Install::Package { dir, .. }) = &self.install else { return None };
        let version = install::package_version(dir)?;
        Some((install::warm_marker(&local_app_data(), &version), version))
    }

    pub fn needs_prepare(&self) -> bool {
        self.warm_marker().is_some_and(|(m, _)| !m.is_file())
    }

    /// What stops Play, in a few words.
    pub fn missing(&self) -> Option<String> {
        if let Err(e) = self.game_ok() {
            return Some(e);
        }
        if self.install.is_none() {
            return Some("El1xr files not found".into());
        }
        None
    }

    pub fn runner(&self) -> Runner {
        let streamline = self.install.as_ref().and_then(|i| victory_core::settings::frame_gen::find_streamline(i.dir()));
        match &self.install {
            Some(Install::Package { victory, .. }) => {
                Runner { victory_exe: Some(victory.clone()), streamline_dir: streamline, ..Runner::default() }
            }
            Some(Install::Source { .. }) => Runner {
                skip_build: !self.cfg.build_on_launch,
                precompile: self.cfg.precompile,
                streamline_dir: streamline,
                ..Runner::default()
            },
            None => Runner::default(),
        }
    }

    pub fn plan(&self) -> Plan {
        launch::plan(&self.cfg, self.card(), &self.info, &self.runner())
    }

    pub fn play(&mut self) {
        if self.running.is_some() {
            return;
        }
        self.refresh_checks();
        if let Some(m) = self.missing() {
            self.note = Some(m);
            return;
        }
        self.others = probe::victory_processes();
        if !self.others.is_empty() {
            self.note = Some("El1xr is already running".into());
            return;
        }
        // A package's first start of a version prepares the shaders first, as play.cmd does.
        self.start(if self.needs_prepare() { RunKind::Prepare } else { RunKind::Game });
    }

    fn start(&mut self, kind: RunKind) {
        let Some(game) = self.cfg.game_dir.clone() else { return };
        let mut plan = self.plan();
        if kind == RunKind::Prepare {
            plan.args.extend(["-Precompile", "-Warm", "-NoGame"].map(String::from));
        }
        let started = self.script_path().and_then(|script| Running::start(&script, &game, &plan, &log_dir()));
        match started {
            Ok(run) => {
                self.last_log = Some(run.log.clone());
                self.running = Some(run);
                self.run_kind = kind;
                self.ended = None;
                self.note = None;
                self.tail.clear();
            }
            Err(e) => self.note = Some(format!("Could not start: {e}")),
        }
    }

    /// Ends every `victory.exe` this app did not start (Play then works again).
    pub fn stop_others(&mut self) {
        for pid in std::mem::take(&mut self.others) {
            process::kill_tree(pid);
        }
        self.others = probe::victory_processes();
    }

    /// `--demo-starting` / `--demo-prepare`: those states with a stand-in script that only prints and waits
    /// (screenshots; no game, no victory.exe).
    pub fn demo_start(&mut self, prepare: bool) {
        let dir = std::env::temp_dir().join("el1xr-demo");
        let script = dir.join("wait.ps1");
        let body = if prepare {
            "param([string]$GameDir)\r\nWrite-Host 'Warming the shader cache from 14 archives (about 7 minutes the first time)...'\r\n\
             Write-Output '    96 s  18000 shaders'\r\nStart-Sleep 60\r\n"
        } else {
            "param([string]$GameDir)\r\nWrite-Output 'Starting VIctory'\r\nStart-Sleep 60\r\n"
        };
        let started = std::fs::create_dir_all(&dir)
            .and_then(|_| std::fs::write(&script, body))
            .and_then(|_| Running::start(&script, &dir, &Plan::default(), &dir));
        if let Ok(run) = started {
            self.running = Some(run);
            self.run_kind = if prepare { RunKind::Prepare } else { RunKind::Game };
        }
    }

    pub fn stop(&mut self) {
        if let Some(mut run) = self.running.take() {
            run.stop();
            self.ended = Some("Stopped".into());
        }
    }

    /// Asks for a folder with Windows' folder dialog, then hands it to `then`.
    pub fn choose_folder(&mut self, cx: &mut Context<Self>, then: fn(&mut Launcher, PathBuf, &mut Context<Launcher>)) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: None });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| {
                    then(this, path, cx);
                    this.refresh_checks();
                    this.save();
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

pub fn local_app_data() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default()
}

pub fn log_dir() -> PathBuf {
    config::app_dir().join("logs")
}

/// The folder this app runs from, when it is (or is inside) an El1xr folder.
fn default_el1xr_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.to_path_buf();
    Install::find(&dir).map(|i| i.dir().to_path_buf())
}

impl Render for Launcher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.motion.moving() {
            window.request_animation_frame();
        }
        let (body, dx) = match self.view {
            View::FirstRun => (firstrun::render(self, cx).into_any_element(), 0.),
            View::Home => (home::render(self, cx).into_any_element(), -16.),
            View::Settings => (settings::render(self, window, cx).into_any_element(), 24.),
        };
        let seq = self.motion.view_seq;
        let body = div().flex_1().min_h_0().flex().relative().child(body).with_animation(
            SharedString::from(format!("view-{seq}")),
            anim(MEDIUM),
            move |el, t| el.opacity(t).left(px(dx * (1. - t))),
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::bg())
            .text_color(theme::text())
            .font_family(theme::FONT)
            .text_size(px(theme::T_BODY))
            .child(titlebar::render(self, window, cx))
            .child(body)
    }
}
