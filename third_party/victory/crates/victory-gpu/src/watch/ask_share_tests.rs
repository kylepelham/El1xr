//! `VICTORY_ASK_SHARE`: a write the title made before handing submission N over is found by N's
//! asking or an earlier one, never later; and nothing changes when nobody shares.

use super::*;
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};

const PAGE: usize = super::super::PAGE;

/// A write-watched allocation of `pages` 64 KiB pages, committed.
fn watched(pages: usize) -> usize {
    // SAFETY: a fresh allocation of our own.
    let at = unsafe {
        VirtualAlloc(
            std::ptr::null(),
            pages * PAGE,
            MEM_RESERVE | MEM_COMMIT | 0x20_0000,
            PAGE_READWRITE,
        )
    };
    assert!(!at.is_null());
    at as usize
}

fn write(at: usize) {
    // SAFETY: committed above.
    unsafe { (at as *mut u8).write_volatile(1) };
}

/// One at a time with the per-submission tests: each asks and ends the journal's one asking.
struct Forced(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);
impl Forced {
    fn on() -> Self {
        let alone = super::super::per_submit::tests::ALONE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        FORCED.with(|f| f.set(true));
        *SHARED.lock().unwrap() = None;
        Self(alone)
    }
}
impl Drop for Forced {
    fn drop(&mut self) {
        FORCED.with(|f| f.set(false));
        ask_once_end();
    }
}

/// The stamp the journal holds for `page`, and the asking that stands for `[at, at + len)`.
fn found(at: usize, len: usize, page: usize) -> (u64, Option<u64>) {
    let (now, pages) = super::super::asked(at, at + len).expect("an asking stands for the range");
    (now, pages.iter().find(|p| p.0 == page).map(|p| p.1))
}

#[test]
fn kept_only_in_its_frame_after_the_hand_over_unbroken_and_covering() {
    let shared = Shared {
        ahead: vec![(10, 20), (30, 40)],
        ordered: true,
        ahead_asked: 9,
        began: 5,
        frame: 2,
        breaks: 1,
    };
    assert_eq!(refusal(&shared, 2, 1, 4, &[(12, 14), (30, 40)]), None);
    assert_eq!(
        refusal(&shared, 3, 1, 4, &[(12, 14)]),
        Some(3),
        "another frame"
    );
    assert_eq!(
        refusal(&shared, 2, 1, 5, &[(12, 14)]),
        Some(4),
        "handed over after the asking began"
    );
    assert_eq!(
        refusal(&shared, 2, 1, 0, &[(12, 14)]),
        Some(4),
        "not stamped"
    );
    assert_eq!(
        refusal(&shared, 2, 2, 4, &[(12, 14)]),
        Some(5),
        "our write since"
    );
    assert_eq!(
        refusal(&shared, 2, 1, 4, &[(18, 22)]),
        Some(6),
        "not covered"
    );
    assert_eq!(refusal(&shared, 2, 1, 4, &[]), None);
}

/// The title writes N's page and hands N over; K asks for itself and N; N keeps K's asking,
/// which found the write: the page carries a stamp no newer than the asking N stands on.
#[test]
fn a_write_before_the_hand_over_is_found_by_the_shared_asking() {
    let _on = Forced::on();
    let base = watched(8);
    let own_k = [(base, base + 2 * PAGE)];
    let own_n = [(base + 4 * PAGE, base + 6 * PAGE)];
    let stamp_k = handed_over();
    write(base + 5 * PAGE);
    let stamp_n = handed_over();
    assert!(!ask_once_shared(&own_k, &own_n, stamp_k), "K asks");
    let (asked_k, _) = found(base, 2 * PAGE, base / PAGE);
    ask_once_end();
    assert!(ask_once_shared(&own_n, &[], stamp_n), "N keeps K's asking");
    let (now, stamp) = found(base + 4 * PAGE, 2 * PAGE, base / PAGE + 5);
    assert_eq!(now, asked_k, "N stands on K's asking, with its number");
    let stamp = stamp.expect("the write before N's hand-over is found");
    assert!(
        stamp <= now,
        "found by the asking N stands on or an earlier one"
    );
}

