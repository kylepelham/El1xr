//! `VICTORY_HEAP_MIRROR` (restart; heapmirror, #479): the title's own descriptor tables read in
//! place, past the host heap too, instead of made afresh for every draw.
//!
//! The title builds most per-draw tables by copying records it made in its low view slots
//! (below the host count, which the host heap mirrors one for one) into a ring of slots past
//! the host heap (737,855..1,245,184 on the RTX 5090). A record copied there is the same 32
//! bytes as the one it came from, so the host view already in that low slot is the view the
//! copy names. This module keeps, per title view heap:
//!
//! - an index from record bytes (a 64-bit hash, checked against the bytes) to a low slot that
//!   holds them, kept up to date from the pages heap-sync finds written;
//! - the mirror table: dword `i` the host slot showing title slot `i` (its own below the host
//!   count, the low slot with the same record past it, else the null slot), in upload memory
//!   the shaders read (`victory_shader::emit::SLOT_MIRROR`), with a CPU copy binds compare
//!   against.
//!
//! `=1`: the index and the table are kept and counted (`heap mirror:` line), nothing reads them.
//! `=2`: also, shaders are translated to read a table whose byte offset carries
//! `MIRROR_FLAG` through the mirror table (shader cache key), and a graphics draw's table of
//! texture SRVs alone that would be made afresh only because it reaches past the host heap is
//! bound as the title's own offset with the flag: each slot checked against the title's record
//! at bind (a stale entry is found again or the table is made afresh as before), its low slots
//! mirrored and made readable as a direct table's are.
//!
//! Slots in flight: the mirror table entry of a ring slot changes only when the title's record
//! there changes, which the title does only after its fence says the frames reading it are done
//! (the assumption the one-for-one mirror below the host count already makes); a low slot the
//! title rewrites while a ring slot still names it fails the bind's byte check, so no bind
//! reads it through the table.
#![cfg(windows)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::Instant;

/// What names a view in a title slot: the first 12 of its 32 bytes, `[VIEW_TAG, view index,
/// generation]` as our `Create*View` writes them (`descriptor::record`). The other 20 bytes are
/// whatever the slot held before and name nothing, so a ring copy is matched on these alone.
pub(crate) type Record = [u32; 3];

/// The switch: 0 off, 1 kept and counted, 2 read by shaders and binds.
pub(crate) fn mode() -> u32 {
    static MODE: OnceLock<u32> = OnceLock::new();
    *MODE.get_or_init(|| {
        std::env::var("VICTORY_HEAP_MIRROR")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .unwrap_or(0)
            .min(2)
    })
}

thread_local! {
    static ALLOWED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the next `State::tables` may bind through the mirror: not for bake draws, nor for
/// programs a stand-in replaces (they take the tables' offsets as dynamic slots).
pub(crate) fn allow(on: bool) {
    ALLOWED.set(on);
}

/// See [`allow`].
pub(crate) fn allowed() -> bool {
    ALLOWED.get()
}

/// Tells the translator (`=2`), with the other heap switches it reads.
pub(crate) fn tell_translator() {
    victory_shader::emit::set_table_mirror(mode() == 2);
}

/// The hash of a record that names no view (never a low slot's entry).
const ZERO: u64 = 2;
const SHARDS: usize = 64;

fn hash(r: &Record) -> u64 {
    if r[0] != crate::descriptor::VIEW_TAG {
        return ZERO;
    }
    let mut h = 0x9E37_79B9_7F4A_7C15u64;
    for &w in &r[1..] {
        h = (h ^ u64::from(w)).wrapping_mul(0xFF51_AFD7_ED55_8CCD);
        h ^= h >> 29;
    }
    h | 1
}

/// The low slots holding one record: the title often holds one view in several slots, and
/// rewriting one of them must not lose the others.
#[derive(Default)]
struct Slots {
    first: u32,
    more: Vec<u32>,
}

/// What [`Core::note`] found of a written record.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Note {
    Unchanged,
    Low,
    Matched,
    Unmatched,
    Zero,
}

