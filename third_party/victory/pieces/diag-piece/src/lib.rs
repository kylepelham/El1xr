//! The diagnostics piece: the text of the `quickresume piece:` line. Change [`TEXT`], rebuild
//! only this crate, copy the DLL over the loaded path, and a running game shows the new text.

/// What the line says; the reload proof edits it.
const TEXT: &str = "text A";

/// Writes the line into `out` (at most `cap` bytes); its length.
///
/// # Safety
/// `out` has room for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quickresume_piece_line(
    presents: u64,
    loads: u32,
    unix_ms: u64,
    out: *mut u8,
    cap: usize,
) -> usize {
    let line = format!("{TEXT}; presents {presents}; copy {loads}; at {unix_ms} ms");
    let n = line.len().min(cap);
    // SAFETY: the caller's buffer holds `cap` bytes.
    unsafe { std::ptr::copy_nonoverlapping(line.as_ptr(), out, n) };
    n
}
