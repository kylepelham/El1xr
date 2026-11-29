//! Two opt-in groups of console wave64 compute programs for the paired-lanes list
//! (`VICTORY_WAVE_PAIRS_ONLY`'s: each console wave run by one host wave even though
//! `VICTORY_WAVE_PAIRS=0` keeps the paired form off everywhere else on the RTX 5090), each by its
//! own switch so a batch tests one group per run. Only these containers' cache keys change.
//!
//! `VICTORY_WAVE_PAIRS_MOVERS=1`: the five programs that move the effects heap's blocks after
//! `CS_DefragHeap_ComputeRelocations` (already paired by default): `CS_RelocateVfxStartIndexLocation`
//! and its Alt, `CS_DefragHeap_Defrag`, `_RelocateAllocations`, `_PostDefrag`. Lane 0 reads a move
//! into LDS, then the whole console wave copies 1 KB a pass from the old place to the new, and the
//! two ranges may overlap: split over two host waves, one half stores over bytes the other has not
//! read yet. Hashes measured by voidopcode/vilocity add48736 (RTX 5080 night walks: split, hard
//! white blotches on the player's shirt and arm once blocks move; paired, clean).
//!
//! `VICTORY_WAVE_PAIRS_LIGHTS=1`: eight programs the chain otherwise gives an approximate form on a
//! 32-lane host (each half-wave its own result where the console computes one for the whole wave):
//! the four opaque temporal resolves, `CS_GenerateShadowMasks` and its `_HairOnly`, and the two
//! light cluster passes (each half of a cell given half of the lights). Hashes measured by
//! ProjectLeonida/mandy cc0f662a (RTX 4060 Ti, two tours: the player's cap black as if shadowed in
//! sunlight approximate, lit paired; indoors alike).

const MOVERS: [&str; 5] = [
    "339d476c267c03c7",
    "39998898c90889b2",
    "c042a10ed3428758",
    "c85cb6bc1cd8e2ad",
    "c80d02ddc38ef279",
];

const LIGHTS: [&str; 8] = [
    // CS_TemporalResolve*Opaque*
    "0ffd3b911e35e7d0",
    "71883e40620a567a",
    "3c9d23fa83d63d43",
    "4031c6c05fa7ec48",
    // CS_GenerateShadowMasks, _HairOnly
    "bc76c37f9fa3672b",
    "0a5ecfee6b79e13b",
    // CS_ClusterLightsWorldSpace, ..IntensityBased
    "d3e5b737ea7cc150",
    "55d2bce91ec9abcc",
];

fn on(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| v.trim() == "1")
}

fn list(movers: bool, lights: bool) -> Vec<&'static str> {
    let mut list = Vec::new();
    if movers {
        list.extend(MOVERS);
    }
    if lights {
        list.extend(LIGHTS);
    }
    list
}

/// The hashes the run's two switches add to the paired-lanes list.
pub(crate) fn pairs() -> Vec<&'static str> {
    list(on("VICTORY_WAVE_PAIRS_MOVERS"), on("VICTORY_WAVE_PAIRS_LIGHTS"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_lists_nothing() {
        assert!(list(false, false).is_empty());
    }

    #[test]
    fn each_switch_names_its_own_group() {
        assert_eq!(list(true, false), MOVERS);
        assert_eq!(list(false, true), LIGHTS);
        let mut both = list(true, true);
        assert_eq!(both.len(), 13);
        both.sort_unstable();
        both.dedup();
        assert_eq!(both.len(), 13);
        assert!(both.iter().all(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit())));
    }
}
