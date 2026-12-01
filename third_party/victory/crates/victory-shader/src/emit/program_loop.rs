//! (El1xr #460, ported from trustno1-coder/VIctory-NVIDIA PR #3063 by HQasper, GPL-3.0)
//! Loop limits of single programs: `VICTORY_SHADER_LOOP_LIMIT_OF=<hash>:<limit>,...`.
//!
//! `<hash>` is the 16 hex digits a run's log names a shader by (the start of the BLAKE3 hash
//! of its container); `<limit>` replaces that program's stage limit
//! ([`super::loop_keep::cap`]) while no `VICTORY_SHADER_LOOP_LIMIT` names one for all. For
//! programs whose loops go round long past what they compute: the title's BVH rehydration
//! programs (`caa78b8ca62bc3d6`, `28918b7150a7aad5`) go round a node's children as many times
//! as the top byte of its header says, and the lanes past a structure's last node read that
//! byte from whatever lies after it, up to 255 times; a real node has at most 4 children, and
//! their other loops go round at most 24 times. With both at 32: 27.4 -> 31.4 fps with ray
//! tracing, a replayed loading frame 221 -> 51.5 ms (RTX 5090, #3063).
//!
//! Part of the translation: the shader cache keys on every `VICTORY_*` name this crate reads.

use std::cell::Cell;

/// The switch's entries.
fn limits() -> &'static [(String, u32)] {
    static LIMITS: std::sync::OnceLock<Vec<(String, u32)>> = std::sync::OnceLock::new();
    LIMITS.get_or_init(|| {
        parse(
            std::env::var("VICTORY_SHADER_LOOP_LIMIT_OF")
                .ok()
                .as_deref(),
        )
    })
}

/// The switch's value: entries that are not a hash of 16 hex digits and a limit of at least
/// 1 (decimal or `0x` hex) are left out. Pure, for testing.
fn parse(value: Option<&str>) -> Vec<(String, u32)> {
    value
        .unwrap_or("")
        .split(',')
        .filter_map(|entry| {
            let (hash, limit) = entry.split_once(':')?;
            let hash = hash.trim().to_ascii_lowercase();
            let limit = limit.trim();
            let limit = match limit.strip_prefix("0x") {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => limit.parse().ok()?,
            };
            (hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()) && limit > 0)
                .then_some((hash, limit))
        })
        .collect()
}

/// The limit `limits` names for `container` (hashed only when there are any). Pure, for
/// testing.
fn limit_in(limits: &[(String, u32)], container: &[u8]) -> Option<u32> {
    if limits.is_empty() {
        return None;
    }
    let hash = blake3::hash(container).to_hex();
    limits
        .iter()
        .find(|(h, _)| h.as_str() == &hash[..16])
        .map(|&(_, limit)| limit)
}

thread_local! {
    /// The limit of the program being translated on this thread ([`with_container`]).
    static HERE: Cell<Option<u32>> = const { Cell::new(None) };
}

/// The loop limit of its own of the program being translated on this thread, if it has one.
pub(super) fn here() -> Option<u32> {
    HERE.get()
}

/// Runs the translation `f` of `container` with [`here`] set to the limit the switch names
/// for it.
pub(super) fn with_container<R>(container: &[u8], f: impl FnOnce() -> R) -> R {
    let limit = limit_in(limits(), container);
    if limit.is_none() && HERE.get().is_none() {
        return f();
    }
    let was = HERE.replace(limit);
    let r = f();
    HERE.set(was);
    r
}

#[cfg(test)]
mod tests {
    use super::{HERE, here, limit_in, parse, with_container};

    #[test]
    fn programs_named_with_a_loop_limit_are_found_by_the_hash_of_their_container() {
        let a = blake3::hash(b"one container").to_hex()[..16].to_owned();
        let b = blake3::hash(b"another").to_hex()[..16].to_owned();
        let limits = parse(Some(&format!(" {}:32, {b}:0x20,", a.to_uppercase())));
        assert_eq!(limits, [(a.clone(), 32), (b, 32)]);
        assert_eq!(limit_in(&limits, b"one container"), Some(32));
        assert_eq!(limit_in(&limits, b"another"), Some(32));
        assert_eq!(limit_in(&limits, b"not named"), None);
        assert_eq!(
            limit_in(&[], b"one container"),
            None,
            "unset, nothing is named"
        );
        for bad in [
            format!("{}:32", &a[..15]),
            format!("{a}z:32"),
            format!("{a}:0"),
            format!("{a}:"),
            a.clone(),
        ] {
            assert_eq!(parse(Some(&bad)), [], "{bad:?}");
        }
        assert_eq!(parse(None), []);
    }

    #[test]
    fn the_limit_holds_only_while_its_program_is_translated() {
        assert_eq!(here(), None);
        HERE.set(Some(32));
        // A program the (unset) switch does not name clears an outer one's limit.
        with_container(b"some program", || assert_eq!(here(), None));
        assert_eq!(here(), Some(32));
        HERE.set(None);
    }
}
