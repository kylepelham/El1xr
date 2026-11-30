//! Overrides of shared Windows APIs whose console meaning differs.
//!
//! Only the differences live here; everything else passes through to the
//! host (see `HostPolicy`).
#![allow(non_snake_case)]
// Title code calls these through its import table, passing pointers the real
// API would trust.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::{CStr, c_void};

use crate::{HleModule, HostPolicy, hle_export, registry, runtime};

/// `GetModuleHandleW(NULL)` must return the title's image, not our exe;
/// title images and our console modules are found by name.
pub extern "system" fn GetModuleHandleW(name: *const u16) -> *mut c_void {
    if name.is_null() {
        return runtime::main_image().unwrap_or(0) as *mut c_void;
    }
    find_module(&wide(name), false).unwrap_or_else(|| host::get_module_handle_w(name))
}

/// See [`GetModuleHandleW`].
pub extern "system" fn GetModuleHandleA(name: *const u8) -> *mut c_void {
    if name.is_null() {
        return runtime::main_image().unwrap_or(0) as *mut c_void;
    }
    find_module(&narrow(name), false).unwrap_or_else(|| host::get_module_handle_a(name))
}

/// A NUL-terminated string from the title.
fn narrow(text: *const u8) -> String {
    // SAFETY: the title passes a NUL-terminated string.
    unsafe { CStr::from_ptr(text.cast()) }
        .to_string_lossy()
        .into_owned()
}

