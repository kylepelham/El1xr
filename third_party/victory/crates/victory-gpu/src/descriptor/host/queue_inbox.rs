//! The lock of the queue of textures picked by index ([`TextureQueue`]),
//! counted, and (cpuhot, #469) `VICTORY_QUEUE_INBOX=1` (live; off by
//! default): a descriptor write that finds the lock held leaves its part of
//! the queue (a slot written, a slot out) in an inbox instead of waiting, and
//! whoever takes the lock next applies the inbox first.
//!
//! Every taking of the lock ([`QueueLock::lock`]) applies the inbox before it
//! hands the queue out, so whatever reads the queue under its lock sees each
//! write that came before, in the order they came, as if the writer had
//! waited. What is read without the lock is kept honest per slot: a slot with
//! a write in the inbox counts its notes in the high bits of its
//! `slot_flags` ([`PENDING_ONE`]), and while it has any, its flags say it may
//! be in the queue and its marks are not asked ([`pending`]). Applying a
//! write sets the slot's queue flag as the writer would have under the lock.
//!
//! Idea from qlfu's VIctory-NVIDIA PR #3104 (per-heap inbox of TextureQueue
//! writes, there on by default with a CAS handshake); here one mutex-guarded
//! inbox per heap, taken only when the queue's lock is busy, and per-slot
//! counts in the existing flags.
//!
//! The 10 s line `texture queue lock per frame` counts takes, waits and the
//! inbox whether the switch is on or not.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LockResult, Mutex, MutexGuard, TryLockError};

use victory_core::settings::Live;

use super::{SLOT_IN_TEXTURES, TextureQueue};

pub(crate) fn on() -> bool {
    static ON: Live = Live::flag("VICTORY_QUEUE_INBOX");
    #[cfg(test)]
    if let Some(on) = FORCE.with(std::cell::Cell::get) {
        return on;
    }
    ON.get_bool()
}

#[cfg(test)]
thread_local! {
    static FORCE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// One note of a slot's write in the high bits of its `slot_flags`.
pub(super) const PENDING_ONE: u8 = 1 << 4;
/// The bits that count a slot's notes in the inbox (at most 15).
pub(super) const PENDING_MASK: u8 = 0xf0;
/// Notes the inbox holds before the writer that fills it applies them itself.
const INBOX_MOST: usize = 4096;

/// A descriptor write's part of the queue.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Note {
    /// [`TextureQueue::written`]: `(index, frame, due, seen)`.
    Written(u32, u64, u64, bool),
    /// [`TextureQueue::remove`].
    Remove(u32),
}

impl Note {
    fn index(self) -> u32 {
        match self {
            Note::Written(index, ..) | Note::Remove(index) => index,
        }
    }
}

/// Whether slot `index`'s flags hold notes in the inbox.
pub(super) fn pending(flags: &[AtomicU8], index: u32) -> bool {
    flags
        .get(index as usize)
        .is_some_and(|f| f.load(Relaxed) & PENDING_MASK != 0)
}

/// The queue's lock with its inbox.
pub(crate) struct QueueLock {
    queue: Mutex<TextureQueue>,
    inbox: Mutex<Vec<Note>>,
    /// The heap's `slot_flags`.
    flags: Arc<[AtomicU8]>,
}

impl QueueLock {
    pub(super) fn new(queue: TextureQueue, flags: Arc<[AtomicU8]>) -> Self {
        QueueLock {
            queue: Mutex::new(queue),
            inbox: Mutex::new(Vec::new()),
            flags,
        }
    }

    /// The queue, with every note in the inbox applied. Never poisoned (a
    /// poisoned lock is taken as it is, as every caller did).
    pub(crate) fn lock(&self) -> LockResult<MutexGuard<'_, TextureQueue>> {
        let mut queue = match self.queue.try_lock() {
            Ok(queue) => {
                count(TAKEN);
                queue
            }
            Err(TryLockError::WouldBlock) => {
                let waited = std::time::Instant::now();
                let queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                STATS[WAITED].fetch_add(1, Relaxed);
                STATS[WAIT_US].fetch_add(waited.elapsed().as_micros() as u64, Relaxed);
                queue
            }
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
        };
        self.apply_inbox(&mut queue);
        Ok(queue)
    }

    /// A descriptor write's part of the queue: applied now, or with the
    /// switch on and the lock busy, left in the inbox.
    pub(super) fn send(&self, note: Note) {
        if on() && self.flags.get(note.index() as usize).is_some() {
            match self.queue.try_lock() {
                Ok(mut queue) => {
                    count(TAKEN);
                    self.apply_inbox(&mut queue);
                    self.apply(&mut queue, note);
                    return;
                }
                Err(TryLockError::WouldBlock) => {
                    if let Some(full) = self.leave(note) {
                        if full {
                            drop(self.lock());
                        }
                        return;
                    }
                }
                Err(TryLockError::Poisoned(_)) => {}
            }
        }
        let mut queue = self.lock().unwrap_or_else(|e| e.into_inner());
        self.apply(&mut queue, note);
    }

    /// Leaves `note` in the inbox: `None` if its slot already counts all
    /// the notes it can, else whether the inbox is full.
    fn leave(&self, note: Note) -> Option<bool> {
        let flag = &self.flags[note.index() as usize];
        let mut inbox = self.inbox.lock().unwrap_or_else(|e| e.into_inner());
        // Counts only grow under the inbox's lock, so this cannot overflow.
        if flag.load(Relaxed) & PENDING_MASK == PENDING_MASK {
            return None;
        }
        flag.fetch_add(PENDING_ONE, Relaxed);
        inbox.push(note);
        count(SENT);
        Some(inbox.len() >= INBOX_MOST)
    }

    fn apply_inbox(&self, queue: &mut TextureQueue) {
        let notes = {
            let mut inbox = self.inbox.lock().unwrap_or_else(|e| e.into_inner());
            if inbox.is_empty() {
                return;
            }
            std::mem::take(&mut *inbox)
        };
        STATS[APPLIED].fetch_add(notes.len() as u64, Relaxed);
        for &note in &notes {
            self.apply(queue, note);
            // After the note's own flag, so the slot never reads as out
            // while its write waits.
            if let Some(flag) = self.flags.get(note.index() as usize) {
                flag.fetch_sub(PENDING_ONE, Relaxed);
            }
        }
    }

    /// `note` applied, its slot's queue flag with it.
    fn apply(&self, queue: &mut TextureQueue, note: Note) {
        let (index, there) = match note {
            Note::Written(index, frame, due, seen) => {
                queue.written(index, frame, due, seen);
                (index, true)
            }
            Note::Remove(index) => {
                queue.remove(index);
                (index, false)
            }
        };
        if let Some(flag) = self.flags.get(index as usize) {
            if there {
                flag.fetch_or(SLOT_IN_TEXTURES, Relaxed);
            } else {
                flag.fetch_and(!SLOT_IN_TEXTURES, Relaxed);
            }
        }
    }
}

