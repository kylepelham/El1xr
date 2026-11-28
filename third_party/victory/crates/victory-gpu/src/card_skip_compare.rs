//! (critpath, #88) `VICTORY_CARD_SKIP_COMPARE=1` (Live; off by default):
//! drops declared shader-write spans that [`crate::wc_skip::skip_back`]
//! (`VICTORY_SKIP_WC_BACK=1` and/or `VICTORY_DEFAULT_NO_BACK=1`) would discard
//! after `CARD_COMPARE`, BEFORE `card_make_before` and `CARD_COMPARE` run.
//!
//! Without this switch, `VICTORY_SKIP_WC_BACK=1` (on in the launcher) still
//! allocates `before` hash buffers, hashes every 64 KiB piece of >1 MiB
//! write-combining ranges on the GPU (`CARD_COMPARE`), snaps every flagged
//! piece into the VRAM snap ring, and then throws all of them away in
//! `relay_card_back` / `card_back`. On RTX 5090, `CARD_COMPARE` runs at 99% of
//! peak 1,792 GB/s GDDR7 bandwidth (~1.075 GB/frame in 0.90-1.09 ms), and
//! `VICTORY_SKIP_WC_BACK` discards ~58% of all flagged pieces (~780/frame).
//!
//! Filtering on the exact same joined `(from, to)` spans using the exact same
//! `default_back::is_inside` and `wc_skip::is_wc` predicates guarantees
//! identical copy-back decisions while skipping GPU `CARD_COMPARE`, `SNAP`,
//! `card_make_before`, and `CARD_REHASH` for those ranges.
//!
//! Not in the shader/pipeline cache key: no shader or pipeline output changes.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_CARD_SKIP_COMPARE");

/// Skipped spans, skipped 64 KiB pieces, skipped bytes, submissions filtered.
static STATS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Whether `VICTORY_CARD_SKIP_COMPARE=1` is active (off by default).
pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Joins overlapping/touching ranges in place, matching `card_ranges` in
/// `host_card.rs`.
pub(crate) fn join_ranges(ranges: &mut Vec<(usize, usize)>) {
    if ranges.len() <= 1 {
        return;
    }
    ranges.sort_unstable();
    let mut write = 0usize;
    for read in 1..ranges.len() {
        let (from, to) = ranges[read];
        if from <= ranges[write].1 {
            ranges[write].1 = ranges[write].1.max(to);
        } else {
            write += 1;
            ranges[write] = (from, to);
        }
    }
    ranges.truncate(write + 1);
}

/// Filters joined spans in `declared` using `should_skip`, removing any shadow
/// whose spans all skip. Returns `(skipped_spans, skipped_bytes)`.
fn filter_with<T>(
    declared: &mut Vec<(T, Vec<(usize, usize)>)>,
    already_joined: &mut bool,
    mut should_skip: impl FnMut((usize, usize)) -> bool,
    mut on_skip: impl FnMut(&T, (usize, usize)),
) -> (u64, u64) {
    if !*already_joined {
        for (_, ranges) in declared.iter_mut() {
            join_ranges(ranges);
        }
        *already_joined = true;
    }
    let mut skipped_spans = 0u64;
    let mut skipped_bytes = 0u64;
    declared.retain_mut(|(item, spans)| {
        spans.retain(|&span| {
            if should_skip(span) {
                skipped_spans += 1;
                skipped_bytes += span.1.saturating_sub(span.0) as u64;
                on_skip(item, span);
                false
            } else {
                true
            }
        });
        !spans.is_empty()
    });
    (skipped_spans, skipped_bytes)
}

