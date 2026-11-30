//! Command queues. Submitted lists run on the host GPU and are waited for,
//! so fence signals complete at once.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::object::{self, E_INVALIDARG, HRESULT, Iid, Object, QUEUE, S_OK, Table, This, guid};
use crate::resource::PAGEABLE_IIDS;

const QUEUE_IIDS: [Iid; 4] = [
    guid(
        0x0ec870a6,
        0x5d7e,
        0x4c22,
        [0x8c, 0xfc, 0x5b, 0xaa, 0xe0, 0x76, 0x16, 0xed],
    ),
    PAGEABLE_IIDS[0],
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct QueueDesc {
    kind: u32,
    priority: i32,
    flags: u32,
    nodes: u32,
}

/// The title reads the list type right after the header.
#[repr(C)]
struct Queue {
    object: Object,
    kind: u32,
    desc: QueueDesc,
    /// What the queue was given after a wait for a fence that had not been
    /// reached, in order; it runs when the fence gets there.
    #[cfg(windows)]
    held: std::sync::Mutex<Vec<Held>>,
}
const _: () = assert!(std::mem::offset_of!(Queue, kind) == 0x10);

/// (`VICTORY_STAGED_PREP`) The asking's ranges of the next submission the queue being run holds
/// (looked at under the line's lock; nothing is taken or moved). `None`: none is queued.
#[cfg(windows)]
pub(crate) fn next_run() -> Option<(Vec<(usize, usize)>, crate::host::staged_stale::Snapshot)> {
    let q = RUNNING.load(Ordering::Acquire);
    if q == 0 {
        return None;
    }
    // SAFETY: the queue being run (`RUNNING`), as `release_held` uses it.
    let held = lock(unsafe { &(*(q as *const Queue)).held });
    let (lists, order) = held.iter().find_map(|h| match h {
        Held::Run(lists, order) => Some((lists, order)),
        _ => None,
    })?;
    let hosts: Vec<&crate::host::HostList> = order.iter().map(|&i| lists[i].host()).collect();
    Some((crate::host::ask::spans_for(&hosts), crate::host::staged_stale::snapshot(&hosts)))
}

/// (`VICTORY_ASK_SHARE_PROBE`) Each submission the queue being run holds, in order: its lists
/// in the order they run (looked at under the line's lock; nothing is taken or moved).
#[cfg(windows)]
pub(crate) fn queued_runs(mut each: impl FnMut(&[&crate::host::HostList])) {
    let q = RUNNING.load(Ordering::Acquire);
    if q == 0 {
        return;
    }
    // SAFETY: the queue being run (`RUNNING`), as `next_run` uses it.
    let held = lock(unsafe { &(*(q as *const Queue)).held });
    for h in held.iter() {
        if let Held::Run(lists, order) = h {
            let hosts: Vec<&crate::host::HostList> = order.iter().map(|&i| lists[i].host()).collect();
            each(&hosts);
        }
    }
}

/// (`VICTORY_GATHER_AT_CLOSE`) The run's write-watch asking ranges, gathered now.
#[cfg(windows)]
fn gather_at_close(taken: &[crate::list::Detached]) {
    let hosts: Vec<&crate::host::HostList> = taken.iter().map(crate::list::Detached::host).collect();
    crate::host::ask_share::handed(&hosts);
    crate::host::ask::gather_at_close(&hosts);
}

/// One thing a waiting queue holds back.
#[cfg(windows)]
enum Held {
    /// The queue waits for the fence to reach the value.
    Wait(crate::fence::FenceRef, u64),
    /// A list of the next submission waits for a memory value.
    Value(crate::list::ValueWait),
    /// A submission: the lists' host sides, taken from the title's lists
    /// (which it may reset meanwhile), and the order they run in.
    Run(Vec<crate::list::Detached>, Vec<usize>),
    /// A signal of the queue's, due after what it holds before it.
    Signal(crate::fence::FenceRef, u64),
    /// (mandy 6e80eb8648) Page mappings the title asked for before what follows
    /// (`VICTORY_ALIAS_LATER=1`, [`crate::alias_later`]): the line stands here until the
    /// mapping thread has done that batch (its number).
    Alias(u64),
}

/// The queues that hold something (their addresses).
#[cfg(windows)]
static WAITING: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

/// Held by the one [`release_held`] at work, so a queue's submissions keep their order,
/// and by whatever else puts queues from [`WAITING`] or [`LATER`] to use; a queue's last
/// release takes it to [`forget`] the queue.
#[cfg(windows)]
static RELEASING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// (Neptune) Whether a submission is prepared and sent by a thread of its own, and the
/// title's call returns at once (`VICTORY_ASYNC_SUBMIT=1`; off by default).
///
/// The title's render thread stood in every submission while its host copies were brought
/// up to date (50 ms of a 72 ms frame), and only then went on to what it does between
/// submissions (20 ms). On the console the call returns at once and the card reads the
/// memory when it gets there, so the title leaves what a submission reads alone until its
/// fence. With the switch every submission goes into its queue's line ([`Held`]), as one
/// behind a wait does, and a thread of ours runs the lines ([`release_held`]); what the
/// title asks of the queue meanwhile (signals, waits) goes behind it in the line, and a
/// present runs the lines out first, as before.
#[cfg(windows)]
fn async_submit() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_ASYNC_SUBMIT").is_some_and(|v| v == "1"))
}

/// (Neptune) Whether a present waits its turn behind the submissions too
/// (`VICTORY_ASYNC_PRESENT=0` with [`async_submit`]: it runs the lines out itself, as before).
///
/// With the submissions on a thread of their own the render thread stood in the present for
/// a third of the frame, waiting for that thread to get through what the frame had given it
/// late, and that thread had stood idle early in the frame. Now the present is a job for
/// the same thread, and the title's call returns: the title records the next frame while
/// this one's last submissions are prepared. What it gives its queues meanwhile is kept
/// aside and goes into their lines when the present has run, so nothing of the next frame
/// runs before it or is forced by it. A second present waits for the first.
#[cfg(windows)]
fn async_present() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    async_submit() && *ON.get_or_init(|| std::env::var_os("VICTORY_ASYNC_PRESENT").is_none_or(|v| v != "0"))
}

/// A present that waits its turn ([`async_present`]): whether one does, its job, and what
/// the title gave its queues since (queue, piece), in order.
#[cfg(windows)]
struct Later {
    pending: bool,
    job: Option<Box<dyn FnOnce() + Send>>,
    next: Vec<(usize, Held)>,
    /// (`VICTORY_PRESENTS_AHEAD` over 1, [`crate::presents_ahead`]) Presents behind the
    /// one pending, each with what the title gave its queues after it, in order.
    behind: std::collections::VecDeque<(Box<dyn FnOnce() + Send>, Vec<(usize, Held)>)>,
}

#[cfg(windows)]
impl Later {
    /// Where what the title gives its queues now is kept: behind the last present waiting.
    fn tail(&mut self) -> &mut Vec<(usize, Held)> {
        match self.behind.back_mut() {
            Some((_, next)) => next,
            None => &mut self.next,
        }
    }
}

// SAFETY: the pieces hold host lists and plain words; they are handed from the title's
// threads to the one that runs the lines, as the queues' own lines hand them.
#[cfg(windows)]
unsafe impl Send for Later {}

#[cfg(windows)]
static LATER: (std::sync::Mutex<Later>, std::sync::Condvar) =
    (
        std::sync::Mutex::new(Later { pending: false, job: None, next: Vec::new(), behind: std::collections::VecDeque::new() }),
        std::sync::Condvar::new(),
    );

/// Keeps `pieces` of queue `q` aside if a present waits its turn; gives them back if not.
#[cfg(windows)]
fn later(q: usize, pieces: Vec<Held>) -> Option<Vec<Held>> {
    if !async_present() {
        return Some(pieces);
    }
    let mut later = lock(&LATER.0);
    if !later.pending {
        return Some(pieces);
    }
    later.tail().extend(pieces.into_iter().map(|piece| (q, piece)));
    None
}

/// The present that waits its turn, if one does: run by the thread that runs the lines,
/// when it has run them as far as they go.
#[cfg(windows)]
fn present_later() -> bool {
    let Some(job) = lock(&LATER.0).job.take() else {
        return false;
    };
    // (auditfix #506) A present that panics still frees the title's next one: `pending`
    // left true would block every later present for good.
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).is_err() {
        tracing::warn!("a present kept for later panicked on the lines' thread");
    }
    crate::present_own::TURNS.ran();
    // What the title gave its queues meanwhile, into their lines (no queue is freed
    // between taking it and putting it there: [`forget`]).
    let _one = lock(&RELEASING);
    let next = {
        let mut later = lock(&LATER.0);
        match later.behind.pop_front() {
            // The next present waits its turn now; what came after it stays aside.
            Some((job, after)) => {
                later.job = Some(job);
                std::mem::replace(&mut later.next, after)
            }
            None => {
                later.pending = false;
                std::mem::take(&mut later.next)
            }
        }
    };
    LATER.1.notify_all();
    for (q, piece) in next {
        // SAFETY: a live queue (the title gave it this piece).
        lock(unsafe { &(*(q as *const Queue)).held }).push(piece);
        let mut waiting = lock(&WAITING);
        if !waiting.contains(&q) {
            waiting.push(q);
        }
    }
    true
}

