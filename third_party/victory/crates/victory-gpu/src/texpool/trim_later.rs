//! (El1xr #425, audit round 4 #23) `VICTORY_TRIM_ON_BLOCK_THREAD=1` (live, off by default): the
//! texture blocks the pool trims let go of (`heap_pool_trim`, `VICTORY_HEAP_POOL_TRIM`;
//! `trim_slack`, `VICTORY_POOL_SLACK_MB`) are released on the block thread
//! (`VICTORY_TEXTURE_BLOCK_THREAD=1`, `super::maker`), as blocks a take lets go are.
//!
//! Without it a trim released them on the trimming thread: kernel heap work (a 64 MiB
//! `ID3D12Heap` released) on a thread that races the title's mapping calls, which the block
//! thread is there to keep off them. Both are on in the launcher, so it runs in every launch.
//! The line counts texture blocks a trim let go of, and where.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::ID3D12Heap;

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_TRIM_ON_BLOCK_THREAD");
/// Texture blocks a trim let go of: released on the trimming thread, handed to the block thread.
static COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Whether trimmed texture blocks go to the block thread: the switch on and the thread in use.
fn handed(on: bool, block_thread: bool) -> bool {
    on && block_thread
}

/// Texture blocks a trim let go of: handed to the block thread, or (`None` back) to be released
/// here as before.
pub(super) fn route(freed: Vec<ID3D12Heap>) -> Option<Vec<ID3D12Heap>> {
    if freed.is_empty() {
        return None;
    }
    let n = freed.len() as u64;
    if handed(ON.get_bool(), super::maker::on()) {
        COUNTS[1].fetch_add(n, Relaxed);
        super::maker::later(freed);
        None
    } else {
        COUNTS[0].fetch_add(n, Relaxed);
        Some(freed)
    }
}

/// The line, when a trim let any go since the last.
pub(crate) fn log() {
    let [here, handed] = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    if here + handed > 0 {
        tracing::info!(
            released_on_trim_thread = here,
            handed_to_block_thread = handed,
            "texture blocks a pool trim let go of (VICTORY_TRIM_ON_BLOCK_THREAD)"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only with the switch on and the block thread in use do trimmed blocks leave the
    /// trimming thread; an empty trim counts nothing.
    #[test]
    fn trimmed_blocks_go_to_the_block_thread() {
        assert!(handed(true, true));
        assert!(!handed(false, true), "off: as before");
        assert!(!handed(true, false), "no block thread to hand them to");
        let before = COUNTS.each_ref().map(|c| c.load(Relaxed));
        assert!(route(Vec::new()).is_none());
        assert_eq!(COUNTS.each_ref().map(|c| c.load(Relaxed)), before);
    }
}
