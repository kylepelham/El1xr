//! `VICTORY_WATCH_PER_SUBMIT`: the journal's answers are those of before the switch when nobody
//! overlaps, and a submission's refreshes keep its asking while the next one asks.

use super::*;
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};

const PAGE: usize = super::super::PAGE;

/// A write-watched allocation of `pages` 64 KiB pages, committed.
fn watched(pages: usize) -> usize {
    // SAFETY: a fresh allocation of our own.
    let at = unsafe { VirtualAlloc(std::ptr::null(), pages * PAGE, MEM_RESERVE | MEM_COMMIT | 0x20_0000, PAGE_READWRITE) };
    assert!(!at.is_null());
    at as usize
}

fn write(at: usize) {
    // SAFETY: committed above.
    unsafe { (at as *mut u8).write_volatile(1) };
}

/// These tests one at a time: each asks and ends the journal's one asking.
pub(in crate::watch) static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Forced(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);
impl Forced {
    fn on() -> Self {
        let alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        FORCED.with(|f| f.set(true));
        Self(alone)
    }
}
impl Drop for Forced {
    fn drop(&mut self) {
        FORCED.with(|f| f.set(false));
    }
}

/// Answers from a record are taken only where it covers the range; otherwise (and with no
/// record) the journal's, so with nobody entered nothing changes.
#[test]
fn a_record_answers_only_what_it_covers() {
    let record = Record { ahead: vec![(10, 20), (30, 40)], ordered: true, asked: 7 };
    assert_eq!(from_record(Some(&record), 12, 18), Some(7));
    assert_eq!(from_record(Some(&record), 18, 32), None);
    assert_eq!(from_record(None, 12, 18), None);
    let unordered = Record { ahead: vec![(30, 40), (10, 20)], ordered: false, asked: 9 };
    assert_eq!(from_record(Some(&unordered), 31, 33), Some(9));
}

/// With the switch on and one submission at a time (asked, entered, finished before the next
/// asks), every answer equals the journal's, as without the switch.
#[test]
fn one_submission_at_a_time_answers_as_the_journal() {
    let _on = Forced::on();
    let base = watched(8);
    let ranges = [(base, base + 4 * PAGE)];
    let first = base / PAGE;
    for id in 1001..1004u64 {
        write(base + PAGE);
        ask(id, &ranges);
        let journal = {
            let j = super::super::JOURNAL.read().unwrap();
            super::super::reservation::covered(&j, first, first + 4).then_some(j.ahead_asked)
        };
        let entered = {
            let _k = enter(id);
            standing(first, first + 4)
        };
        let plain = standing(first, first + 4);
        assert_eq!(entered, journal, "entered, one at a time: the journal's answer");
        assert_eq!(plain, journal, "not entered: the journal's answer");
        finish(id);
        super::super::ask_once_end();
    }
}

/// K asks, its refreshes enter K; K+1 asks (ending K's asking in the journal). K's thread still
/// answers from K's asking, with K's number; a page written after K's asking and found by
/// K+1's carries a newer stamp than that answer (so it is copied again, never kept stale).
/// Broken on purpose (no record: finished early) the answer is gone, as before the switch.
#[test]
fn a_submission_keeps_its_asking_while_the_next_asks() {
    let _on = Forced::on();
    let base = watched(8);
    let (k, k1) = (2001u64, 2002u64);
    let rk = [(base, base + 2 * PAGE)];
    let rk1 = [(base, base + 2 * PAGE), (base + 4 * PAGE, base + 6 * PAGE)];
    let first = base / PAGE;
    write(base);
    ask(k, &rk);
    let _in_k = enter(k);
    let ak = standing(first, first + 2).expect("K's asking stands");
    write(base + PAGE);
    ask(k1, &rk1);
    assert_eq!(standing(first, first + 2), Some(ak), "K's thread answers from K's asking");
    let (now, pages) = super::super::asked(base, base + 2 * PAGE).expect("answered from K's record");
    assert_eq!(now, ak);
    let stamp = pages.iter().find(|p| p.0 == first + 1).map(|p| p.1).expect("the page K+1 found");
    assert!(stamp > now, "written after K's asking: newer than K's answer");
    // Another thread (not working for K) answers from the journal, as before.
    let other = std::thread::spawn(move || standing(first + 4, first + 6)).join().unwrap();
    assert!(other.is_some_and(|a| a > ak));
    // Broken on purpose: without K's record, K's thread loses it once K+1 ends its asking.
    finish(k);
    super::super::ask_once_end();
    assert_eq!(standing(first, first + 2), None, "broken on purpose and still answered");
    finish(k1);
}

/// With the switch off: `ask` is `ask_once`, nothing is kept, entering changes nothing.
#[test]
fn off_keeps_nothing() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let base = watched(4);
    ask(3001, &[(base, base + PAGE)]);
    let _k = enter(3001);
    assert!(mine().is_none());
    super::super::ask_once_end();
}
