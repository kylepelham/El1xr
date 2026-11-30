//! `VICTORY_SHADER_KEY_NORMAL=1` (restart, off by default): the switches' part of
//! [`super::translation_fingerprint`], and so of the shader cache key, keeps only what changes a
//! translation. A switch set to a value its code reads as unset counts as unset, and a switch no
//! translation reads goes out. A run that spells out a default (a gpud arm with
//! `VICTORY_MEET_PRUNE=0`) then finds the translations a run without it made, instead of
//! translating every shader again under a key of its own.
//!
//! What is left out, from the code:
//! - Each switch whose every site in this crate's source reads it one way the build script knows
//!   (`build.rs`, `VICTORY_SHADER_SWITCH_KINDS`): `var_os(..).is_some_and(|v| v == "1")` and
//!   `var(..).is_ok_and(|v| v == "1")` (on only for "1"), `var(..).is_ok_and(|v| v.trim() == "1")`
//!   (and the ISA fixes, read so in `isa_fixes::Fix::on`), `var_os(..).is_none_or(|v| v != "0")`
//!   (off only for "0"): its value is "1" (or "0") or nothing. Any other read keeps the raw value.
//! - Switches named only in tests (`*tests.rs`): no translation reads them.
//! - [`DIAG`]: switches read by translation code only to print or count, never to change the
//!   result (`key_normal_tests` translates programs with each set and compares the DXIL).
//! - This switch itself.
//!
//! With nothing set the fingerprint is the same bytes as with the switch off, so turning it on
//! keeps the warm cache.

/// Switches the translator reads only to print why or to count, or (`VICTORY_D3D12_DEBUG`)
/// only to load the debug layer in its own pipeline checks.
pub(crate) const DIAG: &[&str] = &[
    "VICTORY_SHADER_CENSUS",
    "VICTORY_DESC_WHY",
    "VICTORY_WAVE_WHY",
    "VICTORY_LDS_PRIVATE_WHY",
    "VICTORY_D3D12_DEBUG",
    "VICTORY_SHADER_KEY_NORMAL",
];

/// Whether the switch is on (read at each fingerprint, as the switches are).
pub(crate) fn on() -> bool {
    std::env::var_os("VICTORY_SHADER_KEY_NORMAL").is_some_and(|v| v == "1")
}

/// How the build script found `name` read (`build.rs`); `None`: not one known way.
pub(crate) fn kind(name: &str) -> Option<char> {
    kind_in(env!("VICTORY_SHADER_SWITCH_KINDS"), name)
}

fn kind_in(kinds: &str, name: &str) -> Option<char> {
    kinds.split(',').find_map(|e| {
        let (n, k) = e.split_once('=')?;
        (n == name).then(|| k.chars().next()).flatten()
    })
}

/// The switches' part of the fingerprint: each switch the translator names, `=`, the value
/// `get` gives it (with `on`, what its code makes of it), a zero.
pub(crate) fn switches(
    out: &mut Vec<u8>,
    get: impl Fn(&str) -> Option<std::ffi::OsString>,
    on: bool,
) {
    for name in env!("VICTORY_SHADER_SWITCHES").split(',').filter(|n| !n.is_empty()) {
        // (defaultsoff #510) A switch now off unless set: keyed as the build before keyed it.
        let before = super::was_on::before(name);
        let new = super::was_on::NEW.contains(&name);
        let value = if before.is_some() || new { super::was_on::as_before(get(name)) } else { get(name) };
        if new && value.is_none() {
            continue;
        }
        out.extend_from_slice(name.as_bytes());
        out.push(b'=');
        let kind = match before {
            Some(k) => k,
            None if new => None,
            None => kind(name),
        };
        let value = if on { normal(DIAG.contains(&name), kind, value) } else { value };
        if let Some(value) = value {
            out.extend_from_slice(value.as_encoded_bytes());
        }
        out.push(0);
    }
}

fn normal(
    diag: bool,
    kind: Option<char>,
    value: Option<std::ffi::OsString>,
) -> Option<std::ffi::OsString> {
    if diag {
        return None;
    }
    let v = value?;
    let is = |s: &str| v.to_str() == Some(s);
    let trimmed = |s: &str| v.to_str().is_some_and(|t| t.trim() == s);
    match kind {
        Some('t') => None,
        Some('1') => is("1").then(|| "1".into()),
        Some('T') => trimmed("1").then(|| "1".into()),
        Some('0') => is("0").then(|| "0".into()),
        _ => Some(v),
    }
}

#[cfg(test)]
#[path = "key_normal_tests.rs"]
mod tests;
