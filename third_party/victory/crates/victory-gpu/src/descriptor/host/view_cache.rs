//! (feedcard, #88) `VICTORY_TABLE_VIEW_CACHE=1` (Live, off by default): a
//! texture view our fresh descriptor tables hold is made once, into a heap
//! the shaders do not see, and copied into every table that names the same
//! record after, across lists and frames (`VICTORY_LIST_VIEWS` keeps them
//! for one recording only).
//!
//! A table holding a constant buffer view is made afresh for each list that
//! binds it (`crate::draw::State::tables`), and each texture view in it was
//! made again: the description checked, the view created. b5s 04_cpu: 26.3
//! ms a frame of view making over the title's recording threads. Xenia makes
//! each texture view once, keyed by texture and view, and copies it.
//!
//! An entry is keyed by the record (`(tag, index, generation)`: the same
//! record is the same title view) and copied only while what its view shows
//! is what it was made from: the title texture the record (or its placed
//! memory) names, its host copy (told by its shared allocation, which the
//! entry keeps from reuse with a weak reference, not the copy itself, so an
//! idle copy can still be let go), the first level shown (levels on demand)
//! and the levels the store filled. Anything else is made again in place.
//! Only views that show the host copy itself are kept; buffer views,
//! unordered access, stand-ins and views the host cannot make are made in
//! the table's slot as before.
//!
//! After fxceless/victory-fork PR #1484 (`VICTORY_TABLE_VIEW_CACHE`,
//! KainanP), written for our `make`. Line: table views per frame.
//!
//! (entryhitch, #16) `VICTORY_TABLE_VIEW_CACHE_BUFFERS=1` (Live, off by
//! default; on its own or with the texture switch): buffer shader views
//! too, of buffer objects and of placed memory. Such a view is made on the
//! host copies of title memory it reads (`buffer_srv_copies`: its buffer's,
//! and the copy of its own bytes if it has one), and an entry is copied
//! only while those copies are the same ones by number (`Shadow::id`, never
//! given twice): a title buffer released and another made at the same
//! address gets new copies with new numbers, so its record is made again
//! and no slot is copied with a descriptor of a buffer let go. The ids are
//! the entry's generations; the copies themselves are found as making the
//! view finds them, and the slot keeps the one it shows alive (`keep`).
//! Unordered access is still made in the slot (its making notes writes).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, Weak};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use super::miss_diag::{self, Why};
use super::{HostHeap, View, make, placed_texture};
use crate::resource::HostTexture;

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_TABLE_VIEW_CACHE");

pub(crate) fn on() -> bool {
    ON.get_bool()
}

static BUFFERS: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_TABLE_VIEW_CACHE_BUFFERS");

/// Whether buffer shader views are kept too (`VICTORY_TABLE_VIEW_CACHE_BUFFERS`).
pub(crate) fn buffers_on() -> bool {
    BUFFERS.get_bool()
}

/// Whether a fresh table asks the cache at all.
pub(crate) fn any_on() -> bool {
    on() || buffers_on()
}

/// Locks the entries are spread over, by record.
const SHARDS: usize = 64;
/// Slots of the heap each shard uses: 65,536 in all (2 MB).
const PER_SHARD: u32 = 1024;

/// (tablereuse, #434) Slots each shard owns in the heap, and uses with `VICTORY_VIEW_CACHE_WIDE=1`:
/// 524,288 in all (16 MB of descriptors the card does not see).
const PER_SHARD_WIDE: u32 = 8192;

static WIDE: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_VIEW_CACHE_WIDE");

