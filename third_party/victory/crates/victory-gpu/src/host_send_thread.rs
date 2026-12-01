//! (critpath, #88) `VICTORY_SEND_THREAD=1` (Live; off by default): a
//! submission sent ahead (`Host::submit` with `late`) used to end, on the
//! submitting thread, with ExecuteCommandLists of its lists, the compare's
//! call of its own (`crate::compare_apart`), the Signal of its fence value and
//! `Host::card_sent`: `exec_submit` on the preparing breakdown line, 1.9-2.2
//! ms a frame. With the switch the thread hands that tail to one thread of
//! ours, `victory-send`, and goes on to the next submission. Nothing is
//! recorded or read there: the lists are closed and the bytes they read were
//! taken before.
//!
//! The order rules, which keep the card seeing what it saw before:
//!
//! 1. The fence value is reserved by the submitting thread (`*submitted` was
//!    raised under the submission lock) and noted as submitted
//!    (`submitted_fence`, the copies' write fences) before the job is handed
//!    over, as it was noted before the Signal inline. The flight goes into the
//!    line from the submitting thread, as before. The value is not completed
//!    until this thread signals it, and every wait and every landing goes by
//!    completion, so no "sent" flag is kept.
//! 2. Jobs run in the order they were handed over, by the one thread.
//! 3. Everything else that puts work on the host queue calls [`wait_idle`]
//!    first, so it comes after every job handed over so far: the card's fetch
//!    of pieces (submitting thread and relay thread, the latter under
//!    `QUEUE_ORDER`, so the send count it reads is on the queue), submissions
//!    not sent ahead, the swap chain's Present, tile mappings, the lazy
//!    copy-back's fallback on the host queue, defrag's counter reads. With the
//!    switch off nothing is outstanding and the wait returns at once.
//! 4. The thread always signals: a job that panicked before its Signal is
//!    signalled after, so nothing that waits for the flight waits for good;
//!    then the job is booked as done (waiters wake), and only then the run
//!    is failed, as an error inline failed it.
//!
//! The thread takes none of the host's locks (submission, `QUEUE_ORDER`,
//! line, `LAZY_GPU`): callers of [`wait_idle`] may hold any of them. It takes
//! the card clock's lock in `card_sent`, which nobody holds while waiting.
//!
//! With `VICTORY_CARD_RECORD_SEND=1` a job also carries its plan's two card
//! lists unrecorded (`super::card_rec`): the thread records them first, then
//! sends (rule 2 keeps every other user of the queue behind both). A
//! recording that fails sends nothing of the job and signals its fence (rule
//! 4).
//!
//! After Kemerd/VIctory-NVIDIA-RT `host/send_thread.rs` (step 5a of its
//! `-Fast` set, as applied in TheUnrealZaka/VIctoryUnified-DLSS `aeeb2f72`).

use std::cell::Cell;
use std::collections::VecDeque;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::ID3D12CommandList;

use super::Host;
use super::card_rec::Pending;

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_SEND_THREAD");

/// The switch, read once per submission.
pub(super) fn on() -> bool {
    ON.get_bool()
}

/// What the thread runs: one submission's tail (or a queued batch of tile
/// mappings under `VICTORY_TILES_BATCH_SEND=1`).
pub(super) trait Work: Send + 'static {
    /// The fence value it signals (to check the order jobs come in); `None`
    /// for non-submission items such as tile mappings.
    fn fence(&self) -> Option<u64>;
    /// Whether this item counts as a submission job in `send_thread`'s stats.
    fn is_job(&self) -> bool {
        true
    }
    /// Sends and signals; `Err` with the run's failure when the signal (or
    /// what comes before it) failed.
    fn run(&mut self) -> Result<(), String>;
    /// After a panic in `run`: signals what it reserved if `run` did not.
    fn rescue(&mut self);
    /// (`VICTORY_SEND_COALESCE`) Takes `next`, handed over right behind it,
    /// into this item's run; `Err(next)` when the two cannot go together.
    fn absorb(&mut self, next: Self) -> Result<(), Self>
    where
        Self: Sized,
    {
        Err(next)
    }
    /// Items `absorb` took into this one.
    fn absorbed(&self) -> u64 {
        0
    }
    /// Ends the run (after the job was booked as done).
    fn failed(what: &str);
}