/// See [`narrow`].
fn wide(text: *const u16) -> String {
    // SAFETY: the title passes a NUL-terminated string.
    unsafe {
        let len = (0..).take_while(|&i| *text.add(i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(text, len))
    }
}

/// A title image's path is its original file, not our cache copy;
/// `NULL` means the title's exe.
pub extern "system" fn GetModuleFileNameW(module: *mut c_void, out: *mut u16, size: u32) -> u32 {
    let Some(path) = title_path(module) else {
        return host::get_module_file_name_w(module, out, size);
    };
    let wide: Vec<u16> = path.encode_utf16().collect();
    // SAFETY: the title passes a buffer of `size` characters (or null).
    copy_truncated(&wide, unsafe { title_buffer(out, size) })
}

/// See [`GetModuleFileNameW`].
pub extern "system" fn GetModuleFileNameA(module: *mut c_void, out: *mut u8, size: u32) -> u32 {
    let Some(path) = title_path(module) else {
        return host::get_module_file_name_a(module, out, size);
    };
    // SAFETY: the title passes a buffer of `size` bytes (or null).
    copy_truncated(path.as_bytes(), unsafe { title_buffer(out, size) })
}

/// The title's buffer of `size` elements; empty for a null one (#506), so the call fails
/// with `ERROR_INSUFFICIENT_BUFFER` instead of writing through null.
///
/// # Safety
/// A non-null `out` points to `size` writable elements.
unsafe fn title_buffer<'a, T>(out: *mut T, size: u32) -> &'a mut [T] {
    if out.is_null() {
        return &mut [];
    }
    // SAFETY: as the caller promises.
    unsafe { std::slice::from_raw_parts_mut(out, size as usize) }
}

fn title_path(module: *mut c_void) -> Option<String> {
    let base = if module.is_null() {
        runtime::main_image()?
    } else {
        module as usize
    };
    Some(runtime::image_path(base)?.to_string_lossy().into_owned())
}

/// `GetModuleFileName`'s contract: copy with a NUL; if it does not fit,
/// truncate to the buffer, report `ERROR_INSUFFICIENT_BUFFER` and return
/// the buffer size.
fn copy_truncated<T: Copy + Default>(text: &[T], out: &mut [T]) -> u32 {
    copy_truncated_as(text, out, name_clears_error())
}

/// `VICTORY_MODULE_NAME_CLEARS_ERROR=1`: a title image's name that fits clears the last
/// error, as the host's `GetModuleFileName` does (titles tell a truncated name from a whole
/// one by it, after a buffer they grew until the call fit). Off: a whole name leaves the
/// last error as it was, as before.
///
/// Source: trustno1-coder/VIctory-NVIDIA PR #252 (`b998af5`, Maraco91; from DexNom/VIctory
/// `3c7d845b`), GPL-3.0.
fn name_clears_error() -> bool {
    static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_MODULE_NAME_CLEARS_ERROR");
    ON.get_bool()
}

/// [`copy_truncated`]; with `clear`, a name that fits sets the last error to 0.
fn copy_truncated_as<T: Copy + Default>(text: &[T], out: &mut [T], clear: bool) -> u32 {
    let Some(room) = out.len().checked_sub(1) else {
        host::set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    };
    let n = text.len().min(room);
    out[..n].copy_from_slice(&text[..n]);
    out[n] = T::default();
    if n < text.len() {
        host::set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return out.len() as u32;
    }
    if clear {
        host::set_last_error(ERROR_SUCCESS);
    }
    n as u32
}

const ERROR_SUCCESS: u32 = 0;

const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

/// Console-only DLLs we implement load as a pseudo handle (titles load
/// `xgameruntime.dll` this way), the title's DLLs as the images we map
/// (on first use if nothing imports them); anything else loads on the host.
pub extern "system" fn LoadLibraryExA(
    name: *const u8,
    file: *mut c_void,
    flags: u32,
) -> *mut c_void {
    if !name.is_null()
        && let Some(handle) = find_module(&narrow(name), runs_code(flags))
    {
        return handle;
    }
    host::load_library_ex_a(name, file, flags)
}

/// See [`LoadLibraryExA`].
pub extern "system" fn LoadLibraryExW(
    name: *const u16,
    file: *mut c_void,
    flags: u32,
) -> *mut c_void {
    if !name.is_null()
        && let Some(handle) = find_module(&wide(name), runs_code(flags))
    {
        return handle;
    }
    host::load_library_ex_w(name, file, flags)
}

/// False for loads as data or resources (`DONT_RESOLVE_DLL_REFERENCES`,
/// `LOAD_LIBRARY_AS_DATAFILE(_EXCLUSIVE)`, `AS_IMAGE_RESOURCE`): those run
/// no code, so a title DLL we have not mapped can go to the host.
fn runs_code(flags: u32) -> bool {
    flags & (0x1 | 0x2 | 0x20 | 0x40) == 0
}

pub extern "system" fn LoadLibraryA(name: *const u8) -> *mut c_void {
    LoadLibraryExA(name, std::ptr::null_mut(), 0)
}

pub extern "system" fn LoadLibraryW(name: *const u16) -> *mut c_void {
    LoadLibraryExW(name, std::ptr::null_mut(), 0)
}

/// Looks up our implementations behind a pseudo handle; real modules go to
/// the host.
pub extern "system" fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void {
    // `NULL` is the process's exe, which for the title is its own image.
    let module = if module.is_null() {
        runtime::main_image().unwrap_or(0) as *mut c_void
    } else {
        module
    };
    let Some(m) = registry().iter().find(|m| handle(m) == module) else {
        if !module.is_null() && runtime::image_path(module as usize).is_some() {
            return title_image_proc(module as usize, name);
        }
        return host_override(module, name).unwrap_or_else(|| host::get_proc_address(module, name));
    };
    // Values below 0x10000 are ordinals; we export by name only.
    if (name as usize) < 0x1_0000 {
        tracing::warn!(
            module = m.name,
            ordinal = name as usize,
            "GetProcAddress by ordinal"
        );
        return std::ptr::null_mut();
    }
    // SAFETY: not an ordinal, so the title passes a NUL-terminated name.
    let name = unsafe { CStr::from_ptr(name.cast()) }.to_string_lossy();
    match m.exports.iter().find(|e| e.name == name) {
        Some(e) => victory_loader::doors::door(e.address) as *mut c_void,
        None => {
            tracing::warn!(module = m.name, %name, "GetProcAddress: not implemented");
            std::ptr::null_mut()
        }
    }
}

/// (auditfix #506) `GetProcAddress` on a title image: the host's answer, or with
/// `VICTORY_TITLE_GETPROC=1` the image's own export when the host has none.
fn title_image_proc(base: usize, name: *const u8) -> *mut c_void {
    use super::title_exports::{Wanted, find, missed, on};
    let host = host::get_proc_address(base as *mut c_void, name);
    if !host.is_null() {
        return host;
    }
    let wanted = if (name as usize) < 0x1_0000 {
        Wanted::Ordinal(name as u16)
    } else {
        // SAFETY: not an ordinal, so the title passes a NUL-terminated name.
        Wanted::Name(unsafe { CStr::from_ptr(name.cast()) }.to_bytes())
    };
    // SAFETY: `base` is a title image the loader mapped.
    let own = unsafe { find(base, wanted) };
    missed(base, wanted, own.is_some());
    match own {
        Some(at) if on() => at as *mut c_void,
        _ => std::ptr::null_mut(),
    }
}

/// What a host module's `name` (or ordinal) is bound to at import binding
/// when we override it: a title that looks a function up by name must not
/// get past our overrides (the network guard, path rewriting).
fn host_override(module: *mut c_void, name: *const u8) -> Option<*mut c_void> {
    if module.is_null() || runtime::image_path(module as usize).is_some() {
        return None;
    }
    let symbol = if (name as usize) < 0x1_0000 {
        format!("#{}", name as usize)
    } else {
        narrow(name)
    };
    let mut path = [0u16; 260];
    let len = host::get_module_file_name_w(module, path.as_mut_ptr(), path.len() as u32) as usize;
    let path = String::from_utf16_lossy(&path[..len.min(path.len())]);
    let file = path.rsplit('\\').next()?;
    crate::registry::lookup(file, &symbol)
        .map(|address| victory_loader::doors::door(address) as *mut c_void)
}

/// Our pseudo modules and the title's images stay loaded: `LoadLibrary`
/// took no reference on them, so the host's count must not drop.
pub extern "system" fn FreeLibrary(module: *mut c_void) -> i32 {
    if registry().iter().any(|m| handle(m) == module)
        || runtime::image_path(module as usize).is_some()
    {
        return 1;
    }
    host::free_library(module)
}

/// Title images hear of thread starts and ends from us, not from the
/// Windows loader (`victory_loader::disable_thread_calls`).
pub extern "system" fn DisableThreadLibraryCalls(module: *mut c_void) -> i32 {
    host::disable_thread_library_calls(module)
}

/// Title debug output goes to our log (no debugger needs to be attached).
pub extern "system" fn OutputDebugStringA(text: *const u8) {
    if !text.is_null() {
        let text = narrow(text);
        host::note_title_output(text.trim());
        tracing::info!(target: "title", "{}", text.trim_end());
    }
}

/// See [`OutputDebugStringA`].
pub extern "system" fn OutputDebugStringW(text: *const u16) {
    if !text.is_null() {
        let text = wide(text);
        host::note_title_output(text.trim());
        tracing::info!(target: "title", "{}", text.trim_end());
    }
}

/// The line logged when the title ends the process, and the code the host
/// then exits with. A function so the text and the code are tested without
/// ending the test process.
fn title_exit(call: &str, code: u32, from: &str) -> (String, i32) {
    (
        format!("title ended the process: call {call}, code {code}, from {from}"),
        code as i32,
    )
}

/// Puts the line on disk before the process goes: the log writes to the
/// standard error, which is unbuffered, but a flush says so.
fn flush_log() {
    use std::io::Write;
    let _ = std::io::stderr().flush();
}

/// Logs a title-chosen exit and returns the code the host exits with.
fn log_title_exit(call: &str, code: u32, from: &str) -> i32 {
    let (line, code) = title_exit(call, code, from);
    tracing::warn!("{line}");
    flush_log();
    #[cfg(windows)]
    victory_gpu::card_awake::stop();
    code
}

/// The CRT's `exit`, through which the title's entry point returns: logs
/// the code and the caller, then exits on the host.
pub extern "C" fn exit(code: i32) -> ! {
    let from = host::callers();
    host::exit(log_title_exit("exit", code as u32, &from))
}

/// The kernel's `ExitProcess`: logged as [`exit`] is, then the host's own
/// with the title's code (without this export it was bound silently).
/// Not the CRT's `exit`: that runs the exit table on the calling thread
/// while the title's other threads live, where an exit function waiting
/// for a lock the caller or another thread holds hung the process before
/// anything ended it. Windows ends the other threads first and runs no
/// exit table of the program; its loader detaches the DLLs it loaded.
/// shortcut: title images we mapped get no `DLL_PROCESS_DETACH` this way
/// (`victory_loader`'s detach runs from the CRT's exit only): a title that
/// needs its images' detach code at a direct `ExitProcess` would need it
/// called here after the other threads end.
pub extern "system" fn ExitProcess(code: u32) -> ! {
    let from = host::callers();
    log_title_exit("ExitProcess", code, &from);
    host::exit_process(code)
}

/// The CRT's `abort` (also reached from `terminate`): logged like [`exit`],
/// with the CRT's abort code.
pub extern "C" fn abort() -> ! {
    let from = host::callers();
    log_title_exit("abort", 3, &from);
    host::abort()
}

/// The CRT's `terminate` and the STL's invalid-argument exit: logged, then
/// the host's `abort`.
pub extern "C" fn terminate() -> ! {
    let from = host::callers();
    log_title_exit("terminate", 3, &from);
    host::abort()
}

/// See [`terminate`].
pub extern "C" fn _invalid_parameter_noinfo_noreturn() -> ! {
    let from = host::callers();
    log_title_exit("_invalid_parameter_noinfo_noreturn", 3, &from);
    host::abort()
}

/// The title's unhandled-exception filter. Ours stands in front of it and
/// reports the crash first; the title still gets its own back.
static TITLE_FILTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub extern "system" fn SetUnhandledExceptionFilter(filter: usize) -> usize {
    host::set_unhandled_exception_filter(report_unhandled);
    TITLE_FILTER.swap(filter, std::sync::atomic::Ordering::AcqRel)
}

extern "system" fn report_unhandled(info: *const c_void) -> i32 {
    host::report_unhandled(info);
    match TITLE_FILTER.load(std::sync::atomic::Ordering::Acquire) {
        0 => 0, // EXCEPTION_CONTINUE_SEARCH
        filter => {
            type Filter = extern "system" fn(*const c_void) -> i32;
            // SAFETY: the title registered this filter.
            let filter: Filter = unsafe { std::mem::transmute(filter) };
            filter(info)
        }
    }
}

/// See [`exit`]; only the current process is logged.
pub extern "system" fn TerminateProcess(process: *mut c_void, code: u32) -> i32 {
    if process as isize == -1 {
        let from = host::callers();
        log_title_exit("TerminateProcess", code, &from);
    }
    host::terminate_process(process, code)
}

/// The pseudo handle of one of our modules: its address, never a real image.
fn handle(m: &HleModule) -> *mut c_void {
    m as *const HleModule as *mut c_void
}

/// The title's images and our console modules by name; `None` leaves the
/// name to the host, which only DLLs `HostPolicy` passes through get (as at
/// import binding); others fail. With `load`, a title DLL not mapped yet is
/// mapped now.
fn find_module(path: &str, load: bool) -> Option<*mut c_void> {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path);
    // As the Windows loader does, a name without extension means a DLL.
    let file = if file.contains('.') {
        file.to_owned()
    } else {
        format!("{file}.dll")
    };
    // The title's FidelityFX loader, redirected to the PC DLL
    // (`VICTORY_FSR_DLL`), is never mapped from the title's folder.
    #[cfg(windows)]
    if super::fidelityfx::replaces(&file)
        && let Some(m) = registry().iter().find(|m| m.serves(&file))
    {
        if load {
            tracing::info!(dll = file, "redirected to the PC FidelityFX DLL");
        }
        return Some(handle(m));
    }
    // Loads go through the title DLL loader first: it waits for a DLL that
    // another thread is still initialising, as the Windows loader lock does.
    if load {
        match runtime::load_title_dll(&file) {
            Ok(Some(base)) => return Some(base as *mut c_void),
            Ok(None) => {}
            // Not the host: it would load the unpatched DLL from the title's folder.
            Err(error) => {
                tracing::error!(dll = file, %error, "mapping a title DLL failed");
                host::set_last_error(ERROR_MOD_NOT_FOUND);
                return Some(std::ptr::null_mut());
            }
        }
    }
    if let Some(base) = runtime::image_named(&file) {
        return Some(base as *mut c_void);
    }
    // DLLs the host has too are real host modules, whatever `--strict` says.
    let host_dll = HostPolicy::default().allows(&file);
    if !host_dll && let Some(m) = registry().iter().find(|m| m.serves(&file)) {
        if load {
            tracing::info!(dll = file, "loaded as a pseudo module");
        }
        return Some(handle(m));
    }
    if host_dll {
        return None;
    }
    // Any other host DLL (wininet, urlmon, ...) is beyond what we guard, and
    // the console does not have it.
    refuse(&file);
    host::set_last_error(ERROR_MOD_NOT_FOUND);
    Some(std::ptr::null_mut())
}