/// (tablereuse, #434) `VICTORY_VIEW_CACHE_WIDE=1` (Live, off by default): each shard's ring holds
/// [`PER_SHARD_WIDE`] views, not [`PER_SHARD`]. In game (train, dock, VIEW_MISS_DIAG) 12-13k views a
/// frame were made into the cache at 1.8-2.5 us each (21-33 ms a frame over all threads): 2-4k a
/// frame named as let go by the ring, and most of the 8-11k "new records" are too (the diag's
/// memory of let-go records holds 16k, under 2 frames of churn), while records new within two
/// frames are about 1.2k a frame (`VICTORY_TABLE_MISS_DIAG`). With 65,536 slots a record lived
/// about 5 frames.
pub(crate) fn wide_on() -> bool {
    #[cfg(test)]
    if let Some(wide) = WIDE_FORCED.get() {
        return wide;
    }
    WIDE.get_bool()
}

#[cfg(test)]
thread_local! {
    static WIDE_FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// This test thread's `VICTORY_VIEW_CACHE_WIDE` (None: the setting).
#[cfg(test)]
pub(crate) fn force_wide_for_test(wide: Option<bool>) {
    WIDE_FORCED.set(wide);
}

/// Slots each shard's ring uses now.
fn per_shard() -> u32 {
    if wide_on() { PER_SHARD_WIDE } else { PER_SHARD }
}

/// Copied from the cache, made into it, left to the table's slot; of
/// those, buffer views copied and made; since the last line.
static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// What a view shows besides its record: the title texture, its host copy,
/// the first level shown and the levels the store filled; for a buffer
/// view, the numbers of the host copies it reads (its buffer's, its own
/// bytes' or 0), and nothing else.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Shows {
    title: usize,
    copy: *const HostTexture,
    first: Option<u32>,
    prefilled: u32,
    copies: [u64; 2],
}

impl Shows {
    /// A buffer view on copies `whole` and `own`.
    fn buffer(copies: &super::BufferSrvCopies) -> Shows {
        Shows {
            title: 0,
            copy: std::ptr::null(),
            first: None,
            prefilled: 0,
            copies: [copies.0.id(), copies.1.as_ref().map_or(0, |own| own.0.id())],
        }
    }
}

/// What a slot of the cache was made from.
struct Entry {
    slot: u32,
    shows: Shows,
    /// Keeps `shows.copy`'s allocation from reuse while the entry lives.
    _copy: Weak<HostTexture>,
}

#[derive(Default)]
struct Shard {
    entries: HashMap<[u32; 3], Entry>,
    /// The record each of the shard's slots holds (`None`: free), and the
    /// slot to take next when every slot holds one.
    owners: Vec<Option<[u32; 3]>>,
    next: u32,
    /// (`VICTORY_VIEW_MISS_DIAG`) Records the ring let go, to tell them from new ones.
    let_go: std::collections::HashSet<[u32; 3]>,
}

impl Shard {
    /// The slot (of the shard's) for `key` made anew: the one it had, else
    /// the next in turn, whose record is forgotten (made again when asked).
    fn take(&mut self, key: [u32; 3]) -> u32 {
        if let Some(old) = self.entries.remove(&key) {
            return old.slot;
        }
        if self.owners.is_empty() {
            self.owners = vec![None; PER_SHARD_WIDE as usize];
        }
        // (A ring narrowed live starts again at its first slot; entries past it stay valid.)
        let at = if self.next >= per_shard() { 0 } else { self.next };
        self.next = (at + 1) % per_shard();
        if let Some(owner) = self.owners[at as usize].replace(key) {
            self.entries.remove(&owner);
            if miss_diag::on() {
                if self.let_go.len() >= 1 << 16 {
                    self.let_go.clear();
                }
                self.let_go.insert(owner);
            }
        }
        at
    }

