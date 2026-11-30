//! (critpath, #88) `VICTORY_FLUSH_BESIDE=1`: the refreshes of the flush that
//! ends a submission's preparing run on a thread of ours (spread over the
//! kept threads, as before) while the submitting thread records the lists'
//! preludes; it waits for them after, before the snapshots, the card's plan
//! and ExecuteCommandLists. Without the switch the preludes are recorded
//! after the whole flush, one after the other on the submitting thread.
//!
//! What may run side by side: a prelude records texture states, depth-twin
//! copies, title-texture uploads from their staging and the clamps ahead; it
//! reads no host copy and writes no title memory. The staging is brought up
//! to date by the flush's texture checks, which still run before the
//! preludes (with the fills, before the refreshes rather than after: the
//! order of a flush before a step that writes title memory). Preludes were
//! already recorded with refreshes pending: in the middle of a submission,
//! before a list with constant buffers in a new epoch. The refreshes are the
//! same calls on the same copies, on another thread.

use super::flush::{self, F};
use super::{Batch, PREP_PARTS};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Instant;

static BESIDE: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_FLUSH_BESIDE");

/// (feedcard, #88) `VICTORY_FLUSH_FILLS_BESIDE=1` (Live, off by default): with
/// `VICTORY_FLUSH_BESIDE=1`, upload-memory fills (`pending_fills`, ~0.77 ms/frame
/// across 23 flushes / 5.4 MB) run on the submitting thread right after the
/// preludes while `victory-flush-beside` is already running host-copy refreshes,
/// instead of running serially before `victory-flush-beside` starts.
///
/// Safe: upload-memory fills only read title memory into mapped D3D12 upload
/// buffers (`Step::Fill`); neither preludes nor host-copy refreshes read those
/// upload buffers or write title memory, and the fills run serially on the
/// submitting thread (no `wide_chunks` wake-up, so zero worker contention) and
/// finish before `run` returns.
static FILLS_BESIDE: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_FLUSH_FILLS_BESIDE");

