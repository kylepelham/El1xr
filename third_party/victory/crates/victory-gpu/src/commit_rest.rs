//! (El1xr) 30-second breakdown of `commit:`'s "the rest" (`private - card - shared - title_virtual`),
//! called from `ramline`'s background sampler thread with its already-collected `VirtualQuery` regions
//! (zero extra syscalls, off the submitting thread).

use std::collections::HashMap;
use std::sync::atomic::Ordering::Relaxed;

use crate::ramline::Region;

const MIB: u64 = 1 << 20;

/// Committed `VirtualQuery` regions grouped by size bucket (`MEM_PRIVATE`) plus `MEM_MAPPED` total
/// and the largest `MEM_PRIVATE` `AllocationBase` owners by committed bytes.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct RegionCensus {
    pub(crate) priv_256m_plus: (u64, u64),
    pub(crate) priv_64_to_256m: (u64, u64),
    pub(crate) priv_1_to_64m: (u64, u64),
    pub(crate) priv_under_1m: (u64, u64),
    pub(crate) mapped: (u64, u64),
    /// Top 5 `MEM_PRIVATE` `AllocationBase` owners: `(alloc_base, committed_bytes, protect)`.
    pub(crate) top_private: Vec<(usize, u64, u32)>,
}

/// Groups committed `VirtualQuery` regions into size buckets (by `AllocationBase` for `MEM_PRIVATE`
/// so split sub-regions of one reservation are not misclassified as tiny regions).
pub(crate) fn census(regions: &[Region]) -> RegionCensus {
    let mut out = RegionCensus::default();
    let mut priv_by_alloc: HashMap<usize, (u64, u32, usize)> = HashMap::new();
    for r in regions {
        let bytes = r.len as u64;
        if r.mapped {
            out.mapped.0 += 1;
            out.mapped.1 += bytes;
        } else {
            let entry = priv_by_alloc.entry(r.alloc).or_insert((0, r.protect, 0));
            entry.0 += bytes;
            if r.len > entry.2 {
                entry.1 = r.protect;
                entry.2 = r.len;
            }
        }
    }
    let mut owners: Vec<(usize, u64, u32)> = Vec::with_capacity(priv_by_alloc.len());
    for (alloc, (bytes, protect, _)) in priv_by_alloc {
        let bucket = if bytes >= 256 * MIB {
            &mut out.priv_256m_plus
        } else if bytes >= 64 * MIB {
            &mut out.priv_64_to_256m
        } else if bytes >= MIB {
            &mut out.priv_1_to_64m
        } else {
            &mut out.priv_under_1m
        };
        bucket.0 += 1;
        bucket.1 += bytes;
        owners.push((alloc, bytes, protect));
    }
    owners.sort_unstable_by_key(|&(_, bytes, _)| std::cmp::Reverse(bytes));
    owners.truncate(5);
    out.top_private = owners;
    out
}

/// Unreported D3D12 pool-heap commit beyond what DXGI `CurrentUsage` accounts for:
/// `(texture_unheld, card_unheld, host_blocks_over_shared)` in bytes.
///
/// When placed resources are freed inside pooled D3D12 heaps, DXGI `LOCAL CurrentUsage` drops
/// immediately while empty/partially-empty `ID3D12Heap` blocks stay committed in `PagefileUsage`
/// until trimmed; similarly `staging + shared + upload` blocks can exceed `NON_LOCAL CurrentUsage`.
pub(crate) fn pool_excess(
    blocks_bytes: [u64; 5],
    held_bytes: [u64; 5],
    card_shared: u64,
) -> (u64, u64, u64) {
    let tex_unheld = blocks_bytes[0].saturating_sub(held_bytes[0]);
    let card_unheld = blocks_bytes[2].saturating_sub(held_bytes[2]);
    let host_blocks = blocks_bytes[1]
        .saturating_add(blocks_bytes[3])
        .saturating_add(blocks_bytes[4]);
    let host_over_shared = host_blocks.saturating_sub(card_shared);
    (tex_unheld, card_unheld, host_over_shared)
}

