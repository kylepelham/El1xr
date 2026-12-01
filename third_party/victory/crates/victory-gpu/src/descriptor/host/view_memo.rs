//! (entryhitch, #16) `VICTORY_TABLE_VIEW_MEMO=1` (Live, off by default):
//! within one recording of a command list, memoizes the descriptors of fresh
//! descriptor table slots (`record -> (local slot, kind, epoch, kept)`) in a
//! per-thread CPU-only descriptor heap, and coalesces adjacent cached slots
//! into batched `CopyDescriptorsSimple(run_len)` calls.
//!
//! `view_cache::bench` measured `CopyDescriptorsSimple(8)` at 0.4 ns/slot
//! (`CopyDescriptorsSimple(1)` at 2.5 ns/slot, faster than scattered
//! `CopyDescriptors` at 3.7 ns/slot), while a cross-list
//! `VICTORY_TABLE_VIEW_CACHE` hit costs ~94 ns (texture) and ~119 ns (placed
//! buffer) because finding the title resource / host copies
//! (`resource::host_copy`, `first_shown`, `shadow::find`, `shadow::exact`) and
//! locking a cache shard dominates the hit. Here the first occurrence of a
//! record in a list resolves through the global view cache (when on, else
//! `make`) into the thread's private CPU heap and remembers it with the current
//! monotonic resource/shadow epoch. Repeated draws in the same list skip every
//! resource lookup, global lock, and per-slot atomic RMW; jointly contiguous
//! runs copy together in one `CopyDescriptorsSimple(run_len)` call at the end
//! of the table build.
//!
//! Safety:
//! - Texture views (SRV and UAV, object and placed) carry `resource::view_epoch()`,
//!   bumped after any texture host copy eviction/drop, texture release, placed
//!   texture removal, `TARGETS_AT` insert, `first_shown` change, or `prefilled`
//!   change.
//! - Buffer views (SRV and UAV, object and placed) carry `shadow::view_epoch()`,
//!   bumped after any `BUFFERS` register/unregister, `LOOSE` insert/eviction,
//!   `in_place_let_go`, or `EXACT` eviction.
//! - The epoch is sampled before resolving a miss, and mutations bump the epoch
//!   after updating their map (under the same lock), so no concurrent change can
//!   slip between a lookup and the epoch recorded with it.
//! - Each thread owns its private CPU heap exclusively (zero concurrent read/write
//!   race with global cache eviction). Before overwriting a stale slot or wrapping
//!   a full heap, any pending `CopyBatch` is flushed so `HostHeap::kept` always
//!   matches the descriptor written to every dynamic slot.
//! - Empty tiled textures (`tiled.is_some() && first_shown.is_none()`) are not
//!   memoized so `flicker::made_view` keeps reporting them and level uploads show
//!   at once.
//! - Cleared when the list resets (`forget`) or the thread starts a new recording.
//!
//! (entryhitch, #16) `VICTORY_TABLE_VIEW_MEMO_KEEP=1` (Live, off by default):
//! entries outlive the recording. Nothing in the safety above depends on the
//! recording: an entry is used only while its kind's epoch is the one it was
//! made at, and it holds the resource its descriptor shows (`kept`). Part Z
//! (b5z 04_cc): 9,600-21,600 memo misses a frame against 13,000-35,000 hits,
//! of them only 98-862 stale: nearly every miss was a record the thread had
//! resolved in an earlier list, sent again through the global cache's lookups
//! (`resource::host_copy`, `shadow::find`, `shadow::exact`, a shard lock) that
//! are most of the per-slot cost (TABLE_PROF `view making`, 42.7-45 ms a frame
//! in Part Y over 42,000 slots). With the switch a thread's entries go only
//! when stale: swept at its next recording once an epoch moved (letting
//! evicted copies go), and wholesale when its heap wraps.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;

use super::{HostHeap, View, make, placed_texture, view_cache};

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_TABLE_VIEW_MEMO");

/// Whether fresh table views are memoized per list (`VICTORY_TABLE_VIEW_MEMO`).
pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Slots in each recording thread's private CPU-only descriptor heap.
const SLOTS: u32 = 8192;

