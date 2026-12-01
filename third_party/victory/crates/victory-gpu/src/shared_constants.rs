//! (cpuhot, #469, round 18) `VICTORY_TABLE_SHARED_CONSTANTS=1` (Live; off by default): a
//! table's constant buffer slot views a copy shared by every list instead of the list's own
//! scratch constants, so the table no longer belongs to the list that made it
//! (`table_cross`).
//!
//! The scratch path takes a part of the list's upload memory and copies the title's bytes
//! there when the list is submitted (`HostList::defer_constants`); those bytes are the title
//! CPU side's, written before it recorded the draw, so they are what the title memory holds
//! when the table is made. Here they are copied when the table is made, into an upload chunk
//! shared by all lists, found again by address, size and a hash of the bytes; a table made
//! again with other bytes at the same address gets another copy. A slot holds the chunk
//! (`HostHeap::constant_raw_at`), and so does each list that takes the table; a full chunk is
//! let go by the store and goes when the last slot and list holding it have.
//!
//! Only constant buffers of at most [`MAX`] bytes are shared (a buffer bound by address alone
//! is given 64 KiB); larger ones take the scratch path.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use victory_core::settings::Live;
use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

pub(crate) static ON: Live = Live::flag("VICTORY_TABLE_SHARED_CONSTANTS");

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// The largest constant buffer shared.
pub(crate) const MAX: u32 = 4096;
const CHUNK: u64 = 4 << 20;
const ALIGN: u64 = 256;
const SHARDS: usize = 16;

struct Chunk {
    buffer: ID3D12Resource,
    at: *mut u8,
    gpu: u64,
    used: u64,
}

// SAFETY: `at` is the chunk's mapping, written only under its shard's lock.
unsafe impl Send for Chunk {}

#[derive(Default)]
struct Shard {
    chunk: Option<Chunk>,
    copies: HashMap<(u64, u32, u64), u64>,
}

static STORE: std::sync::LazyLock<[Mutex<Shard>; SHARDS]> =
    std::sync::LazyLock::new(|| std::array::from_fn(|_| Mutex::new(Shard::default())));

/// Found, copied, bytes copied, chunks made, not shared (too big or no chunk).
static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// A hash of the `size` bytes of title memory at `address`.
pub(crate) fn hash(address: u64, size: u32) -> u64 {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let mut h = u64::from(size).wrapping_mul(K);
    let words = size as usize / 8;
    let p = address as *const u8;
    for i in 0..words {
        // SAFETY: the title's constants, `size` bytes at `address` (as the scratch copy reads).
        let w = unsafe { p.add(i * 8).cast::<u64>().read_unaligned() };
        h = (h.rotate_left(5) ^ w).wrapping_mul(K);
    }
    for i in words * 8..size as usize {
        // SAFETY: as above.
        let b = unsafe { p.add(i).read() };
        h = (h.rotate_left(5) ^ u64::from(b)).wrapping_mul(K);
    }
    h
}

/// The shared copy of the `size` bytes of title memory at `address`, as they are now: its
/// buffer, card address, and the bytes' hash. `None` when not shared.
pub(crate) fn place(address: u64, size: u32) -> Option<(ID3D12Resource, u64, u64)> {
    if size == 0 || size > MAX || address == 0 {
        COUNTS[4].fetch_add(1, Relaxed);
        return None;
    }
    let h = hash(address, size);
    let key = (address, size, h);
    let shard = &STORE[((address >> 8) as usize ^ h as usize) % SHARDS];
    let mut s = shard.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&offset) = s.copies.get(&key)
        && let Some(c) = &s.chunk
    {
        COUNTS[0].fetch_add(1, Relaxed);
        return Some((c.buffer.clone(), c.gpu + offset, h));
    }
    let need = u64::from(size).next_multiple_of(ALIGN);
    if s.chunk.as_ref().is_none_or(|c| c.used + need > CHUNK) {
        s.copies.clear();
        s.chunk = None;
        let host = crate::host::host()?;
        let Some((buffer, at)) = host.upload_buffer(CHUNK) else {
            COUNTS[4].fetch_add(1, Relaxed);
            return None;
        };
        // SAFETY: a buffer just made.
        let gpu = unsafe { buffer.GetGPUVirtualAddress() };
        s.chunk = Some(Chunk {
            buffer,
            at,
            gpu,
            used: 0,
        });
        COUNTS[3].fetch_add(1, Relaxed);
    }
    let c = s.chunk.as_mut()?;
    let offset = c.used;
    // SAFETY: `need` bytes from `offset` lie inside the mapped chunk; the source is the
    // title's `size` bytes at `address`.
    unsafe {
        std::ptr::copy_nonoverlapping(
            address as *const u8,
            c.at.add(offset as usize),
            size as usize,
        )
    };
    c.used += need;
    let made = (c.buffer.clone(), c.gpu + offset, h);
    s.copies.insert(key, offset);
    COUNTS[1].fetch_add(1, Relaxed);
    COUNTS[2].fetch_add(u64::from(size), Relaxed);
    Some(made)
}

pub(crate) fn line(frames: f64) {
    let c = COUNTS.each_ref().map(|a| a.swap(0, Relaxed));
    if frames <= 0.0 || c.iter().all(|&n| n == 0) {
        return;
    }
    tracing::info!(
        "table constants per frame (VICTORY_TABLE_SHARED_CONSTANTS=1): {:.0} found shared, {:.0} copied ({:.1} KB), \
         {:.2} chunks of 4 MB made, {:.0} left to the list's scratch",
        c[0] as f64 / frames,
        c[1] as f64 / frames,
        c[2] as f64 / frames / 1024.0,
        c[3] as f64 / frames,
        c[4] as f64 / frames,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_bytes_share_a_copy_and_other_bytes_get_another() {
        if crate::host::host().is_none() {
            return;
        }
        let mut bytes = vec![0u8; 512];
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = i as u8;
        }
        let at = bytes.as_ptr() as u64;
        let (b1, g1, h1) = place(at, 256).unwrap();
        let (b2, g2, h2) = place(at, 256).unwrap();
        assert_eq!((g1, h1), (g2, h2), "found again");
        assert_eq!(b1, b2);
        bytes[3] ^= 0xff;
        let (_, g3, h3) = place(at, 256).unwrap();
        assert_ne!(h3, h1);
        assert_ne!(g3, g1, "other bytes, another copy");
        assert!(place(at, MAX + 16).is_none(), "too big");
    }

    #[test]
    fn the_copy_holds_the_titles_bytes() {
        if crate::host::host().is_none() {
            return;
        }
        let bytes: Vec<u8> = (0..300u32).map(|i| (i * 7 + 3) as u8).collect();
        let at = bytes.as_ptr() as u64;
        let (buffer, gpu, h) = place(at, 300).unwrap();
        let shard = STORE[((at >> 8) as usize ^ h as usize) % SHARDS].lock().unwrap();
        let c = shard.chunk.as_ref().unwrap();
        assert_eq!(c.buffer, buffer);
        // SAFETY: the chunk's mapping, `300` bytes at the copy's offset.
        let got = unsafe { std::slice::from_raw_parts(c.at.add((gpu - c.gpu) as usize), 300) };
        assert_eq!(got, &bytes[..]);
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_TABLE_SHARED_CONSTANTS", "1", on, false, true);
    }
}
