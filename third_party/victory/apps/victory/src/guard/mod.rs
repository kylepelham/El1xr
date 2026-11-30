//! (freezeguard #514) `victory guard`: the watcher `tools/lancer_victory.ps1` starts beside the
//! game when `VICTORY_FREEZE_GUARD=1` or `VICTORY_FREEZE_GUARD_KEY` is set. A separate process: a
//! frozen game cannot save itself.
//!
//! - Freeze ([`decide`]): no frame for `VICTORY_FREEZE_GUARD_S`
//!   (30) in the world. It saves the evidence ([`evidence`]), says so in its console and in a box
//!   over the game: Yes ends the game and starts it again (the launcher does, seeing
//!   [`files::RELAUNCH`]), No ends it, Cancel waits on. `VICTORY_FREEZE_GUARD_RESTART_S=<s>`
//!   restarts by itself after that long without an answer. Frames coming back close the box.
//! - Kill key ([`hotkey`], `VICTORY_FREEZE_GUARD_KEY`): evidence, then the game ends at once.
//! - Back where you were (`VICTORY_FREEZE_GUARD_RESUME=1`): once the world of a game started
//!   again is up, a box offers to go back; yes writes [`files::RESUME_GO`] for the game.
//!   `VICTORY_FREEZE_GUARD_RESUME_ASK_S=<s>`: with no answer, back by itself after that long.
//!
//! Every line it says also goes to `guard.log` in its folder.
//!
//! It ends when the launcher that started it does (`--launcher <pid>`).

/// A line in the watcher's console and in `guard.log` in its folder (what gpud and the job agents
/// read: the console of a minimized window is lost with it).
macro_rules! say {
    ($($arg:tt)*) => {
        $crate::guard::said(&format!($($arg)*))
    };
}

mod decide;
mod evidence;
mod hotkey;
mod notify;
mod system;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use decide::{Limits, Tracker, Verdict};
use notify::Answer;
use victory_gpu::freeze_guard::{self as fg, files};

const TICK: Duration = Duration::from_millis(500);
const FROZEN_TITLE: &str = "El1xr: the game is frozen";
const RESUME_TITLE: &str = "El1xr: back where you were?";
/// Seconds in the world before going back is offered (teleports hold from about 40 s).
const RESUME_AFTER_S: u64 = 40;
/// Seconds between two busy lines in the console.
const BUSY_EVERY: f64 = 30.0;

struct Episode {
    pid: u32,
    since: f64,
    answer: Receiver<Answer>,
}

struct Guard {
    dir: PathBuf,
    log: Option<PathBuf>,
    limits: Limits,
    restart_s: Option<f64>,
    freeze_on: bool,
    resume_on: bool,
    tracker: Tracker,
    episode: Option<Episode>,
    snooze_until: f64,
    busy_said: f64,
    no_beat_said: bool,
    offered: u32,
    /// The game this watcher ended last (ignored while it goes).
    ended: u32,
    /// The box offering the way back, and when it went up.
    offer: Option<(Receiver<Answer>, Instant)>,
    /// `VICTORY_FREEZE_GUARD_RESUME_ASK_S`: with no answer, back by itself after that long.
    resume_ask_s: Option<f64>,
}

/// `guard.log`, once the folder is known.
static LOG: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

fn said(line: &str) {
    use std::io::Write;
    println!("{line}");
    if let Some(path) = LOG.get()
        && let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path)
    {
        let when = evidence::folder_name("", files::unix_ms());
        let _ = writeln!(f, "{} {line}", when.trim_start_matches('-'));
    }
}

