//! (submitpipe, #480; scout r25 P1, trustno1 PR #4206 by Lyrnc, idea port) `VICTORY_SCOPED_WRITES=1`
//! (Live, off by default): a title buffer copy the submission does on the CPU (`Step::Copy`)
//! flushes only the pending refreshes it overlaps (as `VICTORY_SCOPED_FLUSH`, which this turns
//! on for the copy too) and forgets only the textures checked this submission whose title
//! memory it writes, not all of them.
//!
//! Without it every such copy empties `Batch::textures`, so each texture a later list of the
//! submission samples is checked again (its memory hashed or compared whole). Upstream measured
//! turning the camera: the title's buffer copies went from 7-8 to 12-13 a frame, the submitting
//! thread's flushes from 44 to 57 and the texture checks of all threads from 7 to 9-12 ms, and
//! fps from 21.5-23.9 to 15.3-18.2 (RTX 5080 + 9800X3D).
//!
//! A texture is forgotten when its title memory meets the bytes written, or one of the 64 KiB
//! pages that show the same physical memory at another address (`crate::inplace::pages_of`), or
//! when its memory was not noted (checked before the switch went on), or when the write meets
//! more views than [`crate::watch::MANY_VIEWS`]. Work of ours that may write anywhere
//! (`Step::Run`) still forgets everything (`Batch::title_written`). Not in any key.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::Batch;

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_SCOPED_WRITES");

pub(super) fn on() -> bool {
    ON.get_bool()
}

/// Since the last line: scoped copies, textures kept past them, textures forgotten.
static STATS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

const K64: usize = 64 << 10;

fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// The title memory a write of `[dst, end)` changes: itself, and every 64 KiB page showing the
/// same physical pages elsewhere; `None` if too many to say (forget everything).
fn written(
    dst: usize,
    end: usize,
    views: impl Fn(usize, usize) -> Vec<(usize, usize)>,
    pages_of: impl Fn(usize) -> Vec<usize>,
) -> Option<Vec<(usize, usize)>> {
    let mut out = vec![(dst, end)];
    for (base, bytes) in views(dst, end) {
        let first = dst.max(base) / K64 * K64;
        let last = end.min(base.saturating_add(bytes));
        let mut page = first;
        while page < last {
            let aliases = pages_of(page);
            if aliases.len() > crate::watch::MANY_VIEWS {
                return None;
            }
            out.extend(
                aliases
                    .into_iter()
                    .filter(|&a| a != page)
                    .map(|a| (a, a + K64)),
            );
            page += K64;
        }
    }
    Some(out)
}

/// Of `textures` (keys, each with its title memory if noted), those that stay checked past a
/// write of `written` (`None`: none stay).
fn kept(
    textures: impl Iterator<Item = usize>,
    spans: &crate::bind_hash::Map<usize, (usize, usize)>,
    written: Option<&[(usize, usize)]>,
) -> Vec<usize> {
    let Some(written) = written else {
        return Vec::new();
    };
    textures
        .filter(|key| {
            spans
                .get(key)
                .is_some_and(|&s| !written.iter().any(|&w| overlaps(s, w)))
        })
        .collect()
}

impl Batch {
    /// `texture_due` for a title texture's staging buffer, noting its title memory with the
    /// switch on.
    pub(super) fn texture_due_staged(&mut self, staging: &Arc<crate::texture::Staging>) -> bool {
        let due = self.texture_due(staging);
        if due && on() {
            let (at, bytes) = staging.memory();
            self.texture_spans.insert(
                Arc::as_ptr(staging) as usize,
                (at, at.saturating_add(bytes)),
            );
        }
        due
    }

