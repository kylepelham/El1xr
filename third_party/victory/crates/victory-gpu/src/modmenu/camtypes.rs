//! (El1xr) The camera types the title can make, read from its metadata registry, for the camera pin
//! ([`super::campin`]) when the known type names make no camera.
//!
//! 1.0.2.1, read statically (signatures and offsets only): CREATE_CAMERA_WITH_PARAMS looks its
//! 32-bit type hash up through `+0x11c5ea0`: the registry pointer at [`REGISTRY_RVA`] holds a
//! count at +4 and an array of stores at +8; each store a bucket array at +0x18 and its length
//! at +0x20; each node the name hash at +0, the object at +8, the next node at +0x10. The object
//! must be a camera object (class `0xfe12ce88`). A camera type's virtual table holds its class
//! test (`mov al, 1; cmp edx, imm32 ...; ret`), naming the camera base class
//! [`CAMERA_CLASS`], followed by two getters (`mov rax, rdx; mov dword [rdx], imm32; ret`): its
//! own class, then its parent's.

use std::collections::HashMap;

use super::vehicle::Read;

pub const REGISTRY_RVA: usize = 0xab5_d090;
/// The class every camera type's metadata derives from.
pub const CAMERA_CLASS: u32 = 0xd708_2681;

/// The byte the create tests for 1 before its lookup (`+0x5a734c6`; 0: every create gives -1).
pub const READY_RVA: usize = 0xab7_f998;
/// The count of the class factory map the lookup's object is made through (`+0x11c5f16`).
pub const FACTORIES_RVA: usize = 0x801_28e8;

const MAX_STORES: u64 = 1 << 16;
const MAX_BUCKETS: u64 = 1 << 22;
const MAX_CHAIN: usize = 256;
const VTABLE_SLOTS: usize = 40;
const TEST_BYTES: usize = 80;

/// One camera metadata class and the type names (hashes) of that class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kind {
    pub class: u32,
    pub parent: u32,
    pub names: Vec<u32>,
}

fn le(read: Read, at: usize, n: usize) -> Option<u64> {
    let b = read(at, n)?;
    (b.len() == n).then(|| b.iter().rev().fold(0u64, |v, &x| v << 8 | u64::from(x)))
}

fn getter(read: Read, f: usize) -> Option<u32> {
    let b = read(f, 10)?;
    (b.len() == 10 && b[..5] == [0x48, 0x89, 0xd0, 0xc7, 0x02] && b[9] == 0xc3)
        .then(|| u32::from_le_bytes([b[5], b[6], b[7], b[8]]))
}

fn is_camera_test(b: &[u8]) -> bool {
    let want = [&[0x81u8, 0xfa][..], &CAMERA_CLASS.to_le_bytes()].concat();
    b.starts_with(&[0xb0, 0x01, 0x81, 0xfa]) && b.windows(want.len()).any(|w| w == want)
}

/// A virtual table's class and parent when it is a camera type's.
fn camera_class(read: Read, vt: usize) -> Option<(u32, u32)> {
    let slot = |i: usize| le(read, vt + 8 * i, 8).map(|v| v as usize);
    for i in 0..VTABLE_SLOTS {
        let f = slot(i)?;
        if read(f, TEST_BYTES).is_some_and(|b| is_camera_test(&b)) {
            return Some((getter(read, slot(i + 1)?)?, getter(read, slot(i + 2)?)?));
        }
    }
    None
}

