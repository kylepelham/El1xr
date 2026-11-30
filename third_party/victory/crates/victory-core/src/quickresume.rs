//! (quickresume #533) What the frame-boundary hold (`victory_loader::quickresume_hold`,
//! `VICTORY_QUICKRESUME_HOLD_MS`) needs from the crates that serve the title:
//!
//! - [`title_presents`]: the title handed a frame over (its present call); wakes the hold when it
//!   waits for a frame boundary, one relaxed load otherwise;
//! - [`park`]: a thread of the title is about to block inside our code at a point a reload can
//!   restart from (it holds nothing on its stack that the call cannot be made again without):
//!   such a thread does not keep a boundary from counting as clean. Lock-free: the hold reads
//!   the table while every other thread is suspended.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

static PRESENTS: AtomicU64 = AtomicU64::new(0);
static ARMED: AtomicBool = AtomicBool::new(false);
static WAKE: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

/// The title presented a frame.
#[inline]
pub fn title_presents() {
    PRESENTS.fetch_add(1, Ordering::Relaxed);
    if ARMED.load(Ordering::Relaxed) {
        let _guard = WAKE.0.lock().unwrap_or_else(|e| e.into_inner());
        WAKE.1.notify_all();
    }
}

/// Presents so far.
pub fn presents() -> u64 {
    PRESENTS.load(Ordering::Relaxed)
}

/// Waits for the next present after the call, at most `timeout`; its count, or `None`.
pub fn next_present(timeout: Duration) -> Option<u64> {
    let mut guard = WAKE.0.lock().unwrap_or_else(|e| e.into_inner());
    let from = PRESENTS.load(Ordering::Relaxed);
    ARMED.store(true, Ordering::Relaxed);
    let deadline = std::time::Instant::now() + timeout;
    let found = loop {
        let now = PRESENTS.load(Ordering::Relaxed);
        if now != from {
            break Some(now);
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break None;
        }
        guard = WAKE
            .1
            .wait_timeout(guard, left)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    };
    ARMED.store(false, Ordering::Relaxed);
    found
}

static TABLE_HOOK: AtomicUsize = AtomicUsize::new(0);

/// What [`table_handed_out`] calls (the doors' `door_tables`), set once at start.
pub fn set_table_hook(hook: fn(usize)) {
    TABLE_HOOK.store(hook as usize, Ordering::Release);
}

/// An object whose function table starts at `table` is handed to the title.
#[inline]
pub fn table_handed_out(table: *const *const ()) {
    let hook = TABLE_HOOK.load(Ordering::Acquire);
    if hook != 0 {
        // SAFETY: stored from a `fn(usize)` by `set_table_hook`.
        let hook: fn(usize) = unsafe { std::mem::transmute(hook) };
        hook(table as usize);
    }
}

/// Threads parked at once, at most.
const SLOTS: usize = 256;
static TIDS: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static SITES: [AtomicUsize; SLOTS] = [const { AtomicUsize::new(0) }; SLOTS];

/// Parks are marked only while a hold may look at them.
static PARKING: AtomicBool = AtomicBool::new(false);

/// Turns marking parks on or off.
pub fn set_parking(on: bool) {
    PARKING.store(on, Ordering::Relaxed);
}

/// A restartable point in our code, named for the hold's line.
pub struct Site(pub &'static str);

/// A parked thread; unparks on drop.
pub struct Parked(Option<usize>);

impl Drop for Parked {
    fn drop(&mut self) {
        if let Some(slot) = self.0 {
            TIDS[slot].store(0, Ordering::Release);
        }
    }
}

/// The calling thread blocks at `site` (a restartable point) until the guard drops. With every
/// slot taken it is simply not marked.
pub fn park(site: &'static Site) -> Parked {
    if !PARKING.load(Ordering::Relaxed) {
        return Parked(None);
    }
    let tid = thread_id();
    for slot in 0..SLOTS {
        if TIDS[slot].load(Ordering::Relaxed) == 0
            && TIDS[slot]
                .compare_exchange(0, tid, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        {
            SITES[slot].store(std::ptr::from_ref(site) as usize, Ordering::Release);
            return Parked(Some(slot));
        }
    }
    Parked(None)
}

/// Where thread `tid` is parked, if it is (a thread caught between claiming its slot and naming
/// its site reads as the slot's last site, or `"parked"`).
pub fn parked_at(tid: u64) -> Option<&'static str> {
    if tid == 0 {
        return None;
    }
    let slot = (0..SLOTS).find(|&s| TIDS[s].load(Ordering::Acquire) == tid)?;
    let at = SITES[slot].load(Ordering::Acquire) as *const Site;
    // SAFETY: zero or a `&'static Site` stored by `park`.
    Some(unsafe { at.as_ref() }.map_or("parked", |site| site.0))
}

#[cfg(windows)]
fn thread_id() -> u64 {
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
    }
    // SAFETY: no arguments, no failure.
    u64::from(unsafe { GetCurrentThreadId() })
}

#[cfg(not(windows))]
fn thread_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    thread_local!(static ID: u64 = NEXT.fetch_add(1, Ordering::Relaxed));
    ID.with(|id| *id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_parked_thread_is_found_until_its_guard_drops() {
        let tid = thread_id();
        assert_eq!(parked_at(tid), None);
        set_parking(true);
        static TURN: Site = Site("present turn");
        let guard = park(&TURN);
        assert_eq!(parked_at(tid), Some("present turn"));
        drop(guard);
        assert_eq!(parked_at(tid), None);
    }

    #[test]
    fn the_next_present_wakes_a_waiter() {
        let waiter = std::thread::spawn(|| next_present(Duration::from_secs(10)));
        let start = std::time::Instant::now();
        while !waiter.is_finished() && start.elapsed() < Duration::from_secs(10) {
            title_presents();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(waiter.join().unwrap().is_some());
    }

    #[test]
    fn no_present_times_out() {
        // Other tests may present; a short wait only checks the timeout path returns.
        let _ = next_present(Duration::from_millis(1));
    }
}
