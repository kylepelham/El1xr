//! `VICTORY_PIPELINE_COMPILE_NO_WAIT=<grace ms>` (live, off by default): in
//! the world, a draw stops waiting for its pipeline once the build has gone
//! past the translations on disk and the pipeline library, to a fresh
//! translation (its own or another thread's) or the driver's compiler
//! ([`compile_begins`]). Its draws are dropped until a worker has made it,
//! as they are past the frame budget. Passes over the screen and
//! dispatches still wait `<grace ms>` (`=1`: 50) into the compile, which a
//! pipeline the driver keeps in its own cache on disk comes within; a
//! compile of its own does not, and the frame goes on without it. A
//! pipeline goes to the front of the workers' queue at its first ask, and
//! a draw waits at most the grace for a worker to take it (all workers
//! busy translating at world entry: 1716 pipelines queued in our first
//! run), so a library load (about 11 ms) comes within the waits. And in
//! the world a frame waits for pipelines no longer than its gameplay budget
//! (`VICTORY_PIPELINE_WAIT_MS`, 25 ms graphics / 200 ms compute), without
//! the run's loading allowance (up to 4 s / 12 s a frame for 120 s).
//!
//! The waits this cuts: while the run's loading allowance lasts
//! ([`super::frame_budget`]), a frame waits up to 4 s for a graphics
//! pipeline and 12 s for a compute one, and a pipeline is given up only
//! after the driver held it 3 s / 10 s ([`super::held_too_long`]); a
//! translation takes up to 0.4 s and a driver compile up to seconds.
//! `VICTORY_PIPELINE_COMPUTE_WAIT` and `VICTORY_SCREEN_PIPELINE_WAIT` add up
//! to 1 s / 10 s more. Before the world's first frame (boot, loading screen:
//! the passes that unpack a world's models run once then) and for scene
//! inputs (`VICTORY_SCENE_INPUT`: bakes, the face network) and the head
//! blend-shape map (dispatched once; dropped, the player has no face) the
//! waits stay as they were; the switch makes the head map a scene input as
//! `VICTORY_HEAD_MAP_WAIT=1` does (queued at its creation at the front of
//! the workers' queue; its first dispatch waits up to 3 s): with a cold
//! cache its dispatch came 48 frames into the world with the pipeline not
//! made, and the player had no face.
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
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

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
    /// A test's own `VICTORY_PIPELINE_TAKEN_CAP`, on its thread alone.
    static TEST_TAKEN: Cell<Option<bool>> = const { Cell::new(None) };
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

/// Whether the switch is on (the head blend-shape map is then made from
/// its creation as with `VICTORY_HEAD_MAP_WAIT=1`, `super::head_map`).
pub(super) fn on() -> bool {
    grace().is_some()
}

fn in_world() -> bool {
    #[cfg(test)]
    if let Some((_, world)) = TEST_ON.get() {
        return world;
    }
    crate::load_rate::in_world()
}

/// How long a wait for a pipeline may go on: into its compile, and while
/// it is still queued for the workers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Grace {
    compile: Duration,
    queued: Duration,
}

/// The graces of a wait for `p`: `None` waits as before (off, before the
/// world, a scene input, the head blend-shape map). Into a compile: none
/// for a draw, the switch's for a pass over the screen or a dispatch. In
/// the queue: the switch's.
pub(super) fn grace_for(p: &Pending) -> Option<Grace> {
    // The head map is dispatched once: dropped, the player has no face
    // (cold cache, switch on: `made=false` at its first dispatch).
    if p.scene_input || p.head_map {
        return None;
    }
    let grace = grace()?;
    if !in_world() || over_backlog(super::waiting()) {
        return None;
    }
    let compile = if p.screen || p.computes() { grace } else { Duration::ZERO };
    Some(Grace { compile, queued: grace })
}

/// `VICTORY_PIPELINE_COMPILE_NO_WAIT_BACKLOG=<n>` (live, 0 off): with more than `n` pipelines
/// waiting to be made, waits are as without the switch. A cold cache at a teleport into a new
/// area queues about 1,100 pipelines: dropped draws then left the prison's walls and the
/// player's clothes out for over 25 s (`20261129T234143216-hitchfree`, 1,155 -> 240 waiting
/// in 53 s), where waiting stalled 12 s a frame but drained 1,112 -> 631 in one.
fn backlog() -> u64 {
    #[cfg(test)]
    if let Some(n) = TEST_BACKLOG.get() {
        return n;
    }
    static N: victory_core::settings::Live =
        victory_core::settings::Live::new("VICTORY_PIPELINE_COMPILE_NO_WAIT_BACKLOG", |v| {
            v.and_then(|v| v.trim().parse().ok()).unwrap_or(0)
        });
    N.get()
}