struct State<W> {
    /// Handed over, not taken by the thread yet, in order.
    jobs: VecDeque<W>,
    /// Jobs handed over so far.
    handed: u64,
    /// Jobs the thread is finished with (sent, or failed and signalled).
    done: u64,
    /// Threads currently waiting in `wait_idle` (and `wait_done`, with
    /// `VICTORY_SEND_WAIT_COUNTED`).
    waiters: usize,
}

/// Since the last line: jobs, ns the thread spent in them, waits that found
/// it busy, ns of those waits, jobs out of order, jobs that failed.
const JOBS: usize = 0;
const BUSY_NS: usize = 1;
const WAITS: usize = 2;
const WAIT_NS: usize = 3;
const DISORDER: usize = 4;
const FAILED: usize = 5;

/// (submitpipe, #480; second audit #7) `VICTORY_SEND_WAIT_COUNTED=1` (Live, off by default):
/// a wait for a ticket ([`Sender::wait_done`], the Present under `VICTORY_PRESENT_BESIDE`)
/// counts as a waiter as [`Sender::wait_until`] does. Without it, tile mappings handed over
/// while a Present waits may join the queued Tiles job it waits for, so the Present also waits
/// for mappings handed over after it.
static WAIT_COUNTED: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_SEND_WAIT_COUNTED");

/// (submitpipe, #480; speed audit round 5 #15) `VICTORY_PRESENT_TICKET=1` (Live, off by
/// default): the inline Present (no `VICTORY_PRESENT_BESIDE`) waits for the jobs handed over
/// before it ([`wait_present`]), not until the queue is empty however much is handed over
/// during the wait (the next submission's sends, card recordings, relay fetches). Everything
/// handed over before the Present still goes to the queue ahead of it.
static PRESENT_TICKET: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_PRESENT_TICKET");

/// (submitpipe, #480; speed audit round 5 #5, its safe part) `VICTORY_FETCH_TICKET=1` (Live, off
/// by default): the relay's fetch of pieces, under `QUEUE_ORDER`, waits for the jobs handed
/// over before it ([`wait_fetch`]), not for those handed over during the wait. The sends
/// `QUEUE_ORDER` counts are handed over under that lock (`Host::card_before` holds it until
/// its lists are handed over), so all of them were handed over before the fetch took it: the
/// fetch still runs behind sends 1..N and, now always, ahead of every later job. The fetch
/// holds `QUEUE_ORDER` for less time, which `card_before` waits on.
static FETCH_TICKET: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_FETCH_TICKET");

/// A queue of jobs and the one thread that runs them.
pub(super) struct Sender<W> {
    state: Mutex<State<W>>,
    /// The thread waits here for a job.
    work: Condvar,
    /// [`Sender::wait_idle`] waits here for `done` to reach `handed`.
    idle: Condvar,
    /// Whether the thread was made (tried once).
    started: OnceLock<bool>,
    name: &'static str,
    stats: [AtomicU64; 6],
}

thread_local! {
    /// Set on a sending thread: its own waits return at once.
    static SENDING: Cell<bool> = const { Cell::new(false) };
}

impl<W: Work> Sender<W> {
    pub(super) const fn new(name: &'static str) -> Self {
        Sender {
            state: Mutex::new(State {
                jobs: VecDeque::new(),
                handed: 0,
                done: 0,
                waiters: 0,
            }),
            work: Condvar::new(),
            idle: Condvar::new(),
            started: OnceLock::new(),
            name,
            stats: [const { AtomicU64::new(0) }; 6],
        }
    }

