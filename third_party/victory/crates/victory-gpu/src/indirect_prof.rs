//! (tablereuse, #434) `VICTORY_INDIRECT_PROF=1` (Live; diag, off by default): where the title
//! threads' indirect executions (`list::execute_indirect`) spend their time. Another project
//! measured 27.9 us a call, 187 ms a frame summed over threads, nearly as much as descriptor
//! tables; part of that is the bind every draw makes (counted in `binding draws and
//! dispatches`), the rest is ours to find: argument and count lookups, clamps, passes of ours.
//!
//! One line a second: `indirect executions per frame (VICTORY_INDIRECT_PROF=1): ...` with calls
//! and ms over all threads, of them binding (the same laps as the bind line, taken on this
//! thread during the call) and the rest; then per kind (draw, indexed draw, dispatch, mesh,
//! other) calls, ms and the rest's microseconds a call.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_INDIRECT_PROF");

/// Whether indirect executions are timed (`VICTORY_INDIRECT_PROF`).
#[inline]
pub(crate) fn on() -> bool {
    ON.get_bool()
}

thread_local! {
    /// Nanoseconds this thread spent binding (`draw::BindLap` part 0), since it began.
    static BIND_NS: Cell<u64> = const { Cell::new(0) };
}

/// Kinds counted apart: draw, indexed draw, dispatch, mesh, other.
const KINDS: usize = 5;
/// Per kind: calls, ns, of them binding ns.
static COUNTS: [[AtomicU64; 3]; KINDS] = [const { [const { AtomicU64::new(0) }; 3] }; KINDS];

fn slot(kind: u32) -> usize {
    match kind {
        0 => 0,
        1 => 1,
        2 | 105 => 2,
        10 => 3,
        _ => 4,
    }
}

/// A bind on this thread took `ns` (from `draw::BindLap`).
#[inline]
pub(crate) fn bound(ns: u64) {
    BIND_NS.set(BIND_NS.get().wrapping_add(ns));
}

/// Timing of one indirect execution; counted when dropped.
pub(crate) struct Lap {
    kind: u32,
    began: std::time::Instant,
    bind_before: u64,
}

impl Lap {
    /// Starts timing an execution of signature kind `kind` (None with the switch off).
    #[inline]
    pub(crate) fn start(kind: u32) -> Option<Lap> {
        on().then(|| Lap {
            kind,
            began: std::time::Instant::now(),
            bind_before: BIND_NS.get(),
        })
    }
}

impl Drop for Lap {
    fn drop(&mut self) {
        let ns = self.began.elapsed().as_nanos() as u64;
        let bind = BIND_NS.get().wrapping_sub(self.bind_before).min(ns);
        let c = &COUNTS[slot(self.kind)];
        c[0].fetch_add(1, Relaxed);
        c[1].fetch_add(ns, Relaxed);
        c[2].fetch_add(bind, Relaxed);
    }
}

fn text(c: &[[u64; 3]; KINDS], frames: f64) -> String {
    let ms = |ns: u64| ns as f64 / 1e6 / frames;
    let (calls, ns, bind) = c
        .iter()
        .fold((0, 0, 0), |a, k| (a.0 + k[0], a.1 + k[1], a.2 + k[2]));
    let names = ["draw", "indexed", "dispatch", "mesh", "other"];
    let kinds: Vec<String> = names
        .iter()
        .zip(c)
        .filter(|(_, k)| k[0] > 0)
        .map(|(name, k)| {
            format!(
                "{name} {:.0} calls {:.1} ms (rest {:.1} us a call)",
                k[0] as f64 / frames,
                ms(k[1]),
                (k[1] - k[2]) as f64 / 1e3 / k[0] as f64
            )
        })
        .collect();
    format!(
        "{:.0} calls {:.1} ms (all threads), of them binding {:.1} ms, the rest {:.1} ms ({:.1} us a call); {}",
        calls as f64 / frames,
        ms(ns),
        ms(bind),
        ms(ns - bind),
        if calls > 0 {
            (ns - bind) as f64 / 1e3 / calls as f64
        } else {
            0.0
        },
        kinds.join(", ")
    )
}

/// With the frame line (`draw::bind_split_line`).
pub(crate) fn line(frames: f64) {
    let c: [[u64; 3]; KINDS] =
        std::array::from_fn(|k| std::array::from_fn(|i| COUNTS[k][i].swap(0, Relaxed)));
    if frames <= 0.0 || c.iter().all(|k| k[0] == 0) {
        return;
    }
    tracing::info!(
        "indirect executions per frame (VICTORY_INDIRECT_PROF=1): {}",
        text(&c, frames)
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_live_and_off_by_default() {
        victory_core::settings::check_live("VICTORY_INDIRECT_PROF", "1", on, false, true);
    }

    #[test]
    fn binding_inside_a_call_is_told_from_the_rest() {
        let before = BIND_NS.get();
        bound(700);
        assert_eq!(BIND_NS.get() - before, 700);
        let mut c = [[0u64; 3]; KINDS];
        c[2] = [10, 50_000, 20_000];
        c[3] = [2, 8_000, 0];
        let t = text(&c, 1.0);
        assert!(t.starts_with("12 calls 0.1 ms (all threads), of them binding 0.0 ms, the rest 0.0 ms (3.2 us a call)"), "{t}");
        assert!(t.contains("dispatch 10 calls 0.1 ms (rest 3.0 us a call), mesh 2 calls 0.0 ms (rest 4.0 us a call)"), "{t}");
        assert!(!t.contains("draw 0"));
    }

    #[test]
    fn kinds_go_to_their_slots() {
        assert_eq!([0, 1, 2, 105, 10, 7].map(slot), [0, 1, 2, 2, 3, 4]);
    }
}