#[cfg(test)]
thread_local! {
    static FILLS_FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

pub(super) fn fills_beside() -> bool {
    #[cfg(test)]
    if let Some(forced) = FILLS_FORCED.with(std::cell::Cell::get) {
        return forced;
    }
    FILLS_BESIDE.get_bool()
}

/// Whether the flush that ends this submission's preparing runs its
/// refreshes beside the preludes (or beside upload fills when
/// `VICTORY_FLUSH_FILLS_BESIDE=1`): the switch, work to overlap, and
/// refreshes that would wake the kept threads.
pub(super) fn wanted(batch: &Batch, preludes: bool) -> bool {
    let overlap_work = preludes || (fills_beside() && !batch.pending_fills.is_empty());
    overlap_work && BESIDE.get_bool() && super::wide_refresh() && batch.ops.copies.len() >= 2
}

/// Since the last line: [0] flushes, [1] refresh us on the beside thread,
/// [2] prelude us meanwhile, [3] us waited for the refreshes after them,
/// [4] fills us before launching beside, [5] textures us before launching beside,
/// [6] fills us copied beside the refreshes on the submitting thread.
static STATS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

/// The flush that ends a submission's preparing, with `preludes` recorded
/// while its refreshes run. Texture checks (and fills unless
/// `VICTORY_FLUSH_FILLS_BESIDE=1`) run first on this thread.
pub(super) fn run(batch: &mut Batch, preludes: impl FnOnce()) {
    let began = Instant::now();
    let move_fills = fills_beside();
    flush::last(|| {
        let (copies, fills, fills_before_us, tex_before_us) = {
            let _hitch = crate::hitch::span(crate::hitch::Phase::Copies);
            let t_fills = Instant::now();
            let fills = if move_fills {
                batch.take_fills()
            } else {
                batch.flush_fills();
                Vec::new()
            };
            let fills_us = if move_fills {
                0
            } else {
                t_fills.elapsed().as_micros() as u64
            };
            let t_tex = Instant::now();
            batch.flush_textures();
            let tex_us = t_tex.elapsed().as_micros() as u64;
            (batch.ops.take(), fills, fills_us, tex_us)
        };
        flush::add(F::Flushes, 1);
        flush::add(F::Copies, copies.len() as u64);
        let ahead = copies.iter().filter(|c| c.refresh_span.is_some()).count() > 1
            && !crate::watch::ask_once_active();
        let refresh_us = Arc::new(AtomicU64::new(0));
        let refreshed = refresh_us.clone();
        let work: Job = Box::new(move || {
            let started = Instant::now();
            if ahead {
                crate::watch::ask_ahead(
                    copies
                        .iter()
                        .filter(|c| !c.shadow.unwatched())
                        .filter_map(|c| c.refresh_span),
                );
                let us = started.elapsed().as_micros() as u64;
                super::PREPARING[0].fetch_add(us, Ordering::Relaxed);
                flush::add(F::AskAheadUs, us);
            }
            crate::wide_help::offering(|| flush::refresh(copies, super::wide_refresh()));
            if ahead {
                crate::watch::ask_ahead_done();
            }
            refreshed.store(started.elapsed().as_micros() as u64, Ordering::Relaxed);
        });
        PREP_PARTS[6].fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
        let mut preludes_us = 0u64;
        let mut fills_beside_us = 0u64;
        let (_, wait_us) = overlap(
            work,
            || {
                let t_pre = Instant::now();
                preludes();
                preludes_us = t_pre.elapsed().as_micros() as u64;
                if !fills.is_empty() {
                    fills_beside_us = Batch::flush_fills_serial(fills);
                }
            },
            || crate::hitch::span(crate::hitch::Phase::Copies),
        );
        PREP_PARTS[5].fetch_add(preludes_us, Ordering::Relaxed);
        PREP_PARTS[6].fetch_add(fills_beside_us + wait_us, Ordering::Relaxed);
        flush::add(F::TotalUs, began.elapsed().as_micros() as u64);
        STATS[0].fetch_add(1, Ordering::Relaxed);
        STATS[1].fetch_add(refresh_us.load(Ordering::Relaxed), Ordering::Relaxed);
        STATS[2].fetch_add(preludes_us, Ordering::Relaxed);
        STATS[3].fetch_add(wait_us, Ordering::Relaxed);
        STATS[4].fetch_add(fills_before_us, Ordering::Relaxed);
        STATS[5].fetch_add(tex_before_us, Ordering::Relaxed);
        STATS[6].fetch_add(fills_beside_us, Ordering::Relaxed);
    });
    crate::watch::ask_once_end();
}

type Job = Box<dyn FnOnce() + Send>;

/// One job's end: its result once the thread has run it.
#[derive(Default)]
struct Done {
    result: Mutex<Option<std::thread::Result<()>>>,
    cv: Condvar,
}

/// The thread that runs the refreshes, made on first use. `None` if it
/// could not be made: the work then runs on the caller's thread.
fn thread() -> Option<&'static Mutex<std::sync::mpsc::Sender<(Job, Arc<Done>)>>> {
    static TX: OnceLock<Option<Mutex<std::sync::mpsc::Sender<(Job, Arc<Done>)>>>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<(Job, Arc<Done>)>();
        let made = std::thread::Builder::new()
            .name("victory-flush-beside".into())
            .spawn(move || {
                crate::cores::keep_on_fast_cores();
                while let Ok((job, done)) = rx.recv() {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                    *done.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
                    done.cv.notify_one();
                }
            });
        match made {
            Ok(_) => Some(Mutex::new(tx)),
            Err(e) => {
                tracing::warn!(error = %e, "no thread for the refreshes beside the preludes (VICTORY_FLUSH_BESIDE=1): they run before them");
                None
            }
        }
    })
    .as_ref()
}

