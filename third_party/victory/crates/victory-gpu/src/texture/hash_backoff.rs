//! (El1xr, texrefresh #450) Fewer looks behind for textures that stay as
//! they were (`VICTORY_TEXTURE_HASH_BACKOFF=<N>`, Live, 0 = off).
//!
//! The look for a write the guards missed ([`super::hash_behind`]) comes
//! round every [`super::blind_hash::hash_every`] frames for every guarded
//! texture no write was seen to. perfaudit (AUDIT.md lever 13) measured
//! 16.5 textures, 11.9 MB and 2.35 ms of hashing a frame on its threads,
//! and 0 changes found. With the switch, a texture whose last
//! `VICTORY_TEXTURE_HASH_BACKOFF_AFTER` (4) looks in a row found it the
//! same takes only every `N`th of its turns; the others are skipped as if
//! not its turn. Any write the guards or the write watch saw, a window
//! after an unseen write, a look that found a change or could not read in
//! place, or a texture new to its staging buffer starts it over: such a
//! texture is looked at every turn again until it has been quiet for
//! `AFTER` looks.
//!
//! So a write the guards miss to a texture that was quiet shows at most
//! `N` turns later than without the switch (128 frames at `N = 16` and
//! the default 8-frame turn); everything the guards see is read at once,
//! as before. Only acts on looks taken behind (`VICTORY_TEXTURE_HASH_BEHIND=1`).
//!
//! Not in the cache key: no shader or pipeline output.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::hash_behind::{Behind, Look, Seen};

/// `VICTORY_TEXTURE_HASH_BACKOFF=<N>`: a quiet texture takes one turn in
/// `N`; 0 or 1, off.
fn every() -> u64 {
    static EVERY: victory_core::settings::Live =
        victory_core::settings::Live::new("VICTORY_TEXTURE_HASH_BACKOFF", parse_every);
    #[cfg(test)]
    if let Some(n) = FORCED.with(std::cell::Cell::get) {
        return n.0;
    }
    EVERY.get()
}

fn parse_every(value: Option<&str>) -> u64 {
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&n| n > 1)
        .unwrap_or(0)
}

/// `VICTORY_TEXTURE_HASH_BACKOFF_AFTER=<M>` (4): looks in a row that found
/// the texture the same before it backs off.
fn after() -> u64 {
    static AFTER: victory_core::settings::Live =
        victory_core::settings::Live::new("VICTORY_TEXTURE_HASH_BACKOFF_AFTER", parse_after);
    #[cfg(test)]
    if let Some(n) = FORCED.with(std::cell::Cell::get) {
        return n.1;
    }
    AFTER.get()
}

fn parse_after(value: Option<&str>) -> u64 {
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_AFTER)
        .max(1)
}

const DEFAULT_AFTER: u64 = 4;

#[cfg(test)]
thread_local! {
    /// Tests: `(every, after)` for calls made on this thread.
    pub(super) static FORCED: std::cell::Cell<Option<(u64, u64)>> = const { std::cell::Cell::new(None) };
}

/// The backoff in force: `(every, after)`, or `None` when off.
pub(super) fn backoff() -> Option<(u64, u64)> {
    let every = every();
    (every > 1).then(|| (every, after()))
}

/// A texture's quiet record, kept with its staging buffer's `Last`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Quiet {
    /// Looks in a row that found the memory as detiled.
    same: u32,
    /// Turns skipped since the last look taken.
    passed: u32,
}

/// [`super::hash_behind::look`] with the backoff: the same arguments, plus
/// the texture's `quiet` record, the `backoff` in force ([`backoff`]) and
/// the texture's `bytes` (for the counters). With `backoff` `None` this is
/// `look` exactly; the record is still kept, so a switch turned on finds
/// it current.
#[allow(clippy::too_many_arguments)]
pub(super) fn look(
    quiet: &mut Quiet,
    backoff: Option<(u64, u64)>,
    behind: &mut Behind,
    on: bool,
    unwritten: bool,
    turn: bool,
    exempt: bool,
    can: bool,
    hash: Option<blake3::Hash>,
    bytes: usize,
) -> Look {
    if *behind == Behind::Found || !unwritten || exempt {
        // A write seen (guard fault or write watch), its window after an
        // unseen one, or a look that found a change: start over.
        if *quiet != Quiet::default() {
            STATS[RESETS].fetch_add(1, Relaxed);
        }
        *quiet = Quiet::default();
    } else if let Some((every, after)) = backoff
        && turn
        && on
        && can
        && hash.is_some()
        && *behind == Behind::Idle
        && u64::from(quiet.same) >= after
    {
        quiet.passed += 1;
        if u64::from(quiet.passed) < every {
            STATS[SKIPPED].fetch_add(1, Relaxed);
            STATS[SKIPPED_BYTES].fetch_add(bytes as u64, Relaxed);
            return Look::Skip;
        }
        quiet.passed = 0;
    }
    super::hash_behind::look(behind, on, unwritten, turn, exempt, can, hash)
}

/// A look behind landed (`stood`: [`super::hash_behind::landed`]'s answer)
/// with `seen`: one more quiet look, or start over.
pub(super) fn landed(quiet: &mut Quiet, stood: bool, seen: Seen) {
    if !stood {
        return;
    }
    if seen == Seen::Same {
        quiet.same = quiet.same.saturating_add(1);
    } else {
        *quiet = Quiet::default();
    }
}

const SKIPPED: usize = 0;
const SKIPPED_BYTES: usize = 1;
const RESETS: usize = 2;
const SLOTS: usize = 3;

static STATS: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];

fn line(stats: [u64; SLOTS], frames: f64, backoff: Option<(u64, u64)>) -> Option<String> {
    let [skipped, bytes, resets] = stats;
    let (every, after) = backoff?;
    if frames <= 0.0 {
        return None;
    }
    Some(format!(
        "texture looks backed off per frame (VICTORY_TEXTURE_HASH_BACKOFF={every}, after {after} quiet looks): \
         {:.1} skipped, {:.1} MB not hashed; {resets} textures started over by a write or a change (since the last line)",
        skipped as f64 / frames,
        bytes as f64 / (1024.0 * 1024.0) / frames,
    ))
}

/// Logs [`STATS`] on the frame-meter cadence (with the switch on) and
/// starts them over.
pub(super) fn log(frames: f64) {
    let stats = std::array::from_fn(|i| STATS[i].swap(0, Relaxed));
    if let Some(line) = line(stats, frames, backoff()) {
        tracing::info!("{line}");
    }
}

#[cfg(test)]
#[path = "hash_backoff_tests.rs"]
mod tests;