    /// (`VICTORY_VIEW_MISS_DIAG`) Why `key` is made again, showing `shows` now.
    fn why_made(&mut self, key: &[u32; 3], shows: &Shows) -> Why {
        match self.entries.get(key) {
            None if self.let_go.remove(key) => Why::RingLetGo,
            None => Why::NewRecord,
            Some(e) if e.shows.copies != shows.copies => {
                if e.shows.copies[0] != shows.copies[0] {
                    Why::NewBufferCopy
                } else {
                    Why::NewOwnCopy
                }
            }
            Some(e) if e.shows.title != shows.title => Why::OtherTexture,
            Some(e) if e.shows.copy != shows.copy => Why::NewHostCopy,
            Some(e) if e.shows.first != shows.first => Why::FirstLevel,
            Some(_) => Why::LevelsFilled,
        }
    }

    /// The slot `key`'s entry has, if it was made from `shows`.
    fn found(&self, key: &[u32; 3], shows: &Shows) -> Option<u32> {
        self.entries
            .get(key)
            .filter(|e| e.shows == *shows)
            .map(|e| e.slot)
    }
}

pub(super) struct ViewCache {
    /// Held for its slots.
    _heap: ID3D12DescriptorHeap,
    cpu: usize,
    step: usize,
    shards: Vec<Mutex<Shard>>,
}

// SAFETY: the heap is written only through the device (free-threaded), a
// shard's slots only under its lock.
unsafe impl Send for ViewCache {}
// SAFETY: as above.
unsafe impl Sync for ViewCache {}

pub(super) fn cache() -> Option<&'static ViewCache> {
    static CACHE: std::sync::OnceLock<Option<ViewCache>> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            let host = crate::host::host()?;
            // SAFETY: plain object creation and queries; a heap the card does not see.
            unsafe {
                let heap: ID3D12DescriptorHeap = host
                    .device
                    .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                        Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                        NumDescriptors: SHARDS as u32 * PER_SHARD_WIDE,
                        ..Default::default()
                    })
                    .ok()?;
                let cpu = heap.GetCPUDescriptorHandleForHeapStart().ptr;
                let step = host
                    .device
                    .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
                    as usize;
                Some(ViewCache {
                    _heap: heap,
                    cpu,
                    step,
                    shards: (0..SHARDS).map(|_| Mutex::new(Shard::default())).collect(),
                })
            }
        })
        .as_ref()
}

fn shard_of(key: &[u32; 3]) -> usize {
    let mix = (u64::from(key[1]) | u64::from(key[2]) << 32).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (mix >> 58) as usize % SHARDS
}

