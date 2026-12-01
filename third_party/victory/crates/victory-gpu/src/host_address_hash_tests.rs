use super::AddressHash;
use std::collections::HashSet;
use std::hash::{BuildHasher, BuildHasherDefault, Hasher};

fn hash_of<T: std::hash::Hash>(v: &T) -> u64 {
    BuildHasherDefault::<AddressHash>::default().hash_one(v)
}

#[test]
fn byte_runs_hash_every_byte_and_length() {
    let a = [0x1122_3344_5566_7788u64, 1, 2, 3];
    assert_eq!(hash_of(&a), hash_of(&[0x1122_3344_5566_7788u64, 1, 2, 3]));
    for word in 0..4 {
        for byte in 0..8 {
            let mut b = a;
            b[word] ^= 1 << (8 * byte);
            assert_ne!(hash_of(&a), hash_of(&b), "word {word} byte {byte}");
        }
    }
    assert_ne!(hash_of(&[1u32, 2, 3]), hash_of(&[1u32, 2, 3, 0]));
    let mut h1 = AddressHash::default();
    h1.write(&[5, 0, 0]);
    let mut h2 = AddressHash::default();
    h2.write(&[5, 0]);
    assert_ne!(h1.finish(), h2.finish());
}

#[test]
fn zero_collisions_and_spread_on_descriptor_and_address_keys() {
    let mut desc_hashes = HashSet::with_capacity(4096);
    for i in 0..4096u64 {
        let mut desc = [0u8; 32];
        desc[0..8].copy_from_slice(&(0xd_0000_0000u64 + i * 64).to_le_bytes());
        desc[8..16].copy_from_slice(&(i * 0x1000).to_le_bytes());
        desc[16..24].copy_from_slice(&0x0000_0000_0001_0000u64.to_le_bytes());
        desc[24..32].copy_from_slice(&(i % 17).to_le_bytes());
        let mut h = AddressHash::default();
        h.write(&desc);
        assert!(desc_hashes.insert(h.finish()), "collision at descriptor {i}");
    }
    let mut addr_hashes = HashSet::with_capacity(4096);
    for i in 0..4096usize {
        let addr = 0x0000_7ff0_0000_0000usize + i * 0x10000;
        assert!(addr_hashes.insert(hash_of(&addr)), "collision at addr {i}");
    }
    // Low 8 bits spread across buckets (at least 200 of 256 buckets hit).
    let buckets: HashSet<u8> = desc_hashes.iter().map(|&h| h as u8).collect();
    assert!(buckets.len() >= 200, "poor low-bit spread: {} buckets", buckets.len());
}
