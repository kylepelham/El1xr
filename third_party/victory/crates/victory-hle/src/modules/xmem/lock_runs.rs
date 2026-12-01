//! `VICTORY_REMAP_LOCK_RUNS=1` (#26, live; off by default): a title call that changes a range of
//! mappings takes the remapping lock (`victory_gpu::title_memory_remapping_range`, through
//! `changing`) for each run it maps as one view, unmapping and mapping that run under it, instead
//! of once for the whole call with the whole range unmapped first and mapped after.
//!
//! Why: the lock write-locks the 16 MB shards of the range for as long as it is held, and a read
//! of title memory in place in those shards (texture hashes and copies, rectangle vertices) waits
//! for it. Held for the call, a 265 ms call (part AB `09_b0b` frame 615) held every binding read
//! in those shards for 265 ms: binding's "the rest" 260 ms a frame against 44 ms. Per run a reader
//! waits for one run's unmap and map (one view, tens of microseconds).
//!
//! What the lock is for still holds: a run is unmapped and mapped under its own lock, so no page
//! is between views (a placeholder, faulting a reader) while its shard is read. Pages the call has
//! not reached show their old mapping meanwhile, as they did before the call: a reader sees each
//! page either old or new, never missing. The GPU side is told of each page as before (one notice
//! per view made or taken away), so what it refreshes does not change.
//!
//! The pieces are worked out before any change: `map_pages` (pages named by the call) and
//! `map_alias` where source and destination do not overlap (the source is not changed by the
//! call). An overlapping copy looks each source page up after the pages before it are mapped, so
//! it keeps one lock for the call. A piece that cannot be mapped (an unknown page, a source not
//! mapped) fails the call as before: it and every piece after it are left unmapped, each under
//! its own lock, as the whole-range unmap left them.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Live: read once at the start of each call, which keeps one way for the whole call.
static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_REMAP_LOCK_RUNS");

pub(super) fn on() -> bool {
    ON.get_bool()
}

/// Calls changed run by run, their runs, and times a call stood aside for reads, since the line.
static COUNTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// One piece of a call: `[at, at + len)` mapped as one view of `slice`, or left unmapped (`None`).
pub(super) type Piece<S> = (usize, usize, Option<S>);

/// Pieces changed under one lock: those an old view crosses between (unmapping one alone would
/// split that view and map its tail again, a view per piece).
pub(super) struct Group<S> {
    pub(super) at: usize,
    pub(super) len: usize,
    pub(super) pieces: Vec<Piece<S>>,
}

/// Groups `pieces` (ascending, back to back): a new group starts at a piece boundary that no old
/// view crosses (`crossed(boundary)` false).
pub(super) fn groups<S>(pieces: Vec<Piece<S>>, crossed: impl Fn(usize) -> bool) -> Vec<Group<S>> {
    let mut out: Vec<Group<S>> = Vec::new();
    for piece in pieces {
        match out.last_mut() {
            Some(g) if g.at + g.len == piece.0 && crossed(piece.0) => {
                g.len += piece.1;
                g.pieces.push(piece);
            }
            _ => out.push(Group { at: piece.0, len: piece.1, pieces: vec![piece] }),
        }
    }
    out
}

/// Changes `groups` (ascending, apart) one at a time, each under `lock` of its own range: `unmap`
/// the group, then `map` each piece with a slice. Once a `map` fails, the groups after it are only
/// unmapped. False if any map failed.
pub(super) fn change<P, S, L>(
    physical: &mut P,
    groups: Vec<Group<S>>,
    lock: impl Fn(&P, usize, usize) -> L,
    mut unmap: impl FnMut(&mut P, usize, usize),
    mut map: impl FnMut(&mut P, usize, usize, S) -> bool,
) -> bool {
    COUNTS[0].fetch_add(1, Relaxed);
    COUNTS[1].fetch_add(groups.len() as u64, Relaxed);
    let mut ok = true;
    for g in groups {
        {
            let _changing = lock(physical, g.at, g.len);
            unmap(physical, g.at, g.len);
            for (at, len, slice) in g.pieces {
                if let Some(slice) = slice.filter(|_| ok) {
                    ok = map(physical, at, len, slice);
                }
            }
        }
        yield_to_readers(g.at, g.len);
    }
    ok
}

/// After a group's lock is let go: while a read in place waits for its shards, give it the
/// processor (at most [`YIELD_MOST`]), as the lock lets the writer take it again first.
fn yield_to_readers(at: usize, len: usize) {
    // Under a whole copy's lock (`VICTORY_MAP_ONCE`) the reads wait for the copy anyway.
    if super::map_once::held() || !victory_gpu::title_memory_readers_waiting(at, len) {
        return;
    }
    COUNTS[2].fetch_add(1, Relaxed);
    let began = std::time::Instant::now();
    while victory_gpu::title_memory_readers_waiting(at, len) && began.elapsed() < YIELD_MOST {
        std::thread::yield_now();
    }
}

/// The longest a call stands aside for reads after one group.
const YIELD_MOST: std::time::Duration = std::time::Duration::from_micros(200);

