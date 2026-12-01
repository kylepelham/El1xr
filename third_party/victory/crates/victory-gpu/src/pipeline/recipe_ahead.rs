//! (hitchfree, first play) `VICTORY_PIPELINE_RECIPES_AHEAD=N` (Restart; 0, the default: off):
//! at the title's first pipeline, N background threads (at most 8, lowest priority) make every
//! pipeline of a recipe book (`recipe.rs`: the containers and graphics state of each pipeline an
//! earlier run made with `VICTORY_PIPELINE_RECIPES=1`), in the book's order, which is the order
//! that run first made them. Graphics pipelines are otherwise made only at their first draw
//! (`-Precompile` translates shaders and makes compute pipelines only): on a cold cache a route
//! met about 1,600 frames over 50 ms per 160 s, with or without `VICTORY_PIPELINE_WAITED_FIRST`.
//! Each one made goes into the pipeline library (`HostPipeline::new` stores it), so the title's
//! own first use loads it instead of compiling it; its shaders are translated on the way.
//!
//! The book is `VICTORY_PIPELINE_RECIPES_FILE` if set, else `pipeline-recipes.bin` beside the
//! library. Memory: the pipelines are not kept, only their library entries, which
//! `VICTORY_LIBRARY_CAP_MB` bounds (the threads stop once the library is past its cap), and the
//! threads stop when free physical memory falls under [`FREE_FLOOR_MB`].
//!
//! Line: `pipelines made ahead from recipes` (at the end, and every [`LINE_EVERY`]).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

use super::{Book, GraphicsState, Recipe, STAGES};

const THREADS_MOST: usize = 8;
/// Free physical memory under which no more pipelines are made ahead.
const FREE_FLOOR_MB: u64 = 3072;
const LINE_EVERY: usize = 1000;

/// `VICTORY_PIPELINE_RECIPES_AHEAD`: how many threads (0: off).
pub(crate) fn threads() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| parse(std::env::var("VICTORY_PIPELINE_RECIPES_AHEAD").ok().as_deref()))
}

fn parse(value: Option<&str>) -> usize {
    value.and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0).min(THREADS_MOST)
}

/// The book to read: the named file, else the one beside the library.
fn source(file: Option<&str>, dir: Option<&Path>) -> Option<PathBuf> {
    file.filter(|f| !f.trim().is_empty())
        .map(|f| PathBuf::from(f.trim()))
        .or_else(|| dir.map(|d| d.join(super::FILE)))
}

/// At the title's first pipeline (the device is up): starts the threads once.
pub(crate) fn start() {
    let n = threads();
    if n == 0 {
        return;
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let file = std::env::var("VICTORY_PIPELINE_RECIPES_FILE").ok();
        let Some(path) = source(file.as_deref(), super::super::library::dir()) else {
            tracing::warn!("no recipe book to make pipelines ahead from (VICTORY_PIPELINE_RECIPES_AHEAD)");
            return;
        };
        let spawned = std::thread::Builder::new()
            .name("victory-recipes-ahead".to_owned())
            .spawn(move || run(&path, n));
        if let Err(e) = spawned {
            tracing::warn!("the recipes-ahead thread did not start ({e})");
        }
    });
}

/// Made (new or found in the library), refused, left out, unreadable state, and whether the
/// threads stopped for memory.
#[derive(Debug, Default, PartialEq)]
struct Tally {
    made: usize,
    refused: usize,
    left_out: usize,
    unreadable: usize,
    graphics: usize,
    stopped: bool,
}

fn run(path: &Path, n: usize) {
    let began = Instant::now();
    let book = match std::fs::read(path).map(|b| Book::decode(&b)) {
        Ok(Some(book)) => book,
        Ok(None) => {
            tracing::warn!(path = %path.display(), "the recipe book does not read (VICTORY_PIPELINE_RECIPES_AHEAD)");
            return;
        }
        Err(e) => {
            tracing::info!(path = %path.display(), error = %e, "no recipe book to make pipelines ahead from (VICTORY_PIPELINE_RECIPES_AHEAD)");
            return;
        }
    };
    tracing::info!(recipes = book.recipes.len(), threads = n, "making the recipe book's pipelines ahead (VICTORY_PIPELINE_RECIPES_AHEAD)");
    let tally = make_all(&book, n, room_left, |r| make_one(&book, r), &began);
    line(&tally, &began);
    super::super::library::save(true);
}

/// Makes `book`'s recipes on `n` threads by `make` (`Some(true)`: made, `Some(false)`: refused,
/// `None`: left out, `Err`: its state does not read) while `room` says there is room.
fn make_all(
    book: &Book,
    n: usize,
    room: impl Fn() -> bool + Sync,
    make: impl Fn(&Recipe) -> Result<Option<bool>, ()> + Sync,
    began: &Instant,
) -> Tally {
    let next = AtomicUsize::new(0);
    let counts = [const { AtomicUsize::new(0) }; 5];
    let stopped = AtomicBool::new(false);
    std::thread::scope(|s| {
        for _ in 0..n.clamp(1, THREADS_MOST).min(book.recipes.len().max(1)) {
            s.spawn(|| {
                lowest();
                loop {
                    if !room() {
                        stopped.store(true, Relaxed);
                        break;
                    }
                    let Some(r) = book.recipes.get(next.fetch_add(1, Relaxed)) else {
                        break;
                    };
                    let at = match make(r) {
                        Ok(Some(true)) => 0,
                        Ok(Some(false)) => 1,
                        Ok(None) => 2,
                        Err(()) => 3,
                    };
                    counts[at].fetch_add(1, Relaxed);
                    if r.graphics.is_some() && at == 0 {
                        counts[4].fetch_add(1, Relaxed);
                    }
                    let done: usize = counts[..4].iter().map(|c| c.load(Relaxed)).sum();
                    if done % LINE_EVERY == 0 {
                        line(&tally_of(&counts, stopped.load(Relaxed)), began);
                    }
                }
            });
        }
    });
    tally_of(&counts, stopped.load(Relaxed))
}

