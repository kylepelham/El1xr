//! (bootfast) `VICTORY_BOOT_KEEP_DXIL=1` (restart, off by default): no translated
//! shader's host DXIL is let go before the world's first frame. Without it, with
//! `VICTORY_DROP_DXIL=1` and `VICTORY_DROP_DXIL_AHEAD=1` (both in the launcher),
//! translate-ahead reads a shader from the disk cache and lets its DXIL go at once,
//! and each pipeline made from it reads it back again (`Shader::dxil`, under the
//! shader's lock): one gpud boot of 2026-12-01 brought back 5,725 shaders (269 MB)
//! before the world, while frames 2 and 3 waited 4.0 s and 1.7 s for pipelines and
//! the first world frame took 5.4 s with 45 pipeline threads busy. Once the world
//! is up, the host's periodic sweep (`sweep_dxil_ahead`) lets the kept DXIL go as
//! before. Pipelines and their output are the same; only when the DXIL is read
//! changes, so it is not part of any cache key.

use std::sync::OnceLock;

pub(crate) const VAR: &str = "VICTORY_BOOT_KEEP_DXIL";

/// Whether the switch is on.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os(VAR).is_some_and(|v| v == "1");
        if on {
            tracing::info!(
                "translated shaders keep their DXIL until the world's first frame ({VAR})"
            );
        }
        on
    })
}

/// Whether DXIL is kept now: the switch is on and the world's first frame not seen.
pub(crate) fn keeping() -> bool {
    keeping_in(on(), crate::load_rate::in_world())
}

fn keeping_in(on: bool, in_world: bool) -> bool {
    on && !in_world
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dxil_is_kept_only_with_the_switch_and_before_the_world() {
        assert!(keeping_in(true, false));
        assert!(!keeping_in(true, true));
        assert!(!keeping_in(false, false));
        assert!(!keeping_in(false, true));
    }
}