/// The index and the table of one title view heap, apart from the card.
pub(crate) struct Core {
    host_count: u32,
    null: u32,
    /// Per title slot: the hash of the record last seen there (0: never seen).
    seen: Box<[AtomicU64]>,
    /// Record hash -> the low slots holding it.
    index: Box<[RwLock<HashMap<u64, Slots>>]>,
    /// The table as the shaders read it (CPU copy).
    shadow: Box<[AtomicU32]>,
    /// The table in upload memory (`None` in tests).
    out: Option<*mut u32>,
}

// SAFETY: `out` is a persistent mapping written one dword at a time, the same value any racing
// writer would write; everything else is atomics and locks.
unsafe impl Send for Core {}
unsafe impl Sync for Core {}

impl Core {
    /// `slots` table entries: own below `host_count`, `null` past it.
    pub(crate) fn new(host_count: u32, null: u32, slots: u32, out: Option<*mut u32>) -> Self {
        let shadow: Box<[AtomicU32]> = (0..slots)
            .map(|i| AtomicU32::new(if i < host_count { i } else { null }))
            .collect();
        if let Some(out) = out {
            for (i, v) in shadow.iter().enumerate() {
                // SAFETY: inside the fresh mapping of `slots` dwords.
                unsafe { out.add(i).write(v.load(Relaxed)) };
            }
        }
        Self {
            host_count,
            null,
            seen: (0..slots).map(|_| AtomicU64::new(0)).collect(),
            index: (0..SHARDS).map(|_| RwLock::new(HashMap::new())).collect(),
            shadow,
            out,
        }
    }

    fn shard(&self, h: u64) -> &RwLock<HashMap<u64, Slots>> {
        &self.index[(h >> 58) as usize % SHARDS]
    }

    /// The table's entry for title slot `slot`.
    pub(crate) fn entry(&self, slot: u32) -> u32 {
        self.shadow
            .get(slot as usize)
            .map_or(self.null, |v| v.load(Relaxed))
    }

    fn set(&self, slot: u32, value: u32) {
        let Some(v) = self.shadow.get(slot as usize) else {
            return;
        };
        if v.swap(value, Relaxed) != value
            && let Some(out) = self.out
        {
            // SAFETY: `slot` is inside the mapping (as `shadow`).
            unsafe { out.add(slot as usize).write_volatile(value) };
        }
    }

    /// The low slot holding `rec` (hash `h`), checked against the bytes `read` gives.
    fn find(&self, rec: &Record, h: u64, read: &impl Fn(u32) -> Option<Record>) -> Option<u32> {
        if h == ZERO {
            return None;
        }
        let shard = self.shard(h).read().unwrap_or_else(|e| e.into_inner());
        let slots = shard.get(&h)?;
        std::iter::once(slots.first)
            .chain(slots.more.iter().copied())
            .find(|&low| read(low).as_ref() == Some(rec))
    }

