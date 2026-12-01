//! (faultcut, #435) `VICTORY_FAULT_TRUST=1` (Live, off by default): a write fault that finds its
//! page opened already by another thread's fault does not ask Windows whether it is writable.
//!
//! With `VICTORY_GUARD_4K=1` a write fault on a guarded block opens its 4 KiB page under the block's
//! claim. Several of the title's threads write the same pages (rings of per-draw data), so a fault
//! often gets the claim only after another thread's fault opened the same page; it then asked
//! Windows (`writable`, a `VirtualQuery`) before it let the write go again. That query walks the
//! run of alike pages around the address and holds the address space against every change of
//! protection: part T (critpath) counted 8.8k such queries a frame, 11.9 ms of the title threads'
//! 12.8 ms of fault handling; perfaudit (#422) 3,011 faults in 15.7 ms a frame in the prison.
//! The same happens where the block was opened whole meanwhile (no longer guarded).
//!
//! With the switch our own bits answer: [`OPEN_RW`] holds, per block, the 4 KiB pages a fault made
//! writable under the claim and no close has made read-only since (cleared before every such
//! close, under the claim, and whenever the block is guarded whole again). The write is let go at
//! once. Where the bit is wrong (something else made the page read-only), the write faults again
//! at the same address at once; [`again`] lets one address through without a question once in a
//! row within a millisecond, so the second fault asks Windows as before and is handled as before.
//! The idea and the retry cap are trustno1-coder/VIctory-NVIDIA #1908's (`VICTORY_FAULT_ASK`,
//! from readmet3xt-lab/foxhound 4349ab56), on our claim-based 4 KiB guards instead of their
//! `OPENING` wait.
//!
//! No write is missed: letting a faulted write go again never writes anything by itself. If the
//! page is writable the write lands on a page noted open (the next check notes it written, as
//! before); if it is not, the write faults again and is handled as without the switch. Not in the
//! cache key: no shader or pipeline output.

use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed};
use std::sync::atomic::{AtomicPtr, AtomicU64};

use super::{BLOCK, Part, part_of};

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_FAULT_TRUST");

#[cfg(test)]
thread_local! {
    pub(super) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED.with(std::cell::Cell::get) {
        return forced;
    }
    ON.get_bool()
}

/// Bits 0-15 per block: its 4 KiB pages a fault made writable under the block's claim, not made
/// read-only since by a check. Room made by [`ready`] (never in the fault handler).
static OPEN_RW: [AtomicPtr<Part>; 1 << 16] =
    [const { AtomicPtr::new(std::ptr::null_mut()) }; 1 << 16];

/// Since the last line: faults let go on a page bit, on a block no longer guarded; faults that
/// asked Windows; of the let-go ones, those that faulted again at once (asked then).
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
const BY_PAGE: usize = 0;
const BY_BLOCK: usize = 1;
const ASKED: usize = 2;
const AGAIN: usize = 3;

/// Blocks `[from, to)` were made read-only whole: room for their bits, all cleared.
pub(super) fn ready(from: usize, to: usize) {
    let mut block = from;
    while block < to {
        let end = ((block / super::PART + 1) * super::PART).min(to);
        if let Some(part) = part_of(&OPEN_RW, block, true) {
            for b in block..end {
                part.0[b % super::PART].store(0, std::sync::atomic::Ordering::Release);
            }
        }
        block = end;
    }
}

/// A fault made the pages `bits` of `block` writable, its claim held.
pub(super) fn opened(block: usize, bits: u64) {
    if let Some(part) = part_of(&OPEN_RW, block, false) {
        part.0[block % super::PART].fetch_or(bits, AcqRel);
    }
}

/// A check is about to make the pages `bits` of `block` read-only, its claim held.
pub(super) fn closing(block: usize, bits: u64) {
    if bits != 0
        && let Some(part) = part_of(&OPEN_RW, block, false)
    {
        part.0[block % super::PART].fetch_and(!bits, AcqRel);
    }
}

fn open_now(block: usize, bit: u64) -> bool {
    part_of(&OPEN_RW, block, false)
        .is_some_and(|p| p.0[block % super::PART].load(Acquire) & bit != 0)
}

thread_local! {
    /// The address this thread's last write fault was let go at without a question, and when.
    static LAST: std::cell::Cell<(usize, Option<std::time::Instant>)> = const { std::cell::Cell::new((0, None)) };
}

/// Whether this thread's faulted write to `at` is let go without a question: not if the last one
/// let go was at the same address within a millisecond (it faulted again: the page is read-only).
fn again(at: usize) -> bool {
    again_at(at, std::time::Instant::now())
}

