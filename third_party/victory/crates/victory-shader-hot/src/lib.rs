//! (hotswap #457) The shader translator as a DLL a running title loads anew: victory-gpu's
//! `hot_code` (`VICTORY_HOT_CODE=1`, `VICTORY_HOT_CODE_DLL=<this DLL>`) copies it aside, loads the
//! copy (never unloaded) and translates the next variant of each pipeline through it. The C ABI
//! is `victory_shader::emit::hot_abi`'s; these are its exports, nothing else.
//!
//! Build: `cargo build --profile hot-dll -p victory-shader-hot` (target/hot-dll/, about 5 s after
//! a translator edit), or `--release` for optimised translation (30-40 s).

use victory_shader::emit::hot_abi::{self, Out};

/// # Safety
/// `ptr` names `len` readable bytes (or `len` is 0).
unsafe fn bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if ptr.is_null() || len == 0 {
        return &[];
    }
    // SAFETY: the caller's.
    unsafe { std::slice::from_raw_parts(ptr, len) }
}

/// # Safety
/// `out` is writable (or null).
unsafe fn put(out: *mut Out, (code, bytes): (i32, Vec<u8>)) -> i32 {
    // SAFETY: the caller's.
    if let Some(out) = unsafe { out.as_mut() } {
        *out = Out::from_vec(bytes);
    }
    code
}

fn caught(f: impl FnOnce() -> (i32, Vec<u8>)) -> (i32, Vec<u8>) {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or_else(|_| (1, b"hot translator: the translation panicked".to_vec()))
}

#[unsafe(no_mangle)]
pub extern "C" fn victory_hot_abi() -> u32 {
    hot_abi::ABI
}

/// # Safety
/// `options` names `options_len` bytes; `out` is writable; free it with [`victory_hot_free`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn victory_hot_fingerprint(options: *const u8, options_len: usize, out: *mut Out) -> i32 {
    // SAFETY: the caller's.
    let options = unsafe { bytes(options, options_len) };
    // SAFETY: the caller's.
    unsafe { put(out, caught(|| hot_abi::export_fingerprint(options))) }
}

/// # Safety
/// `container` and `options` name that many bytes; `out` is writable; free it with
/// [`victory_hot_free`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn victory_hot_translate(
    container: *const u8,
    container_len: usize,
    options: *const u8,
    options_len: usize,
    out: *mut Out,
) -> i32 {
    // SAFETY: the caller's.
    let (container, options) = unsafe { (bytes(container, container_len), bytes(options, options_len)) };
    // SAFETY: the caller's.
    unsafe { put(out, caught(|| hot_abi::export_translate(container, options))) }
}

/// # Safety
/// `out` was filled by an export of this DLL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn victory_hot_free(out: *mut Out) {
    // SAFETY: the caller's.
    unsafe { hot_abi::free(out) }
}
