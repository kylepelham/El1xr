//! (El1xr, rtfrost #477) The structure builder's indoor lighting fix, three
//! switches, each off by default and restart-only:
//!
//! - `VICTORY_BVH_GEOMETRY=1`: the index and vertex buffers the builder's
//!   leaf unpacking stage reads through its geometry records get their
//!   copies before it runs ([`before_ready`]).
//! - `VICTORY_SLOT_COPY_LATE=1`: the title's buffer copies out of the slots
//!   the builder answers compacted sizes into are made once their list has
//!   run ([`is_size_slot`]).
//! - `VICTORY_BVH_BARRIER=1`: the builder's dispatches, and the first one
//!   after them, are kept apart by a UAV barrier ([`barrier`]).
//!
//! Source: Zmeurica/victory-zmeurica `af0b2a50` ("Ray tracing: Whiplash's
//! indoor lighting fix (#66) ported, off by default"), itself a port of
//! Whiplash AMD #66. GPL-3.0. There the three took the house interior with
//! ray tracing on from 87-100 ms a frame to 64 ms, with its dark speckled
//! walls and floors gone. Adapted to this tree: the dispatch's root views
//! stand for upstream's written views, a thread-group size is cached per
//! builder pipeline, and pages are made ready through
//! `crate::memory::premap_ranges`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};

use crate::host::HostList;

use crate::object::This;

fn switch(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| v == "1")
}

/// `VICTORY_BVH_GEOMETRY=1`.
fn geometry_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switch("VICTORY_BVH_GEOMETRY"))
}

/// `VICTORY_SLOT_COPY_LATE=1`.
fn slot_copies_late() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switch("VICTORY_SLOT_COPY_LATE"))
}

/// `VICTORY_BVH_BARRIER=1`.
fn barrier_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switch("VICTORY_BVH_BARRIER"))
}

/// The thread-group size of the builder pipeline `this` (parsed once).
fn threads(this: This) -> Option<[u32; 3]> {
    static SEEN: Mutex<Option<HashMap<usize, Option<[u32; 3]>>>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    *seen
        .get_or_insert_with(HashMap::new)
        .entry(this as usize)
        .or_insert_with(|| crate::pipeline::compute_group(this, true).and_then(|(_, t)| t))
}

/// Title memory (`[4 GiB, 1 TiB)`).
fn title(a: u64) -> bool {
    (1 << 32..1 << 40).contains(&a)
}

/// Before a dispatch of `this` that reads title memory by address, with
/// root views `addresses` and root constants `constants`: the size slot it
/// answers into is noted, and the geometry its leaf stage reads is made
/// ready.
pub(crate) fn before_ready(this: This, list: &HostList, addresses: &[u64], constants: &[u32]) {
    let (geometry, slots) = (geometry_on(), slot_copies_late());
    if !(geometry || slots) || !crate::pipeline::is_builder(this) {
        return;
    }
    let threads = threads(this);
    // The stage that answers compacted sizes: one thread, a count, a kind of
    // 1 (compacted size) and a small read-back slot.
    if slots
        && threads == Some([1, 1, 1])
        && matches!(*constants, [_, hi, 1, ..] if (1..0x20).contains(&hi))
    {
        for &at in addresses {
            if crate::shadow::find_existing(at, 1).is_some_and(|s| s.span().1 <= BACK) {
                note_size_slot(at);
            }
        }
    }
    // The stage that unpacks a streamed structure's leaves (groups of 1,024
    // threads, 2,048 leaves a group): it reads each triangle's indices and
    // corners from the title's own index and vertex buffers through 48-byte
    // geometry records. No view names those buffers, so in the builder's
    // first frames most of their pages had no copy: the reads gave 0, the
    // corners came out at one point, and the unpacking is not done again
    // (upstream: 498 of the house's 1,805 structures, its walls and floors
    // among them; rays went through them).
    if geometry
        && threads == Some([1024, 1, 1])
        && matches!(*constants, [0, 0, 0, _, _, _, _, 1, ..])
    {
        let mut ranges = Vec::new();
        for &table in addresses {
            if !title(table)
                || table & 7 != 0
                || !list.first_use(usize::MAX - (3 << 26) - (table >> 16) as usize)
            {
                continue;
            }
            for (ib, ib_len, vb, vb_len) in geometry_records(table) {
                if ib_len > 0 {
                    ranges.push((ib, ib_len));
                }
                ranges.push((vb, vb_len));
            }
        }
        if !ranges.is_empty() {
            crate::memory::premap_ranges(&ranges);
        }
    }
}