/// Runs `work` on the beside thread while `beside` runs here, then waits for
/// `work` (under the guard `waiting` makes). Returns the us `beside` took and
/// the us waited after it. A panic in `work` goes on here.
fn overlap<G>(work: Job, beside: impl FnOnce(), waiting: impl FnOnce() -> G) -> (u64, u64) {
    let done = Arc::new(Done::default());
    let work = crate::staged_prep::carry(work);
    let sent = match thread() {
        Some(tx) => match tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send((work, done.clone()))
        {
            Ok(()) => None,
            Err(std::sync::mpsc::SendError((work, _))) => Some(work),
        },
        None => Some(work),
    };
    if let Some(work) = sent {
        work();
        *done.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(Ok(()));
    }
    let at = Instant::now();
    beside();
    let beside_us = at.elapsed().as_micros() as u64;
    let at = Instant::now();
    // (`VICTORY_STAGED_PREP`) The next submission's asking while the refreshes run.
    if done.result.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
        crate::staged_prep::ahead();
    }
    let result = {
        let _guard = waiting();
        let mut result = done.result.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(r) = result.take() {
                break r;
            }
            // (`VICTORY_FLUSH_HELP`) Pieces of the refreshes instead of sleeping.
            if crate::wide_help::on() {
                drop(result);
                let ran = crate::wide_help::help_once(&|f| crate::shadow::as_wide_job(f));
                result = done.result.lock().unwrap_or_else(|e| e.into_inner());
                if !ran && result.is_none() {
                    result = done
                        .cv
                        .wait_timeout(result, std::time::Duration::from_micros(100))
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                }
                continue;
            }
            result = done.cv.wait(result).unwrap_or_else(|e| e.into_inner());
        }
    };
    let wait_us = at.elapsed().as_micros() as u64;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
    (beside_us, wait_us)
}

