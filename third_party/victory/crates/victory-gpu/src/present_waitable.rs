//! (pacing #427) `VICTORY_PRESENT_WAITABLE=<frames>` (1 to 3; restart; off by default; off with
//! `VICTORY_FRAME_GEN`): the swap chain is made with a frame-latency waitable object and that
//! maximum latency, and a present first waits on the object for at most
//! `VICTORY_PRESENT_WAITABLE_MS` (Live, default 100). When the object is not signalled by then,
//! the swap chain still holds `<frames>` presents the card or the compositor has not taken, and a
//! `Present` would block the presenting thread (`victory-submit`, which prepares the next frame)
//! until they are; this frame's `Present` is skipped instead (its picture is not shown; the next
//! frame's goes into the same back buffer) and counted.
//!
//! Why: hitchfree r17 measured every long frame at the prison (1.1-5.8 s) inside the present, with
//! nothing else of ours behind it. `VICTORY_PRESENT_PROBE` says which call; this bounds the one
//! `Present` itself can make. It does not make a stalled card faster: when the card is the cause,
//! the picture still stops for as long, but the title and our threads keep running.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::WaitForSingleObjectEx;
use windows::core::Interface;

/// `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT`.
pub(crate) const FLAG: u32 = 0x40;

fn parse_frames(v: Option<&str>) -> Option<u32> {
    v.and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|n| (1..=3).contains(n))
}

/// The latency asked for, read once (the swap chain's flags are fixed when it is made).
pub(crate) fn frames() -> Option<u32> {
    static FRAMES: OnceLock<Option<u32>> = OnceLock::new();
    *FRAMES.get_or_init(|| {
        let frames = parse_frames(std::env::var("VICTORY_PRESENT_WAITABLE").ok().as_deref());
        if frames.is_some() && crate::framegen::kind() != crate::framegen::Kind::Off {
            tracing::info!("VICTORY_PRESENT_WAITABLE is off under VICTORY_FRAME_GEN (its swap chain paces itself)");
            return None;
        }
        frames
    })
}

static TIMEOUT_MS: victory_core::settings::Live =
    victory_core::settings::Live::new("VICTORY_PRESENT_WAITABLE_MS", |v| {
        v.and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(100)
            .clamp(1, 10_000)
    });

/// The object, once the swap chain with the flag is first presented (`None`: not ours to use).
static OBJECT: OnceLock<Option<usize>> = OnceLock::new();

fn object(swap_chain: &IDXGISwapChain3, flags: u32) -> Option<HANDLE> {
    let raw = *OBJECT.get_or_init(|| {
        let frames = frames()?;
        if flags & FLAG == 0 {
            return None;
        }
        let chain = swap_chain.cast::<IDXGISwapChain2>().ok()?;
        // SAFETY: our swap chain, made with the waitable flag.
        let set = unsafe { chain.SetMaximumFrameLatency(frames) };
        // SAFETY: as above; the handle lives as long as the swap chain.
        let handle = unsafe { chain.GetFrameLatencyWaitableObject() };
        tracing::info!(
            frames,
            ok = set.is_ok(),
            handle = !handle.is_invalid(),
            "presents wait on the swap chain's frame-latency object (VICTORY_PRESENT_WAITABLE)"
        );
        (set.is_ok() && !handle.is_invalid()).then_some(handle.0 as usize)
    });
    raw.map(|h| HANDLE(h as *mut _))
}

/// Since the last line: waits, the µs spent in them, and presents skipped.
static COUNTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Before `Present`: whether to make it. Waits on the object for at most the timeout; `false`
/// when it timed out (the present would block). Always `true` without the switch.
pub(crate) fn ready(swap_chain: &IDXGISwapChain3, flags: u32) -> bool {
    let Some(handle) = object(swap_chain, flags) else {
        return true;
    };
    let began = std::time::Instant::now();
    // SAFETY: the swap chain's waitable object.
    let r = unsafe { WaitForSingleObjectEx(handle, TIMEOUT_MS.get() as u32, false) };
    COUNTS[0].fetch_add(1, Ordering::Relaxed);
    COUNTS[1].fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
    let ok = r == WAIT_OBJECT_0;
    if !ok {
        COUNTS[2].fetch_add(1, Ordering::Relaxed);
    }
    ok
}

/// With each `frame pacing:` window, when the object is in use.
pub(crate) fn line(frames: usize) {
    let c: [u64; 3] = std::array::from_fn(|i| COUNTS[i].swap(0, Ordering::Relaxed));
    if OBJECT.get().copied().flatten().is_none() || c[0] == 0 {
        return;
    }
    tracing::info!(
        "presents on the frame-latency object (VICTORY_PRESENT_WAITABLE={}): {} waits, {:.2} ms a frame waited, {} presents skipped (the swap chain held {} not yet taken) in {} frames",
        frames_or_zero(),
        c[0],
        c[1] as f64 / 1000.0 / frames.max(1) as f64,
        c[2],
        frames_or_zero(),
        frames,
    );
}

fn frames_or_zero() -> u32 {
    frames().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_latency_is_one_to_three_frames() {
        assert_eq!(parse_frames(None), None);
        assert_eq!(parse_frames(Some("0")), None);
        assert_eq!(parse_frames(Some(" 2 ")), Some(2));
        assert_eq!(parse_frames(Some("4")), None);
        assert_eq!(parse_frames(Some("x")), None);
    }

    #[test]
    fn the_timeout_is_live() {
        victory_core::settings::check_live(
            "VICTORY_PRESENT_WAITABLE_MS",
            "250",
            || TIMEOUT_MS.get(),
            100,
            250,
        );
    }
}
