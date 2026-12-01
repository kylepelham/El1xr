//! (El1xr #425) `VICTORY_WATER_KEEP_INF=1` (off by default; part of the translation, so of the
//! shader cache key): the float image stores of the water's transmission volumetrics keep an
//! infinity, NaN still 0, under `VICTORY_NAN_SCRUB` (which makes both 0).
//!
//! The three programs (`CS_TransmissionVolumetrics` `6871d6e4b3ac9a10`,
//! `CS_TransmissionVolumetricsSubmerged` `926c46bab3b86bd6`,
//! `CS_TransmissionVolumetrics_VolumePortalsOnly` `a10179ab7eda0dc3`) store +inf as "nothing
//! along the ray". Scrubbed to 0 it reads as a surface at the eye: the water's transmission
//! dark or flat. Candidate cause of the white canal band and dark water at the dock.
//!
//! voidopcode/vilocity `767369a1` (with ProjectLeonida/mandy PR #2617) keeps infinities in all
//! image stores; their guard had made them 65504 and the sun went black. Here only those three
//! programs (by the container digests of `super::underwater`): check the sun and the sky in the
//! same pictures.

use std::cell::Cell;
use std::sync::OnceLock;

fn parse(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_ON.get() {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| parse(std::env::var("VICTORY_WATER_KEEP_INF").ok().as_deref()))
}

#[cfg(test)]
thread_local! {
    pub(super) static TEST_ON: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Whether the container (its digest, bytes 4..20) is one of the three programs.
fn listed(container: &[u8]) -> bool {
    let Some(digest) = container.get(4..20) else {
        return false;
    };
    digest == super::underwater::UNTILED || super::underwater::DIGESTS.iter().any(|d| digest == d)
}

thread_local! {
    /// Whether the program being translated on this thread keeps infinities ([`with_container`]).
    static HERE: Cell<bool> = const { Cell::new(false) };
}

/// Runs the translation `f` of `container` with [`here`] set when the switch is on and the
/// program is one of the three.
pub(super) fn with_container<R>(container: &[u8], f: impl FnOnce() -> R) -> R {
    if !on() || !listed(container) {
        return f();
    }
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            HERE.set(self.0);
        }
    }
    let _restore = Restore(HERE.replace(true));
    f()
}

/// Whether the float image stores of the program being translated keep infinities.
pub(super) fn here() -> bool {
    HERE.get()
}

/// Runs `f` as for a listed program (tests of the lowering).
#[cfg(test)]
pub(super) fn with_here_for_test<R>(f: impl FnOnce() -> R) -> R {
    let was = HERE.replace(true);
    let r = f();
    HERE.set(was);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_turns_it_on() {
        assert!(!parse(None));
        assert!(!parse(Some("0")));
        assert!(!parse(Some("yes")));
        assert!(parse(Some(" 1 ")));
    }

    fn container(digest: [u8; 16]) -> Vec<u8> {
        let mut c = b"DXBC".to_vec();
        c.extend_from_slice(&digest);
        c.extend_from_slice(&[0; 16]);
        c
    }

    #[test]
    fn the_three_water_programs_and_no_other() {
        assert!(listed(&container(super::super::underwater::UNTILED)));
        for d in super::super::underwater::DIGESTS {
            assert!(listed(&container(d)));
        }
        assert!(!listed(&container([7; 16])));
        assert!(!listed(b"DXBC"));
        TEST_ON.set(Some(true));
        assert!(with_container(&container(super::super::underwater::UNTILED), here));
        assert!(!here(), "restored");
        assert!(!with_container(&container([7; 16]), here));
        TEST_ON.set(Some(false));
        assert!(!with_container(&container(super::super::underwater::UNTILED), here));
        TEST_ON.set(None);
    }
}
