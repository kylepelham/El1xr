//! (trustno1 #3850, duckey-dev, ported) `VICTORY_MAP_ONCE=1` (live; off by
//! default): a page-mapping copy (`CopyPageMappingsBatchX`, done in the
//! title's call) is handed to the runtime as one batch, which takes the page
//! table and the remapping lock once for every range of the call instead of
//! once a range ([`OncePageMapper`]). Without it each range of a call went
//! through the page mapper alone, taking both locks again, while the title's
//! thread stood in the call (trustno1: one call up to 64 ms, the worst
//! streaming frame 300-555 -> 170-210 ms with the change).
//!
//! `VICTORY_REMAP_TIMING=1` (live; off by default) times every copy either
//! way: a line every 5 s with the calls, their ranges and pages, the locks
//! the runtime took for them, the longest call and the calls of 5 ms or more,
//! and a line for each call of 20 ms or more.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use victory_core::settings::Live;

use crate::alias_later::AliasOp;

/// Maps every range of one copy, in order, under locks taken once; `None`
/// when it cannot (the call then maps range by range, as without the switch).
/// True if every range was mapped.
pub type OncePageMapper = fn(&[AliasOp]) -> Option<bool>;

static MAPPER: OnceLock<OncePageMapper> = OnceLock::new();

/// Sets what maps a copy's ranges at once. Called once, by `victory-hle`.
pub fn use_once_page_mapper(mapper: OncePageMapper) {
    let _ = MAPPER.set(mapper);
}

/// The batch mapper, with the switch on and the runtime having given one.
pub(crate) fn mapper() -> Option<OncePageMapper> {
    static ON: Live = Live::flag("VICTORY_MAP_ONCE");
    if !ON.get_bool() {
        return None;
    }
    MAPPER.get().copied()
}

/// `ops` mapped at once by `once`, else range by range with `map` (and
/// `map_const` for constant ranges): whether every range was mapped.
pub(crate) fn map(
    once: OncePageMapper,
    ops: &[AliasOp],
    map: crate::resource::PageMapper,
    map_const: Option<crate::resource::PageMapper>,
) -> bool {
    if let Some(ok) = once(ops) {
        COUNTS[ONCE].fetch_add(1, Relaxed);
        return ok;
    }
    ops.iter().fold(true, |ok, op| {
        let done = match map_const {
            Some(fill) if op.constant => fill(op.to, op.from, op.len),
            _ => map(op.to, op.from, op.len),
        };
        ok & done
    })
}

fn timing() -> bool {
    static ON: Live = Live::flag("VICTORY_REMAP_TIMING");
    ON.get_bool()
}

thread_local! {
    /// Locks the runtime took on this thread ([`took_lock`]).
    static TAKEN: Cell<u64> = const { Cell::new(0) };
}

/// The runtime took the page table or a remapping lock for a change of title
/// memory on this thread (counted for [`Timed`]).
pub fn took_lock() {
    TAKEN.with(|t| t.set(t.get() + 1));
}

/// [calls, ranges, pages, locks, µs in all, longest µs, calls of 5 ms or more,
/// calls mapped at once, µs draining earlier copies, µs landing card writes,
/// longest drain µs, longest landing µs, ranges joined, views they made]
/// since the last line.
static COUNTS: [AtomicU64; 14] = [const { AtomicU64::new(0) }; 14];

/// (`VICTORY_MAP_JOIN`) `ranges` ranges of a copy were mapped as one, in `views` views.
pub fn joined(ranges: u64, views: u64) {
    COUNTS[12].fetch_add(ranges, Relaxed);
    COUNTS[13].fetch_add(views, Relaxed);
}
const ONCE: usize = 7;

/// What a copy does before it maps ([`Timed::mark`]).
#[derive(Clone, Copy)]
pub(crate) enum Before {
    /// Copies asked for behind earlier calls mapped (`crate::alias_later::drain`).
    Drain = 0,
    /// Card writes to the pages landed (`VICTORY_LAND_BEFORE_REMAP`).
    Land = 1,
}

/// A copy being timed (`VICTORY_REMAP_TIMING=1`): when it began, the locks
/// taken on its thread then, when the last [`Timed::mark`] was, and the µs of
/// each [`Before`] step.
pub(crate) struct Timed(Option<(Instant, u64, Instant, [u64; 2])>);

pub(crate) fn begin() -> Timed {
    Timed(timing().then(|| {
        let now = Instant::now();
        (now, TAKEN.with(Cell::get), now, [0; 2])
    }))
}

impl Timed {
    /// The step `step` before mapping ended (its time is from the last mark).
    pub(crate) fn mark(&mut self, step: Before) {
        if let Some((_, _, last, steps)) = &mut self.0 {
            let now = Instant::now();
            steps[step as usize] += now.duration_since(*last).as_micros() as u64;
            *last = now;
        }
    }

