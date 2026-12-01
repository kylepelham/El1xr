//! A stand-in engine piece: formats a counter line the way the build it came from says.

const VERSION: &str = match option_env!("ENGINE_PIECE_VERSION") {
    Some(v) => v,
    None => "0",
};

/// Writes `piece v<VERSION>: <value>` into `out` (at most `cap` bytes); its length.
///
/// # Safety
/// `out` has room for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn engine_piece_format(value: u64, out: *mut u8, cap: usize) -> usize {
    let line = format!("piece v{VERSION}: {value}");
    let n = line.len().min(cap);
    // SAFETY: the caller's buffer holds `cap` bytes.
    unsafe { std::ptr::copy_nonoverlapping(line.as_ptr(), out, n) };
    n
}
