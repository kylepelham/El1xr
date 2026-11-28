//! (racefix, #57) `VICTORY_PRESENT_BESIDE=1` (Live; off by default): the swap chain's Present,
//! with the pacing hold before it (`VICTORY_PRESENT_SMOOTH`, `_CAP`), runs on a thread of its
//! own, `victory-present`, instead of on `victory-submit`, the one thread that prepares and sends
//! every submission.
//!
//! Why (Part AB base runs 06_b0 / 09_b0b, about 20 fps in the world): a present the title makes
//! is a job (`queue.rs` `present`); while it waits its turn every submission of the next frame is
//! kept aside (`queue.rs` `later`, `hold`, `LATER.pending`) and only goes into the queues' lines
//! after the whole present has run (`present_later`). That present sleeps in the smoothing hold
//! (`pacing.rs`): 13.8 and 15.2 ms a frame on average in those runs, 70-73% of frames held. So the
//! next frame's preparing (16-22 ms on `preparing breakdown`) only starts after the sleep, and
//! the card idles behind it (`the card's clock`: 11.4 ms a frame idle "while the submitting thread
//! was working").
//!
//! With the switch the present job records the frame's copy into the back buffer and hands it
//! to the send thread as before, then hands "hold, then Present" here and returns. The next
//! frame's submissions are prepared and sent during the hold.
//!
//! Order rules (what the card and the title see is as before):
//! 1. The Present comes after the frame's copy on the host queue: the job takes a ticket of the
//!    send thread (`send_thread::ticket`, the jobs handed over so far, the copy among them) and
//!    waits for those jobs only (`send_thread::wait_ticket`), as the inline Present waited for
//!    all of them (`wait_idle`). Later jobs (the next frame's lists) may reach the queue first;
//!    they never touch our back buffers, so only the flip waits for them.
//! 2. One Present at a time: the next present's recording ([`wait`] in `Host::present`, before
//!    `ResizeBuffers` and `GetCurrentBackBufferIndex`) waits until the last one has returned, so
//!    the back buffer it copies into is the right one and never the one being shown.
//! 3. Nothing else waits for this thread: `send_thread::wait_idle` (the relay's fetches,
//!    submissions not sent ahead, tile mappings) does not count it, so landings of what flights
//!    wrote (bottom-of-pipe writes the title polls, copy-backs) are never held behind the sleep.
//! 4. Presents with DLSS frame generation, the frame generation proxy or
//!    `VICTORY_PRESENT_OWN_FRAME` stay inline, as do all presents when the thread cannot be made.
//!
//! Not in any shader or pipeline key.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Instant;

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_PRESENT_BESIDE");

/// A present's work for the thread.
pub(crate) type Job = Box<dyn FnOnce() + Send>;

/// Whether this present goes to the thread.
pub(crate) fn wanted() -> bool {
    ON.get_bool()
        && !crate::dlssg::active()
        && !crate::framegen::active()
        && crate::present_own::level() == 0
}

/// Since the last line: presents handed over, microseconds the thread spent in them, waits of
/// the next present for the last one that found it outstanding, microseconds of those waits.
static STATS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

struct Slot {
    job: Option<Job>,
    outstanding: bool,
}

/// One present at a time and the thread that runs it.
pub(crate) struct Beside {
    slot: Mutex<Slot>,
    work: Condvar,
    idle: Condvar,
    started: OnceLock<bool>,
    name: &'static str,
}

impl Beside {
    pub(crate) const fn new(name: &'static str) -> Beside {
        Beside {
            slot: Mutex::new(Slot {
                job: None,
                outstanding: false,
            }),
            work: Condvar::new(),
            idle: Condvar::new(),
            started: OnceLock::new(),
            name,
        }
    }

    /// Hands `job` to the thread (after the last one has run), making the thread on the first
    /// call; `Err(job)` when it could not be made: the caller runs it.
    pub(crate) fn hand(&'static self, job: Job) -> Result<(), Job> {
        let started = *self.started.get_or_init(|| {
            match std::thread::Builder::new().name(self.name.into()).spawn(move || self.worker()) {
                Ok(_) => true,
                Err(e) => {
                    tracing::warn!(error = %e, "no thread to present on: presents stay inline (VICTORY_PRESENT_BESIDE=1)");
                    false
                }
            }
        });
        if !started {
            return Err(job);
        }
        self.wait();
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        slot.job = Some(job);
        slot.outstanding = true;
        drop(slot);
        self.work.notify_one();
        STATS[0].fetch_add(1, Relaxed);
        Ok(())
    }

    /// Returns once no present is outstanding (at once when none is).
    pub(crate) fn wait(&self) {
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        if !slot.outstanding {
            return;
        }
        let began = Instant::now();
        while slot.outstanding {
            slot = self.idle.wait(slot).unwrap_or_else(|e| e.into_inner());
        }
        drop(slot);
        STATS[2].fetch_add(1, Relaxed);
        STATS[3].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
    }

    fn worker(&'static self) {
        loop {
            let job = {
                let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(job) = slot.job.take() {
                        break job;
                    }
                    slot = self.work.wait(slot).unwrap_or_else(|e| e.into_inner());
                }
            };
            let began = Instant::now();
            // A present that panics still frees the next one (rule 2 never waits for good).
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).is_err();
            STATS[1].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
            self.slot
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .outstanding = false;
            self.idle.notify_all();
            if panicked {
                tracing::warn!("a present panicked on its own thread (VICTORY_PRESENT_BESIDE=1)");
            }
        }
    }
}

static PRESENT: Beside = Beside::new("victory-present");

/// Hands a present to `victory-present` ([`Beside::hand`]).
pub(crate) fn hand(job: Job) -> Result<(), Job> {
    PRESENT.hand(job)
}

/// Waits for the last present handed over, if one is outstanding (rule 2).
pub(crate) fn wait() {
    PRESENT.wait();
}

/// The swap chain, handed to `victory-present` (rule 2 keeps one thread at it at a time).
pub(crate) struct Chain(windows::Win32::Graphics::Dxgi::IDXGISwapChain3);

// SAFETY: DXGI swap chains may be called from any thread; rule 2 keeps calls from overlapping.
unsafe impl Send for Chain {}

impl Chain {
    pub(crate) fn new(chain: &windows::Win32::Graphics::Dxgi::IDXGISwapChain3) -> Chain {
        Chain(chain.clone())
    }

    pub(crate) fn get(&self) -> &windows::Win32::Graphics::Dxgi::IDXGISwapChain3 {
        &self.0
    }
}

/// The line for a window of `frames` presents (with the pacing line), when the switch is on.
pub(crate) fn line(frames: usize) {
    let s: [u64; 4] = std::array::from_fn(|i| STATS[i].swap(0, Relaxed));
    if s[0] == 0 && !ON.get_bool() {
        return;
    }
    let frames = frames.max(1) as f64;
    tracing::info!(
        "present beside (VICTORY_PRESENT_BESIDE=1): {:.2} presents a frame on victory-present, {:.2} ms a frame there (hold and Present), \
         the next present waited for the last {:.2} times a frame, {:.2} ms a frame",
        s[0] as f64 / frames,
        s[1] as f64 / 1e3 / frames,
        s[2] as f64 / frames,
        s[3] as f64 / 1e3 / frames,
    );
}

#[cfg(test)]
#[path = "present_beside_tests.rs"]
mod tests;
