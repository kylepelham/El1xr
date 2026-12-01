//! (cpuhot, #469, round 23) `VICTORY_TABLE_FILL_BESIDE=1` (Live; 0, off, by default): the views
//! of a table made afresh (`draw::State::tables`) are made on a pool of threads beside the
//! title's recording threads, not on them.
//!
//! At the canal pier the frame waits on the title's 5 recording threads (about 41 ms of CPU
//! each a frame, about 30 of it our binding), and making the tables' views is about 41 ms a
//! frame summed (`VICTORY_TABLE_PROF`). The title's tables use volatile descriptors
//! (`D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_VOLATILE`, `pipeline/host.rs`): a slot need hold
//! its view only when the list is executed, not when the table is set. So the recording thread
//! looks the view up and makes the slot ready as before (its barriers are recorded in order),
//! and hands the slot's make (`make_slot`: the view memo, the global view cache, `make_at`) to
//! the pool as a job; the list's submission (`Host::submit`) waits until its jobs are done,
//! running the ones not taken yet itself.
//!
//! Slice 1 hands over shader views of a title resource (`View::Shader`) only; others are made
//! as before. A job holds a reference to its resource from the bind until it is made, so a
//! resource the title lets go of in between is made safely (and counted); one already on its
//! last release when bound is made at once, as before (counted).
//!
//! A list's dynamic slots go back only after it ran, or after its jobs are done when it is
//! reset unsent (`wait`).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Instant;

use victory_core::settings::Live;

use crate::descriptor::View;
use crate::descriptor::host::HostHeap;
use crate::descriptor::host::view_memo::CopyBatch;
use crate::host::HostList;
use crate::object::This;

static ON: Live = Live::flag("VICTORY_TABLE_FILL_BESIDE");

/// Threads of the pool.
const THREADS: usize = 4;

pub(crate) fn on() -> bool {
    #[cfg(test)]
    if FORCED.get() {
        return true;
    }
    ON.get_bool()
}

#[cfg(test)]
thread_local! {
    static FORCED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Makes slot `index` of `host` from `view` (title record `record`), as a table made afresh
/// does: through this thread's view memo for `recording` when `memo`, else the global view
/// cache or the list's views, else at once. Copies go into `batch`, which the caller flushes.
pub(crate) fn make_slot(
    host: &HostHeap,
    recording: u64,
    record: [u32; 3],
    view: &View,
    index: u32,
    batch: &mut CopyBatch,
    memo: bool,
) {
    let listed = if memo {
        host.make_memoized(recording, record, view, index, batch)
    } else {
        (crate::descriptor::host::view_cache::any_on() && host.make_cached(record, index))
            || (crate::descriptor::host::list_views() && host.make_listed(recording, record, index))
    };
    if !listed {
        host.make_at(index, view);
    }
}

/// A title resource held alive from the bind to its make.
pub(crate) struct Held(crate::resource::Held);

// SAFETY: the reference is the job's own; objects are released on any thread.
unsafe impl Send for Held {}

impl Held {
    /// A reference to `resource`, if it is not on its last release.
    pub(crate) fn new(resource: usize) -> Option<Held> {
        let held = crate::resource::Held::new(resource as This).map(Held);
        if held.is_none() {
            COUNTS[C::Inline as usize].fetch_add(1, Relaxed);
        }
        held
    }

    /// Whether the job's reference is the only one left (the title let go of it).
    fn last(&self) -> bool {
        // SAFETY: held alive by this reference.
        unsafe { &*self.0.get() }.refs() == 1
    }
}

/// One slot's make.
pub(crate) struct Job {
    index: u32,
    record: [u32; 3],
    view: View,
    held: Held,
}

impl Job {
    pub(crate) fn new(index: u32, record: [u32; 3], view: View, held: Held) -> Job {
        Job {
            index,
            record,
            view,
            held,
        }
    }
}

/// A list's jobs not done yet.
#[derive(Default)]
pub(crate) struct Queue {
    pending: Mutex<u64>,
    done: Condvar,
}

/// One table's jobs.
struct Batch {
    host: &'static HostHeap,
    list: *const HostList,
    recording: u64,
    memo: bool,
    jobs: Vec<Job>,
    queue: Arc<Queue>,
}

// SAFETY: `list` outlives the batch: its submission or reset waits for the batch (`wait`).
unsafe impl Send for Batch {}

struct Pool {
    work: Mutex<VecDeque<Batch>>,
    ready: Condvar,
}

static POOL: OnceLock<Pool> = OnceLock::new();

fn pool() -> &'static Pool {
    POOL.get_or_init(|| {
        for i in 0..THREADS {
            let _ = std::thread::Builder::new()
                .name(format!("victory-table-fill-{i}"))
                .spawn(work);
        }
        Pool {
            work: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
        }
    })
}

fn work() {
    let pool = pool();
    loop {
        let batch = {
            let mut work = pool.work.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(b) = work.pop_front() {
                    break b;
                }
                work = pool.ready.wait(work).unwrap_or_else(|e| e.into_inner());
            }
        };
        run(batch, false);
    }
}