/// (tablereuse, #434) Slots used with `VICTORY_MEMO_WIDE=1`; the heap always has this many.
const SLOTS_WIDE: u32 = 65536;

static WIDE: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_MEMO_WIDE");

/// (tablereuse, #434) `VICTORY_MEMO_WIDE=1` (Live, off by default): a recording thread's memo
/// holds [`SLOTS_WIDE`] views (2 MB of descriptors the shaders do not see), not [`SLOTS`].
/// When its ring is full the memo forgets every entry at once; with 8-16 recording threads
/// each seeing several thousand records a frame, 8,192 filled in a few frames, and every record
/// after a wrap was "new to the thread" and resolved again through the global view cache.
pub(crate) fn wide_on() -> bool {
    WIDE.get_bool()
}

/// Slots this thread's memo may use now.
fn slots() -> u32 {
    #[cfg(test)]
    if let Some(wide) = WIDE_FORCED.get() {
        return if wide { SLOTS_WIDE } else { SLOTS };
    }
    if wide_on() { SLOTS_WIDE } else { SLOTS }
}

#[cfg(test)]
thread_local! {
    /// `VICTORY_MEMO_WIDE` as this test thread sets it.
    static WIDE_FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Times a thread's memo was full and forgot every entry.
static WRAPS: AtomicU64 = AtomicU64::new(0);

/// Maximum distinct contiguous `(dst, src)` runs held inline in [`CopyBatch`]
/// before flushing to D3D12.
const BATCH_CAP: usize = 32;

/// Flush thread-local hit/copy stats to [`COUNTS`] every N hits/slots so the
/// hot path performs zero atomic RMWs (`lock xadd`) per slot or per table.
const STAT_FLUSH: u64 = 64;

/// Memo hits, misses, stale rebuilds, batched copy calls, slots copied in batches.
static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

static KEEP: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_TABLE_VIEW_MEMO_KEEP");

/// Whether entries outlive the recording (`VICTORY_TABLE_VIEW_MEMO_KEEP`).
pub(crate) fn keep_on() -> bool {
    KEEP.get_bool()
}

/// Hits on entries an earlier list made (`VICTORY_TABLE_VIEW_MEMO_KEEP`); misses (with
/// `VICTORY_VIEW_MISS_DIAG`) on a record new to the thread, on one an earlier list made that
/// was still valid (a hit with the keep switch), on one stale.
static KEPT: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// The epochs at the last line (bumps per frame).
static EPOCHS_SEEN: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Texture let-goes at the last line (`resource::view_gen`).
static LET_GOES_SEEN: AtomicU64 = AtomicU64::new(0);

/// Single-instruction multiply-rotate hasher for 64-bit record keys `(idx | gen << 32)`.
#[derive(Default, Clone)]
struct FastU64State;

struct FastU64Hasher(u64);

impl BuildHasher for FastU64State {
    type Hasher = FastU64Hasher;

    #[inline]
    fn build_hasher(&self) -> FastU64Hasher {
        FastU64Hasher(0)
    }
}

impl Hasher for FastU64Hasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = self
                .0
                .wrapping_add(u64::from(b))
                .wrapping_mul(0xf135_7aea_2e62_a9c5);
        }
        self.0 = self.0.rotate_left(26);
    }

    #[inline]
    fn write_u64(&mut self, n: u64) {
        self.0 = n.wrapping_mul(0xf135_7aea_2e62_a9c5).rotate_left(26);
    }
}

/// Which monotonic invalidation epoch guards a memoized view.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    Texture,
    Buffer,
}

impl Kind {
    #[inline]
    fn epoch(self) -> u64 {
        match self {
            Kind::Texture => crate::resource::view_epoch(),
            Kind::Buffer => crate::shadow::view_epoch(),
        }
    }
}

/// Classifies a view into the epoch kind that guards its host resource(s).
/// `None` for constant buffers and samplers (not memoized here).
pub(super) fn kind_of(view: &View) -> Option<Kind> {
    const BUFFER: u32 = 1;
    match view {
        View::Constant(..) | View::Sampler(_) | View::ConsoleSampler(_) => None,
        View::Placed(_, resource, _) => Some(if resource[0] == BUFFER {
            Kind::Buffer
        } else {
            Kind::Texture
        }),
        View::Shader(r, _) | View::Unordered(r, _, _) => {
            if crate::resource::buffer_bytes(*r as crate::object::This).is_some() {
                Some(Kind::Buffer)
            } else {
                Some(Kind::Texture)
            }
        }
    }
}