const TAKEN: usize = 0;
const WAITED: usize = 1;
const WAIT_US: usize = 2;
const SENT: usize = 3;
const APPLIED: usize = 4;

static STATS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// Counted by each thread in batches (the lock is taken hundreds of
/// thousands of times in ten seconds, on many threads).
fn count(which: usize) {
    const BATCH: u32 = 64;
    thread_local! {
        static N: std::cell::Cell<[u32; 2]> = const { std::cell::Cell::new([0; 2]) };
    }
    let slot = usize::from(which == SENT);
    N.with(|n| {
        let mut counts = n.get();
        counts[slot] += 1;
        if counts[slot] >= BATCH {
            STATS[which].fetch_add(u64::from(counts[slot]), Relaxed);
            counts[slot] = 0;
        }
        n.set(counts);
    });
}

pub(crate) fn log(frames: f64) {
    let [taken, waited, wait_us, sent, applied] =
        STATS.each_ref().map(|n| n.swap(0, Relaxed) as f64);
    if frames <= 0.0 || taken + waited == 0.0 {
        return;
    }
    tracing::info!(
        "texture queue lock per frame (VICTORY_QUEUE_INBOX={}): {:.0} taken free, {:.1} waited for in {:.3} ms; \
         {:.0} writes left in the inbox as it was held, {:.0} applied from it",
        u8::from(on()),
        taken / frames,
        waited / frames,
        wait_us / frames / 1000.0,
        sent / frames,
        applied / frames,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flags(n: usize) -> Arc<[AtomicU8]> {
        (0..n).map(|_| AtomicU8::new(0)).collect()
    }

    fn forced<T>(on: bool, f: impl FnOnce() -> T) -> T {
        FORCE.with(|c| c.set(Some(on)));
        let out = f();
        FORCE.with(|c| c.set(None));
        out
    }

    #[test]
    fn notes_left_while_held_are_applied_in_order_by_the_next_taker() {
        forced(true, || {
            let flags = flags(8);
            let q = QueueLock::new(TextureQueue::default(), flags.clone());
            let held = q.queue.lock().unwrap();
            // The lock is busy: both go to the inbox, and the slot reads as
            // maybe queued while they wait.
            assert_eq!(q.leave(Note::Written(3, 10, 0, false)), Some(false));
            assert_eq!(q.leave(Note::Remove(3)), Some(false));
            assert_eq!(q.leave(Note::Written(5, 10, 0, false)), Some(false));
            assert!(pending(&flags, 3) && pending(&flags, 5) && !pending(&flags, 4));
            // A holder clearing the flag meanwhile does not hide the wait.
            flags[5].fetch_and(!SLOT_IN_TEXTURES, Relaxed);
            drop(held);
            let queue = q.lock().unwrap();
            assert!(!queue.slot_contains(3), "written then removed");
            assert!(queue.slot_contains(5));
            assert!(!pending(&flags, 3) && !pending(&flags, 5));
            assert_eq!(flags[3].load(Relaxed), 0);
            assert_eq!(flags[5].load(Relaxed), SLOT_IN_TEXTURES);
        });
    }

    #[test]
    fn a_slot_counts_at_most_fifteen_notes() {
        forced(true, || {
            let q = QueueLock::new(TextureQueue::default(), flags(2));
            let _held = q.queue.lock().unwrap();
            for _ in 0..15 {
                assert!(q.leave(Note::Remove(1)).is_some());
            }
            assert_eq!(q.leave(Note::Remove(1)), None);
        });
    }

    #[test]
    fn free_or_off_a_note_is_applied_at_once() {
        for on in [false, true] {
            forced(on, || {
                let flags = flags(4);
                let q = QueueLock::new(TextureQueue::default(), flags.clone());
                q.send(Note::Written(2, 1, 0, false));
                assert!(q.queue.lock().unwrap().slot_contains(2));
                assert_eq!(flags[2].load(Relaxed), SLOT_IN_TEXTURES);
                q.send(Note::Remove(2));
                assert!(!q.queue.lock().unwrap().slot_contains(2));
                assert_eq!(flags[2].load(Relaxed), 0);
            });
        }
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_QUEUE_INBOX", "1", on, false, true);
    }
}