    /// The copy ended: `ranges` ranges of `pages` pages in all.
    pub(crate) fn end(self, ranges: u64, pages: u64, ok: bool) {
        let Some((began, taken, _, [drain, land])) = self.0 else {
            return;
        };
        let us = began.elapsed().as_micros() as u64;
        let locks = TAKEN.with(Cell::get) - taken;
        for (i, n) in [(0, 1), (1, ranges), (2, pages), (3, locks), (4, us), (8, drain), (9, land)] {
            COUNTS[i].fetch_add(n, Relaxed);
        }
        for (i, n) in [(5, us), (10, drain), (11, land)] {
            COUNTS[i].fetch_max(n, Relaxed);
        }
        if us >= SLOW.as_micros() as u64 {
            COUNTS[6].fetch_add(1, Relaxed);
        }
        if us >= NAMED.as_micros() as u64 {
            tracing::info!(
                ranges,
                pages,
                locks,
                ok,
                ms = us as f64 / 1e3,
                drain_ms = drain as f64 / 1e3,
                land_ms = land as f64 / 1e3,
                map_ms = us.saturating_sub(drain + land) as f64 / 1e3,
                "slow page-mapping copy (VICTORY_REMAP_TIMING)"
            );
        }
        line();
    }
}

/// A call counted as slow on the line.
const SLOW: Duration = Duration::from_millis(5);
/// A call named on a line of its own.
const NAMED: Duration = Duration::from_millis(20);
/// How often the line is written.
const EVERY: Duration = Duration::from_secs(5);

fn line() {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let Ok(mut last) = LAST.try_lock() else {
        return;
    };
    let now = Instant::now();
    let since = *last.get_or_insert(now);
    if now.duration_since(since) < EVERY {
        return;
    }
    *last = Some(now);
    let c = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    tracing::info!("{}", summary(&c, now.duration_since(since).as_secs_f64()));
}

/// The 5 s line from the counts.
fn summary(c: &[u64; 14], secs: f64) -> String {
    let per_call = |n: u64| {
        if c[0] == 0 {
            0.0
        } else {
            n as f64 / c[0] as f64
        }
    };
    format!(
        "page-mapping copies over {secs:.0} s (VICTORY_REMAP_TIMING): {} calls, {} ranges ({:.1} a call), {} pages, {} locks taken ({:.1} a call), {:.1} ms in them, the longest {:.2} ms, {} of 5 ms or more, {} mapped at once (VICTORY_MAP_ONCE); before mapping: {:.1} ms draining earlier copies (the longest {:.2} ms), {:.1} ms landing card writes (the longest {:.2} ms); {} ranges joined into {} views (VICTORY_MAP_JOIN)",
        c[0],
        c[1],
        per_call(c[1]),
        c[2],
        c[3],
        per_call(c[3]),
        c[4] as f64 / 1e3,
        c[5] as f64 / 1e3,
        c[6],
        c[ONCE],
        c[8] as f64 / 1e3,
        c[10] as f64 / 1e3,
        c[9] as f64 / 1e3,
        c[11] as f64 / 1e3,
        c[12],
        c[13],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_says_ranges_and_locks_a_call() {
        let line = summary(&[4, 10, 40, 22, 12_500, 9_000, 1, 3, 600, 8_000, 400, 7_500, 6, 2], 5.0);
        assert!(
            line.contains("4 calls, 10 ranges (2.5 a call), 40 pages, 22 locks taken (5.5 a call)"),
            "{line}"
        );
        assert!(
            line.contains(
                "12.5 ms in them, the longest 9.00 ms, 1 of 5 ms or more, 3 mapped at once"
            ),
            "{line}"
        );
        assert!(
            line.contains("0.6 ms draining earlier copies (the longest 0.40 ms), 8.0 ms landing card writes (the longest 7.50 ms)"),
            "{line}"
        );
        assert!(line.contains("6 ranges joined into 2 views"), "{line}");
        assert!(summary(&[0; 14], 5.0).contains("0 ranges (0.0 a call)"));
    }

    #[test]
    fn marks_charge_the_time_since_the_last_mark() {
        let mut timed = Timed(Some((Instant::now(), 0, Instant::now(), [0; 2])));
        std::thread::sleep(Duration::from_millis(3));
        timed.mark(Before::Drain);
        timed.mark(Before::Land);
        let [drain, land] = timed.0.unwrap().3;
        assert!(drain >= 3_000 && land < drain, "{drain} {land}");
        let mut off = Timed(None);
        off.mark(Before::Land);
        assert!(off.0.is_none());
    }

    #[test]
    fn a_copy_the_runtime_cannot_batch_maps_range_by_range() {
        static MAPPED: AtomicU64 = AtomicU64::new(0);
        fn one(_: u64, _: u64, len: u64) -> bool {
            MAPPED.fetch_add(len, Relaxed);
            true
        }
        fn refuse(_: &[AliasOp]) -> Option<bool> {
            None
        }
        let ops = [
            AliasOp {
                to: 0x1_0000,
                from: 0x9_0000,
                len: 0x2_0000,
                constant: false,
            },
            AliasOp {
                to: 0x3_0000,
                from: 0,
                len: 0x1_0000,
                constant: false,
            },
        ];
        assert!(map(refuse, &ops, one, None));
        assert_eq!(MAPPED.load(Relaxed), 0x3_0000);
    }
}
