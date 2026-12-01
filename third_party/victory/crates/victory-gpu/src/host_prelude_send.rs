//! A list's prelude (`HostList::prelude`), in two halves: the plan, made on
//! the submitting thread in submission order (the texture states it moves
//! and the ones it leaves, the depth twins' sides, the clamps ahead), and
//! the recording of that plan into the prelude's list.
//!
//! (submitprep, #436) `VICTORY_PRELUDE_SEND=1` (Live; off by default; acts
//! with `VICTORY_SEND_THREAD=1`): a prelude with no texture uploads is
//! recorded on `victory-send` instead: its plan is handed to that thread as
//! soon as it is made, ahead of the submission's own job, and the
//! submitting thread goes on (to the next list, the flush's wait, the card's
//! plan). Without the switch the plan is recorded at once, as before. The
//! commands are the same either way.
//!
//! The order rules:
//! 1. The plan (every texture state read and written, the twins' `behind`
//!    bits, the budget's step) is made where it was, on the submitting
//!    thread, in the lists' order; so is the prelude's reset (if its list's
//!    reset did not leave it open). The recording reads only the plan, the
//!    prelude's objects and the list's clamp buffers (`ahead_chunks`, under
//!    their lock).
//! 2. `victory-send` runs what it is handed in order: a submission sent
//!    ahead goes after its preludes' recordings. Everything else that puts
//!    lists on the host queue (a submission not sent ahead, `execute`)
//!    calls `send_thread::wait_idle` first, which waits for them too. So no
//!    list goes to the queue open.
//! 3. A prelude with uploads is recorded here, at once: an upload's
//!    recording picks the staging buffer it copies from and settles the
//!    texture's pending copies, which the next submission's flush reads.
//! 4. A list whose prelude is still waiting to be recorded (the same list
//!    twice in the air) is waited for before its prelude is opened again.
//! 5. The host list outlives the recording: a submission sent ahead is
//!    signalled by the same thread after it, and lists are reset and
//!    recycled only once their flight has landed; `execute` waits for it.
//!
//! What a prelude costs is on the line `preludes split per frame` in both
//! settings (plan on the submitting thread, recording where it ran).
//! Not in the cache key: no shader or pipeline output.

use super::{HostList, fail, host, record_twin_copy, run_split, run_wait, send_thread};
use crate::resource::{HostTexture, Twin};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESOURCE_BARRIER, D3D12_RESOURCE_STATES, ID3D12CommandList, ID3D12GraphicsCommandList,
};
use windows::core::Interface;

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_PRELUDE_SEND");

