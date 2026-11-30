//! (watchcut, #448) `VICTORY_ASK_SHARE=1` (live; off by default): one write-watch asking for a
//! submission and the ones the title has already handed over behind it.
//!
//! Submission K asks the kernel about its own ranges and those of the submissions queued behind
//! it ([`ask_once_shared`] with `queued`); a queued submission N then keeps K's asking instead of
//! asking again, when K's asking began after N was handed over. The title wrote what N reads
//! before it handed N over, so before K's kernel calls began: K's asking found those writes (or
//! an earlier asking did and noted them). So no write is found later than when N asks itself.
//!
//! The order is read from one counter ([`CLOCK`]): the host stamps N at its hand-over
//! ([`handed_over`]), and an asking takes a number from it before its kernel calls begin. Kept
//! only:
//! - in the frame it was made (every frame asks the kernel at least once, as `look_skip`);
//! - while no write of ours into title memory that the journal does not note happened since its
//!   asking began ([`share_break`]: a settle or copy-back, title code we ran, a remap, free or
//!   DirectStorage write, `quiet::forget`);
//! - and when it covers all of N's ranges (its 64 KiB pieces inside what the asking asked).
//!
//! Kept with the asking's own number, as `look_skip` takes one again: a copy refreshed since is
//! never told anything newer than it holds (at worst copied again).
//!
//! API for submitpipe (the host side; all no-ops beyond `ask_once` with the switch off):
//! - [`handed_over`]: when the title hands a submission over, its stamp.
//! - [`ask_once_shared`]`(own, queued, submitted_after)`: in place of `ask_once(own)`.
//! - [`share_break`]: after we write title memory the journal does not note.

use super::*;
use std::sync::atomic::{
    AtomicU64,
    Ordering::{Relaxed, SeqCst},
};
use victory_core::settings::Live;

/// Whether queued submissions keep an asking made for them.
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if FORCED.with(std::cell::Cell::get) {
        return true;
    }
    static ON: Live = Live::flag("VICTORY_ASK_SHARE");
    ON.get_bool()
}