    fn index_add(&self, h: u64, slot: u32) {
        let mut shard = self.shard(h).write().unwrap_or_else(|e| e.into_inner());
        match shard.entry(h) {
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert(Slots { first: slot, more: Vec::new() });
            }
            std::collections::hash_map::Entry::Occupied(mut o) => {
                let s = o.get_mut();
                if s.first != slot && !s.more.contains(&slot) {
                    s.more.push(slot);
                }
            }
        }
    }

    fn index_remove(&self, h: u64, slot: u32) {
        let mut shard = self.shard(h).write().unwrap_or_else(|e| e.into_inner());
        let Some(s) = shard.get_mut(&h) else {
            return;
        };
        if s.first == slot {
            match s.more.pop() {
                Some(next) => s.first = next,
                None => {
                    shard.remove(&h);
                }
            }
        } else if let Some(at) = s.more.iter().position(|&m| m == slot) {
            s.more.swap_remove(at);
        }
    }

    /// Title slot `slot` now holds `rec` (heap-sync, a written page): the index (a low slot)
    /// or the table entry (a slot past the host count) follows.
    pub(crate) fn note(
        &self,
        slot: u32,
        rec: &Record,
        read: &impl Fn(u32) -> Option<Record>,
    ) -> Note {
        let Some(seen) = self.seen.get(slot as usize) else {
            return Note::Unchanged;
        };
        let h = hash(rec);
        let prev = seen.swap(h, Relaxed);
        if prev == h {
            return Note::Unchanged;
        }
        if slot < self.host_count {
            if prev != 0 && prev != ZERO {
                self.index_remove(prev, slot);
            }
            if h != ZERO {
                self.index_add(h, slot);
            }
            return Note::Low;
        }
        let found = self.find(rec, h, read);
        self.set(slot, found.unwrap_or(self.null));
        match found {
            Some(_) => Note::Matched,
            None if h == ZERO => Note::Zero,
            None => Note::Unmatched,
        }
    }

    /// At a bind: the host slot showing title slot `slot`, which holds `rec` now, or `None`
    /// (no low slot holds it: the table is made afresh). The table entry is checked against
    /// the bytes and set again if the record or its low slot changed since.
    pub(crate) fn bind_slot(
        &self,
        slot: u32,
        rec: &Record,
        read: &impl Fn(u32) -> Option<Record>,
    ) -> Option<u32> {
        if slot < self.host_count {
            return Some(slot);
        }
        let seen = self.seen.get(slot as usize)?;
        let h = hash(rec);
        let at = self.entry(slot);
        if seen.load(Relaxed) == h && at != self.null && read(at).as_ref() == Some(rec) {
            return Some(at);
        }
        seen.store(h, Relaxed);
        let found = self.find(rec, h, read);
        self.set(slot, found.unwrap_or(self.null));
        found
    }
}

/// A title view heap's mirror on the card.
pub(crate) struct Mirror {
    id: u64,
    start: u64,
    title: u32,
    core: Core,
    buffer: windows::Win32::Graphics::Direct3D12::ID3D12Resource,
    gpu: u64,
    /// (`VICTORY_HEAP_MIRROR_POOL`) The first pooled host slot and the pool, taken on the first
    /// orphan (`None` inside: off, or the host had no room).
    pool: OnceLock<Option<(u32, crate::heap_mirror_pool::Pool)>>,
}

// SAFETY: the buffer is only kept by lists and read for its address.
unsafe impl Send for Mirror {}
unsafe impl Sync for Mirror {}

const MIRRORS: usize = 8;
static SLOTS: [OnceLock<&'static Mirror>; MIRRORS] = [const { OnceLock::new() }; MIRRORS];
static MAKING: Mutex<usize> = Mutex::new(0);

/// The mirror of host heap `id`, if made.
pub(crate) fn of(id: u64) -> Option<&'static Mirror> {
    SLOTS
        .iter()
        .map_while(|s| s.get())
        .find(|m| m.id == id)
        .copied()
}

/// The mirror of `heap` (view heap, 32-byte records), made on first ask: its table on the
/// card and its index from every record the title heap holds now.
fn mirror_of(
    heap: &crate::descriptor::Heap,
    host: &crate::descriptor::host::HostHeap,
) -> Option<&'static Mirror> {
    if let Some(m) = of(host.id()) {
        return Some(m);
    }
    let mut made = MAKING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(m) = of(host.id()) {
        return Some(m);
    }
    if *made >= MIRRORS {
        return None;
    }
    let began = Instant::now();
    let slots = victory_shader::emit::MIRROR_SLOTS;
    let (buffer, data) = crate::host::host()?.upload_buffer(u64::from(slots) * 4)?;
    crate::host::name(&buffer, || {
        "heap mirror: title view slot to host slot".to_owned()
    });
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    let null = victory_shader::emit::view_heap_limit();
    let title = heap.count().min(slots);
    let core = Core::new(
        host.count().min(title),
        null,
        slots,
        Some(data.cast::<u32>()),
    );
    let start = heap.start;
    let mirror: &'static Mirror = Box::leak(Box::new(Mirror {
        id: host.id(),
        start,
        title,
        core,
        buffer,
        gpu,
        pool: OnceLock::new(),
    }));
    let counts = mirror.scan(start as usize, start as usize + title as usize * 32, mode() == 1);
    let _ = SLOTS[*made].set(mirror);
    *made += 1;
    tracing::info!(
        title,
        host_count = host.count(),
        null,
        ms = began.elapsed().as_secs_f64() * 1e3,
        "heap mirror: made for a title view heap ({} low records, {} matched, {} unmatched, {} zero past the host count)",
        counts[1],
        counts[2],
        counts[3],
        counts[4]
    );
    Some(mirror)
}