#[cfg(test)]
thread_local! {
    /// Tests: the switch (and the send thread's) for calls made on this thread.
    pub(super) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether preludes without uploads are recorded on `victory-send`.
fn sends() -> bool {
    #[cfg(test)]
    if let Some(on) = FORCED.with(std::cell::Cell::get) {
        return on;
    }
    ON.get_bool() && send_thread::on()
}

/// A prelude's commands, worked out: barriers into the copy states, twin
/// copies, barriers into the states the list starts with, clamps ahead.
struct Plan {
    to_copy: Vec<D3D12_RESOURCE_BARRIER>,
    syncs: Vec<(Arc<HostTexture>, Arc<Twin>, bool)>,
    barriers: Vec<D3D12_RESOURCE_BARRIER>,
    ahead: Vec<crate::indirect::Ahead>,
    budget: Option<u64>,
    /// The textures `barriers` name (held by the list too, until its reset).
    _held: Vec<Arc<HostTexture>>,
}

/// The plan of `list`'s prelude, as `HostList::prelude` made it before it
/// recorded; `None` when the list needs none.
fn plan(list: &HostList, uploads: &[(crate::texture::PreludeUpload, bool)]) -> Option<Plan> {
    const COPY_DEST: u32 = 0x400;
    const COPY_SOURCE: u32 = 0x800;
    let transition = super::transition;
    let host_state = |state: u32| D3D12_RESOURCE_STATES(state as i32);
    let states = list.states.lock().unwrap_or_else(|e| e.into_inner());
    // The copies (depth texture, twin, whether into the twin); the
    // sides are then as this list leaves them.
    let mut syncs = Vec::new();
    let twins = list.twins.lock().unwrap_or_else(|e| e.into_inner());
    for u in twins.values() {
        let real = u.twin.behind.load(Relaxed);
        let mut behind = [real & 1 != 0, real & 2 != 0];
        for side in [0, 1] {
            if u.needs[side] && behind[side] {
                syncs.push((u.depth.clone(), u.twin.clone(), side == 1));
                behind = [false; 2];
            }
        }
        let left = [0, 1].map(|side| u.behind[side].unwrap_or(behind[side]));
        let left = u32::from(left[0]) | (u32::from(left[1]) << 1);
        u.twin.behind.store(left, Relaxed);
    }
    drop(twins);
    // A copy runs with its textures in the copy states: each moves
    // there from its real state, and from there to the state the list
    // starts with (back to its real state if the list does not use it).
    let mut to_copy = Vec::new();
    let mut barriers = Vec::new();
    let mut copying = std::collections::HashMap::new();
    for (depth, twin, colour) in &syncs {
        let (from, to) = if *colour {
            (depth, &twin.colour)
        } else {
            (&twin.colour, depth)
        };
        for (texture, state) in [(from, COPY_SOURCE), (to, COPY_DEST)] {
            let key = Arc::as_ptr(texture) as usize;
            let real = texture.state.load(Relaxed);
            copying.insert(key, state);
            if real != state {
                to_copy.push(transition(
                    &texture.texture,
                    host_state(real),
                    host_state(state),
                ));
                if !states.contains_key(&key) {
                    barriers.push(transition(
                        &texture.texture,
                        host_state(state),
                        host_state(real),
                    ));
                }
            }
        }
    }
    for (upload, _) in uploads {
        let copy = &upload.copy;
        let key = Arc::as_ptr(copy) as usize;
        let real = copying
            .get(&key)
            .copied()
            .unwrap_or_else(|| copy.state.load(Relaxed));
        if real != COPY_DEST {
            to_copy.push(transition(
                &copy.texture,
                host_state(real),
                host_state(COPY_DEST),
            ));
            copying.insert(key, COPY_DEST);
            if !states.contains_key(&key) {
                barriers.push(transition(
                    &copy.texture,
                    host_state(COPY_DEST),
                    host_state(real),
                ));
            }
        } else {
            copying.insert(key, COPY_DEST);
        }
    }
    let mut held = Vec::new();
    barriers.extend(states.iter().filter_map(|(key, (first, last, copy))| {
        let real = copy.state.swap(*last, Relaxed);
        let real = copying.get(key).copied().unwrap_or(real);
        (real != *first).then(|| {
            held.push(copy.clone());
            transition(&copy.texture, host_state(real), host_state(*first))
        })
    }));
    drop(states);
    // (Neptune) The records the list's draws read clamped
    // (`HostList::clamp_ahead`).
    let ahead: Vec<crate::indirect::Ahead> = list.deferred().ahead.clone();
    let budget = (!ahead.is_empty()).then(|| list.budget()).flatten();
    if barriers.is_empty() && syncs.is_empty() && uploads.is_empty() && ahead.is_empty() {
        return None;
    }
    Some(Plan {
        to_copy,
        syncs,
        barriers,
        ahead,
        budget,
        _held: held,
    })
}

/// Records `plan` (and `uploads`) into the open prelude `prelude` of `list`,
/// and closes it.
///
/// # Safety
/// `prelude` is open and not executing; nothing else records into it.
unsafe fn record(
    list: &HostList,
    prelude: &ID3D12GraphicsCommandList,
    plan: &Plan,
    uploads: &[(crate::texture::PreludeUpload, bool)],
) -> windows::core::Result<()> {
    // SAFETY: as the caller says; the textures are live (the plan and the
    // list hold them).
    unsafe {
        crate::gpucost::begin(prelude, crate::gpucost::PRELUDE_TWINS);
        if !plan.to_copy.is_empty() {
            prelude.ResourceBarrier(&plan.to_copy);
        }
        for (depth, twin, colour) in &plan.syncs {
            record_twin_copy(prelude, &depth.texture, twin, *colour);
        }
        crate::gpucost::at(prelude, crate::gpucost::PRELUDE_UPLOADS);
        run_wait::uploads(uploads.len(), || {
            for (upload, _) in uploads {
                upload.record(list, prelude);
            }
        });
        if !plan.barriers.is_empty() {
            prelude.ResourceBarrier(&plan.barriers);
        }
        if let Some(budget) = plan.budget {
            crate::gpucost::at(prelude, crate::gpucost::PRELUDE_AHEAD);
            let mut chunks = list.ahead_chunks.lock().unwrap_or_else(|e| e.into_inner());
            run_wait::ahead(|| {
                crate::indirect::record_ahead(prelude, budget, &mut chunks, &plan.ahead)
            });
        }
        crate::gpucost::end(prelude);
        run_wait::close(prelude)
    }
}

/// `HostList::prelude`: the list that moves each texture `list` uses from its
/// real state to the one the list starts with, with its twin copies, uploads
/// and clamps ahead; recorded here, or with the switch handed to
/// `victory-send` to record (no uploads).
pub(super) fn prelude(
    list: &HostList,
    uploads: &[(crate::texture::PreludeUpload, bool)],
) -> Option<ID3D12CommandList> {
    let planning = Instant::now();
    let plan = plan(list, uploads)?;
    let Some((allocator, prelude)) = list
        .prelude
        .get_or_init(|| run_split::made(|| host().and_then(|h| h.make_prelude())))
        .as_ref()
    else {
        fail(format_args!("no host list for a state prelude"));
    };
    if waiting(list) {
        let at = Instant::now();
        send_thread::wait_idle();
        add(WAITED, 1);
        add(WAIT_NS, ns(at));
    }
    // SAFETY: the prelude is not executing (every submission is waited
    // for) and no recording of it is waiting (above).
    let opened = unsafe { run_wait::open(list, allocator, prelude) };
    add(PLAN_NS, ns(planning));
    add(PLANS, 1);
    let out = prelude.cast().ok();
    if let Err(e) = opened {
        fail(format_args!("a host state prelude did not record ({e})"));
    }
    if uploads.is_empty() && sends() {
        add(HANDED, 1);
        let job = Record {
            list: list as *const HostList,
            prelude: prelude.clone(),
            plan,
        };
        if let Err(what) = send_thread::record_prelude(job) {
            fail(format_args!("{what}"));
        }
        return out;
    }
    let at = Instant::now();
    // SAFETY: opened above, on this thread; nothing else records into it.
    let recorded = unsafe { record(list, prelude, &plan, uploads) };
    add(HERE_NS, ns(at));
    add(HERE, 1);
    if let Err(e) = recorded {
        fail(format_args!("a host state prelude did not record ({e})"));
    }
    out
}

/// A prelude's plan to record on `victory-send`.
pub(super) struct Record {
    list: *const HostList,
    prelude: ID3D12GraphicsCommandList,
    plan: Plan,
}

// SAFETY: D3D12 objects (free-threaded) and barriers naming textures the
// plan holds; the host list outlives the recording (rule 5 above) and only
// its clamp buffers are used, under their lock.
unsafe impl Send for Record {}

impl Record {
    /// Records and closes the prelude; then its list may be opened again.
    pub(super) fn run(&mut self) -> Result<(), String> {
        let at = Instant::now();
        #[cfg(test)]
        std::thread::sleep(std::time::Duration::from_millis(SLOW_MS.load(Relaxed)));
        // SAFETY: the list outlives this (rule 5); the prelude was opened by
        // the submitting thread, which records nothing more into it.
        let recorded = unsafe { record(&*self.list, &self.prelude, &self.plan, &[]) };
        add(SENT_NS, ns(at));
        add(SENT, 1);
        done(self.list as usize);
        recorded.map_err(|e| format!("a host state prelude did not record on the thread that sends ({e}) (VICTORY_PRELUDE_SEND=1)"))
    }

    pub(super) fn list(&self) -> usize {
        self.list as usize
    }
}

/// Host lists whose preludes are handed to `victory-send` and not recorded yet.
static WAITING: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// Notes that `list`'s prelude is handed over (by `send_thread::record_prelude`).
pub(super) fn handed(list: usize) {
    WAITING.lock().unwrap_or_else(|e| e.into_inner()).push(list);
}

fn done(list: usize) {
    let mut waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(at) = waiting.iter().position(|&l| l == list) {
        waiting.swap_remove(at);
    }
}

fn waiting(list: &HostList) -> bool {
    let key = list as *const HostList as usize;
    WAITING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&key)
}

