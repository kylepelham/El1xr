//! `VICTORY_TREE_CULL_WIDE=1` (off by default): run the four tree
//! instance-culling compute shaders (`InstanceCulling:CS_Tree_BatchCull*`,
//! 64-thread groups) through exact 64-lane wave-wide lowering instead of
//! per-half-wave local waves. After trustno1-coder/VIctory-NVIDIA #1571.
//!
//! Listed in `victory-shader/src` so `build.rs` folds `VICTORY_TREE_CULL_WIDE`
//! into `translation_fingerprint()` (the shader cache key).

/// The four 64-thread tree instance-culling shader digests from trustno1 #1571.
const DIGESTS: [[u8; 16]; 4] = [
    // InstanceCulling:CS_Tree_BatchCull (55679a0547649d0b)
    [
        0xc0, 0xf4, 0xa2, 0x3c, 0xaa, 0xa3, 0xe2, 0x34, 0xdc, 0xac, 0x7c, 0x40, 0x4c, 0x57, 0x48,
        0x57,
    ],
    // InstanceCulling:CS_Tree_BatchCull_ImposterOnly (89d08e561897d4e5)
    [
        0x6a, 0xc0, 0x3a, 0x0d, 0xa9, 0xb6, 0x80, 0x0d, 0xac, 0x87, 0x42, 0x32, 0x9d, 0x4f, 0x84,
        0x82,
    ],
    // InstanceCulling:CS_Tree_BatchCull_ValidateInst (7c9a6a83826cdfac)
    [
        0xcc, 0x6a, 0x32, 0x5b, 0xc3, 0x17, 0xec, 0x87, 0x16, 0xde, 0xe7, 0x3f, 0x03, 0xd0, 0x2d,
        0xf8,
    ],
    // InstanceCulling:CS_Tree_BatchCull_ValidateInstInv (21f7ad7863620328)
    [
        0xa2, 0xa8, 0x3b, 0x0c, 0x51, 0x01, 0xd1, 0xfe, 0x9e, 0xd2, 0x14, 0xd3, 0x3f, 0xb6, 0x76,
        0xff,
    ],
];

/// Whether `VICTORY_TREE_CULL_WIDE=1` is set (read fresh so tests and
/// prewarming with env overrides see changes).
pub(super) fn on() -> bool {
    std::env::var("VICTORY_TREE_CULL_WIDE").is_ok_and(|v| v.trim() == "1")
}

/// Whether `digest` (of a compute shader with `threads` threads per group) is
/// one of the four tree instance-culling kernels.
pub(super) fn is_tree_cull(threads: Option<u32>, digest: [u8; 16]) -> bool {
    threads == Some(64) && DIGESTS.contains(&digest)
}

/// Whether `digest` should take the wave-wide form under `VICTORY_TREE_CULL_WIDE=1`.
pub(super) fn listed(threads: Option<u32>, digest: [u8; 16]) -> bool {
    on() && is_tree_cull(threads, digest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_all_four_64_thread_tree_cull_digests() {
        for d in DIGESTS {
            assert!(is_tree_cull(Some(64), d));
            assert!(!is_tree_cull(Some(32), d));
            assert!(!is_tree_cull(Some(128), d));
            assert!(!is_tree_cull(None, d));
        }
        assert!(!is_tree_cull(Some(64), [0u8; 16]));
    }
}