/// Logs a DLL name the title is refused, once.
fn refuse(file: &str) {
    static REFUSED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let file = file.to_ascii_lowercase();
    let mut refused = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
    if !refused.contains(&file) {
        tracing::warn!(dll = file, "a host DLL outside the host policy: refused");
        refused.push(file);
    }
}

const ERROR_MOD_NOT_FOUND: u32 = 126;

/// Title `VirtualFree`: with `VICTORY_INPLACE_FREE_HOOK=1`, evicts any standing in-place D3D12
/// heap covering the range first so Windows does not fail the free with error 87.
pub extern "system" fn VirtualFree(address: *mut c_void, size: usize, free_type: u32) -> i32 {
    if let Some(done) = super::xmem::low_private_free(address as usize, size, free_type) {
        return done;
    }
    host::virtual_free(address, size, free_type)
}

/// Title `VirtualFreeEx`: same in-place eviction when targeting the current process.
pub extern "system" fn VirtualFreeEx(
    process: *mut c_void,
    address: *mut c_void,
    size: usize,
    free_type: u32,
) -> i32 {
    host::virtual_free_ex(process, address, size, free_type)
}

/// Title `VirtualProtect`: the host's, after `VICTORY_GPU_RO_NO_BACK` forgets the range
/// (`victory_gpu::gpu_ro`).
pub extern "system" fn VirtualProtect(
    address: *const c_void,
    size: usize,
    protect: u32,
    old: *mut u32,
) -> i32 {
    #[cfg(windows)]
    victory_gpu::gpu_ro::title_memory_reprotected(address as usize, size, protect);
    host::virtual_protect(address, size, protect, old)
}

