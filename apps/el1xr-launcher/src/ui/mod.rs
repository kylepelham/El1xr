//! The launcher window: its state, the work it starts in the background and
//! the tab bar. Each page draws itself in its own file.

mod advanced;
mod graphics;
mod help;
mod play;
mod setup;
pub mod theme;
mod widgets;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use el1xr_launcher::caps::{self, Adapter};
use el1xr_launcher::config::{self, Config};
use el1xr_launcher::install::{self, Install, LauncherInfo};
use el1xr_launcher::launch::{self, Plan, Runner};
use el1xr_launcher::process::{self, Running};
use el1xr_launcher::system::Memory;
use el1xr_launcher::probe;
use gpui::prelude::FluentBuilder;
use gpui::{
    Context, FocusHandle, InteractiveElement, IntoElement, StatefulInteractiveElement, ParentElement, PathPromptOptions, Render, SharedString,
    Styled, Window, div, px,
};

use el1xr_launcher::source::Build;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Play,
    Graphics,
    Advanced,
    Setup,
    Help,
}

impl Tab {
    const ALL: [Tab; 5] = [Tab::Play, Tab::Graphics, Tab::Advanced, Tab::Setup, Tab::Help];

    fn label(self) -> &'static str {
        match self {
            Tab::Play => "Play",
            Tab::Graphics => "Graphics",
            Tab::Advanced => "Advanced",
            Tab::Setup => "Setup",
            Tab::Help => "If it crashes",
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
}

/// A text being typed into an Advanced switch.
pub struct Edit {
    pub name: &'static str,
    pub text: String,
}

pub struct Launcher {
    pub cfg: Config,
    pub tab: Tab,
    pub pc: Option<Pc>,
    pub install: Option<Install>,
    pub info: LauncherInfo,
    /// What the launcher script gives the game with no choices made (`-PrintEnv`).
    pub baseline: BTreeMap<String, String>,
    pub running: Option<Running>,
    pub last_log: Option<PathBuf>,
    pub ended: Option<String>,
    pub tail: Vec<String>,
    pub group: &'static str,
    pub edit: Option<Edit>,
    pub focus: FocusHandle,
    pub build: Option<Build>,
    pub branches: Option<Result<(String, Vec<String>), String>>,
    pub note: Option<String>,
}

impl Launcher {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut cfg = Config::load(&config::config_path());
        if cfg.game_dir.is_none() {
            cfg.game_dir = install::guess_game_dir();
        }
        if cfg.el1xr_dir.is_none() {
            cfg.el1xr_dir = default_el1xr_dir();
        }
        let mut this = Launcher {
            cfg,
            tab: Tab::Play,
            pc: None,
            install: None,
            info: LauncherInfo::parse(install::EMBEDDED_LAUNCHER),
            baseline: BTreeMap::new(),
            running: None,
            last_log: process::newest_log(&log_dir()),
            ended: None,
            tail: Vec::new(),
            group: "Display",
            edit: None,
            focus: cx.focus_handle(),
            build: None,
            branches: None,
            note: None,
        };
        this.find_install(cx);
        this.probe(cx);
        this.ticker(cx);
        this
    }

    fn probe(&mut self, cx: &mut Context<Self>) {
        let task = cx.background_executor().spawn(async {
            Pc { adapters: probe::adapters(), memory: probe::memory(), tdr: probe::tdr_delay(), pictures: probe::pictures_dir() }
        });
        cx.spawn(async move |this, cx| {
            let pc = task.await;
            let _ = this.update(cx, |this, cx| {
                this.pc = Some(pc);
                cx.notify();
            });
        })
        .detach();
    }

