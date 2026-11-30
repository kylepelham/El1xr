//! (lowmem #463) A Rust allocation the heap refused, said with the code
//! that asked for it. The standard library's handler prints only
//! `memory allocation of N bytes failed` and ends the process, with no
//! backtrace even with `RUST_BACKTRACE=1`; a 31 GB PC's log ended so with
//! 711,260,526 bytes and nothing naming the caller.
//!
//! The binary's allocator calls [`report_alloc_failure`] when its heap
//! returns null. The report goes to stderr (the game log) before the
//! standard handler's line: the size, free memory and commit, and the
//! caller's return addresses as `module+offset` (read with the build's
//! PDB). It is written from a buffer on the stack, so it needs no heap
//! itself. For a request of at least [`NAMED_FROM`] bytes (the heap still
//! has small blocks then), a symbolised backtrace follows, and both go to
//! the crash log.
//! A failure that the caller handles (`try_reserve`) is reported too: the
//! process then goes on.

use std::cell::Cell;
use std::fmt::Write as _;
use std::io::Write as _;
use std::sync::atomic::{AtomicU32, Ordering};

use windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

/// Reports made, at most [`MOST`] (a process short of memory may refuse
/// many in a row).
static REPORTS: AtomicU32 = AtomicU32::new(0);
const MOST: u32 = 4;
/// Requests of at least this many bytes also get a symbolised backtrace
/// and a crash log entry, which allocate.
pub const NAMED_FROM: usize = 1 << 20;
const FRAMES: usize = 48;

thread_local! {
    /// This thread is reporting: an allocation the report makes that fails
    /// is not reported again.
    static IN: Cell<bool> = const { Cell::new(false) };
}

/// Text written into a fixed buffer; what does not fit is cut.
struct Stack<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Stack<N> {
    const fn new() -> Self {
        Stack {
            bytes: [0; N],
            len: 0,
        }
    }

    fn text(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

impl<const N: usize> std::fmt::Write for Stack<N> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let n = s.len().min(N - self.len);
        self.bytes[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

/// The heap refused `size` bytes (aligned to `align`). Called by the
/// binary's global allocator; never allocates for requests under
/// [`NAMED_FROM`].
pub fn report_alloc_failure(size: usize, align: usize) {
    if IN.with(Cell::get) || REPORTS.fetch_add(1, Ordering::Relaxed) >= MOST {
        return;
    }
    IN.with(|i| i.set(true));
    let mut frames = [std::ptr::null_mut(); FRAMES];
    // SAFETY: the buffer holds FRAMES entries.
    let n = unsafe {
        RtlCaptureStackBackTrace(1, FRAMES as u32, frames.as_mut_ptr(), std::ptr::null_mut())
    };
    let mut out = Stack::<8192>::new();
    let _ = write!(
        out,
        "VIctory: memory allocation of {size} bytes (align {align}) failed on thread {}",
        // SAFETY: a plain query.
        unsafe { GetCurrentThreadId() }
    );
    write_memory(&mut out);
    let _ = writeln!(out, "; called from:");
    for &frame in &frames[..usize::from(n)] {
        let _ = write!(out, "  ");
        write_module_offset(&mut out, frame as usize);
        let _ = writeln!(out);
    }
    let _ = std::io::stderr().write_all(out.text());
    if size >= NAMED_FROM {
        let trace = std::backtrace::Backtrace::force_capture();
        let named = format!("VIctory: the failed allocation's backtrace:\n{trace}\n");
        let _ = std::io::stderr().write_all(named.as_bytes());
        crate::crash::append_to_log(&format!("{}{named}", String::from_utf8_lossy(out.text())));
    }
    IN.with(|i| i.set(false));
}

/// `; PC free N MB of M, commit free N MB of M`.
fn write_memory(out: &mut impl std::fmt::Write) {
    // SAFETY: zeroed is a valid MEMORYSTATUSEX; its length is set.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a structure of ours with its length set.
    if unsafe { GlobalMemoryStatusEx(&mut status) } != 0 {
        let _ = write!(
            out,
            "; PC free {} MB of {} MB, commit free {} MB of {} MB",
            status.ullAvailPhys >> 20,
            status.ullTotalPhys >> 20,
            status.ullAvailPageFile >> 20,
            status.ullTotalPageFile >> 20
        );
    }
}

/// `module+0xoffset` of `address`, or the bare address.
fn write_module_offset(out: &mut impl std::fmt::Write, address: usize) {
    let mut module = std::ptr::null_mut();
    // SAFETY: looks up the module containing `address`; no reference taken.
    let found = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            address as *const u16,
            &mut module,
        )
    };
    if found == 0 {
        let _ = write!(out, "{address:#x}");
        return;
    }
    let mut path = [0u16; 260];
    // SAFETY: `module` is a loaded module; the buffer length is passed.
    let len = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) } as usize;
    let path = &path[..len.min(path.len())];
    let name_at = path
        .iter()
        .rposition(|&c| c == u16::from(b'\\'))
        .map_or(0, |i| i + 1);
    for c in char::decode_utf16(path[name_at..].iter().copied()) {
        let _ = out.write_char(c.unwrap_or('?'));
    }
    let _ = write!(out, "+{:#x}", address - module as usize);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stack_text_is_cut_to_its_buffer() {
        let mut s = Stack::<8>::new();
        let _ = write!(s, "0123456789");
        assert_eq!(s.text(), b"01234567");
    }

    #[test]
    fn our_code_is_named_by_module_and_offset() {
        let mut s = Stack::<512>::new();
        write_module_offset(
            &mut s,
            our_code_is_named_by_module_and_offset as *const () as usize,
        );
        let text = std::str::from_utf8(s.text()).unwrap();
        assert!(
            text.starts_with("victory_loader-") && text.contains(".exe+0x"),
            "{text}"
        );
        let mut s = Stack::<64>::new();
        write_module_offset(&mut s, 0x10);
        assert_eq!(s.text(), b"0x10");
    }

    #[test]
    fn the_memory_part_names_free_memory_and_commit() {
        let mut s = Stack::<512>::new();
        write_memory(&mut s);
        let text = std::str::from_utf8(s.text()).unwrap();
        assert!(
            text.starts_with("; PC free ") && text.contains("commit free"),
            "{text}"
        );
    }
}