    /// Queues `job`, making the thread on the first call. `Err(job)` when the
    /// thread could not be made (said once, never tried again).
    pub(super) fn hand_over(&'static self, job: W) -> Result<(), W> {
        let started = *self.started.get_or_init(|| {
            match std::thread::Builder::new().name(self.name.into()).spawn(move || self.worker()) {
                Ok(_) => true,
                Err(e) => {
                    tracing::warn!(error = %e, "no thread to send submissions with: the submitting thread sends them (VICTORY_SEND_THREAD=1)");
                    false
                }
            }
        });
        if !started {
            return Err(job);
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.jobs.push_back(job);
        state.handed += 1;
        drop(state);
        self.work.notify_one();
        Ok(())
    }

    /// Returns once every job handed over so far is done; at once when none
    /// is outstanding or on the sending thread itself.
    pub(super) fn wait_idle(&self) {
        self.wait_until(crate::tiles::batch_send::on());
    }

    /// [`Sender::wait_idle`], or, with `ticket` on, the jobs handed over before the call only.
    pub(super) fn wait_before(&self, ticket: &victory_core::settings::Live) {
        self.wait_until(ticket.get_bool() || crate::tiles::batch_send::on());
    }

    /// Waits for the jobs handed over before the call (`handed_before`, as
    /// `VICTORY_TILES_BATCH_SEND=1` does), or until the queue is empty however
    /// much is handed over meanwhile (without the switch).
    pub(super) fn wait_until(&self, handed_before: bool) {
        if SENDING.with(Cell::get) {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let target = state.handed;
        if state.done >= target {
            return;
        }
        state.waiters += 1;
        let began = Instant::now();
        while state.done < if handed_before { target } else { state.handed } {
            state = self.idle.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        state.waiters -= 1;
        drop(state);
        self.stats[WAITS].fetch_add(1, Ordering::Relaxed);
        self.stats[WAIT_NS].fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
    }

    /// Jobs handed over so far: a ticket for [`Sender::wait_done`].
    pub(super) fn handed(&self) -> u64 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).handed
    }

    /// Returns once the first `ticket` jobs handed over are done, however many come after
    /// them; at once on the sending thread.
    pub(super) fn wait_done(&self, ticket: u64) {
        if SENDING.with(Cell::get) {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        // (`VICTORY_SEND_WAIT_COUNTED`) Counted, so tile mappings handed over meanwhile do not
        // join a Tiles job this wait waits for (`hand_over_tiles`).
        let counted = state.done < ticket && WAIT_COUNTED.get_bool();
        state.waiters += usize::from(counted);
        while state.done < ticket {
            state = self.idle.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        state.waiters -= usize::from(counted);
    }

    fn worker(&'static self) {
        crate::cores::keep_on_fast_cores();
        SENDING.with(|s| s.set(true));
        let mut last = 0u64;
        loop {
            let mut job = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let mut job = loop {
                    if let Some(job) = state.jobs.pop_front() {
                        break job;
                    }
                    state = self.work.wait(state).unwrap_or_else(|e| e.into_inner());
                };
                while let Some(next) = state.jobs.pop_front() {
                    if let Err(next) = job.absorb(next) {
                        state.jobs.push_front(next);
                        break;
                    }
                }
                job
            };
            // Out of order is counted and said, then run anyway: holding it
            // back would leave its fence value unsignalled.
            if let Some(fence) = job.fence()
                && !in_order(&mut last, fence)
            {
                let seen = self.stats[DISORDER].fetch_add(1, Ordering::Relaxed);
                if seen < 4 {
                    tracing::warn!(
                        fence,
                        "a submission reached the thread that sends out of order (VICTORY_SEND_THREAD=1)"
                    );
                }
            }
            let count_job = job.is_job();
            let items = 1 + job.absorbed();
            let began = Instant::now();
            let probed = crate::present_probe::on();
            if probed {
                crate::present_probe::send_began(self.name);
            }
            let failure = match std::panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(e),
                Err(_) => {
                    let _ = std::panic::catch_unwind(AssertUnwindSafe(|| job.rescue()));
                    Some("the thread that sends submissions panicked".to_string())
                }
            };
            drop(job);
            if probed {
                crate::present_probe::send_ended(self.name);
            }
            if count_job {
                self.stats[JOBS].fetch_add(items, Ordering::Relaxed);
                self.stats[BUSY_NS].fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
            }
            self.state.lock().unwrap_or_else(|e| e.into_inner()).done += items;
            self.idle.notify_all();
            if let Some(what) = failure {
                self.stats[FAILED].fetch_add(1, Ordering::Relaxed);
                let _ = std::panic::catch_unwind(|| W::failed(&what));
            }
        }
    }

    fn take_stats(&self) -> [u64; 6] {
        std::array::from_fn(|i| self.stats[i].swap(0, Ordering::Relaxed))
    }
}

/// Whether `fence` comes after the last job's; `last` moves on to it.
fn in_order(last: &mut u64, fence: u64) -> bool {
    let ok = fence > *last;
    *last = fence;
    ok
}

/// One submission's tail: its card lists to record (`VICTORY_CARD_RECORD_SEND`),
/// its closed lists, the compare sent in a call of its own, and the fence
/// value signalled behind them.
pub(super) struct Job {
    host: &'static Host,
    card: Option<Pending>,
    lists: Vec<Option<ID3D12CommandList>>,
    apart: Option<ID3D12CommandList>,
    fence: u64,
    signalled: bool,
    /// The preparing thread's idle-split marks (`VICTORY_FENCE_TIMELINE`).
    timeline: Option<crate::timeline::Handed>,
    /// (`VICTORY_SEND_COALESCE`) Jobs taken along: their lists, sent in the
    /// same call behind this job's, and their fence values, signalled after
    /// this job's in order.
    more: Vec<(Vec<Option<ID3D12CommandList>>, u64)>,
}

/// A job's steps in order: `record` (the card's lists), then `send` (lists,
/// compare, signal). A recording that fails sends nothing; `signal` alone
/// completes the fence value and the recording's failure is given back.
fn steps(
    record: impl FnOnce() -> Result<(), String>,
    send: impl FnOnce() -> Result<(), String>,
    signal: impl FnOnce(),
) -> Result<(), String> {
    match record() {
        Ok(()) => send(),
        Err(e) => {
            signal();
            Err(e)
        }
    }
}

// SAFETY: closed lists of free-threaded D3D12 objects; nothing records into
// them again, and the host lives for the run.
unsafe impl Send for Job {}

impl Work for Job {
    fn fence(&self) -> Option<u64> {
        Some(self.fence)
    }

