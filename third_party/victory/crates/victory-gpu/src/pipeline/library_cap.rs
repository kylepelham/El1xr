//! (lowmem #463) `VICTORY_LIBRARY_CAP_MB=N` (read at start; 0, the
//! default: no cap): the host pipeline library's file is kept to N MB. A
//! save that finds the library past N MB writes no library (only the early
//! list), stores no more pipelines in it for the rest of the run (each one
//! stored is the driver's memory too), and leaves [`FRESH_FILE`] beside it;
//! the next start then removes the library and begins an empty one, as it
//! does with a library file found past the cap. The pipelines the early
//! list names are made again during that start's loading.
//!
//! A library grows with every pipeline any run made and is never pruned:
//! 3.4 and 5.2 GB on the 5090 PC, every save writing all of it again. On a
//! 31 GB PC a run ended in `memory allocation of 711260526 bytes failed`.

use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// Left beside the library by a save past the cap: the next start begins
/// an empty library.
pub(super) const FRESH_FILE: &str = "host-pipelines.fresh";

/// The cap in bytes, if one was asked for.
pub(super) fn cap() -> Option<u64> {
    static CAP: OnceLock<Option<u64>> = OnceLock::new();
    *CAP.get_or_init(|| parse(std::env::var("VICTORY_LIBRARY_CAP_MB").ok().as_deref()))
}

fn parse(value: Option<&str>) -> Option<u64> {
    let mb: u64 = value?.trim().parse().ok()?;
    (mb > 0).then(|| mb.saturating_mul(1 << 20))
}

/// Set once a save found the library past the cap: nothing more is stored.
static PAST: AtomicBool = AtomicBool::new(false);

/// Whether this run's library went past the cap.
pub(super) fn past() -> bool {
    PAST.load(Ordering::Relaxed)
}

/// At the library's opening, before its file is read: removes `files` in
/// `dir` when a save past the cap asked for a fresh start or the largest of
/// them is past `cap`. True when they were removed.
pub(super) fn at_open(dir: &Path, files: &[&str], cap: u64) -> bool {
    let fresh = dir.join(FRESH_FILE);
    let asked = fresh.exists();
    let largest = files
        .iter()
        .filter_map(|f| std::fs::metadata(dir.join(f)).ok())
        .map(|m| m.len())
        .max()
        .unwrap_or(0);
    if !asked && largest <= cap {
        return false;
    }
    for f in files {
        let _ = std::fs::remove_file(dir.join(f));
    }
    let _ = std::fs::remove_file(&fresh);
    tracing::info!(
        mb = largest >> 20,
        cap_mb = cap >> 20,
        asked_by_a_save = asked,
        "host pipeline library past its cap (VICTORY_LIBRARY_CAP_MB): removed, starting an empty one"
    );
    true
}

/// At a save that would write the library: whether its size (`size`, asked
/// only with a cap) is past the cap, in which case nothing is written. The
/// first time, `past` is set and [`FRESH_FILE`] is left in `dir`.
pub(super) fn at_save(
    dir: &Path,
    cap: Option<u64>,
    past: &AtomicBool,
    size: impl FnOnce() -> u64,
) -> bool {
    let Some(cap) = cap else { return false };
    let size = size();
    if size <= cap {
        return false;
    }
    if !past.swap(true, Ordering::Relaxed) {
        let marked = std::fs::write(dir.join(FRESH_FILE), b"").is_ok();
        tracing::warn!(
            mb = size >> 20,
            cap_mb = cap >> 20,
            marked,
            "host pipeline library past its cap (VICTORY_LIBRARY_CAP_MB): not written, no more pipelines stored this run; the next start begins an empty one"
        );
    }
    true
}

/// [`at_save`] with this run's flag.
pub(super) fn at_save_now(dir: &Path, size: impl FnOnce() -> u64) -> bool {
    at_save(dir, cap(), &PAST, size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cap_is_read_in_mb_and_zero_is_none() {
        assert_eq!(parse(None), None);
        assert_eq!(parse(Some("0")), None);
        assert_eq!(parse(Some("x")), None);
        assert_eq!(parse(Some(" 2048 ")), Some(2048 << 20));
    }

    #[test]
    fn a_save_past_the_cap_writes_nothing_and_marks_a_fresh_start() {
        let dir = tempfile::tempdir().unwrap();
        let past = AtomicBool::new(false);
        let asked = std::cell::Cell::new(false);
        assert!(!at_save(dir.path(), None, &past, || {
            asked.set(true);
            u64::MAX
        }));
        assert!(!asked.get(), "no cap: the size is not even asked");
        assert!(!at_save(dir.path(), Some(100), &past, || 100));
        assert!(!dir.path().join(FRESH_FILE).exists());
        assert!(at_save(dir.path(), Some(100), &past, || 101));
        assert!(past.load(Ordering::Relaxed));
        assert!(dir.path().join(FRESH_FILE).exists());
    }

    #[test]
    fn the_library_is_removed_at_open_when_past_the_cap_or_marked() {
        let dir = tempfile::tempdir().unwrap();
        let files = ["host-pipelines.bin", "host-pipelines.next"];
        std::fs::write(dir.path().join(files[0]), [0u8; 64]).unwrap();
        assert!(!at_open(dir.path(), &files, 64));
        assert!(dir.path().join(files[0]).exists());

        std::fs::write(dir.path().join(files[1]), [0u8; 65]).unwrap();
        assert!(at_open(dir.path(), &files, 64));
        assert!(!dir.path().join(files[0]).exists() && !dir.path().join(files[1]).exists());

        std::fs::write(dir.path().join(files[0]), [0u8; 8]).unwrap();
        std::fs::write(dir.path().join(FRESH_FILE), b"").unwrap();
        assert!(at_open(dir.path(), &files, 64));
        assert!(!dir.path().join(files[0]).exists());
        assert!(!dir.path().join(FRESH_FILE).exists());
        assert!(!at_open(dir.path(), &files, 64));
    }
}