fn again_at(at: usize, now: std::time::Instant) -> bool {
    const NEAR: std::time::Duration = std::time::Duration::from_millis(1);
    let (last, when) = LAST.get();
    if last == at && when.is_some_and(|w| now.saturating_duration_since(w) < NEAR) {
        LAST.set((0, None));
        COUNTS[AGAIN].fetch_add(1, Relaxed);
        return false;
    }
    LAST.set((at, Some(now)));
    true
}

/// [`super::fault_first`]: whether a fault at `at` on page `bit` of `block`, before its claim, is
/// let go by the page's bit. A repeat (this thread's last let-go at `at`, within a millisecond) is
/// left in place, not taken, so the claimed path that follows finds it and asks Windows.
pub(super) fn let_go_first(block: usize, bit: u64, at: usize) -> bool {
    if !on() || !open_now(block, bit) {
        return false;
    }
    const NEAR: std::time::Duration = std::time::Duration::from_millis(1);
    let now = std::time::Instant::now();
    let (last, when) = LAST.get();
    if last == at && when.is_some_and(|w| now.saturating_duration_since(w) < NEAR) {
        return false;
    }
    LAST.set((at, Some(now)));
    COUNTS[BY_PAGE].fetch_add(1, Relaxed);
    FIRST.fetch_add(1, Relaxed);
    true
}

/// Since the last line: of the faults let go by the page's bit, those before the claim.
static FIRST: AtomicU64 = AtomicU64::new(0);

fn asked(at: usize) -> bool {
    COUNTS[ASKED].fetch_add(1, Relaxed);
    super::writable(at)
}

/// For a fault at `at` on a guarded `block` whose 4 KiB page (`bit`) is noted open, its claim
/// held: whether the page is writable now.
pub(super) fn page_writable(block: usize, bit: u64, at: usize) -> bool {
    if !on() {
        return super::writable(at);
    }
    if open_now(block, bit) && again(at) {
        COUNTS[BY_PAGE].fetch_add(1, Relaxed);
        return true;
    }
    asked(at)
}

/// For a fault at `at` on a block no longer guarded (opened whole meanwhile), its claim held:
/// whether the write is let go again.
pub(super) fn unguarded_writable(at: usize) -> bool {
    if !on() {
        return super::writable(at);
    }
    if again(at) {
        COUNTS[BY_BLOCK].fetch_add(1, Relaxed);
        return true;
    }
    asked(at)
}

/// With the 4 KiB guards' line.
pub(super) fn line(frames: f64) {
    let [page, block, asked, again] = COUNTS
        .each_ref()
        .map(|c| c.swap(0, Relaxed) as f64 / frames);
    let first = FIRST.swap(0, Relaxed) as f64 / frames;
    if !on() && page + block + asked == 0.0 {
        return;
    }
    tracing::info!(
        "write faults on pages already open per frame (VICTORY_FAULT_TRUST={}): {page:.0} let go by the page's bit \
         ({first:.0} before the claim, VICTORY_FAULT_BIT_FIRST={}), {block:.0} on blocks no longer guarded, \
         {asked:.0} asked Windows, {again:.1} faulted again at once",
        u8::from(on()),
        u8::from(super::fault_first::on())
    );
}

/// The pages of `block` noted writable, for tests.
#[cfg(test)]
pub(super) fn open_rw_of(block: usize) -> u64 {
    part_of(&OPEN_RW, block, false).map_or(0, |p| p.0[block % super::PART].load(Acquire))
}

#[cfg(test)]
pub(super) fn counts_for_test() -> [u64; 4] {
    COUNTS.each_ref().map(|c| c.load(Relaxed))
}

const _: () = assert!(BLOCK / super::KERNEL_PAGE <= 16);

#[cfg(test)]
mod tests {
    use super::again_at;

    #[test]
    fn one_address_is_let_go_once_in_a_row_within_a_millisecond() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let (a, b) = (0x1000_0000usize, 0x1000_1000usize);
        assert!(again_at(a, t0));
        assert!(
            !again_at(a, t0 + Duration::from_micros(10)),
            "faulted again at once: asked"
        );
        assert!(
            again_at(a, t0 + Duration::from_micros(20)),
            "after the question, trusted again"
        );
        assert!(
            again_at(b, t0 + Duration::from_micros(30)),
            "another address"
        );
        assert!(
            again_at(b, t0 + Duration::from_millis(2)),
            "a millisecond later"
        );
        std::thread::spawn(move || assert!(again_at(b, t0 + Duration::from_millis(2))))
            .join()
            .expect("per thread");
    }
}