/// Since the last line: plans (with the prelude's open) and their ns;
/// preludes handed over, recorded on the send thread and their ns; recorded
/// here and their ns; waits for a recording still waiting, and their ns.
const PLANS: usize = 0;
const PLAN_NS: usize = 1;
const HANDED: usize = 2;
const SENT: usize = 3;
const SENT_NS: usize = 4;
const HERE: usize = 5;
const HERE_NS: usize = 6;
const WAITED: usize = 7;
const WAIT_NS: usize = 8;
const SLOTS: usize = 9;

static COUNTS: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];

fn add(slot: usize, n: u64) {
    COUNTS[slot].fetch_add(n, Relaxed);
}

fn ns(since: Instant) -> u64 {
    since.elapsed().as_nanos() as u64
}

/// Tests: a recording on the send thread first sleeps this long (so the
/// submitting thread reaches the queue before it is done).
#[cfg(test)]
pub(super) static SLOW_MS: AtomicU64 = AtomicU64::new(0);

/// Tests: preludes handed over and recorded on the send thread so far.
#[cfg(test)]
pub(super) fn sent_counts() -> (u64, u64) {
    (COUNTS[HANDED].load(Relaxed), COUNTS[SENT].load(Relaxed))
}

/// The frame line's, once a prelude was made.
pub(super) fn line(frames: f64) {
    let c: [u64; SLOTS] = std::array::from_fn(|i| COUNTS[i].swap(0, Relaxed));
    if c[PLANS] == 0 {
        return;
    }
    let frames = frames.max(1.0);
    let per = |slot: usize| c[slot] as f64 / frames;
    let ms = |slot: usize| c[slot] as f64 / 1e6 / frames;
    tracing::info!(
        "preludes split per frame (VICTORY_PRELUDE_SEND={}): {:.1} planned {:.2} ms on the submitting thread; \
         {:.1} recorded there {:.2} ms; {:.1} handed to victory-send, {:.1} recorded on it {:.2} ms; \
         {:.1} waits for a prelude still to record {:.2} ms",
        u8::from(sends()),
        per(PLANS),
        ms(PLAN_NS),
        per(HERE),
        ms(HERE_NS),
        per(HANDED),
        per(SENT),
        ms(SENT_NS),
        per(WAITED),
        ms(WAIT_NS),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_handed_list_waits_until_its_recording_is_done() {
        let a = 0x1000usize;
        let b = 0x2000usize;
        handed(a);
        handed(b);
        let has = |l: usize| WAITING.lock().unwrap().contains(&l);
        assert!(has(a) && has(b));
        done(a);
        assert!(!has(a) && has(b));
        done(b);
        done(b);
        assert!(!has(b));
    }
}