/// Title `VirtualProtectEx`: as `VirtualProtect`, for the current process.
pub extern "system" fn VirtualProtectEx(
    process: *mut c_void,
    address: *const c_void,
    size: usize,
    protect: u32,
    old: *mut u32,
) -> i32 {
    host::virtual_protect_ex(process, address, size, protect, old)
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "kernel",
        dlls: &[
            "kernel32.dll",
            "kernelbase.dll",
            "api-ms-win-core-libraryloader-*",
            "api-ms-win-core-memory-*",
            "api-ms-win-core-processthreads-*",
            "api-ms-win-core-debug-*",
            "api-ms-win-core-errorhandling-*",
            "api-ms-win-crt-runtime-*",
        ],
        exports: vec![
            hle_export!(VirtualFree),
            hle_export!(VirtualFreeEx),
            hle_export!(VirtualProtect),
            hle_export!(VirtualProtectEx),
            hle_export!(GetModuleHandleW),
            hle_export!(GetModuleHandleA),
            hle_export!(GetModuleFileNameW),
            hle_export!(GetModuleFileNameA),
            hle_export!(LoadLibraryExA),
            hle_export!(LoadLibraryExW),
            hle_export!(LoadLibraryA),
            hle_export!(LoadLibraryW),
            hle_export!(GetProcAddress),
            hle_export!(FreeLibrary),
            hle_export!(DisableThreadLibraryCalls),
            hle_export!(OutputDebugStringA),
            hle_export!(OutputDebugStringW),
            hle_export!(exit),
            hle_export!(ExitProcess),
            hle_export!(abort),
            hle_export!(terminate),
            hle_export!(_invalid_parameter_noinfo_noreturn),
            hle_export!(TerminateProcess),
            hle_export!(SetUnhandledExceptionFilter),
        ],
    }
}