/// The pieces of `[base, base + n pages)` from each page's slice (`None`: unknown, which fails the
/// call there): runs of slices that follow one another in one section (`next`), as one view each,
/// then the rest from the first unknown page on as one piece left unmapped. The flag: all known.
pub(super) fn pieces<S: Clone>(
    base: usize,
    page: usize,
    slices: &[Option<S>],
    next: impl Fn(&S, &S) -> bool,
) -> (Vec<Piece<S>>, bool) {
    let mut out = Vec::new();
    let mut i = 0;
    while i < slices.len() {
        let Some(first) = slices[i].clone() else {
            out.push((base + i * page, (slices.len() - i) * page, None));
            return (out, false);
        };
        let mut run = 1;
        let mut last = first.clone();
        while let Some(Some(s)) = slices.get(i + run) {
            if !next(&last, s) {
                break;
            }
            last = s.clone();
            run += 1;
        }
        out.push((base + i * page, run * page, Some(first)));
        i += run;
    }
    (out, true)
}

use super::{PAGE, Physical, Slice};

/// The slice shown at `at`, if mapped.
fn slice_at(physical: &Physical, at: usize) -> Option<Slice> {
    physical
        .views
        .range(..=at)
        .next_back()
        .filter(|(base, (size, _))| at < *base + size)
        .map(|(base, (_, s))| Slice { index: s.index + (at - base) / PAGE, section: s.section.clone() })
}

/// Whether a slice follows another in its section (one view can show both).
fn follows(a: &Slice, b: &Slice) -> bool {
    std::sync::Arc::ptr_eq(&a.section, &b.section) && b.index == a.index + 1
}

/// Whether an old view crosses `boundary` (begins before it and ends after it).
fn crossed(physical: &Physical, boundary: usize) -> bool {
    physical.views.range(..boundary).next_back().is_some_and(|(base, (size, _))| base + size > boundary)
}

/// [`change`] with xmem's own lock, unmap and `map_one`, pieces grouped by old views.
fn change_here(
    physical: &mut Physical,
    pieces: Vec<Piece<Slice>>,
    map_one: impl FnMut(&mut Physical, usize, usize, Slice) -> bool,
) -> bool {
    let groups = groups(pieces, |b| crossed(physical, b));
    change(physical, groups, |p: &Physical, at, len| super::changing(p, at, len), super::unmap, map_one)
}

/// `map_pages` run by run: `pages[..n]` at `base`.
pub(super) fn map_pages(physical: &mut Physical, base: usize, n: usize, pages: &[usize]) -> bool {
    let slices: Vec<Option<Slice>> = pages[..n].iter().map(|p| physical.pages.get(p).cloned()).collect();
    let (pieces, known) = pieces(base, PAGE, &slices, follows);
    if !known && let Some(k) = slices.iter().position(Option::is_none) {
        tracing::warn!(page = pages[k], "XMemMapPhysicalPages: unknown page");
    }
    change_here(physical, pieces, super::map) && known
}

/// `map_alias` run by run, for a source `[from, from + len)` apart from `to`.
pub(super) fn copy(physical: &mut Physical, to: usize, from: usize, len: usize) -> bool {
    let slices: Vec<Option<Slice>> = (0..len / PAGE).map(|k| slice_at(physical, from + k * PAGE)).collect();
    let (pieces, known) = pieces(to, PAGE, &slices, follows);
    change_here(physical, pieces, |p, at, len, first| super::map_run(p, at, len / PAGE, first)) && known
}

/// `map_scattered`'s run `want[lo..hi]` at `base` page by page (every page known: `scatter_run`);
/// a page wanted as none is handed to the unmapping thread first, as before.
pub(super) fn scatter(physical: &mut Physical, base: usize, want: &[Option<usize>], lo: usize, hi: usize) -> bool {
    let pieces: Vec<Piece<Slice>> =
        (lo..hi).map(|k| (base + k * PAGE, PAGE, want[k].and_then(|p| physical.pages.get(&p).cloned()))).collect();
    let groups = groups(pieces, |b| crossed(physical, b));
    change(
        physical,
        groups,
        |p: &Physical, at, len| super::changing(p, at, len),
        |p, at, len| {
            for k in (at - base) / PAGE..(at - base + len) / PAGE {
                if want[k].is_none() {
                    super::unmap_later::hand_on(p, base + k * PAGE, PAGE);
                }
            }
            super::unmap(p, at, len);
        },
        super::map,
    )
}

/// With the remap calls split line: `; run by run (VICTORY_REMAP_LOCK_RUNS): N calls in M runs`.
pub(super) fn line(secs: f64) -> String {
    let [calls, runs, yields] = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    if calls == 0 {
        return String::new();
    }
    format!(
        "; run by run (VICTORY_REMAP_LOCK_RUNS): {:.1} calls in {:.1} runs, {:.1} times stood aside for reads",
        calls as f64 / secs,
        runs as f64 / secs,
        yields as f64 / secs
    )
}

#[cfg(test)]
#[path = "lock_runs_tests.rs"]
mod tests;