/// The queue whose submission [`release_held`] is running right now, taken out of its line
/// (0: none): what comes for that queue meanwhile still goes behind it ([`hold`]).
#[cfg(windows)]
static RUNNING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Whether a call of [`release_held`] found another one at work and left it the lines.
#[cfg(windows)]
static AGAIN: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
thread_local! {
    /// Whether this thread is the one that runs the lines ([`wake_releaser`]).
    static RELEASER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether this is the thread that runs the lines (it must not block on a fence: it moves them).
#[cfg(windows)]
pub(crate) fn on_lines_thread() -> bool {
    RELEASER.with(std::cell::Cell::get)
}

/// Wakes the thread that runs the lines ([`async_submit`]), starting it the first time.
#[cfg(windows)]
fn wake_releaser() {
    static WAKE: (std::sync::Mutex<bool>, std::sync::Condvar) = (std::sync::Mutex::new(false), std::sync::Condvar::new());
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let made = std::thread::Builder::new().name("victory-submit".into()).spawn(|| {
            if crate::ccd_place::is_placed() {
                crate::ccd_place::keep_submit_core("victory-submit");
            } else {
                crate::topology::pin_hot("victory-submit");
            }
            RELEASER.with(|mine| mine.set(true));
            loop {
                {
                    let _idle = crate::hitch::span(crate::hitch::Phase::Idle);
                    let mut wake = lock(&WAKE.0);
                    while !*wake {
                        wake = WAKE.1.wait(wake).unwrap_or_else(|e| e.into_inner());
                    }
                    *wake = false;
                }
                release_held(false);
                while present_later() {
                    release_held(false);
                }
            }
        });
        if let Err(e) = made {
            tracing::warn!(error = %e, "no thread to run the queues' lines (VICTORY_ASYNC_SUBMIT=1)");
        } else {
            tracing::info!("submissions are prepared and sent by a thread of their own (VICTORY_ASYNC_SUBMIT=1)");
        }
    });
    *lock(&WAKE.0) = true;
    WAKE.1.notify_one();
}

#[cfg(windows)]
fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether queues wait for fences. `VICTORY_QUEUE_WAIT=0`: they do not,
/// and every submission runs when it is made (as before).
#[cfg(windows)]
fn waits() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_QUEUE_WAIT").is_none_or(|v| v != "0"))
}

/// Whether a submission is held list by list: the lists before the first
/// one whose wait for a memory value is not met run at once, and each list
/// that waits is held with the lists after it, behind its own waits.
/// Holding a submission whole made the title's queues wait for each other:
/// a graphics submission was held for a value a compute list writes, and
/// that compute list for a value an earlier list of the same graphics
/// submission writes. Nothing moved until the present forced it, and the
/// title reached its present only after waiting about 2.5 s, every frame
/// (runs 27-30: 2.4-2.9 s from the last submission to the present call,
/// 13-32 ms before waits were honoured; the frame's main graphics
/// submissions, 88 lists, ran forced, the compute lists before them).
/// On by default; `VICTORY_SPLIT_WAITS=0` holds whole submissions, as
/// before.
#[cfg(windows)]
fn split() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SPLIT_WAITS").is_none_or(|v| v != "0"))
}

/// Whether a list is cut into host lists at its waits for memory values
/// (`crate::list::cut`), and a queue runs a submission part by part: it
/// stands at each wait until the value is in memory, with everything
/// recorded before the wait run and its bottom-of-pipe writes done, as on
/// the console. Held list by list ([`split`]) a wait still held its whole
/// list: the title's lists are chains of jobs, each behind a wait for a
/// value another queue's list writes in the middle of its own chain
/// (frame 858 of run 33: a compute list of 433 commands with 13 waits;
/// graphics lists of the form "341 dispatches, wait, draws"), so two lists
/// each waited for a write behind the other's wait and only the present
/// moved them, in the wrong order.
/// On by default where waits are honoured list by list;
/// `VICTORY_CUT_WAITS=0` holds whole lists, as before.
#[cfg(windows)]
pub(crate) fn cuts() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    waits() && split() && *ON.get_or_init(|| std::env::var_os("VICTORY_CUT_WAITS").is_none_or(|v| v != "0"))
}

/// Whether a present runs what queues still hold (on by default: a wait
/// is not kept across frames). `VICTORY_WAIT_FORCE=0` keeps it held: for
/// finding out whether the title's waits reach across its presents; a
/// wait nothing ever meets then stops the title for good.
#[cfg(windows)]
fn forces() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_WAIT_FORCE").is_none_or(|v| v != "0"))
}

/// A submission to a queue whose lists are cut at their waits ([`cuts`]).
/// The lists before the first one that waits run at once if the queue
/// holds nothing; the rest goes behind what the queue holds, part by part
/// (`crate::list::detach_parts`): the waits of a part, then its host
/// lists. [`release_held`] runs the queue's line as far as the values are
/// there, now and whenever a submission has run.
#[cfg(windows)]
fn submit_cut(this: This, lists: &[This]) {
    let Some(host) = crate::host::host() else {
        return;
    };
    let first = if !async_submit() && lock(&queue(this).held).is_empty() {
        lists
            .iter()
            .position(|&l| crate::list::cut_list(l))
            .unwrap_or(lists.len())
    } else {
        0
    };
    #[cfg(windows)]
    if crate::bake_watch::on() {
        crate::bake_watch::submit(
            &lists
                .iter()
                .filter_map(|&l| crate::list::host_list(l).map(|h| std::ptr::from_ref(h) as usize))
                .collect::<Vec<_>>(),
        );
    }
    #[cfg(feature = "diagnostics")]
    crate::trace_va::submit(
        this as usize,
        queue(this).kind as u32,
        &lists
            .iter()
            .filter_map(|&l| crate::list::host_list(l).map(|h| std::ptr::from_ref(h) as usize))
            .collect::<Vec<_>>(),
    );
    #[cfg(feature = "diagnostics")]
    crate::capture::op(this as usize, || {
        let named: Vec<String> = lists
            .iter()
            .map(|&l| match crate::list::host_list(l) {
                Some(h) => format!("{:#x}", std::ptr::from_ref(h) as usize),
                None => format!("title {l:?}"),
            })
            .collect();
        format!(
            "SUBMIT queue kind {:?} held {} lists {named:?} (the first {first} run at once, the rest part by part)",
            Some(queue(this).kind),
            first < lists.len()
        )
    });
    if first > 0 && crate::host::late() {
        // Sent to the card and not waited for: their host sides are taken
        // from the title's lists (which it may reset before they have run)
        // and come back, with their tables' slots, when they are settled.
        let (taken, order) = crate::list::detach(&lists[..first]);
        host.execute_late(taken, order);
    } else if first > 0 {
        let now: Vec<_> = lists[..first]
            .iter()
            .filter_map(|&l| crate::list::host_list(l))
            .collect();
        host.execute(&now);
        // They have run: their descriptor tables' slots are free again, as
        // on the path without cuts ([`execute`]). This path replaced that
        // one without the call, so the lists that run at once kept their
        // slots until the title's reset and the ring ran out as before
        // (run 45: 3,143 of 15,942 tables refused in one frame).
        crate::list::tables_done(&lists[..first]);
    }
    if first < lists.len() {
        let parts = crate::list::detach_parts(&lists[first..]);
        static SEEN: AtomicU64 = AtomicU64::new(0);
        if SEEN.fetch_add(1, Ordering::Relaxed) < 8 {
            tracing::info!(
                kind = queue(this).kind,
                lists = lists.len(),
                run_at_once = first,
                parts = parts.len(),
                waits = parts.iter().map(|p| p.0.len()).sum::<usize>(),
                "a submission is given to its queue part by part (its lists wait for memory values)"
            );
        }
        let mut pieces: Vec<Held> = Vec::new();
        for (waits, taken, order) in parts {
            pieces.extend(waits.into_iter().map(Held::Value));
            gather_at_close(&taken);
            pieces.push(Held::Run(taken, order));
        }
        let Some(pieces) = later(this as usize, pieces) else {
            return;
        };
        lock(&queue(this).held).extend(pieces);
        let mut waiting = lock(&WAITING);
        if !waiting.contains(&(this as usize)) {
            waiting.push(this as usize);
        }
    }
    // What ran may be what another queue waits for, and what was just
    // given to the queue may be free to run already.
    if async_submit() {
        wake_releaser();
        return;
    }
    release_held(false);
}