    /// The calls `Host::submit` makes inline, in the same order.
    fn run(&mut self) -> Result<(), String> {
        let host = self.host;
        let (fence, card) = (self.fence, self.card.take());
        let signalled = Cell::new(false);
        let ran = steps(
            || card.as_ref().map_or(Ok(()), Pending::record),
            || {
                // SAFETY: closed lists (the card's recorded just now); the fence is ours.
                let sent = unsafe {
                    if self.more.is_empty() {
                        crate::submit_gap::execute(&host.queue, &self.lists);
                    } else {
                        let all = crate::send_coalesce::lists(&self.lists, &self.more);
                        crate::submit_gap::execute(&host.queue, &all);
                    }
                    crate::compare_apart::send(&host.queue, &self.apart);
                    crate::send_coalesce::signal(&host.queue, &host.fence, fence, &self.more)
                };
                signalled.set(true);
                crate::timeline::adopt(self.timeline.take());
                host.card_sent();
                sent.map_err(|e| format!("a submission sent ahead could not be followed by a signal ({e})"))
            },
            || {
                // SAFETY: our queue and fence; the value was reserved for this job.
                let _ = unsafe { host.queue.Signal(&host.fence, fence) };
                signalled.set(true);
            },
        );
        self.signalled |= signalled.get();
        ran
    }

    fn rescue(&mut self) {
        if !self.signalled {
            // SAFETY: our queue and fence; the values were reserved for these jobs.
            let _ = unsafe { crate::send_coalesce::signal(&self.host.queue, &self.host.fence, self.fence, &self.more) };
        }
    }

    fn absorb(&mut self, next: Self) -> Result<(), Self> {
        let last = self.more.last().map_or(self.fence, |m| m.1);
        let lists = self.lists.len() + self.more.iter().map(|m| m.0.len()).sum::<usize>();
        let alone = |j: &Job| j.card.is_none() && j.apart.is_none() && j.more.is_empty();
        if !crate::send_coalesce::may(self.more.len(), lists + next.lists.len())
            || !alone(&next)
            || self.card.is_some()
            || self.apart.is_some()
            || next.fence <= last
            || !std::ptr::eq(self.host, next.host)
        {
            return Err(next);
        }
        crate::send_coalesce::taken();
        self.more.push((next.lists, next.fence));
        Ok(())
    }

    fn absorbed(&self) -> u64 {
        self.more.len() as u64
    }

