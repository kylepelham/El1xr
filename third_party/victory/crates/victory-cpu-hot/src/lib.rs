//! (quickresume #533) `victory_cpu_hot.dll`: the kernels of `victory-cpu-kernels` behind their C
//! ABI, for a running title to load anew (`VICTORY_HOT_CPU=1`, `VICTORY_HOT_CPU_DLL=<this DLL>`).
//! Build: `cargo build --profile hot-cpu -p victory-cpu-hot` (target/hot-cpu/victory_cpu_hot.dll).
//!
//! To try a change live, edit a kernel in `victory-cpu-kernels` (or here) and rebuild this crate
//! only; the game takes the DLL at its next call. [`LABEL`] names the build in the game's log.

use victory_cpu_kernels as k;

/// Named in the game's `hot cpu:` lines; change it with the code to tell builds apart.
const LABEL: &str = "kernels";

#[unsafe(no_mangle)]
pub extern "C" fn victory_cpu_abi() -> u32 {
    k::ABI
}

/// # Safety
/// `out` holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn victory_cpu_label(out: *mut u8, cap: usize) -> usize {
    let n = LABEL.len().min(cap);
    // SAFETY: the caller's buffer holds `cap` bytes.
    unsafe { std::ptr::copy_nonoverlapping(LABEL.as_ptr(), out, n) };
    n
}

/// # Safety
/// `a` and `b` hold `len` bytes each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn victory_cpu_first_difference(a: *const u8, b: *const u8, len: usize) -> usize {
    // SAFETY: the caller's contract.
    let (a, b) = unsafe { (std::slice::from_raw_parts(a, len), std::slice::from_raw_parts(b, len)) };
    k::to_abi(k::first_difference(a, b))
}

/// # Safety
/// `a` and `b` hold `len` bytes each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn victory_cpu_last_difference(a: *const u8, b: *const u8, len: usize) -> usize {
    // SAFETY: the caller's contract.
    let (a, b) = unsafe { (std::slice::from_raw_parts(a, len), std::slice::from_raw_parts(b, len)) };
    k::to_abi(k::last_difference(a, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The exports answer what the built-in kernels answer (the game's built-in path calls
    /// `victory_cpu_kernels` directly).
    #[test]
    fn the_exports_answer_as_the_built_in_kernels() {
        for len in [0usize, 5, 32, 77, 1000] {
            let a: Vec<u8> = (0..len).map(|i| i as u8).collect();
            for at in [None, Some(0), Some(len / 2), Some(len.saturating_sub(1))] {
                let mut b = a.clone();
                if let Some(at) = at.filter(|&at| at < len) {
                    b[at] ^= 0xff;
                }
                // SAFETY: both hold `len` bytes.
                let (f, l) = unsafe {
                    (
                        victory_cpu_first_difference(a.as_ptr(), b.as_ptr(), len),
                        victory_cpu_last_difference(a.as_ptr(), b.as_ptr(), len),
                    )
                };
                assert_eq!(k::from_abi(f), k::first_difference(&a, &b));
                assert_eq!(k::from_abi(l), k::last_difference(&a, &b));
            }
        }
        assert_eq!(victory_cpu_abi(), k::ABI);
        let mut out = [0u8; 32];
        // SAFETY: `out` holds 32 bytes.
        let n = unsafe { victory_cpu_label(out.as_mut_ptr(), out.len()) };
        assert_eq!(&out[..n], LABEL.as_bytes());
    }
}
