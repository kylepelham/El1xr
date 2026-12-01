//! (hotswap #457) `VICTORY_HOT_SHADERS` (read at start, off by default): translator switches
//! that change while the title runs (`dev.py ask --set`, the menu, a schedule). `1`: every
//! switch of [`HOT`]; a comma list: those of them it names.
//!
//! A change ([`changed`], a settings hook) bumps the translation generation and sets the values
//! translations take from then on (`victory_shader::hot::Overlay`, part of the shader cache key,
//! so each variant is cached apart). The first draw or dispatch of a pipeline after it queues the
//! pipeline's variant for those values on the hot threads (idle priority): its shaders
//! translated again under the overlay (a cache hit once made), compared with the launch
//! translation, and a host pipeline made only where the code differs. Until the variant is
//! made, draws keep the pipeline they used before (the launch one or an earlier variant): none
//! waits, none is dropped, none gets a pipeline half made. Once made it is swapped in at the next
//! draw that asks for the pipeline (a draw boundary). Every variant stays, so going back to
//! earlier values swaps at once.
//!
//! A variant whose bindings differ from the launch translation is refused (the pipeline stays
//! as launched, logged): draws bind by the launch translation. Draws under a sample mask
//! (`host_pipeline_masked`) keep the launch form.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};

use victory_shader::hot::Overlay;

use crate::pipeline::Shader;
use crate::pipeline::host::HostPipeline;
use crate::pipeline::make::{self, Pending};

/// The translator switches that can be made hot: read only while translating (and for the
/// cache key), never at a draw, and changing the code a shader runs, not what it binds.
pub(crate) const HOT: &[&str] = &[
    "VICTORY_DIV_INF_ZERO",
    "VICTORY_F16_FMA_ONCE",
    "VICTORY_F16_ROUND_MODE",
    "VICTORY_SELECT_ARMS",
    "VICTORY_WAVE_COLLAPSE",
];

/// The switches `value` makes hot: all of [`HOT`] for `1`, those a comma list names (with or
/// without `VICTORY_`), else none.
fn parse(value: Option<&str>) -> Vec<&'static str> {
    let Some(value) = value.map(str::trim).filter(|v| !v.is_empty() && *v != "0") else {
        return Vec::new();
    };
    if value == "1" {
        return HOT.to_vec();
    }
    HOT.iter()
        .copied()
        .filter(|h| {
            value.split(',').map(str::trim).any(|n| {
                n.eq_ignore_ascii_case(h) || n.eq_ignore_ascii_case(h.trim_start_matches("VICTORY_"))
            })
        })
        .collect()
}

fn names() -> &'static [&'static str] {
    static NAMES: OnceLock<Vec<&'static str>> = OnceLock::new();
    NAMES.get_or_init(|| parse(std::env::var("VICTORY_HOT_SHADERS").ok().as_deref()))
}

/// Bumped by every change of a hot switch; 0 until the first.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// The values translations take now, with their key; `None`: the launch values.
static CURRENT: RwLock<Option<(u64, Arc<Overlay>)>> = RwLock::new(None);

/// Registers the hot switches as live (their settings hooks). Once, at start.
pub(crate) fn start() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let names = names();
        if names.is_empty() && !crate::hot_code::on() {
            return;
        }
        for &name in names {
            victory_core::settings::on_change(name, changed);
        }
        tracing::info!(switches = ?names, "hot shaders: these translator switches change while the title runs (VICTORY_HOT_SHADERS)");
    });
}

