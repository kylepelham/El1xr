//! (El1xr #425) `VICTORY_PICKED_OWN_SHOW=1` (live, off by default): a slot holding a shader
//! view of a texture the host owns (a target, depth or unordered access texture) that the pass
//! over the queue of textures picked by index reaches is made from that texture's host copy,
//! the copy made first (zeroed, as a fresh committed texture is) when it is at most 1 MiB.
//!
//! Without it the pass takes such a slot out ("the host's own contents: nothing to bring up to
//! date"): it shows the texture only if its copy existed when the title wrote the view, or was
//! made later while the slot waited for it (`crate::descriptor::make_waiting`). A texture
//! written on the card through a view picked by index moves no list state, so its copy may
//! never be made, and the slot stays null. Xeltax/VIcky found the terrain's virtual-texture
//! page table so (`6fb4e409`, `VICTORY_PICKED_MAKE_OWN`, made and zeroed by default, 1 MiB
//! cap): the tessellated ground beside water showed one repeated cell, black at first (the
//! black shore). Their other half, one-dimensional mesh records, is our
//! `VICTORY_MESH_DISPATCH_ONE`, which is not in the launcher.
//!
//! The line (frame-meter cadence): slots made from an existing copy, copies made, MB made,
//! textures over the cap left.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::object::This;

/// The most bytes (top level times layers) of a texture whose copy the pass makes.
const MAKE_MOST: u64 = 1 << 20;

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_PICKED_OWN_SHOW");

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Shown from an existing copy, copies made, bytes made, over the cap.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Whether a texture of `bytes` (unknown: `None`) that has no copy yet is made.
fn makes(bytes: Option<u64>) -> bool {
    bytes.is_some_and(|b| b <= MAKE_MOST)
}

/// For the pass, switch on: texture object `object`, a texture the host owns, shown by a slot
/// picked by index: its host copy if there is one or it is made here (with `room` on the card),
/// so that the slot is made from its view. Counted.
#[cfg(windows)]
pub(crate) fn copy_for(object: This, room: bool) -> bool {
    if crate::resource::host_copy_now(object).is_some() {
        COUNTS[0].fetch_add(1, Relaxed);
        return true;
    }
    let bytes = crate::resource::texture_memory(object).and_then(|(_, desc)| desc.top_bytes());
    if !room || !makes(bytes) {
        COUNTS[3].fetch_add(1, Relaxed);
        return false;
    }
    let made = crate::resource::host_copy(object).is_some();
    if made {
        COUNTS[1].fetch_add(1, Relaxed);
        COUNTS[2].fetch_add(bytes.unwrap_or(0), Relaxed);
    }
    made
}

/// Logs the counts on the frame-meter cadence while the switch is on, and starts them over.
pub(crate) fn log(frames: f64) {
    if !on() || frames <= 0.0 {
        return;
    }
    let [shown, made, bytes, over] = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    if shown + made + over == 0 {
        return;
    }
    tracing::info!(
        "host-owned textures picked by index (VICTORY_PICKED_OWN_SHOW), per frame: slots made from an existing copy {:.1}, \
         copies made {:.2} ({:.2} MB), left (over 1 MiB, unknown size or no room) {:.1}",
        shown as f64 / frames,
        made as f64 / frames,
        bytes as f64 / frames / 1e6,
        over as f64 / frames
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_small_textures_of_known_size_are_made() {
        assert!(!makes(None));
        assert!(makes(Some(0)));
        assert!(makes(Some(MAKE_MOST)));
        assert!(!makes(Some(MAKE_MOST + 1)));
    }

    #[test]
    fn off_by_default() {
        assert!(!on() || std::env::var_os("VICTORY_PICKED_OWN_SHOW").is_some());
    }
}
