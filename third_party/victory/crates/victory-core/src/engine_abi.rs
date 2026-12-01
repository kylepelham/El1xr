//! (quickresume #533, P1b step c) What an engine DLL takes from the shell that loaded it: the
//! shell exe exports `victory_shell_abi` ([`EXPORT`]), an `extern "C" fn() -> *const ShellAbi`.
//! An engine finds it on its own the first time it needs it ([`shell`]), so nothing has to run
//! before the engine's first allocation:
//!
//! - [`ShellAlloc`]: the engine's `#[global_allocator]`; every block comes from the shell's heap,
//!   so a block can outlive the engine copy that made it (a reload) and be freed by the next;
//! - the shell's settings store ([`crate::settings::shell`]);
//! - the shell's log sink ([`write_log`]): the engine formats its tracing events and the shell
//!   writes them.
//!
//! In the shell itself, and in any image that is the process's executable (one-exe builds,
//! tests), [`shell`] is `None` and everything here is as before.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

/// The shell exe's export.
pub const EXPORT: &str = "victory_shell_abi";

#[repr(C)]
pub struct ShellAbi {
    pub version: u32,
    pub settings: &'static crate::settings::shell::SettingsAbi,
    /// Writes formatted log text (UTF-8) to the shell's sink.
    pub write_log: extern "C" fn(text: *const u8, len: usize),
    pub alloc: unsafe extern "C" fn(size: usize, align: usize) -> *mut u8,
    pub alloc_zeroed: unsafe extern "C" fn(size: usize, align: usize) -> *mut u8,
    pub dealloc: unsafe extern "C" fn(at: *mut u8, size: usize, align: usize),
    pub realloc:
        unsafe extern "C" fn(at: *mut u8, size: usize, align: usize, new: usize) -> *mut u8,
}

pub const VERSION: u32 = 1;

/// The table a shell exports: this copy's settings, stderr, and the global allocator of the
/// image this copy is linked into (the shell's).
pub static SHELL_SIDE: ShellAbi = ShellAbi {
    version: VERSION,
    settings: &crate::settings::shell::OWN,
    write_log: own_write_log,
    alloc: own_alloc,
    alloc_zeroed: own_alloc_zeroed,
    dealloc: own_dealloc,
    realloc: own_realloc,
};

extern "C" fn own_write_log(text: *const u8, len: usize) {
    use std::io::Write as _;
    // SAFETY: the caller passes `len` bytes.
    let text = unsafe { std::slice::from_raw_parts(text, len) };
    let _ = std::io::stderr().lock().write_all(text);
}

unsafe extern "C" fn own_alloc(size: usize, align: usize) -> *mut u8 {
    // SAFETY: the engine's allocator passes a layout it was given.
    unsafe { std::alloc::alloc(Layout::from_size_align_unchecked(size, align)) }
}

unsafe extern "C" fn own_alloc_zeroed(size: usize, align: usize) -> *mut u8 {
    // SAFETY: as above.
    unsafe { std::alloc::alloc_zeroed(Layout::from_size_align_unchecked(size, align)) }
}

unsafe extern "C" fn own_dealloc(at: *mut u8, size: usize, align: usize) {
    // SAFETY: a block `own_alloc` or `own_realloc` made with this layout.
    unsafe { std::alloc::dealloc(at, Layout::from_size_align_unchecked(size, align)) }
}

unsafe extern "C" fn own_realloc(at: *mut u8, size: usize, align: usize, new: usize) -> *mut u8 {
    // SAFETY: as above.
    unsafe { std::alloc::realloc(at, Layout::from_size_align_unchecked(size, align), new) }
}

/// 0: not looked for; 1: none; else the table's address.
static FOUND: AtomicUsize = AtomicUsize::new(0);

/// The shell's table when this copy is linked into a DLL loaded by a shell exe of the same
/// version. Looked for once; allocates nothing (the allocator asks).
pub fn shell() -> Option<&'static ShellAbi> {
    let mut found = FOUND.load(Ordering::Acquire);
    if found == 0 {
        found = look().map_or(1, |abi| std::ptr::from_ref(abi) as usize);
        FOUND.store(found, Ordering::Release);
    }
    // SAFETY: 1 or the address of a `&'static ShellAbi`.
    (found != 1).then(|| unsafe { &*(found as *const ShellAbi) })
}