/// A submission to a queue that honours waits, list by list ([`split`]).
/// shortcut: a wait still holds its whole list, not only the commands
/// after it; and lists named twice among those held stay in one piece.
#[cfg(windows)]
fn submit_split(this: This, lists: &[This]) {
    let Some(host) = crate::host::host() else {
        return;
    };
    let by = crate::list::waits_by_list(lists);
    // Behind what the queue already holds, nothing runs now.
    let cut = if lock(&queue(this).held).is_empty() {
        (0..lists.len())
            .find(|&i| by[i].iter().any(|w| !w.met()))
            .unwrap_or(lists.len())
    } else {
        0
    };
    #[cfg(windows)]
    if crate::bake_watch::on() {
        crate::bake_watch::submit(
            &lists
                .iter()
                .filter_map(|&l| crate::list::host_list(l).map(|h| std::ptr::from_ref(h) as usize))
                .collect::<Vec<_>>(),
        );
    }
    #[cfg(feature = "diagnostics")]
    crate::trace_va::submit(
        this as usize,
        queue(this).kind as u32,
        &lists
            .iter()
            .filter_map(|&l| crate::list::host_list(l).map(|h| std::ptr::from_ref(h) as usize))
            .collect::<Vec<_>>(),
    );
    #[cfg(feature = "diagnostics")]
    crate::capture::op(this as usize, || {
        let named: Vec<String> = lists
            .iter()
            .map(|&l| match crate::list::host_list(l) {
                Some(h) => format!("{:#x}", std::ptr::from_ref(h) as usize),
                None => format!("title {l:?}"),
            })
            .collect();
        format!(
            "SUBMIT queue kind {:?} held {} lists {named:?} (the first {cut} run at once)",
            Some(queue(this).kind),
            cut < lists.len()
        )
    });
    if cut > 0 {
        let now: Vec<_> = lists[..cut]
            .iter()
            .filter_map(|&l| crate::list::host_list(l))
            .collect();
        host.execute(&now);
        // They have run: their descriptor tables' slots are free again, as
        // in `submit_cut` (which does this after the same call, for the
        // same reason: the lists are not detached here, so nothing else
        // gives their fresh tables' dynamic slots back before the title
        // resets them).
        crate::list::tables_done(&lists[..cut]);
    }
    if cut < lists.len() {
        static SEEN: AtomicU64 = AtomicU64::new(0);
        if SEEN.fetch_add(1, Ordering::Relaxed) < 8 {
            tracing::info!(
                kind = queue(this).kind,
                lists = lists.len(),
                run_at_once = cut,
                waits = ?by[cut],
                "lists of a submission are held for a memory value"
            );
        }
        let rest = &lists[cut..];
        // A list's host side can be taken once.
        let twice = rest.iter().enumerate().any(|(i, l)| rest[..i].contains(l));
        let mut pieces: Vec<Held> = Vec::new();
        let mut from = cut;
        while from < lists.len() {
            // Up to the next list that waits for anything (met or not: it
            // is looked at again when its turn comes).
            let to = if twice {
                lists.len()
            } else {
                (from + 1..lists.len())
                    .find(|&i| !by[i].is_empty())
                    .unwrap_or(lists.len())
            };
            let waits: Vec<crate::list::ValueWait> = by[from..to].concat();
            pieces.extend(waits.into_iter().map(Held::Value));
            let (taken, order) = crate::list::detach(&lists[from..to]);
            gather_at_close(&taken);
            pieces.push(Held::Run(taken, order));
            from = to;
        }
        lock(&queue(this).held).extend(pieces);
        let mut waiting = lock(&WAITING);
        if !waiting.contains(&(this as usize)) {
            waiting.push(this as usize);
        }
    }
    // What ran may be what another queue waits for, and what was just held
    // may be free to run already.
    release_held(false);
}

/// Adds `what()` to what the queue holds, if it holds anything (it waits
/// for a fence): whether it was added.
#[cfg(windows)]
fn hold(this: This, what: impl FnOnce() -> Held) -> bool {
    if this.is_null() {
        return false;
    }
    if async_present() {
        let mut later = lock(&LATER.0);
        if later.pending {
            later.tail().push((this as usize, what()));
            return true;
        }
    }
    let mut held = lock(&queue(this).held);
    if held.is_empty() && RUNNING.load(Ordering::Acquire) != this as usize {
        return false;
    }
    held.push(what());
    if async_submit() {
        // Its turn may have come already (the line was run to its end meanwhile).
        let mut waiting = lock(&WAITING);
        if !waiting.contains(&(this as usize)) {
            waiting.push(this as usize);
        }
        drop(waiting);
        drop(held);
        wake_releaser();
    }
    true
}

/// Runs what waiting queues hold as far as their fences have been reached
/// (`all`: all of it), each queue's in the order it was given. Called
/// where a fence may have moved: after a signal and after a submission (a
/// list's bottom-of-pipe write may be into a fence), never from inside
/// one.
#[cfg(windows)]
pub(crate) fn release_held(all: bool) {
    if lock(&WAITING).is_empty() {
        return;
    }
    // (Neptune) With a thread of its own running the lines ([`async_submit`]), a caller that
    // finds one at work says so and goes: the one at work runs them once more. A present
    // (`all`) waits for its turn, as before.
    let _one = if async_submit() && !all {
        match RELEASING.try_lock() {
            Ok(one) => one,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                AGAIN.store(true, Ordering::Release);
                // In case the one at work has looked already: the lines' own thread looks
                // again when it can.
                if !RELEASER.with(std::cell::Cell::get) {
                    wake_releaser();
                }
                return;
            }
        }
    } else {
        lock(&RELEASING)
    };
    loop {
        let queues = lock(&WAITING).clone();
        let mut moved = false;
        for q in queues {
            // SAFETY: a live queue: one released is taken off the list.
            let held_of = unsafe { &(*(q as *const Queue)).held };
            let mut held = lock(held_of);
            loop {
                match held.first() {
                    None => break,
                    Some(Held::Wait(fence, value))
                        if !all && crate::fence::completed(fence.as_this()) < *value =>
                    {
                        break;
                    }
                    Some(&Held::Alias(number)) if !all && !crate::alias_later::done(number) => break,
                    Some(&Held::Value(wait)) if !all => {
                        let met = if async_submit() {
                            // `late_met` can wait for GPU writes to reach title memory;
                            // release the queue's line lock while checking so the title
                            // can keep enqueueing behind this head.
                            RUNNING.store(q, Ordering::Release);
                            drop(held);
                            let met = value_met(&wait);
                            held = lock(held_of);
                            RUNNING.store(0, Ordering::Release);
                            met
                        } else {
                            value_met(&wait)
                        };
                        if !met {
                            break;
                        }
                    }
                    Some(_) => {}
                }
                match held.remove(0) {
                    Held::Wait(fence, value) => {
                        raise_behind(q, &held);
                        // (racefix, #57) Passed at a present before the fence got there:
                        // what the lists behind it wait for may run after them.
                        if all {
                            let reached = crate::fence::completed(fence.as_this());
                            if reached < value {
                                static SEEN: AtomicU64 = AtomicU64::new(0);
                                if SEEN.fetch_add(1, Ordering::Relaxed) < 16 {
                                    tracing::warn!(
                                        queue = format_args!("{q:#x}"),
                                        value,
                                        reached,
                                        frame = presented() + 1,
                                        "a wait for a fence was not met at a present: the queue runs on"
                                    );
                                }
                            }
                        }
                    }
                    Held::Value(wait) => {
                        raise_behind(q, &held);
                        // Passed at a present without being met: what the
                        // queue stood at.
                        if all && !value_met(&wait) {
                            static SEEN: AtomicU64 = AtomicU64::new(0);
                            if SEEN.fetch_add(1, Ordering::Relaxed) < 16 {
                                tracing::warn!(
                                    queue = format_args!("{q:#x}"),
                                    ?wait,
                                    "a wait for a memory value was not met at a present: the queue runs on"
                                );
                            }
                        }
                    }
                    Held::Run(lists, order) => {
                        let _hitch = crate::hitch::span(crate::hitch::Phase::Submit);
                        crate::flicker_catch::count(crate::flicker_catch::Kind::SentRuns);
                        if all {
                            crate::flicker_catch::count(crate::flicker_catch::Kind::ForcedRuns);
                        }
                        #[cfg(feature = "diagnostics")]
                        crate::capture::op(q, || {
                            format!(
                                "RUN held submission of {} lists (forced {all})",
                                order.len()
                            )
                        });
                        // Diagnostics: the part behind this one stands at
                        // waits that are met already, so the two could have
                        // been one host submission (one wait for the card,
                        // each range shaders write compared once).
                        #[cfg(feature = "diagnostics")]
                        {
                            let waits = held.iter().take_while(|h| matches!(h, Held::Value(_))).count();
                            if waits > 0
                                && matches!(held.get(waits), Some(Held::Run(..)))
                                && held[..waits].iter().all(|h| matches!(h, Held::Value(w) if w.met()))
                            {
                                crate::copystat::add(crate::copystat::C::PartsTogether, 1);
                            }
                        }
                        if crate::host::late()
                            && let Some(host) = crate::host::host()
                        {
                            let (lists, order) = take_along(q, &mut held, lists, order);
                            // Not waited for: the host keeps the lists
                            // until they are settled.
                            if async_submit() {
                                // (Neptune) Without the line's lock: the title's calls
                                // for this queue meanwhile go behind this submission
                                // (`RUNNING`), they do not wait for it.
                                RUNNING.store(q, Ordering::Release);
                                drop(held);
                                host.execute_late(lists, order);
                                held = lock(held_of);
                                RUNNING.store(0, Ordering::Release);
                            } else {
                                host.execute_late(lists, order);
                            }
                        } else {
                            let ran = {
                                let runs: Vec<&crate::host::HostList> =
                                    order.iter().map(|&i| lists[i].host()).collect();
                                match crate::host::host() {
                                    Some(host) => {
                                        host.execute(&runs);
                                        true
                                    }
                                    None => false,
                                }
                            };
                            // They have run: their host lists are used again.
                            if ran {
                                crate::list::recycle(lists, &order);
                            }
                        }
                        if all {
                            #[cfg(feature = "diagnostics")]
                            crate::copystat::add(crate::copystat::C::Forced, 1);
                            static ONCE: AtomicBool = AtomicBool::new(false);
                            if !ONCE.swap(true, Ordering::Relaxed) {
                                tracing::warn!(
                                    "a queue still held a submission at a present: its fence was not reached"
                                );
                            }
                        }
                    }
                    // Done, or a present runs the lines out: waited for all the same.
                    Held::Alias(number) => crate::alias_later::wait(number),
                    // Behind what was sent to the card and not waited
                    // for, if anything was.
                    Held::Signal(fence, value) => {
                        if !crate::host::late_signal(fence.as_this(), value) {
                            crate::fence::set(fence.as_this(), value);
                        }
                    }
                }
                moved = true;
            }
            if held.is_empty() {
                lock(&WAITING).retain(|&w| w != q);
            }
        }
        if !moved && !AGAIN.swap(false, Ordering::AcqRel) {
            break;
        }
    }
}

