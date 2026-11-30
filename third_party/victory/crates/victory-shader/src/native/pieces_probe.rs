//! (gpuwaste #512) The DXIL of every stage in a `VICTORY_PIPELINE_DUMP` capture, as one
//! `<call> <stage> <blake3>` line each (or the refusal), written to `VICTORY_DXIL_PROBE`.
//! Two builds' probes of one capture under one set of switches show whether a change
//! leaves the translation byte for byte as it was (`AnyXboxX-coord/gpuwaste/dev/probe.sh`:
//! `VICTORY_RAW_LOAD_X4` unset against the commit before it, with `VICTORY_PORT_CBV=1`).
//! Without both variables it does nothing.

use super::*;
use std::collections::BTreeMap;
use std::fmt::Write as _;

fn checked(bytes: &[u8]) -> Result<NativeProgram, ShaderError> {
    check(bytes)?;
    let c = crate::Container::parse(bytes)?;
    program(c.part(FourCC::PIECES).unwrap().data)
}

fn fill(mut d: Draft, code: &[u8], meta: &[u8]) -> Vec<u8> {
    d.bytes[d.code].copy_from_slice(code);
    d.bytes[d.metadata].copy_from_slice(meta);
    d.bytes
}

#[test]
fn dxil_probe_of_a_capture() {
    // (names in halves: a variable this crate names joins the translation fingerprint)
    let var = |parts: [&str; 2]| std::env::var_os(parts.join("_"));
    let (Some(folder), Some(out)) = (var(["VICTORY", "PIPELINE_DUMP"]), var(["VICTORY", "DXIL_PROBE"]))
    else {
        return;
    };
    let folder = std::path::PathBuf::from(folder);
    let mut calls: BTreeMap<String, BTreeMap<usize, Vec<u8>>> = BTreeMap::new();
    let mut descs: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    for name in std::fs::read_dir(&folder)
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
    {
        let Some(call) = name.get(..7).filter(|c| c.as_bytes()[3] == b'-') else {
            continue;
        };
        let bytes = std::fs::read(folder.join(&name)).unwrap();
        let rest = &name[8..];
        if rest == "desc.bin" {
            let words = bytes.as_chunks::<8>().0.iter().map(|c| u64::from_le_bytes(*c)).collect();
            descs.insert(call.to_owned(), words);
        } else if let Some(n) = rest.strip_prefix("blob").and_then(|r| r.get(..2)?.parse::<usize>().ok()) {
            calls.entry(call.to_owned()).or_default().insert(1 + 2 * n, bytes);
        } else if let Some(n) = rest.strip_prefix("word").and_then(|r| r.get(..2)?.parse::<usize>().ok()) {
            calls.entry(call.to_owned()).or_default().entry(n).or_insert(bytes);
        }
    }
    let mut text = String::new();
    for (call, words) in &descs {
        let empty = BTreeMap::new();
        let pieces = calls.get(call).unwrap_or(&empty);
        let piece = |at: usize| -> Option<&[u8]> {
            let len = *words.get(at + 1)? as usize;
            pieces.get(&at)?.get(..len)
        };
        let len = |at: usize| words.get(at + 1).map_or(0, |&n| n as usize);
        let mut line = |stage: &str, draft: Result<Draft, Refusal>, at: usize| {
            let result = match (draft, piece(at), piece(at + 2)) {
                (Ok(d), Some(code), Some(meta)) => {
                    let bytes = fill(d, code, meta);
                    match checked(&bytes).map(|_| crate::emit::translate(&bytes)) {
                        Ok(Ok(shader)) => format!("{}", blake3::hash(&shader.dxil)),
                        Ok(Err(e)) => format!("refused: {e}"),
                        Err(e) => format!("unparsed: {e}"),
                    }
                }
                (Err(why), _, _) => format!("no draft: {why}"),
                _ => "no code".into(),
            };
            writeln!(text, "{call} {stage} {result}").unwrap();
        };
        if call.starts_with("218") {
            if let Some(packet) = piece(1) {
                line("compute", compute(packet, len(5), len(7)), 5);
            }
            continue;
        }
        let (Some(packet), Some(state)) = (piece(1), piece(3)) else {
            continue;
        };
        let pixel = words.get(5).is_some_and(|&w| w != 0);
        let Ok(g) = Graphics::parse(packet, state, pixel) else {
            continue;
        };
        if g.has_mesh() {
            line("mesh", g.mesh(len(13), len(15)), 13);
        } else {
            line("vertex", g.vertex(len(9), len(11)), 9);
        }
        if pixel {
            line("pixel", g.pixel(len(5), len(7)), 5);
        }
    }
    std::fs::write(out, text).unwrap();
}
