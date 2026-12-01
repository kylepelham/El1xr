//! (heappass, #481) `VICTORY_HEAP_SYNC_LEFT_MEMO=1` (Live, off by default): the heap-sync
//! scan remembers, per heap and slot range, the frame in which every slot of the range was
//! found left to its draws, and asks no slot of it again in that frame (CPU audit r6 #18).
//!
//! Each of some 40 heap-sync passes a frame asked every slot of each page handed back
//! (`HostHeap::not_left_to_draws`, two atomic loads a slot): 421,000 slots a frame at the
//! dock, 88.5% of them left, mostly on the same pages each pass. A slot is left while a table
//! read or bound it lately; those stamps are only ever set to the frame being recorded, so a
//! range found all left stays so for the rest of the frame, and the slots asked come out the
//! same (none). The retry the range asks for (`retry_at`, `VICTORY_TABLED_ALL`) is the one
//! found at its first scan in the frame: no later than the one a scan now would give, so a
//! retry may come sooner, never later. The memory is let go when the frame changes.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::HostHeap;

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_HEAP_SYNC_LEFT_MEMO");

#[cfg(test)]
thread_local! {
    static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

fn on() -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED.with(std::cell::Cell::get) {
        return forced;
    }
    ON.get_bool()
}

/// Ranges found all left in frame `frame`: (heap, first slot, end) -> retry frame.
#[derive(Default)]
struct Memo {
    frame: u64,
    left: HashMap<(u64, u64, u64), u64>,
}

static MEMO: Mutex<Option<Memo>> = Mutex::new(None);

/// Since the last line: ranges asked; of them answered from memory; slots not asked.
static COUNTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// [`HostHeap::not_left_to_draws_in`] in frame `frame`, from memory when the switch is on and
/// the range was found all left in this frame already.
pub(super) fn not_left(
    host: &HostHeap,
    slots: std::ops::Range<u64>,
    out: &mut Vec<u32>,
    frame: u64,
    retry_at: Option<&mut u64>,
) {
    if !on() || slots.is_empty() {
        host.not_left_to_draws_in(slots, out, frame, retry_at);
        return;
    }
    COUNTS[0].fetch_add(1, Relaxed);
    let key = (host.id(), slots.start, slots.end);
    let known = {
        let mut memo = MEMO.lock().unwrap_or_else(|e| e.into_inner());
        let memo = memo.get_or_insert_with(Memo::default);
        if memo.frame != frame {
            memo.frame = frame;
            memo.left.clear();
        }
        memo.left.get(&key).copied()
    };
    if let Some(retry) = known {
        out.clear();
        if let Some(at) = retry_at {
            *at = (*at).min(retry);
        }
        let n = slots
            .end
            .min(u64::from(host.count))
            .saturating_sub(slots.start);
        super::COPIED_TABLED.fetch_add(n, Relaxed);
        COUNTS[1].fetch_add(1, Relaxed);
        COUNTS[2].fetch_add(n, Relaxed);
        return;
    }
    let mut retry = u64::MAX;
    host.not_left_to_draws_in(slots, out, frame, Some(&mut retry));
    if let Some(at) = retry_at {
        *at = (*at).min(retry);
    }
    if out.is_empty() {
        let mut memo = MEMO.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(memo) = memo.as_mut()
            && memo.frame == frame
        {
            memo.left.insert(key, retry);
        }
    }
}

/// Every 10 s from the heap-sync scan, when the switch is on.
pub(crate) fn line() {
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    if !on() {
        return;
    }
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    match *last {
        Some(at) if now.duration_since(at) < std::time::Duration::from_secs(10) => return,
        _ => *last = Some(now),
    }
    drop(last);
    let [asked, known, slots] = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    tracing::info!(
        "heap-sync left memo (VICTORY_HEAP_SYNC_LEFT_MEMO=1): {asked} ranges asked in 10 s, {known} known all left, {slots} slots not asked again"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_HEAP_SYNC_LEFT_MEMO", "1", on, false, true);
    }

    /// Ranges of a heap asked again and again in a frame while draws read tables (stamps set
    /// to the frame only): with the memory, each answer is the one without it.
    #[test]
    fn the_slots_asked_are_the_same_from_memory() {
        let Some(mut heap) = HostHeap::new(false, 4096) else {
            return; // no host GPU
        };
        heap.table_any = (0..4096).map(|_| AtomicU32::new(0)).collect();
        let mut seed = 0x1234_5678_9abc_def1u64;
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let mut hits = 0;
        for frame in 1000..1012u64 {
            for _ in 0..200 {
                // Draws read tables: whole ranges at times, so that some are all left.
                let from = next(4096) as u32;
                let len = if next(3) == 0 { 256 } else { next(8) as u32 };
                for i in from..(from + len).min(4096) {
                    heap.tabled_in(i, false, frame);
                }
                let start = next(16) * 256;
                let range = start..start + 256;
                let (mut want, mut got) = (Vec::new(), Vec::new());
                FORCED.with(|c| c.set(Some(false)));
                not_left(&heap, range.clone(), &mut want, frame, None);
                FORCED.with(|c| c.set(Some(true)));
                let before = COUNTS[1].load(Relaxed);
                not_left(&heap, range, &mut got, frame, None);
                hits += usize::from(COUNTS[1].load(Relaxed) > before);
                FORCED.with(|c| c.set(None));
                assert_eq!(got, want, "frame {frame}");
            }
        }
        assert!(hits > 0, "some ranges answered from memory");
    }
}