impl ViewCache {
    fn slot(&self, slot: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: self.cpu + slot as usize * self.step,
        }
    }

    /// Writes record `key`'s view `view` to `to` from the cache, made there
    /// first if it is not or no longer shows what it shows now: the host
    /// texture the slot is to hold. `None`: a view the cache does not keep
    /// (nothing written).
    fn copy(
        &self,
        view: &View,
        key: [u32; 3],
        to: D3D12_CPU_DESCRIPTOR_HANDLE,
    ) -> Option<ID3D12Resource> {
        self.copy_texture_memo(view, key, to).map(|(texture, _)| texture)
    }

    /// [`copy`](Self::copy), also returning whether the view may be memoized
    /// per list (false for an empty tiled texture so `flicker::made_view` keeps
    /// reporting it and level uploads show at once).
    pub(super) fn copy_texture_memo(
        &self,
        view: &View,
        key: [u32; 3],
        to: D3D12_CPU_DESCRIPTOR_HANDLE,
    ) -> Option<(ID3D12Resource, bool)> {
        let placed;
        let shown = match view {
            View::Shader(..) => view,
            View::Placed(false, ..) => {
                placed = placed_texture(view)?;
                &placed
            }
            _ => {
                miss_diag::note(Why::OtherKind);
                return None;
            }
        };
        let &View::Shader(title, _) = shown else {
            miss_diag::note(Why::OtherKind);
            return None;
        };
        let resource = title as crate::object::This;
        if super::view_cache_fast::on() {
            // (tablereuse) The host copy from this thread's generation-checked cache (no lock
            // on the texture shared by every recording thread), and its first shown level from
            // that same copy instead of a second lookup.
            let found = crate::resource::with_host_copy_cached(resource, |copy| {
                let first = if crate::tiles::wanted() {
                    copy.tiled.as_ref().and_then(crate::tiles::Tiled::first_shown)
                } else {
                    None
                };
                self.copy_texture_on(shown, key, to, title, copy, first)
            });
            return match found {
                Some(found) => found,
                None => {
                    miss_diag::note(Why::NoHostCopy);
                    None
                }
            };
        }
        let Some(copy) = crate::resource::host_copy(resource) else {
            miss_diag::note(Why::NoHostCopy);
            return None;
        };
        let first = crate::resource::first_shown(resource);
        self.copy_texture_on(shown, key, to, title, &copy, first)
    }

    /// [`copy_texture_memo`](Self::copy_texture_memo) once texture `title`'s host copy `copy`
    /// and its first shown level `first` are known.
    fn copy_texture_on(
        &self,
        shown: &View,
        key: [u32; 3],
        to: D3D12_CPU_DESCRIPTOR_HANDLE,
        title: usize,
        copy: &std::sync::Arc<crate::resource::HostTexture>,
        first: Option<u32>,
    ) -> Option<(ID3D12Resource, bool)> {
        let shows = Shows {
            title,
            copy: std::sync::Arc::as_ptr(copy),
            first,
            prefilled: copy.prefilled.load(std::sync::atomic::Ordering::Acquire),
            copies: [0; 2],
        };
        let memoizable = copy.tiled.is_none() || shows.first.is_some();
        let device = &crate::host::host()?.device;
        let s = shard_of(&key);
        let base = s as u32 * PER_SHARD_WIDE;
        let mut shard = self.shards[s].lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = shard.found(&key, &shows) {
            // `make`'s note of a view with no level uploaded, as for a view made.
            super::flicker::made_view(copy, shows.first);
            // SAFETY: a slot of the cache made from this record and these; `to` a heap's slot.
            unsafe {
                device.CopyDescriptorsSimple(
                    1,
                    to,
                    self.slot(base + slot),
                    D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                )
            };
            COUNTS[0].fetch_add(1, Relaxed);
            return Some((copy.texture.clone(), memoizable));
        }
        if miss_diag::on() {
            let why = shard.why_made(&key, &shows);
            miss_diag::note(why);
        }
        let slot = shard.take(key);
        let made = make(shown, self.slot(base + slot)).and_then(|(kept, _)| kept);
        // A view of anything else than this host copy is not kept (its slot
        // is free again for the next record).
        let Some(texture) = made.filter(|t| t.as_raw() == copy.texture.as_raw()) else {
            shard.owners[slot as usize] = None;
            miss_diag::note(Why::StandIn);
            return None;
        };
        shard.entries.insert(
            key,
            Entry {
                slot,
                shows,
                _copy: std::sync::Arc::downgrade(copy),
            },
        );
        // SAFETY: as above.
        unsafe {
            device.CopyDescriptorsSimple(
                1,
                to,
                self.slot(base + slot),
                D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            )
        };
        COUNTS[1].fetch_add(1, Relaxed);
        Some((texture, memoizable))
    }

    /// [`copy`](Self::copy) for a buffer shader view: from the cache while
    /// the host copies it reads are the ones its entry was made on, else
    /// made there on them first. `None`: not a buffer shader view, or one
    /// the host cannot make (nothing written).
    pub(super) fn copy_buffer(
        &self,
        view: &View,
        key: [u32; 3],
        to: D3D12_CPU_DESCRIPTOR_HANDLE,
    ) -> Option<ID3D12Resource> {
        let (address, len, desc, buffer_view) = super::buffer_srv_args(view)?;
        let Some(copies) = super::buffer_srv_copies(address, len, &desc, buffer_view) else {
            miss_diag::note(Why::NoHostCopy);
            return None;
        };
        let shows = Shows::buffer(&copies);
        let shown = copies.1.as_ref().map_or(&copies.0, |own| &own.0).buffer.clone();
        let device = &crate::host::host()?.device;
        let s = shard_of(&key);
        let base = s as u32 * PER_SHARD_WIDE;
        let mut shard = self.shards[s].lock().unwrap_or_else(|e| e.into_inner());
        let slot = match shard.found(&key, &shows) {
            Some(slot) => {
                COUNTS[0].fetch_add(1, Relaxed);
                COUNTS[3].fetch_add(1, Relaxed);
                slot
            }
            None => {
                if miss_diag::on() {
                    let why = shard.why_made(&key, &shows);
                    miss_diag::note(why);
                }
                let slot = shard.take(key);
                let made = super::buffer_srv_on(
                    copies.0,
                    copies.1,
                    address,
                    len,
                    desc,
                    self.slot(base + slot),
                )
                .and_then(|(kept, _)| kept);
                let Some(made) = made.filter(|b| b.as_raw() == shown.as_raw()) else {
                    shard.owners[slot as usize] = None;
                    miss_diag::note(Why::StandIn);
                    return None;
                };
                drop(made);
                shard.entries.insert(
                    key,
                    Entry {
                        slot,
                        shows,
                        _copy: Weak::new(),
                    },
                );
                COUNTS[1].fetch_add(1, Relaxed);
                COUNTS[4].fetch_add(1, Relaxed);
                slot
            }
        };
        // SAFETY: a slot of the cache made from this record on these copies
        // (alive: `shown` is one, the other held by the lookup); `to` a heap's slot.
        unsafe {
            device.CopyDescriptorsSimple(
                1,
                to,
                self.slot(base + slot),
                D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            )
        };
        Some(shown)
    }
}

