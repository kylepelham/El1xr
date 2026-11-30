//! (submitpipe, #480) With `VICTORY_COPY_PROFILE=1` (diagnostics, off by default): how much of
//! what the refreshes copy out of title memory in a frame was copied before in the same frame.
//! "Again" is a 4 KiB page copied into the same host copy a second (or later) time in the frame:
//! the title wrote it again between two refreshes of that copy, so the most a refresh-once-a-frame
//! scheme could save, and what it would leave one submission or more behind. "Also" is a page
//! copied into another copy that holds the same address, the most that sharing one copy between
//! overlapping copies could save. Off, every hook is one cached boolean test.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const PAGE: usize = 4096;

/// Pages copied in the frame `frame`: per (copy, page) and per page the first copy.
#[derive(Default)]
struct Seen {
    frame: u64,
    by_copy: HashSet<(u64, usize)>,
    first_copy: HashMap<usize, u64>,
}

/// What a frame's copies were, against what came before them in the frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tally {
    pub first: u64,
    pub again: u64,
    pub also: u64,
}

impl Seen {
    /// Notes `[from, to)` copied into copy `id` in `frame`; returns the bytes by kind.
    fn note(&mut self, frame: u64, id: u64, from: usize, to: usize) -> Tally {
        if frame != self.frame {
            self.frame = frame;
            self.by_copy.clear();
            self.first_copy.clear();
        }
        let mut t = Tally::default();
        let mut page = from / PAGE * PAGE;
        while page < to {
            let bytes = (to.min(page + PAGE) - from.max(page)) as u64;
            if !self.by_copy.insert((id, page / PAGE)) {
                t.again += bytes;
            } else if *self.first_copy.entry(page / PAGE).or_insert(id) != id {
                t.also += bytes;
            } else {
                t.first += bytes;
            }
            page += PAGE;
        }
        t
    }
}

static SEEN: Mutex<Option<Seen>> = Mutex::new(None);
static BYTES: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// `[from, to)` of title memory was copied into copy `id`.
pub(crate) fn note(id: u64, from: usize, to: usize) {
    if from >= to || !crate::copy_profile::enabled() {
        return;
    }
    let frame = crate::queue::presented();
    let t = SEEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(Seen::default)
        .note(frame, id, from, to);
    BYTES[0].fetch_add(t.first, Relaxed);
    BYTES[1].fetch_add(t.again, Relaxed);
    BYTES[2].fetch_add(t.also, Relaxed);
}

/// With the copy profile's lines.
pub(crate) fn line(frames: f64) {
    if !crate::copy_profile::enabled() || frames <= 0.0 {
        return;
    }
    let [first, again, also] = [0, 1, 2].map(|i| BYTES[i].swap(0, Relaxed) as f64 / 1e6 / frames);
    tracing::info!(
        "copy profile repeats per frame (VICTORY_COPY_PROFILE=1): {first:.1} MB first copied in the frame, \
         {again:.1} MB copied again into the same copy (written again between its refreshes), \
         {also:.1} MB copied into another copy of the same address"
    );
}

#[cfg(test)]
mod tests {
    use super::{Seen, Tally};

    #[test]
    fn repeats_count_by_copy_and_frame() {
        let mut s = Seen::default();
        assert_eq!(
            s.note(1, 7, 0, 8192),
            Tally {
                first: 8192,
                again: 0,
                also: 0
            }
        );
        assert_eq!(
            s.note(1, 7, 4096, 4196),
            Tally {
                first: 0,
                again: 100,
                also: 0
            }
        );
        assert_eq!(
            s.note(1, 9, 0, 6000),
            Tally {
                first: 0,
                again: 0,
                also: 6000
            }
        );
        assert_eq!(
            s.note(1, 7, 8192, 12288),
            Tally {
                first: 4096,
                again: 0,
                also: 0
            }
        );
        assert_eq!(
            s.note(2, 7, 0, 4096),
            Tally {
                first: 4096,
                again: 0,
                also: 0
            },
            "a new frame"
        );
    }
}
