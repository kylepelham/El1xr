//! Fingerprint of the translator's own source, for the shader cache key
//! (`victory-gpu`'s `shader_cache`): a rebuilt executable whose translator did
//! not change keeps its cached translations. Also lists every `VICTORY_*`
//! switch the translator reads, whose values join the key at run time.
//! Reads only this crate's `src` folder; writes nothing but cargo directives.

use std::env;
use std::path::{Path, PathBuf};

fn walk(dir: &Path, dirs: &mut Vec<PathBuf>, files: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("victory-shader build.rs: failed to read {}: {e}", dir.display()));
    for e in entries {
        let e = e.unwrap_or_else(|e| {
            panic!("victory-shader build.rs: failed to read entry in {}: {e}", dir.display())
        });
        let p = e.path();
        if p.is_dir() {
            dirs.push(p.clone());
            walk(&p, dirs, files);
        } else if p.extension().is_some_and(|x| x == "rs") {
            files.push(p);
        }
    }
}

/// FNV-1a, 64 bits, two lanes with different offsets: a mismatch only costs
/// a cache miss, so this need not be cryptographic.
fn fnv(state: &mut [u64; 2], bytes: &[u8]) {
    for &b in bytes {
        for (i, s) in state.iter_mut().enumerate() {
            *s ^= u64::from(b) ^ (i as u64 * 0x9e);
            *s = s.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

fn main() {
    // Read CARGO_MANIFEST_DIR at run time (not compile time via env!) so moving
    // the repository between drives or directories never hashes a stale path.
    let manifest_dir = env::var("CARGO_MANIFEST_DIR")
        .expect("victory-shader build.rs: CARGO_MANIFEST_DIR is not set");
    let src = Path::new(&manifest_dir).join("src");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=src");
    let mut dirs = Vec::new();
    let mut list = Vec::new();
    walk(&src, &mut dirs, &mut list);
    dirs.sort();
    list.sort();
    assert!(
        !list.is_empty(),
        "victory-shader build.rs: no .rs files found under {}",
        src.display()
    );
    for d in &dirs {
        let rel = d.strip_prefix(&src).unwrap_or(d).to_string_lossy().replace('\\', "/");
        println!("cargo:rerun-if-changed=src/{rel}");
    }
    let mut state = [0xcbf2_9ce4_8422_2325u64, 0x8422_2325_cbf2_9ce4u64];
    let mut switches = std::collections::BTreeSet::new();
    // (`VICTORY_SHADER_KEY_NORMAL`) How each switch is read, from every site of its name.
    let mut reads: std::collections::BTreeMap<String, Vec<char>> = std::collections::BTreeMap::new();
    for p in &list {
        let rel = p.strip_prefix(&src).unwrap_or(p).to_string_lossy().replace('\\', "/");
        println!("cargo:rerun-if-changed=src/{rel}");
        let text = std::fs::read(p)
            .unwrap_or_else(|e| panic!("victory-shader build.rs: failed to read {}: {e}", p.display()));
        fnv(&mut state, rel.as_bytes());
        fnv(&mut state, &(text.len() as u64).to_le_bytes());
        fnv(&mut state, &text);
        let s = String::from_utf8_lossy(&text);
        let test_file = rel.ends_with("tests.rs") || rel.contains("/tests/") || rel.contains("_tests/");
        let mut rest = &s[..];
        let mut before = 0;
        while let Some(at) = rest.find("\"VICTORY_") {
            let tail = &rest[at + 1..];
            let end = tail
                .find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
                .unwrap_or(tail.len());
            if tail[end..].starts_with('"') {
                let name = tail[..end].to_string();
                let site = before + at;
                let read = if test_file { 't' } else { read_kind(&rel, &s, &s[..site], &tail[end + 1..]) };
                reads.entry(name.clone()).or_default().push(read);
                switches.insert(name);
            }
            before += at + 1 + end;
            rest = &tail[end..];
        }
    }
    println!("cargo:rustc-env=VICTORY_SHADER_SOURCE_HASH={:016x}{:016x}", state[0], state[1]);
    let joined: Vec<_> = switches.into_iter().collect();
    println!("cargo:rustc-env=VICTORY_SHADER_SWITCHES={}", joined.join(","));
    // `NAME=k` for each switch whose every site reads it one known way (`emit::key_normal`):
    // `t` only in tests, `1` on only for exactly "1", `T` on only for "1" trimmed, `0` off only
    // for exactly "0". The others keep their raw value in the key.
    let kinds: Vec<String> = reads
        .iter()
        .filter_map(|(name, sites)| {
            let runtime: Vec<char> = sites.iter().copied().filter(|&k| k != 't').collect();
            let kind = match runtime.first() {
                None => 't',
                Some(&k) if k != '?' && runtime.iter().all(|&r| r == k) => k,
                _ => return None,
            };
            Some(format!("{name}={kind}"))
        })
        .collect();
    println!("cargo:rustc-env=VICTORY_SHADER_SWITCH_KINDS={}", kinds.join(","));
}

/// How the site of a switch's name read in `rel` (text `whole`, `head` before the name's quote,
/// `after` past its closing quote) reads it: `1`, `T`, `0` (see `main`), `?` any other way.
fn read_kind(rel: &str, whole: &str, head: &str, after: &str) -> char {
    // (hotswap) `hot.rs`'s own test module names switches only to test the overlay.
    if rel == "hot.rs" && head.contains("mod tests {") {
        return 't';
    }
    let after: String = after.chars().take(80).filter(|c| !c.is_whitespace()).collect();
    let head: String = head.chars().rev().take(40).collect::<Vec<_>>().into_iter().rev().filter(|c| !c.is_whitespace()).collect();
    if head.ends_with("env::var_os(") {
        if after.starts_with(").is_some_and(|v|v==\"1\")") {
            return '1';
        }
        if after.starts_with(").is_none_or(|v|v!=\"0\")") {
            return '0';
        }
    }
    if head.ends_with("env::var(") {
        if after.starts_with(").is_ok_and(|v|v==\"1\")") {
            return '1';
        }
        if after.starts_with(").is_ok_and(|v|v.trim()==\"1\")") {
            return 'T';
        }
    }
    // (hotswap) `crate::hot::flag(name, &ON, |v| v.is_some_and(|v| v.trim() == "1"))`.
    if head.ends_with("hot::flag(")
        && after.starts_with(",&ON,|v|v.is_some_and(|v|v.trim()==\"1\"))")
    {
        return 'T';
    }
    // `emit/isa_fixes.rs`: each fix's name in `Fix::name`, read in `Fix::on` alone.
    if rel == "emit/isa_fixes.rs"
        && head.ends_with("=>")
        && whole.contains("std::env::var(self.name()).is_ok_and(|v| v.trim() == \"1\")")
        && whole.matches("self.name()").count() == 1
    {
        return 'T';
    }
    '?'
}