fn var(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

pub fn run(launcher: Option<u32>, log: Option<PathBuf>, dir: Option<PathBuf>) -> Result<()> {
    let dir = dir
        .or_else(fg::dir)
        .context("no folder: VICTORY_FREEZE_GUARD_DIR or LOCALAPPDATA")?;
    std::fs::create_dir_all(&dir).with_context(|| dir.display().to_string())?;
    let _ = LOG.set(dir.join("guard.log"));
    let limits = Limits::from(
        var("VICTORY_FREEZE_GUARD_S").as_deref(),
        var("VICTORY_FREEZE_GUARD_BUSY_S").as_deref(),
    );
    let restart_s = var("VICTORY_FREEZE_GUARD_RESTART_S")
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|s| *s > 0.0);
    let (key_tx, key_rx) = std::sync::mpsc::channel();
    let key = fg::key();
    if let Some(k) = &key {
        match hotkey::parse(k) {
            Some(chord) => match hotkey::hold(chord, key_tx) {
                Ok(()) => say!("freeze guard: {k} ends the game at once"),
                Err(e) => say!("freeze guard: {k} not held ({e}): another program has it?"),
            },
            None => say!(
                "freeze guard: VICTORY_FREEZE_GUARD_KEY={k} is not a chord like ctrl+alt+end"
            ),
        }
    }
    let mut g = Guard {
        dir,
        log,
        limits,
        restart_s,
        freeze_on: fg::guard_on(),
        resume_on: fg::resume_on(),
        tracker: Tracker::default(),
        episode: None,
        snooze_until: 0.0,
        busy_said: f64::NEG_INFINITY,
        no_beat_said: false,
        offered: 0,
        ended: 0,
        offer: None,
        resume_ask_s: var("VICTORY_FREEZE_GUARD_RESUME_ASK_S")
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|s| *s > 0.0),
    };
    say!(
        "freeze guard: watching (freeze after {} s without a frame in the world, {} s before it; busy up to {} s; {}) in {}",
        limits.freeze,
        limits.boot,
        limits.busy,
        restart_s.map_or_else(
            || "the player decides".into(),
            |s| format!("starts again by itself after {s} s")
        ),
        g.dir.display()
    );
    let _ = std::fs::remove_file(g.dir.join(files::HEARTBEAT));
    let start = Instant::now();
    loop {
        std::thread::sleep(TICK);
        if let Some(l) = launcher
            && !system::alive(l)
        {
            say!("freeze guard: the launcher ended; so does the watcher");
            return Ok(());
        }
        let beat = read_beat(&g.dir);
        let at = start.elapsed().as_secs_f64();
        let pid = beat.map_or(g.tracker.pid(), |b| b.pid);
        while key_rx.try_recv().is_ok() {
            g.kill_key(pid, beat.as_ref());
        }
        if g.freeze_on {
            g.watch(at, beat.as_ref());
        }
        if g.resume_on {
            g.resume(beat.as_ref());
        }
    }
}

fn read_beat(dir: &Path) -> Option<files::Beat> {
    files::Beat::parse(&std::fs::read_to_string(dir.join(files::HEARTBEAT)).ok()?)
}

impl Guard {
    fn watch(&mut self, at: f64, beat: Option<&files::Beat>) {
        let verdict = self.tracker.look(at, beat, &self.limits);
        let pid = self.tracker.pid();
        // A game ended here takes a moment to go (gpud 20261130T182908193: a second freeze was
        // called on it and its end refused, access denied).
        if pid != 0 && (pid == self.ended || !system::alive(pid)) {
            if self.episode.take().is_some() {
                notify::close(FROZEN_TITLE);
            }
            return;
        }
        match verdict {
            Verdict::Waiting => {}
            Verdict::NoBeat => {
                if !std::mem::replace(&mut self.no_beat_said, true) {
                    say!(
                        "freeze guard: no heartbeat from the game in {} s (is it started, with VICTORY_FREEZE_GUARD=1?)",
                        self.limits.start
                    );
                }
            }
            Verdict::Healthy => {
                if let Some(e) = self.episode.take() {
                    notify::close(FROZEN_TITLE);
                    say!(
                        "freeze guard: frames again after {:.0} s; the game goes on",
                        at - e.since
                    );
                }
            }
            Verdict::Busy { quiet } => {
                if at - self.busy_said >= BUSY_EVERY {
                    self.busy_said = at;
                    say!(
                        "freeze guard: no frame for {quiet:.0} s but shaders or pipelines are being made (loading, first start): waiting up to {} s",
                        self.limits.busy
                    );
                }
            }
            Verdict::Frozen { quiet, world } => self.frozen(at, pid, quiet, world, beat),
        }
    }

    fn frozen(&mut self, at: f64, pid: u32, quiet: f64, world: bool, beat: Option<&files::Beat>) {
        let Some(e) = &self.episode else {
            if at < self.snooze_until {
                return;
            }
            let why = if world {
                format!("no frame for {quiet:.0} s in the world")
            } else {
                format!(
                    "no frame and no shader or pipeline work for {quiet:.0} s before the world's first frame"
                )
            };
            say!("freeze guard: FROZEN: {why}; saving the evidence...");
            let folder = self.evidence("freeze", &why, pid, beat);
            let after = self.restart_s.map_or_else(String::new, |s| {
                format!("\n\nWith no answer it starts again by itself in {s:.0} s.")
            });
            let text = format!(
                "The game has shown no new frame for {quiet:.0} s: it looks frozen.\n\n\
                 Evidence for the El1xr team:\n{folder}\n\n\
                 Yes: end it and start it again\nNo: end it\nCancel: keep waiting{after}"
            );
            say!(
                "freeze guard: asking the player (Yes: start again, No: end it, Cancel: wait)"
            );
            self.episode = Some(Episode {
                pid,
                since: at,
                answer: notify::ask(FROZEN_TITLE, &text, true),
            });
            return;
        };
        let answer = match e.answer.try_recv() {
            Ok(a) => Some(a),
            Err(TryRecvError::Disconnected) => Some(Answer::Cancel),
            Err(TryRecvError::Empty) => None,
        };
        let timed_out = self.restart_s.is_some_and(|s| at - e.since >= s);
        let pid = e.pid;
        match (answer, timed_out) {
            (Some(Answer::Yes), _) | (None, true) => {
                notify::close(FROZEN_TITLE);
                self.episode = None;
                self.end(pid, true);
            }
            (Some(Answer::No), _) => {
                self.episode = None;
                self.end(pid, false);
            }
            (Some(Answer::Cancel), _) => {
                self.episode = None;
                self.snooze_until = at + 2.0 * self.limits.freeze;
                say!(
                    "freeze guard: waiting on; asking again in {:.0} s if it stays frozen",
                    2.0 * self.limits.freeze
                );
            }
            (None, false) => {}
        }
    }

