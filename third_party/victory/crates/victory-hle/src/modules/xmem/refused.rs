//! (lowmem #463) A reservation of the title's at an address of our choice
//! that Windows refused, said with the room left in its window: the size,
//! flags, error, and the largest free run of addresses there. Others saw the
//! title's 6.5 GB heap refused this way (os error 8, then a stop at
//! +0x1e6c284) on PCs whose window was taken; ours is [4 GiB, 2^40), so this
//! only names a refusal if one comes.

use std::ffi::c_void;

use windows_sys::Win32::System::Memory::{MEM_FREE, MEMORY_BASIC_INFORMATION, VirtualQueryEx};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Says the refusal of `size` bytes in [`lowest`, `highest`].
pub(super) fn said(size: usize, kind: u32, flags: u64, lowest: usize, highest: usize) {
    let error = std::io::Error::last_os_error();
    let (largest, runs) = largest_free(lowest, highest);
    tracing::warn!(
        size,
        kind = format_args!("{kind:#x}"),
        flags = format_args!("{flags:#x}"),
        %error,
        largest_free_mb = largest >> 20,
        free_runs = runs,
        window = format_args!("{lowest:#x}..{highest:#x}"),
        "XMemVirtualAlloc refused in the title's window"
    );
}

/// The largest free run of addresses in [`lowest`, `highest`] and how many
/// free runs there are.
fn largest_free(lowest: usize, highest: usize) -> (usize, usize) {
    let (mut at, mut largest, mut runs) = (lowest, 0usize, 0usize);
    while at < highest {
        // SAFETY: plain data, filled by the call.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `info` is an out-parameter of the size passed.
        let n = unsafe {
            VirtualQueryEx(
                GetCurrentProcess(),
                at as *const c_void,
                &mut info,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if n == 0 || info.RegionSize == 0 {
            break;
        }
        let end = (info.BaseAddress as usize)
            .saturating_add(info.RegionSize)
            .min(highest);
        if info.State == MEM_FREE {
            runs += 1;
            largest = largest.max(end - at);
        }
        at = end;
    }
    (largest, runs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_free_window_is_one_run_and_a_reservation_splits_it() {
        use windows_sys::Win32::System::Memory::{
            MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, VirtualAlloc, VirtualFree,
        };
        const MIB: usize = 1 << 20;
        // SAFETY: a fresh reservation of address space, given back below.
        let at = unsafe { VirtualAlloc(std::ptr::null(), 64 * MIB, MEM_RESERVE, PAGE_NOACCESS) }
            as usize;
        assert_ne!(at, 0);
        let (largest, runs) = largest_free(at, at + 64 * MIB);
        assert_eq!((largest, runs), (0, 0), "all of it reserved");
        // SAFETY: our reservation, nothing in it.
        assert_ne!(unsafe { VirtualFree(at as *mut c_void, 0, MEM_RELEASE) }, 0);
        let (largest, runs) = largest_free(at, at + 64 * MIB);
        assert!(runs >= 1 && largest == 64 * MIB, "{largest} {runs}");
    }
}