impl Mirror {
    /// (`VICTORY_HEAP_MIRROR_POOL`) The pooled host slot showing `view` (named by `token`),
    /// made now if it was not pooled; `None` when off or every pool slot is in use.
    fn pooled(
        &self,
        host: &crate::descriptor::host::HostHeap,
        token: &Record,
        view: &crate::descriptor::View,
    ) -> Option<u32> {
        use crate::heap_mirror_pool::{Got, Pool, slots};
        let (first, pool) = self
            .pool
            .get_or_init(|| {
                let n = slots();
                let first = (n > 0).then(|| host.dynamic(n)).flatten()?;
                tracing::info!(first, n, "heap mirror pool: host slots taken");
                Some((first, Pool::new(n)))
            })
            .as_ref()?;
        let got = pool.get(token, crate::frame::current().max(1));
        POOL[match got {
            Got::Hit(_) => 0,
            Got::Made(_) => 1,
            Got::Full => 2,
        }]
        .fetch_add(1, Relaxed);
        match got {
            Got::Hit(i) => Some(first + i),
            Got::Made(i) => {
                host.make_at(first + i, view);
                Some(first + i)
            }
            Got::Full => None,
        }
    }

    /// A slot's record read in place, as `HostHeap::mirror` reads them (the heap's pages stay
    /// mapped while it lives).
    fn read(&self) -> impl Fn(u32) -> Option<Record> + '_ {
        move |slot| {
            (slot < self.title).then(|| {
                let at = self.start + u64::from(slot) * 32;
                // SAFETY: a descriptor slot of a live title heap in title memory.
                unsafe { (at as *const Record).read_unaligned() }
            })
        }
    }

    /// Notes every record in title bytes `[from, to)`; counts by [`Note`] (unchanged, low,
    /// matched, unmatched, zero). Past the host count only with `ring` (`=1`, to count them):
    /// at `=2` a ring slot is found when a bind reads it (`Core::bind_slot`), since heap-sync
    /// sees ~500,000 ring records a frame, most unchanged, and noting them all cost 35-45 ms a
    /// frame (measured, house, round 2).
    fn scan(&self, from: usize, to: usize, ring: bool) -> [u64; 5] {
        let mut counts = [0u64; 5];
        let start = self.start as usize;
        let reach = if ring { self.title } else { self.core.host_count };
        let end = start + reach as usize * 32;
        let (from, to) = (from.max(start), to.min(end));
        if from >= to {
            return counts;
        }
        let first = ((from - start) / 32) as u32;
        let last = ((to - start).div_ceil(32)) as u32;
        let read = self.read();
        let mut bytes = vec![0u8; 64 << 10];
        let mut slot = first;
        while slot < last {
            let n = (last - slot).min(2048);
            let chunk = &mut bytes[..n as usize * 32];
            if !crate::host::read_into((self.start + u64::from(slot) * 32) as *const u8, chunk) {
                slot += n;
                continue;
            }
            for (k, rec) in chunk.chunks_exact(32).enumerate() {
                let rec: Record = std::array::from_fn(|i| {
                    u32::from_le_bytes(rec[i * 4..i * 4 + 4].try_into().unwrap_or_default())
                });
                let note = self.core.note(slot + k as u32, &rec, &read);
                counts[note as usize] += 1;
            }
            slot += n;
        }
        counts
    }
}