/// Whether `view` is a shader view of a tiled texture with no level uploaded yet
/// (kept out of the memo so `flicker::made_view` fires and uploads show at once).
pub(crate) fn is_empty_tiled(view: &View) -> bool {
    let placed;
    let shown = match view {
        View::Shader(..) => view,
        View::Placed(false, ..) => match placed_texture(view) {
            Some(v) => {
                placed = v;
                &placed
            }
            None => return false,
        },
        _ => return false,
    };
    let &View::Shader(title, _) = shown else {
        return false;
    };
    let resource = title as crate::object::This;
    let Some(copy) = crate::resource::host_copy(resource) else {
        return false;
    };
    copy.tiled.is_some() && crate::resource::first_shown(resource).is_none()
}

/// Packs record words `[VIEW_TAG, idx, gen]` into a 64-bit map key.
#[inline]
fn record_key(words: [u32; 3]) -> u64 {
    u64::from(words[1]) | (u64::from(words[2]) << 32)
}

#[derive(Clone, Copy, Default)]
struct CopyRun {
    dst: u32,
    src: u32,
    len: u32,
}

/// Batched descriptor copies accumulated over one fresh table build, coalescing
/// jointly adjacent `(dst, src)` slots into `CopyDescriptorsSimple(run.len)`
/// calls (measured at 0.4 ns/slot for runs of 8 and 2.5 ns/slot for singletons,
/// both faster than scattered `CopyDescriptors` at 3.7 ns/slot on RTX 5090).
pub(crate) struct CopyBatch {
    runs: [CopyRun; BATCH_CAP],
    len: usize,
    total: u32,
    /// Accumulated copy calls and slots copied on this thread (flushed periodically).
    local_calls: u64,
    local_slots: u64,
}

impl CopyBatch {
    #[inline]
    pub(crate) const fn new() -> Self {
        CopyBatch {
            runs: [CopyRun {
                dst: 0,
                src: 0,
                len: 0,
            }; BATCH_CAP],
            len: 0,
            total: 0,
            local_calls: 0,
            local_slots: 0,
        }
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Appends `(dst, src)` to the batch, extending the last run when both
    /// `dst` and `src` advance by 1. Returns `false` if inline capacity is full
    /// (caller must flush and retry).
    #[inline]
    pub(super) fn push_raw(&mut self, dst: u32, src: u32) -> bool {
        if self.len > 0 {
            let last = &mut self.runs[self.len - 1];
            if last.dst + last.len == dst && last.src + last.len == src {
                last.len += 1;
                self.total += 1;
                return true;
            }
        }
        if self.len == BATCH_CAP {
            return false;
        }
        self.runs[self.len] = CopyRun { dst, src, len: 1 };
        self.len += 1;
        self.total += 1;
        true
    }

    /// Flushes all queued runs from CPU heap `(src_base, src_step)` into
    /// destination heap `(dst_base, dst_step)` via `CopyDescriptorsSimple`.
    #[inline]
    pub(super) fn flush_raw(
        &mut self,
        device: &ID3D12Device,
        dst_base: usize,
        dst_step: usize,
        src_base: usize,
        src_step: usize,
    ) {
        if self.len == 0 {
            return;
        }
        for i in 0..self.len {
            let run = self.runs[i];
            let dst = D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: dst_base + run.dst as usize * dst_step,
            };
            let src = D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: src_base + run.src as usize * src_step,
            };
            // SAFETY: valid CPU handles in live heaps; `run.len` fits both ranges.
            unsafe {
                device.CopyDescriptorsSimple(
                    run.len,
                    dst,
                    src,
                    D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                );
            }
        }
        self.local_calls += self.len as u64;
        self.local_slots += u64::from(self.total);
        if self.local_slots >= STAT_FLUSH {
            COUNTS[3].fetch_add(self.local_calls, Relaxed);
            COUNTS[4].fetch_add(self.local_slots, Relaxed);
            self.local_calls = 0;
            self.local_slots = 0;
        }
        self.len = 0;
        self.total = 0;
    }

    fn flush_host(&mut self, host: &HostHeap, src_base: usize, src_step: usize) {
        if self.len == 0 {
            return;
        }
        let Some(h) = crate::host::host() else {
            self.len = 0;
            self.total = 0;
            return;
        };
        self.flush_raw(&h.device, host.cpu, host.step as usize, src_base, src_step);
    }

    /// Flushes any pending copies queued against this thread's memo into `host`.
    pub(crate) fn flush(&mut self, host: &HostHeap) {
        if self.len == 0 {
            return;
        }
        let Some((src_base, src_step)) = MEMO.with(|cell| {
            let memo = cell.borrow();
            memo.as_ref().map(|m| (m.start, m.step))
        }) else {
            self.len = 0;
            self.total = 0;
            return;
        };
        self.flush_host(host, src_base, src_step);
        if self.local_calls > 0 {
            COUNTS[3].fetch_add(self.local_calls, Relaxed);
            COUNTS[4].fetch_add(self.local_slots, Relaxed);
            self.local_calls = 0;
            self.local_slots = 0;
        }
    }
}

