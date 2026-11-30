//! Lifetimes of the native mirror's buffers against the card (El1xr
//! rtsafe, #518; perfaudit's native RT audit, findings 1, 2 and 6). Each
//! is off by default and needs `VICTORY_NATIVE_BVH=1`; none changes a
//! shader.
//!
//! - `VICTORY_NATIVE_BVH_KEEP_REFS=1`: a top level holds the bottom-level
//!   buffers it was built against (the ones its CPU-read instances named,
//!   or on the card's path every bottom level its table offered). The list
//!   that builds it and every list that traces it hold the top level and
//!   those buffers until the list is reset, which is after the card ran
//!   it: lifetimes follow the host fence, not a count of the title's
//!   presents (`safe::HOLD_FRAMES`).
//! - `VICTORY_NATIVE_BVH_COPY_HOLD=1`: a clone or compaction onto a title
//!   address that had a host structure no longer lets that structure go
//!   at record time: it is buried like the other replacements and kept by
//!   the title's copy list.
//! - `VICTORY_NATIVE_BVH_PUBLISH_AT_SUBMIT=1`: a buffer made for a title
//!   address is named only to the list that builds it until that list is
//!   submitted ([`Pending`]); other lists name the buffer before it (or
//!   none), so no list submitted ahead of the build reads an unbuilt one.
//! - `VICTORY_NATIVE_BVH_VA_LOG=1` (diag): each host structure buffer's
//!   GPU address range when it is made, buried and let go
//!   (`native bvh va:`), to match a DRED page-fault address against.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

fn flag(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| v == "1")
}

/// `VICTORY_NATIVE_BVH_KEEP_REFS=1`.
pub(super) fn keep_refs() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| flag("VICTORY_NATIVE_BVH_KEEP_REFS"))
}

/// `VICTORY_NATIVE_BVH_COPY_HOLD=1`.
pub(super) fn copy_hold() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| flag("VICTORY_NATIVE_BVH_COPY_HOLD"))
}

/// `VICTORY_NATIVE_BVH_PUBLISH_AT_SUBMIT=1`.
pub(super) fn publish_at_submit() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| flag("VICTORY_NATIVE_BVH_PUBLISH_AT_SUBMIT"))
}

/// `VICTORY_NATIVE_BVH_VA_LOG=1`.
pub(super) fn va_log() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| flag("VICTORY_NATIVE_BVH_VA_LOG"))
}

/// A top level's bottom-level buffers, held as one by each list that reads it.
pub(super) type Refs<T> = Arc<Vec<T>>;

/// What a list names for a title address: a buffer and what was recorded
/// into it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Shown<B> {
    pub buffer: B,
    pub built: bool,
    pub top_built: bool,
}

/// A buffer made for a title address by the list `owner` (its host list's
/// address), not yet submitted: what the address named before, to other
/// lists, and that one's bottom levels.
#[derive(Clone, Debug)]
pub(super) struct Pending<T> {
    pub owner: usize,
    pub prev: Option<Shown<T>>,
    pub prev_refs: Option<Refs<T>>,
}

impl<T: Clone> Pending<T> {
    /// What a buffer made by `owner` replaces: what other lists saw of the
    /// entry before (`own`, `refs`, `pending`).
    pub(super) fn replacing(
        owner: usize,
        own: Shown<&T>,
        refs: Option<&Refs<T>>,
        pending: Option<&Pending<T>>,
    ) -> Self {
        match pending {
            Some(p) => Self {
                owner,
                prev: p.prev.clone(),
                prev_refs: p.prev_refs.clone(),
            },
            None => Self {
                owner,
                prev: Some(Shown {
                    buffer: own.buffer.clone(),
                    built: own.built,
                    top_built: own.top_built,
                }),
                prev_refs: refs.cloned(),
            },
        }
    }
}

