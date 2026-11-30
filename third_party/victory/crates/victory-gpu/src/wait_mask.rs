//! The mask of the title's 32-bit memory-value wait (`WaitMemoryValue`, list slot 71:
//! `(address, comparison, reference: u32, mask: u32, flags: u32)`). We took only the first
//! three and compared the whole low 32 bits: with a partial mask a wait can count as met too
//! early (a race, wrong ordering between queues) or never (a stall until the guard gives up).
//! Source: MiniVI PR #207 (Androtim), portscout r21 #4.
//!
//! - `VICTORY_WAIT_MASK_LOG=1` (live, diag): one line for each distinct (mask, comparison,
//!   flags) the title passes, with the waits seen so far (at most [`LINES_MOST`] lines).
//! - `VICTORY_WAIT_MASK=1` (live, off by default): a 32-bit wait compares `value & mask` with
//!   its reference. A mask of 0 counts as the full mask (logged as such), so a wait never
//!   compares nothing.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const LINES_MOST: usize = 64;

#[cfg(test)]
thread_local! {
    static TEST_ON: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether 32-bit waits apply their mask (`VICTORY_WAIT_MASK=1`).
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_ON.get() {
        return on;
    }
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::new("VICTORY_WAIT_MASK", |v| {
            u64::from(v.is_some_and(|v| v.trim() == "1"))
        });
    ON.get_bool()
}

fn log_on() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::new("VICTORY_WAIT_MASK_LOG", |v| {
            u64::from(v.is_some_and(|v| v.trim() == "1"))
        });
    ON.get_bool()
}

/// The mask a 32-bit wait compares under: the title's, with 0 as the full mask.
pub(crate) fn effective(mask: u32) -> u32 {
    if mask == 0 { u32::MAX } else { mask }
}

/// `(value, reference)` as a 32-bit wait compares them.
pub(crate) fn compared(value: u64, reference: u64, mask: u32) -> (u64, u64) {
    let low = 0xFFFF_FFFFu64;
    if on() {
        ((value & low) & u64::from(effective(mask)), reference & low)
    } else {
        (value & low, reference & low)
    }
}

/// Waits seen, and those with a partial mask.
static SEEN: AtomicU64 = AtomicU64::new(0);
static PARTIAL: AtomicU64 = AtomicU64::new(0);
/// The distinct (mask, comparison, flags) logged.
static KINDS: Mutex<Vec<(u32, u32, u32)>> = Mutex::new(Vec::new());

/// At a 32-bit wait the title records.
pub(crate) fn note(address: u64, comparison: u32, reference: u64, mask: u32, flags: u32) {
    let seen = SEEN.fetch_add(1, Relaxed) + 1;
    if mask != u32::MAX {
        PARTIAL.fetch_add(1, Relaxed);
    }
    if !log_on() {
        return;
    }
    let mut kinds = KINDS.lock().unwrap_or_else(|e| e.into_inner());
    if kinds.len() >= LINES_MOST || kinds.contains(&(mask, comparison, flags)) {
        return;
    }
    kinds.push((mask, comparison, flags));
    drop(kinds);
    tracing::info!(
        mask = format_args!("{mask:#010x}"),
        comparison,
        flags = format_args!("{flags:#x}"),
        address = format_args!("{address:#x}"),
        reference = format_args!("{:#x}", reference & 0xFFFF_FFFF),
        seen,
        partial = PARTIAL.load(Relaxed),
        applied = on(),
        "wait mask: a new mask of the title's 32-bit memory-value waits (VICTORY_WAIT_MASK_LOG)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_the_whole_low_half_is_compared() {
        TEST_ON.set(Some(false));
        assert_eq!(compared(0xAB_1234_5612, 0x12, 0xFF), (0x1234_5612, 0x12));
        TEST_ON.set(None);
    }

    #[test]
    fn on_the_value_is_masked_and_zero_is_the_full_mask() {
        TEST_ON.set(Some(true));
        assert_eq!(compared(0xAB_1234_5612, 0x12, 0xFF), (0x12, 0x12));
        assert_eq!(compared(0x1234_5612, 0x12, 0), (0x1234_5612, 0x12));
        assert_eq!(
            compared(u64::MAX, u64::MAX, u32::MAX),
            (0xFFFF_FFFF, 0xFFFF_FFFF)
        );
        TEST_ON.set(None);
    }

    #[test]
    fn the_switches_are_live() {
        victory_core::settings::check_live("VICTORY_WAIT_MASK", "1", on, false, true);
        victory_core::settings::check_live("VICTORY_WAIT_MASK_LOG", "1", log_on, false, true);
    }
}