/// A hot switch changed (or the hot translator, `crate::hot_code`): the values translations take
/// from now on.
pub(crate) fn changed(_: &str) {
    let mut now: Vec<(String, Option<String>)> = names()
        .iter()
        .map(|&n| (n.to_owned(), victory_core::settings::live_var(n)))
        .collect();
    let launch: Vec<(String, Option<String>)> = names()
        .iter()
        .map(|&n| (n.to_owned(), std::env::var(n).ok()))
        .collect();
    if let Some(id) = crate::hot_code::current_id() {
        now.push((crate::hot_code::TRANSLATOR.to_owned(), Some(id)));
    }
    let current = (now != launch).then(|| {
        let overlay = Overlay::new(now.clone());
        (key_of(&overlay), Arc::new(overlay))
    });
    let key = current.as_ref().map_or(0, |(k, _)| *k);
    set_current(current);
    let generation = GENERATION.load(Ordering::Acquire);
    STATS.lock().unwrap_or_else(|e| e.into_inner()).begin(generation);
    tracing::info!(
        generation,
        key = format_args!("{key:016x}"),
        values = ?now,
        "hot shaders: translator switches changed; each pipeline swaps to its variant at a draw once the variant is made (key 0: the launch values)"
    );
}

fn set_current(current: Option<(u64, Arc<Overlay>)>) {
    *CURRENT.write().unwrap_or_else(|e| e.into_inner()) = current;
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

fn key_of(overlay: &Overlay) -> u64 {
    let mut h = blake3::Hasher::new();
    for (name, value) in overlay.values() {
        h.update(name.as_bytes());
        h.update(b"=");
        if let Some(v) = value {
            h.update(v.as_bytes());
        }
        h.update(b"\0");
    }
    let bytes = h.finalize();
    // Never 0, which names the launch values in the log.
    u64::from_le_bytes(bytes.as_bytes()[..8].try_into().expect("8 bytes")) | 1
}

/// A pipeline's variant for one set of values.
enum State<P> {
    /// Queued or being made: the draw keeps what it showed.
    Making,
    /// Its code is the launch code: the launch pipeline serves.
    Launch,
    Made(P),
    /// Refused: the launch pipeline serves.
    Refused,
}

/// What [`Variants`] needs of a made variant: the host pipeline in it.
pub(crate) trait Made: Send + Sync {
    type Pipeline;
    fn pipeline(&self) -> Option<&Self::Pipeline>;
}

impl Made for Arc<Pending> {
    type Pipeline = HostPipeline;
    fn pipeline(&self) -> Option<&HostPipeline> {
        make::made(self)
    }
}

/// One title pipeline's variants, and which one its draws get.
pub(crate) struct Variants<P: Made = Arc<Pending>> {
    /// The generation [`Variants::showing`] answers for (0: none yet).
    seen: AtomicU64,
    /// What draws get: null for the launch pipeline, else a made variant's, which [`Variants::list`]
    /// keeps for as long as the title pipeline lives.
    showing: AtomicPtr<P::Pipeline>,
    list: Arc<Mutex<Vec<(u64, State<P>)>>>,
}

impl<P: Made> Default for Variants<P> {
    fn default() -> Self {
        Variants {
            seen: AtomicU64::new(0),
            showing: AtomicPtr::new(std::ptr::null_mut()),
            list: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl<P: Made> Variants<P> {
    /// The pipeline a draw gets at `generation` for `current` (`None`: the launch values):
    /// `None` for the launch pipeline. A variant not made yet is asked for with `queue` (once)
    /// and the draw keeps what it got before.
    fn pick(
        &self,
        generation: u64,
        current: Option<&(u64, Arc<Overlay>)>,
        queue: impl FnOnce(u64, Arc<Overlay>, Arc<Mutex<Vec<(u64, State<P>)>>>),
    ) -> Option<&P::Pipeline> {
        if self.seen.load(Ordering::Acquire) == generation {
            return self.showing();
        }
        let Some((key, overlay)) = current else {
            return self.show(generation, std::ptr::null_mut());
        };
        let mut list = self.list.lock().unwrap_or_else(|e| e.into_inner());
        match list.iter().position(|(k, _)| k == key) {
            None => {
                list.push((*key, State::Making));
                drop(list);
                queue(*key, overlay.clone(), self.list.clone());
                self.showing()
            }
            Some(i) => match &list[i].1 {
                State::Making => self.showing(),
                State::Launch | State::Refused => self.show(generation, std::ptr::null_mut()),
                State::Made(made) => {
                    let pipeline = made
                        .pipeline()
                        .map_or(std::ptr::null_mut(), |p| std::ptr::from_ref(p).cast_mut());
                    drop(list);
                    if !pipeline.is_null() {
                        swapped(generation);
                    }
                    self.show(generation, pipeline)
                }
            },
        }
    }

    fn show(&self, generation: u64, pipeline: *mut P::Pipeline) -> Option<&P::Pipeline> {
        self.showing.store(pipeline, Ordering::Release);
        self.seen.store(generation, Ordering::Release);
        self.showing()
    }

    fn showing(&self) -> Option<&P::Pipeline> {
        // SAFETY: null, or a made variant's pipeline, which `list` keeps (entries are never
        // taken out, a made pipeline never moves) for as long as `self` lives.
        unsafe { self.showing.load(Ordering::Acquire).as_ref() }
    }
}

/// For a draw of a title pipeline with `shaders`, whose launch pipeline is `launch`: the
/// variant's host pipeline for the hot values now, or `None` for the launch one. One load while
/// no hot switch has changed.
pub(crate) fn pick<'a>(
    variants: &'a Variants,
    shaders: &[Arc<Shader>],
    launch: &Arc<Pending>,
) -> Option<&'a HostPipeline> {
    let generation = GENERATION.load(Ordering::Acquire);
    if generation == 0 || shaders.is_empty() {
        return None;
    }
    if variants.seen.load(Ordering::Acquire) == generation {
        return variants.showing();
    }
    let current = CURRENT.read().unwrap_or_else(|e| e.into_inner()).clone();
    variants.pick(generation, current.as_ref(), |key, overlay, list| {
        enqueue(Job {
            key,
            overlay,
            shaders: shaders.to_vec(),
            launch: launch.clone(),
            list,
        })
    })
}

struct Job {
    key: u64,
    overlay: Arc<Overlay>,
    shaders: Vec<Arc<Shader>>,
    launch: Arc<Pending>,
    list: Arc<Mutex<Vec<(u64, State<Arc<Pending>>)>>>,
}

static QUEUE: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());
static WORK: Condvar = Condvar::new();

/// The hot threads.
const THREADS: usize = 4;

/// How many hot threads make variants now (`VICTORY_HOT_THREADS`, Live, 1 to 4; 4 unless set):
/// fewer spread a generation's pipeline making over a longer time.
fn threads() -> usize {
    static N: victory_core::settings::Live = victory_core::settings::Live::new("VICTORY_HOT_THREADS", parse_threads);
    N.get() as usize
}

fn parse_threads(value: Option<&str>) -> u64 {
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map_or(THREADS as u64, |n| n.clamp(1, THREADS as u64))
}

fn enqueue(job: Job) {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        for i in 0..THREADS {
            if let Err(e) = std::thread::Builder::new()
                .name(format!("victory-hot-shaders-{i}"))
                .stack_size(64 << 20)
                .spawn(move || run(i))
            {
                tracing::warn!(error = %e, "a hot shaders thread could not be started");
            }
        }
    });
    STATS.lock().unwrap_or_else(|e| e.into_inner()).queued += 1;
    QUEUE.lock().unwrap_or_else(|e| e.into_inner()).push_back(job);
    WORK.notify_one();
}

