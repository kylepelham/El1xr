//! The trainer's frame-rate cap (`VICTORY_TRAINER_FPS_CAP=1` with the trainer): the title's
//! reads of its frame-rate setting load a rate of ours (`victory_loader::frame_rate`), and the
//! trainer's row changes it while the title runs (`victory_gpu::modmenu::fps`).

use victory_gpu::modmenu::fps;
use victory_loader::frame_rate::{PLAYING_RATE, Patched, SITES, apply, change, loads};

/// Without `VICTORY_LOAD_FPS`: makes the reads load the title's own rate (nothing changes until a
/// pick) and hands the trainer their change.
pub fn patch(base: usize, size: usize) {
    if !fps::enabled() {
        return;
    }
    // SAFETY: the image stays mapped and nothing of it has run yet.
    let done = unsafe { apply(base, size, PLAYING_RATE, &SITES) };
    let patched = done.iter().filter(|d| **d == Patched::Done).count();
    println!(
        "trainer fps cap: {patched} of {} reads of the title's frame rate setting patched (at its own {PLAYING_RATE})",
        SITES.len()
    );
    if patched > 0 {
        hand_over(base, size);
        fps::ready();
    }
}

/// Hands the trainer the change of the patched reads (with `VICTORY_LOAD_FPS`, the loader calls
/// [`fps::ready`] once loading is over).
pub fn hand_over(base: usize, size: usize) {
    if !fps::enabled() {
        return;
    }
    fps::set_patcher(Box::new(move |from, to| {
        // SAFETY: the title's image, mapped for the run; only reads loading `from` change.
        unsafe {
            if loads(base, size, from, &SITES) == 0 {
                return 0;
            }
            change(base, size, from, to, &SITES)
        }
    }));
}
