//! (popin, #55) `VICTORY_ALIAS_STALE_SKIP=1` (live): alias fills
//! ([`crate::texture::alias`], the R9G9B9E5 views of light the title packs
//! into R32_UINT targets, [`super::alias_of`]) from a target nothing but alias
//! fills used for 2 s and 60 frames ([`super::card_kept`], `alias_stale`).
//!
//! The view's texture has no other writer (the title upload is left out when
//! an alias fill is made), so a fill from an idle target writes the bytes it
//! already holds. What such a fill can miss is a newer writer of the same
//! memory that [`super::alias_of`] does not name: [`super::TARGETS_AT`] keeps
//! one target per address, and an unordered-access texture made for a view
//! that target cannot serve ([`super::uav_texture_at`]) stays in
//! [`super::PLACED_TEXTURES`] only. With the switch, a stale fill:
//! - is made from a texture the host writes at the same address with the
//!   same levels, layers, size and format, used after the target's last use
//!   (the newest such), when there is one;
//! - else is left out when the view was filled from this target after the
//!   target's last use, at least [`SETTLE_FRAMES`] frames ago, into the host
//!   copy it has now, within [`REFILL_FRAMES`] frames;
//! - else is made as before.
//!
//! Counted: line `alias stale skip:`.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::{Held, PLACED_TEXTURES, ResourceDesc, TARGETS_AT, fills, resource, same_shape};
use crate::object::This;

/// Frames from a fill that was made to one that may be left out: the list
/// that made it has run by then.
const SETTLE_FRAMES: u64 = 3;
/// Frames after which a stale fill is made again all the same.
const REFILL_FRAMES: u64 = 300;
/// Views [`FILLS`] keeps before it starts over.
const MOST_VIEWS: usize = 4096;

pub(crate) fn on() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_ALIAS_STALE_SKIP");
    ON.get_bool()
}

/// The last fill made into a view: from which target, when (a
/// [`crate::host::moment`]), into which host texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fill {
    source: usize,
    at: u64,
    host: usize,
}

/// What a fill does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Choice {
    /// As before, from the target [`super::alias_of`] named.
    Fill,
    /// From this newer writer of the same memory.
    From(usize),
    /// Left out: the view holds the target's bytes already.
    Skip,
}

/// The decision. `stale_since`: the target's last use by anything but alias
/// fills, when that was long ago (`None`: not stale). `newer`: the newest
/// other writer of the view's memory and its last use. `last`: the view's
/// last fill. `host`: the view's host texture now.
fn choose(
    stale_since: Option<u64>,
    newer: Option<(usize, u64)>,
    last: Option<Fill>,
    source: usize,
    host: usize,
    now: u64,
) -> Choice {
    let Some(since) = stale_since else {
        return Choice::Fill;
    };
    if let Some((writer, used)) = newer
        && writer != source
        && used > since
    {
        return Choice::From(writer);
    }
    let frame = |moment: u64| moment >> 32;
    match last {
        Some(l)
            if l.source == source
                && l.host == host
                && l.at > since
                && frame(now) >= frame(l.at) + SETTLE_FRAMES
                && frame(now) < frame(l.at) + REFILL_FRAMES =>
        {
            Choice::Skip
        }
        _ => Choice::Fill,
    }
}

static FILLS: Mutex<Option<HashMap<usize, Fill>>> = Mutex::new(None);

fn last_fill(placed: usize) -> Option<Fill> {
    FILLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(&placed).copied())
}

/// [`crate::texture::alias`] records a copy into `placed` from `source`, into
/// host texture `host`.
pub(crate) fn filled(placed: This, source: This, host: usize) {
    if !on() {
        return;
    }
    let mut map = FILLS.lock().unwrap_or_else(|e| e.into_inner());
    let map = map.get_or_insert_with(HashMap::new);
    if map.len() >= MOST_VIEWS && !map.contains_key(&(placed as usize)) {
        map.clear();
    }
    map.insert(
        placed as usize,
        Fill {
            source: source as usize,
            at: crate::host::moment(),
            host,
        },
    );
}

/// Since the start: stale fills seen with the switch on; made from a newer
/// writer; left out; made as before.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// What the fill of `placed` from `source` (host texture `host`) does;
/// `stale_since` as [`choose`] takes it. A newer writer comes held alive.
pub(crate) fn decide(
    placed: This,
    source: This,
    host: usize,
    stale_since: Option<u64>,
) -> (Choice, Option<Held>) {
    if !on() || stale_since.is_none() {
        return (Choice::Fill, None);
    }
    report();
    let newer = newer_writer(placed, source);
    let used = newer
        .as_ref()
        .map(|h| (h.get() as usize, resource(h.get()).host.used.load(Relaxed)));
    let choice = choose(
        stale_since,
        used,
        last_fill(placed as usize),
        source as usize,
        host,
        crate::host::moment(),
    );
    COUNTS[0].fetch_add(1, Relaxed);
    let i = match choice {
        Choice::From(_) => 1,
        Choice::Skip => 2,
        Choice::Fill => 3,
    };
    COUNTS[i].fetch_add(1, Relaxed);
    (choice, newer.filter(|_| matches!(choice, Choice::From(_))))
}