fn over_backlog(waiting: u64) -> bool {
    let n = backlog();
    n > 0 && waiting > n
}

#[cfg(test)]
thread_local! {
    static TEST_BACKLOG: Cell<Option<u64>> = const { Cell::new(None) };
}

thread_local! {
    /// The pending pipeline this thread is making ([`Building`]).
    static BUILDING: Cell<*const Pending> = const { Cell::new(std::ptr::null()) };
    /// The shader this thread asks the translation of ([`Translating`]).
    static TRANSLATING: Cell<usize> = const { Cell::new(0) };
}

/// Shaders translated afresh now, by address: a build that finds one of
/// them not translated yet waits for that translation as for a compile.
static FRESH: Mutex<Vec<usize>> = Mutex::new(Vec::new());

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

/// This thread asks the translation of the shader at `shader`, not
/// translated yet, until dropped ([`translating`]).
pub(crate) struct Translating(usize);

/// The shader at `shader` is not translated yet and this thread is to
/// translate it or wait for its translation: if another thread translates
/// it afresh, the pipeline this thread makes waits for a compile.
pub(crate) fn translating(shader: usize) -> Option<Translating> {
    grace()?;
    if FRESH.lock().unwrap_or_else(|e| e.into_inner()).contains(&shader) {
        compile_begins();
    }
    Some(Translating(TRANSLATING.replace(shader)))
}

impl Drop for Translating {
    fn drop(&mut self) {
        let shader = TRANSLATING.replace(self.0);
        FRESH.lock().unwrap_or_else(|e| e.into_inner()).retain(|&s| s != shader);
    }
}

/// The shader this thread asks for is not in the translations on disk and
/// is translated afresh: a compile for the pipeline this thread makes and
/// for the builds that wait for it.
pub(crate) fn translation_fresh() {
    let shader = TRANSLATING.get();
    if shader != 0 {
        FRESH.lock().unwrap_or_else(|e| e.into_inner()).push(shader);
    }
    compile_begins();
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

/// Whether `p` waits in the workers' queue, not taken by one yet.
fn queued(p: &Pending) -> bool {
    p.begun.get().is_none() && matches!(p.queue_state.load(Ordering::Relaxed), super::EARLY | super::REQUESTED)
}

/// What is left of a wait for `p` that began at `started`: of the compile
/// grace into its compile, or of the queue grace while it is queued;
/// `None` otherwise (call with `p`'s completion lock held, see
/// [`compile_begins`]).
fn left(p: &Pending, grace: Grace, started: Instant) -> Option<Duration> {
    if p.compiling.load(Ordering::SeqCst) {
        let since = crate::host::now_ms().saturating_sub(p.compile_at.load(Ordering::SeqCst));
        return Some(grace.compile.saturating_sub(Duration::from_millis(since)));
    }
    if p.begun.get().is_some() && taken_capped() {
        return Some(grace.queued.saturating_sub(started.elapsed()));
    }
    queued(p).then(|| grace.queued.saturating_sub(started.elapsed()))
}

/// (hitchfree, speed audit round 5 #23) `VICTORY_PIPELINE_TAKEN_CAP=1`, Live, off unless set:
/// a wait for a pipeline a worker has taken but not yet sent to a compile (it reads the
/// library or the translations on disk) is cut to the in-world grace from the wait's start, as
/// in the queue. Without it, [`left`] has no grace for that window and [`cut`] grants the whole
/// rest: a dispatch waits up to its 200 ms budget, a draw 25 ms, when the build is slow before
/// [`compile_begins`] (the 225-445 ms pipeline-wait hitches). Scene inputs and the head map
/// have no grace (see [`grace_for`]) and wait as before.
fn taken_capped() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_TAKEN.get() {
        return on;
    }
    static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_PIPELINE_TAKEN_CAP");
    ON.get_bool()
}

