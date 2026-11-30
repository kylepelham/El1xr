//! (watchcut, #448) How much of what the kernel's write-watch askings walk in a frame was
//! walked already in that frame (by an earlier submission's asking) and found unchanged both
//! times: the part a cheaper query could leave out (scout r23 #2: trustno1 #3905 measured 99.4%
//! of 8.8 GB a frame unchanged). Sampled: one frame in [`EVERY`] is counted, a map of the 64 KiB
//! pages walked in it; the line gives per-frame figures of the sampled frames.
//!
//! (CPU audit r6 #25) A frame is the presented one (`queue::presented`, as the askings' own
//! frame), not the title's tick; the map holds 64 pages a slot as two bitmasks (it is filled
//! under `JOURNAL.write`).

use super::super::{KERNEL_PAGE, PAGE};
use std::collections::HashMap;

/// 64 KiB pages walked this frame, 64 a slot: walked, and unchanged at the last walk.
type Walked = HashMap<usize, [u64; 2]>;
use std::sync::Mutex;

/// One frame in this many is counted.
const EVERY: u64 = 8;
/// 4 KiB pages to a 64 KiB page.
const SUBS: u64 = (PAGE / KERNEL_PAGE) as u64;

#[derive(Default)]
struct Sample {
    frame: u64,
    walked: Walked,
    /// 4 KiB pages: walked, walked again this frame, walked again and unchanged both times,
    /// found written; askings; frames counted.
    told: [u64; 6],
}

static SAMPLE: Mutex<Option<Sample>> = Mutex::new(None);

/// What [`note`] adds to a sample's counts for one asking of 64 KiB pages `[first, last)` that
/// found the 4 KiB pages at `found` (addresses) written.
fn count(walked: &mut Walked, first: usize, last: usize, found: &[usize]) -> [u64; 4] {
    let mut written: Vec<usize> = found.iter().map(|&at| at / PAGE).collect();
    written.sort_unstable();
    written.dedup();
    let mut w = written.iter().peekable();
    let (mut again, mut wasted) = (0, 0);
    let mut page = first;
    while page < last {
        let slot = walked.entry(page / 64).or_default();
        let end = ((page / 64 + 1) * 64).min(last);
        for page in page..end {
            while w.next_if(|&&n| n < page).is_some() {}
            let clean = w.next_if_eq(&&page).is_none();
            let bit = 1u64 << (page % 64);
            if slot[0] & bit != 0 {
                again += 1;
                if slot[1] & bit != 0 && clean {
                    wasted += 1;
                }
            }
            slot[0] |= bit;
            if clean {
                slot[1] |= bit;
            } else {
                slot[1] &= !bit;
            }
        }
        page = end;
    }
    [(last - first) as u64, again, wasted, found.len() as u64]
}

/// An asking of 64 KiB pages `[first, last)` found the 4 KiB pages at `found` written.
pub(super) fn note(first: usize, last: usize, found: &[usize]) {
    let frame = crate::queue::presented();
    if frame % EVERY != 0 || first >= last {
        return;
    }
    let mut held = SAMPLE.lock().unwrap_or_else(|e| e.into_inner());
    let s = held.get_or_insert_with(Sample::default);
    if s.frame != frame {
        s.frame = frame;
        s.walked.clear();
        s.told[5] += 1;
    }
    let [walked, again, wasted, found] = count(&mut s.walked, first, last, found);
    s.told[0] += walked * SUBS;
    s.told[1] += again * SUBS;
    s.told[2] += wasted * SUBS;
    s.told[3] += found;
    s.told[4] += 1;
}

/// With the asking's lines.
pub(super) fn line() {
    let told = {
        let mut held = SAMPLE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = held.as_mut() else {
            return;
        };
        std::mem::take(&mut s.told)
    };
    let frames = told[5] as f64;
    if frames == 0.0 {
        return;
    }
    let per = |i: usize| told[i] as f64 / frames;
    tracing::info!(
        "write-watch askings walked per frame (1 frame in {EVERY} counted): {:.0} askings over {:.0} pages of 4 KiB \
         ({:.0} MB), {:.0} of them walked already this frame ({:.1}%), {:.0} walked already and unchanged both times \
         ({:.1}%), {:.0} found written",
        per(4),
        per(0),
        per(0) * KERNEL_PAGE as f64 / 1e6,
        per(1),
        100.0 * per(1) / per(0).max(1.0),
        per(2),
        100.0 * per(2) / per(0).max(1.0),
        per(3)
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeats_and_unchanged_repeats_are_told_apart() {
        let mut walked = Walked::new();
        // First walk of pages 10..14: page 11 written.
        assert_eq!(
            count(&mut walked, 10, 14, &[11 * PAGE + 4096]),
            [4, 0, 0, 1]
        );
        // Again over 12..16: 12 and 13 again (13 written now), 14 and 15 new.
        assert_eq!(count(&mut walked, 12, 16, &[13 * PAGE]), [4, 2, 1, 1]);
        // Again over 11..12: 11 was written at its last walk, clean now: again, not wasted.
        assert_eq!(count(&mut walked, 11, 12, &[]), [1, 1, 0, 0]);
        // Across a slot's edge: 60..70 again over 62..66 with 64 written.
        let mut walked = Walked::new();
        assert_eq!(count(&mut walked, 60, 70, &[]), [10, 0, 0, 0]);
        assert_eq!(count(&mut walked, 62, 66, &[64 * PAGE]), [4, 4, 3, 1]);
        assert_eq!(count(&mut walked, 63, 65, &[]), [2, 2, 1, 0]);
    }
}
