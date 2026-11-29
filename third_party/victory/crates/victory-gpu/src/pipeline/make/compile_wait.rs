//! `VICTORY_PIPELINE_COMPILE_NO_WAIT=<grace ms>` (live, off by default): in
//! the world, a draw stops waiting for its pipeline once the build has gone
//! past the translations on disk and the pipeline library, to a fresh
//! translation or the driver's compiler ([`compile_begins`]). Its draws are
//! dropped until a worker has made it, as they are past the frame budget.
//! Passes over the screen and dispatches still wait `<grace ms>` (`=1`: 50)
//! into the compile, which a pipeline the driver keeps in its own cache on
//! disk comes within; a compile of its own does not, and the frame goes on
//! without it. Both kinds go to the front of the workers' queue at their
//! first ask, so a library load (about 11 ms) comes within the grace.
//!
//! The waits this cuts: while the run's loading allowance lasts
//! ([`super::frame_budget`]), a frame waits up to 4 s for a graphics
//! pipeline and 12 s for a compute one, and a pipeline is given up only
//! after the driver held it 3 s / 10 s ([`super::held_too_long`]); a
//! translation takes up to 0.4 s and a driver compile up to seconds.
//! `VICTORY_PIPELINE_COMPUTE_WAIT` and `VICTORY_SCREEN_PIPELINE_WAIT` add up
//! to 1 s / 10 s more. Before the world's first frame (boot, loading screen:
//! the passes that unpack a world's models run once then) and for scene
//! inputs (`VICTORY_SCENE_INPUT`: bakes, the face network) the waits stay as
//! they were.
//!
//! Risk: a pass whose pipeline is compiled goes missing for the frames the
//! compile takes (pop-in, a one-frame hole); a compute pass the title runs
//! once is lost if its pipeline is compiled then.
//!
//! Lines: `compile no-wait: draws stopped waiting` per presented frame with
//! any (at most [`LINES_MOST`]).
//!
//! Source: trustno1-coder/VIctory-NVIDIA PR #2580 (Kajcsi), rebuilt on this
//! tree's workers and frame budgets (RTX 4090 there: longest frame
//! 10.5 s -> 186 ms, frames over 1 s 13 -> 0 in a 13 min drive).

use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::Pending;

/// `=1`: the grace of passes over the screen and dispatches.
const GRACE_DEFAULT_MS: u64 = 50;
/// The longest grace, whatever is asked.
const GRACE_MOST_MS: u64 = 1_000;
/// Lines logged at most.
const LINES_MOST: u64 = 4_096;

/// The grace the switch's value asks for; `None`: off.
fn parse(value: Option<&str>) -> Option<Duration> {
    let ms = value?.trim().parse::<u64>().ok()?;
    match ms {
        0 => None,
        1 => Some(Duration::from_millis(GRACE_DEFAULT_MS)),
        ms => Some(Duration::from_millis(ms.min(GRACE_MOST_MS))),
    }
}

#[cfg(test)]
thread_local! {
    /// A test's own switch and world, on its thread alone.
    static TEST_ON: Cell<Option<(Option<Duration>, bool)>> = const { Cell::new(None) };
}

/// The switch's grace (live); `None`: off.
fn grace() -> Option<Duration> {
    #[cfg(test)]
    if let Some((grace, _)) = TEST_ON.get() {
        return grace;
    }
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::new("VICTORY_PIPELINE_COMPILE_NO_WAIT", |v| {
            // Plus one: 0 off.
            parse(v).map_or(0, |g| g.as_millis() as u64 + 1)
        });
    static LOGGED: AtomicU64 = AtomicU64::new(0);
    let bits = ON.get();
    if LOGGED.swap(bits, Ordering::Relaxed) != bits && bits != 0 {
        tracing::info!(
            grace_ms = bits - 1,
            "VICTORY_PIPELINE_COMPILE_NO_WAIT: in the world, draws stop waiting for a pipeline being compiled; passes over the screen and dispatches wait the grace into it"
        );
    }
    bits.checked_sub(1).map(Duration::from_millis)
}

