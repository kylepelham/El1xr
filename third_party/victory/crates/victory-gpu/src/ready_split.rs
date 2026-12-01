//! (tablereuse, #434) With `VICTORY_TABLE_PROF=1`: where the readiness checks of tables
//! (`draw::readable`, 16-17 ms a frame summed in the dock) go. One line a second:
//! `readiness checks split per frame (VICTORY_TABLE_PROF=1): ...` with, per part, calls and ms:
//! skipped as made ready earlier in the list (`VICTORY_LIST_READABLE_ONCE`), buffer ranges
//! brought up to date, texture reads (host side, upload, state), unordered access, the rest.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

/// Parts of a readiness check.
#[derive(Clone, Copy)]
pub(crate) enum Part {
    /// Made ready earlier in this list, nothing changed since: skipped.
    Skipped,
    /// A buffer view's range brought up to date (found, refreshed).
    Buffer,
    /// A texture's host side, upload and state.
    Texture,
    /// Unordered access (state, twin).
    Unordered,
}
const PARTS: usize = 4;
/// Per part: calls, ns.
static NS: [[AtomicU64; 2]; PARTS] = [const { [const { AtomicU64::new(0) }; 2] }; PARTS];

/// When a part began (`None` without `VICTORY_TABLE_PROF`).
#[inline]
pub(crate) fn now() -> Option<Instant> {
    crate::table_prof::now()
}

/// Part `p`, begun at `began`, ended.
#[inline]
pub(crate) fn part(p: Part, began: Option<Instant>) {
    if let Some(began) = began {
        let c = &NS[p as usize];
        c[0].fetch_add(1, Relaxed);
        c[1].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
    }
}

/// A part timed until dropped (counted only when `counted`).
pub(crate) struct Lap(Option<(Part, Instant)>);

impl Lap {
    #[inline]
    pub(crate) fn new(p: Part, began: Option<Instant>, counted: bool) -> Lap {
        Lap(began.filter(|_| counted).map(|b| (p, b)))
    }
}

impl Drop for Lap {
    #[inline]
    fn drop(&mut self) {
        if let Some((p, began)) = self.0 {
            part(p, Some(began));
        }
    }
}

fn text(c: &[[u64; 2]; PARTS], frames: f64) -> String {
    let names = ["skipped (made ready earlier in the list)", "buffer ranges", "texture reads", "unordered access"];
    names
        .iter()
        .zip(c)
        .map(|(name, &[n, ns])| {
            let each = if n > 0 { ns as f64 / n as f64 } else { 0.0 };
            format!("{name} {:.0} {:.1} ms ({each:.0} ns each)", n as f64 / frames, ns as f64 / 1e6 / frames)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// With the frame line (`draw::bind_split_line`).
pub(crate) fn line(frames: f64) {
    let c: [[u64; 2]; PARTS] = std::array::from_fn(|p| std::array::from_fn(|i| NS[p][i].swap(0, Relaxed)));
    if frames <= 0.0 || c.iter().all(|p| p[0] == 0) {
        return;
    }
    tracing::info!("readiness checks split per frame (VICTORY_TABLE_PROF=1): {}", text(&c, frames));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_names_each_part() {
        let mut c = [[0u64; 2]; PARTS];
        c[1] = [2000, 4_000_000];
        let t = text(&c, 2.0);
        assert!(t.starts_with("skipped (made ready earlier in the list) 0 0.0 ms (0 ns each), buffer ranges 1000 2.0 ms (2000 ns each)"), "{t}");
        assert!(t.ends_with("unordered access 0 0.0 ms (0 ns each)"), "{t}");
    }
}
