//! (freezeguard #514) The game's side of the freeze guard. The watcher is another process
//! (`victory guard`, started by `tools/lancer_victory.ps1`): a frozen game cannot save itself.
//!
//! - `VICTORY_FREEZE_GUARD=1` or `VICTORY_FREEZE_GUARD_KEY=<chord>` (default off): a thread
//!   rewrites [`files::HEARTBEAT`] once a second with the frames presented and the work done
//!   (shaders, pipelines), so the watcher tells a loading screen or a first start from a hang.
//! - `VICTORY_FREEZE_GUARD_RESUME=1` (default off, with the trainer's game tick): where the
//!   player is, every 10 s in the world; after a relaunch from a freeze, back there on the
//!   player's word ([`resume`]).
//!
//! The folder: `VICTORY_FREEZE_GUARD_DIR`, else `%LOCALAPPDATA%\victory\freezeguard`.
//! Cost: one small file written once a second on a thread of its own; nothing at present.

pub mod files;
pub mod resume;

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

const BEAT: Duration = Duration::from_secs(1);

fn var(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// `VICTORY_FREEZE_GUARD=1`: the watcher looks for freezes.
pub fn guard_on() -> bool {
    var("VICTORY_FREEZE_GUARD").is_some_and(|v| v == "1")
}

/// `VICTORY_FREEZE_GUARD_KEY=<chord>`: the watcher's kill key (`ctrl+alt+end`); `None` off.
pub fn key() -> Option<String> {
    var("VICTORY_FREEZE_GUARD_KEY").filter(|v| v != "0")
}

/// `VICTORY_FREEZE_GUARD_RESUME=1`: positions kept and the way back offered.
pub fn resume_on() -> bool {
    var("VICTORY_FREEZE_GUARD_RESUME").is_some_and(|v| v == "1")
}

/// Whether the heartbeat is written (the watcher needs it for the game's process id too).
pub fn beat_on() -> bool {
    guard_on() || key().is_some()
}

/// The guard's folder.
pub fn dir() -> Option<PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        var("VICTORY_FREEZE_GUARD_DIR")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("LOCALAPPDATA")
                    .map(|b| PathBuf::from(b).join("victory").join("freezeguard"))
            })
    })
    .clone()
}

/// At the run's start: the heartbeat thread, and the place to go back to.
pub fn start() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    if !beat_on() {
        return;
    }
    let Some(dir) = dir() else {
        tracing::warn!("freeze guard: no folder (VICTORY_FREEZE_GUARD_DIR, LOCALAPPDATA)");
        return;
    };
    STARTED.call_once(|| {
        if resume_on() {
            resume::load(&dir);
            if !crate::modmenu::enabled() || !crate::modmenu::jump::on() {
                tracing::warn!(
                    "freeze guard: back where you were needs VICTORY_MOD_MENU=1 and VICTORY_TRAINER_TELEPORT=1"
                );
            }
        }
        let shown = dir.display().to_string();
        let spawned = std::thread::Builder::new()
            .name("victory-freeze-beat".into())
            .spawn(move || beat(dir));
        match spawned {
            Ok(_) => tracing::info!(
                folder = shown,
                guard = guard_on(),
                key = key().unwrap_or_default(),
                resume = resume_on(),
                "freeze guard: heartbeat on (VICTORY_FREEZE_GUARD)"
            ),
            Err(e) => tracing::warn!(error = %e, "freeze guard: no heartbeat thread"),
        }
    });
}

/// Shaders and pipelines done since the start.
fn work() -> u64 {
    let (cached, translated) = crate::shader_cache::counts();
    cached + translated + crate::pipeline::pipelines_done()
}

fn beat(dir: PathBuf) {
    let pid = std::process::id();
    let mut world_at: Option<std::time::Instant> = None;
    let mut warned = false;
    loop {
        if world_at.is_none() && crate::load_rate::in_world() {
            world_at = Some(std::time::Instant::now());
        }
        let b = files::Beat {
            pid,
            frames: crate::queue::frame_count(),
            work: work(),
            world: world_at.is_some(),
            world_s: world_at.map_or(0, |t| t.elapsed().as_secs()),
            resume: resume::pending(),
            unix_ms: files::unix_ms(),
        };
        if let Err(e) = files::write(&dir, files::HEARTBEAT, &b.format())
            && !std::mem::replace(&mut warned, true)
        {
            tracing::warn!(error = %e, "freeze guard: heartbeat not written");
        }
        std::thread::sleep(BEAT);
    }
}