/// (entryhitch) `VICTORY_HEAP_ROUND_SHARE=1`: a wait of queue `q` was just
/// passed, so the parts it holds behind it (`held`) and those kept aside
/// for it behind a present may read records the title wrote until then:
/// they need a heap-sync round from now on (`crate::round_share`).
#[cfg(windows)]
fn raise_behind(q: usize, held: &[Held]) {
    if !crate::round_share::on() {
        return;
    }
    let now = crate::round_share::stamp_now();
    let raise = |h: &Held| {
        if let Held::Run(lists, _) = h {
            crate::round_share::raise_lists(lists.iter().map(|l| l.host()), now);
        }
    };
    held.iter().for_each(raise);
    if async_present() {
        let later = lock(&LATER.0);
        later.next.iter().filter(|(of, _)| *of == q).for_each(|(_, h)| raise(h));
        later.behind.iter().flat_map(|(_, n)| n).filter(|(of, _)| *of == q).for_each(|(_, h)| raise(h));
    }
}

/// (feedcard) `VICTORY_MERGE_SUBMISSIONS=1`: the submissions right behind this one in its
/// queue's line that may go to the card with it, taken out of `held` and put behind it
/// ([`crate::merge_runs`]).
#[cfg(windows)]
fn take_along(
    q: usize,
    held: &mut Vec<Held>,
    mut lists: Vec<crate::list::Detached>,
    mut order: Vec<usize>,
) -> (Vec<crate::list::Detached>, Vec<usize>) {
    use crate::merge_runs::Next;
    if !crate::merge_runs::on() || held.is_empty() {
        return (lists, order);
    }
    let mut refused = false;
    let taken = {
        let mut runs: Vec<&crate::host::HostList> = order.iter().map(|&i| lists[i].host()).collect();
        crate::merge_runs::take(
            order.len(),
            held.iter().map(|h| match h {
                Held::Wait(fence, value) if crate::fence::completed(fence.as_this()) >= *value => Next::Met,
                Held::Value(wait) if wait.met() => Next::Met,
                Held::Wait(..) | Held::Value(_) | Held::Signal(..) | Held::Alias(_) => Next::Stop,
                Held::Run(more, more_order) => {
                    let after: Vec<&crate::host::HostList> = more_order.iter().map(|&i| more[i].host()).collect();
                    if crate::host::joinable(&runs, &after) {
                        runs.extend(after);
                        Next::Run(more_order.len())
                    } else {
                        refused = true;
                        Next::Refused
                    }
                }
            }),
        )
    };
    // Waits met among those taken: what is behind them, these and the rest.
    if held[..taken].iter().any(|h| matches!(h, Held::Wait(..) | Held::Value(_))) {
        raise_behind(q, held);
    }
    let mut along = 0;
    for h in held.drain(..taken) {
        if let Held::Run(more, more_order) = h {
            crate::merge_runs::join(&mut lists, &mut order, more, more_order);
            along += 1;
        }
    }
    crate::merge_runs::gathered(along, refused);
    (lists, order)
}

/// Whether a queue may pass `wait`: memory holds the value, or, with
/// submissions sent to the card without a wait (`crate::host::late`), it
/// will once those in the air have run.
#[cfg(windows)]
fn value_met(wait: &crate::list::ValueWait) -> bool {
    wait.met() || (crate::host::late() && crate::host::late_met(wait))
}

fn queue<'a>(this: This) -> &'a Queue {
    // SAFETY: called from queue methods only.
    unsafe { &*this.cast::<Queue>() }
}

pub(crate) extern "system" fn create(
    _: This,
    desc: *const QueueDesc,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(&desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    tracing::debug!(?desc, "command queue");
    let queue = Box::new(Queue {
        object: if crate::device::newer() {
            Object::new(&NEWER_FUNCTIONS)
        } else {
            Object::new(&FUNCTIONS)
        },
        kind: desc.kind,
        desc,
        #[cfg(windows)]
        held: Default::default(),
    });
    object::hand_out(QUEUE, queue, iid, &QUEUE_IIDS, out)
}

/// The console's queue description: an engine or pipe and a queue on it
/// in place of PC's priority and node mask.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct QueueDescX {
    kind: u32,
    flags: u32,
    engine_or_pipe: u32,
    queue: u32,
}

/// Device method `CreateCommandQueueX`. The host picks engines itself, so
/// the queue is created as on PC.
pub(crate) extern "system" fn create_x(
    this: This,
    desc: *const QueueDescX,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(&x) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    tracing::debug!(desc = ?x, "console command queue");
    let desc = QueueDesc {
        kind: x.kind,
        priority: 0,
        flags: x.flags,
        nodes: 1,
    };
    create(this, &desc, iid, out)
}

extern "system" fn query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    object::answer(
        QUEUE,
        iid,
        object::is(iid, &QUEUE_IIDS).then_some(this),
        out,
    )
}
extern "system" fn release(this: This) -> u32 {
    object::release_boxed_with::<Queue>(this, || {
        #[cfg(windows)]
        forget(this as usize);
    })
}

/// (auditfix #506) Takes a queue the title has released for the last time off the lists
/// the lines' runners read, before it is freed: [`WAITING`] and what is kept aside behind
/// a present ([`LATER`]). Under [`RELEASING`], so no [`release_held`] or [`present_later`]
/// is between reading those lists and using the queue.
#[cfg(windows)]
fn forget(q: usize) {
    let _one = lock(&RELEASING);
    lock(&WAITING).retain(|&w| w != q);
    let dropped: Vec<(usize, Held)> = {
        let mut later = lock(&LATER.0);
        let (gone, kept) = std::mem::take(&mut later.next).into_iter().partition(|(of, _)| *of == q);
        later.next = kept;
        gone
    };
    drop(dropped);
}

/// Runs the lists' host lists and waits for them (decision 0007). A queue
/// that waits for a fence keeps them until the fence is reached.
extern "system" fn execute(this: This, count: u32, lists: *const This) {
    if lists.is_null() {
        return;
    }
    #[cfg(windows)]
    crate::timeline::title_submit();
    #[cfg(windows)]
    crate::title_path::submit();
    let _hitch = crate::hitch::span(crate::hitch::Phase::Submit);
    #[cfg(windows)]
    if let Some(host) = crate::host::host() {
        // SAFETY: the title passes `count` lists.
        let lists = unsafe { std::slice::from_raw_parts(lists, count as usize) };
        crate::round_share::stamp_lists(lists);
        crate::flicker_catch::submitted(lists.len(), || lists.iter().filter(|&&l| crate::list::host_list(l).is_none()).count());
        if cuts() && !this.is_null() {
            submit_cut(this, lists);
            return;
        }
        if waits() && split() && !this.is_null() {
            submit_split(this, lists);
            return;
        }
        // A list that waits for a memory value not there yet: the queue
        // holds the submission, as it does behind a fence.
        if waits() && !this.is_null() {
            let unmet = crate::list::unmet_waits(lists);
            if !unmet.is_empty() {
                static SEEN: AtomicU64 = AtomicU64::new(0);
                if SEEN.fetch_add(1, Ordering::Relaxed) < 8 {
                    tracing::info!(kind = queue(this).kind, ?unmet, "a submission is held for a memory value");
                }
                lock(&queue(this).held).extend(unmet.into_iter().map(Held::Value));
                let mut waiting = lock(&WAITING);
                if !waiting.contains(&(this as usize)) {
                    waiting.push(this as usize);
                }
            }
        }
        let kept = hold(this, || {
            let (taken, order) = crate::list::detach(lists);
            Held::Run(taken, order)
        });
        #[cfg(windows)]
        if crate::bake_watch::on() {
            crate::bake_watch::submit(
                &lists
                    .iter()
                    .filter_map(|&l| crate::list::host_list(l).map(|h| std::ptr::from_ref(h) as usize))
                    .collect::<Vec<_>>(),
            );
        }
        #[cfg(feature = "diagnostics")]
        if !this.is_null() {
            crate::trace_va::submit(
                this as usize,
                queue(this).kind as u32,
                &lists
                    .iter()
                    .filter_map(|&l| crate::list::host_list(l).map(|h| std::ptr::from_ref(h) as usize))
                    .collect::<Vec<_>>(),
            );
        }
        // Diagnostics: the order submissions are made in, next to the
        // commands of the frame's `ops` file (which are in recording order).
        #[cfg(feature = "diagnostics")]
        crate::capture::op(this as usize, || {
            let kind = (!this.is_null()).then(|| queue(this).kind);
            // The lists as the frame's other lines name them (their host sides).
            let named: Vec<String> = lists
                .iter()
                .map(|&l| match crate::list::host_list(l) {
                    Some(h) => format!("{:#x}", std::ptr::from_ref(h) as usize),
                    None => format!("title {l:?}"),
                })
                .collect();
            format!("SUBMIT queue kind {kind:?} held {kept} lists {named:?}")
        });
        if kept {
            crate::flicker_catch::count(crate::flicker_catch::Kind::HeldSubmits);
            return;
        }
        let host_lists: Vec<_> = lists
            .iter()
            .filter_map(|&l| crate::list::host_list(l))
            .collect();
        host.execute(&host_lists);
        crate::list::tables_done(lists);
        // What the lists wrote at the bottom of the pipe may be a fence
        // another queue waits for.
        release_held(false);
        return;
    }
    let _ = this;
    static ONCE: AtomicBool = AtomicBool::new(false);
    if !ONCE.swap(true, Ordering::Relaxed) {
        tracing::warn!(count, "command lists submitted; no host GPU runs them");
    }
}

