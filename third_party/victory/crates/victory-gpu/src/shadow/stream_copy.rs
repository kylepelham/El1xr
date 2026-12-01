//! (cpuhot, #469) `VICTORY_STREAM_COPY=1` (live; off by default): the
//! snapshots of shader-written ranges (taken before a submission runs, read
//! only by the compare after the card ran) are copied with streaming stores
//! when 4 KiB or more: an ordinary copy reads each line of the destination
//! before writing it (read for ownership), so a copy of a snapshot's size
//! moves as much again as it copies, and evicts the caller's working set.
//!
//! Ported from chabrune/VIctory-7900XTX `b5963948` (`VICTORY_STREAM_COPY`,
//! there on by default; from monte-alt/vesper `shadow::copy_streaming`,
//! GPL-3.0). Measured there: 14.5 GB/s plain copy on one thread, 24 GB/s
//! streamed (DDR5-5200 pair).
//!
//! The 10 s line `snapshot copies per frame` counts bytes and time with the
//! switch off too.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use victory_core::settings::Live;

pub(crate) fn on() -> bool {
    static ON: Live = Live::flag("VICTORY_STREAM_COPY");
    ON.get_bool()
}

/// Below this a plain copy: head and tail cost as much, and a small
/// destination may well be in the cache already.
const FEW: usize = 4096;

/// Bytes copied, of them streamed, nanoseconds, since the last line.
static STATS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Copies a snapshot's `len` bytes, streamed if the switch says so.
///
/// # Safety
/// Both ranges are valid for `len` bytes and do not overlap.
pub(crate) unsafe fn copy(src: *const u8, dst: *mut u8, len: usize) {
    let started = std::time::Instant::now();
    let streamed = len >= FEW && on() && avx2();
    // SAFETY: the caller's.
    unsafe { copy_if(src, dst, len, streamed) };
    STATS[0].fetch_add(len as u64, Relaxed);
    if streamed {
        STATS[1].fetch_add(len as u64, Relaxed);
    }
    STATS[2].fetch_add(started.elapsed().as_nanos() as u64, Relaxed);
}

/// # Safety
/// As [`copy`]; `stream` only where AVX2 is there.
unsafe fn copy_if(src: *const u8, dst: *mut u8, len: usize, stream: bool) {
    #[cfg(target_arch = "x86_64")]
    if stream && len >= 32 {
        // SAFETY: the caller's; AVX2 is there.
        unsafe { stream_avx2(src, dst, len) };
        return;
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = stream;
    // SAFETY: the caller's.
    unsafe { std::ptr::copy_nonoverlapping(src, dst, len) }
}

fn avx2() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("avx2")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

/// The head up to a 32-byte boundary of `dst` and the tail plainly, the
/// rest in 32-byte streaming stores, four at a time; fenced, so whoever is
/// told the copy is done sees the bytes.
///
/// # Safety
/// As [`copy`]; the CPU has AVX2; `len >= 32`.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn stream_avx2(src: *const u8, dst: *mut u8, len: usize) {
    use std::arch::x86_64::{__m256i, _mm_sfence, _mm256_loadu_si256, _mm256_stream_si256};
    let head = (dst as usize).wrapping_neg() & 31;
    // SAFETY: the caller's ranges throughout; `head < 32 <= len`, and the
    // streamed part is whole 32-byte blocks inside them, `dst` aligned.
    unsafe {
        std::ptr::copy_nonoverlapping(src, dst, head);
        let (s, d) = (src.add(head), dst.add(head));
        let blocks = (len - head) / 32;
        let mut i = 0;
        while i + 4 <= blocks {
            let a = _mm256_loadu_si256(s.add(i * 32).cast::<__m256i>());
            let b = _mm256_loadu_si256(s.add(i * 32 + 32).cast::<__m256i>());
            let c = _mm256_loadu_si256(s.add(i * 32 + 64).cast::<__m256i>());
            let e = _mm256_loadu_si256(s.add(i * 32 + 96).cast::<__m256i>());
            _mm256_stream_si256(d.add(i * 32).cast::<__m256i>(), a);
            _mm256_stream_si256(d.add(i * 32 + 32).cast::<__m256i>(), b);
            _mm256_stream_si256(d.add(i * 32 + 64).cast::<__m256i>(), c);
            _mm256_stream_si256(d.add(i * 32 + 96).cast::<__m256i>(), e);
            i += 4;
        }
        while i < blocks {
            _mm256_stream_si256(
                d.add(i * 32).cast::<__m256i>(),
                _mm256_loadu_si256(s.add(i * 32).cast::<__m256i>()),
            );
            i += 1;
        }
        let done = head + blocks * 32;
        std::ptr::copy_nonoverlapping(src.add(done), dst.add(done), len - done);
        _mm_sfence();
    }
}

pub(crate) fn log(frames: f64) {
    let [bytes, streamed, ns] = STATS.each_ref().map(|n| n.swap(0, Relaxed) as f64);
    if frames <= 0.0 || bytes == 0.0 {
        return;
    }
    tracing::info!(
        "snapshot copies per frame (VICTORY_STREAM_COPY={}): {:.1} MB in {:.2} ms summed over threads ({:.1} GB/s), {:.1} MB of it streamed",
        u8::from(on()),
        bytes / frames / 1e6,
        ns / frames / 1e6,
        if ns > 0.0 { bytes / ns } else { 0.0 },
        streamed / frames / 1e6,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A streaming copy puts every byte of the range and none beside it,
    /// whatever the alignment of either side and the length.
    #[test]
    fn a_streaming_copy_copies_the_range_and_nothing_beside() {
        let src: Vec<u8> = (0..300_000usize)
            .map(|i| (i * 131 + i / 251) as u8)
            .collect();
        for stream in [false, avx2()] {
            for len in [
                0usize,
                1,
                31,
                32,
                33,
                4095,
                4096,
                4097,
                4096 + 127,
                70_001,
                200_000,
            ] {
                for src_at in [0usize, 1, 7, 32, 45] {
                    for dst_at in [0usize, 1, 13, 31, 32, 64 + 5] {
                        let mut dst = vec![0xA5u8; len + dst_at + 100];
                        // SAFETY: both inside their vectors, apart.
                        unsafe {
                            copy_if(
                                src.as_ptr().add(src_at),
                                dst.as_mut_ptr().add(dst_at),
                                len,
                                stream,
                            )
                        };
                        let at = (stream, len, src_at, dst_at);
                        assert!(dst[..dst_at].iter().all(|&b| b == 0xA5), "before {at:?}");
                        assert!(
                            dst[dst_at..dst_at + len] == src[src_at..src_at + len],
                            "inside {at:?}"
                        );
                        assert!(
                            dst[dst_at + len..].iter().all(|&b| b == 0xA5),
                            "after {at:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_STREAM_COPY", "1", on, false, true);
    }
}
