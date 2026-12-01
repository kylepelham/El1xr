//! Fingerprint of the translator's own source, for the shader cache key
//! (`victory-gpu`'s `shader_cache`): a rebuilt executable whose translator did
//! not change keeps its cached translations. Also lists every `VICTORY_*`
//! switch the translator reads, whose values join the key at run time.
//! Reads only this crate's `src` folder; writes nothing but cargo directives.

use std::env;
use std::path::{Path, PathBuf};

#[path = "src/source_key.rs"]
mod source_key;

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
    let mut files = Vec::new();
    for p in &list {
        let rel = p.strip_prefix(&src).unwrap_or(p).to_string_lossy().replace('\\', "/");
        println!("cargo:rerun-if-changed=src/{rel}");
        let text = std::fs::read(p)
            .unwrap_or_else(|e| panic!("victory-shader build.rs: failed to read {}: {e}", p.display()));
        files.push((rel, String::from_utf8_lossy(&text).into_owned()));
    }
    // (memcut #190) Code only: comments, whitespace and test-only code leave the key alone.
    let source_key::SourceKey { hash: state, switches, reads } = source_key::source_key(&files);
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