/// Every camera type in the registry, by class (classes and names sorted).
pub fn scan(read: Read, base: usize) -> Result<Vec<Kind>, String> {
    let reg = le(read, base + REGISTRY_RVA, 8).ok_or("registry pointer not readable")? as usize;
    let stores = le(read, reg + 4, 4).ok_or("registry not readable")?;
    if stores == 0 || stores > MAX_STORES {
        return Err(format!("registry holds {stores} stores"));
    }
    let arr = le(read, reg + 8, 8).ok_or("store array not readable")? as usize;
    let mut classes: HashMap<usize, Option<(u32, u32)>> = HashMap::new();
    let mut kinds: HashMap<u32, Kind> = HashMap::new();
    for s in 0..stores as usize {
        let Some(store) = le(read, arr + 8 * s, 8).filter(|&v| v != 0) else {
            continue;
        };
        let store = store as usize;
        let (Some(buckets), Some(n)) = (le(read, store + 0x18, 8), le(read, store + 0x20, 4))
        else {
            continue;
        };
        if n == 0 || n > MAX_BUCKETS {
            continue;
        }
        let Some(heads) = read(buckets as usize, 8 * n as usize) else {
            continue;
        };
        for head in heads.chunks_exact(8) {
            let mut node = u64::from_le_bytes(head.try_into().unwrap()) as usize;
            for _ in 0..MAX_CHAIN {
                if node == 0 {
                    break;
                }
                let (Some(name), Some(obj)) = (le(read, node, 4), le(read, node + 8, 8)) else {
                    break;
                };
                if let Some(vt) = le(read, obj as usize, 8) {
                    let class = *classes
                        .entry(vt as usize)
                        .or_insert_with(|| camera_class(read, vt as usize));
                    if let Some((class, parent)) = class {
                        kinds
                            .entry(class)
                            .or_insert_with(|| Kind {
                                class,
                                parent,
                                names: Vec::new(),
                            })
                            .names
                            .push(name as u32);
                    }
                }
                node = le(read, node + 0x10, 8).unwrap_or(0) as usize;
            }
        }
    }
    if kinds.is_empty() {
        return Err(format!("no camera types in {stores} stores"));
    }
    let mut v: Vec<Kind> = kinds.into_values().collect();
    for k in &mut v {
        k.names.sort_unstable();
        k.names.dedup();
    }
    v.sort_by_key(|k| k.class);
    Ok(v)
}

/// One type name per class, in the order to try: a class that other camera classes derive
/// from first (RAGE's scripted camera is the base of its fly and spline cameras), then classes
/// with fewer names (a default scripted type is one of few).
pub fn order(kinds: &[Kind]) -> Vec<(u32, u32)> {
    let children = |c: u32| {
        kinds
            .iter()
            .filter(|k| k.parent == c && k.class != c)
            .count()
    };
    let mut v: Vec<&Kind> = kinds.iter().filter(|k| !k.names.is_empty()).collect();
    v.sort_by_key(|k| (std::cmp::Reverse(children(k.class)), k.names.len(), k.class));
    v.iter().map(|k| (k.names[0], k.class)).collect()
}

/// What the create checks before and after its lookup, for when every type gives -1.
pub fn diag(read: Read, base: usize) -> String {
    let ready = le(read, base + READY_RVA, 1).map_or_else(|| "?".into(), |v| v.to_string());
    let factories = le(read, base + FACTORIES_RVA, 4).map_or_else(|| "?".into(), |v| v.to_string());
    format!("ready byte {ready} (want 1), {factories} class factories")
}