/// The return addresses above the caller, as `module+rva`, for logs.
#[cfg(feature = "diagnostics")]
pub(crate) fn callers() -> String {
    host::callers()
}

#[cfg(windows)]
mod host {
    use std::ffi::c_void;

    use windows_sys::Win32::Foundation::{FreeLibrary, SetLastError};
    use windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
    use windows_sys::Win32::System::LibraryLoader::{
        DisableThreadLibraryCalls, GetModuleFileNameA, GetModuleFileNameW, GetModuleHandleA,
        GetModuleHandleW, GetProcAddress, LoadLibraryExA, LoadLibraryExW,
    };
    use windows_sys::Win32::System::Threading::TerminateProcess;

    unsafe extern "C" {
        #[link_name = "exit"]
        fn crt_exit(code: i32) -> !;
        #[link_name = "abort"]
        fn crt_abort() -> !;
    }

    // SAFETY (every function): forwarding the title's own arguments to the
    // host API of the same name.

    pub(super) fn get_module_handle_w(name: *const u16) -> *mut c_void {
        // SAFETY: see above.
        unsafe { GetModuleHandleW(name) }
    }

    pub(super) fn get_module_handle_a(name: *const u8) -> *mut c_void {
        // SAFETY: see above.
        unsafe { GetModuleHandleA(name) }
    }

    pub(super) fn get_module_file_name_w(module: *mut c_void, out: *mut u16, size: u32) -> u32 {
        // SAFETY: see above.
        unsafe { GetModuleFileNameW(module, out, size) }
    }

    pub(super) fn get_module_file_name_a(module: *mut c_void, out: *mut u8, size: u32) -> u32 {
        // SAFETY: see above.
        unsafe { GetModuleFileNameA(module, out, size) }
    }

    pub(super) fn set_last_error(code: u32) {
        // SAFETY: see above.
        unsafe { SetLastError(code) }
    }

    pub(super) fn load_library_ex_a(name: *const u8, file: *mut c_void, flags: u32) -> *mut c_void {
        // SAFETY: see above.
        unsafe { LoadLibraryExA(name, file, flags) }
    }

    pub(super) fn load_library_ex_w(
        name: *const u16,
        file: *mut c_void,
        flags: u32,
    ) -> *mut c_void {
        // SAFETY: see above.
        unsafe { LoadLibraryExW(name, file, flags) }
    }

    pub(super) fn get_proc_address(module: *mut c_void, name: *const u8) -> *mut c_void {
        // SAFETY: see above.
        unsafe { GetProcAddress(module, name) }.map_or(std::ptr::null_mut(), |f| f as *mut c_void)
    }

    pub(super) fn free_library(module: *mut c_void) -> i32 {
        // SAFETY: see above.
        unsafe { FreeLibrary(module) }
    }

    pub(super) fn disable_thread_library_calls(module: *mut c_void) -> i32 {
        match victory_loader::disable_thread_calls(module as usize) {
            Some(done) => i32::from(done),
            // SAFETY: see above.
            None => unsafe { DisableThreadLibraryCalls(module) },
        }
    }

    pub(super) fn exit(code: i32) -> ! {
        // SAFETY: see above.
        unsafe { crt_exit(code) }
    }

    pub(super) fn exit_process(code: u32) -> ! {
        // SAFETY: see above.
        unsafe { windows_sys::Win32::System::Threading::ExitProcess(code) }
    }

    pub(super) fn abort() -> ! {
        // SAFETY: see above.
        unsafe { crt_abort() }
    }

    pub(super) fn virtual_free(address: *mut c_void, size: usize, free_type: u32) -> i32 {
        use windows_sys::Win32::System::Memory::VirtualFree as HostVirtualFree;
        victory_gpu::free_with_eviction(address as usize, size, free_type, || {
            // SAFETY: forwarding the title's own arguments to host VirtualFree.
            unsafe { HostVirtualFree(address, size, free_type) }
        })
    }

    pub(super) fn virtual_free_ex(
        process: *mut c_void,
        address: *mut c_void,
        size: usize,
        free_type: u32,
    ) -> i32 {
        use windows_sys::Win32::System::Memory::VirtualFreeEx as HostVirtualFreeEx;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: forwarding the title's own arguments to host VirtualFreeEx.
        let free = || unsafe { HostVirtualFreeEx(process, address, size, free_type) };
        // SAFETY: pseudo-handle, no side effects.
        if process == unsafe { GetCurrentProcess() } {
            victory_gpu::free_with_eviction(address as usize, size, free_type, free)
        } else {
            free()
        }
    }