fn in_world() -> bool {
    #[cfg(test)]
    if let Some((_, world)) = TEST_ON.get() {
        return world;
    }
    crate::load_rate::in_world()
}

/// How long a wait for `p` may go on into its compile: `None` waits as
/// before (off, before the world, a scene input); zero for a draw; the
/// grace for a pass over the screen or a dispatch.
pub(super) fn grace_for(p: &Pending) -> Option<Duration> {
    if p.scene_input {
        return None;
    }
    let grace = grace()?;
    if !in_world() {
        return None;
    }
    Some(if p.screen || p.computes() {
        grace
    } else {
        Duration::ZERO
    })
}

thread_local! {
    /// The pending pipeline this thread is making ([`Building`]).
    static BUILDING: Cell<*const Pending> = const { Cell::new(std::ptr::null()) };
}

/// Marks this thread as making a pipeline until dropped (a panicking build
/// too), for [`compile_begins`].
pub(super) struct Building(*const Pending);

impl Building {
    pub(super) fn begin(p: &Pending) -> Building {
        Building(BUILDING.replace(p))
    }
}

impl Drop for Building {
    fn drop(&mut self) {
        BUILDING.set(self.0);
    }
}

/// The pipeline this thread makes goes past the library to the driver's
/// compiler, or translates a shader afresh: its waiters are woken, and
/// [`left`] counts its grace from now. Nothing when this thread makes no
/// pending pipeline (warm-ups, translate-ahead).
pub(crate) fn compile_begins() {
    let p = BUILDING.get();
    if p.is_null() {
        return;
    }
    // SAFETY: set by `Building::begin` on this thread for the time of a
    // build of the pending pipeline, which its caller borrows meanwhile.
    let p = unsafe { &*p };
    p.compile_at.store(crate::host::now_ms(), Ordering::SeqCst);
    if !p.compiling.swap(true, Ordering::SeqCst) {
        // Under the lock the waiters test `compiling` under: none misses it.
        let (lock, done) = &p.completion;
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        done.notify_all();
    }
}

/// What is left of `grace` into `p`'s compile; `None` while it does not
/// compile (call with `p`'s completion lock held, see [`compile_begins`]).
pub(super) fn left(p: &Pending, grace: Duration) -> Option<Duration> {
    if !p.compiling.load(Ordering::SeqCst) {
        return None;
    }
    let since = crate::host::now_ms().saturating_sub(p.compile_at.load(Ordering::SeqCst));
    Some(grace.saturating_sub(Duration::from_millis(since)))
}

/// `rest` of a wait for `p`, cut to what is left of `grace` into its
/// compile.
pub(super) fn cut(p: &Pending, grace: Option<Duration>, rest: Duration) -> Duration {
    match grace.and_then(|g| left(p, g)) {
        Some(left) => rest.min(left),
        None => rest,
    }
}

/// Whether a wait for `p` with `grace` is over before it begins.
pub(super) fn over(p: &Pending, grace: Option<Duration>) -> bool {
    grace.and_then(|g| left(p, g)).is_some_and(|l| l.is_zero())
}

/// Draws (graphics, passes over the screen, dispatches) whose wait the
/// compile ended since the last present, and in the run.
static STOPPED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static STOPPED_RUN: AtomicU64 = AtomicU64::new(0);
static LINES: AtomicU64 = AtomicU64::new(0);

/// After a wait for `p` with `grace`: counted if the compile ended it.
pub(super) fn after_wait(p: &Pending, grace: Option<Duration>) {
    if grace.is_none() || p.made.get().is_some() || !p.compiling.load(Ordering::Relaxed) {
        return;
    }
    let kind = if p.computes() {
        2
    } else if p.screen {
        1
    } else {
        0
    };
    STOPPED[kind].fetch_add(1, Ordering::Relaxed);
    STOPPED_RUN.fetch_add(1, Ordering::Relaxed);
}