/// The most recently used texture the host writes at `placed`'s address with
/// its shape, other than `source`, held alive.
fn newer_writer(placed: This, source: This) -> Option<Held> {
    let r = resource(placed);
    let at = r.data() as u64;
    let format = resource(source).desc.format;
    // Of the target's format: the copy made for the view
    // (`crate::texture::alias`'s `Through`, kept per view) stays right.
    let fits = |other: usize| {
        let o = resource(other as This);
        other != source as usize
            && other != placed as usize
            && !fills(&o.desc)
            && o.desc.format == format
            && same_shape(&o.desc, &r.desc, whole)
    };
    let mut found: Option<(u64, usize)> = None;
    let mut take = |other: usize| {
        let used = resource(other as This).host.used.load(Relaxed);
        if found.is_none_or(|(u, _)| used > u) {
            found = Some((used, other));
        }
    };
    {
        let map = PLACED_TEXTURES.lock().unwrap_or_else(|e| e.into_inner());
        map.range((at, [0; 14])..=(at, [u32::MAX; 14]))
            .map(|(_, &o)| o)
            .filter(|&o| fits(o))
            .for_each(&mut take);
    }
    let targets = TARGETS_AT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&o) = targets.get(&at)
        && fits(o)
    {
        take(o);
    }
    // Pinned under the table's lock, as `alias_of` pins its answer (the
    // placed textures stay for the run).
    found
        .map(|(_, o)| o as This)
        .filter(|&o| crate::object::add_ref_alive(o))
        .map(Held)
}

/// Shapes [`newer_writer`] takes: any count of levels and layers, as
/// `alias_of` takes them by default.
fn whole(d: &ResourceDesc) -> bool {
    d.mip_levels >= 1 && d.depth_or_array_size >= 1 && d.sample_count <= 1
}

/// Frames between the lines [`report`] logs.
const REPORT_FRAMES: u64 = 600;
static REPORTED: AtomicU64 = AtomicU64::new(0);

fn report() {
    let frame = crate::frame::current();
    let last = REPORTED.load(Relaxed);
    if frame < last + REPORT_FRAMES
        || REPORTED
            .compare_exchange(last, frame, Relaxed, Relaxed)
            .is_err()
    {
        return;
    }
    let [seen, from, skipped, filled] = COUNTS.each_ref().map(|c| c.load(Relaxed));
    if seen == 0 {
        return;
    }
    tracing::info!(
        frame,
        seen,
        from_newer = from,
        skipped,
        filled_as_before = filled,
        "alias stale skip: since the start, alias fills from a target idle for 2 s: made from a newer writer of the same memory, left out (the view holds those bytes), made as before (VICTORY_ALIAS_STALE_SKIP=1)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: usize = 0x1000;
    const NEWER: usize = 0x2000;
    const HOST: usize = 0x3000;

    fn at(frame: u64, tenths: u64) -> u64 {
        frame << 32 | tenths
    }

    fn fill(frame: u64) -> Fill {
        Fill {
            source: SOURCE,
            at: at(frame, frame),
            host: HOST,
        }
    }

    #[test]
    fn the_switch_is_live_and_off_by_default() {
        victory_core::settings::check_live("VICTORY_ALIAS_STALE_SKIP", "1", on, false, true);
    }

    #[test]
    fn a_fresh_target_is_always_filled_from() {
        let newer = Some((NEWER, at(500, 500)));
        assert_eq!(
            choose(None, newer, Some(fill(400)), SOURCE, HOST, at(508, 508)),
            Choice::Fill
        );
    }

    /// `04_sill.log` frame 508: a 2560x1440 R32_UINT target last used at
    /// frame 18. A writer of the same memory used since takes its place.
    #[test]
    fn a_newer_writer_of_the_memory_is_filled_from() {
        let since = Some(at(18, 18));
        let now = at(508, 508);
        assert_eq!(
            choose(
                since,
                Some((NEWER, at(507, 507))),
                Some(fill(400)),
                SOURCE,
                HOST,
                now
            ),
            Choice::From(NEWER)
        );
        // One not used since the target was is not newer.
        assert_eq!(
            choose(since, Some((NEWER, at(10, 10))), None, SOURCE, HOST, now),
            Choice::Fill
        );
        // The target itself is no newer writer.
        assert_eq!(
            choose(since, Some((SOURCE, at(507, 507))), None, SOURCE, HOST, now),
            Choice::Fill
        );
    }

    #[test]
    fn a_view_holding_the_targets_bytes_is_left_alone() {
        let since = Some(at(18, 18));
        // Filled at 400 from the idle target, into the host texture it has.
        assert_eq!(
            choose(since, None, Some(fill(400)), SOURCE, HOST, at(508, 508)),
            Choice::Skip
        );
    }

    #[test]
    fn a_fill_is_made_when_the_view_may_not_hold_the_bytes() {
        let since = Some(at(18, 18));
        let now = at(508, 508);
        // Never filled.
        assert_eq!(choose(since, None, None, SOURCE, HOST, now), Choice::Fill);
        // Its host texture was made again since.
        assert_eq!(
            choose(since, None, Some(fill(400)), SOURCE, HOST + 8, now),
            Choice::Fill
        );
        // Last filled from another target.
        let other = Fill {
            source: NEWER,
            ..fill(400)
        };
        assert_eq!(
            choose(since, None, Some(other), SOURCE, HOST, now),
            Choice::Fill
        );
        // Filled before the target's last use.
        assert_eq!(
            choose(since, None, Some(fill(10)), SOURCE, HOST, now),
            Choice::Fill
        );
        // Filled too lately: that list may not have run.
        assert_eq!(
            choose(since, None, Some(fill(506)), SOURCE, HOST, now),
            Choice::Fill
        );
        assert_eq!(
            choose(since, None, Some(fill(505)), SOURCE, HOST, now),
            Choice::Skip
        );
        // Filled long ago: made again all the same.
        assert_eq!(
            choose(since, None, Some(fill(208)), SOURCE, HOST, now),
            Choice::Fill
        );
        assert_eq!(
            choose(since, None, Some(fill(209)), SOURCE, HOST, now),
            Choice::Skip
        );
    }
}
