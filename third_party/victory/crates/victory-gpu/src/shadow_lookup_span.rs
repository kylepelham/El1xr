//! (faultcut, #435) `VICTORY_LOOKUP_SPAN=1` (read at start, off by default): a title buffer is
//! found for an ask even when more than 64 buffers start between it and the ask.
//!
//! A title buffer holding an ask `[address, end)` is looked for among the 64 buffers that start
//! at or below `address` ([`holding`]). A heap's big parent buffer can have far more than 64
//! buffers placed in it below the ask; it was then never found and the range fell to a loose
//! window (a copy of its own, guarded and refreshed apart from the parent's copy). On
//! trustno1-coder/VIctory-NVIDIA that left faces solid blue or green-red (both copies read, one
//! stale) and cost 3.9 ms of guard waits a frame (PR #2618 by 101Leafy, `VICTORY_LOOKUP_SPAN`).
//!
//! With the switch, a miss among the 64 looks among the 64 nearest buffers over 1 MiB below the
//! ask ([`BIG`], kept beside the table under its write lock). The near walk is unchanged, so an
//! ask the near walk answers is answered by the same buffer. In-place copies of big buffers are
//! taken out by `in_place_take` through [`overlapping`] as well, so a buffer found this way is
//! never left behind there. Read at start: the buffer an ask selects must not change mid-run,
//! unless `VICTORY_HOT_SWITCHES=1` makes it live ([`overlapping`] then looks whatever it says).

use std::collections::BTreeMap;
use std::sync::RwLock;

use super::Entry;

/// Title buffers over this many bytes are kept in [`BIG`].
const BIG_LEN: u64 = 1 << 20;

/// Title buffers over [`BIG_LEN`], by (start, resource), with their end. Changed only with the
/// table's write lock held (taken after it), so it agrees with the table for its readers.
static BIG: RwLock<BTreeMap<(u64, usize), u64>> = RwLock::new(BTreeMap::new());

pub(super) fn on() -> bool {
    static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_LOOKUP_SPAN");
    ON.get_bool()
}

/// The table's write lock held: a title buffer is at `start` (`len` bytes). The same key can
/// come again shorter: its big entry goes then.
pub(super) fn registered(resource: usize, start: u64, len: u64) {
    let mut big = BIG.write().unwrap_or_else(|e| e.into_inner());
    if len > BIG_LEN {
        big.insert((start, resource), start + len);
    } else {
        big.remove(&(start, resource));
    }
}

/// The table's write lock held: the title buffer at `start` is gone.
pub(super) fn unregistered(resource: usize, start: u64) {
    BIG.write()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(start, resource));
}

/// The key of the title buffer an ask `[address, end)` selects: the nearest of the 64 that start
/// at or below `address` that holds it all; with the switch, failing that, the nearest such of
/// the 64 big ones below it.
pub(super) fn holding(
    map: &BTreeMap<(u64, usize), Entry>,
    address: u64,
    end: u64,
) -> Option<(u64, usize)> {
    if !on() {
        return near(map, address, end);
    }
    let big = BIG.read().unwrap_or_else(|e| e.into_inner());
    holding_in(map, &big, address, end)
}

fn near(map: &BTreeMap<(u64, usize), Entry>, address: u64, end: u64) -> Option<(u64, usize)> {
    map.range(..=(address, usize::MAX))
        .rev()
        .take(64)
        .find(|(_, e)| e.end >= end)
        .map(|(k, _)| *k)
}

fn holding_in(
    map: &BTreeMap<(u64, usize), Entry>,
    big: &BTreeMap<(u64, usize), u64>,
    address: u64,
    end: u64,
) -> Option<(u64, usize)> {
    near(map, address, end).or_else(|| {
        big.range(..=(address, usize::MAX))
            .rev()
            .take(64)
            .find(|(k, e)| **e >= end && map.get(k).is_some_and(|e| e.end >= end))
            .map(|(k, _)| *k)
    })
}