    pub(super) fn virtual_protect(address: *const c_void, size: usize, protect: u32, old: *mut u32) -> i32 {
        // SAFETY: forwarding the title's own arguments to host VirtualProtect.
        unsafe { windows_sys::Win32::System::Memory::VirtualProtect(address, size, protect, old) }
    }

    pub(super) fn virtual_protect_ex(
        process: *mut c_void,
        address: *const c_void,
        size: usize,
        protect: u32,
        old: *mut u32,
    ) -> i32 {
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: pseudo-handle, no side effects.
        if process == unsafe { GetCurrentProcess() } {
            victory_gpu::gpu_ro::title_memory_reprotected(address as usize, size, protect);
        }
        // SAFETY: forwarding the title's own arguments to host VirtualProtectEx.
        unsafe { windows_sys::Win32::System::Memory::VirtualProtectEx(process, address, size, protect, old) }
    }

    pub(super) fn terminate_process(process: *mut c_void, code: u32) -> i32 {
        // SAFETY: see above.
        unsafe { TerminateProcess(process, code) }
    }

    pub(super) fn set_unhandled_exception_filter(filter: extern "system" fn(*const c_void) -> i32) {
        // SAFETY: our filter takes the exception pointers as an opaque pointer.
        unsafe {
            windows_sys::Win32::System::Diagnostics::Debug::SetUnhandledExceptionFilter(
                std::mem::transmute::<
                    extern "system" fn(*const c_void) -> i32,
                    windows_sys::Win32::System::Diagnostics::Debug::LPTOP_LEVEL_EXCEPTION_FILTER,
                >(filter),
            )
        };
    }

    pub(super) fn report_unhandled(info: *const c_void) {
        // SAFETY: the system's exception pointers, passed to the filter.
        unsafe { victory_loader::report_unhandled(info.cast()) };
    }

    pub(super) fn note_title_output(line: &str) {
        victory_loader::note_title_output(line);
    }

    /// Our caller's callers, as `module+rva`.
    pub(super) fn callers() -> String {
        let mut frames = [std::ptr::null_mut(); 12];
        // SAFETY: fills at most `frames.len()` return addresses.
        let n = unsafe {
            RtlCaptureStackBackTrace(
                2,
                frames.len() as u32,
                frames.as_mut_ptr(),
                std::ptr::null_mut(),
            )
        };
        let names: Vec<_> = frames[..usize::from(n)]
            .iter()
            .map(|&f| victory_loader::locate(f as usize))
            .collect();
        names.join(" < ")
    }
}

#[cfg(not(windows))]
mod host {
    use std::ffi::c_void;

    pub(super) fn get_module_handle_w(_: *const u16) -> *mut c_void {
        std::ptr::null_mut()
    }

    pub(super) fn get_module_handle_a(_: *const u8) -> *mut c_void {
        std::ptr::null_mut()
    }

    pub(super) fn load_library_ex_a(_: *const u8, _: *mut c_void, _: u32) -> *mut c_void {
        std::ptr::null_mut()
    }

    pub(super) fn get_module_file_name_w(_: *mut c_void, _: *mut u16, _: u32) -> u32 {
        0
    }

    pub(super) fn get_module_file_name_a(_: *mut c_void, _: *mut u8, _: u32) -> u32 {
        0
    }

    pub(super) fn set_last_error(_: u32) {}

    pub(super) fn load_library_ex_w(_: *const u16, _: *mut c_void, _: u32) -> *mut c_void {
        std::ptr::null_mut()
    }

    pub(super) fn get_proc_address(_: *mut c_void, _: *const u8) -> *mut c_void {
        std::ptr::null_mut()
    }

    pub(super) fn free_library(_: *mut c_void) -> i32 {
        0
    }

    pub(super) fn disable_thread_library_calls(_: *mut c_void) -> i32 {
        0
    }

    pub(super) fn exit(code: i32) -> ! {
        std::process::exit(code)
    }

    pub(super) fn exit_process(code: u32) -> ! {
        std::process::exit(code as i32)
    }

    pub(super) fn abort() -> ! {
        std::process::abort()
    }

    pub(super) fn virtual_free(_: *mut c_void, _: usize, _: u32) -> i32 {
        0
    }

    pub(super) fn virtual_free_ex(_: *mut c_void, _: *mut c_void, _: usize, _: u32) -> i32 {
        0
    }

    pub(super) fn virtual_protect(_: *const c_void, _: usize, _: u32, _: *mut u32) -> i32 {
        0
    }

    pub(super) fn virtual_protect_ex(_: *mut c_void, _: *const c_void, _: usize, _: u32, _: *mut u32) -> i32 {
        0
    }

    pub(super) fn terminate_process(_: *mut c_void, code: u32) -> i32 {
        std::process::exit(code as i32)
    }