/// `rest` of a wait for `p` that began at `started`, cut to what is left
/// of its grace.
pub(super) fn cut(p: &Pending, grace: Option<Grace>, rest: Duration, started: Instant) -> Duration {
    match grace.and_then(|g| left(p, g, started)) {
        // Woken while queued to see whether a worker took it.
        Some(left) if queued(p) => rest.min(left).min(Duration::from_millis(5)),
        Some(left) => rest.min(left),
        None => rest,
    }
}

/// Whether a wait for `p` is over before it begins (in a compile past its
/// grace).
pub(super) fn over(p: &Pending, grace: Option<Grace>) -> bool {
    grace.is_some_and(|g| p.compiling.load(Ordering::SeqCst) && left(p, g, Instant::now()).is_some_and(|l| l.is_zero()))
}

/// Draws (graphics, passes over the screen, dispatches) whose wait a
/// compile ended since the last present; those whose wait ended while
/// their pipeline was still queued; both in the run.
static STOPPED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static STOPPED_RUN: AtomicU64 = AtomicU64::new(0);
static LINES: AtomicU64 = AtomicU64::new(0);

/// After a wait for `p` with `grace`: counted if a grace ended it.
pub(super) fn after_wait(p: &Pending, grace: Option<Grace>) {
    if grace.is_none() || p.made.get().is_some() {
        return;
    }
    let kind = if p.compiling.load(Ordering::Relaxed) {
        if p.computes() {
            2
        } else if p.screen {
            1
        } else {
            0
        }
    } else if queued(p) {
        3
    } else {
        return;
    };
    STOPPED[kind].fetch_add(1, Ordering::Relaxed);
    STOPPED_RUN.fetch_add(1, Ordering::Relaxed);
}

/// At a first ask of `p` not made yet, while the switch is on: it goes to
/// the front of the workers' queue, so it is taken within its queue grace
/// and made within its compile grace when the library has it.
pub(super) fn first_ask(p: &Arc<Pending>) {
    if grace_for(p).is_some() {
        super::compute_wait::to_front(p);
    }
}