/// Heap-sync's written title byte ranges of view heap `heap`: noted (`=1`, `=2`).
pub(crate) fn note_writes(
    ranges: &[(usize, usize)],
    heap: &crate::descriptor::Heap,
    host: &crate::descriptor::host::HostHeap,
) {
    if mode() == 0 || heap.samplers() || heap.count() <= host.count() {
        return;
    }
    let began = Instant::now();
    let Some(m) = mirror_of(heap, host) else {
        return;
    };
    let mut counts = [0u64; 5];
    for &(from, to) in ranges {
        for (c, n) in counts.iter_mut().zip(m.scan(from, to, mode() == 1)) {
            *c += n;
        }
    }
    for (c, n) in SYNC.iter().zip(counts) {
        c.fetch_add(n, Relaxed);
    }
    SYNC[5].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
}

/// The root SRV of the mirror table for a list drawing with `heap` (`=2`, `SLOT_MIRROR`): made
/// on first ask, also for a heap the host holds whole (then the table is every slot's own).
pub(crate) fn root(
    list: &crate::host::HostList,
    heap: &crate::descriptor::Heap,
    host: &crate::descriptor::host::HostHeap,
) -> Option<u64> {
    const ONCE: usize = usize::MAX - 0x479;
    // Past the last mirror a heap can have: any table of the right size (no table bound to this
    // heap is flagged, so the shader's read of it is never used).
    let m = mirror_of(heap, host).or_else(|| SLOTS[0].get().copied())?;
    if list.first_use(ONCE) {
        list.keep(&m.buffer);
    }
    Some(m.gpu)
}

/// Why a table was not bound through the mirror (`=2`).
#[derive(Clone, Copy)]
pub(crate) enum Miss {
    NoMirror = 0,
    Shape = 1,
    /// A read slot past the host count names no view (zero, or never written).
    NotView = 2,
    /// It names a live view no low slot holds any more (the title rewrote its home slot).
    Orphan = 3,
    /// It names a view that is gone.
    Dead = 4,
    /// The low twin's view could not be made (no host resource yet).
    NotMade = 5,
    /// The low twin's view is a buffer view.
    NotTexture = 6,
}

/// Counters: bound, then one per [`Miss`], then ns.
const BIND_COUNTERS: usize = 9;

/// `=2`, at a bind: the user-data value of a table of `n` slots at title address `table` read in
/// place through the mirror (`MIRROR_FLAG` set), its slots past the host count found by their
/// record; `entries` (dword offsets of the views the shader reads) mirrored to their host slots
/// and passed to `ready` with the view. `Err` (and the table is made afresh as before) when a
/// slot has no low twin or an entry is not a texture view.
pub(crate) fn bind_table(
    heap: &crate::descriptor::Heap,
    host: &crate::descriptor::host::HostHeap,
    table: u64,
    n: u32,
    entries: impl Iterator<Item = u32> + Clone,
    mut ready: impl FnMut(Option<u32>, &crate::descriptor::View),
) -> Result<u32, Miss> {
    let began = Instant::now();
    let out = bind_inner(heap, host, table, n, entries, &mut ready);
    let at = match out {
        Ok(_) => 0,
        Err(miss) => 1 + miss as usize,
    };
    BINDS[at].fetch_add(1, Relaxed);
    BINDS[BIND_COUNTERS - 1].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
    out
}

/// Most slots a table bound through the mirror may span.
const MAX_SPAN: u32 = 64;