    pub(super) fn set_unhandled_exception_filter(_: extern "system" fn(*const c_void) -> i32) {}

    pub(super) fn report_unhandled(_: *const c_void) {}

    pub(super) fn note_title_output(_: &str) {}

    pub(super) fn callers() -> String {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (#506) A null buffer with a size is an empty one: nothing is written and the call fails.
    #[test]
    fn a_null_name_buffer_fails_the_call() {
        let out = unsafe { title_buffer::<u16>(std::ptr::null_mut(), 260) };
        assert!(out.is_empty());
        assert_eq!(copy_truncated_as(&[1u16, 2], out, false), 0);
        let mut room = [0u8; 4];
        let out = unsafe { title_buffer(room.as_mut_ptr(), 4) };
        assert_eq!(copy_truncated_as(b"ab", out, false), 2);
        assert_eq!(&room, b"ab\0\0");
    }

    /// A title-chosen exit's line names the call, the code and the caller,
    /// and the code the host exits with. The text is the one the harness
    /// matches, so it is fixed.
    #[test]
    fn a_title_exit_line_names_the_call_code_and_caller() {
        assert_eq!(
            title_exit("exit", 127, "game.exe+0x1234"),
            (
                "title ended the process: call exit, code 127, from game.exe+0x1234".to_owned(),
                127
            )
        );
        // An exit code that arrives as a negative i32 keeps its bits.
        assert_eq!(title_exit("exit", (-1i32) as u32, "").1, -1);
    }

    /// The title's `ExitProcess` ends the process as Windows does: the
    /// CRT's exit table does not run on the calling thread while the
    /// title's other threads live, and the process ends with the title's
    /// code. Through the CRT's `exit` instead, an exit function that wants
    /// a lock the caller holds hung the process before anything else ran
    /// (Sol, integration review). A child process of this test binary
    /// makes that call; the test waits for it at most 30 seconds.
    #[cfg(windows)]
    #[test]
    fn a_title_exit_process_ends_as_windows_does_with_its_code() {
        const CHILD: &str = "VICTORY_TEST_EXIT_PROCESS_CHILD";
        const CODE: u32 = 0x8765_4321;
        if std::env::var_os(CHILD).is_some() {
            static HELD: std::sync::Mutex<()> = std::sync::Mutex::new(());
            extern "C" fn wants_the_lock() {
                drop(HELD.lock());
            }
            unsafe extern "C" {
                fn atexit(f: extern "C" fn()) -> i32;
            }
            let _held = HELD.lock().unwrap();
            // SAFETY: registers a function with the CRT's exit table.
            assert_eq!(unsafe { atexit(wants_the_lock) }, 0);
            // Another thread alive, as the title's are.
            drop(std::thread::spawn(|| {
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            }));
            ExitProcess(CODE);
        }
        let exe = std::env::current_exe().unwrap();
        let mut child = std::process::Command::new(exe)
            .args(["--exact", "modules::kernel::tests::a_title_exit_process_ends_as_windows_does_with_its_code", "--nocapture"])
            .env(CHILD, "1")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let started = std::time::Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if started.elapsed() > std::time::Duration::from_secs(30) {
                let _ = child.kill();
                panic!("the title's ExitProcess did not end the process in 30 s");
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        assert_eq!(status.code().map(|c| c as u32), Some(CODE), "the title's code");
    }

    #[test]
    fn title_images_report_their_original_path() {
        let base = 0x7000_0000_0000;
        runtime::set_image_path(base, std::path::Path::new(r"C:\title\game.exe"));
        let module = base as *mut c_void;
        let mut buf = [0xFFFFu16; 32];
        let n = GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32);
        assert_eq!(
            String::from_utf16_lossy(&buf[..n as usize]),
            r"C:\title\game.exe"
        );
        assert_eq!(buf[n as usize], 0);

        // Too small: truncated, NUL-terminated, the buffer size returned.
        let mut small = [0u8; 4];
        assert_eq!(GetModuleFileNameA(module, small.as_mut_ptr(), 4), 4);
        assert_eq!(&small, &[b'C', b':', b'\\', 0]);
    }

    /// With `VICTORY_MODULE_NAME_CLEARS_ERROR`, a name that fits (an exact fit too) clears
    /// the last error; without it the last error stays. A truncated name sets it either way.
    #[cfg(windows)]
    #[test]
    fn a_module_name_that_fits_clears_the_last_error_with_the_switch() {
        use windows_sys::Win32::Foundation::{GetLastError, SetLastError};
        // SAFETY: this thread's last error.
        let last_error = || unsafe { GetLastError() };
        // SAFETY: sets this thread's last error.
        let stale = || unsafe { SetLastError(ERROR_INSUFFICIENT_BUFFER) };
        let name = b"C:\\title\\game.exe";
        for clear in [false, true] {
            let want = if clear { ERROR_SUCCESS } else { ERROR_INSUFFICIENT_BUFFER };
            let mut out = [0u8; 64];
            stale();
            assert_eq!(copy_truncated_as(name, &mut out, clear), 17);
            assert_eq!(last_error(), want, "fits, clear={clear}");
            let mut exact = [0u8; 18];
            stale();
            assert_eq!(copy_truncated_as(name, &mut exact, clear), 17);
            assert_eq!(last_error(), want, "exact fit, clear={clear}");
            // SAFETY: this thread's last error.
            unsafe { SetLastError(0) };
            let mut short = [0u8; 17];
            assert_eq!(copy_truncated_as(name, &mut short, clear), 17);
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER, "truncated, clear={clear}");
        }
    }

    #[test]
    fn module_name_clears_error_is_live() {
        victory_core::settings::check_live("VICTORY_MODULE_NAME_CLEARS_ERROR", "1", name_clears_error, false, true);
    }

    fn w(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    #[cfg(windows)]
    #[test]
    fn host_lookups_by_name_get_our_overrides() {
        let kernel32 = GetModuleHandleW(w("kernel32.dll").as_ptr());
        assert!(!kernel32.is_null());
        let ours = crate::registry::lookup("kernel32.dll", "CreateFileW").unwrap();
        assert_eq!(
            GetProcAddress(kernel32, c"CreateFileW".as_ptr().cast()) as usize,
            ours
        );
        // `VirtualFree` and `VirtualFreeEx` resolve to our overrides on kernel32, kernelbase,
        // and the `api-ms-win-core-memory-*` API set.
        let vf = crate::registry::lookup("kernel32.dll", "VirtualFree").unwrap();
        assert_eq!(vf, VirtualFree as *const () as usize);
        assert_eq!(
            crate::registry::lookup("kernelbase.dll", "VirtualFree"),
            Some(vf)
        );
        assert_eq!(
            crate::registry::lookup("api-ms-win-core-memory-l1-1-0.dll", "VirtualFree"),
            Some(vf)
        );
        assert_eq!(
            GetProcAddress(kernel32, c"VirtualFree".as_ptr().cast()) as usize,
            vf
        );
        // A plain name stays the host's.
        let host = host::get_proc_address(kernel32, c"GetTickCount".as_ptr().cast());
        assert!(!host.is_null());
        assert_eq!(
            GetProcAddress(kernel32, c"GetTickCount".as_ptr().cast()),
            host
        );
        // Host DLLs outside the host policy do not exist for the title.
        assert!(LoadLibraryW(w("wininet.dll").as_ptr()).is_null());
        assert!(LoadLibraryA(c"C:\\Windows\\System32\\urlmon".as_ptr().cast()).is_null());
        assert!(GetModuleHandleW(w("WININET.DLL").as_ptr()).is_null());
        assert_eq!(
            // SAFETY: reads this thread's last error.
            unsafe { windows_sys::Win32::Foundation::GetLastError() },
            ERROR_MOD_NOT_FOUND
        );
        assert!(!LoadLibraryW(w("kernel32").as_ptr()).is_null());
        // By ordinal too (ws2_32 #4 is `connect`).
        let ws2 = LoadLibraryW(w("ws2_32.dll").as_ptr());
        assert_eq!(
            GetProcAddress(ws2, 4 as *const u8) as usize,
            crate::registry::lookup("ws2_32.dll", "connect").unwrap()
        );
    }

    #[test]
    fn title_dlls_and_pseudo_modules_are_found_by_name() {
        let base = 0x7100_0000_0000usize;
        runtime::set_image_path(base, std::path::Path::new(r"C:\title\Mapped.dll"));
        runtime::set_title_dll_loader(Box::new(|file| match file {
            "late.dll" => Ok(Some(0x7200_0000_0000)),
            "broken.dll" => Err("bad image".into()),
            _ => Ok(None),
        }));
        let mapped = base as *mut c_void;
        assert_eq!(GetModuleHandleW(w("MAPPED").as_ptr()), mapped);
        assert_eq!(GetModuleHandleA(c"sub\\mapped.dll".as_ptr().cast()), mapped);
        assert_eq!(LoadLibraryW(w("mapped.dll").as_ptr()), mapped);
        assert_eq!(FreeLibrary(mapped), 1, "title images stay loaded");

        // Not mapped yet: `LoadLibrary` maps it, `GetModuleHandle` does not.
        assert!(GetModuleHandleW(w("late.dll").as_ptr()).is_null());
        assert_eq!(
            LoadLibraryA(c"late".as_ptr().cast()) as usize,
            0x7200_0000_0000
        );
        assert!(LoadLibraryA(c"broken.dll".as_ptr().cast()).is_null());
        // As data it runs no code, so the host loads it (and finds nothing).
        let data = LoadLibraryExW(w("late.dll").as_ptr(), std::ptr::null_mut(), 0x2);
        assert_ne!(data as usize, 0x7200_0000_0000);

        let runtime = LoadLibraryA(c"xgameruntime.dll".as_ptr().cast());
        assert!(!runtime.is_null());
        assert_eq!(GetModuleHandleW(w("XGameRuntime.dll").as_ptr()), runtime);
    }
}