    /// Ends the game; `again`: the launcher starts it again.
    fn end(&mut self, pid: u32, again: bool) {
        self.ended = pid;
        if again && let Err(e) = files::write(&self.dir, files::RELAUNCH, &format!("pid={pid}\n")) {
            say!("freeze guard: relaunch not asked ({e})");
        }
        match system::kill(pid) {
            Ok(()) => say!(
                "freeze guard: game {pid} ended{}",
                if again {
                    "; the launcher starts it again"
                } else {
                    ""
                }
            ),
            Err(e) => say!("freeze guard: game {pid} not ended ({e})"),
        }
    }

    fn kill_key(&mut self, pid: u32, beat: Option<&files::Beat>) {
        if pid == 0 || pid == self.ended || !system::alive(pid) {
            say!("freeze guard: kill key pressed; no game running");
            return;
        }
        say!("freeze guard: kill key pressed; saving the evidence, then ending game {pid}");
        let folder = self.evidence("killed", "the player pressed the kill key", pid, beat);
        say!("freeze guard: evidence in {folder}");
        if self.episode.take().is_some() {
            notify::close(FROZEN_TITLE);
        }
        self.end(pid, false);
    }

    /// Saves the evidence; the folder, or why not.
    fn evidence(&self, kind: &str, why: &str, pid: u32, beat: Option<&files::Beat>) -> String {
        let (windows, hung) = system::windows(pid);
        let facts = evidence::Facts {
            why: why.into(),
            beat: beat.map_or_else(|| "none".into(), files::Beat::format),
            memory: system::memory(pid),
            vram: system::vram(pid),
            window: format!("{windows} visible, {hung} Not Responding"),
        };
        let name = evidence::folder_name(kind, files::unix_ms());
        match evidence::write(&self.dir, &name, &facts, self.log.as_deref(), |p| {
            system::minidump(pid, p)
        }) {
            Ok(d) => {
                say!("freeze guard: evidence saved in {}", d.display());
                d.display().to_string()
            }
            Err(e) => {
                say!("freeze guard: evidence not saved ({e})");
                format!("(not saved: {e})")
            }
        }
    }

    fn resume(&mut self, beat: Option<&files::Beat>) {
        if let Some((rx, since)) = &self.offer {
            let answer = match rx.try_recv() {
                Ok(a) => Ok(a),
                Err(TryRecvError::Empty)
                    if self
                        .resume_ask_s
                        .is_some_and(|s| since.elapsed().as_secs_f64() >= s) =>
                {
                    say!("freeze guard: no answer to going back; going back by itself");
                    notify::press(RESUME_TITLE, windows_sys::Win32::UI::WindowsAndMessaging::IDYES);
                    Ok(Answer::Yes)
                }
                Err(e) => Err(e),
            };
            match answer {
                Ok(a) => {
                    let word = if a == Answer::Yes { "go" } else { "stay" };
                    if let Err(e) = files::write(&self.dir, files::RESUME_GO, word) {
                        say!("freeze guard: answer not passed on ({e})");
                    }
                    say!("freeze guard: going back: {word}");
                    self.offer = None;
                }
                Err(TryRecvError::Disconnected) => self.offer = None,
                Err(TryRecvError::Empty) => {}
            }
            return;
        }
        let Some(b) = beat else { return };
        if !b.resume
            || !b.world
            || b.world_s < RESUME_AFTER_S
            || self.offered == b.pid
            || self.episode.is_some()
        {
            return;
        }
        self.offered = b.pid;
        let spot = std::fs::read_to_string(self.dir.join(files::RESUME_USED))
            .ok()
            .and_then(|t| files::Spot::parse(&t));
        let place = spot.map_or_else(
            || "where you were".into(),
            |s| {
                let [x, y, z] = s.at;
                let time = s.minutes.map_or_else(String::new, |m| {
                    format!(", game time {:02}:{:02}", m / 60, m % 60)
                });
                format!("{x:.0}, {y:.0}, {z:.0}{time}")
            },
        );
        say!("freeze guard: offering to go back to {place}");
        let after = self.resume_ask_s.map_or_else(String::new, |s| {
            format!("\n\nWith no answer it goes back by itself in {s:.0} s.")
        });
        self.offer = Some((
            notify::ask(
                RESUME_TITLE,
                &format!(
                    "The game was started again after a freeze.\n\nGo back where you were ({place})?{after}"
                ),
                false,
            ),
            Instant::now(),
        ));
    }
}
