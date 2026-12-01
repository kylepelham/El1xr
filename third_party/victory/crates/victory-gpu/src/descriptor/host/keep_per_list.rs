//! (entryhitch, #16) `VICTORY_KEEP_PER_LIST=1` (Live, off by default): the resources a fresh
//! descriptor table's dynamic slots view are held by the recording list, once each per list,
//! instead of by each slot.
//!
//! A dynamic slot is fresh (nothing kept) when a table takes it, so each slot's
//! [`super::HostHeap::keep_ref`] took the slot's lock and cloned the resource (an `AddRef` on a
//! COM object every recording thread that draws with it shares), and gave it back when the list's
//! slots were released (a `Release`, through `retire`). The multi-thread bench lost 190-300 ns a
//! slot at 8 threads. With the switch, while [`State::tables`](crate::draw) makes a table, each
//! distinct resource is handed to [`HostList::keep`] the first time the list's tables view it
//! (held until the list is reset, after it has run, as a dynamic slot's hold is) and the slot
//! keeps nothing.
//!
//! What changes besides the cost: a dynamic slot no longer names its resource in `kept`, so the
//! passes that find slots showing a texture being let go (`evict_slots`, the stale holds) do not
//! null a table slot of a list still to run; the list's hold keeps that texture alive until the
//! list has run, as before.

use std::cell::RefCell;
use std::collections::HashSet;
use std::hash::BuildHasherDefault;

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use crate::host::HostList;

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_KEEP_PER_LIST");

/// Whether tables' dynamic slots are held per list (`VICTORY_KEEP_PER_LIST`).
#[inline]
pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Identity hash for raw COM pointers (already unique and spread enough once shifted).
#[derive(Default)]
struct PtrHasher(u64);

impl std::hash::Hasher for PtrHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 << 8 | u64::from(b)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        }
    }
    fn write_usize(&mut self, n: usize) {
        self.0 = (n as u64 >> 4).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
}

#[derive(Default)]
struct Ctx {
    /// The list whose table is being made (0: none), and its reset count then.
    list: usize,
    reset_gen: u64,
    /// The list `held` is of (kept between its tables).
    owner: usize,
    /// Resources the list holds already (raw pointers), since its reset.
    held: HashSet<usize, BuildHasherDefault<PtrHasher>>,
    /// Holds taken / slots that took none.
    counts: [u64; 2],
}

thread_local! {
    static CTX: RefCell<Ctx> = RefCell::new(Ctx::default());
}

static COUNTS: [std::sync::atomic::AtomicU64; 2] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// A table of `list` is being made on this thread (with the switch); until [`end`], dynamic slots
/// it keeps resources for are held by `list`.
fn begin(list: &HostList) {
    let at = std::ptr::from_ref(list) as usize;
    let reset_gen = list.reset_gen();
    CTX.with_borrow_mut(|c| {
        if c.owner != at || c.reset_gen != reset_gen {
            c.held.clear();
            c.owner = at;
            c.reset_gen = reset_gen;
        }
        c.list = at;
    });
}

/// The table is made.
fn end() {
    CTX.with_borrow_mut(|c| {
        c.list = 0;
        if c.counts[0] + c.counts[1] >= 256 {
            for (i, n) in c.counts.iter_mut().enumerate() {
                COUNTS[i].fetch_add(std::mem::take(n), std::sync::atomic::Ordering::Relaxed);
            }
        }
    });
}

/// Inside [`begin`]..[`end`]: `resource` is held by the list (taken now if it is the list's first
/// hold of it) and the caller's slot keeps nothing. Outside: false, the slot keeps it as before.
pub(super) fn hold(resource: &ID3D12Resource) -> bool {
    CTX.with_borrow_mut(|c| {
        if c.list == 0 {
            return false;
        }
        crate::table_cross::kept(resource);
        let raw = windows::core::Interface::as_raw(resource) as usize;
        if c.held.insert(raw) {
            // SAFETY: `list` is the `&HostList` `begin` was given; the table being made borrows it
            // until `end`.
            let list = unsafe { &*(c.list as *const HostList) };
            list.keep(resource);
            c.counts[0] += 1;
        } else {
            c.counts[1] += 1;
        }
        true
    })
}

/// One line a second, once the switch was used.
pub(crate) fn line(frames: f64) {
    let [taken, shared] = COUNTS
        .each_ref()
        .map(|a| a.swap(0, std::sync::atomic::Ordering::Relaxed));
    if frames <= 0.0 || taken + shared == 0 {
        return;
    }
    tracing::info!(
        "table slot holds per frame (VICTORY_KEEP_PER_LIST={}): {:.0} resources held by their list, {:.0} slots that needed no hold of their own",
        u8::from(on()),
        taken as f64 / frames,
        shared as f64 / frames,
    );
}

/// [`begin`] for a table of `list` when the switch is on, [`end`] when dropped (on every way out
/// of the table, so no later keep names a list that is gone).
pub(crate) struct Scope(bool);

impl Scope {
    pub(crate) fn new(list: &HostList) -> Scope {
        let on = on();
        if on {
            begin(list);
        }
        Scope(on)
    }

    /// As [`Scope::new`] with the switch on (benches).
    #[cfg(test)]
    pub(crate) fn new_forced(list: &HostList) -> Scope {
        begin(list);
        Scope(true)
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        if self.0 {
            end();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptor::host::HostHeap;

    #[test]
    fn keep_per_list_switch_is_live() {
        victory_core::settings::check_live("VICTORY_KEEP_PER_LIST", "1", on, false, true);
    }

    #[test]
    fn a_tables_slots_hold_each_resource_once_through_the_list() {
        let Some(h) = crate::host::host() else { return };
        let Some(heap) = HostHeap::new(false, 16) else { return };
        let list = h.new_list().unwrap();
        let (a, _) = h.shared_buffer(256).unwrap();
        let (b, _) = h.shared_buffer(256).unwrap();
        let first = heap.dynamic(8).unwrap();
        let base = list.kept_len();
        {
            begin(&list);
            for k in 0..6 {
                heap.keep_ref(first + k, if k % 3 == 0 { &b } else { &a });
            }
            end();
        }
        assert_eq!(list.kept_len(), base + 2, "one hold per distinct resource");
        for k in 0..6 {
            assert!(heap.kept[(first + k) as usize].lock().unwrap().is_none(), "slot {k} keeps nothing");
        }
        // The next table of the same list adds no hold for the same resources.
        begin(&list);
        heap.keep_ref(first + 6, &a);
        end();
        assert_eq!(list.kept_len(), base + 2);
        // After a reset the list holds again; outside a table a slot keeps as before.
        list.close();
        list.reset();
        let base = list.kept_len();
        begin(&list);
        heap.keep_ref(first + 7, &a);
        end();
        assert_eq!(list.kept_len(), base + 1);
        heap.keep_ref(first, &b);
        assert!(heap.kept[first as usize].lock().unwrap().is_some());
        heap.release_many(heap.id(), &[(first, 8)]);
        list.close();
        list.reset();
    }
}
