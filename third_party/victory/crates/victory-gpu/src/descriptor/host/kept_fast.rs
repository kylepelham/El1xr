//! (cpuhot, #469) `VICTORY_KEEP_REF_FAST=1` (live; off by default):
//! `HostHeap::keep_ref` first reads which resource a slot holds from an
//! array of raw pointers ([`Mirror`]), without taking the slot's lock, and
//! returns when it is the one asked for: the common case, a draw binding
//! what the slot already views. Only a change takes the slot's lock.
//!
//! trustno1 #3905 (issue, a profile on an RTX 4090) measured `keep_ref` at
//! 7.8 ms of the list threads per frame, about 6.4 of it in the
//! compare-and-swap of its per-slot `Mutex`, four 16-byte slots to a cache
//! line, so translators writing neighbouring slots kept taking the line from
//! each other even when nothing changed. A read leaves the line shared.
//!
//! Every writer of a slot sets its mirror under the slot's lock, with the
//! switch on or off, so the mirror only ever names what the slot holds (or
//! nothing, which only sends `keep_ref` to the lock as before). A reader that
//! sees the resource asked for returns exactly as a reader under the lock
//! that saw it then would.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use victory_core::settings::Live;
use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

pub(crate) fn on() -> bool {
    static ON: Live = Live::flag("VICTORY_KEEP_REF_FAST");
    ON.get_bool()
}

/// The raw pointer of the resource each kept slot holds, 0 for none, and
/// (scout r24 #8, trustno1 #4041) one bit per slot that holds something, so a
/// scan of the heap (`slots_showing`, `slots_by_class`) skips empty runs of
/// 64 slots and takes no slot lock.
pub(crate) struct Mirror(Vec<AtomicUsize>, Vec<AtomicU64>);

impl Mirror {
    pub(crate) fn new(len: usize) -> Self {
        Self(
            (0..len).map(|_| AtomicUsize::new(0)).collect(),
            (0..len.div_ceil(64)).map(|_| AtomicU64::new(0)).collect(),
        )
    }

    /// What slot `index` holds (0: nothing), read without its lock.
    pub(crate) fn raw(&self, index: usize) -> usize {
        self.0.get(index).map_or(0, |m| m.load(Ordering::Acquire))
    }

    /// Every slot that holds something, with what it holds.
    pub(crate) fn held(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.1.iter().enumerate().flat_map(move |(w, block)| {
            let mut bits = block.load(Ordering::Acquire);
            std::iter::from_fn(move || {
                while bits != 0 {
                    let index = w * 64 + bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    let raw = self.raw(index);
                    if raw != 0 {
                        return Some((index, raw));
                    }
                }
                None
            })
        })
    }

    /// Slot `index` holds `resource` (read without its lock).
    pub(crate) fn holds(&self, index: u32, resource: &ID3D12Resource) -> bool {
        self.0.get(index as usize).is_some_and(|m| {
            m.load(Ordering::Acquire) == windows::core::Interface::as_raw(resource) as usize
        })
    }

    /// Slot `index` now holds `resource`; call with the slot's lock held.
    pub(crate) fn set(&self, index: usize, resource: Option<&ID3D12Resource>) {
        if let Some(m) = self.0.get(index) {
            let raw = resource.map_or(0, |r| windows::core::Interface::as_raw(r) as usize);
            m.store(raw, Ordering::Release);
            let (block, bit) = (&self.1[index / 64], 1u64 << (index % 64));
            if raw != 0 {
                block.fetch_or(bit, Ordering::Release);
            } else {
                block.fetch_and(!bit, Ordering::Release);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slot_holds_only_what_was_set_last() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let Some((buffer, _)) = host.upload_buffer(256) else {
            return;
        };
        let m = Mirror::new(4);
        assert!(!m.holds(1, &buffer));
        m.set(1, Some(&buffer));
        assert!(m.holds(1, &buffer));
        assert!(!m.holds(2, &buffer));
        assert!(!m.holds(9, &buffer));
        m.set(1, None);
        assert!(!m.holds(1, &buffer));
    }

    #[test]
    fn the_mirror_follows_keep_ref_and_eviction() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let Some(heap) = crate::descriptor::host::HostHeap::new(false, 4) else {
            return;
        };
        let Some((buffer, _)) = host.upload_buffer(4096) else {
            return;
        };
        let raw = windows::core::Interface::as_raw(&buffer) as usize;
        heap.keep_ref(2, &buffer);
        heap.keep_ref(2, &buffer);
        assert!(heap.kept_raw.holds(2, &buffer));
        assert_eq!(heap.kept_raw.held().collect::<Vec<_>>(), vec![(2, raw)], "the slots holding, by scan");
        assert_eq!(heap.shows(2, &buffer), Some(true));
        assert_eq!(heap.evict_resources_sync(&[raw].into_iter().collect()), 1);
        assert!(!heap.kept_raw.holds(2, &buffer));
        assert_eq!(heap.kept_raw.held().count(), 0);
        assert_eq!(heap.shows(2, &buffer), None);
        heap.keep_ref(2, &buffer);
        assert!(heap.kept_raw.holds(2, &buffer));
        assert!(heap.kept[2].lock().unwrap().is_some(), "kept again");
    }

    /// (CPU audit round 6 #4) `release_many` empties exactly the slots it
    /// gives back, and those slots are free again; a slot given back twice
    /// or a range past the heap's end changes nothing more.
    #[test]
    fn release_many_empties_the_slots_it_gives_back() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let Some(heap) = crate::descriptor::host::HostHeap::new(false, 16) else {
            return;
        };
        let Some((buffer, _)) = host.upload_buffer(4096) else {
            return;
        };
        let first = heap.dynamic(8).unwrap();
        let other = heap.dynamic(4).unwrap();
        for k in 0..8 {
            heap.keep_ref(first + k, &buffer);
        }
        heap.keep_ref(other, &buffer);
        let free = heap.free.load(std::sync::atomic::Ordering::Relaxed);
        heap.release_many(heap.id(), &[(first, 4), (first + 4, 4)]);
        assert_eq!(heap.free.load(std::sync::atomic::Ordering::Relaxed), free + 8);
        for k in 0..8 {
            assert!(heap.kept[(first + k) as usize].lock().unwrap().is_none(), "slot {k}");
            assert!(!heap.kept_raw.holds(first + k, &buffer));
        }
        assert!(heap.kept[other as usize].lock().unwrap().is_some(), "another table's slot keeps");
        heap.release_many(heap.id(), &[(first, 8), (u32::MAX - 4, 4)]);
        assert_eq!(heap.free.load(std::sync::atomic::Ordering::Relaxed), free + 8);
        assert!(heap.kept[other as usize].lock().unwrap().is_some());
        heap.release_many(heap.id(), &[(other, 4)]);
        assert!(heap.kept[other as usize].lock().unwrap().is_none());
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_KEEP_REF_FAST", "1", on, false, true);
    }
}
