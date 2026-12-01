//! `VICTORY_HEAP_MIRROR_POOL=<slots>` (restart; heapmirror, #479; 0 default = off, needs
//! `VICTORY_HEAP_MIRROR=2`): host slots for views no low title slot holds any more.
//!
//! A ring slot names a view by its token (`[VIEW_TAG, index, generation]`). When the title has
//! since rewritten the low slot the view was made in, the mirror has no host slot showing it
//! (`Miss::Orphan`) and the table was made afresh. The pool keeps such views in a range of
//! dynamic host slots taken once, keyed by token: a token names one view for as long as its
//! generation holds, so a pooled slot is never stale. Only reuse needs a guard: a slot is given
//! to another token only when no bind has used it for [`GUARD_FRAMES`] frames (lists in flight
//! lag the frame being built by fewer); with no such slot the table is made afresh as before.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, RwLock};

use crate::heap_mirror::Record;

/// Frames a pooled slot stays its token's after its last bind.
pub(crate) const GUARD_FRAMES: u64 = 8;

/// The switch: pool slots (0 off), at most a quarter of the dynamic range.
pub(crate) fn slots() -> u32 {
    static SLOTS: OnceLock<u32> = OnceLock::new();
    *SLOTS.get_or_init(|| {
        std::env::var("VICTORY_HEAP_MIRROR_POOL")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .unwrap_or(0)
            .min(crate::descriptor::host::DYNAMIC / 4)
    })
}

/// What [`Pool::get`] did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Got {
    /// Already pooled: the slot.
    Hit(u32),
    /// Given a slot that must be made from the view now.
    Made(u32),
    /// Every slot was used within the guard.
    Full,
}

/// The pool of one mirror, apart from the card: pool indices `0..size`.
pub(crate) struct Pool {
    by_token: RwLock<HashMap<Record, u32>>,
    used: Box<[AtomicU64]>,
    alloc: Mutex<(u32, Vec<Option<Record>>)>,
}

impl Pool {
    pub(crate) fn new(size: u32) -> Self {
        Self {
            by_token: RwLock::new(HashMap::new()),
            used: (0..size).map(|_| AtomicU64::new(0)).collect(),
            alloc: Mutex::new((0, vec![None; size as usize])),
        }
    }

    /// The pool index of `token` at frame `now` (frames count from 1).
    pub(crate) fn get(&self, token: &Record, now: u64) -> Got {
        if let Some(&i) = self
            .by_token
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(token)
        {
            self.used[i as usize].store(now, Relaxed);
            return Got::Hit(i);
        }
        let size = self.used.len() as u32;
        if size == 0 {
            return Got::Full;
        }
        let mut alloc = self.alloc.lock().unwrap_or_else(|e| e.into_inner());
        // Another thread may have pooled it meanwhile.
        if let Some(&i) = self
            .by_token
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(token)
        {
            self.used[i as usize].store(now, Relaxed);
            return Got::Hit(i);
        }
        let (next, owners) = &mut *alloc;
        let i = *next;
        let last = self.used[i as usize].load(Relaxed);
        if owners[i as usize].is_some() && last + GUARD_FRAMES > now {
            return Got::Full;
        }
        let mut by_token = self.by_token.write().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = owners[i as usize].take() {
            by_token.remove(&old);
        }
        by_token.insert(*token, i);
        owners[i as usize] = Some(*token);
        self.used[i as usize].store(now, Relaxed);
        *next = (i + 1) % size;
        Got::Made(i)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(k: u32) -> Record {
        [crate::descriptor::VIEW_TAG, k, 1]
    }

    #[test]
    fn a_token_keeps_its_slot_and_a_slot_waits_out_the_guard_before_reuse() {
        let pool = Pool::new(2);
        assert_eq!(pool.get(&token(1), 10), Got::Made(0));
        assert_eq!(pool.get(&token(2), 10), Got::Made(1));
        assert_eq!(pool.get(&token(1), 11), Got::Hit(0));
        // both used within the guard: the third token waits (made afresh)
        assert_eq!(pool.get(&token(3), 12), Got::Full);
        // slot 0 last used at 11: free from 11 + GUARD_FRAMES
        assert_eq!(pool.get(&token(3), 11 + GUARD_FRAMES - 1), Got::Full);
        assert_eq!(pool.get(&token(3), 11 + GUARD_FRAMES), Got::Made(0));
        // the evicted token is no longer pooled: it takes the next slot past its guard
        assert_eq!(pool.get(&token(1), 11 + GUARD_FRAMES), Got::Made(1));
        assert_eq!(pool.get(&token(3), 30), Got::Hit(0));
    }

    #[test]
    fn an_empty_pool_is_always_full() {
        assert_eq!(Pool::new(0).get(&token(1), 5), Got::Full);
    }
}
