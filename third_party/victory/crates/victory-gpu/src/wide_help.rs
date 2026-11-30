//! (submitpipe, #480) `VICTORY_FLUSH_HELP=1` (Live, off by default): while the submitting
//! thread waits for the refreshes that run beside the preludes (`host_flush_beside`), it takes
//! pieces of the wide work running then ([`crate::shadow::wide_chunks`]) instead of sleeping.
//!
//! The refreshes of a submission's last flush are CPU-bound on the kept threads: at the dock
//! the submitting thread waited 7.5-13 ms a frame for them ("waited for the refreshes after
//! them"). The pieces are the same calls, each claimed once from the same counter, so what
//! runs and what each piece does are unchanged; only one more thread takes them. A piece is
//! claimed after the helper is counted ([`Open::active`]), so the work that offered it waits
//! for it before it returns. The helper runs a piece as a job of the wide work
//! (`crate::shadow::as_wide_job`): wide work it asks for runs inline, as on a kept thread.
//! The refreshes take no lock the submitting thread holds there (they already ran beside it
//! on another thread while it held them). Not in any key.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_FLUSH_HELP");

pub(crate) fn on() -> bool {
    ON.get_bool()
}

type Work = Arc<dyn Fn(usize, usize) + Send + Sync>;

/// Wide work others may take pieces of.
pub(crate) struct Open {
    next: Arc<AtomicUsize>,
    total: usize,
    chunk: usize,
    work: Work,
    /// Helpers inside [`Open::help`] (counted before they claim).
    active: AtomicUsize,
}

impl Open {
    /// Claims and runs pieces until none are left; returns how many it ran.
    fn help(&self, run: &dyn Fn(&dyn Fn())) -> usize {
        self.active.fetch_add(1, Ordering::SeqCst);
        let mut ran = 0;
        loop {
            let start = self.next.fetch_add(self.chunk, Ordering::SeqCst);
            if start >= self.total {
                break;
            }
            let end = (start + self.chunk).min(self.total);
            run(&|| (self.work)(start, end));
            ran += 1;
        }
        self.active.fetch_sub(1, Ordering::SeqCst);
        ran
    }
}

/// The wide work offered now (the outermost one).
static SLOT: Mutex<Option<Arc<Open>>> = Mutex::new(None);

/// Pieces run by helpers, and their us, since the last line.
static STATS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Taken back when dropped: the slot is emptied and every helper inside it has finished.
pub(crate) struct Offered(Arc<Open>);

impl Drop for Offered {
    fn drop(&mut self) {
        {
            let mut slot = SLOT.lock().unwrap_or_else(|e| e.into_inner());
            if slot.as_ref().is_some_and(|o| Arc::ptr_eq(o, &self.0)) {
                *slot = None;
            }
        }
        while self.0.active.load(Ordering::SeqCst) != 0 {
            std::hint::spin_loop();
            std::thread::yield_now();
        }
    }
}

thread_local! {
    static OFFERS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with the wide work it starts offered to helpers (the refreshes beside the preludes).
pub(crate) fn offering<R>(f: impl FnOnce() -> R) -> R {
    let was = OFFERS.with(|c| c.replace(true));
    let back = f();
    OFFERS.with(|c| c.set(was));
    back
}

/// Offers the pieces `[0, total)` in `chunk`s, claimed from `next`, to helpers, if the switch
/// is on and no other work is offered. Keep the guard until the work's own threads are done.
pub(crate) fn offer(
    next: &Arc<AtomicUsize>,
    total: usize,
    chunk: usize,
    work: Work,
) -> Option<Offered> {
    if !on() || !OFFERS.with(std::cell::Cell::get) {
        return None;
    }
    let mut slot = SLOT.lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_some() {
        return None;
    }
    let open = Arc::new(Open {
        next: next.clone(),
        total,
        chunk,
        work,
        active: AtomicUsize::new(0),
    });
    *slot = Some(open.clone());
    Some(Offered(open))
}

/// Runs pieces of the work offered now, if any, through `run`; returns whether it ran any.
pub(crate) fn help_once(run: &dyn Fn(&dyn Fn())) -> bool {
    let Some(open) = SLOT.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
        return false;
    };
    let t = std::time::Instant::now();
    let ran = open.help(run);
    if ran > 0 {
        STATS[0].fetch_add(ran as u64, Ordering::Relaxed);
        STATS[1].fetch_add(t.elapsed().as_micros() as u64, Ordering::Relaxed);
    }
    ran > 0
}

/// With the flush-beside line.
pub(crate) fn line(frames: f64) {
    let [pieces, us] = [0, 1].map(|i| STATS[i].swap(0, Ordering::Relaxed) as f64 / frames);
    if on() {
        tracing::info!(
            "flush help per frame (VICTORY_FLUSH_HELP=1): the submitting thread ran {pieces:.0} pieces of the wide refreshes in {:.2} ms while it waited",
            us / 1000.0
        );
    }
}

#[cfg(test)]
pub(crate) fn offer_for_test(
    next: &Arc<AtomicUsize>,
    total: usize,
    chunk: usize,
    work: Work,
) -> Offered {
    let open = Arc::new(Open {
        next: next.clone(),
        total,
        chunk,
        work,
        active: AtomicUsize::new(0),
    });
    *SLOT.lock().unwrap_or_else(|e| e.into_inner()) = Some(open.clone());
    Offered(open)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Owners and a helper claim from one counter: every piece runs exactly once, and the
    /// owner's guard returns only after the helper's pieces are done.
    #[test]
    fn every_piece_runs_once_with_a_helper_and_the_owner_waits_for_it() {
        let _ = SLOT.lock().unwrap().take();
        assert!(!help_once(&|f| f()), "nothing offered, nothing run");
        for round in 0..50 {
            let total = 200 + round;
            let counts: Arc<Vec<AtomicUsize>> =
                Arc::new((0..total).map(|_| AtomicUsize::new(0)).collect());
            let finished = Arc::new(AtomicUsize::new(0));
            let next = Arc::new(AtomicUsize::new(0));
            let c = counts.clone();
            let f = finished.clone();
            let work: Work = Arc::new(move |a, b| {
                for i in a..b {
                    std::thread::yield_now();
                    c[i].fetch_add(1, Ordering::SeqCst);
                }
                f.fetch_add(b - a, Ordering::SeqCst);
            });
            let guard = offer_for_test(&next, total, 3, work.clone());
            let helper = std::thread::spawn(|| while help_once(&|f| f()) {});
            // Two owner threads, as the kept threads claim.
            let owners: Vec<_> = (0..2)
                .map(|_| {
                    let (next, work) = (next.clone(), work.clone());
                    std::thread::spawn(move || {
                        loop {
                            let start = next.fetch_add(3, Ordering::SeqCst);
                            if start >= total {
                                break;
                            }
                            work(start, (start + 3).min(total));
                        }
                    })
                })
                .collect();
            owners.into_iter().for_each(|o| o.join().unwrap());
            drop(guard);
            assert_eq!(
                finished.load(Ordering::SeqCst),
                total,
                "all done when the guard is let go"
            );
            helper.join().unwrap();
            assert!(counts.iter().all(|c| c.load(Ordering::SeqCst) == 1));
            assert!(SLOT.lock().unwrap().is_none());
        }
    }
}