/// K asked before N was handed over (the title wrote N's page after K's kernel calls): N asks
/// itself and finds the write. Broken on purpose (N's order ignored) it keeps K's asking and the
/// write is not found by it: found later than N's own asking would.
#[test]
fn a_submission_handed_over_after_the_asking_began_asks_itself() {
    let _on = Forced::on();
    let base = watched(8);
    let own_k = [(base, base + 2 * PAGE)];
    let own_n = [(base + 4 * PAGE, base + 6 * PAGE)];
    let stamp_k = handed_over();
    assert!(!ask_once_shared(&own_k, &own_n, stamp_k));
    ask_once_end();
    write(base + 5 * PAGE);
    let stamp_n = handed_over();
    assert!(
        !ask_once_shared(&own_n, &[], stamp_n),
        "handed over after K's asking began: asks"
    );
    let (now, stamp) = found(base + 4 * PAGE, 2 * PAGE, base / PAGE + 5);
    assert!(stamp.is_some_and(|s| s <= now), "found by N's own asking");
    ask_once_end();

    // Broken on purpose: the same order, kept as if N were handed over before K's asking.
    assert!(!ask_once_shared(&own_k, &own_n, handed_over()));
    ask_once_end();
    write(base + 4 * PAGE);
    let _late = handed_over();
    assert!(ask_once_shared(&own_n, &[], 1), "the order ignored: kept");
    let (now, stamp) = found(base + 4 * PAGE, 2 * PAGE, base / PAGE + 4);
    assert!(
        !stamp.is_some_and(|s| s <= now),
        "broken on purpose and still found"
    );
}

/// A write of ours the journal does not note since the asking: N asks itself.
#[test]
fn our_write_since_the_asking_breaks_the_share() {
    let _on = Forced::on();
    let base = watched(8);
    let own_k = [(base, base + 2 * PAGE)];
    let own_n = [(base + 4 * PAGE, base + 6 * PAGE)];
    let stamp_k = handed_over();
    let stamp_n = handed_over();
    assert!(!ask_once_shared(&own_k, &own_n, stamp_k));
    ask_once_end();
    share_break();
    assert!(
        !ask_once_shared(&own_n, &[], stamp_n),
        "a break since: asks"
    );
    // Ranges the shared asking did not ask: asks.
    let stamp_m = handed_over();
    assert!(!ask_once_shared(&own_k, &own_n, handed_over()));
    ask_once_end();
    assert!(
        !ask_once_shared(&[(base + 6 * PAGE, base + 7 * PAGE)], &[], stamp_m),
        "not covered: asks"
    );
}

/// With no queued ranges and nothing to keep, the journal is left as `ask_once` leaves it; with
/// the switch off, `ask_once_shared` is `ask_once`.
#[test]
fn nobody_sharing_leaves_the_journal_as_ask_once() {
    let _on = Forced::on();
    let base = watched(8);
    let ranges = [(base, base + 2 * PAGE), (base + 4 * PAGE, base + 5 * PAGE)];
    let plain = |j: &Journal| (j.ahead.clone(), j.ordered, j.kept);
    ask_once(&ranges);
    let alone = plain(&JOURNAL.read().unwrap());
    ask_once_end();
    assert!(!ask_once_shared(&ranges, &[], 0));
    assert_eq!(plain(&JOURNAL.read().unwrap()), alone);
    ask_once_end();
    FORCED.with(|f| f.set(false));
    *SHARED.lock().unwrap() = None;
    assert!(!ask_once_shared(&ranges, &[], handed_over()));
    assert_eq!(plain(&JOURNAL.read().unwrap()), alone);
    assert!(SHARED.lock().unwrap().is_none(), "off: nothing saved");
}