fn run(index: usize) {
    crate::topology::pin_background("victory-hot-shaders");
    // SAFETY: a plain call on our own thread.
    unsafe {
        use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_IDLE};
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_IDLE);
    }
    loop {
        let job = {
            let mut q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if index < threads()
                    && let Some(job) = q.pop_front()
                {
                    break job;
                }
                q = if index < threads() {
                    WORK.wait(q).unwrap_or_else(|e| e.into_inner())
                } else {
                    // parked by the cap: look again in a while (the cap is Live)
                    WORK.wait_timeout(q, std::time::Duration::from_millis(500))
                        .unwrap_or_else(|e| e.into_inner())
                        .0
                };
            }
        };
        let began = std::time::Instant::now();
        let state = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| variant(&job)))
            .unwrap_or_else(|_| refused(&job, "its making panicked"));
        let ms = began.elapsed().as_millis() as u64;
        let mut list = job.list.lock().unwrap_or_else(|e| e.into_inner());
        let outcome = match &state {
            State::Launch => 0,
            State::Made(_) => 1,
            _ => 2,
        };
        if let Some(entry) = list.iter_mut().find(|(k, _)| *k == job.key) {
            entry.1 = state;
        }
        drop(list);
        let left = QUEUE.lock().unwrap_or_else(|e| e.into_inner()).len();
        STATS.lock().unwrap_or_else(|e| e.into_inner()).done(outcome, ms, left);
    }
}