    /// Reads the El1xr folder and what its launcher script can do.
    pub fn find_install(&mut self, cx: &mut Context<Self>) {
        self.install = self.cfg.el1xr_dir.as_deref().and_then(Install::find);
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

    /// The script to run: the El1xr folder's own, else the copy built into this app.
    pub fn script_path(&self) -> std::io::Result<PathBuf> {
        if let Some(p) = self.install.as_ref().and_then(Install::launcher_path).filter(|p| p.is_file()) {
            return Ok(p);
        }
        let p = config::app_dir().join("lancer_victory.ps1");
        std::fs::create_dir_all(config::app_dir())?;
        if std::fs::read_to_string(&p).ok().as_deref() != Some(install::EMBEDDED_LAUNCHER) {
            std::fs::write(&p, install::EMBEDDED_LAUNCHER)?;
        }
        Ok(p)
    }

    /// Twice a second: the running game, the build and the log's last lines.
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
        if let Some(run) = self.running.as_mut() {
            self.tail = process::tail(&run.log, 4);
            if let Some(status) = run.poll() {
                self.ended = Some(match status.code() {
                    Some(0) => "The game ended.".into(),
                    Some(c) => format!("The game stopped with code {c}. See If it crashes."),
                    None => "The game was stopped.".into(),
                });
                self.running = None;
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
        match &self.cfg.game_dir {
            None => Err("Choose the game folder.".into()),
            Some(dir) => install::check_game_dir(dir),
        }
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

    pub fn play(&mut self, _cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        if let Err(e) = self.game_ok() {
            self.note = Some(e);
            return;
        }
        let Some(game) = self.cfg.game_dir.clone() else { return };
        if self.install.is_none() {
            self.note = Some("Choose the El1xr folder (the one with victory.exe) on the Setup page.".into());
            return;
        }
        let started = self.script_path().and_then(|script| Running::start(&script, &game, &self.plan(), &log_dir()));
        match started {
            Ok(run) => {
                self.last_log = Some(run.log.clone());
                self.running = Some(run);
                self.ended = None;
                self.note = None;
                self.tail.clear();
            }
            Err(e) => self.note = Some(format!("Could not start the launcher: {e}")),
        }
    }

    pub fn stop(&mut self) {
        if let Some(mut run) = self.running.take() {
            run.stop();
            self.ended = Some("The game was stopped.".into());
        }
    }

    /// Asks for a folder, then hands it to `then`.
    pub fn choose_folder(&mut self, cx: &mut Context<Self>, then: fn(&mut Launcher, PathBuf, &mut Context<Launcher>)) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: None });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| {
                    then(this, path, cx);
                    this.save();
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn status(&self) -> (SharedString, gpui::Rgba) {
        if let Some(run) = &self.running {
            let s = run.started.elapsed().as_secs();
            return (format!("Running {}:{:02}", s / 60, s % 60).into(), theme::accent());
        }
        if self.game_ok().is_err() || self.install.is_none() {
            return ("Not set up".into(), theme::warn());
        }
        ("Ready".into(), theme::muted())
    }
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
        let (status, color) = self.status();
        let mut tabs = div().flex().flex_row().gap(px(22.)).h_full().items_end();
        for tab in Tab::ALL {
            let on = self.tab == tab;
            tabs = tabs.child(
                div()
                    .id(tab.label())
                    .pb(px(10.))
                    .border_b_2()
                    .border_color(if on { gpui::Hsla::from(theme::accent()) } else { gpui::transparent_black() })
                    .text_color(if on { theme::text() } else { theme::muted() })
                    .cursor_pointer()
                    .hover(|s| s.text_color(theme::text()))
                    .child(tab.label())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab = tab;
                        this.edit = None;
                        cx.notify();
                    })),
            );
        }
        let top = div()
            .flex()
            .flex_row()
            .items_end()
            .h(px(52.))
            .px(px(28.))
            .border_b_1()
            .border_color(theme::line())
            .child(div().pb(px(10.)).mr(px(36.)).text_size(px(18.)).font_weight(gpui::FontWeight::SEMIBOLD).child("El1xr"))
            .child(tabs)
            .child(div().flex_1())
            .child(div().pb(px(10.)).text_color(color).child(status));
        let page = match self.tab {
            Tab::Play => play::render(self, cx).into_any_element(),
            Tab::Graphics => graphics::render(self, cx).into_any_element(),
            Tab::Advanced => advanced::render(self, window, cx).into_any_element(),
            Tab::Setup => setup::render(self, cx).into_any_element(),
            Tab::Help => help::render(self, cx).into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::bg())
            .text_color(theme::text())
            .font_family(theme::FONT)
            .text_size(px(14.))
            .child(top)
            .child(div().flex_1().min_h_0().child(page))
            .when_some(self.note.clone(), |d, note| {
                d.child(div().px(px(28.)).py(px(8.)).border_t_1().border_color(theme::line()).text_color(theme::warn()).child(note))
            })
    }
}