/// At present `frame`: one line for a frame in which a grace ended waits.
pub(super) fn presented(frame: u64) {
    let [draws, screen, dispatches, queued] = STOPPED.each_ref().map(|s| s.swap(0, Ordering::Relaxed));
    if draws + screen + dispatches + queued == 0 || LINES.fetch_add(1, Ordering::Relaxed) >= LINES_MOST {
        return;
    }
    tracing::info!(
        frame,
        draws,
        screen,
        dispatches,
        queued,
        run = STOPPED_RUN.load(Ordering::Relaxed),
        pipelines_waiting = super::waiting(),
        "compile no-wait: draws stopped waiting for pipelines being compiled or still queued (VICTORY_PIPELINE_COMPILE_NO_WAIT)"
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

    /// A dispatch whose pipeline a worker took but has not sent to a compile: the whole rest
    /// without the cap, the in-world grace from the wait's start with it; still queued, as
    /// before either way.
    #[test]
    fn a_taken_pipeline_waits_the_grace_with_the_cap() {
        TEST_ON.set(Some((Some(ms(50)), true)));
        let screen = screen_pass();
        let grace = grace_for(&screen);
        let started = Instant::now();
        TEST_TAKEN.set(Some(true));
        assert!(queued(&screen) || screen.begun.get().is_none());
        let _ = screen.begun.set(Instant::now());
        assert!(!queued(&screen) && !screen.compiling.load(Ordering::SeqCst));
        let capped = cut(&screen, grace, ms(200), started);
        assert!(capped <= ms(50) && capped > ms(0), "{capped:?}");
        TEST_TAKEN.set(Some(false));
        assert_eq!(cut(&screen, grace, ms(200), started), ms(200), "off: the whole rest");
        TEST_TAKEN.set(Some(true));
        let mut scene = Pending::new(Vec::new(), Some(Box::new(GraphicsState::default())));
        scene.scene_input = true;
        let _ = scene.begun.set(Instant::now());
        assert_eq!(cut(&scene, grace_for(&scene), ms(200), started), ms(200), "a scene input");
        TEST_TAKEN.set(None);
        TEST_ON.set(None);
    }

    #[test]
    fn the_taken_cap_is_live() {
        victory_core::settings::check_live("VICTORY_PIPELINE_TAKEN_CAP", "1", taken_capped, false, true);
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
        let draws = Some(Grace { compile: Duration::ZERO, queued: ms(50) });
        assert_eq!(grace_for(&lines), draws, "a draw");
        assert_eq!(grace_for(&screen), Some(Grace { compile: ms(50), queued: ms(50) }));
        assert_eq!(grace_for(&scene), None, "a scene input");
        let mut head = Pending::new(Vec::new(), None);
        head.head_map = true;
        assert_eq!(grace_for(&head), None, "the head blend-shape map");
        // (No shaders is no compute pipeline: `computes` wants one stage.)
        assert_eq!(grace_for(&draw), draws);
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

    /// A draw waits the queue grace for a pipeline no worker has taken,
    /// not the frame's budget.
    #[test]
    fn a_draw_waits_the_queue_grace_for_a_queued_pipeline() {
        TEST_ON.set(Some((Some(ms(50)), true)));
        TEST_BUDGET.set(Some(Duration::from_secs(10)));
        let p = Pending::new(Vec::new(), None);
        p.queue_state.store(super::super::REQUESTED, Ordering::Relaxed);
        let at = Instant::now();
        wait(&p, u64::MAX - 401);
        let waited = at.elapsed();
        assert!(waited >= ms(45) && waited < Duration::from_secs(2), "the grace ({waited:?})");
        TEST_ON.set(None);
        let p = Pending::new(Vec::new(), None);
        p.queue_state.store(super::super::REQUESTED, Ordering::Relaxed);
        TEST_BUDGET.set(Some(ms(300)));
        let at = Instant::now();
        wait(&p, u64::MAX - 402);
        assert!(at.elapsed() >= ms(290), "off: the budget");
        TEST_BUDGET.set(None);
    }

    /// A build that finds its shader translated afresh by another thread
    /// waits for it as for a compile: its draw stops waiting.
    #[test]
    fn a_translation_afresh_elsewhere_is_a_compile() {
        TEST_ON.set(Some((Some(ms(50)), true)));
        let shader = 0x5eed_usize;
        let (marked, was_marked) = std::sync::mpsc::channel::<()>();
        let (end, ended) = std::sync::mpsc::channel::<()>();
        let translator = std::thread::spawn(move || {
            TEST_ON.set(Some((Some(ms(50)), true)));
            let _t = translating(shader).expect("on");
            translation_fresh();
            marked.send(()).unwrap();
            ended.recv().unwrap();
        });
        was_marked.recv().unwrap();
        let p = Pending::new(Vec::new(), None);
        {
            let _b = Building::begin(&p);
            let _t = translating(shader).expect("on");
        }
        assert!(p.compiling.load(Ordering::SeqCst), "the build waits for a compile");
        end.send(()).unwrap();
        translator.join().unwrap();
        assert!(!FRESH.lock().unwrap().contains(&shader), "forgotten once translated");
        let q = Pending::new(Vec::new(), None);
        {
            let _b = Building::begin(&q);
            let _t = translating(shader);
        }
        assert!(!q.compiling.load(Ordering::SeqCst), "a shader not translated afresh is no compile");
        TEST_ON.set(None);
    }

    /// In the world a frame waits for a pipeline being made no longer than
    /// its gameplay budget: no loading allowance (4 s a frame off).
    #[test]
    fn in_the_world_no_loading_allowance() {
        TEST_ON.set(Some((Some(ms(50)), true)));
        TEST_BUDGET.set(Some(ms(30)));
        let p = Pending::new(Vec::new(), None);
        p.queue_state.store(super::super::MAKING, Ordering::Relaxed);
        let _ = p.begun.set(Instant::now());
        let at = Instant::now();
        wait(&p, u64::MAX - 501);
        let waited = at.elapsed();
        assert!(waited >= ms(25) && waited < Duration::from_secs(1), "the gameplay budget ({waited:?})");
        TEST_ON.set(None);
        TEST_BUDGET.set(None);
    }

    #[test]
    fn over_the_backlog_waits_are_as_before() {
        TEST_BACKLOG.set(Some(200));
        assert!(over_backlog(201));
        assert!(!over_backlog(200));
        TEST_BACKLOG.set(Some(0));
        assert!(!over_backlog(5000), "0: off");
        TEST_BACKLOG.set(None);
        victory_core::settings::check_live("VICTORY_PIPELINE_COMPILE_NO_WAIT_BACKLOG", "200", backlog, 0, 200);
    }

    /// Outside a build, `compile_begins` touches nothing.
    #[test]
    fn compile_begins_outside_a_build_is_nothing() {
        compile_begins();
        assert!(BUILDING.get().is_null());
    }
}