fn tally_of(counts: &[AtomicUsize; 5], stopped: bool) -> Tally {
    let [made, refused, left_out, unreadable, graphics] = counts.each_ref().map(|c| c.load(Relaxed));
    Tally { made, refused, left_out, unreadable, graphics, stopped }
}

fn make_one(book: &Book, r: &Recipe) -> Result<Option<bool>, ()> {
    let graphics = match &r.graphics {
        None => None,
        Some(g) => Some(Box::new(GraphicsState::decode(g).ok_or(())?)),
    };
    let shaders = r
        .stages
        .iter()
        .map(|(stage, h)| super::super::shader(STAGES[usize::from(*stage)], &book.containers[h]))
        .collect();
    Ok(super::super::make::warm_recipe(shaders, graphics).1)
}

/// Room for more: the library under its cap and enough free physical memory.
fn room_left() -> bool {
    room(super::super::library_cap::past(), free_mb())
}

fn room(library_past: bool, free_mb: Option<u64>) -> bool {
    !library_past && free_mb.is_none_or(|mb| mb >= FREE_FLOOR_MB)
}

fn free_mb() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..unsafe { std::mem::zeroed() } };
    // SAFETY: a sized MEMORYSTATUSEX for the call to fill.
    (unsafe { GlobalMemoryStatusEx(&mut m) } != 0).then(|| m.ullAvailPhys >> 20)
}

fn lowest() {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_LOWEST};
    // SAFETY: the calling thread's pseudo handle.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST) };
}

fn line(t: &Tally, began: &Instant) {
    tracing::info!(
        made = t.made,
        graphics = t.graphics,
        refused = t.refused,
        left_out = t.left_out,
        unreadable = t.unreadable,
        stopped_for_memory = t.stopped,
        ms = began.elapsed().as_millis() as u64,
        "pipelines made ahead from recipes (VICTORY_PIPELINE_RECIPES_AHEAD)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::Mutex;

    fn recipe(key: &str, graphics: bool) -> Recipe {
        Recipe { key: key.to_owned(), stages: Vec::new(), graphics: graphics.then(|| Arc::from(&b"g"[..])) }
    }

    fn book(n: usize) -> Book {
        let mut b = Book::default();
        for i in 0..n {
            b.add(recipe(&format!("k{i}"), i % 2 == 0));
        }
        b
    }

    #[test]
    fn the_thread_count_is_off_unless_asked_and_capped() {
        assert_eq!(parse(None), 0);
        assert_eq!(parse(Some("x")), 0);
        assert_eq!(parse(Some(" 2 ")), 2);
        assert_eq!(parse(Some("64")), THREADS_MOST);
    }

    #[test]
    fn the_named_book_comes_first_then_the_one_beside_the_library() {
        let dir = Path::new("C:/cache/pipelines");
        assert_eq!(source(Some("D:/book.bin"), Some(dir)), Some(PathBuf::from("D:/book.bin")));
        assert_eq!(source(Some(" "), Some(dir)), Some(dir.join(super::super::FILE)));
        assert_eq!(source(None, None), None);
    }

    #[test]
    fn no_room_past_the_library_cap_or_under_the_memory_floor() {
        assert!(room(false, Some(FREE_FLOOR_MB)));
        assert!(room(false, None));
        assert!(!room(true, Some(1 << 20)));
        assert!(!room(false, Some(FREE_FLOOR_MB - 1)));
    }

    #[test]
    fn every_recipe_is_made_once_in_the_book_order_per_thread() {
        let b = book(50);
        let seen = Mutex::new(Vec::new());
        let t = make_all(&b, 4, || true, |r| {
            seen.lock().unwrap().push(r.key.clone());
            Ok(Some(true))
        }, &Instant::now());
        let mut seen = seen.into_inner().unwrap();
        assert_eq!(seen.len(), 50);
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 50);
        assert_eq!(t, Tally { made: 50, graphics: 25, ..Tally::default() });
    }

    #[test]
    fn the_threads_stop_when_room_runs_out_and_say_so() {
        let b = book(10);
        let made = AtomicUsize::new(0);
        let t = make_all(&b, 1, || made.load(Relaxed) < 3, |_| {
            made.fetch_add(1, Relaxed);
            Ok(Some(true))
        }, &Instant::now());
        assert_eq!(made.load(Relaxed), 3);
        assert!(t.stopped);
    }

    #[test]
    fn refused_left_out_and_unreadable_are_told_apart() {
        let b = book(4);
        let i = AtomicUsize::new(0);
        let t = make_all(&b, 1, || true, |_| match i.fetch_add(1, Relaxed) {
            0 => Ok(Some(true)),
            1 => Ok(Some(false)),
            2 => Ok(None),
            _ => Err(()),
        }, &Instant::now());
        assert_eq!((t.made, t.refused, t.left_out, t.unreadable), (1, 1, 1, 1));
    }
}