/// What the list `owner` names of an entry whose own buffer and bottom
/// levels are `own` and `refs`: its own once published, or to the list
/// that builds it; else the previous one, or nothing.
pub(super) fn shown<'a, T>(
    own: Shown<&'a T>,
    refs: Option<&'a Refs<T>>,
    pending: Option<&'a Pending<T>>,
    owner: usize,
) -> Option<(Shown<&'a T>, Option<&'a Refs<T>>)> {
    match pending {
        Some(p) if p.owner != owner => p.prev.as_ref().map(|s| {
            (
                Shown {
                    buffer: &s.buffer,
                    built: s.built,
                    top_built: s.top_built,
                },
                p.prev_refs.as_ref(),
            )
        }),
        _ => Some((own, refs)),
    }
}

/// The title addresses each list made a pending buffer for: published
/// when that list is submitted.
#[derive(Debug, Default)]
pub(super) struct Ledger {
    by_owner: HashMap<usize, Vec<u64>>,
}

impl Ledger {
    /// `title` got a pending buffer of the list `owner`.
    pub(super) fn note(&mut self, owner: usize, title: u64) {
        let titles = self.by_owner.entry(owner).or_default();
        if !titles.contains(&title) {
            titles.push(title);
        }
    }

    /// Whether the list `owner` has something to publish.
    pub(super) fn has(&self, owner: usize) -> bool {
        self.by_owner.contains_key(&owner)
    }

    /// The list `owner` was submitted: the title addresses to publish.
    pub(super) fn take(&mut self, owner: usize) -> Vec<u64> {
        self.by_owner.remove(&owner).unwrap_or_default()
    }

    /// Lists with something pending.
    pub(super) fn lists(&self) -> usize {
        self.by_owner.len()
    }
}

/// Clears `pending` when it is `owner`'s (its list was submitted). Returns
/// whether it was.
pub(super) fn publish<T>(pending: &mut Option<Pending<T>>, owner: usize) -> bool {
    if pending.as_ref().is_some_and(|p| p.owner == owner) {
        *pending = None;
        return true;
    }
    false
}

/// The bottom levels a top level built on the card holds: every entry its
/// table offered, which is each built bottom level. `entries` gives
/// (built, a top level, buffer).
pub(super) fn bottom_refs<'a, T: Clone + 'a>(
    entries: impl Iterator<Item = (bool, bool, &'a T)>,
) -> Vec<T> {
    entries
        .filter(|(built, top, _)| *built && !*top)
        .map(|(.., b)| b.clone())
        .collect()
}

/// What a list that traces a top level holds: the top level (`keep`) and
/// its bottom levels (`share`, one handle for all).
pub(super) fn hold_traced<T, R: Clone>(
    top: &T,
    refs: Option<&R>,
    mut keep: impl FnMut(&T),
    mut share: impl FnMut(R),
) {
    keep(top);
    if let Some(r) = refs {
        share(r.clone());
    }
}

/// Which of a buffer's events a `native bvh va:` line tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Event {
    /// Made for a title address (or as a scratch arena).
    Create,
    /// No structure names it any more; held for lists that may still read it.
    Bury,
    /// The store let go of it: freed once no list holds it.
    Release,
}

/// One `native bvh va:` line: the event, the buffer's range
/// `[va, va + size)`, its title address (0: scratch or held) and the frame.
pub(super) fn va_line(
    event: Event,
    kind: &str,
    title: u64,
    va: u64,
    size: u64,
    frame: u64,
) -> String {
    format!(
        "{event:?} {kind} title={title:#x} va=[{va:#x},{:#x}) size={size} frame={frame}",
        va.saturating_add(size)
    )
}

