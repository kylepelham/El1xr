//! (trustno1 #3850, duckey-dev, ported) A page-mapping copy's ranges mapped
//! under locks taken once (`VICTORY_MAP_ONCE=1`, `victory_gpu::map_once`):
//! the page table and the remapping lock of every address the copy changes
//! are taken once for the whole call, and each range is then mapped as
//! [`super::map_alias`] or [`super::map_alias_constant`] maps it alone, in the
//! same order, so the views made are the same. Without it each range took
//! both again.
//!
//! What a range would tell the GPU side of pages shown there already
//! (`VICTORY_REMAP_SAME=1`) is told once the remapping lock is let go, as a
//! range alone tells it outside that lock.

use std::cell::{Cell, RefCell};

use victory_gpu::alias_later::AliasOp;

use super::{Physical, physical_timed, side_by_side, tell_joined, touched};

thread_local! {
    /// The remapping lock of the whole copy is held on this thread.
    static HELD: Cell<bool> = const { Cell::new(false) };
    /// What [`will_write`] keeps until the lock is let go.
    static WRITES: RefCell<Vec<(usize, usize)>> = const { RefCell::new(Vec::new()) };
}

/// Whether this thread holds the remapping lock for a whole copy
/// ([`super::changing`] then takes none of its own).
pub(super) fn held() -> bool {
    HELD.with(Cell::get)
}

/// The GPU side told `[at, at + len)` may have changed: now, or once the
/// copy's remapping lock is let go.
pub(super) fn will_write(at: usize, len: usize) {
    if held() {
        WRITES.with(|w| w.borrow_mut().push((at, len)));
    } else {
        victory_gpu::kernel_will_write(at, len);
    }
}

/// The batch page mapper (`victory_gpu::map_once::OncePageMapper`): every
/// range of `ops`, in order, with the page table and the remapping lock taken
/// once. `None` while the title's maps run side by side
/// (`VICTORY_MAP_THREADS_ALL`), which take their own locks on other threads.
pub fn map_aliases_once(ops: &[AliasOp]) -> Option<bool> {
    if side_by_side::all_on() {
        return None;
    }
    victory_gpu::priority::stream_thread();
    let _making = super::probe::Making::begin(super::probe::Kind::Copy);
    let _call = super::Call::begin();
    let mut physical = physical_timed();
    Some(map_held(&mut physical, ops, |ranges| {
        let asked = std::time::Instant::now();
        let held = victory_gpu::title_memory_remapping_ranges(ranges);
        victory_gpu::map_once::took_lock();
        let us = asked.elapsed().as_micros() as u64;
        super::CALL_SPLIT[3].fetch_add(us, std::sync::atomic::Ordering::Relaxed);
        victory_gpu::hitch::remap_note(victory_gpu::hitch::remap_part::REMAP_LOCK_US, us);
        held
    }))
}

/// `ops` mapped one after another under `lock` of every address they change
/// (as [`super::changing`] takes for one: the ranges and the whole of the views
/// reaching past them). True if every range was mapped.
fn map_held<L>(
    physical: &mut Physical,
    ops: &[AliasOp],
    lock: impl FnOnce(&[(usize, usize)]) -> L,
) -> bool {
    let ranges: Vec<(usize, usize)> = ops
        .iter()
        .map(|op| {
            let (lo, hi) = touched(physical, op.to as usize, op.len as usize);
            (lo, (hi - lo).max(1))
        })
        .collect();
    let ok = {
        let _held = lock(&ranges);
        let _joined = tell_joined::begin();
        let _once = Hold::begin();
        let join = super::map_join::on();
        let mut ok = true;
        let mut i = 0;
        while i < ops.len() {
            let n = if join { super::map_join::run_len(&ops[i..]) } else { 1 };
            if n > 1
                && let Some((done, joined)) = super::map_join::map(physical, &ops[i..i + n])
            {
                ok &= done;
                i += joined;
                continue;
            }
            let op = &ops[i];
            ok &= if op.constant {
                super::alias_constant_in(physical, op.to, op.from, op.len)
            } else {
                super::alias_in(physical, op.to, op.from, op.len)
            };
            i += 1;
        }
        ok
    };
    for (at, len) in WRITES.with(|w| std::mem::take(&mut *w.borrow_mut())) {
        victory_gpu::kernel_will_write(at, len);
    }
    ok
}

/// [`HELD`] set while it lives.
struct Hold;

impl Hold {
    fn begin() -> Hold {
        HELD.with(|h| h.set(true));
        Hold
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        HELD.with(|h| h.set(false));
    }
}

#[cfg(test)]
#[path = "map_once_tests.rs"]
mod tests;
