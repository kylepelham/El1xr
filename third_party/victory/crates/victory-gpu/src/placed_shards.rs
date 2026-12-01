//! (cpuhot, #469) `VICTORY_PLACED_SHARDS=1` (live; off by default): a
//! placed texture found before is found again in one of [`SHARDS`] tables
//! read under a shared lock, in front of `resource::PLACED_TEXTURES` and its
//! one mutex. Each thread's own cache (`resource::placed_seen`, 256 entries)
//! comes first; these tables catch what it lets through, so a miss there no
//! longer queues every list thread on the one lock.
//!
//! Ported from ProjectLeonida/mandy `3472e6e6` (`LEONIDA_PLACED_SHARDS`,
//! GPL-3.0): 55 % of its list threads' contended waits were the one
//! placed-texture lock. Here an entry also keeps the count of textures taken
//! out of the table (`PLACED_OUT`, tests only) it was found under, and is
//! not used once that count moves.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::{LazyLock, RwLock};

use victory_core::settings::Live;

/// Tables in front of the one lock (as in mandy).
const SHARDS: usize = 64;

pub(crate) fn on() -> bool {
    static ON: Live = Live::flag("VICTORY_PLACED_SHARDS");
    ON.get_bool()
}

/// Multiply-mix over the 64-byte key (no SipHash on a hot path).
#[derive(Default)]
pub(crate) struct Mix(u64);

impl Hasher for Mix {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.write_u64(u64::from_le_bytes(word));
        }
    }
    fn write_u32(&mut self, n: u32) {
        self.write_u64(u64::from(n));
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0 ^ n)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .rotate_left(29);
    }
    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }
}

type Key = (u64, [u32; 14]);
/// The resource found, and the taken-out count it was found under.
type Table = HashMap<Key, (usize, u32), BuildHasherDefault<Mix>>;

static TABLES: LazyLock<Vec<RwLock<Table>>> =
    LazyLock::new(|| (0..SHARDS).map(|_| RwLock::default()).collect());

fn shard(address: u64, desc: &[u32; 14]) -> &'static RwLock<Table> {
    // The address and the width, height and format words, mixed; the top bits pick the table.
    let mixed =
        (address ^ (u64::from(desc[2]) << 40) ^ (u64::from(desc[3]) << 20) ^ u64::from(desc[8]))
            .wrapping_mul(0x9E37_79B9_7F4A_7C15);
    &TABLES[(mixed >> 58) as usize % SHARDS]
}

/// The resource found before for `address` and `desc` as asked, while the
/// taken-out count is still `out`.
pub(crate) fn found(address: u64, desc: &[u32; 14], out: u32) -> Option<usize> {
    let table = shard(address, desc)
        .read()
        .unwrap_or_else(|e| e.into_inner());
    let &(r, o) = table.get(&(address, *desc))?;
    (o == out && r != 0).then_some(r)
}

/// Keeps what `resource::texture_at` found under the one lock.
pub(crate) fn keep(address: u64, desc: &[u32; 14], resource: usize, out: u32) {
    shard(address, desc)
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .insert((address, *desc), (resource, out));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn found_again_only_under_the_same_taken_out_count() {
        let desc = [7u32; 14];
        assert_eq!(found(0x1234_0000, &desc, 0), None);
        keep(0x1234_0000, &desc, 0xABC0, 0);
        assert_eq!(found(0x1234_0000, &desc, 0), Some(0xABC0));
        assert_eq!(found(0x1234_0000, &desc, 1), None);
        let mut other = desc;
        other[5] = 8;
        assert_eq!(found(0x1234_0000, &other, 0), None);
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_PLACED_SHARDS", "1", on, false, true);
    }
}