/// The geometry records at `table` in title memory, while they look like
/// D3D12 triangle records (48 bytes: transform, index format, vertex
/// format, index count, vertex count, index buffer, vertex buffer, stride):
/// each one's index buffer and its bytes (0 without one) and vertex buffer
/// and its bytes.
fn geometry_records(table: u64) -> Vec<(u64, u64, u64, u64)> {
    const RECORD: usize = 48;
    const MOST: usize = 1024;
    const BIGGEST: u64 = 64 << 20;
    let mut out = Vec::new();
    let mut bytes = [0u8; RECORD];
    for i in 0..MOST {
        crate::host::copy_mapped(
            bytes.as_mut_ptr(),
            (table as usize + i * RECORD) as *const u8,
            RECORD,
            false,
        );
        let d = |at: usize| {
            u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
        };
        let q = |at: usize| u64::from(d(at)) | u64::from(d(at + 4)) << 32;
        let (index_format, indices, vertices) = (d(8), u64::from(d(16)), u64::from(d(20)));
        let (ib, vb, stride) = (q(24), q(32), q(40));
        // The title's records carry the console's own format codes (0x35 for
        // its 16-bit indices); 42 (R32_UINT) is 32-bit indices, any other
        // 16-bit. A record past the last has no buffers.
        let index_size = match (index_format, ib) {
            (_, 0) => 0,
            (42, _) => 4,
            _ => 2,
        };
        if !title(vb)
            || !(4..=256).contains(&stride)
            || vertices == 0
            || vertices >= 1 << 24
            || indices >= 1 << 26
            || (index_size > 0 && (!title(ib) || indices == 0))
        {
            break;
        }
        let ib_len = if index_size > 0 {
            (indices * index_size).min(BIGGEST)
        } else {
            0
        };
        out.push((
            if index_size > 0 { ib } else { 0 },
            ib_len,
            vb,
            (vertices * stride).min(BIGGEST),
        ));
    }
    out
}

/// The largest buffer a size slot sits in.
const BACK: u64 = 256 << 10;

/// The slots the builder was asked compacted sizes into (8-byte aligned).
static SIZE_SLOTS: RwLock<Option<HashSet<u64>>> = RwLock::new(None);

fn note_size_slot(slot: u64) {
    let mut set = SIZE_SLOTS.write().unwrap_or_else(|e| e.into_inner());
    let set = set.get_or_insert_with(HashSet::new);
    if set.len() > 1 << 16 {
        set.clear();
    }
    set.insert(slot & !7);
}

/// Whether `[at, at + len)` holds a slot the builder was asked a compacted
/// size into (only with `VICTORY_SLOT_COPY_LATE=1`).
///
/// The title copies each answer into read-back memory with a buffer copy
/// behind the dispatch that writes it, and reads it there once told the
/// submission ran. A copy made at submission, on the CPU, runs before any
/// dispatch of the submission: the title read the slot's previous answer,
/// sized the clone's target from it, and the clone (which copies the size
/// the structure has) ran over the structures behind its target (upstream
/// run ring2: an answer of 0x2a040 reached title memory two frames late;
/// the title had reserved 0x2300). Such copies are made once the list ran.
pub(crate) fn is_size_slot(at: u64, len: u64) -> bool {
    if len == 0 || len > 4096 || !slot_copies_late() {
        return false;
    }
    let set = SIZE_SLOTS.read().unwrap_or_else(|e| e.into_inner());
    let Some(set) = set.as_ref() else {
        return false;
    };
    (at & !7..at + len).step_by(8).any(|a| set.contains(&a))
}

/// At a dispatch of `this` in `list`: a UAV barrier before each of the
/// builder's dispatches and the first one after them
/// (`VICTORY_BVH_BARRIER=1`). A stage of the builder reads what the stage
/// before it stored (the header's offsets, counters in scratch memory), and
/// the console's own code between them is not a call the host sees: with no
/// barrier the card may run two stages at once, and the stage that answers
/// a compacted size read a header before its node count was stored
/// (upstream: clones longer than their target 165 of 1,543 -> 56 of 975;
/// with `VICTORY_SLOT_COPY_LATE=1` as well, 0).
pub(crate) fn barrier(this: This, list: &HostList) {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_BARRIER, D3D12_RESOURCE_BARRIER_0, D3D12_RESOURCE_BARRIER_FLAG_NONE,
        D3D12_RESOURCE_BARRIER_TYPE_UAV, D3D12_RESOURCE_UAV_BARRIER,
    };
    static AFTER_BUILDER: AtomicUsize = AtomicUsize::new(0);
    if !barrier_on() {
        return;
    }
    let builder = crate::pipeline::is_builder(this);
    let key = std::ptr::from_ref(list) as usize;
    if !builder && AFTER_BUILDER.load(Ordering::Relaxed) != key {
        return;
    }
    let barrier = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                pResource: std::mem::ManuallyDrop::new(None),
            }),
        },
    };
    // SAFETY: an open list; a barrier that names no resource.
    unsafe { list.list.ResourceBarrier(&[barrier]) };
    AFTER_BUILDER.store(if builder { key } else { 0 }, Ordering::Relaxed);
}
