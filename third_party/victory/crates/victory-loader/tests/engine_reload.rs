//! (quickresume #533, P1b) End to end: an engine piece is loaded, called through a door, rebuilt
//! as a newer version, reloaded in the same process, and the same door then calls the new
//! build (tests/fixtures/engine-piece).
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::Command;

use victory_loader::engine::Engine;

/// Builds the piece with `version` into a target directory of its own.
fn build_piece(version: &str) -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/engine-piece/Cargo.toml");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("engine-piece-{version}"));
    let status = Command::new(env!("CARGO"))
        .args(["build", "--quiet", "--manifest-path"])
        .arg(&manifest)
        .arg("--target-dir")
        .arg(&target)
        .env("ENGINE_PIECE_VERSION", version)
        .status()
        .expect("running cargo");
    assert!(status.success(), "building engine-piece {version} failed");
    target.join("debug").join("engine_piece.dll")
}

type Format = unsafe extern "C" fn(u64, *mut u8, usize) -> usize;

fn call(door: usize, value: u64) -> String {
    let mut out = [0u8; 64];
    // SAFETY: a door to `engine_piece_format`; `out` holds 64 bytes.
    let n = unsafe { std::mem::transmute::<usize, Format>(door)(value, out.as_mut_ptr(), 64) };
    String::from_utf8_lossy(&out[..n]).into_owned()
}

#[test]
fn a_reloaded_piece_answers_through_the_same_door() {
    let (one, two) = (build_piece("1"), build_piece("2"));
    let stage = tempfile::tempdir().unwrap();
    let piece = stage.path().join("engine_piece.dll");

    std::fs::copy(&one, &piece).unwrap();
    let mut engine = Engine::load(&piece).unwrap();
    let door = engine.door("engine_piece_format").unwrap();
    assert_eq!(call(door, 7), "piece v1: 7");

    // A new build lands on the same path while the old copy is loaded.
    std::fs::copy(&two, &piece).unwrap();
    assert_eq!(engine.reload().unwrap(), 1);
    assert_eq!(engine.door("engine_piece_format").unwrap(), door);
    assert_eq!(call(door, 8), "piece v2: 8");
    assert_eq!(engine.loads(), 2);
}

#[test]
fn a_reload_missing_an_export_changes_nothing() {
    let one = build_piece("1");
    let stage = tempfile::tempdir().unwrap();
    let piece = stage.path().join("engine_piece.dll");
    std::fs::copy(&one, &piece).unwrap();
    let mut engine = Engine::load(&piece).unwrap();
    let door = engine.door("engine_piece_format").unwrap();
    assert!(engine.door("engine_piece_absent").is_err());
    assert_eq!(engine.reload().unwrap(), 1);
    assert_eq!(call(door, 1), "piece v1: 1");
}