#[cfg(windows)]
fn look() -> Option<&'static ShellAbi> {
    use std::ffi::c_void;
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
        fn GetModuleHandleExW(flags: u32, name: *const u16, out: *mut *mut c_void) -> i32;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }
    const FROM_ADDRESS: u32 = 0x4;
    const UNCHANGED_REFCOUNT: u32 = 0x2;
    let mut here = std::ptr::null_mut();
    // SAFETY: plain queries; the export name is NUL-terminated.
    unsafe {
        let exe = GetModuleHandleW(std::ptr::null());
        if GetModuleHandleExW(
            FROM_ADDRESS | UNCHANGED_REFCOUNT,
            look as *const () as *const u16,
            &mut here,
        ) == 0
            || here == exe
        {
            return None;
        }
        let export = GetProcAddress(exe, c"victory_shell_abi".as_ptr().cast());
        if export.is_null() {
            return None;
        }
        let get: extern "C" fn() -> *const ShellAbi = std::mem::transmute(export);
        get().as_ref().filter(|abi| abi.version == VERSION)
    }
}

#[cfg(not(windows))]
fn look() -> Option<&'static ShellAbi> {
    None
}

/// Writes formatted log text to the shell's sink, or to stderr without a shell.
pub fn write_log(text: &[u8]) {
    match shell() {
        Some(shell) => (shell.write_log)(text.as_ptr(), text.len()),
        None => own_write_log(text.as_ptr(), text.len()),
    }
}

/// An engine's global allocator: the shell's heap when there is a shell, else the system's.
pub struct ShellAlloc;

// SAFETY: every call goes unchanged to one allocator, the same for the whole process (found
// once, before the first block).
unsafe impl GlobalAlloc for ShellAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        match shell() {
            // SAFETY: the caller's contract, passed on.
            Some(s) => unsafe { (s.alloc)(layout.size(), layout.align()) },
            // SAFETY: as above.
            None => unsafe { System.alloc(layout) },
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        match shell() {
            // SAFETY: as above.
            Some(s) => unsafe { (s.alloc_zeroed)(layout.size(), layout.align()) },
            // SAFETY: as above.
            None => unsafe { System.alloc_zeroed(layout) },
        }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        match shell() {
            // SAFETY: as above.
            Some(s) => unsafe { (s.dealloc)(at, layout.size(), layout.align()) },
            // SAFETY: as above.
            None => unsafe { System.dealloc(at, layout) },
        }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        match shell() {
            // SAFETY: as above.
            Some(s) => unsafe { (s.realloc)(at, layout.size(), layout.align(), new) },
            // SAFETY: as above.
            None => unsafe { System.realloc(at, layout, new) },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_executable_itself_has_no_shell() {
        assert!(shell().is_none());
    }

    #[test]
    fn without_a_shell_blocks_come_from_the_system() {
        let layout = Layout::from_size_align(100, 64).unwrap();
        // SAFETY: a valid layout; the block is written, grown and freed with it.
        unsafe {
            let at = ShellAlloc.alloc_zeroed(layout);
            assert!(!at.is_null() && at as usize % 64 == 0);
            assert_eq!(*at.add(99), 0);
            let at = ShellAlloc.realloc(at, layout, 300);
            ShellAlloc.dealloc(at, Layout::from_size_align(300, 64).unwrap());
        }
    }

    #[test]
    fn the_shell_side_allocates_through_its_own_global_allocator() {
        // SAFETY: a valid layout, freed with it.
        unsafe {
            let at = (SHELL_SIDE.alloc)(48, 16);
            assert!(!at.is_null() && at as usize % 16 == 0);
            let at = (SHELL_SIDE.realloc)(at, 48, 16, 96);
            (SHELL_SIDE.dealloc)(at, 96, 16);
        }
    }
}