/// The start of a present plane: frame token, then the plane's resources.
#[repr(C)]
pub(crate) struct Plane {
    token: u64,
    count: u32,
    resources: *const This,
}
/// Submission tagged with the frame it belongs to `(count, lists, frame
/// token, flags)`; frames are paced elsewhere, so it runs as a plain one.
extern "system" fn execute_x(this: This, count: u32, lists: *const This, _token: u64, _flags: u32) {
    execute(this, count, lists);
}
/// Signal with sync settings for the top and bottom of the pipe; our
/// submissions are complete when they return, so it signals at once.
extern "system" fn signal2_x(
    this: This,
    fence: This,
    value: u64,
    _bottom: *const u8,
    _top: *const u8,
) -> HRESULT {
    signal(this, fence, value)
}
/// Markers and events only matter to profilers.
extern "system" fn marker(_: This) {}
extern "system" fn signal(this: This, fence: This, value: u64) -> HRESULT {
    if fence.is_null() {
        return E_INVALIDARG;
    }
    // A queue that waits signals after what it holds.
    #[cfg(windows)]
    if hold(this, || Held::Signal(crate::fence::FenceRef::retain(fence), value)) {
        return S_OK;
    }
    // Behind the submissions sent to the card and not waited for: the
    // fence is set when they are settled.
    #[cfg(windows)]
    if crate::host::late_signal(fence, value) {
        return S_OK;
    }
    let _ = this;
    crate::fence::signal(fence, value)
}
/// From here on the queue runs nothing it is given until `fence` reaches
/// `value`: how the console orders work between queues (the title's
/// compute queue waits for the depth the graphics queue draws). Our
/// submissions run when they are made, so a wait for a value already
/// reached is nothing; otherwise what the queue is given next is held
/// ([`Held`]) until a signal or a list's bottom-of-pipe write gets the
/// fence there.
extern "system" fn wait(this: This, fence: This, value: u64) -> HRESULT {
    if fence.is_null() {
        return E_INVALIDARG;
    }
    #[cfg(windows)]
    if !this.is_null() {
        let now = crate::fence::completed(fence);
        // Whether the title uses this at all (the first calls).
        {
            static CALLS: AtomicU64 = AtomicU64::new(0);
            if CALLS.fetch_add(1, Ordering::Relaxed) < 8 {
                tracing::info!(kind = queue(this).kind, now, value, "a queue is told to wait for a fence");
            }
        }
        #[cfg(feature = "diagnostics")]
        crate::capture::op(this as usize, || format!("WAIT queue kind {} for fence {fence:?} value {value} (now {now})", queue(this).kind));
        let aside = async_present() && {
            let mut later = lock(&LATER.0);
            if later.pending && waits() {
                later.tail().push((this as usize, Held::Wait(crate::fence::FenceRef::retain(fence), value)));
            }
            later.pending
        };
        let behind = aside || {
            let mut held = lock(&queue(this).held);
            let behind = !held.is_empty() || now < value || RUNNING.load(Ordering::Acquire) == this as usize;
            if behind && waits() {
                held.push(Held::Wait(crate::fence::FenceRef::retain(fence), value));
            }
            behind
        };
        if behind {
            static SEEN: AtomicU64 = AtomicU64::new(0);
            if SEEN.fetch_add(1, Ordering::Relaxed) < 8 {
                tracing::info!(
                    kind = queue(this).kind,
                    now,
                    value,
                    held = waits(),
                    "a queue waits for a fence not reached yet"
                );
            }
        }
        if behind && waits() {
            {
                let mut waiting = lock(&WAITING);
                if !waiting.contains(&(this as usize)) {
                    waiting.push(this as usize);
                }
            }
            // The fence may have got there meanwhile.
            release_held(false);
        }
    }
    let _ = (this, value);
    S_OK
}
/// Ticks per second of GPU timestamps (see [`Written::GpuTimestamp`]).
extern "system" fn timestamp_frequency(_: This, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(TIMESTAMP_FREQUENCY) };
    S_OK
}
const TIMESTAMP_FREQUENCY: u64 = 100_000_000;

/// What a list's bottom-of-pipe write stores when the list has run.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Written {
    Value(u64),
    /// The GPU clock: [`TIMESTAMP_FREQUENCY`] ticks per second since the
    /// process started (our GPU work is done on the CPU's timeline).
    GpuTimestamp,
    /// The CPU's performance counter.
    SystemTimestamp,
    /// The bytes title memory holds at this address by then (a copy out of
    /// a compacted-size slot: `crate::bvh_issue66`, `VICTORY_SLOT_COPY_LATE`).
    CopyOf(usize),
}

impl Written {
    /// Stores the low `bytes` (4 or 8) of the value at `at`.
    pub(crate) fn write(self, at: *mut u8, bytes: usize) {
        if let Written::CopyOf(from) = self {
            #[cfg(windows)]
            crate::host::copy_mapped(at, from as *const u8, bytes, true);
            return;
        }
        let value = match self {
            Written::Value(v) => v,
            Written::GpuTimestamp => {
                static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
                let elapsed = START.get_or_init(std::time::Instant::now).elapsed();
                (elapsed.as_nanos() / (1_000_000_000 / u128::from(TIMESTAMP_FREQUENCY))) as u64
            }
            Written::SystemTimestamp => system_timestamp(),
            Written::CopyOf(_) => return,
        };
        // SAFETY: the title names writable GPU memory (unified with ours).
        unsafe {
            if bytes == 4 {
                at.cast::<u32>().write_unaligned(value as u32);
            } else {
                at.cast::<u64>().write_unaligned(value);
            }
        }
    }
}

fn system_timestamp() -> u64 {
    #[cfg(windows)]
    {
        let mut count = 0;
        // SAFETY: a valid out pointer.
        unsafe { windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut count) };
        count as u64
    }
    #[cfg(not(windows))]
    0
}

/// Frames presented so far.
static FRAMES: AtomicU64 = AtomicU64::new(0);

/// Frames presented so far (also in release builds).
pub(crate) fn frame_count() -> u64 {
    FRAMES.load(Ordering::Relaxed)
}

pub(crate) fn presented() -> u64 {
    FRAMES.load(Ordering::Relaxed)
}