struct MemoEntry {
    /// The recording that made or last used it.
    recording: u64,
    slot: u32,
    kind: Kind,
    epoch: u64,
    kept: ID3D12Resource,
    /// (tablereuse, `VICTORY_MEMO_TEXTURE_GEN`) The title texture whose host copy the
    /// descriptor shows (0: a buffer view) and its let-go counter (`resource::view_gen`).
    texture: usize,
    texture_gen: u32,
}

impl MemoEntry {
    /// Whether nothing it shows changed since it was made: its kind's epoch, and its texture's
    /// let-go counter.
    #[inline]
    fn valid(&self) -> bool {
        self.epoch == self.kind.epoch()
            && (self.texture == 0 || crate::resource::view_gen::of(self.texture) == self.texture_gen)
    }
}

/// The title texture whose host copy a texture view's descriptor shows: the view's own, or the
/// one a placed view resolves to (0: none, or a buffer).
fn shown_texture(kind: Kind, view: &View) -> usize {
    if kind != Kind::Texture {
        return 0;
    }
    match view {
        View::Shader(r, _) | View::Unordered(r, _, _) => *r,
        View::Placed(..) => match placed_texture(view) {
            Some(View::Shader(r, _) | View::Unordered(r, _, _)) => r,
            _ => 0,
        },
        _ => 0,
    }
}

/// Per-thread private CPU-only descriptor heap and record memo for one
/// command-list recording.
pub(super) struct ViewMemo {
    recording: u64,
    _heap: ID3D12DescriptorHeap,
    pub(super) start: usize,
    pub(super) step: usize,
    next: u32,
    local_hits: u64,
    entries: HashMap<u64, MemoEntry, FastU64State>,
    /// The epochs and texture let-goes at the last sweep of stale entries.
    swept: (u64, u64, u64),
    /// Overrides the keep switch (tests, benches).
    force_keep: Option<bool>,
}