#[cfg(test)]
thread_local! {
    pub(super) static FORCED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Hand-overs and askings in order: each takes the next number.
static CLOCK: AtomicU64 = AtomicU64::new(0);
/// Our writes into title memory the journal does not note ([`share_break`]).
static BREAKS: AtomicU64 = AtomicU64::new(0);

/// The last shared asking: what it asked, the number it stands for, when it began.
struct Shared {
    ahead: Vec<(usize, usize)>,
    ordered: bool,
    ahead_asked: u64,
    /// [`CLOCK`] when it began, before its kernel calls.
    began: u64,
    frame: u64,
    /// [`BREAKS`] before it began.
    breaks: u64,
}

static SHARED: Mutex<Option<Shared>> = Mutex::new(None);

/// Since the last line: kept; asked (of them with queued ranges); refused because of another
/// frame, handed over after the asking began, a break since, not covered; none saved.
static TOLD: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
const KEPT_N: usize = 0;
const ASKED_N: usize = 1;
const WITH_QUEUED: usize = 2;

/// The title hands a submission over: its stamp, for [`ask_once_shared`]'s `submitted_after`.
/// Taken after the title's writes for it (on the thread that hands it over).
#[allow(dead_code)] // submitpipe's host side (#448) calls it
pub(crate) fn handed_over() -> u64 {
    CLOCK.fetch_add(1, SeqCst) + 1
}

/// We wrote title memory and the journal does not note it: no submission keeps an asking made
/// before.
pub(crate) fn share_break() {
    BREAKS.fetch_add(1, SeqCst);
}

/// The submission with ranges `own`, handed over at `submitted_after` ([`handed_over`]; 0: not
/// stamped, never keeps), asks about its write-watched memory, as `ask_once(own)`: keeping the
/// last shared asking if it may (true), else asking the kernel about `own` and `queued` (the
/// ranges of the submissions handed over behind it), saved for them (false).
pub(crate) fn ask_once_shared(
    own: &[(usize, usize)],
    queued: &[(usize, usize)],
    submitted_after: u64,
) -> bool {
    if !on() || !once() {
        ask_once(own);
        return false;
    }
    if keep(own, submitted_after) {
        TOLD[KEPT_N].fetch_add(1, Relaxed);
        return true;
    }
    let breaks = BREAKS.load(SeqCst);
    let asked_before = ASKED.load(SeqCst);
    let began = CLOCK.fetch_add(1, SeqCst) + 1;
    let frame = crate::queue::presented();
    if queued.is_empty() {
        ask_once(own);
    } else {
        let mut all = Vec::with_capacity(own.len() + queued.len());
        all.extend_from_slice(own);
        all.extend_from_slice(queued);
        ask_once(&all);
        TOLD[WITH_QUEUED].fetch_add(1, Relaxed);
    }
    TOLD[ASKED_N].fetch_add(1, Relaxed);
    let saved = {
        let j = JOURNAL.read().unwrap_or_else(|e| e.into_inner());
        // Only a kernel asking made now (not one taken again, `look_skip`).
        (j.kept && j.ahead_asked > asked_before).then(|| Shared {
            ahead: j.ahead.clone(),
            ordered: j.ordered,
            ahead_asked: j.ahead_asked,
            began,
            frame,
            breaks,
        })
    };
    *SHARED.lock().unwrap_or_else(|e| e.into_inner()) = saved;
    false
}

/// Why `shared` may not stand for pages `pieces` of a submission handed over at
/// `submitted_after`, or `None` if it may.
fn refusal(
    shared: &Shared,
    frame: u64,
    breaks: u64,
    submitted_after: u64,
    pieces: &[(usize, usize)],
) -> Option<usize> {
    if shared.frame != frame {
        return Some(3);
    }
    if submitted_after == 0 || shared.began <= submitted_after {
        return Some(4);
    }
    if breaks != shared.breaks {
        return Some(5);
    }
    if !pieces
        .iter()
        .all(|&(a, b)| reservation::covered_in(&shared.ahead, shared.ordered, a, b))
    {
        return Some(6);
    }
    None
}

/// Whole 64 KiB pieces of `ranges`.
fn pieces(ranges: &[(usize, usize)]) -> Vec<(usize, usize)> {
    ranges
        .iter()
        .filter(|r| r.0 < r.1)
        .map(|&(a, b)| (a / PAGE, b.div_ceil(PAGE)))
        .collect()
}

/// Ends the asking that stands and puts the shared one in its place, if it may stand for `own`.
fn keep(own: &[(usize, usize)], submitted_after: u64) -> bool {
    let frame = crate::queue::presented();
    let pieces = pieces(own);
    // `SHARED` is let go before `JOURNAL` is taken.
    let plan = {
        let shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        match shared.as_ref() {
            None => Err(7),
            Some(s) => match refusal(s, frame, BREAKS.load(SeqCst), submitted_after, &pieces) {
                None => Ok((s.ahead.clone(), s.ordered, s.ahead_asked, s.breaks)),
                Some(why) => Err(why),
            },
        }
    };
    let (ahead, ordered, ahead_asked, breaks) = match plan {
        Ok(plan) => plan,
        Err(why) => {
            TOLD[why].fetch_add(1, Relaxed);
            return false;
        }
    };
    ask_once_end();
    let mut j = JOURNAL.write().unwrap_or_else(|e| e.into_inner());
    if j.kept || BREAKS.load(SeqCst) != breaks {
        TOLD[5].fetch_add(1, Relaxed);
        return false;
    }
    j.ahead = ahead;
    j.ordered = ordered;
    j.ahead_asked = ahead_asked;
    j.kept = true;
    KEPT.store(true, std::sync::atomic::Ordering::Release);
    true
}

/// With the asking's lines.
pub(super) fn line(frames: f64) {
    if frames <= 0.0 {
        return;
    }
    let [kept, asked, queued, frame, later, broken, uncovered, none] =
        TOLD.each_ref().map(|n| n.swap(0, Relaxed) as f64 / frames);
    if kept + asked == 0.0 {
        return;
    }
    tracing::info!(
        "write-watch shared askings per frame (VICTORY_ASK_SHARE={}): {kept:.1} kept, {asked:.1} asked \
         ({queued:.1} with queued submissions' ranges); not kept: {frame:.1} another frame, {later:.1} handed over \
         after the asking began, {broken:.1} our write since, {uncovered:.1} not covered, {none:.1} none saved",
        u8::from(on())
    );
}

#[cfg(test)]
#[path = "ask_share_tests.rs"]
mod tests;