/// Shows the first plane's first resource in our window.
///
/// shortcut: one plane, no scaling or placement, the source expected in
/// the common state.
extern "system" fn present(
    _: This,
    planes: u32,
    plane_parameters: *const Plane,
    _parameters: *const u8,
) -> HRESULT {
    crate::hitch::title_presents();
    victory_core::quickresume::title_presents();
    crate::stall_test::at_present();
    // (Neptune) What the title names, read now: the first plane's first resource, and a
    // second plane's if it is another one.
    #[cfg(windows)]
    let named: Named = (|| {
        // A plane's description is 0x48 bytes: token, count, resources, two
        // parameter pointers, four words of zero.
        const PLANE_BYTES: usize = 0x48;
        if planes == 0 {
            return None;
        }
        // SAFETY: the title passes `planes` plane descriptions.
        let plane = unsafe { plane_parameters.as_ref() }?;
        if plane.count == 0 || plane.resources.is_null() {
            return None;
        }
        // SAFETY: the plane lists `count` resources.
        let resource = unsafe { *plane.resources };
        let other = (planes > 1)
            // SAFETY: the title passes `planes` plane descriptions.
            .then(|| unsafe { &*plane_parameters.cast::<u8>().add(PLANE_BYTES).cast::<Plane>() })
            .filter(|p| p.count > 0 && !p.resources.is_null())
            // SAFETY: the plane lists `count` resources.
            .map(|p| unsafe { *p.resources })
            .filter(|&other| other != resource);
        Some((resource as usize, other.map(|other| other as usize)))
    })();
    #[cfg(not(windows))]
    let named: Named = {
        let _ = (planes, plane_parameters);
        None
    };
    #[cfg(windows)]
    if async_present() {
        let ticket = {
            // One present at a time waits its turn (`VICTORY_PRESENTS_AHEAD`: up to that
            // many): the title is not let further ahead of what has been sent.
            let _turn = crate::hitch::span(crate::hitch::Phase::PresentTurn);
            let turn = std::time::Instant::now();
            let mut later = lock(&LATER.0);
            let began = std::time::Instant::now();
            let watched = later.pending && crate::present_probe::turn_wait_begin();
            while later.pending && !crate::presents_ahead::room(later.behind.len()) {
                later = LATER.1.wait(later).unwrap_or_else(|e| e.into_inner());
            }
            if watched {
                crate::present_probe::turn_wait_end();
            }
            crate::presents_ahead::waited(began, later.pending);
            crate::pace_waits::turn(turn.elapsed().as_micros() as u64);
            // (texflicker #96) The last present has run: what the title recorded since is
            // this frame's (`VICTORY_FLICKER_CATCH_TITLE_CUT`).
            crate::flicker_catch::title_presents();
            let asked = std::time::Instant::now();
            let job: Box<dyn FnOnce() + Send> = Box::new(move || present_now(named, Some(asked)));
            if later.pending {
                later.behind.push_back((job, Vec::new()));
            } else {
                later.pending = true;
                later.job = Some(job);
            }
            crate::present_own::TURNS.ask()
        };
        wake_releaser();
        // (texflicker #96) `VICTORY_PRESENT_OWN_FRAME=2`: the title records nothing of the
        // next frame before this present has run.
        if crate::present_own::title_waits(crate::present_own::level()) {
            let _turn = crate::hitch::span(crate::hitch::Phase::PresentTurn);
            let waited = std::time::Instant::now();
            crate::present_own::TURNS.wait(ticket);
            crate::present_own::title_waited(waited.elapsed().as_micros() as u64);
        }
        return S_OK;
    }
    #[cfg(windows)]
    crate::flicker_catch::title_presents();
    present_now(named, None);
    S_OK
}

/// The first plane's first resource and a second plane's, as the title named them.
type Named = Option<(usize, Option<usize>)>;

/// [`present`], when its turn has come (`asked`: when the title called it, if
/// it waited its turn).
fn present_now(named: Named, asked: Option<std::time::Instant>) {
    let _hitch = crate::hitch::span(crate::hitch::Phase::Present);
    crate::present_probe::begin();
    #[cfg(all(windows, feature = "diagnostics"))]
    crate::copystat::present_begins();
    #[cfg(windows)]
    if crate::flicker_catch::on() {
        use crate::flicker_catch::{Kind, count_n};
        if let Some(asked) = asked {
            count_n(Kind::PresentLagMs, asked.elapsed().as_millis() as u64);
        }
        count_n(Kind::KeptAside, lock(&LATER.0).next.len() as u64);
    }
    #[cfg(not(windows))]
    let _ = asked;
    // Submissions sent to the card and not waited for are settled first,
    // and what that frees runs in its own order, before anything is forced.
    #[cfg(windows)]
    if crate::host::late() && !crate::host::late_free_present() {
        let settling = std::time::Instant::now();
        crate::host::settle_for_present();
        release_held(false);
        crate::host::settle_for_present();
        crate::present_own::presented(crate::present_own::level(), settling.elapsed().as_micros() as u64);
        crate::present_probe::part(crate::present_probe::Part::Settle, settling.elapsed().as_micros() as u64);
    } else if crate::host::late() {
        // The present is sent ahead too: what waits for a value a flight
        // will write runs behind that flight, and nothing is settled here.
        release_held(false);
    }
    // shortcut: what a queue still holds at a present runs now, whatever
    // its fence: a wait is not kept across frames.
    #[cfg(windows)]
    {
        let releasing = std::time::Instant::now();
        release_held(forces());
        crate::present_probe::part(crate::present_probe::Part::Release, releasing.elapsed().as_micros() as u64);
    }
    let frame = FRAMES.fetch_add(1, Ordering::Relaxed) + 1;
    #[cfg(windows)]
    crate::hdr_scrub::presented(frame);
    if frame.is_power_of_two() {
        let (draws, dispatches) = crate::list::take_counts();
        #[cfg(windows)]
        let (drawn, dispatched) = {
            static DRAWN: AtomicU64 = AtomicU64::new(0);
            static DISPATCHED: AtomicU64 = AtomicU64::new(0);
            let since = |last: &AtomicU64, now: u64| now - last.swap(now, Ordering::Relaxed);
            (
                since(&DRAWN, crate::draw::drawn()),
                since(&DISPATCHED, crate::draw::dispatched()),
            )
        };
        #[cfg(not(windows))]
        let (drawn, dispatched) = (0, 0);
        tracing::info!(
            frame,
            draws,
            drawn,
            dispatches,
            dispatched,
            "frame presented (since the last line: draws and dispatches, and those run on the host)"
        );
        #[cfg(windows)]
        if frame >= 256 {
            let (hits, misses) = crate::shader_cache::counts();
            // `shared`: misses that took another thread's translation
            // (`VICTORY_SHARED_CONVERSIONS=1`).
            let shared = victory_pipeline::shared_conversions();
            tracing::info!(hits, misses, shared, "shaders from the cache and translated so far");
        }
    }
    #[cfg(all(windows, feature = "diagnostics"))]
    {
        crate::capture::frame_drew(frame, crate::draw::drawn());
        if crate::capture::listed(frame) {
            crate::capture::dump_targets(frame);
        }
    }
    #[cfg(windows)]
    if let Some((resource, other)) = named
        && let resource = resource as This
        && let Some(texture) = crate::resource::host_resource(resource)
        && let Some(host) = crate::host::host()
    {
        const COPY_SOURCE: u32 = 0x800;
        const SHADER_RESOURCE: u32 = 0x80;
        let state = crate::resource::host_transition(resource, COPY_SOURCE)
            .map_or(COPY_SOURCE, |(_, before)| before);
        // A second plane is drawn over the first, as the console's display
        // composes them: the title's UI at the display's size over a smaller
        // game plane (its Series S render path, `VICTORY_RENDER_S`).
        let over = other
            .map(|other| other as This)
            .and_then(|other| crate::resource::host_resource(other).map(|t| (other, t)))
            .map(|(other, t)| {
                let before = crate::resource::host_transition(other, SHADER_RESOURCE)
                    .map_or(SHADER_RESOURCE, |(_, before)| before);
                (other, t, before)
            });
        crate::present_audit::presenting(resource as usize);
        let shown = host.present(texture, state, frame, over.map(|(_, t, before)| (t, before)));
        if let Some((other, _, before)) = over {
            crate::resource::host_transition(other, before);
        }
        crate::resource::host_transition(resource, state);
        #[cfg(feature = "diagnostics")]
        blinks(frame, resource, state, shown);
        #[cfg(not(feature = "diagnostics"))]
        let _ = shown;
    }
    #[cfg(not(windows))]
    let _ = named;
    #[cfg(windows)]
    crate::pipeline::presented(frame);
    crate::present_probe::end(frame);
    crate::hitch::presented(frame);
}
/// Diagnostics: logs a presented frame that is black after one that was
/// not, with what was presented and how many draws ran since.
#[cfg(all(windows, feature = "diagnostics"))]
fn blinks(frame: u64, resource: This, state: u32, shown: Option<bool>) {
    static LAST: std::sync::Mutex<(bool, u64, u64)> = std::sync::Mutex::new((false, 0, 0));
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let drawn = crate::draw::drawn();
    let black = shown.unwrap_or(false);
    let draws = crate::draw::take_frame();
    if black && !last.0 {
        last.2 += 1;
        tracing::warn!(
            frame,
            resource = ?resource,
            state = format_args!("{state:#x}"),
            draws = drawn - last.1,
            copied = shown.is_some(),
            black_frames = last.2,
            levels = ?crate::capture::recent_levels(),
            "a black frame after a frame that was not"
        );
        for d in draws {
            tracing::warn!("black frame {frame}: {d}");
        }
        AFTER.store(frame + 6, Ordering::Relaxed);
    }
    // Six frames on: the levels around it (a fade or a single drop).
    static AFTER: AtomicU64 = AtomicU64::new(0);
    if AFTER.load(Ordering::Relaxed) == frame {
        tracing::warn!(frame, levels = ?crate::capture::recent_levels(), "levels after the black frame");
    }
    *last = (black, drawn, last.2);
}

/// A run of destination pages: how they are mapped (0 pool pages from
/// `start` on, 1 pool page `start` each, 2 unmapped, 3 left as they are)
/// and how many.
#[repr(C)]
pub(crate) struct PageRange {
    kind: u32,
    start: u32,
    count: u32,
}

/// The ranges mapped from a destination address on.
#[repr(C)]
pub(crate) struct PageBatch {
    destination: u64,
    count: u32,
    ranges: *const PageRange,
}