/// Jobs, batches, made inline (resource on its last release), resources let go before their
/// make, pool ns, submissions that waited, ns waited, jobs run by the waiting thread.
#[derive(Clone, Copy)]
enum C {
    Jobs,
    Batches,
    Inline,
    LetGo,
    PoolNs,
    Waits,
    WaitNs,
    ByWaiter,
}
static COUNTS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

fn run(batch: Batch, by_waiter: bool) {
    let began = Instant::now();
    let Batch {
        host,
        list,
        recording,
        memo,
        jobs,
        queue,
    } = batch;
    let n = jobs.len() as u64;
    {
        // SAFETY: see `Batch`.
        let _keep = crate::descriptor::host::keep_per_list::Scope::new(unsafe { &*list });
        let mut copies = CopyBatch::new();
        for job in &jobs {
            make_slot(
                host,
                recording,
                job.record,
                &job.view,
                job.index,
                &mut copies,
                memo,
            );
            if job.held.last() {
                COUNTS[C::LetGo as usize].fetch_add(1, Relaxed);
            }
        }
        if !copies.is_empty() {
            copies.flush(host);
        }
    }
    drop(jobs);
    if by_waiter {
        COUNTS[C::ByWaiter as usize].fetch_add(n, Relaxed);
    }
    COUNTS[C::PoolNs as usize].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
    let mut pending = queue.pending.lock().unwrap_or_else(|e| e.into_inner());
    *pending -= n;
    if *pending == 0 {
        queue.done.notify_all();
    }
}

/// Hands one table's `jobs` (slots of `host`, made for `list`'s recording `recording`) to the
/// pool; `fill` keeps the list's queue for [`wait`].
pub(crate) fn send(
    host: &'static HostHeap,
    list: &HostList,
    recording: u64,
    memo: bool,
    jobs: Vec<Job>,
    fill: &mut Option<Arc<Queue>>,
) {
    if jobs.is_empty() {
        return;
    }
    let queue = fill.get_or_insert_with(|| list.fill.clone()).clone();
    *queue.pending.lock().unwrap_or_else(|e| e.into_inner()) += jobs.len() as u64;
    COUNTS[C::Jobs as usize].fetch_add(jobs.len() as u64, Relaxed);
    COUNTS[C::Batches as usize].fetch_add(1, Relaxed);
    let pool = pool();
    pool.work
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push_back(Batch {
            host,
            list,
            recording,
            memo,
            jobs,
            queue,
        });
    pool.ready.notify_one();
}

/// Returns once `queue` has no job left, running jobs not taken yet on this thread.
pub(crate) fn wait(queue: &Queue) {
    if *queue.pending.lock().unwrap_or_else(|e| e.into_inner()) == 0 {
        return;
    }
    let began = Instant::now();
    COUNTS[C::Waits as usize].fetch_add(1, Relaxed);
    loop {
        if *queue.pending.lock().unwrap_or_else(|e| e.into_inner()) == 0 {
            break;
        }
        let next = POOL
            .get()
            .and_then(|p| p.work.lock().unwrap_or_else(|e| e.into_inner()).pop_front());
        match next {
            Some(batch) => run(batch, true),
            None => {
                let pending = queue.pending.lock().unwrap_or_else(|e| e.into_inner());
                if *pending == 0 {
                    break;
                }
                let _ = queue
                    .done
                    .wait_timeout(pending, std::time::Duration::from_micros(200))
                    .unwrap_or_else(|e| e.into_inner());
            }
        }
    }
    COUNTS[C::WaitNs as usize].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
}

/// [`wait`] for each of the lists a submission sends.
pub(crate) fn wait_all(runs: &[&HostList]) {
    for list in runs {
        wait(&list.fill);
    }
}

/// [`wait`] for the queue a list's state kept, if it handed any job over.
pub(crate) fn wait_kept(fill: &Option<Arc<Queue>>) {
    if let Some(q) = fill {
        wait(q);
    }
}

pub(crate) fn line(frames: f64) {
    let c = COUNTS.each_ref().map(|a| a.swap(0, Relaxed));
    if frames <= 0.0 || c.iter().all(|&n| n == 0) {
        return;
    }
    let f = |i: C| c[i as usize] as f64 / frames;
    tracing::info!(
        "table views made beside per frame (VICTORY_TABLE_FILL_BESIDE={}): {:.0} slots in {:.0} tables, {:.2} ms on the pool; \
         {:.0} made at once (their resource on its last release), {:.1} let go by the title before their make; \
         submissions waited {:.1} times, {:.2} ms, running {:.0} slots themselves",
        u8::from(on()),
        f(C::Jobs),
        f(C::Batches),
        f(C::PoolNs) / 1e6,
        f(C::Inline),
        f(C::LetGo),
        f(C::Waits),
        f(C::WaitNs) / 1e6,
        f(C::ByWaiter),
    );
}

#[cfg(test)]
#[path = "table_fill_tests.rs"]
mod tests;