impl ViewMemo {
    pub(super) fn new() -> Option<ViewMemo> {
        let host = crate::host::host()?;
        // SAFETY: plain object creation and queries; a heap the shaders do not see.
        unsafe {
            let heap: ID3D12DescriptorHeap = host
                .device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: SLOTS_WIDE,
                    ..Default::default()
                })
                .ok()?;
            let step = host
                .device
                .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
                as usize;
            let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
            Some(ViewMemo {
                recording: 0,
                _heap: heap,
                start,
                step,
                next: 0,
                local_hits: 0,
                entries: HashMap::with_capacity_and_hasher(256, FastU64State),
                swept: (0, 0, 0),
                force_keep: None,
            })
        }
    }

    #[inline]
    pub(super) fn slot(&self, i: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        debug_assert!(i < SLOTS_WIDE);
        D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: self.start + i as usize * self.step,
        }
    }

    #[inline]
    fn flush_local_hits(&mut self) {
        if self.local_hits > 0 {
            COUNTS[0].fetch_add(self.local_hits, Relaxed);
            self.local_hits = 0;
        }
    }

    fn keeps(&self) -> bool {
        self.force_keep.unwrap_or_else(keep_on)
    }

    /// Entries stay across recordings (forced on or off; tests and benches).
    #[cfg(test)]
    pub(super) fn set_keep(&mut self, keep: bool) {
        self.force_keep = Some(keep);
    }

    /// As [`forget`] for this memo (tests).
    #[cfg(test)]
    fn forget_for_test(&mut self, recording: u64) {
        if self.recording != recording {
            return;
        }
        if self.keeps() {
            self.flush_local_hits();
            self.recording = 0;
            self.sweep();
        } else {
            self.clear();
        }
    }

    /// Lets stale entries go (and the resources they hold), once an epoch moved since the last
    /// sweep. Their slots come back when the heap wraps.
    fn sweep(&mut self) {
        let now = (
            Kind::Texture.epoch(),
            Kind::Buffer.epoch(),
            crate::resource::view_gen::let_goes(),
        );
        if now == self.swept {
            return;
        }
        self.swept = now;
        self.entries.retain(|_, e| e.valid());
    }

    pub(super) fn clear(&mut self) {
        self.flush_local_hits();
        self.recording = 0;
        self.next = 0;
        self.entries.clear();
    }

    /// Resolves record `words` (`view`) in `recording`, pushing the copy into
    /// `batch` (or copying straight to `direct_to` if not memoizable).
    /// Calls `flush(batch, src_base, src_step)` if `batch` must flush first,
    /// and `keep(&kept)` with the host resource for `dst_index`.
    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve_slot(
        &mut self,
        recording: u64,
        words: [u32; 3],
        view: &View,
        dst_index: u32,
        direct_to: D3D12_CPU_DESCRIPTOR_HANDLE,
        batch: &mut CopyBatch,
        use_cache_tex: bool,
        use_cache_buf: bool,
        mut flush: impl FnMut(&mut CopyBatch, usize, usize),
        keep: impl FnOnce(&ID3D12Resource),
    ) -> bool {
        let keeps = self.keeps();
        let diag = super::miss_diag::on();
        if self.recording != recording {
            if !batch.is_empty() {
                flush(batch, self.start, self.step);
            }
            self.flush_local_hits();
            self.recording = recording;
            if keeps || diag {
                self.sweep();
            } else {
                self.next = 0;
                self.entries.clear();
            }
        }
        let key = record_key(words);
        // Fast path: memo hit with matching resource/shadow epoch (zero locks, zero atomic RMW).
        let hit = match self.entries.get_mut(&key) {
            Some(e) if e.valid() => {
                if e.recording == recording {
                    true
                } else if keeps {
                    e.recording = recording;
                    KEPT[0].fetch_add(1, Relaxed);
                    true
                } else {
                    KEPT[2].fetch_add(1, Relaxed);
                    false
                }
            }
            Some(_) => {
                if diag {
                    KEPT[3].fetch_add(1, Relaxed);
                }
                false
            }
            None => {
                if diag {
                    KEPT[1].fetch_add(1, Relaxed);
                }
                false
            }
        };
        if hit && let Some(entry) = self.entries.get(&key) {
            if !batch.push_raw(dst_index, entry.slot) {
                flush(batch, self.start, self.step);
                let pushed = batch.push_raw(dst_index, entry.slot);
                debug_assert!(pushed);
            }
            keep(&entry.kept);
            self.local_hits += 1;
            if self.local_hits >= STAT_FLUSH {
                self.flush_local_hits();
            }
            return true;
        }
        self.resolve_miss(
            key,
            words,
            view,
            dst_index,
            direct_to,
            batch,
            use_cache_tex,
            use_cache_buf,
            flush,
            keep,
        )
    }

    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn resolve_miss(
        &mut self,
        key: u64,
        words: [u32; 3],
        view: &View,
        dst_index: u32,
        direct_to: D3D12_CPU_DESCRIPTOR_HANDLE,
        batch: &mut CopyBatch,
        use_cache_tex: bool,
        use_cache_buf: bool,
        mut flush: impl FnMut(&mut CopyBatch, usize, usize),
        keep: impl FnOnce(&ID3D12Resource),
    ) -> bool {
        let old = self.entries.remove(&key);
        if let Some(o) = &old {
            // Flush before overwriting the reused slot so no earlier slot in
            // this table can read the new descriptor with the old `kept` resource.
            if !batch.is_empty() {
                flush(batch, self.start, self.step);
            }
            if !o.valid() {
                COUNTS[2].fetch_add(1, Relaxed);
            }
        }
        let Some(kind) = kind_of(view) else {
            return false;
        };
        // Sample the epoch *before* resolving: any concurrent mutation bumps it
        // *after* updating its map, so a miss that saw pre-mutation state stores
        // the old epoch and misses again on the next draw.
        let epoch_before = kind.epoch();
        // The texture's let-go counter likewise, before its host copy is looked up.
        let texture = shown_texture(kind, view);
        let texture_gen = crate::resource::view_gen::of(texture);
        let local_slot = match old {
            Some(ref e) => e.slot,
            None => {
                if self.next >= slots() {
                    if !batch.is_empty() {
                        flush(batch, self.start, self.step);
                    }
                    self.entries.clear();
                    self.next = 0;
                    WRAPS.fetch_add(1, Relaxed);
                }
                self.next
            }
        };
        let dst = self.slot(local_slot);
        let began = super::miss_diag::start();
        let filled = fill_slot(kind, view, words, dst, use_cache_tex, use_cache_buf);
        super::miss_diag::timed(began);
        let Some((kept, memoizable)) = filled else {
            return false;
        };
        if !memoizable {
            // Empty tiled view: copy once straight to the table slot and do not
            // memoize so `flicker::made_view` fires and level uploads show at once.
            if let Some(host) = crate::host::host() {
                // SAFETY: `dst` is a slot of our private CPU heap, `direct_to` is the table slot.
                unsafe {
                    host.device.CopyDescriptorsSimple(
                        1,
                        direct_to,
                        dst,
                        D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    );
                }
            }
            keep(&kept);
            COUNTS[1].fetch_add(1, Relaxed);
            return true;
        }
        if old.is_none() {
            self.next += 1;
        }
        keep(&kept);
        self.entries.insert(
            key,
            MemoEntry {
                recording: self.recording,
                slot: local_slot,
                kind,
                epoch: epoch_before,
                kept,
                texture,
                texture_gen,
            },
        );
        if !batch.push_raw(dst_index, local_slot) {
            flush(batch, self.start, self.step);
            let pushed = batch.push_raw(dst_index, local_slot);
            debug_assert!(pushed);
        }
        COUNTS[1].fetch_add(1, Relaxed);
        true
    }
}

