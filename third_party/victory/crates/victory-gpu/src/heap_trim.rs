//! (El1xr) `VICTORY_HEAP_POOL_TRIM=1` (live, off by default; job `memcut`, #190): the host pools
//! (`crate::texpool`: texture, staging, card, shared, upload) let go of empty 64 MiB blocks that
//! stood empty for `VICTORY_HEAP_POOL_TRIM_S` seconds (10), keeping [`RESERVE`] empty blocks
//! each; and they make at most that many ahead, so that a block let go is not made again at
//! once (`VICTORY_RIPE_BLOCKS` keeps 12 texture blocks empty ahead otherwise, the pools up to 16
//! while the card has room).
//!
//! Why blocks stay (train_b5x/02_off, last commit line): no pool lets go of a block a piece
//! still holds, and a block is charged to commit whole; pieces are cut first-fit from the lowest
//! block with room. The only trims that let go of empty blocks run under
//! `VICTORY_UPLOAD_CAP_MB` / `VICTORY_POOL_SLACK_MB` pressure; otherwise every pool keeps its
//! empties as spares and the texture block thread makes 12 ahead (`texpool::maker::wanted`).
//! Texture: 115 blocks (7,360 MB), 2,856 MB held; 14 empty (896 MB), the other 3,410 MB holes
//! in 101 blocks held 44% on average. Shared: 76 blocks, 4 empty, 1,835 MB holes. Staging: 17
//! blocks, 8 empty. So the empty-block trim gets ~1.4 GB there (texture 10 blocks, staging 6,
//! card/shared/upload 2 each); the holes (~5.5 GB) are fragmentation.
//!
//! `VICTORY_HEAP_POOL_DRAIN=1` (live, with the trim): for the holes, up to 8 blocks per pool
//! holding at most a quarter stop being cut from, so that their pieces go in time and the block
//! empties and is let go (at once, no idle wait). A block that has not emptied in 30 s is cut
//! from again and left alone for 2 minutes. Pools that cut only fresh memory let go of used
//! blocks anyway and do not drain.
//!
//! Every 5 s (commit line): a trim that let go of any block logs `heap pool trim:`. Not a shader
//! or pipeline key.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use victory_core::settings::Live;

/// Empty blocks each pool keeps: texture (as the block thread's least ahead), staging, card,
/// shared, upload.
pub(crate) const RESERVE: [usize; 5] = [4, 2, 2, 2, 2];

static TRIM: Live = Live::flag("VICTORY_HEAP_POOL_TRIM");
static DRAIN: Live = Live::flag("VICTORY_HEAP_POOL_DRAIN");
static IDLE_S: Live = Live::new("VICTORY_HEAP_POOL_TRIM_S", seconds);

const NAMES: [&str; 5] = ["texture", "staging", "card", "shared", "upload"];

/// Since the start: blocks let go, of them drained, drains begun, drains timed out.
static DONE: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn seconds(value: Option<&str>) -> u64 {
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(10)
}

pub(crate) fn on() -> bool {
    TRIM.get_bool()
}

fn drain_on() -> bool {
    on() && DRAIN.get_bool()
}

/// Empty blocks pool `which` (as `crate::texpool::blocks_alive` names them) makes ahead at most:
/// `n`, or its [`RESERVE`] with the trim on.
pub(crate) fn cap(which: usize, n: usize) -> usize {
    if on() { n.min(RESERVE[which]) } else { n }
}

/// At every commit line.
pub(crate) fn tick() {
    if !on() {
        return;
    }
    let before = crate::poolslack::private_bytes();
    let done =
        crate::texpool::heap_pool_trim(IDLE_S.get().saturating_mul(1000), RESERVE, drain_on());
    let released: u64 = done.iter().map(|d| d.released).sum();
    DONE[0].fetch_add(released, Relaxed);
    DONE[1].fetch_add(done.iter().map(|d| d.drained).sum(), Relaxed);
    DONE[2].fetch_add(done.iter().map(|d| d.marked).sum(), Relaxed);
    DONE[3].fetch_add(done.iter().map(|d| d.timed_out).sum(), Relaxed);
    if released == 0 {
        return;
    }
    let mb = |v: u64| v >> 20;
    let block = crate::texpool::BLOCK_BYTES;
    let after = crate::poolslack::private_bytes();
    let each = NAMES
        .iter()
        .zip(done)
        .filter(|(_, d)| d.released > 0)
        .map(|(name, d)| format!("{name} {} ({} drained)", d.released, d.drained))
        .collect::<Vec<_>>()
        .join(", ");
    let kept: u64 = crate::texpool::empty_blocks().iter().sum();
    tracing::info!(
        "heap pool trim: released {} MB in {released} blocks ({each}), kept reserve {} MB ({kept} empty blocks); \
         process private {} -> {} MB; {}",
        mb(released * block),
        mb(kept * block),
        mb(before),
        mb(after),
        frag_line(),
    );
}

/// How full the pools' blocks are: per pool with blocks, `blocks/empty/<=25%/25-75%/>75%
/// held, draining, MB free in blocks not empty`.
pub(crate) fn frag_line() -> String {
    let f = crate::texpool::frag_census();
    let each = NAMES
        .iter()
        .zip(f)
        .filter(|(_, f)| f.blocks > 0)
        .map(|(name, f)| {
            format!(
                "{name} {}/{}/{}/{}/{} draining {} holes {} MB",
                f.blocks,
                f.empty,
                f.sparse,
                f.half,
                f.full,
                f.draining,
                f.holes >> 20
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("blocks/empty/<=25%/25-75%/>75% held: {each}")
}

/// The commit line's part.
pub(crate) fn summary() -> String {
    format!(
        "VICTORY_HEAP_POOL_TRIM {} (idle {} s, drain {}: let go {} blocks ({} MB), {} of them drained, {} drains begun, {} timed out)",
        u8::from(on()),
        IDLE_S.get(),
        u8::from(drain_on()),
        DONE[0].load(Relaxed),
        (DONE[0].load(Relaxed) * crate::texpool::BLOCK_BYTES) >> 20,
        DONE[1].load(Relaxed),
        DONE[2].load(Relaxed),
        DONE[3].load(Relaxed),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switches_are_live_and_off_by_default() {
        victory_core::settings::check_live("VICTORY_HEAP_POOL_TRIM", "1", on, false, true);
        assert_eq!(seconds(None), 10);
        assert_eq!(seconds(Some("3")), 3);
        assert_eq!(cap(0, 12), 12, "off: ahead unchanged");
    }
}