    /// After a scoped title copy of `len` bytes to `dst`: forgets the textures it may have
    /// changed (all of them with the switch off).
    pub(super) fn forget_written(&mut self, dst: usize, len: usize) {
        if !on() {
            self.textures.clear();
            self.texture_spans.clear();
            return;
        }
        let end = dst.saturating_add(len);
        let written = written(
            dst,
            end,
            crate::inplace::views_between,
            crate::inplace::pages_of,
        );
        let keep = kept(
            self.textures.iter().copied(),
            &self.texture_spans,
            written.as_deref(),
        );
        STATS[0].fetch_add(1, Relaxed);
        STATS[1].fetch_add(keep.len() as u64, Relaxed);
        STATS[2].fetch_add((self.textures.len() - keep.len()) as u64, Relaxed);
        self.textures.clear();
        self.textures.extend(keep);
        self.texture_spans.retain(|k, _| self.textures.contains(k));
    }
}

/// Once per frame line.
pub(super) fn line(frames: f64) {
    let [n, keep, gone] = [0, 1, 2].map(|i| STATS[i].swap(0, Relaxed) as f64 / frames);
    if on() {
        tracing::info!(
            "scoped writes per frame (VICTORY_SCOPED_WRITES=1): {n:.1} title copies, {keep:.0} checked textures kept past them, {gone:.0} forgotten"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: usize = 0x4000_0000;

    fn no_views(_: usize, _: usize) -> Vec<(usize, usize)> {
        Vec::new()
    }

    fn spans(items: &[(usize, (usize, usize))]) -> crate::bind_hash::Map<usize, (usize, usize)> {
        items.iter().copied().collect()
    }

    /// A copy forgets the textures whose memory it writes, those whose memory was not noted,
    /// and keeps the rest.
    #[test]
    fn only_textures_the_write_meets_are_forgotten() {
        let s = spans(&[
            (1, (BASE, BASE + 0x1000)),
            (2, (BASE + 0x8000, BASE + 0x9000)),
        ]);
        let w = written(BASE + 0x800, BASE + 0x900, no_views, |_| Vec::new());
        let mut keep = kept([1, 2, 3].into_iter(), &s, w.as_deref());
        keep.sort_unstable();
        assert_eq!(keep, vec![2], "1 is written, 3 has no noted memory");
        // Touching ends do not meet.
        let w = written(BASE + 0x1000, BASE + 0x8000, no_views, |_| Vec::new());
        assert_eq!(kept([1, 2].into_iter(), &s, w.as_deref()).len(), 2);
        // Too many views: nothing is kept.
        assert!(kept([2].into_iter(), &s, None).is_empty());
    }

    /// A write through one view forgets a texture read through another view of the same pages.
    #[test]
    fn a_write_through_an_alias_forgets_the_texture_elsewhere() {
        let other = BASE + 0x100_0000;
        let views = |_: usize, _: usize| vec![(BASE, 2 * K64)];
        let pages_of = |p: usize| vec![p, p - BASE + other];
        let w = written(BASE + K64 + 8, BASE + K64 + 16, views, pages_of).unwrap();
        assert!(w.contains(&(other + K64, other + 2 * K64)));
        let s = spans(&[
            (1, (other + K64 + 0x100, other + K64 + 0x200)),
            (2, (other, other + 0x100)),
        ]);
        assert_eq!(kept([1, 2].into_iter(), &s, Some(&w)), vec![2]);
        let many = |p: usize| vec![p; crate::watch::MANY_VIEWS + 1];
        assert!(written(BASE, BASE + 8, views, many).is_none());
    }

    /// With the switch off a scoped copy forgets every texture, as before.
    #[test]
    fn off_everything_is_forgotten() {
        if std::env::var_os("VICTORY_SCOPED_WRITES").is_some() {
            return;
        }
        let mut batch = Batch::default();
        let a = Arc::new(1u32);
        assert!(batch.texture_due(&a));
        batch
            .texture_spans
            .insert(Arc::as_ptr(&a) as usize, (BASE, BASE + 8));
        batch.forget_written(BASE + 0x10_0000, 8);
        assert!(batch.texture_due(&a), "due again");
    }
}
