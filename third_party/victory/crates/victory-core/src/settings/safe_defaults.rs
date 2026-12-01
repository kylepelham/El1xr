//! (auditfix #506) The RTX 5090-safe values of switches whose translator code reads unset as
//! on, put into the environment by [`super::init`] when it leaves them unset: a direct run or
//! one with `-NoTunedSettings` then translates as the launcher's tuned set does
//! (`VICTORY_THREAD_TICKET=0`: no `DXGI_ERROR_DEVICE_HUNG` on `pixel 6779f6d8f122374e`;
//! `VICTORY_WAVE_PAIRS=0`: no blocky tiles). The environment holds the same bytes as with
//! the launcher, so the shader cache key is the same; `=1` still turns either on.

pub(crate) const SAFE: &[(&str, &str)] = &[("VICTORY_THREAD_TICKET", "0"), ("VICTORY_WAVE_PAIRS", "0")];

/// The `(name, value)` of [`SAFE`] that `is_set` says the environment leaves unset.
pub(crate) fn missing(is_set: impl Fn(&str) -> bool) -> Vec<(&'static str, &'static str)> {
    SAFE.iter().copied().filter(|(name, _)| !is_set(name)).collect()
}

/// The log line for what [`missing`] gave; none when the environment set them all.
pub(crate) fn line(added: &[(&str, &str)]) -> Option<String> {
    (!added.is_empty()).then(|| {
        let set: Vec<String> = added.iter().map(|(n, v)| format!("{n}={v}")).collect();
        format!("settings: RTX 5090-safe defaults set (unset in the environment): {}", set.join(" "))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unset_switches_take_the_safe_value_and_set_ones_are_kept() {
        assert_eq!(missing(|_| false), vec![("VICTORY_THREAD_TICKET", "0"), ("VICTORY_WAVE_PAIRS", "0")]);
        assert_eq!(missing(|n| n == "VICTORY_WAVE_PAIRS"), vec![("VICTORY_THREAD_TICKET", "0")]);
        assert!(missing(|_| true).is_empty());
        assert_eq!(line(&[]), None);
        assert_eq!(
            line(&missing(|_| false)).as_deref(),
            Some("settings: RTX 5090-safe defaults set (unset in the environment): VICTORY_THREAD_TICKET=0 VICTORY_WAVE_PAIRS=0")
        );
    }

    #[test]
    fn the_table_defaults_are_the_safe_values() {
        for (name, value) in SAFE {
            let info = crate::settings::table::TABLE.iter().find(|i| i.name == *name).unwrap();
            assert_eq!(info.default, *value, "{name}");
        }
    }
}