/// Drops declared spans that `wc_skip::skip_back` would discard, before
/// `card_make_before` and `CARD_COMPARE`. Locks `default_back` and `wc_skip`
/// tables at most once per submission.
pub(crate) fn filter_declared(
    declared: &mut Vec<(Arc<crate::shadow::Shadow>, Vec<(usize, usize)>)>,
    already_joined: &mut bool,
) {
    if !on() || declared.is_empty() {
        return;
    }
    let check_default = crate::default_back::on();
    let check_wc = crate::wc_skip::skip_wc_back();
    if !check_default && !check_wc {
        return;
    }
    let keep = crate::wc_skip::keep_bytes();
    let mut skipped_pieces = 0u64;
    let (skipped_spans, skipped_bytes) = if check_default && check_wc {
        crate::default_back::with_buffers(|buffers| {
            crate::wc_skip::with_reservations(|reservations| {
                filter_with(
                    declared,
                    already_joined,
                    |span| {
                        span.1.saturating_sub(span.0) > keep
                            && (crate::default_back::is_inside(buffers, span)
                                || crate::wc_skip::is_wc(reservations, span))
                    },
                    |shadow, (from, to)| {
                        if let Some(s) = shadow.card_span(from, to) {
                            skipped_pieces += u64::from(s.pieces);
                        }
                    },
                )
            })
        })
    } else if check_wc {
        crate::wc_skip::with_reservations(|reservations| {
            filter_with(
                declared,
                already_joined,
                |span| {
                    span.1.saturating_sub(span.0) > keep
                        && crate::wc_skip::is_wc(reservations, span)
                },
                |shadow, (from, to)| {
                    if let Some(s) = shadow.card_span(from, to) {
                        skipped_pieces += u64::from(s.pieces);
                    }
                },
            )
        })
    } else {
        crate::default_back::with_buffers(|buffers| {
            filter_with(
                declared,
                already_joined,
                |span| {
                    span.1.saturating_sub(span.0) > keep
                        && crate::default_back::is_inside(buffers, span)
                },
                |shadow, (from, to)| {
                    if let Some(s) = shadow.card_span(from, to) {
                        skipped_pieces += u64::from(s.pieces);
                    }
                },
            )
        })
    };

    if skipped_spans > 0 {
        let total_spans = STATS[0].fetch_add(skipped_spans, Ordering::Relaxed) + skipped_spans;
        let total_pieces = STATS[1].fetch_add(skipped_pieces, Ordering::Relaxed) + skipped_pieces;
        let total_bytes = STATS[2].fetch_add(skipped_bytes, Ordering::Relaxed) + skipped_bytes;
        let subs = STATS[3].fetch_add(1, Ordering::Relaxed) + 1;
        if subs == 1 || subs % 2000 == 0 {
            tracing::info!(
                "VICTORY_CARD_SKIP_COMPARE: {total_spans} spans ({total_pieces} pieces, {} MB) skipped before CARD_COMPARE across {subs} submissions",
                total_bytes >> 20
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn join_ranges_matches_card_ranges() {
        let mut r = vec![
            (0x3000, 0x4000),
            (0x1000, 0x2000),
            (0x2000, 0x2800),
            (0x1500, 0x1800),
        ];
        join_ranges(&mut r);
        assert_eq!(r, vec![(0x1000, 0x2800), (0x3000, 0x4000)]);
    }

    #[test]
    fn filter_matches_skip_back_after_joining() {
        const MIB: usize = 1 << 20;
        let wc_base = 0x1000_0000usize;
        let ord_base = wc_base + 4 * MIB;
        let def_base = 0x2000_0000usize;

        let mut reservations = BTreeMap::new();
        crate::wc_skip::insert_for_test(&mut reservations, wc_base, 4 * MIB, 0x404);
        crate::wc_skip::insert_for_test(&mut reservations, ord_base, 4 * MIB, 0x04);

        let mut def_buffers = BTreeMap::new();
        crate::default_back::insert_for_test(&mut def_buffers, def_base, 4 * MIB);

        let keep = crate::wc_skip::DEFAULT_KEEP_BYTES;
        let pred = |span: (usize, usize)| {
            span.1.saturating_sub(span.0) > keep
                && (crate::default_back::is_inside(&def_buffers, span)
                    || crate::wc_skip::is_wc(&reservations, span))
        };

        let mut declared: Vec<(&str, Vec<(usize, usize)>)> = vec![
            // Two adjacent 600 KiB WC ranges join to 1.2 MiB -> >1 MiB WC -> skipped!
            (
                "wc_only",
                vec![
                    (wc_base, wc_base + 600 * 1024),
                    (wc_base + 600 * 1024, wc_base + 1200 * 1024),
                ],
            ),
            // Mixed shadow: one >1 MiB WC span (skipped) + one <=1 MiB WC span (kept)
            // + one >1 MiB ordinary span (kept).
            (
                "mixed",
                vec![
                    (wc_base, wc_base + 2 * MIB),
                    (wc_base + 3 * MIB, wc_base + 3 * MIB + 65_536),
                    (ord_base, ord_base + 2 * MIB),
                ],
            ),
            // Span crossing WC -> ordinary boundary: NOT wholly in one WC reservation -> kept!
            ("crossing", vec![(ord_base - 2 * MIB, ord_base + 65_536)]),
            // >1 MiB committed DEFAULT buffer -> skipped!
            ("default_only", vec![(def_base, def_base + 2 * MIB)]),
        ];

        let mut joined = false;
        let mut skipped_list = Vec::new();
        let (n, bytes) = filter_with(&mut declared, &mut joined, pred, |name, span| {
            skipped_list.push((*name, span));
        });

        assert!(joined);
        assert_eq!(n, 3);
        assert_eq!(bytes, (1200 * 1024 + 2 * MIB + 2 * MIB) as u64);
        assert_eq!(
            skipped_list,
            vec![
                ("wc_only", (wc_base, wc_base + 1200 * 1024)),
                ("mixed", (wc_base, wc_base + 2 * MIB)),
                ("default_only", (def_base, def_base + 2 * MIB)),
            ]
        );
        // `wc_only` and `default_only` shadows dropped completely!
        assert_eq!(declared.len(), 2);
        assert_eq!(declared[0].0, "mixed");
        assert_eq!(
            declared[0].1,
            vec![
                (wc_base + 3 * MIB, wc_base + 3 * MIB + 65_536),
                (ord_base, ord_base + 2 * MIB),
            ]
        );
        assert_eq!(declared[1].0, "crossing");
        assert_eq!(declared[1].1, vec![(ord_base - 2 * MIB, ord_base + 65_536)]);
    }

    #[test]
    fn filter_is_idempotent_when_already_joined() {
        const MIB: usize = 1 << 20;
        let base = 0x3000_0000usize;
        let mut reservations = BTreeMap::new();
        crate::wc_skip::insert_for_test(&mut reservations, base, 4 * MIB, 0x404);
        let pred = |span: (usize, usize)| {
            span.1.saturating_sub(span.0) > MIB && crate::wc_skip::is_wc(&reservations, span)
        };
        let mut declared = vec![(
            0usize,
            vec![
                (base, base + 2 * MIB),
                (base + 3 * MIB, base + 3 * MIB + 4096),
            ],
        )];
        let mut joined = true;
        let (n1, _) = filter_with(&mut declared, &mut joined, pred, |_, _| {});
        let (n2, _) = filter_with(&mut declared, &mut joined, pred, |_, _| {});
        assert_eq!(n1, 1);
        assert_eq!(n2, 0);
        assert_eq!(
            declared,
            vec![(0, vec![(base + 3 * MIB, base + 3 * MIB + 4096)])]
        );
    }
}