impl Drop for ViewMemo {
    fn drop(&mut self) {
        self.flush_local_hits();
    }
}

/// Populates private CPU descriptor slot `dst` for `view` (using the global
/// cross-list `ViewCache` when enabled for that kind, else `make`).
/// Returns `(kept_resource, memoizable)`.
fn fill_slot(
    kind: Kind,
    view: &View,
    words: [u32; 3],
    dst: D3D12_CPU_DESCRIPTOR_HANDLE,
    use_cache_tex: bool,
    use_cache_buf: bool,
) -> Option<(ID3D12Resource, bool)> {
    match kind {
        Kind::Texture => {
            if use_cache_tex && matches!(view, View::Shader(..) | View::Placed(false, ..)) {
                return view_cache::cache()?.copy_texture_memo(view, words, dst);
            }
            super::miss_diag::note(super::miss_diag::Why::OtherKind);
            let kept = make(view, dst).and_then(|(k, _)| k)?;
            Some((kept, !is_empty_tiled(view)))
        }
        Kind::Buffer => {
            if use_cache_buf && super::buffer_srv_args(view).is_some() {
                let kept = view_cache::cache()?.copy_buffer(view, words, dst)?;
                return Some((kept, true));
            }
            super::miss_diag::note(super::miss_diag::Why::OtherKind);
            let kept = make(view, dst).and_then(|(k, _)| k)?;
            Some((kept, true))
        }
    }
}

thread_local! {
    static MEMO: RefCell<Option<ViewMemo>> = const { RefCell::new(None) };
}

