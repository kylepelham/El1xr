//! (quickresume #533, P1b step b) Settings across the shell and the engine. When the engine is
//! a DLL of its own it carries its own copy of this crate, so its store of changes made while
//! running, and the generation that makes [`super::Live`] cells read again, would fork from the
//! shell's. The engine calls [`read_from_shell`] with the shell's [`OWN`] at start: from then on
//! its changes and generation are the shell's. The environment is the process's, shared already.
//!
//! The boundary is `extern "C"` with a version, so an engine built later than the shell can
//! check it is talking to a shell it understands.

use std::sync::atomic::{AtomicPtr, Ordering};

/// What the shell's settings look like to an engine.
#[repr(C)]
pub struct SettingsAbi {
    pub version: u32,
    /// Bumped by every change of a live setting.
    pub generation: extern "C" fn() -> u64,
    /// The change made while running for the setting named by `name`/`len` (UTF-8), written to
    /// `out` (`cap` bytes): its full length (call again with more room when over `cap`), or -1
    /// when there is none.
    pub changed: extern "C" fn(name: *const u8, len: usize, out: *mut u8, cap: usize) -> isize,
}

pub const VERSION: u32 = 1;

/// This copy's own store, as the shell hands it to an engine.
pub static OWN: SettingsAbi = SettingsAbi {
    version: VERSION,
    generation: own_generation,
    changed: own_changed,
};

static SHELL: AtomicPtr<SettingsAbi> = AtomicPtr::new(std::ptr::null_mut());

/// From now on, read changes and the generation from `shell`. Refuses a version it does not know
/// (returns it).
pub fn read_from_shell(shell: &'static SettingsAbi) -> Result<(), u32> {
    if shell.version != VERSION {
        return Err(shell.version);
    }
    SHELL.store(std::ptr::from_ref(shell).cast_mut(), Ordering::Release);
    Ok(())
}

fn shell() -> Option<&'static SettingsAbi> {
    // SAFETY: null or a `&'static SettingsAbi` stored by `read_from_shell`.
    unsafe { SHELL.load(Ordering::Acquire).as_ref() }
}

/// The generation in effect: the shell's when reading from one.
#[inline]
pub(super) fn generation() -> u64 {
    match shell() {
        Some(shell) => (shell.generation)(),
        None => super::GENERATION.load(Ordering::Acquire),
    }
}

/// The change made while running for `name`, from the shell when reading from one.
pub(super) fn changed(name: &str) -> Option<String> {
    let Some(shell) = shell() else {
        return super::store().changed.get(name).cloned();
    };
    let mut out = vec![0u8; 256];
    loop {
        let n = (shell.changed)(name.as_ptr(), name.len(), out.as_mut_ptr(), out.len());
        let Ok(n) = usize::try_from(n) else {
            return None;
        };
        if n <= out.len() {
            out.truncate(n);
            return String::from_utf8(out).ok();
        }
        out.resize(n, 0);
    }
}

extern "C" fn own_generation() -> u64 {
    super::GENERATION.load(Ordering::Acquire)
}

extern "C" fn own_changed(name: *const u8, len: usize, out: *mut u8, cap: usize) -> isize {
    // SAFETY: the caller passes `len` bytes of UTF-8.
    let name = unsafe { std::slice::from_raw_parts(name, len) };
    let Ok(name) = std::str::from_utf8(name) else {
        return -1;
    };
    let Some(value) = super::store().changed.get(name).cloned() else {
        return -1;
    };
    let n = value.len().min(cap);
    // SAFETY: the caller's buffer holds `cap` bytes.
    unsafe { std::ptr::copy_nonoverlapping(value.as_ptr(), out, n) };
    value.len() as isize
}

#[cfg(test)]
pub(super) fn forget_shell() {
    SHELL.store(std::ptr::null_mut(), Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONLY_IN_SHELL: &str = "QUICKRESUME_SHELL_TEST";

    /// A shell that has one change of its own and forwards the rest to this copy's store, so
    /// other tests running beside this one read what they would have.
    extern "C" fn test_changed(name: *const u8, len: usize, out: *mut u8, cap: usize) -> isize {
        // SAFETY: as in `own_changed`.
        if unsafe { std::slice::from_raw_parts(name, len) } == ONLY_IN_SHELL.as_bytes() {
            let value = "a value longer than two hundred and fifty-six bytes ".repeat(8);
            let n = value.len().min(cap);
            // SAFETY: as in `own_changed`.
            unsafe { std::ptr::copy_nonoverlapping(value.as_ptr(), out, n) };
            return value.len() as isize;
        }
        own_changed(name, len, out, cap)
    }

    static TEST_SHELL: SettingsAbi = SettingsAbi {
        version: VERSION,
        generation: own_generation,
        changed: test_changed,
    };

    #[test]
    fn an_engine_reads_the_shells_changes_once_told_to() {
        assert_eq!(super::super::get(ONLY_IN_SHELL), None);
        read_from_shell(&TEST_SHELL).unwrap();
        let read = super::super::get(ONLY_IN_SHELL);
        forget_shell();
        let read = read.unwrap();
        assert!(read.len() > 256, "read again with room");
        assert!(read.starts_with("a value longer"));
        assert_eq!(super::super::get(ONLY_IN_SHELL), None);
    }

    #[test]
    fn a_shell_of_another_version_is_refused() {
        static OTHER: SettingsAbi = SettingsAbi {
            version: VERSION + 1,
            generation: own_generation,
            changed: own_changed,
        };
        assert_eq!(read_from_shell(&OTHER), Err(VERSION + 1));
    }

    #[test]
    fn own_answers_none_for_an_unchanged_setting() {
        let name = "QUICKRESUME_NEVER_SET";
        let mut out = [0u8; 8];
        assert_eq!(
            own_changed(name.as_ptr(), name.len(), out.as_mut_ptr(), 8),
            -1
        );
    }
}
