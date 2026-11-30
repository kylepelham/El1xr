//! (`VICTORY_LDS_BOUNDS_EXEMPT`, #465, retranslates, off unless set) The title's face programs
//! (the face rig's matrix products and blendshape normals: `CS_MatMul*Operation`,
//! `CS_VecMatMul*Operation`, `CS_SmallMatMul*Operation`, `CS_ReconstructBlendshapeNormals`)
//! use shared memory past the size their headers give. Checked against that size, every such
//! read gives 0 and every such write is dropped, and a face comes out as white blocky puffs and
//! mottled patches (cutscene close-ups). A program this switch names gets the host group's
//! shared memory up to [`EXEMPT_DWORDS`] as its own instead: reads and writes past its header
//! land in real memory, checked only against that.
//!
//! `1`: the 25 face programs below. Otherwise a list of 16-hex program hashes (the runtime's
//! blake3 short hash, as the logs print it), comma or space separated. Unset, `0` or empty: none.
//!
//! The list and the idea are naixue2233/Yuk1's (`e972da37`, `LDS_BOUNDS_EXEMPT`); there it
//! takes the reads as inside without a bound. Here the program's shared memory is grown instead,
//! so nothing reads or writes outside the host's array.

use std::cell::Cell;
use std::collections::HashSet;
use std::sync::OnceLock;

/// The face programs (Yuk1 `e972da37`, measured on 1.0.2.1).
pub(crate) const FACE_PROGRAMS: [&str; 25] = [
    "38a65783327c30b6",
    "60c4f9d76c3aed89",
    "3eed5349508763fb",
    "25c0eac2493ca478",
    "f8425d3c03df62a0",
    "44679bc29abcf17a",
    "d603b4c3b6505026",
    "3931481a3e2ff49f",
    "7031554d409c394f",
    "e72489e94f2e167a",
    "e52a6557e730c889",
    "c41ee78453b1eed8",
    "fcbb2e25040a325b",
    "24a83bd1f400880f",
    "6b1ec09dad51d662",
    "95efe597345a9e17",
    "e45172602f6280b6",
    "0709e8356abd9082",
    "e4576c6eca0f8ce3",
    "6831220e1ed5878f",
    "433e7b2c5496ceea",
    "7de0f9db96ddd295",
    "3d65925d7cd4a39a",
    "7ae4af7c4309b836",
    "e4a7e088c7780ce8",
];

/// Shared memory an exempt program may use, in dwords: the host group's 32 KiB less 2 KiB kept
/// for the translator's own slots after it (lane exchange, half meetings, the wave counter).
pub(crate) const EXEMPT_DWORDS: u32 = 8192 - 512;

thread_local! {
    static HERE: Cell<bool> = const { Cell::new(false) };
}

fn parse(v: Option<&str>) -> HashSet<String> {
    match v.map(str::trim) {
        None | Some("" | "0") => HashSet::new(),
        Some("1") => FACE_PROGRAMS.iter().map(|h| (*h).to_owned()).collect(),
        Some(list) => list
            .split([',', ' '])
            .map(str::trim)
            .filter(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(str::to_ascii_lowercase)
            .collect(),
    }
}

fn list() -> &'static HashSet<String> {
    static L: OnceLock<HashSet<String>> = OnceLock::new();
    L.get_or_init(|| parse(std::env::var("VICTORY_LDS_BOUNDS_EXEMPT").ok().as_deref()))
}

/// Whether the switch names any program (for the shader cache key).
pub fn on() -> bool {
    !list().is_empty()
}

/// The switch's programs as one sorted string (for the shader cache key).
pub fn key() -> String {
    let mut v: Vec<&String> = list().iter().collect();
    v.sort();
    v.into_iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(",")
}

/// Runs the translation `f` of `container` with [`here`] set when the switch names it.
pub(super) fn with_container<R>(container: &[u8], f: impl FnOnce() -> R) -> R {
    let list = list();
    if list.is_empty() || !list.contains(&blake3::hash(container).to_hex()[..16]) {
        return f();
    }
    with_here(f)
}

fn with_here<R>(f: impl FnOnce() -> R) -> R {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            HERE.set(self.0);
        }
    }
    let _restore = Restore(HERE.replace(true));
    f()
}

/// The shared memory, in dwords, the program being translated has: its header's `own`, or
/// [`EXEMPT_DWORDS`] when the switch names it and that is more.
pub(super) fn dwords(own: u32) -> u32 {
    if HERE.get() {
        own.max(EXEMPT_DWORDS)
    } else {
        own
    }
}

#[cfg(test)]
pub(super) fn with_here_for_test<R>(f: impl FnOnce() -> R) -> R {
    with_here(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_names_the_face_programs_and_a_list_names_its_own() {
        assert_eq!(parse(Some("1")).len(), 25);
        assert!(parse(Some("1")).contains("e4a7e088c7780ce8"));
        assert!(
            parse(None).is_empty() && parse(Some("0")).is_empty() && parse(Some(" ")).is_empty()
        );
        let own = parse(Some("F8425D3C03DF62A0, 0709e8356abd9082 nothex,123"));
        assert_eq!(own.len(), 2);
        assert!(own.contains("f8425d3c03df62a0"));
    }

    #[test]
    fn only_a_named_program_grows_and_never_shrinks() {
        assert_eq!(dwords(256), 256);
        with_here_for_test(|| {
            assert_eq!(dwords(256), EXEMPT_DWORDS);
            assert_eq!(dwords(8192), 8192);
        });
        assert_eq!(dwords(256), 256, "restored after");
    }
}