impl HostHeap {
    /// Makes slot `index` (a dynamic one) the view the title's record
    /// `words` names, from the cache of views made (the view read from the
    /// record words, as the key is). False: not one the cache keeps
    /// (nothing written); the caller makes it as before.
    pub(crate) fn make_cached(&self, words: [u32; 3], index: u32) -> bool {
        if self.sampler || words[0] != super::VIEW_TAG {
            return false;
        }
        let Some(view) = super::view_at(words[1], words[2]) else {
            COUNTS[2].fetch_add(1, Relaxed);
            miss_diag::note(Why::NoViewEntry);
            return false;
        };
        let made = cache().and_then(|c| {
            let to = self.cpu(index);
            if buffers_on() && super::buffer_srv_args(&view).is_some() {
                return c.copy_buffer(&view, words, to);
            }
            if !on() {
                return None;
            }
            c.copy(&view, words, to)
        });
        match made {
            Some(texture) => {
                self.keep(index, Some(texture));
                true
            }
            None => {
                COUNTS[2].fetch_add(1, Relaxed);
                false
            }
        }
    }
}

/// One line a frame, once a table asked.
pub(crate) fn line(frames: f64) {
    let c = COUNTS.each_ref().map(|a| a.swap(0, Relaxed));
    if frames <= 0.0 || c.iter().all(|&n| n == 0) {
        return;
    }
    tracing::info!(
        "table views per frame (VICTORY_TABLE_VIEW_CACHE={} BUFFERS={} WIDE={}): {:.0} copied from the cache, \
         {:.0} made into it, {:.0} made in the table as before; buffer views {:.0} copied, {:.0} made",
        u8::from(on()),
        u8::from(buffers_on()),
        u8::from(wide_on()),
        c[0] as f64 / frames,
        c[1] as f64 / frames,
        c[2] as f64 / frames,
        c[3] as f64 / frames,
        c[4] as f64 / frames,
    );
}

#[cfg(test)]
#[path = "view_cache_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "view_cache_bench.rs"]
mod bench;
#[cfg(test)]
#[path = "contention_bench.rs"]
mod contention_bench;