/// The scan's log line.
pub fn summary(kinds: &[Kind]) -> String {
    let n: usize = kinds.iter().map(|k| k.names.len()).sum();
    let parts: Vec<String> = kinds
        .iter()
        .map(|k| {
            let names: Vec<String> = k.names.iter().take(6).map(|h| format!("{h:08x}")).collect();
            let more = if k.names.len() > 6 {
                format!(" +{}", k.names.len() - 6)
            } else {
                String::new()
            };
            format!(
                "class {:08x} (parent {:08x}): {}{more}",
                k.class,
                k.parent,
                names.join(" ")
            )
        })
        .collect();
    format!(
        "{n} camera types in {} classes: {}",
        kinds.len(),
        parts.join("; ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake image and heap: bytes by address.
    #[derive(Default)]
    struct Mem(HashMap<usize, u8>);

    impl Mem {
        fn put(&mut self, at: usize, b: &[u8]) {
            for (i, &x) in b.iter().enumerate() {
                self.0.insert(at + i, x);
            }
        }
        fn q(&mut self, at: usize, v: u64) {
            self.put(at, &v.to_le_bytes());
        }
        fn read(&self, at: usize, n: usize) -> Option<Vec<u8>> {
            (0..n).map(|i| self.0.get(&(at + i)).copied()).collect()
        }
    }

    const BASE: usize = 0x1_4000_0000;

    fn class_test(own: u32) -> Vec<u8> {
        let mut b = vec![0xb0, 0x01, 0x81, 0xfa];
        b.extend(own.to_le_bytes());
        b.extend([0x74, 0x10, 0x81, 0xfa]);
        b.extend(CAMERA_CLASS.to_le_bytes());
        b.extend([0x0f, 0x94, 0xc0, 0xc3]);
        b.resize(TEST_BYTES, 0xcc);
        b
    }

    fn get(v: u32) -> Vec<u8> {
        let mut b = vec![0x48, 0x89, 0xd0, 0xc7, 0x02];
        b.extend(v.to_le_bytes());
        b.push(0xc3);
        b
    }

    /// A virtual table at `vt` with the class test at slot 3; code at `code`.
    fn vtable(m: &mut Mem, vt: usize, code: usize, own: u32, parent: u32) {
        for i in 0..VTABLE_SLOTS {
            m.q(vt + 8 * i, (code + 0x100 * i) as u64);
            m.put(code + 0x100 * i, &[0xc3; TEST_BYTES]);
        }
        m.put(code + 0x300, &class_test(own));
        m.put(code + 0x400, &get(own));
        m.put(code + 0x500, &get(parent));
    }

    fn world() -> Mem {
        let mut m = Mem::default();
        let reg = 0x10_0000;
        m.q(BASE + REGISTRY_RVA, reg as u64);
        m.put(reg + 4, &2u32.to_le_bytes());
        m.q(reg + 8, 0x11_0000);
        m.q(0x11_0000, 0x12_0000);
        m.q(0x11_0008, 0);
        m.q(0x12_0018, 0x13_0000);
        m.put(0x12_0020, &3u32.to_le_bytes());
        // Bucket 0: two nodes (scripted 0xaaaa, then a non-camera object); bucket 1 empty;
        // bucket 2: fly 0xbbbb, then scripted 0x1111.
        m.q(0x13_0000, 0x14_0000);
        m.q(0x13_0008, 0);
        m.q(0x13_0010, 0x14_0100);
        let node = |m: &mut Mem, at: usize, name: u32, obj: usize, next: usize| {
            m.put(at, &name.to_le_bytes());
            m.q(at + 8, obj as u64);
            m.q(at + 0x10, next as u64);
        };
        node(&mut m, 0x14_0000, 0xaaaa, 0x15_0000, 0x14_0040);
        node(&mut m, 0x14_0040, 0xcccc, 0x15_0100, 0);
        node(&mut m, 0x14_0100, 0xbbbb, 0x15_0200, 0x14_0140);
        node(&mut m, 0x14_0140, 0x1111, 0x15_0300, 0);
        m.q(0x15_0000, 0x20_0000);
        m.q(0x15_0300, 0x20_0000);
        m.q(0x15_0200, 0x21_0000);
        m.q(0x15_0100, 0x22_0000);
        vtable(&mut m, 0x20_0000, 0x30_0000, 0x5c41, CAMERA_CLASS);
        vtable(&mut m, 0x21_0000, 0x40_0000, 0xf1f1, 0x5c41);
        // Not a camera: a table of returns only.
        for i in 0..VTABLE_SLOTS {
            m.q(0x22_0000 + 8 * i, 0x50_0000);
        }
        m.put(0x50_0000, &[0xc3; TEST_BYTES]);
        m
    }

    #[test]
    fn the_registry_walk_finds_camera_types_by_class() {
        let m = world();
        let kinds = scan(&|a, n| m.read(a, n), BASE).unwrap();
        assert_eq!(
            kinds,
            [
                Kind {
                    class: 0x5c41,
                    parent: CAMERA_CLASS,
                    names: vec![0x1111, 0xaaaa]
                },
                Kind {
                    class: 0xf1f1,
                    parent: 0x5c41,
                    names: vec![0xbbbb]
                },
            ]
        );
        assert_eq!(
            order(&kinds),
            [(0x1111, 0x5c41), (0xbbbb, 0xf1f1)],
            "the base of another class first"
        );
        let s = summary(&kinds);
        assert!(
            s.starts_with(
                "3 camera types in 2 classes: class 00005c41 (parent d7082681): 00001111 0000aaaa"
            ),
            "{s}"
        );
    }

    #[test]
    fn an_unreadable_or_empty_registry_says_so() {
        let m = Mem::default();
        assert!(
            scan(&|a, n| m.read(a, n), BASE)
                .unwrap_err()
                .contains("not readable")
        );
        let mut m = world();
        m.q(0x15_0000, 0x22_0000);
        m.q(0x15_0300, 0x22_0000);
        m.q(0x15_0200, 0x22_0000);
        assert_eq!(
            scan(&|a, n| m.read(a, n), BASE).unwrap_err(),
            "no camera types in 2 stores"
        );
    }
}
