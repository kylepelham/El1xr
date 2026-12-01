//! (freezeguard #514) Back where you were, `VICTORY_FREEZE_GUARD_RESUME=1` (default off). While
//! the game is healthy and in the world, the trainer's game tick ([`tick`]) reads where the player
//! is every [`EVERY`] and keeps it in [`files::POSITION`]. After a freeze the launcher copies that
//! file to [`files::RESUME`] and starts the game again; the game reads it at start ([`load`]) and
//! says so in the heartbeat. Once the world is up the watcher asks the player, and on yes writes
//! [`files::RESUME_GO`]: the next tick jumps there (the F8 Teleport tab's jump, which holds the
//! player until the ground has loaded) and sets the clock back. Nothing is kept while a place to
//! go back to waits, so a second freeze before it does not lose it.

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

use super::files::{self, Spot};
use crate::modmenu::teleport::{Native, coords, player};
use crate::modmenu::{clock, jump, ped};

/// How often the player's place is kept.
pub const EVERY: Duration = Duration::from_secs(10);

static WAITING: Mutex<Option<Spot>> = Mutex::new(None);
static PENDING: AtomicBool = AtomicBool::new(false);
static LAST: Mutex<Option<Instant>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether a place to go back to waits.
pub fn pending() -> bool {
    PENDING.load(Relaxed)
}

/// At start: the place the launcher left after a freeze, read once (the file is renamed).
pub fn load(dir: &Path) {
    let from = dir.join(files::RESUME);
    let Ok(text) = std::fs::read_to_string(&from) else {
        return;
    };
    let _ = std::fs::rename(&from, dir.join(files::RESUME_USED));
    let _ = std::fs::remove_file(dir.join(files::RESUME_GO));
    match Spot::parse(&text) {
        Some(s) => {
            tracing::info!(
                spot = s.format(),
                "freeze guard: a place to go back to after the freeze"
            );
            *lock(&WAITING) = Some(s);
            PENDING.store(true, Relaxed);
        }
        None => tracing::warn!(text, "freeze guard: resume file not read"),
    }
}

/// Where the player is now.
fn read(call: &mut Native) -> Option<Spot> {
    let ped = player(call)?;
    let at = coords(call, ped)?;
    if !at.iter().all(|v| v.is_finite()) || at == [0.0; 3] {
        return None;
    }
    let heading = ped::heading_found()
        .and_then(|(_, _, _, g)| call(g, &ped))
        .map(|r| f32::from_bits(r[0] as u32))
        .filter(|h| h.is_finite());
    Some(Spot {
        at,
        heading,
        minutes: clock::now(call),
        unix_ms: files::unix_ms(),
    })
}

/// Whether a keep is due at `now` after the last at `last`.
fn due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|l| now.duration_since(l) >= EVERY)
}

/// The trainer's game-thread tick (title thread).
pub fn tick(call: &mut Native) {
    if !super::resume_on() || !crate::load_rate::in_world() {
        return;
    }
    let Some(dir) = super::dir() else { return };
    if pending() {
        go_back(&dir, call);
        return;
    }
    let now = Instant::now();
    if !due(*lock(&LAST), now) {
        return;
    }
    *lock(&LAST) = Some(now);
    if let Some(s) = read(call)
        && let Err(e) = files::write(&dir, files::POSITION, &s.format())
    {
        tracing::warn!(error = %e, "freeze guard: position not kept");
    }
}

/// On the watcher's go: the jump back and the clock.
fn go_back(dir: &Path, call: &mut Native) {
    let go = dir.join(files::RESUME_GO);
    let Ok(answer) = std::fs::read_to_string(&go) else {
        return;
    };
    let _ = std::fs::remove_file(&go);
    let Some(s) = lock(&WAITING).take() else {
        return;
    };
    PENDING.store(false, Relaxed);
    if answer.trim() != "go" {
        tracing::info!("freeze guard: the player stays here (no going back)");
        return;
    }
    if !jump::on() {
        tracing::warn!(
            "freeze guard: no going back without the trainer's teleports (VICTORY_TRAINER_TELEPORT=1)"
        );
        return;
    }
    jump::ask(jump::Want::Back(s.at));
    if let Some(m) = s.minutes {
        call(
            crate::modmenu::model::NATIVE_SET_CLOCK_TIME,
            &[(m / 60) as u64, (m % 60) as u64, 0, 0],
        );
    }
    tracing::info!(
        spot = s.format(),
        "freeze guard: going back where the player was"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_position_is_kept_every_ten_seconds() {
        let t = Instant::now();
        assert!(due(None, t));
        assert!(!due(Some(t), t + Duration::from_secs(9)));
        assert!(due(Some(t), t + EVERY));
    }

    #[test]
    fn the_launchers_file_is_read_once() {
        let dir = tempfile::tempdir().unwrap();
        let s = Spot {
            at: [1.0, 2.0, 3.0],
            heading: None,
            minutes: Some(600),
            unix_ms: 1,
        };
        std::fs::write(dir.path().join(files::RESUME), s.format()).unwrap();
        load(dir.path());
        assert!(pending());
        assert_eq!(*lock(&WAITING), Some(s));
        assert!(!dir.path().join(files::RESUME).exists());
        assert!(dir.path().join(files::RESUME_USED).exists());
        *lock(&WAITING) = None;
        PENDING.store(false, Relaxed);
    }
}
