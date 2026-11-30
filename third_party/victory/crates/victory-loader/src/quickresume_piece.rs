//! (quickresume #533, P1b step a) `VICTORY_QUICKRESUME_PIECE=<path to diag_piece.dll>`
//! (restart): the diagnostics piece (`pieces/diag-piece`) is loaded as an engine piece
//! ([`crate::engine`]) and its text is printed every second as `quickresume piece: <text>`.
//!
//! `VICTORY_QUICKRESUME_RELOAD` (Live): a new number reloads the piece; `watch` reloads it
//! whenever its file changes. A reload loads the new copy and finds its exports while the game
//! runs, then moves the doors at the next clean frame boundary with every other thread held
//! (`quickresume_hold::at_clean_boundary`), and says so:
//! `quickresume piece: reloaded copy N at present P after T tries; prepare X ms, held Y us`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::engine::Engine;
use crate::quickresume_hold::{Boundary, at_clean_boundary};

static RELOAD: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_QUICKRESUME_RELOAD", parse_reload);

/// `VICTORY_QUICKRESUME_RELOAD=watch`.
const WATCH: u64 = u64::MAX;
const EXPORT: &str = "quickresume_piece_line";
type Line = unsafe extern "C" fn(u64, u32, u64, *mut u8, usize) -> usize;

fn parse_reload(value: Option<&str>) -> u64 {
    match value.map(str::trim) {
        Some("watch") => WATCH,
        Some(v) => v.parse().unwrap_or(0),
        None => 0,
    }
}

/// Starts the piece's thread when `VICTORY_QUICKRESUME_PIECE` names a file.
pub fn start() {
    let Some(path) = std::env::var_os("VICTORY_QUICKRESUME_PIECE").map(PathBuf::from) else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("victory-quickresume-piece".into())
        .spawn(move || run(&path));
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Whether to reload now: a new number, or a changed file while watching.
pub(crate) fn wants_reload(
    asked: u64,
    seen: u64,
    file: Option<SystemTime>,
    loaded: Option<SystemTime>,
) -> bool {
    if asked == WATCH {
        file.is_some() && file != loaded
    } else {
        asked != 0 && asked != seen
    }
}

fn run(path: &Path) {
    let mut engine = match Engine::load(path) {
        Ok(engine) => engine,
        Err(e) => return println!("quickresume piece: not loaded: {e:#}"),
    };
    let door = match engine.door(EXPORT) {
        Ok(door) => door,
        Err(e) => return println!("quickresume piece: {e:#}"),
    };
    println!("quickresume piece: loaded {}", path.display());
    let mut seen = RELOAD.get();
    let mut loaded = modified(path);
    loop {
        say(door, engine.loads());
        std::thread::sleep(Duration::from_secs(1));
        let (asked, file) = (RELOAD.get(), modified(path));
        if !wants_reload(asked, seen, file, loaded) {
            continue;
        }
        if reload(&mut engine) {
            seen = asked;
            loaded = file;
        }
    }
}

fn say(door: usize, loads: u32) {
    let unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let mut out = [0u8; 256];
    // SAFETY: a door to the piece's `quickresume_piece_line`; `out` holds 256 bytes.
    let n = unsafe {
        std::mem::transmute::<usize, Line>(door)(
            victory_core::quickresume::presents(),
            loads,
            unix_ms,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    println!(
        "quickresume piece: {}",
        String::from_utf8_lossy(&out[..n.min(out.len())])
    );
}

/// One reload; false if it did not happen (it is tried again a second later).
fn reload(engine: &mut Engine) -> bool {
    let started = Instant::now();
    let next = match engine.prepare() {
        Ok(next) => next,
        Err(e) => {
            println!("quickresume piece: reload not ready: {e:#}");
            return false;
        }
    };
    let prepare_ms = started.elapsed().as_secs_f64() * 1e3;
    let mut held_us = 0;
    let mut commit = || {
        let at = Instant::now();
        next.commit_held();
        held_us = at.elapsed().as_micros() as u64;
    };
    let boundary = at_clean_boundary(&mut commit);
    match boundary {
        Boundary::Held { found, tries } => {
            let moved = engine.finish(next);
            println!(
                "quickresume piece: reloaded copy {} at present {} after {tries} tries; {moved} \
                 doors; prepare {prepare_ms:.1} ms, suspend {} us, walk {} us, doors moved in \
                 {held_us} us",
                engine.loads(),
                found.present,
                found.suspend_us,
                found.walk_us,
            );
            true
        }
        Boundary::GaveUp(_) => {
            println!("quickresume piece: no clean boundary, reload tried again");
            false
        }
        Boundary::NoPresent => {
            println!("quickresume piece: no present in 2 s, reload tried again");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reload_is_asked_by_a_new_number_or_a_changed_file_while_watching() {
        let (t1, t2) = (Some(UNIX_EPOCH), Some(SystemTime::now()));
        assert!(!wants_reload(0, 0, t2, t1), "off");
        assert!(wants_reload(1, 0, t1, t1), "a new number");
        assert!(!wants_reload(1, 1, t2, t1), "the same number");
        assert!(wants_reload(WATCH, 0, t2, t1), "watched file changed");
        assert!(!wants_reload(WATCH, 0, t1, t1), "watched file the same");
        assert!(!wants_reload(WATCH, 0, None, t1), "watched file missing");
    }

    #[test]
    fn the_switch_reads_numbers_and_watch() {
        assert_eq!(parse_reload(None), 0);
        assert_eq!(parse_reload(Some("3")), 3);
        assert_eq!(parse_reload(Some("watch")), WATCH);
        assert_eq!(parse_reload(Some("x")), 0);
    }
}