/// Bytes per mapped page.
const PAGE: u64 = 64 << 10;

/// `CopyPageMappingsBatchX(count, batches, pool, pool pages, flags)`: maps
/// pages of a pool (memory the title mapped physical pages into) at the
/// batches' addresses. The title streams textures into pool pages
/// and maps them into its tiled heap this way (title+0xf2c470, ranges of
/// one constant page or of unmapped pages). Done at once: every earlier
/// submission has run. With `VICTORY_ALIAS_LATER=1` behind the call instead
/// ([`crate::alias_later`], [`alias_later_mapper`]).
extern "system" fn copy_page_mappings(
    this: This,
    count: u32,
    batches: *const PageBatch,
    pool: u64,
    pool_pages: u32,
    _flags: u32,
) -> HRESULT {
    let Some(map) = crate::resource::page_mapper() else {
        return E_INVALIDARG;
    };
    let map_const = crate::resource::constant_page_mapper();
    if batches.is_null() && count > 0 {
        return E_INVALIDARG;
    }
    let batches = (count > 0).then(|| {
        // SAFETY: the title passes `count` batches.
        unsafe { std::slice::from_raw_parts(batches, count as usize) }
    });
    let mut ok = true;
    let mut timed = crate::map_once::begin();
    let (mut ranges_asked, mut pages_asked) = (0u64, 0u64);
    let later = alias_later_mapper(this);
    // With `VICTORY_MAP_ONCE=1`: the ranges gathered and mapped at once ([`crate::map_once`]).
    let once = if later.is_none() { crate::map_once::mapper() } else { None };
    let merge = crate::map_merge::on();
    if later.is_none() {
        // What was asked for behind earlier calls lands first.
        crate::alias_later::drain();
        timed.mark(crate::map_once::Before::Drain);
        // With `VICTORY_LAND_BEFORE_REMAP=1`: and the flights sent ahead whose shaders may write
        // the pages (`crate::host::land_before_remap`).
        #[cfg(windows)]
        for b in batches.into_iter().flatten() {
            if b.ranges.is_null() {
                continue;
            }
            // SAFETY: each batch holds `count` ranges.
            let ranges = unsafe { std::slice::from_raw_parts(b.ranges, b.count as usize) };
            let len: u64 = ranges.iter().map(|r| u64::from(r.count) * PAGE).sum();
            crate::host::land_before_remap(b.destination, len);
        }
        timed.mark(crate::map_once::Before::Land);
    }
    let mut ops: Vec<crate::alias_later::AliasOp> = Vec::new();
    let mut op = |to: u64, from: u64, len: u64, constant: bool| {
        ranges_asked += 1;
        pages_asked += len / PAGE;
        match (later, map_const) {
            (Some(_), _) => {
                ops.push(crate::alias_later::AliasOp { to, from, len, constant });
                true
            }
            _ if once.is_some() => {
                ops.push(crate::alias_later::AliasOp { to, from, len, constant });
                true
            }
            (None, Some(fill)) if constant => fill(to, from, len),
            _ => map(to, from, len),
        }
    };
    for b in batches.into_iter().flatten() {
        if b.ranges.is_null() {
            continue;
        }
        // SAFETY: each batch holds `count` ranges.
        let ranges = unsafe { std::slice::from_raw_parts(b.ranges, b.count as usize) };
        let mut at = b.destination;
        let mut i = 0;
        while i < ranges.len() {
            let r = &ranges[i];
            let inside =
                |start: u32, pages: u32| start.checked_add(pages).is_some_and(|e| e <= pool_pages);
            let mut pages = r.count;
            let mut next = i + 1;
            match r.kind {
                0 => {
                    if merge {
                        let run = ranges[i..].iter().take_while(|r| r.kind == 0).map(|r| (r.start, r.count));
                        (pages, next) = crate::map_merge::run(run, pool_pages);
                        next += i;
                    }
                    let len = u64::from(pages) * PAGE;
                    let source = pool + u64::from(r.start) * PAGE;
                    ok &= inside(r.start, pages) && op(at, source, len, false);
                    at += len;
                }
                1 => {
                    while next < ranges.len()
                        && ranges[next].kind == 1
                        && ranges[next].start == r.start
                        && pages.checked_add(ranges[next].count).is_some()
                    {
                        pages += ranges[next].count;
                        next += 1;
                    }
                    let len = u64::from(pages) * PAGE;
                    let source = pool + u64::from(r.start) * PAGE;
                    ok &= if inside(r.start, 1) {
                        if map_const.is_some() {
                            op(at, source, len, true)
                        } else {
                            (0..u64::from(pages)).all(|k| op(at + k * PAGE, source, PAGE, false))
                        }
                    } else {
                        false
                    };
                    at += len;
                }
                2 => {
                    while next < ranges.len()
                        && ranges[next].kind == 2
                        && pages.checked_add(ranges[next].count).is_some()
                    {
                        pages += ranges[next].count;
                        next += 1;
                    }
                    let len = u64::from(pages) * PAGE;
                    ok &= op(at, 0, len, false);
                    at += len;
                }
                3 => {
                    at += u64::from(pages) * PAGE;
                }
                _ => {
                    ok = false;
                    at += u64::from(pages) * PAGE;
                }
            }
            i = next;
        }
    }
    if let Some(later) = later
        && !ops.is_empty()
    {
        ok &= alias_later(this, later, &ops, map, map_const);
    } else if let Some(once) = once
        && !ops.is_empty()
    {
        ok &= crate::map_once::map(once, &ops, map, map_const);
    }
    timed.end(ranges_asked, pages_asked, ok);
    if !ok {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!(pool = format_args!("{pool:#x}"), "a page mapping failed"));
    }
    S_OK
}

/// The mapper that maps a page-mapping copy behind the title's call
/// (`VICTORY_ALIAS_LATER=1`), when the queue has a line to stand in
/// (`VICTORY_ASYNC_SUBMIT=1`) and the runtime gave one.
fn alias_later_mapper(this: This) -> Option<crate::alias_later::LaterPageMapper> {
    #[cfg(windows)]
    if !this.is_null() && async_submit() && crate::alias_later::on() && crate::resource::constant_page_mapper().is_some() {
        return crate::alias_later::mapper();
    }
    let _ = this;
    None
}

/// `ops`, gathered from one page-mapping copy, to the mapping thread, with an entry in the
/// queue's line that what the title gives the queue afterwards stands behind. Mapped here
/// if the runtime cannot split them or there is no thread: whether nothing failed so far.
fn alias_later(
    this: This,
    later: crate::alias_later::LaterPageMapper,
    ops: &[crate::alias_later::AliasOp],
    map: crate::resource::PageMapper,
    map_const: Option<crate::resource::PageMapper>,
) -> bool {
    let work = match later(ops) {
        Some(work) => {
            crate::alias_later::count_pages(ops);
            match crate::alias_later::send(work, crate::alias_later::touched(ops)) {
                Ok(number) => {
                    alias_into_line(this, number);
                    return true;
                }
                Err(work) => work,
            }
        }
        None => {
            crate::alias_later::drain();
            return ops.iter().fold(true, |ok, op| {
                let done = match map_const {
                    Some(fill) if op.constant => fill(op.to, op.from, op.len),
                    _ => map(op.to, op.from, op.len),
                };
                ok & done
            });
        }
    };
    crate::alias_later::drain();
    work()
}

/// Puts batch `number`'s entry in the queue's line (or aside, behind a present waiting
/// its turn), and wakes the thread that runs the lines.
#[cfg(windows)]
fn alias_into_line(this: This, number: u64) {
    if let Some(pieces) = later(this as usize, vec![Held::Alias(number)]) {
        lock(&queue(this).held).extend(pieces);
        let mut waiting = lock(&WAITING);
        if !waiting.contains(&(this as usize)) {
            waiting.push(this as usize);
        }
    }
    if async_submit() {
        wake_releaser();
    }
}

#[cfg(not(windows))]
fn alias_into_line(_: This, _: u64) {}

/// The mapping thread finished a batch: the line that stands at it may go on.
pub(crate) fn alias_done() {
    #[cfg(windows)]
    if async_submit() {
        wake_releaser();
    }
}

extern "system" fn desc(this: This, out: *mut QueueDesc) {
    if !out.is_null() {
        // SAFETY: checked non-null; the title passes room for a description.
        unsafe { out.write(queue(this).desc) };
    }
}

/// The queue methods by their slot in older titles' queues (the 2020-era
/// layout): IUnknown 3, object 4, device child 1, queue 26 (12 as on PC,
/// then console ones).
const METHODS: [(usize, *const ()); 15] = [
    (0, query as *const ()),
    (2, release as *const ()),
    (7, object::parent_device as *const ()), // 0x38
    (10, execute as *const ()),              // 0x50
    (11, marker as *const ()),               // 0x58 set marker
    (12, marker as *const ()),               // 0x60 begin event
    (13, marker as *const ()),               // 0x68 end event
    (14, signal as *const ()),               // 0x70
    (15, wait as *const ()),                 // 0x78
    (16, timestamp_frequency as *const ()),  // 0x80
    (26, desc as *const ()),                 // 0xd0
    (29, copy_page_mappings as *const ()),   // 0xe8 page mapping batch
    (30, present as *const ()),              // 0xf0
    (33, execute_x as *const ()),            // 0x108
    (32, signal2_x as *const ()),            // 0x100
];

