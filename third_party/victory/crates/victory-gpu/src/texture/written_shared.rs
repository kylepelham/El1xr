//! (trustno1-coder/VIctory-NVIDIA #2226) `VICTORY_HOST_WRITTEN_SHARED=1`
//! (live, off by default): the lookups of the textures the host GPU wrote
//! (`super::host_wrote`, asked of texture reads on every recording thread)
//! share the set's lock with each other instead of taking it one at a time.
//! The set is behind a `RwLock`; off, every access takes it for writing,
//! one at a time as the `Mutex` it replaces. Writes (a copy or resolve
//! into a texture, a release) take it for writing either way.

use std::collections::HashSet;
use std::sync::{RwLock, RwLockWriteGuard};

/// Whether the switch is on.
pub(crate) fn on() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_HOST_WRITTEN_SHARED");
    ON.get_bool()
}

/// The textures the host GPU wrote by a copy or resolve.
pub(super) type Set = Option<HashSet<usize>>;

/// The set, for writing.
pub(super) fn write(set: &RwLock<Set>) -> RwLockWriteGuard<'_, Set> {
    set.write().unwrap_or_else(|e| e.into_inner())
}

/// `f` of the set: shared with other lookups with the switch on, alone
/// otherwise.
pub(super) fn read<R>(set: &RwLock<Set>, f: impl FnOnce(&Set) -> R) -> R {
    if on() {
        f(&set.read().unwrap_or_else(|e| e.into_inner()))
    } else {
        f(&write(set))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    /// Tests that set the switch run one at a time.
    static SWITCH: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn with_switch<R>(value: &str, f: impl FnOnce() -> R) -> R {
        let _one = SWITCH.lock().unwrap_or_else(|e| e.into_inner());
        if std::env::var_os("VICTORY_HOST_WRITTEN_SHARED").is_some() {
            return f();
        }
        victory_core::settings::set("VICTORY_HOST_WRITTEN_SHARED", value).unwrap();
        let out = f();
        victory_core::settings::set("VICTORY_HOST_WRITTEN_SHARED", "").unwrap();
        out
    }

    #[test]
    fn shared_is_live_and_defaults_off() {
        let _one = SWITCH.lock().unwrap_or_else(|e| e.into_inner());
        victory_core::settings::check_live("VICTORY_HOST_WRITTEN_SHARED", "1", on, false, true);
    }

    /// Whether a second lookup finishes while a first one is inside the set.
    fn second_lookup_finishes_during_first(set: &'static RwLock<Set>) -> bool {
        let (inside_tx, inside_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let (leave_tx, leave_rx) = mpsc::channel::<()>();
        let first = std::thread::spawn(move || {
            read(set, |_| {
                inside_tx.send(()).unwrap();
                let _ = leave_rx.recv_timeout(Duration::from_secs(5));
            });
        });
        inside_rx.recv().unwrap();
        let second = std::thread::spawn(move || {
            let seen = read(set, |s| s.as_ref().is_some_and(|s| s.contains(&7)));
            let _ = done_tx.send(seen);
        });
        let finished = done_rx.recv_timeout(Duration::from_millis(500));
        leave_tx.send(()).unwrap();
        first.join().unwrap();
        second.join().unwrap();
        assert!(
            finished.as_ref().map_or(true, |seen| *seen),
            "the lookup sees the texture"
        );
        finished.is_ok()
    }

    /// On, lookups go together; off, one waits for the other as with the
    /// `Mutex` (fails without the change: the second lookup blocks).
    #[test]
    fn lookups_share_the_lock_only_when_on() {
        static SET: RwLock<Set> = RwLock::new(None);
        write(&SET).get_or_insert_with(Default::default).insert(7);
        assert!(with_switch("1", || second_lookup_finishes_during_first(
            &SET
        )));
        assert!(!with_switch("", || second_lookup_finishes_during_first(
            &SET
        )));
    }

    /// Eight threads look up while one inserts and removes: every lookup of
    /// a texture never removed sees it, of one never inserted does not, and
    /// what was inserted last is there at the end. Prints the cost of a
    /// lookup off and on.
    #[test]
    fn stress_lookups_beside_writes() {
        static SET: RwLock<Set> = RwLock::new(None);
        const READERS: usize = 8;
        const LOOKUPS: usize = 20_000;
        write(&SET)
            .get_or_insert_with(Default::default)
            .extend(0..1024);
        let mut per_lookup = Vec::new();
        for value in ["", "1"] {
            let ns = with_switch(value, || {
                let start = Barrier::new(READERS + 1);
                let started = Instant::now();
                std::thread::scope(|s| {
                    s.spawn(|| {
                        start.wait();
                        for i in 0..LOOKUPS {
                            let key = 1_000_000 + (i % 64);
                            write(&SET).get_or_insert_with(Default::default).insert(key);
                            if i % 2 == 0 {
                                write(&SET)
                                    .get_or_insert_with(Default::default)
                                    .remove(&key);
                            }
                        }
                    });
                    for r in 0..READERS {
                        let start = &start;
                        s.spawn(move || {
                            start.wait();
                            for i in 0..LOOKUPS {
                                let kept = (i * 31 + r) % 1024;
                                assert!(read(&SET, |s| s
                                    .as_ref()
                                    .is_some_and(|s| s.contains(&kept))));
                                assert!(!read(&SET, |s| s
                                    .as_ref()
                                    .is_some_and(|s| s.contains(&(2_000_000 + i)))));
                            }
                        });
                    }
                });
                started.elapsed().as_nanos() as f64 / (READERS * LOOKUPS * 2) as f64
            });
            per_lookup.push(ns);
        }
        let set = write(&SET);
        let set = set.as_ref().unwrap();
        assert!((0..1024).all(|k| set.contains(&k)));
        // The last pass's odd keys were inserted and kept.
        assert!((1..64).step_by(2).all(|k| set.contains(&(1_000_000 + k))));
        eprintln!(
            "host_written lookups beside writes: {:.0} ns off, {:.0} ns on",
            per_lookup[0], per_lookup[1]
        );
    }
}
