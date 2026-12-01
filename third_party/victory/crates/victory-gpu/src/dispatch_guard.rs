//! (auditfix #506) Dispatches past what D3D12 runs in one call (65,535 groups in a
//! dimension). A compute dispatch whose pipeline takes a group base splits its x in parts
//! (`draw.rs`); one with y or z past the limit, x past it with no group base, or a mesh
//! dispatch past it reaches the driver as asked, which D3D12 leaves undefined (dropped, or
//! the device removed). Counted in both modes (`dispatches past the D3D12 limit`);
//! `VICTORY_DISPATCH_GUARD=1` (Live; off: as before) leaves them out instead.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::indirect::PART;

static PAST: AtomicU64 = AtomicU64::new(0);

/// `VICTORY_DISPATCH_GUARD=1`.
pub(crate) fn on() -> bool {
    static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_DISPATCH_GUARD");
    ON.get_bool()
}

/// Whether a compute dispatch of `x`x`y`x`z` runs on the host as D3D12 allows; `split_x`:
/// its pipeline takes a group base, so x runs in parts.
pub(crate) fn compute_fits(x: u32, y: u32, z: u32, split_x: bool) -> bool {
    (x <= PART || split_x) && y <= PART && z <= PART
}

/// Whether a mesh dispatch of `x` groups (one-dimensional programs: no other shape) fits.
pub(crate) fn mesh_fits(x: u32) -> bool {
    x <= PART
}

/// A dispatch that does not fit: counted and said once; whether to leave it out.
pub(crate) fn past(what: &str, groups: [u32; 3]) -> bool {
    if PAST.fetch_add(1, Ordering::Relaxed) < 4 {
        tracing::warn!(
            "dispatches past the D3D12 limit: {what} {}x{}x{} ({} in all; VICTORY_DISPATCH_GUARD={})",
            groups[0],
            groups[1],
            groups[2],
            PAST.load(Ordering::Relaxed),
            u8::from(on())
        );
    }
    if on() {
        crate::drop_why::set("DispatchPastLimit");
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_d3d12_runs_fits() {
        assert!(compute_fits(PART, PART, PART, false));
        assert!(compute_fits(PART + 1, 1, 1, true), "x in parts");
        assert!(!compute_fits(PART + 1, 1, 1, false), "no group base");
        assert!(!compute_fits(1, PART + 1, 1, true), "y has no base");
        assert!(!compute_fits(1, 1, PART + 1, true));
        assert!(mesh_fits(PART));
        assert!(!mesh_fits(PART + 1));
        victory_core::settings::check_live("VICTORY_DISPATCH_GUARD", "1", on, false, true);
    }
}
