//! (submitpipe, #480) `VICTORY_CARD_COMPARE_TOP=1` (Live, diagnostics, off by default): which
//! host copies in the card's memory the compares after submissions read, per frame. The line
//! names the copies with the most 64 KiB pieces compared, their size and their share of all.
//! It answers whether one big copy (XyVI `f6f23dd0`: a 174 MB constants heap the skinning passes
//! declare written whole, compared about 12 times a frame) holds most of the card's compare
//! reads here. Off, each note is one cached load.

use std::collections::HashMap;
use std::sync::Mutex;

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_CARD_COMPARE_TOP");

/// Per copy id: (start, len, pieces compared) since the last line.
static SEEN: Mutex<Option<HashMap<u64, (u64, u64, u64)>>> = Mutex::new(None);

/// A compare read `pieces` 64 KiB pieces of `shadow`.
pub(crate) fn note(shadow: &crate::shadow::Shadow, pieces: u32) {
    if pieces == 0 || !ON.get_bool() {
        return;
    }
    let (start, len) = shadow.span();
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let e = seen
        .get_or_insert_with(HashMap::new)
        .entry(shadow.id())
        .or_insert((start, len, 0));
    e.2 += u64::from(pieces);
}

/// The `n` copies with the most pieces, as (start, len, pieces), and all pieces.
fn top(seen: &HashMap<u64, (u64, u64, u64)>, n: usize) -> (Vec<(u64, u64, u64)>, u64) {
    let mut all: Vec<(u64, u64, u64)> = seen.values().copied().collect();
    all.sort_unstable_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
    let total = all.iter().map(|c| c.2).sum();
    all.truncate(n);
    (all, total)
}

/// Once per frame line.
pub(crate) fn line(frames: f64) {
    if !ON.get_bool() || frames <= 0.0 {
        return;
    }
    let Some(seen) = SEEN.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    let (best, total) = top(&seen, 5);
    let total_mb = total as f64 * 64.0 / 1024.0 / frames;
    let each: Vec<String> = best
        .iter()
        .map(|&(start, len, pieces)| {
            format!(
                "{start:#x} ({:.1} MB copy): {:.1} MB, {:.0}%",
                len as f64 / 1e6,
                pieces as f64 * 64.0 / 1024.0 / frames,
                100.0 * pieces as f64 / total.max(1) as f64
            )
        })
        .collect();
    tracing::info!(
        "card compares per frame by copy (VICTORY_CARD_COMPARE_TOP=1): {total_mb:.1} MB over {} copies; top: {}",
        seen.len(),
        each.join("; ")
    );
}

#[cfg(test)]
mod tests {
    use super::top;
    use std::collections::HashMap;

    #[test]
    fn the_copies_with_the_most_pieces_come_first() {
        let seen: HashMap<u64, (u64, u64, u64)> = [
            (1, (0x1000, 10, 5)),
            (2, (0x2000, 20, 50)),
            (3, (0x3000, 30, 7)),
        ]
        .into_iter()
        .collect();
        let (best, total) = top(&seen, 2);
        assert_eq!(best, vec![(0x2000, 20, 50), (0x3000, 30, 7)]);
        assert_eq!(total, 62);
    }
}