/// The line, per frame, when the switch is on.
pub(super) fn line(frames: f64) {
    let s: Vec<u64> = STATS.iter().map(|a| a.swap(0, Ordering::Relaxed)).collect();
    crate::wide_help::line(frames);
    crate::staged_prep::line(frames);
    if !BESIDE.get_bool() {
        return;
    }
    let ms = |us: u64| us as f64 / (frames * 1000.0);
    tracing::info!(
        "flush beside the preludes per frame (VICTORY_FLUSH_BESIDE=1, VICTORY_FLUSH_FILLS_BESIDE={}): {:.1} flushes, \
         before {:.2} ms (fills {:.2}, textures {:.2}), refreshes {:.2} ms on their thread, \
         preludes {:.2} ms recorded meanwhile, fills beside {:.2} ms, {:.2} ms waited for the refreshes after them",
        u8::from(fills_beside()),
        s[0] as f64 / frames,
        ms(s[4] + s[5]),
        ms(s[4]),
        ms(s[5]),
        ms(s[1]),
        ms(s[2]),
        ms(s[6]),
        ms(s[3]),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    #[test]
    fn the_work_runs_beside_and_is_waited_for() {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let ran = Arc::new(AtomicUsize::new(0));
        let r = ran.clone();
        let here = std::thread::current().id();
        let work: Job = Box::new(move || {
            assert_ne!(
                std::thread::current().id(),
                here,
                "the work ran on the caller's thread"
            );
            // Done only once the caller's side has run: serially this waits for good.
            rx.recv_timeout(Duration::from_secs(10))
                .expect("the work did not run beside");
            std::thread::sleep(Duration::from_millis(20));
            r.store(1, Ordering::SeqCst);
        });
        let (_, waited) = overlap(work, move || tx.send(()).unwrap(), || ());
        assert_eq!(
            ran.load(Ordering::SeqCst),
            1,
            "returned before the work ended"
        );
        assert!(
            waited >= 10_000,
            "the wait for the work was not counted ({waited} us)"
        );
    }

    #[test]
    fn a_panic_in_the_work_reaches_the_waiter() {
        let work: Job = Box::new(|| panic!("refresh failed"));
        let back =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| overlap(work, || (), || ())));
        assert!(back.is_err());
        // The thread outlives it.
        let ran = Arc::new(AtomicUsize::new(0));
        let r = ran.clone();
        overlap(Box::new(move || r.store(1, Ordering::SeqCst)), || (), || ());
        assert_eq!(ran.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn preludes_come_after_the_texture_checks_and_the_copies_are_taken() {
        let checked = Arc::new(AtomicUsize::new(0));
        let mut batch = Batch::default();
        for i in 0..5 {
            let checked = checked.clone();
            batch.early.start(move || {
                if i % 2 == 0 {
                    std::thread::sleep(Duration::from_millis(1));
                }
                checked.fetch_add(1, Ordering::SeqCst);
            });
        }
        let seen = AtomicUsize::new(usize::MAX);
        run(&mut batch, || {
            seen.store(checked.load(Ordering::SeqCst), Ordering::SeqCst)
        });
        assert_eq!(
            seen.load(Ordering::SeqCst),
            5,
            "a prelude ran before the texture checks ended"
        );
        assert!(!batch.early.started());
        assert!(batch.ops.copies.is_empty());
    }

    #[test]
    fn the_switch_is_live() {
        if std::env::var_os("VICTORY_FLUSH_BESIDE").is_some() {
            return;
        }
        assert!(!BESIDE.get_bool(), "off by default");
        victory_core::settings::set("VICTORY_FLUSH_BESIDE", "1").unwrap();
        let now = BESIDE.get_bool();
        victory_core::settings::set("VICTORY_FLUSH_BESIDE", "").unwrap();
        assert!(now, "a change takes effect while running");
        assert!(!BESIDE.get_bool());
    }

    #[test]
    fn fills_beside_switch_is_live() {
        victory_core::settings::check_live(
            "VICTORY_FLUSH_FILLS_BESIDE",
            "1",
            || FILLS_BESIDE.get_bool(),
            false,
            true,
        );
    }

    /// Randomized byte-identity test: `VICTORY_FLUSH_FILLS_BESIDE=1` copies the exact same
    /// bytes into upload destinations as `=0`, after preludes and before `run` returns,
    /// leaving `pending_fills` empty.
    #[test]
    fn fills_beside_copies_identical_bytes_and_empties_batch() {
        let mut seed = 0xfeed_c0de_u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for round in 0..8 {
            let src_len = 64 * 1024;
            let src: Vec<u8> = (0..src_len).map(|_| (next() & 0xff) as u8).collect();
            let mut dst_off = vec![0xAAu8; src_len];
            let mut dst_on = vec![0xAAu8; src_len];
            let mut ranges = Vec::new();
            let mut at = 0usize;
            while at < src_len {
                let gap = ((next() as usize) % 512) & !15;
                at = at.saturating_add(gap);
                if at >= src_len {
                    break;
                }
                let len = (16 + ((next() as usize) % 4096)).min(src_len - at);
                ranges.push((at, len));
                at += len;
            }
            for (flag, dst) in [(false, &mut dst_off), (true, &mut dst_on)] {
                let mut batch = Batch::default();
                for &(off, len) in &ranges {
                    batch.pending_fills.push((
                        dst.as_mut_ptr() as usize + off,
                        src.as_ptr() as usize + off,
                        len,
                    ));
                }
                let prelude_saw_untouched = std::sync::atomic::AtomicBool::new(false);
                let first_dst = dst.as_ptr() as usize + ranges[0].0;
                FILLS_FORCED.with(|c| c.set(Some(flag)));
                run(&mut batch, || {
                    // When fills run beside (after preludes), dst has not been overwritten yet
                    // during prelude recording unless fills ran beforehand.
                    // SAFETY: `first_dst` is inside `dst` and not written until after prelude.
                    let byte = unsafe { *(first_dst as *const u8) };
                    prelude_saw_untouched.store(byte == 0xAA, Ordering::SeqCst);
                });
                FILLS_FORCED.with(|c| c.set(None));
                assert!(batch.pending_fills.is_empty(), "round {round} flag={flag}");
                if flag {
                    assert!(
                        prelude_saw_untouched.load(Ordering::SeqCst)
                            || src[ranges[0].0] == 0xAA,
                        "fills should run after preludes when FILLS_BESIDE=1"
                    );
                }
            }
            assert_eq!(dst_off, dst_on, "round {round}: identical upload bytes");
        }
    }
}
