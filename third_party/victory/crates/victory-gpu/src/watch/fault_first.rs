//! (watchcut, #448; CPU audit r6 #20) `VICTORY_FAULT_BIT_FIRST=1` (Live; off by default): with
//! `VICTORY_GUARD_4K=1` and `VICTORY_FAULT_TRUST=1`, a write fault on a 4 KiB page another
//! thread's fault opened already is let go before it waits for the block's claim.
//!
//! The claimed path ([`super::guard4k::fault`]) lets such a fault go on the same bits
//! ([`super::fault_trust`]'s rule: noted open, noted writable, not this thread's fault at the same
//! address within a millisecond), only after waiting behind the walk or fault that holds the claim.
//! The block must still be guarded and not aliased (the shard's read lock, as the claimed path
//! reads it). If a check makes the page read-only between our look and the write, the write
//! faults again at the same address; that one is not let go here (the repeat is left in place,
//! not taken) and goes the claimed way, which asks Windows. No write is missed: letting a faulted
//! write go never writes anything by itself.

use super::Guards;
use victory_core::settings::Live;

pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED.get() {
        return forced;
    }
    static ON: Live = Live::flag("VICTORY_FAULT_BIT_FIRST");
    ON.get_bool()
}

#[cfg(test)]
thread_local! {
    pub(super) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// A write fault at `at` in `block`, before its claim: `Some` if let go at once.
pub(super) fn fault(g: &Guards, block: usize, at: usize) -> Option<(usize, bool)> {
    if !super::guard4k::on() || !super::fault_trust::on() {
        return None;
    }
    if !g.protected.contains(block) || g.aliased.contains(block) {
        return None;
    }
    let bit = 1u64 << ((at % super::BLOCK) / super::KERNEL_PAGE);
    (super::guard4k::noted_open(block, bit) && super::fault_trust::let_go_first(block, bit, at))
        .then_some((0, true))
}
