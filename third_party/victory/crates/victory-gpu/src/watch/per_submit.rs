//! (watchcut, #448) `VICTORY_WATCH_PER_SUBMIT=1` (read at start; off by default): one write-watch
//! asking record per submission, so submission K's refreshes keep answering from K's asking
//! while submission K+1 asks into its own (submitpipe's staged preparation, perfaudit r5 lever
//! #1, -8..-12 ms estimated).
//!
//! The journal keeps one asking that stands ([`super::ask_once`], `JOURNAL`): `ask_once` of K+1
//! starts with [`super::ask_once_end`], which clears what K asked, while K's refreshes may still
//! read it. With the switch, the asking a submission makes is also kept in a record of its own
//! ([`ask`]), and a thread that says which submission it works for ([`enter`]) answers from that
//! record ([`standing`]); every other thread, and every thread while no record is entered,
//! answers from the journal exactly as before.
//!
//! Why K's record stays right while K+1 asks: an answer is the asking number it stands for and
//! the pages' stamps. K's number is older than any asking made after it, so a page found
//! written later carries a newer stamp than the answer: the copy that takes it is marked as of
//! K's asking and is copied again at the next look (never left stale; at worst copied twice).
//! Nothing ever moves a record's number forward.
//!
//! API for submitpipe (all no-ops with the switch off):
//! - [`ask`]`(id, ranges)`: K's asking (as `ask_once(ranges)`), kept as K's record.
//! - [`enter`]`(id)`: the calling thread works for K until the guard drops; its journal answers
//!   come from K's record where it covers the range, else from the journal.
//! - [`current`]: the submission the calling thread works for (0: none), to hand to helpers.
//! - [`finish`]`(id)`: K's refreshes are done; the record goes.
//!
//! Also, always on: how long journal readers wait for the journal's lock (the asking holds it for
//! writing across its kernel calls), for trustno1 #3760/#3756 (r21 #3).

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, RwLock};

/// Whether submissions keep asking records of their own.
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if FORCED.with(Cell::get) {
        return true;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_WATCH_PER_SUBMIT").is_ok_and(|v| v.trim() == "1"))
}

#[cfg(test)]
thread_local! {
    pub(super) static FORCED: Cell<bool> = const { Cell::new(false) };
}

/// One submission's asking: the page ranges it covers and the number it stands for.
pub(crate) struct Record {
    ahead: Vec<(usize, usize)>,
    ordered: bool,
    asked: u64,
}

impl Record {
    fn covers(&self, first: usize, last: usize) -> bool {
        super::reservation::covered_in(&self.ahead, self.ordered, first, last)
    }
}

static RECORDS: RwLock<Option<HashMap<u64, Arc<Record>>>> = RwLock::new(None);

thread_local! {
    static CURRENT: Cell<u64> = const { Cell::new(0) };
}

/// Since the last line: journal reads, of them waited for the lock, nanoseconds waited; answers
/// from a record; records kept.
static TOLD: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// Submission `id`'s asking about `ranges` (everything its lists refresh): [`super::ask_once`],
/// then kept as `id`'s record. Without the switch: `ask_once` alone.
#[allow(dead_code)] // submitpipe's staged preparation (#482) calls it
pub fn ask(id: u64, ranges: &[(usize, usize)]) {
    super::ask_once(ranges);
    keep(id);
}

/// [`ask`] with [`super::ask_share::ask_once_shared`] in place of `ask_once`: the ranges of the
/// submissions handed over behind `id` (`queued`) and `id`'s hand-over stamp. True: kept the
/// shared asking.
#[allow(dead_code)] // submitpipe's host side (#448) calls it
pub fn ask_shared(id: u64, own: &[(usize, usize)], queued: &[(usize, usize)], submitted_after: u64) -> bool {
    let kept = super::ask_share::ask_once_shared(own, queued, submitted_after);
    keep(id);
    kept
}

/// The journal's asking that stands, kept as submission `id`'s record.
fn keep(id: u64) {
    if !on() || id == 0 {
        return;
    }
    let record = {
        let j = super::JOURNAL.read().unwrap_or_else(|e| e.into_inner());
        if !j.kept {
            return;
        }
        Arc::new(Record {
            ahead: j.ahead.clone(),
            ordered: j.ordered,
            asked: j.ahead_asked,
        })
    };
    RECORDS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(id, record);
    TOLD[4].fetch_add(1, Relaxed);
}

/// The calling thread works for submission `id` until the guard drops.
#[must_use]
#[allow(dead_code)] // submitpipe's staged preparation (#482) calls it
pub fn enter(id: u64) -> Entered {
    Entered(CURRENT.with(|c| c.replace(id)))
}

pub struct Entered(u64);

impl Drop for Entered {
    fn drop(&mut self) {
        CURRENT.with(|c| c.set(self.0));
    }
}

/// The submission the calling thread works for (0: none).
#[allow(dead_code)] // submitpipe's staged preparation (#482) calls it
pub fn current() -> u64 {
    CURRENT.with(Cell::get)
}

/// Submission `id`'s refreshes are done: its record goes.
#[allow(dead_code)] // submitpipe's staged preparation (#482) calls it
pub fn finish(id: u64) {
    if !on() || id == 0 {
        return;
    }
    if let Some(all) = RECORDS.write().unwrap_or_else(|e| e.into_inner()).as_mut() {
        all.remove(&id);
    }
}

/// The record of the submission the calling thread works for, if any.
fn mine() -> Option<Arc<Record>> {
    let id = CURRENT.with(Cell::get);
    if id == 0 || !on() {
        return None;
    }
    RECORDS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()?
        .get(&id)
        .cloned()
}

/// The asking that stands for pages `[first, last)`: from the calling thread's submission record
/// where it covers them, else from the journal (as before the switch). `None`: none stands.
pub(super) fn standing(first: usize, last: usize) -> Option<u64> {
    let record = mine();
    if let Some(asked) = from_record(record.as_deref(), first, last) {
        TOLD[3].fetch_add(1, Relaxed);
        return Some(asked);
    }
    let j = read_journal();
    super::reservation::covered(&j, first, last).then_some(j.ahead_asked)
}

/// The record's answer for `[first, last)`, where it covers them.
fn from_record(record: Option<&Record>, first: usize, last: usize) -> Option<u64> {
    record.filter(|r| r.covers(first, last)).map(|r| r.asked)
}

/// The journal for reading, its wait counted.
fn read_journal() -> std::sync::RwLockReadGuard<'static, super::Journal> {
    TOLD[0].fetch_add(1, Relaxed);
    match super::JOURNAL.try_read() {
        Ok(j) => j,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            let began = std::time::Instant::now();
            let j = super::JOURNAL.read().unwrap_or_else(|e| e.into_inner());
            TOLD[1].fetch_add(1, Relaxed);
            TOLD[2].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
            j
        }
    }
}

/// With the asking's lines.
pub(super) fn line(frames: f64) {
    if frames <= 0.0 {
        return;
    }
    let [reads, waited, ns, records, kept] =
        TOLD.each_ref().map(|n| n.swap(0, Relaxed) as f64 / frames);
    tracing::info!(
        "write-watch journal reads per frame (VICTORY_WATCH_PER_SUBMIT={}): {reads:.0} reads, {waited:.1} waited for \
         the lock (held across an asking's kernel calls) {:.2} ms; {records:.0} answered from a submission's record, \
         {kept:.1} records kept",
        u8::from(on()),
        ns / 1e6
    );
}

#[cfg(test)]
#[path = "per_submit_tests.rs"]
pub(in crate::watch) mod tests;