/// Logs the 30-second `commit rest:` breakdown from `ramline::sampler`.
pub(crate) fn log(regions: &[Region], private: u64, title_heap_committed: u64) {
    let mb = |v: u64| v >> 20;
    let card = crate::host::host()
        .and_then(|h| h.video_memory())
        .unwrap_or_default();
    let title_virtual: u64 = crate::titlemem::snapshot()
        .into_iter()
        .filter(|&(_, _, kind)| kind == crate::titlemem::VIRTUAL)
        .map(|(_, size, _)| size as u64)
        .sum();
    let rest = private
        .saturating_sub(card[1])
        .saturating_sub(card[3])
        .saturating_sub(title_virtual);

    let blocks_count = crate::texpool::blocks_alive();
    let blocks_bytes = blocks_count.map(|n| n * crate::texpool::BLOCK_BYTES);
    let usage = crate::texpool::pool_usage();
    let held_bytes = usage.map(|u| u[0]);
    let (tex_unheld, card_unheld, host_over_shared) =
        pool_excess(blocks_bytes, held_bytes, card[3]);
    let pool_unreported = tex_unheld + card_unheld + host_over_shared;

    let k = crate::pipeline::kept();
    let ahead_dropped = crate::pipeline::dxil_ahead_dropped();
    let lib_kind = if crate::pipeline::library_is_mapped() {
        "mapped, outside private"
    } else {
        "private"
    };

    let wup = crate::windowup::stats();
    let stage_pool = crate::texture::stage_pool_bytes();
    let scratch_total = crate::host::ALIVE[2].load(Relaxed);
    let scratch_spare = crate::host::ALIVE[4].load(Relaxed);
    let shadow_spares = crate::shadow::spares_bytes();
    let shadow_snaps = crate::shadow::memory()[5];

    let (desc_heaps, desc_shadow_bytes) = crate::descriptor::heap_shadow_stats();
    let views = crate::descriptor::views_count();
    let cmd_allocs = crate::alloc_count::counts().0;
    let rust_heap = victory_core::heapcount::RUST_HEAP[0].load(Relaxed);
    let (alias_count, alias_bytes) = crate::inplace::aliases_stats();

    let vq = census(regions);
    let top: Vec<String> = vq
        .top_private
        .iter()
        .map(|&(base, bytes, prot)| format!("{base:#x} {} MB (prot {prot:#x})", mb(bytes)))
        .collect();

    tracing::info!(
        "commit rest: {} MB (private {} - card {} - shared {} - title_virt {}); \
         pool_unheld: tex {} MB, card {} MB, host_over_shared {} MB (total {} MB); \
         shaders: dxil {} MB (dropped ahead {} MB), containers {} MB, library {} MB ({}); \
         rings: windowup {} MB (overflow {} MB), stage_pool {} MB, list_scratch {} MB (spare {} MB), shadow_spares {} MB, shadow_snap {} MB; \
         tables: title_heap {} MB, desc_heaps {} (~{} MB), views {}, cmd_allocs {}, rust_heap {} MB; \
         vq_private: >=256M {} ({} MB), 64-256M {} ({} MB), 1-64M {} ({} MB), <1M {} ({} MB); \
         vq_mapped: {} ({} MB, inplace_aliases {} {} MB); \
         top_private_allocs: {}; pool {}",
        mb(rest),
        mb(private),
        mb(card[1]),
        mb(card[3]),
        mb(title_virtual),
        mb(tex_unheld),
        mb(card_unheld),
        mb(host_over_shared),
        mb(pool_unreported),
        mb(k[3]),
        mb(ahead_dropped),
        mb(k[1]),
        mb(k[4]),
        lib_kind,
        mb(wup[0]),
        mb(wup[2]),
        mb(stage_pool),
        mb(scratch_total),
        mb(scratch_spare),
        mb(shadow_spares),
        mb(shadow_snaps),
        mb(title_heap_committed),
        desc_heaps,
        mb(desc_shadow_bytes),
        views,
        cmd_allocs,
        mb(rust_heap),
        vq.priv_256m_plus.0,
        mb(vq.priv_256m_plus.1),
        vq.priv_64_to_256m.0,
        mb(vq.priv_64_to_256m.1),
        vq.priv_1_to_64m.0,
        mb(vq.priv_1_to_64m.1),
        vq.priv_under_1m.0,
        mb(vq.priv_under_1m.1),
        vq.mapped.0,
        mb(vq.mapped.1),
        alias_count,
        mb(alias_bytes),
        top.join(", "),
        crate::heap_trim::frag_line(),
    );
    crate::texpool::log_pieces();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg(base: usize, len: usize, alloc: usize, mapped: bool, protect: u32) -> Region {
        Region {
            base,
            len,
            alloc,
            mapped,
            protect,
        }
    }

    #[test]
    fn census_buckets_private_by_allocation_base_and_sorts_top_five() {
        let m = MIB as usize;
        let regions = vec![
            // Two sub-regions sharing one AllocationBase that together total 300 MiB (>=256M).
            reg(0x1000_0000, 200 * m, 0x1000_0000, false, 0x04),
            reg(0x1000_0000 + 200 * m, 100 * m, 0x1000_0000, false, 0x02),
            // 128 MiB private (64..256M)
            reg(0x4000_0000, 128 * m, 0x4000_0000, false, 0x04),
            // 16 MiB private (1..64M)
            reg(0x5000_0000, 16 * m, 0x5000_0000, false, 0x04),
            // 256 KiB private (<1M)
            reg(0x6000_0000, 256 << 10, 0x6000_0000, false, 0x04),
            // 512 MiB mapped (must not enter private buckets or top_private)
            reg(0x7000_0000, 512 * m, 0x7000_0000, true, 0x02),
        ];
        let c = census(&regions);
        assert_eq!(c.priv_256m_plus, (1, 300 * MIB));
        assert_eq!(c.priv_64_to_256m, (1, 128 * MIB));
        assert_eq!(c.priv_1_to_64m, (1, 16 * MIB));
        assert_eq!(c.priv_under_1m, (1, 256 << 10));
        assert_eq!(c.mapped, (1, 512 * MIB));
        assert_eq!(c.top_private.len(), 4);
        assert_eq!(c.top_private[0], (0x1000_0000, 300 * MIB, 0x04));
        assert_eq!(c.top_private[1], (0x4000_0000, 128 * MIB, 0x04));
    }

    #[test]
    fn pool_excess_computes_unheld_vram_and_host_over_shared() {
        let blocks = [7360 * MIB, 1088 * MIB, 3264 * MIB, 4864 * MIB, 1344 * MIB];
        let held = [2856 * MIB, 0, 2849 * MIB, 0, 0];
        let (tex, card, host) = pool_excess(blocks, held, 5775 * MIB);
        assert_eq!(tex, 4504 * MIB);
        assert_eq!(card, 415 * MIB);
        assert_eq!(host, 1521 * MIB);
        // Saturates at 0 if DXGI shared exceeds host pools.
        let (_, _, zero_host) = pool_excess(blocks, held, 9000 * MIB);
        assert_eq!(zero_host, 0);
    }
}