    fn failed(what: &str) {
        super::fail(format_args!("{what} (VICTORY_SEND_THREAD=1)"));
    }
}

/// Either a submission's tail or a batch of tile mappings queued by
/// `VICTORY_TILES_BATCH_SEND=1`, drained in strict FIFO order on `victory-send`.
enum SendItem {
    Submit(Job),
    Tiles(Vec<crate::tiles::batch_send::Op>),
    /// (`VICTORY_PRELUDE_SEND=1`) A prelude to record, handed over ahead of
    /// the submission whose lists include it.
    Prelude(super::prelude_send::Record),
}

impl Work for SendItem {
    fn fence(&self) -> Option<u64> {
        match self {
            SendItem::Submit(job) => job.fence(),
            SendItem::Tiles(_) | SendItem::Prelude(_) => None,
        }
    }

    fn is_job(&self) -> bool {
        matches!(self, SendItem::Submit(_))
    }

    fn run(&mut self) -> Result<(), String> {
        match self {
            SendItem::Submit(job) => job.run(),
            SendItem::Tiles(ops) => {
                crate::tiles::batch_send::run_batch(ops);
                Ok(())
            }
            SendItem::Prelude(record) => record.run(),
        }
    }

    fn rescue(&mut self) {
        if let SendItem::Submit(job) = self {
            job.rescue();
        }
    }

    fn absorb(&mut self, next: Self) -> Result<(), Self> {
        match (self, next) {
            (SendItem::Submit(job), SendItem::Submit(next)) => job.absorb(next).map_err(SendItem::Submit),
            (_, next) => Err(next),
        }
    }

    fn absorbed(&self) -> u64 {
        match self {
            SendItem::Submit(job) => job.absorbed(),
            SendItem::Tiles(_) | SendItem::Prelude(_) => 0,
        }
    }