/// Makes `job`'s variant: its shaders translated under the overlay, compared with the launch
/// translation, and its host pipeline where the code differs.
fn variant(job: &Job) -> State<Arc<Pending>> {
    let twins: Vec<Arc<Shader>> = job
        .shaders
        .iter()
        .map(|s| s.hot_twin(job.key, &job.overlay))
        .collect();
    let mut same = true;
    for (shader, twin) in job.shaders.iter().zip(&twins) {
        let (Some(was), Some(now)) = (shader.translated(), twin.translated()) else {
            return refused(job, "a shader does not translate");
        };
        if crate::shader_cache::encode(&was.host) != crate::shader_cache::encode(&now.host) {
            return refused(job, "its bindings change");
        }
        if shader.dxil() != twin.dxil() {
            same = false;
        }
    }
    if same {
        return State::Launch;
    }
    let graphics = job.launch.graphics.as_deref().map(|g| Box::new(g.clone()));
    let pending = Arc::new(Pending::new(twins, graphics));
    if make::now(&pending) {
        State::Made(pending)
    } else {
        refused(job, "the host refuses its pipeline")
    }
}

fn refused<P>(job: &Job, why: &str) -> State<P> {
    tracing::info!(
        shaders = ?job.shaders,
        key = format_args!("{:016x}", job.key),
        why,
        "hot shaders: a variant is refused; the pipeline keeps its launch form"
    );
    State::Refused
}

/// What the hot threads did since the last change, for its lines.
#[derive(Default)]
struct Stats {
    generation: u64,
    queued: u64,
    /// Variants whose code is the launch code, made, refused.
    outcomes: [u64; 3],
    ms: u64,
    swaps: u64,
}

impl Stats {
    fn begin(&mut self, generation: u64) {
        *self = Stats {
            generation,
            ..Stats::default()
        };
    }

    fn done(&mut self, outcome: usize, ms: u64, left: usize) {
        self.outcomes[outcome] += 1;
        self.ms += ms;
        let done: u64 = self.outcomes.iter().sum();
        if left == 0 || done.is_power_of_two() {
            tracing::info!(
                generation = self.generation,
                queued = self.queued,
                done,
                left,
                same_code = self.outcomes[0],
                made = self.outcomes[1],
                refused = self.outcomes[2],
                swapped = self.swaps,
                ms = self.ms,
                "hot shaders: variants"
            );
        }
    }
}

static STATS: Mutex<Stats> = Mutex::new(Stats {
    generation: 0,
    queued: 0,
    outcomes: [0; 3],
    ms: 0,
    swaps: 0,
});

/// The current generation's figures (`crate::console`).
pub(crate) fn stats_line() -> String {
    let s = STATS.lock().unwrap_or_else(|e| e.into_inner());
    format!(
        "hot shaders: generation={} queued={} same_code={} made={} refused={} swapped={} ms={} translator={}",
        s.generation,
        s.queued,
        s.outcomes[0],
        s.outcomes[1],
        s.outcomes[2],
        s.swaps,
        s.ms,
        crate::hot_code::current_id().as_deref().unwrap_or("built-in")
    )
}

/// A draw got a made variant in place of what it had.
fn swapped(generation: u64) {
    let mut stats = STATS.lock().unwrap_or_else(|e| e.into_inner());
    stats.swaps += 1;
    if stats.swaps == 1 {
        tracing::info!(generation, frame = crate::frame::current(), "hot shaders: first pipeline swapped to its variant at a draw");
    }
}

#[cfg(test)]
#[path = "hot_shaders_tests.rs"]
mod tests;
