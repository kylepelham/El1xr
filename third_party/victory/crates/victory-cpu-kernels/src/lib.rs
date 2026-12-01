//! (quickresume #533) CPU kernels of the game that a running title can take from a hot DLL
//! (`victory-cpu-hot`, `VICTORY_HOT_CPU`): their ABI and their code. victory-gpu calls these
//! functions built in; the hot DLL exports the same functions, so an edit here rebuilt as the DLL
//! only (`cargo build --profile hot-cpu -p victory-cpu-hot`, seconds) runs in the game at release
//! optimisation without a relaunch.
//!
//! Every kernel is a pure function of the bytes it is handed: no state, no pointer kept, no call
//! back into the process. What a kernel needs crosses as arguments; what it answers is its result.
//! A DLL may therefore be swapped between any two calls.
//!
//! The first kernels are the shadow difference bounds (`victory_gpu::shadow`): where two copies
//! of a buffer first and last differ.

/// The layout of the exports below: a DLL of another one is not loaded.
pub const ABI: u32 = 1;

pub const EXPORT_ABI: &str = "victory_cpu_abi";
pub const EXPORT_LABEL: &str = "victory_cpu_label";
pub const EXPORT_FIRST_DIFFERENCE: &str = "victory_cpu_first_difference";
pub const EXPORT_LAST_DIFFERENCE: &str = "victory_cpu_last_difference";

/// `extern "C" fn() -> u32`: [`ABI`].
pub type AbiFn = unsafe extern "C" fn() -> u32;
/// `extern "C" fn(out, cap) -> len`: the build's label (UTF-8), for the log.
pub type LabelFn = unsafe extern "C" fn(*mut u8, usize) -> usize;
/// `(a, b, len) -> index | NONE`: [`first_difference`] or [`last_difference`] of `len` bytes.
pub type DifferenceFn = unsafe extern "C" fn(*const u8, *const u8, usize) -> usize;
/// [`DifferenceFn`]'s answer for no difference.
pub const NONE: usize = usize::MAX;

/// Only the first or last unequal chunk needs a byte-wise search.
const DIFF_CHUNK: usize = 32;

/// Where `a` and `b` first differ within their common length.
pub fn first_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") && a.len().min(b.len()) >= 32 {
        // SAFETY: AVX2 checked at runtime.
        return unsafe { first_difference_avx2(a, b) };
    }
    first_difference_scalar(a, b)
}

/// Where `a` and `b` last differ within their common length.
pub fn last_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") && a.len().min(b.len()) >= 32 {
        // SAFETY: AVX2 checked at runtime.
        return unsafe { last_difference_avx2(a, b) };
    }
    last_difference_scalar(a, b)
}

/// [`first_difference`] without SIMD.
pub fn first_difference_scalar(a: &[u8], b: &[u8]) -> Option<usize> {
    let len = a.len().min(b.len());
    let (a_chunks, a_tail) = a[..len].as_chunks::<DIFF_CHUNK>();
    let (b_chunks, b_tail) = b[..len].as_chunks::<DIFF_CHUNK>();
    let (offset, a, b) = match a_chunks.iter().zip(b_chunks).position(|(x, y)| x != y) {
        Some(i) => (i * DIFF_CHUNK, &a_chunks[i][..], &b_chunks[i][..]),
        None => (len - a_tail.len(), a_tail, b_tail),
    };
    a.iter()
        .zip(b)
        .position(|(x, y)| x != y)
        .map(|i| offset + i)
}

