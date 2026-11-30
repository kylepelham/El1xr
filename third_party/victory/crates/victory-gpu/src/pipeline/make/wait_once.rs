//! `VICTORY_PIPELINE_WAIT_ONCE=1` (live, off by default): in the world, a frame waits for a
//! pipeline being made at most once per run. A wait that ends with the pipeline still not made
//! marks it; later frames draw without it until it is made, instead of spending their own wait
//! budget on it again (25 ms graphics, 200 ms compute a frame: a slow compute pipeline bound
//! every frame cost up to 200 ms a frame until made). Scene inputs and the head blend-shape map
//! keep their waits, and before the world's first frame nothing changes.
//!
//! Source: trustno1-coder/VIctory-NVIDIA #3819 (Remag501) and #3788 (Lyrnc): the map-open freeze
//! on 5070 Ti/5090, a pipeline waited for every frame. Rebuilt on our per-frame budgets.
//!
//! Lines: `pipeline wait once: ...` per presented frame with skipped waits (at most
//! [`LINES_MOST`]).

use std::sync::atomic::{AtomicU64, Ordering};

use super::Pending;

const LINES_MOST: u64 = 2_048;

#[cfg(test)]
thread_local! {
    static TEST_ON: std::cell::Cell<Option<(bool, bool)>> = const { std::cell::Cell::new(None) };
}

fn on() -> bool {
    #[cfg(test)]
    if let Some((on, _)) = TEST_ON.get() {
        return on;
    }
    static ON: victory_core::settings::Live = victory_core::settings::Live::new(
        "VICTORY_PIPELINE_WAIT_ONCE",
        |v| u64::from(v.is_some_and(|v| v.trim() == "1")),
    );
    ON.get_bool()
}

fn in_world() -> bool {
    #[cfg(test)]
    if let Some((_, world)) = TEST_ON.get() {
        return world;
    }
    crate::load_rate::in_world()
}

fn applies(p: &Pending) -> bool {
    !p.scene_input && !p.head_map && on() && in_world()
}

static SKIPPED: AtomicU64 = AtomicU64::new(0);
static SKIPPED_RUN: AtomicU64 = AtomicU64::new(0);
static MARKED_RUN: AtomicU64 = AtomicU64::new(0);
static LINES: AtomicU64 = AtomicU64::new(0);

/// Whether a wait for `p` is skipped: one before it ended without it.
pub(super) fn skip(p: &Pending) -> bool {
    if !p.waited_out.load(Ordering::Relaxed) || p.made.get().is_some() || !applies(p) {
        return false;
    }
    SKIPPED.fetch_add(1, Ordering::Relaxed);
    SKIPPED_RUN.fetch_add(1, Ordering::Relaxed);
    true
}

/// After a wait for `p` that waited: marked if it ended with `p` not made.
pub(super) fn after(p: &Pending) {
    if p.made.get().is_none() && applies(p) && !p.waited_out.swap(true, Ordering::Relaxed) {
        MARKED_RUN.fetch_add(1, Ordering::Relaxed);
    }
}

/// At present `frame`: one line for a frame with skipped waits.
pub(super) fn presented(frame: u64) {
    let skipped = SKIPPED.swap(0, Ordering::Relaxed);
    if skipped == 0 || LINES.fetch_add(1, Ordering::Relaxed) >= LINES_MOST {
        return;
    }
    tracing::info!(
        frame,
        skipped,
        run = SKIPPED_RUN.load(Ordering::Relaxed),
        pipelines_marked = MARKED_RUN.load(Ordering::Relaxed),
        "pipeline wait once: waits skipped for pipelines a frame already waited for (VICTORY_PIPELINE_WAIT_ONCE)"
    );
}

#[cfg(test)]
mod tests {
    use super::super::{TEST_BUDGET, wait};
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_PIPELINE_WAIT_ONCE", "1", on, false, true);
    }

    /// A wait that ends without the pipeline marks it; later waits are skipped while the switch
    /// is on, in the world, and the pipeline is not made; never for scene inputs.
    #[test]
    fn a_pipeline_is_waited_for_once() {
        TEST_ON.set(Some((true, true)));
        let p = Pending::new(Vec::new(), None);
        assert!(!skip(&p), "not waited for yet");
        after(&p);
        assert!(skip(&p), "waited for once: skipped");
        TEST_ON.set(Some((false, true)));
        assert!(!skip(&p), "off: waited for again");
        TEST_ON.set(Some((true, false)));
        assert!(!skip(&p), "before the world: waited for again");
        TEST_ON.set(Some((true, true)));
        let _ = p.made.set(None);
        assert!(!skip(&p), "made: nothing to skip");
        let mut scene = Pending::new(Vec::new(), None);
        scene.scene_input = true;
        after(&scene);
        assert!(!skip(&scene), "a scene input keeps its waits");
        TEST_ON.set(Some((true, false)));
        let q = Pending::new(Vec::new(), None);
        after(&q);
        TEST_ON.set(Some((true, true)));
        assert!(!skip(&q), "a wait before the world does not mark");
        TEST_ON.set(None);
    }

    /// The real wait: skipped once marked (no time taken).
    #[test]
    fn a_marked_pipeline_is_not_waited_for() {
        TEST_ON.set(Some((true, true)));
        TEST_BUDGET.set(Some(Duration::from_secs(5)));
        let p = Pending::new(Vec::new(), None);
        after(&p);
        let at = Instant::now();
        wait(&p, u64::MAX - 711);
        assert!(at.elapsed() < Duration::from_millis(100));
        TEST_BUDGET.set(None);
        TEST_ON.set(None);
    }
}