fn bind_inner(
    heap: &crate::descriptor::Heap,
    host: &crate::descriptor::host::HostHeap,
    table: u64,
    n: u32,
    entries: impl Iterator<Item = u32> + Clone,
    ready: &mut impl FnMut(Option<u32>, &crate::descriptor::View),
) -> Result<u32, Miss> {
    let m = of(host.id()).ok_or(Miss::NoMirror)?;
    let first = heap.index(table).ok_or(Miss::Shape)?;
    if n == 0 || n > MAX_SPAN || first + n > m.title || (table - heap.start) % 32 != 0 {
        return Err(Miss::Shape);
    }
    let read = m.read();
    // Only the slots the shader reads: a table's span also holds slots no entry names (other
    // kinds, stale ring records), which need no twin. Shape first, so no slot is looked up for
    // a table that cannot be bound.
    if entries.clone().any(|d| d % 8 != 0 || d / 8 >= n) {
        return Err(Miss::Shape);
    }
    for dword in entries {
        let t = first + dword / 8;
        let rec = read(t).ok_or(Miss::NotView)?;
        let Some(low) = m.core.bind_slot(t, &rec, &read) else {
            if rec[0] != crate::descriptor::VIEW_TAG {
                return Err(Miss::NotView);
            }
            let view = crate::descriptor::view(heap.start + u64::from(t) * 32).ok_or(Miss::Dead)?;
            if !crate::descriptor::host::is_texture_view(&view) {
                return Err(Miss::NotTexture);
            }
            let at = m.pooled(host, &rec, &view).ok_or(Miss::Orphan)?;
            m.core.set(t, at);
            ready(None, &view);
            continue;
        };
        let view = host
            .mirror(low, heap.start + u64::from(low) * 32, true)
            .ok_or(Miss::NotMade)?;
        if !crate::descriptor::host::is_texture_view(&view) {
            return Err(Miss::NotTexture);
        }
        ready(Some(low), &view);
    }
    Ok((table - heap.start) as u32 | victory_shader::emit::MIRROR_FLAG)
}

/// Heap-sync: unchanged, low, matched, unmatched, zero records; ns.
static SYNC: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
/// Pool: hits, made, full.
static POOL: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// Binds: mirrored, one per [`Miss`]; ns.
static BINDS: [AtomicU64; BIND_COUNTERS] = [const { AtomicU64::new(0) }; BIND_COUNTERS];

/// The `heap mirror:` line, once a second (`frames` since the last).
pub(crate) fn log(frames: f64) {
    if mode() == 0 || frames <= 0.0 {
        return;
    }
    let sync = SYNC.each_ref().map(|c| c.swap(0, Relaxed) as f64 / frames);
    let binds = BINDS.each_ref().map(|c| c.swap(0, Relaxed));
    let tried: u64 = binds[..BIND_COUNTERS - 1].iter().sum();
    let ns = binds[BIND_COUNTERS - 1];
    let us = if tried == 0 {
        0.0
    } else {
        ns as f64 / tried as f64 / 1e3
    };
    let per = |v: u64| v as f64 / frames;
    tracing::info!(
        "heap mirror per frame (VICTORY_HEAP_MIRROR={}): sync records {:.0} unchanged, {:.0} low, \
         {:.0} matched, {:.0} unmatched, {:.0} zero past the host count ({:.2} ms); \
         tables bound in place {:.0}, made afresh: no mirror {:.0}, shape {:.0}, \
         a read slot naming no view {:.0}, naming a view no low slot holds {:.0}, naming a gone view {:.0}, \
         twin view not made {:.0}, buffer view {:.0} ({:.1} us a try, {:.2} ms); \
         pool (VICTORY_HEAP_MIRROR_POOL={}) slots found {:.0}, made {:.0}, full {:.0}",
        mode(),
        sync[0],
        sync[1],
        sync[2],
        sync[3],
        sync[4],
        sync[5] / 1e6,
        per(binds[0]),
        per(binds[1]),
        per(binds[2]),
        per(binds[3]),
        per(binds[4]),
        per(binds[5]),
        per(binds[6]),
        per(binds[7]),
        us,
        per(ns) / 1e6,
        crate::heap_mirror_pool::slots(),
        per(POOL[0].swap(0, Relaxed)),
        per(POOL[1].swap(0, Relaxed)),
        per(POOL[2].swap(0, Relaxed)),
    );
}

#[cfg(test)]
#[path = "heap_mirror_tests.rs"]
mod tests;