/// At a first ask of `p` not made yet: a pass over the screen or a
/// compute pipeline goes to the front of the workers' queue while the
/// switch is on, so it is made within its grace when the library has it.
pub(super) fn first_ask(p: &Arc<Pending>) {
    if grace_for(p).is_some_and(|g| !g.is_zero()) {
        super::compute_wait::to_front(p);
    }
}

/// At present `frame`: one line for a frame in which the compile ended
/// waits.
pub(super) fn presented(frame: u64) {
    let [draws, screen, dispatches] = STOPPED.each_ref().map(|s| s.swap(0, Ordering::Relaxed));
    if draws + screen + dispatches == 0 || LINES.fetch_add(1, Ordering::Relaxed) >= LINES_MOST {
        return;
    }
    tracing::info!(
        frame,
        draws,
        screen,
        dispatches,
        run = STOPPED_RUN.load(Ordering::Relaxed),
        pipelines_waiting = super::waiting(),
        "compile no-wait: draws stopped waiting for pipelines being compiled (VICTORY_PIPELINE_COMPILE_NO_WAIT)"
    );
}

#[cfg(test)]
mod tests {
    use super::super::{GraphicsState, TEST_BUDGET, wait};
    use super::*;
    use std::time::Instant;
    use windows::Win32::Graphics::Direct3D12::D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn screen_pass() -> Arc<Pending> {
        let mut state = GraphicsState::default();
        state.topology = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
        let p = Arc::new(Pending::new(Vec::new(), Some(Box::new(state))));
        assert!(p.screen);
        p
    }

    #[test]
    fn the_switch_parses_with_its_bounds() {
        assert_eq!(parse(None), None);
        assert_eq!(parse(Some("0")), None);
        assert_eq!(parse(Some("x")), None);
        assert_eq!(parse(Some("1")), Some(ms(GRACE_DEFAULT_MS)));
        assert_eq!(parse(Some(" 120 ")), Some(ms(120)));
        assert_eq!(parse(Some("90000")), Some(ms(GRACE_MOST_MS)));
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live(
            "VICTORY_PIPELINE_COMPILE_NO_WAIT",
            "1",
            grace,
            None,
            Some(ms(GRACE_DEFAULT_MS)),
        );
    }

    /// Off, before the world and for scene inputs a wait is as before; in
    /// the world a draw gets no grace, a pass over the screen and a
    /// dispatch the switch's.
    #[test]
    fn the_grace_by_kind_and_time() {
        let draw = Pending::new(Vec::new(), None);
        let mut state = GraphicsState::default();
        state.topology = windows::Win32::Graphics::Direct3D12::D3D12_PRIMITIVE_TOPOLOGY_TYPE_LINE;
        let lines = Pending::new(Vec::new(), Some(Box::new(state)));
        let screen = screen_pass();
        let mut scene = Pending::new(Vec::new(), Some(Box::new(GraphicsState::default())));
        scene.scene_input = true;
        TEST_ON.set(Some((None, true)));
        assert_eq!(grace_for(&screen), None, "off");
        TEST_ON.set(Some((Some(ms(50)), false)));
        assert_eq!(grace_for(&screen), None, "before the world");
        TEST_ON.set(Some((Some(ms(50)), true)));
        assert_eq!(grace_for(&lines), Some(Duration::ZERO), "a draw");
        assert_eq!(grace_for(&screen), Some(ms(50)));
        assert_eq!(grace_for(&scene), None, "a scene input");
        // (No shaders is no compute pipeline: `computes` wants one stage.)
        assert_eq!(grace_for(&draw), Some(Duration::ZERO));
        TEST_ON.set(None);
    }

