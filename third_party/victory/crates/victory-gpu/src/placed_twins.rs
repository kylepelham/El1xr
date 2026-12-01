//! (cpuhot, #469; audit 2026-11-30 #24) The count of placed textures asked
//! for again with other filler words in their description
//! (`placed_filler_twins`, the diagnostics' memory line). Its only reader is
//! that line, so the set it keeps of every (address, description as asked)
//! pair, which grows for the whole run (the filler words are what the title's
//! stack held) and was range-scanned under `PLACED_TEXTURES` on every new
//! pair, exists only in diagnostics builds. Elsewhere [`note`] does nothing:
//! `resource::texture_at` gives the same resources either way (the count
//! never decided anything).

use std::collections::BTreeSet;

#[cfg(feature = "diagnostics")]
static RAW: std::sync::Mutex<BTreeSet<(u64, [u32; 14])>> = std::sync::Mutex::new(BTreeSet::new());

#[cfg(feature = "diagnostics")]
static TWINS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A placed texture at `address` was asked for as `raw`, its key (filler
/// words cleared) being `key`.
#[cfg_attr(not(feature = "diagnostics"), allow(unused_variables))]
pub(crate) fn note(address: u64, raw: &[u32; 14], key: &[u32; 14]) {
    #[cfg(feature = "diagnostics")]
    if raw != key
        && is_twin(
            &mut RAW.lock().unwrap_or_else(|e| e.into_inner()),
            address,
            raw,
            key,
        )
    {
        TWINS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Twins counted so far (diagnostics builds).
#[cfg(feature = "diagnostics")]
pub(crate) fn twins() -> u64 {
    TWINS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Pairs kept for the count: none outside diagnostics builds.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn kept() -> usize {
    #[cfg(feature = "diagnostics")]
    return RAW.lock().unwrap_or_else(|e| e.into_inner()).len();
    #[cfg(not(feature = "diagnostics"))]
    0
}

/// `raw` is new in `seen` and another description as asked at `address`
/// had the same key: the resource the filler alone would have added.
#[cfg_attr(not(any(test, feature = "diagnostics")), allow(dead_code))]
fn is_twin(
    seen: &mut BTreeSet<(u64, [u32; 14])>,
    address: u64,
    raw: &[u32; 14],
    key: &[u32; 14],
) -> bool {
    if !seen.insert((address, *raw)) {
        return false;
    }
    let same_key = seen
        .range((address, [0; 14])..=(address, [u32::MAX; 14]))
        .filter(|(_, r)| {
            let mut blank = *r;
            blank[1] = 0;
            blank[13] = 0;
            blank == *key
        })
        .count();
    same_key > 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_filler_for_one_key_is_a_twin_once() {
        let key = [5u32; 14];
        let mut key0 = key;
        key0[1] = 0;
        key0[13] = 0;
        let (mut a, mut b) = (key, key);
        a[1] = 1;
        b[13] = 2;
        let mut seen = BTreeSet::new();
        assert!(
            !is_twin(&mut seen, 0x1000, &a, &key0),
            "the first is no twin"
        );
        assert!(is_twin(&mut seen, 0x1000, &b, &key0), "the second is");
        assert!(
            !is_twin(&mut seen, 0x1000, &b, &key0),
            "asked again: counted once"
        );
        assert!(!is_twin(&mut seen, 0x2000, &a, &key0), "another address");
    }

    #[cfg(feature = "diagnostics")]
    #[test]
    fn pairs_are_kept_with_diagnostics() {
        let mut raw = [4u32; 14];
        raw[13] = 6;
        let mut key = raw;
        key[1] = 0;
        key[13] = 0;
        note(0x7700_0000, &raw, &key);
        assert!(kept() > 0);
    }

    #[cfg(not(feature = "diagnostics"))]
    #[test]
    fn nothing_is_kept_without_diagnostics() {
        let mut raw = [3u32; 14];
        raw[1] = 9;
        let mut key = raw;
        key[1] = 0;
        key[13] = 0;
        for at in 0..64u64 {
            note(at << 16, &raw, &key);
        }
        assert_eq!(kept(), 0);
    }
}