/// Drops this thread's memoized entries if they belong to `recording`
/// (called when a command list resets or drops so held `ID3D12Resource`s
/// are released right away).
pub(crate) fn forget(recording: u64) {
    if recording == 0 {
        return;
    }
    MEMO.with(|cell| {
        if let Ok(mut memo) = cell.try_borrow_mut()
            && let Some(m) = memo.as_mut()
            && m.recording == recording
        {
            if m.keeps() {
                // The thread's entries stay; only the list is gone.
                m.flush_local_hits();
                m.recording = 0;
                m.sweep();
            } else {
                m.clear();
            }
        }
    });
}

impl HostHeap {
    /// Makes dynamic slot `index` from this thread's per-list view memo for
    /// `recording` (populating through the global view cache when on, else
    /// `make`), queueing the descriptor copy into `batch`. Returns `false` if
    /// the host cannot make this view (nothing queued; caller falls back to
    /// `make_at`).
    pub(crate) fn make_memoized(
        &self,
        recording: u64,
        words: [u32; 3],
        view: &View,
        index: u32,
        batch: &mut CopyBatch,
    ) -> bool {
        if self.sampler || recording == 0 || words[0] != super::VIEW_TAG {
            return false;
        }
        let use_cache_tex = view_cache::on();
        let use_cache_buf = view_cache::buffers_on();
        MEMO.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                *slot = ViewMemo::new();
            }
            let Some(memo) = slot.as_mut() else {
                return false;
            };
            memo.resolve_slot(
                recording,
                words,
                view,
                index,
                self.cpu(index),
                batch,
                use_cache_tex,
                use_cache_buf,
                |b, base, step| b.flush_host(self, base, step),
                |res| self.keep_ref(index, res),
            )
        })
    }
}

/// One line a second, once the memo was asked.
pub(crate) fn line(frames: f64) {
    let c = COUNTS.each_ref().map(|a| a.swap(0, Relaxed));
    let k = KEPT.each_ref().map(|a| a.swap(0, Relaxed));
    let wraps = WRAPS.swap(0, Relaxed);
    let now = [Kind::Texture.epoch(), Kind::Buffer.epoch()];
    let bumps = [0, 1].map(|i| now[i].saturating_sub(EPOCHS_SEEN[i].swap(now[i], Relaxed)));
    let let_goes = crate::resource::view_gen::let_goes();
    let let_goes = let_goes.saturating_sub(LET_GOES_SEEN.swap(let_goes, Relaxed));
    if frames <= 0.0 || c.iter().all(|&n| n == 0) {
        return;
    }
    if keep_on() || k.iter().any(|&n| n > 0) {
        tracing::info!(
            "table view memo across lists per frame (VICTORY_TABLE_VIEW_MEMO_KEEP={}): {:.0} hits on an earlier list's entries; \
             misses (VICTORY_VIEW_MISS_DIAG): {:.0} records new to the thread, {:.0} valid from an earlier list, {:.0} stale; \
             epoch bumps {:.1} texture, {:.1} buffer; {:.1} texture let-goes, each its own textures' (VICTORY_MEMO_TEXTURE_GEN={})",
            u8::from(keep_on()),
            k[0] as f64 / frames,
            k[1] as f64 / frames,
            k[2] as f64 / frames,
            k[3] as f64 / frames,
            bumps[0] as f64 / frames,
            bumps[1] as f64 / frames,
            let_goes as f64 / frames,
            u8::from(crate::resource::view_gen::on()),
        );
    }
    let avg = if c[3] > 0 {
        c[4] as f64 / c[3] as f64
    } else {
        0.0
    };
    tracing::info!(
        "table view memo per frame (VICTORY_TABLE_VIEW_MEMO={}): {:.0} hits, {:.0} misses ({:.0} stale), \
         {:.0} copy calls for {:.0} slots ({:.1} slots/call); {:.2} full memos forgot every entry \
         (VICTORY_MEMO_WIDE={}: {} slots a thread)",
        u8::from(on()),
        c[0] as f64 / frames,
        c[1] as f64 / frames,
        c[2] as f64 / frames,
        c[3] as f64 / frames,
        c[4] as f64 / frames,
        avg,
        wraps as f64 / frames,
        u8::from(wide_on()),
        slots(),
    );
}

#[cfg(test)]
#[path = "view_memo_tests.rs"]
mod tests;