    /// A draw waits while its pipeline is translated or loaded and stops
    /// waiting when the compile begins; a later draw does not wait for it.
    /// The compile still completes the pipeline, and the build's thread
    /// forgets it.
    #[test]
    fn a_draw_stops_waiting_when_the_compile_begins() {
        TEST_ON.set(Some((Some(ms(50)), true)));
        TEST_BUDGET.set(Some(Duration::from_secs(10)));
        let p = Arc::new(Pending::new(Vec::new(), None));
        let (go, compile) = std::sync::mpsc::channel::<()>();
        let (finish, finished) = std::sync::mpsc::channel::<()>();
        let builder = {
            let p = p.clone();
            std::thread::spawn(move || {
                p.make_with(|| {
                    compile.recv().unwrap();
                    compile_begins();
                    finished.recv().unwrap();
                    None
                });
                BUILDING.get().is_null()
            })
        };
        let waiter = {
            let p = p.clone();
            std::thread::spawn(move || {
                TEST_ON.set(Some((Some(ms(50)), true)));
                TEST_BUDGET.set(Some(Duration::from_secs(10)));
                let began = Instant::now();
                wait(&p, u64::MAX - 101);
                began.elapsed()
            })
        };
        std::thread::sleep(ms(100));
        assert!(
            !waiter.is_finished(),
            "the draw waits while the pipeline is not compiling"
        );
        go.send(()).unwrap();
        let waited = waiter.join().unwrap();
        assert!(
            waited < Duration::from_secs(5),
            "woken by the compile, not by the budget ({waited:?})"
        );
        assert!(p.made.get().is_none(), "the compile is still running");
        let again = Instant::now();
        wait(&p, u64::MAX - 102);
        assert!(
            again.elapsed() < ms(100),
            "a later draw does not wait for the compile"
        );
        finish.send(()).unwrap();
        assert!(builder.join().unwrap(), "the build's thread forgot it");
        assert!(matches!(p.made.get(), Some(None)), "made all the same");
        TEST_ON.set(None);
        TEST_BUDGET.set(None);
    }

    /// A pass over the screen waits the grace into a compile, not for the
    /// compile; a later one has no grace of its own.
    #[test]
    fn a_screen_pass_waits_its_grace_into_the_compile() {
        TEST_ON.set(Some((Some(ms(50)), true)));
        TEST_BUDGET.set(Some(Duration::from_secs(10)));
        let p = screen_pass();
        let (finish, finished) = std::sync::mpsc::channel::<()>();
        let (begun, began) = std::sync::mpsc::channel::<()>();
        let builder = {
            let p = p.clone();
            std::thread::spawn(move || {
                p.make_with(|| {
                    compile_begins();
                    begun.send(()).unwrap();
                    finished.recv().unwrap();
                    None
                })
            })
        };
        began.recv().unwrap();
        let at = Instant::now();
        wait(&p, u64::MAX - 201);
        let waited = at.elapsed();
        assert!(
            waited < Duration::from_secs(1),
            "the grace, not the compile ({waited:?})"
        );
        assert!(p.made.get().is_none(), "the compile is still running");
        std::thread::sleep(ms(60));
        let at = Instant::now();
        wait(&p, u64::MAX - 202);
        assert!(
            at.elapsed() < ms(40),
            "a later wait has no grace of its own"
        );
        finish.send(()).unwrap();
        builder.join().unwrap();
        assert!(matches!(p.made.get(), Some(None)), "made all the same");
        TEST_ON.set(None);
        TEST_BUDGET.set(None);
    }

    /// Off, a draw waits through the compile as before.
    #[test]
    fn off_a_draw_waits_through_the_compile() {
        TEST_ON.set(Some((None, true)));
        TEST_BUDGET.set(Some(Duration::from_secs(10)));
        let p = Arc::new(Pending::new(Vec::new(), None));
        let builder = {
            let p = p.clone();
            std::thread::spawn(move || {
                p.make_with(|| {
                    compile_begins();
                    std::thread::sleep(ms(150));
                    None
                })
            })
        };
        while !p.compiling.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }
        wait(&p, u64::MAX - 301);
        assert!(p.made.get().is_some(), "waited until it was made");
        builder.join().unwrap();
        TEST_ON.set(None);
        TEST_BUDGET.set(None);
    }

    /// Outside a build, `compile_begins` touches nothing.
    #[test]
    fn compile_begins_outside_a_build_is_nothing() {
        compile_begins();
        assert!(BUILDING.get().is_null());
    }
}
