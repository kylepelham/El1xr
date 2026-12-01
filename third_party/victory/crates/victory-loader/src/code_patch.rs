//! (auditfix #506) One lock for every change of the title's code. Each patcher makes its
//! bytes writable, writes them and puts the page's protection back; two at once on one page
//! (a live `SIM_TARGET_FPS` change beside a frame-rate or resolution re-patch) could put back
//! "read and run only" while the other still writes (an access violation), or leave the page
//! writable for good.

use std::sync::{Mutex, MutexGuard};

static PATCHING: Mutex<()> = Mutex::new(());

/// Held while the title's code is made writable, written and put back.
pub(crate) fn lock() -> MutexGuard<'static, ()> {
    PATCHING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Makes `len` bytes at `at` writable, runs `write`, puts the protection back and flushes
/// the instruction cache, all under [`lock`]; false (nothing written) if Windows would not
/// make them writable.
///
/// # Safety
/// `at..at + len` is mapped; `write` writes only there.
#[cfg(windows)]
pub(crate) unsafe fn with_writable(at: usize, len: usize, write: impl FnOnce()) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let _held = lock();
    let mut old = 0;
    // SAFETY: the caller's promise.
    unsafe {
        if VirtualProtect(at as *const _, len, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return false;
        }
        write();
        VirtualProtect(at as *const _, len, old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, len);
    }
    true
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{
        MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ, VirtualAlloc, VirtualFree,
        VirtualProtect, VirtualQuery,
    };

    /// Two threads patching bytes of one page never write it after the other put its
    /// protection back, and the page ends as it began.
    #[test]
    fn patches_on_one_page_take_turns() {
        // SAFETY: fresh memory of our own.
        unsafe {
            let page = VirtualAlloc(std::ptr::null(), 0x1000, MEM_COMMIT | MEM_RESERVE, 0x40) as usize;
            assert_ne!(page, 0);
            let mut old = 0;
            VirtualProtect(page as *const _, 0x1000, PAGE_EXECUTE_READ, &mut old);
            let threads: Vec<_> = (0..4usize)
                .map(|t| {
                    std::thread::spawn(move || {
                        for i in 0..2000u32 {
                            let at = page + 0x100 + t * 8;
                            assert!(with_writable(at, 8, || {
                                std::hint::spin_loop();
                                (at as *mut u32).write_volatile(i);
                            }));
                        }
                    })
                })
                .collect();
            for t in threads {
                t.join().expect("a write hit a page put back to read-only");
            }
            let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            VirtualQuery(page as *const _, &mut info, std::mem::size_of::<MEMORY_BASIC_INFORMATION>());
            assert_eq!(info.Protect, PAGE_EXECUTE_READ);
            assert_eq!(((page + 0x100) as *const u32).read(), 1999);
            VirtualFree(page as *mut _, 0, MEM_RELEASE);
        }
    }
}