/// With the switch: the big title buffers overlapping `[at, end)`, whose in-place copies go
/// with that memory. With `VICTORY_HOT_SWITCHES=1` whatever the switch says now: a big buffer
/// found while it was on keeps its in-place copy after it is turned off, and that copy must
/// still go with its memory.
pub(super) fn overlapping(at: u64, end: u64) -> Vec<(u64, usize)> {
    if !on() && !victory_core::settings::hot::on() {
        return Vec::new();
    }
    let big = BIG.read().unwrap_or_else(|e| e.into_inner());
    big.range(..(end, 0))
        .filter(|(_, e)| **e > at)
        .map(|(k, _)| *k)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{BTreeMap, Entry, holding_in, near};

    const MIB: u64 = 1 << 20;

    fn entry(end: u64) -> Entry {
        Entry {
            end,
            shadow: None,
            building: None,
        }
    }

    fn table(
        parts: &[(u64, usize, u64)],
    ) -> (BTreeMap<(u64, usize), Entry>, BTreeMap<(u64, usize), u64>) {
        let mut map = BTreeMap::new();
        let mut big = BTreeMap::new();
        for &(start, resource, len) in parts {
            map.insert((start, resource), entry(start + len));
            if len > super::BIG_LEN {
                big.insert((start, resource), start + len);
            }
        }
        (map, big)
    }

    /// A 512 MiB parent with 100 buffers placed at its start: an ask near its end is the
    /// parent's (more than 64 entries back), an ask inside a child is the child's, one across
    /// two children is the parent's, one past the parent nobody's.
    #[test]
    fn a_parent_is_found_past_many_buffers_inside_it() {
        let base = 0x7f00_0000_0000u64;
        let len = 512 * MIB;
        let mut parts = vec![(base, 1usize, len)];
        parts.extend((0..100u64).map(|i| (base + i * 0x1000, 2 + i as usize, 0x1000)));
        let (map, big) = table(&parts);
        assert_eq!(
            near(&map, base + len - 64, base + len),
            None,
            "the near walk misses it"
        );
        assert_eq!(
            holding_in(&map, &big, base + len - 64, base + len),
            Some((base, 1))
        );
        assert_eq!(
            holding_in(&map, &big, base + 50 * 0x1000 + 8, base + 50 * 0x1000 + 16),
            Some((base + 50 * 0x1000, 52))
        );
        assert_eq!(
            holding_in(&map, &big, base + 51 * 0x1000 - 8, base + 51 * 0x1000 + 8),
            Some((base, 1))
        );
        assert_eq!(holding_in(&map, &big, base + len, base + len + 1), None);
    }

    /// Wherever the near walk finds a buffer, the switch selects the same one.
    #[test]
    fn what_the_near_walk_finds_is_unchanged() {
        let base = 0x7e00_0000_0000u64;
        let mut parts = vec![(base, 1usize, 256 * MIB), (base + 8 * MIB, 2, 4 * MIB)];
        parts.extend((0..300u64).map(|i| (base + 16 * MIB + i * 0x2000, 10 + i as usize, 0x1800)));
        let (map, big) = table(&parts);
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        for _ in 0..20_000 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let address = base + seed % (300 * MIB);
            let end = address + 1 + (seed >> 40) % 0x4000;
            let before = near(&map, address, end);
            let after = holding_in(&map, &big, address, end);
            if before.is_some() {
                assert_eq!(after, before, "{address:#x}..{end:#x}");
            } else if let Some(k) = after {
                assert!(
                    k.0 <= address && map[&k].end >= end,
                    "{address:#x}..{end:#x}: {k:?} holds it"
                );
            }
        }
    }

    /// A buffer registered again shorter holds only its new length; one let go is not found.
    #[test]
    fn a_buffer_registered_again_shorter_or_let_go_is_not_found_past_its_end() {
        let base = 0x7d00_0000_0000u64;
        let resource = usize::MAX - 7;
        super::registered(resource, base, 64 * MIB);
        assert!(super::BIG.read().unwrap().contains_key(&(base, resource)));
        super::registered(resource, base, MIB / 2);
        assert!(
            !super::BIG.read().unwrap().contains_key(&(base, resource)),
            "shorter: no big entry"
        );
        super::registered(resource, base, 64 * MIB);
        super::unregistered(resource, base);
        assert!(
            !super::BIG.read().unwrap().contains_key(&(base, resource)),
            "let go"
        );
        // A stale big entry whose table entry is shorter answers nothing past the table's end.
        let mut map = BTreeMap::new();
        map.insert((base, resource), entry(base + MIB / 2));
        let mut big = BTreeMap::new();
        big.insert((base, resource), base + 64 * MIB);
        map.extend((0..80u64).map(|i| {
            (
                (base + MIB + i * 0x1000, i as usize),
                entry(base + MIB + i * 0x1000 + 0x1000),
            )
        }));
        assert_eq!(
            holding_in(&map, &big, base + 32 * MIB, base + 32 * MIB + 64),
            None
        );
    }
}