    fn failed(what: &str) {
        Job::failed(what);
    }
}

/// Cap on coalescing consecutive tile ops into one batch entry so `wait_idle`
/// latency stays bounded.
const TILE_BATCH_CAP: usize = 32;

impl Sender<SendItem> {
    fn hand_over_tiles(
        &'static self,
        ops: Vec<crate::tiles::batch_send::Op>,
    ) -> Result<(), Vec<crate::tiles::batch_send::Op>> {
        if ops.is_empty() {
            return Ok(());
        }
        let started = *self.started.get_or_init(|| {
            match std::thread::Builder::new().name(self.name.into()).spawn(move || self.worker()) {
                Ok(_) => true,
                Err(e) => {
                    tracing::warn!(error = %e, "no thread to send tile mappings with: mapping inline (VICTORY_TILES_BATCH_SEND=1)");
                    false
                }
            }
        });
        if !started {
            return Err(ops);
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.waiters == 0
            && let Some(SendItem::Tiles(back)) = state.jobs.back_mut()
            && back.len() + ops.len() <= TILE_BATCH_CAP
        {
            crate::tiles::batch_send::coalesced(ops.len());
            back.extend(ops);
            return Ok(());
        }
        state.jobs.push_back(SendItem::Tiles(ops));
        state.handed += 1;
        drop(state);
        self.work.notify_one();
        Ok(())
    }
}

static SEND: Sender<SendItem> = Sender::new("victory-send");

/// (`VICTORY_PRELUDE_SEND=1`) Hands `record` to the thread, which records it
/// before anything handed over after it; recorded here if the thread could
/// not be made. `Err` with the run's failure when that recording failed.
pub(super) fn record_prelude(record: super::prelude_send::Record) -> Result<(), String> {
    super::prelude_send::handed(record.list());
    match SEND.hand_over(SendItem::Prelude(record)) {
        Ok(()) => Ok(()),
        Err(mut item) => item.run(),
    }
}

/// With the switch, for the host every run has: `note` (what is noted as
/// submitted at `fence`), then `lists` and `apart` handed to the thread,
/// which sends them and signals `fence`; true. False with nothing done
/// otherwise: the caller sends them itself.
pub(super) fn send_ahead(
    host: &Host,
    lists: &mut Vec<Option<ID3D12CommandList>>,
    apart: &mut Option<ID3D12CommandList>,
    card: &mut Option<Pending>,
    fence: u64,
    note: impl FnOnce(),
) -> bool {
    if !on() {
        return false;
    }
    let Some(host) = super::host().filter(|h| std::ptr::eq(*h, host)) else {
        return false;
    };
    note();
    let job = Job {
        host,
        card: card.take(),
        lists: std::mem::take(lists),
        apart: apart.take(),
        fence,
        signalled: false,
        timeline: crate::timeline::hand(),
        more: Vec::new(),
    };
    let carded = job.card.is_some();
    match SEND.hand_over(SendItem::Submit(job)) {
        Ok(()) => {
            if carded {
                Pending::counted(false);
            }
        }
        Err(mut item) => {
            if carded {
                Pending::counted(true);
            }
            if let Err(what) = item.run() {
                Job::failed(&what);
            }
        }
    }
    true
}

/// A submission the thread did not take: its card lists, if left to record,
/// are recorded here, before its lists go to the queue.
pub(super) fn record_here(card: &mut Option<Pending>) {
    if let Some(card) = card.take() {
        Pending::counted(true);
        if let Err(what) = card.record() {
            super::fail(format_args!("{what}"));
        }
    }
}

/// Returns once the thread has sent everything handed over so far; at once
/// when nothing is outstanding (always, with the switch off). Called before
/// anything else of ours goes to the host queue.
pub(crate) fn wait_idle() {
    SEND.wait_idle();
}

/// [`wait_idle`] for the inline Present (`VICTORY_PRESENT_TICKET`).
pub(crate) fn wait_present() {
    SEND.wait_before(&PRESENT_TICKET);
}

/// [`wait_idle`] for the relay's fetch under `QUEUE_ORDER` (`VICTORY_FETCH_TICKET`).
pub(crate) fn wait_fetch() {
    SEND.wait_before(&FETCH_TICKET);
}

/// (pacing #427, `VICTORY_PRESENT_PROBE`) Jobs handed to `victory-send` and not finished yet;
/// the host queue's fence: the value the card has reached and the last one signalled. The jobs
/// are `u64::MAX` when the queue's lock is held (the probe's watchdog must not wait on it).
pub(crate) fn probe() -> (u64, u64, u64) {
    let outstanding = match SEND.state.try_lock() {
        Ok(state) => state.handed.saturating_sub(state.done),
        Err(std::sync::TryLockError::Poisoned(e)) => e.get_ref().handed.saturating_sub(e.get_ref().done),
        Err(std::sync::TryLockError::WouldBlock) => u64::MAX,
    };
    let Some(host) = super::host() else {
        return (outstanding, 0, 0);
    };
    // SAFETY: our fence.
    let reached = unsafe { host.fence.GetCompletedValue() };
    (outstanding, reached, host.submitted_fence.load(Ordering::Acquire))
}

/// (`VICTORY_PRESENT_BESIDE`) The jobs handed over so far, for [`wait_ticket`].
pub(crate) fn ticket() -> u64 {
    SEND.handed()
}

/// (`VICTORY_PRESENT_BESIDE`) Returns once the jobs handed over before [`ticket`] gave
/// `ticket` are sent; later ones may still be outstanding.
pub(crate) fn wait_ticket(ticket: u64) {
    SEND.wait_done(ticket);
}

/// (`VICTORY_TILES_BATCH_SEND=1`) Queues `ops` onto `victory-send` in FIFO
/// order behind earlier submissions and ahead of later submissions, without
/// waiting for `victory-send` to drain.
pub(crate) fn hand_over_tiles(
    ops: Vec<crate::tiles::batch_send::Op>,
) -> Result<(), Vec<crate::tiles::batch_send::Op>> {
    SEND.hand_over_tiles(ops)
}

/// The line, per frame, when the thread sent anything.
pub(super) fn line(frames: f64) {
    let s = SEND.take_stats();
    if s[JOBS] == 0 && s[WAITS] == 0 && !on() {
        return;
    }
    let frames = frames.max(1.0);
    crate::send_coalesce::line(frames);
    tracing::info!(
        "submissions sent by a thread of their own per frame (VICTORY_SEND_THREAD=1): {:.1} jobs, {:.2} ms in the sends on it, \
         {:.2} ms waited for it in {:.1} waits before other work went to the queue, {} out of order, {} failed",
        s[JOBS] as f64 / frames,
        s[BUSY_NS] as f64 / 1e6 / frames,
        s[WAIT_NS] as f64 / 1e6 / frames,
        s[WAITS] as f64 / frames,
        s[DISORDER],
        s[FAILED],
    );
}

#[cfg(test)]
#[path = "host_send_thread_tests.rs"]
mod tests;