/// [`last_difference`] without SIMD.
pub fn last_difference_scalar(a: &[u8], b: &[u8]) -> Option<usize> {
    let len = a.len().min(b.len());
    let (a_chunks, a_tail) = a[..len].as_chunks::<DIFF_CHUNK>();
    let (b_chunks, b_tail) = b[..len].as_chunks::<DIFF_CHUNK>();
    if let Some(i) = a_tail.iter().zip(b_tail).rposition(|(x, y)| x != y) {
        return Some(len - a_tail.len() + i);
    }
    let chunk = a_chunks.iter().zip(b_chunks).rposition(|(x, y)| x != y)?;
    a_chunks[chunk]
        .iter()
        .zip(&b_chunks[chunk])
        .rposition(|(x, y)| x != y)
        .map(|i| chunk * DIFF_CHUNK + i)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn first_difference_avx2(a: &[u8], b: &[u8]) -> Option<usize> {
    use std::arch::x86_64::*;
    let len = a.len().min(b.len());
    let (ap, bp) = (a.as_ptr(), b.as_ptr());
    let mut i = 0usize;
    while i + 32 <= len {
        // SAFETY: `i + 32 <= len`; both slices hold `len` bytes.
        let va = unsafe { _mm256_loadu_si256(ap.add(i) as *const __m256i) };
        // SAFETY: as above.
        let vb = unsafe { _mm256_loadu_si256(bp.add(i) as *const __m256i) };
        let mask = _mm256_movemask_epi8(_mm256_cmpeq_epi8(va, vb)) as u32;
        if mask != u32::MAX {
            return Some(i + (!mask).trailing_zeros() as usize);
        }
        i += 32;
    }
    a[i..len]
        .iter()
        .zip(&b[i..len])
        .position(|(x, y)| x != y)
        .map(|j| i + j)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn last_difference_avx2(a: &[u8], b: &[u8]) -> Option<usize> {
    use std::arch::x86_64::*;
    let len = a.len().min(b.len());
    let tail = len & 31;
    let body = len - tail;
    if let Some(j) = a[body..len]
        .iter()
        .zip(&b[body..len])
        .rposition(|(x, y)| x != y)
    {
        return Some(body + j);
    }
    let (ap, bp) = (a.as_ptr(), b.as_ptr());
    let mut i = body;
    while i >= 32 {
        i -= 32;
        // SAFETY: `i + 32 <= body <= len`; both slices hold `len` bytes.
        let va = unsafe { _mm256_loadu_si256(ap.add(i) as *const __m256i) };
        // SAFETY: as above.
        let vb = unsafe { _mm256_loadu_si256(bp.add(i) as *const __m256i) };
        let mask = _mm256_movemask_epi8(_mm256_cmpeq_epi8(va, vb)) as u32;
        if mask != u32::MAX {
            return Some(i + 31 - (!mask).leading_zeros() as usize);
        }
    }
    None
}

/// An [`Option<usize>`] as a [`DifferenceFn`] answers it.
pub fn to_abi(found: Option<usize>) -> usize {
    found.unwrap_or(NONE)
}

/// A [`DifferenceFn`]'s answer as an [`Option<usize>`].
pub fn from_abi(found: usize) -> Option<usize> {
    (found != NONE).then_some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cases() -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut out = Vec::new();
        for len in [0usize, 1, 31, 32, 33, 64, 100, 4096 + 7] {
            let a: Vec<u8> = (0..len).map(|i| (i * 7 % 251) as u8).collect();
            out.push((a.clone(), a.clone()));
            for at in [0, len / 3, len / 2, len.saturating_sub(1)] {
                if at < len {
                    let mut b = a.clone();
                    b[at] ^= 0x5a;
                    out.push((a.clone(), b.clone()));
                    if len > 2 {
                        b[len - 1 - at / 2] ^= 1;
                        out.push((a.clone(), b));
                    }
                }
            }
        }
        out
    }

    #[test]
    fn simd_and_scalar_agree_with_a_plain_search() {
        for (a, b) in cases() {
            let first = a.iter().zip(&b).position(|(x, y)| x != y);
            let last = a.iter().zip(&b).rposition(|(x, y)| x != y);
            assert_eq!(first_difference(&a, &b), first);
            assert_eq!(first_difference_scalar(&a, &b), first);
            assert_eq!(last_difference(&a, &b), last);
            assert_eq!(last_difference_scalar(&a, &b), last);
        }
    }

    #[test]
    fn none_crosses_the_abi_and_back() {
        assert_eq!(from_abi(to_abi(None)), None);
        assert_eq!(from_abi(to_abi(Some(5))), Some(5));
    }
}
