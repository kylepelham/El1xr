//! (defaultsoff #510) Translator switches that were on unless set to `0` and are now off
//! unless set (`VICTORY_X=1` turns each on). The shader cache key keys them as the build
//! before keyed the same translation: the environment is first put back in its old
//! spelling ([`as_before`]: unset is now what `0` was, `1` is now what unset was), so the
//! launcher's tuned set, which now spells out `=1`, finds the translations it made before.

/// Each switch, and how the key read it before (`build.rs`'s kind: `Some('0')` off only for
/// "0", `None` its raw value, as for a switch read more than one way).
pub(crate) const WAS_ON: &[(&str, Option<char>)] = &[
    ("VICTORY_FIRST_HALF", Some('0')),
    ("VICTORY_MESH_PRIM_9BIT", Some('0')),
    ("VICTORY_NAN_GUARD", Some('0')),
    ("VICTORY_NAN_SCRUB", Some('0')),
    ("VICTORY_RESINFO_D16", Some('0')),
    ("VICTORY_RESINFO_MIP_BOUNDS", Some('0')),
    ("VICTORY_RESINFO_MSAA", Some('0')),
    ("VICTORY_RESINFO_SHAPE", Some('0')),
    ("VICTORY_WAVE_DEEP_SKIPS", None),
    ("VICTORY_WAVE_LDS_LOOSE", Some('0')),
    ("VICTORY_WAVE_LOCAL", None),
    ("VICTORY_WAVE_OWN_BITS", Some('0')),
    ("VICTORY_WAVE_ZERO_MASK", Some('0')),
];

/// Switches that had no name before (the behaviour was always on): while on, the key leaves
/// them out, as it did.
pub(crate) const NEW: &[&str] = &["VICTORY_LIVE_QUADS"];

/// `Some(kind)` (the old kind, see [`WAS_ON`]) for a switch of this list; `None` otherwise.
pub(crate) fn before(name: &str) -> Option<Option<char>> {
    WAS_ON.iter().find(|(n, _)| *n == name).map(|&(_, k)| k)
}

/// The value the old build would have been given for the same translation: unset (now off)
/// was `0`, `1` (now on) was unset; any other value reads as it did.
pub(crate) fn as_before(value: Option<std::ffi::OsString>) -> Option<std::ffi::OsString> {
    match value {
        None => Some("0".into()),
        Some(v) if v == "1" => None,
        v => v,
    }
}