/// Newer titles' queues have two more methods before Signal, which moved
/// from 0x70 to 0x80: every slot from 0x70 on is two later (taken here as
/// starting exactly at 0x70, the methods before it kept in place).
/// Inferred from the title's calls: Signal 0x80 `(fence,
/// value)`, timestamp frequency 0x90 (title+0x24841a6), suspend and resume
/// 0xb8/0xc0, PresentX 0x100, the frame-token submission 0x118 `(count,
/// lists, token, flags)` (title+0x24821dd).
const fn newer_slot(slot: usize) -> usize {
    if slot >= 14 { slot + 2 } else { slot }
}

const fn queue_table(newer: bool) -> [*const (); 36] {
    let mut f = object::d3d12_object(object::missing_table::<QUEUE, 36>());
    let mut i = 0;
    while i < METHODS.len() {
        let (slot, method) = METHODS[i];
        f[if newer { newer_slot(slot) } else { slot }] = method;
        i += 1;
    }
    f
}

static FUNCTIONS: Table<36> = Table(queue_table(false));
static NEWER_FUNCTIONS: Table<36> = Table(queue_table(true));

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::slot;

    /// Where a queue's signal is: newer layouts have it two slots later.
    /// Another test may switch layouts while this one runs, so the queue's
    /// own table decides.
    fn signal_slot(q: This) -> usize {
        // SAFETY: one of our queues; its first field is the table.
        let table = unsafe { *q.cast::<*const *const ()>() };
        if table == NEWER_FUNCTIONS.0.as_ptr() {
            0x80
        } else {
            0x70
        }
    }

    #[test]
    fn queue_signals_complete_at_once() {
        let null = std::ptr::null();
        let desc = QueueDesc {
            kind: 0,
            priority: 0,
            flags: 0,
            nodes: 0,
        };
        let mut q = null;
        assert_eq!(create(null, &desc, &QUEUE_IIDS[0], &mut q), S_OK);
        // SAFETY: the title reads the type at +0x10.
        assert_eq!(unsafe { q.cast::<u8>().add(0x10).cast::<u32>().read() }, 0);
        let mut fence = null;
        let fence_iid = &crate::fence::FENCE_IIDS[0];
        assert_eq!(
            crate::fence::create(null, 0, 0, fence_iid, &mut fence),
            S_OK
        );
        let signal = slot::<extern "system" fn(This, This, u64) -> HRESULT>(q, signal_slot(q));
        assert_eq!(signal(q, fence, 7), S_OK);
        assert_eq!(
            slot::<extern "system" fn(This) -> u64>(fence, 0x40)(fence),
            7
        );
        assert_eq!(slot::<extern "system" fn(This) -> u32>(q, 0x10)(q), 0);
    }

    /// The title's compute queue: `{COMPUTE, 0, pipe 1, queue 0}`.
    #[test]
    fn console_queues_are_created_as_on_pc() {
        let null = std::ptr::null();
        let desc = QueueDescX {
            kind: 2,
            flags: 0,
            engine_or_pipe: 1,
            queue: 0,
        };
        let mut q = null;
        assert_eq!(create_x(null, &desc, &QUEUE_IIDS[0], &mut q), S_OK);
        assert_eq!(queue(q).desc.kind, 2);
        let none = std::ptr::null();
        assert_eq!(create_x(null, none, &QUEUE_IIDS[0], &mut q), E_INVALIDARG);
    }

    #[test]
    fn newer_queues_have_their_methods_two_slots_later() {
        let (old, new) = (queue_table(false), queue_table(true));
        assert_eq!(old[10], new[10]); // submission stays at 0x50
        assert_eq!(old[14], new[16]); // signal 0x70 → 0x80
        assert_eq!(old[30], new[32]); // present 0xf0 → 0x100
        assert_eq!(new[35], execute_x as *const ()); // 0x118
    }

    #[test]
    fn timestamps_and_values_are_written() {
        let mut at = [0u64; 2];
        Written::Value(0x1_0000_0002).write(at.as_mut_ptr().cast(), 4);
        assert_eq!(at[0], 2);
        Written::GpuTimestamp.write(at[1..].as_mut_ptr().cast(), 8);
        let first = at[1];
        std::thread::sleep(std::time::Duration::from_millis(2));
        Written::GpuTimestamp.write(at[1..].as_mut_ptr().cast(), 8);
        assert!(at[1] > first);
    }

    /// (`VICTORY_ALIAS_LATER=1`) A signal the title gives a queue after a page-mapping copy
    /// stands behind the copy's entry in the line until the mapping thread has done it; a
    /// present that runs the lines out waits for it.
    #[cfg(windows)]
    #[test]
    fn what_follows_a_page_mapping_copy_waits_for_its_mapping() {
        let _one = crate::alias_later::tests::ONE.lock().unwrap_or_else(|e| e.into_inner());
        let null = std::ptr::null();
        let desc = QueueDesc { kind: 0, priority: 0, flags: 0, nodes: 0 };
        let mut q = null;
        assert_eq!(create(null, &desc, &QUEUE_IIDS[0], &mut q), S_OK);
        let fence_iid = &crate::fence::FENCE_IIDS[0];
        let read = |fence: This| slot::<extern "system" fn(This) -> u64>(fence, 0x40)(fence);
        for forced in [false, true] {
            let mut fence = null;
            assert_eq!(crate::fence::create(null, 0, 0, fence_iid, &mut fence), S_OK);
            let (go, wait) = std::sync::mpsc::channel::<()>();
            let mapped = std::sync::Arc::new(AtomicBool::new(false));
            let number = {
                let mapped = mapped.clone();
                crate::alias_later::send(
                    Box::new(move || {
                        wait.recv().unwrap();
                        mapped.store(true, Ordering::Release);
                        true
                    }),
                    vec![(0x7000_0000, 0x7001_0000)],
                )
                .unwrap_or_else(|_| panic!("no mapping thread"))
            };
            alias_into_line(q, number);
            let signal = slot::<extern "system" fn(This, This, u64) -> HRESULT>(q, signal_slot(q));
            assert_eq!(signal(q, fence, 7), S_OK);
            release_held(false);
            assert_eq!(read(fence), 0, "the signal went ahead of the mapping");
            if forced {
                let releaser = std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    go.send(()).unwrap();
                });
                release_held(true);
                assert!(mapped.load(Ordering::Acquire));
                releaser.join().unwrap();
            } else {
                go.send(()).unwrap();
                crate::alias_later::drain();
                release_held(false);
            }
            assert_eq!(read(fence), 7);
            assert!(lock(&queue(q).held).is_empty());
        }
    }

    /// (auditfix #506) A present kept for later that panics still clears `pending` and wakes
    /// the title's presents waiting on it.
    #[cfg(windows)]
    #[test]
    fn a_panicking_later_present_frees_the_next() {
        let _one = crate::alias_later::tests::ONE.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut later = lock(&LATER.0);
            later.pending = true;
            later.job = Some(Box::new(|| panic!("a present that fails")));
        }
        let ran = std::thread::spawn(present_later).join();
        assert_eq!(ran.ok(), Some(true), "the panic left the lines' thread");
        assert!(!lock(&LATER.0).pending);
    }

    /// (auditfix #506) A queue's last release waits for the lines' runner at work, and
    /// takes the queue off [`WAITING`] and [`LATER`] before it is freed.
    #[cfg(windows)]
    #[test]
    fn a_released_queue_leaves_the_lines_before_it_is_freed() {
        let _one = crate::alias_later::tests::ONE.lock().unwrap_or_else(|e| e.into_inner());
        let null = std::ptr::null();
        let desc = QueueDesc { kind: 0, priority: 0, flags: 0, nodes: 0 };
        let mut q = null;
        assert_eq!(create(null, &desc, &QUEUE_IIDS[0], &mut q), S_OK);
        let mut fence = null;
        assert_eq!(crate::fence::create(null, 0, 0, &crate::fence::FENCE_IIDS[0], &mut fence), S_OK);
        let at = q as usize;
        lock(&queue(q).held).push(Held::Wait(crate::fence::FenceRef::retain(fence), 1));
        lock(&WAITING).push(at);
        lock(&LATER.0).next.push((at, Held::Wait(crate::fence::FenceRef::retain(fence), 2)));
        let runner = lock(&RELEASING);
        let done = std::sync::Arc::new(AtomicBool::new(false));
        let title = {
            let done = done.clone();
            std::thread::spawn(move || {
                let q = at as This;
                assert_eq!(slot::<extern "system" fn(This) -> u32>(q, 0x10)(q), 0);
                done.store(true, Ordering::Release);
            })
        };
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!done.load(Ordering::Acquire), "freed while the lines' runner was at work");
        drop(runner);
        title.join().unwrap();
        assert!(!lock(&WAITING).contains(&at));
        assert!(lock(&LATER.0).next.iter().all(|(of, _)| *of != at));
        let release = slot::<extern "system" fn(This) -> u32>(fence, 0x10);
        assert_eq!(release(fence), 0, "the kept waits gave their fence back");
    }
}