/// Logs [`va_line`] when `VICTORY_NATIVE_BVH_VA_LOG=1`.
pub(super) fn say(event: Event, kind: &str, title: u64, va: u64, size: u64, frame: u64) {
    if va_log() {
        tracing::info!(
            "native bvh va: {}",
            va_line(event, kind, title, va, size, frame)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_by_default() {
        for name in [
            "VICTORY_NATIVE_BVH_KEEP_REFS",
            "VICTORY_NATIVE_BVH_COPY_HOLD",
            "VICTORY_NATIVE_BVH_PUBLISH_AT_SUBMIT",
            "VICTORY_NATIVE_BVH_VA_LOG",
        ] {
            assert!(std::env::var_os(name).is_none(), "{name}");
        }
        assert!(!keep_refs() && !copy_hold() && !publish_at_submit() && !va_log());
    }

    fn own(b: &u32) -> Shown<&u32> {
        Shown {
            buffer: b,
            built: true,
            top_built: true,
        }
    }

    #[test]
    fn a_pending_buffer_is_named_only_to_its_list() {
        let old_refs = Arc::new(vec![5u32]);
        let new_refs = Arc::new(vec![6u32]);
        let p = Pending::replacing(10, own(&1), Some(&old_refs), None);
        let of = |owner| {
            shown(own(&2), Some(&new_refs), Some(&p), owner)
                .map(|(s, r)| (*s.buffer, r.map(|r| r[0])))
        };
        assert_eq!(of(10), Some((2, Some(6))), "its own list");
        assert_eq!(of(11), Some((1, Some(5))), "another list: the one before");
        let fresh = Pending::<u32> {
            owner: 10,
            prev: None,
            prev_refs: None,
        };
        assert!(
            shown(own(&2), None, Some(&fresh), 11).is_none(),
            "a new address: nothing yet"
        );
        assert_eq!(
            shown(own(&2), None, None, 11).map(|(s, _)| *s.buffer),
            Some(2),
            "published"
        );
        // Replaced again before the submission: others still see the first.
        let again = Pending::replacing(10, own(&2), Some(&new_refs), Some(&p));
        assert_eq!(again.prev.map(|s| s.buffer), Some(1));
    }

    #[test]
    fn a_list_publishes_its_own_pending_buffers_at_submit() {
        let mut l = Ledger::default();
        l.note(10, 0x100);
        l.note(10, 0x200);
        l.note(10, 0x100);
        l.note(11, 0x300);
        assert!(l.has(10) && l.has(11) && !l.has(12));
        assert_eq!(l.lists(), 2);
        assert_eq!(l.take(10), vec![0x100, 0x200]);
        assert!(l.take(10).is_empty(), "a second submission: nothing left");
        assert!(!l.has(10));
        let mut mine = Some(Pending::<u32> {
            owner: 10,
            prev: None,
            prev_refs: None,
        });
        assert!(!publish(&mut mine, 11), "another list's submission");
        assert!(mine.is_some());
        assert!(publish(&mut mine, 10));
        assert!(mine.is_none());
    }

    #[test]
    fn a_top_level_built_on_the_card_holds_every_built_bottom_level() {
        let (a, b, c, t) = (1u32, 2u32, 3u32, 9u32);
        let entries = [
            (true, false, &a),
            (true, false, &b),
            (false, false, &c),
            (true, true, &t),
        ];
        assert_eq!(bottom_refs(entries.into_iter()), vec![1, 2]);
    }

    #[test]
    fn a_trace_holds_its_top_level_and_bottom_levels_until_its_list_is_done() {
        let refs = Arc::new(vec![1u32, 2]);
        let mut kept = Vec::new();
        let mut shared: Vec<Refs<u32>> = Vec::new();
        hold_traced(&7u32, Some(&refs), |t| kept.push(*t), |r| shared.push(r));
        assert_eq!(kept, [7]);
        assert_eq!(
            Arc::strong_count(&refs),
            2,
            "the list holds the bottom levels"
        );
        drop(refs);
        assert_eq!(
            *shared[0],
            [1, 2],
            "and they outlive the store's own handle"
        );
    }

    #[test]
    fn va_lines_give_the_range() {
        assert_eq!(
            va_line(Event::Bury, "bottom", 0x1000, 0x2_0000, 0x300, 5),
            "Bury bottom title=0x1000 va=[0x20000,0x20300) size=768 frame=5"
        );
    }
}
