//! (quickresume #533, P1b steps b and c) Settings across the shell and the engine. When the
//! engine is a DLL of its own it carries its own copy of this crate, so its store of changes made
//! while running, the generation that makes [`super::Live`] cells read again, and the hooks run on
//! a change ([`super::on_change`]) would fork from the shell's. An engine uses the shell's
//! instead: changes and the generation are read from it, a [`super::set`] goes to the shell's
//! store, and every hook the engine registers is run by the shell's `set` through a forwarding
//! callback. The environment is the process's, shared already.
//!
//! An engine finds the shell on its own ([`crate::engine_abi::shell`]), or is told
//! ([`read_from_shell`]). The boundary is `extern "C"` with a version, so an engine built later
//! than the shell can check it is talking to a shell it understands.
//!
//! Not forwarded yet: [`super::pending_restart`] and [`super::save`] read the engine's own (empty)
//! store.

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

/// Called by the shell with a setting's name and its new value (both UTF-8).
pub type HookFn = extern "C" fn(name: *const u8, len: usize, value: *const u8, value_len: usize);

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
    /// [`super::set`] in the shell: 1 applied now, 0 at the next start, -1 no such setting, -2 a
    /// value the setting does not take.
    pub set: extern "C" fn(name: *const u8, len: usize, value: *const u8, value_len: usize) -> i32,
    /// From now on the shell's `set` of `name` (live from then on, as with a hook of the shell's
    /// own) calls `hook` with the new value.
    pub hook: extern "C" fn(name: *const u8, len: usize, hook: HookFn),
}

pub const VERSION: u32 = 2;

/// This copy's own store, as the shell hands it to an engine.
pub static OWN: SettingsAbi = SettingsAbi {
    version: VERSION,
    generation: own_generation,
    changed: own_changed,
    set: own_set,
    hook: own_hook,
};

static SHELL: AtomicPtr<SettingsAbi> = AtomicPtr::new(std::ptr::null_mut());
static LOOKED: AtomicBool = AtomicBool::new(false);

/// Hooks other copies registered with this one (this copy is the shell's).
static REMOTE: Mutex<Vec<(String, HookFn)>> = Mutex::new(Vec::new());
/// Names this copy (an engine's) has asked the shell to call it back for.
static FORWARDED: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());

/// From now on, read changes and the generation from `shell`, and forward sets and hooks to it.
/// Refuses a version it does not know (returns it).
pub fn read_from_shell(shell: &'static SettingsAbi) -> Result<(), u32> {
    if shell.version != VERSION {
        return Err(shell.version);
    }
    SHELL.store(std::ptr::from_ref(shell).cast_mut(), Ordering::Release);
    LOOKED.store(true, Ordering::Release);
    for name in super::local_hook_names() {
        forward_hook(name);
    }
    Ok(())
}

/// The shell's settings when this copy is an engine's.
#[inline]
fn shell() -> Option<&'static SettingsAbi> {
    // A load first: every `Live::get` on every thread comes here, and a write (the swap) on each
    // call made the line bounce between cores (11.5% of all samples in a train profile).
    if !LOOKED.load(Ordering::Acquire) {
        look_once();
    }
    // SAFETY: null or a `&'static SettingsAbi` stored by `read_from_shell`.
    unsafe { SHELL.load(Ordering::Acquire).as_ref() }
}

#[cold]
fn look_once() {
    if !LOOKED.swap(true, Ordering::AcqRel)
        && let Some(abi) = crate::engine_abi::shell()
    {
        // A shell of another version: this copy keeps its own store, as without a shell.
        let _ = read_from_shell(abi.settings);
    }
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

/// [`super::set`] done by the shell, when this copy is an engine's.
pub(super) fn forward_set(
    name: &str,
    value: &str,
) -> Option<Result<super::Applied, super::SetError>> {
    let shell = shell()?;
    Some(
        match (shell.set)(name.as_ptr(), name.len(), value.as_ptr(), value.len()) {
            1 => Ok(super::Applied::Now),
            0 => Ok(super::Applied::OnRestart),
            -1 => Err(super::SetError::Unknown(name.to_string())),
            _ => Err(super::SetError::Invalid {
                name: name.to_string(),
                value: value.to_string(),
            }),
        },
    )
}

/// After a hook for `name` is registered here: when this copy is an engine's, the shell calls
/// this copy's hooks for `name` on every change of it (asked once per name).
pub(super) fn forward_hook(name: &'static str) {
    let Some(shell) = shell() else { return };
    let new = FORWARDED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(name);
    if new {
        (shell.hook)(name.as_ptr(), name.len(), run_here);
    }
}

/// Whether another copy has a hook for `name` here.
pub(super) fn remote_hooked(name: &str) -> bool {
    REMOTE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|(n, _)| n == name)
}

/// Runs the hooks other copies registered for `name`.
pub(super) fn run_remote(name: &str, value: &str) {
    let hooks: Vec<HookFn> = REMOTE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(n, _)| n == name)
        .map(|&(_, f)| f)
        .collect();
    for hook in hooks {
        hook(name.as_ptr(), name.len(), value.as_ptr(), value.len());
    }
}

/// # Safety
/// `at` holds `len` bytes.
unsafe fn text<'a>(at: *const u8, len: usize) -> Option<&'a str> {
    // SAFETY: the caller's contract.
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(at, len) }).ok()
}

/// The shell calls this copy's hooks.
extern "C" fn run_here(name: *const u8, len: usize, value: *const u8, value_len: usize) {
    // SAFETY: the shell passes `len` and `value_len` bytes.
    let (name, value) = unsafe { (text(name, len), text(value, value_len)) };
    if let (Some(name), Some(value)) = (name, value) {
        super::run_local_hooks(name, value);
    }
}

extern "C" fn own_generation() -> u64 {
    super::GENERATION.load(Ordering::Acquire)
}

extern "C" fn own_changed(name: *const u8, len: usize, out: *mut u8, cap: usize) -> isize {
    // SAFETY: the caller passes `len` bytes.
    let Some(name) = (unsafe { text(name, len) }) else {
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

extern "C" fn own_set(name: *const u8, len: usize, value: *const u8, value_len: usize) -> i32 {
    // SAFETY: the caller passes `len` and `value_len` bytes.
    let (name, value) = unsafe { (text(name, len), text(value, value_len)) };
    let (Some(name), Some(value)) = (name, value) else {
        return -2;
    };
    match super::set_here(name, value) {
        Ok(super::Applied::Now) => 1,
        Ok(super::Applied::OnRestart) => 0,
        Err(super::SetError::Unknown(_)) => -1,
        Err(super::SetError::Invalid { .. }) => -2,
    }
}

extern "C" fn own_hook(name: *const u8, len: usize, hook: HookFn) {
    // SAFETY: the caller passes `len` bytes.
    if let Some(name) = unsafe { text(name, len) } {
        REMOTE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((name.to_string(), hook));
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    const ONLY_IN_SHELL: &str = "QUICKRESUME_SHELL_TEST";

    fn forget_shell() {
        SHELL.store(std::ptr::null_mut(), Ordering::Release);
        FORWARDED.lock().unwrap_or_else(|e| e.into_inner()).clear();
        REMOTE.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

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
        set: own_set,
        hook: own_hook,
    };

    /// Tests that swap the shell run one at a time (and the hook test in `settings::tests`, which a
    /// swapped-in test shell would make run its hook twice).
    pub(in crate::settings) static SWAP: Mutex<()> = Mutex::new(());

    #[test]
    fn an_engine_reads_the_shells_changes_once_told_to() {
        let _one = SWAP.lock().unwrap_or_else(|e| e.into_inner());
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
            set: own_set,
            hook: own_hook,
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

    static HEARD: Mutex<Vec<String>> = Mutex::new(Vec::new());
    fn heard(value: &str) {
        HEARD
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(value.to_string());
    }

    #[test]
    fn an_engines_hook_runs_when_the_shell_sets() {
        let _one = SWAP.lock().unwrap_or_else(|e| e.into_inner());
        let name = "VICTORY_QUICKRESUME_RELOAD";
        // Here the "engine" and the "shell" are this one copy: the engine's hook asks the shell
        // to call it back, the engine's set goes to the shell, whose set runs its own hooks and
        // the forwarded one.
        read_from_shell(&OWN).unwrap();
        super::super::on_change(name, heard);
        assert!(remote_hooked(name));
        let applied = super::super::set(name, "7");
        forget_shell();
        let _ = super::super::set(name, "");
        assert_eq!(applied, Ok(super::super::Applied::Now));
        let heard = HEARD.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(heard.iter().filter(|v| *v == "7").count(), 2, "{heard:?}");
    }

    #[test]
    fn a_set_through_the_table_reports_unknown_and_invalid() {
        let (name, value) = ("NOT_A_SETTING", "1");
        assert_eq!(
            own_set(name.as_ptr(), name.len(), value.as_ptr(), value.len()),
            -1
        );
        let (name, value) = ("VICTORY_QUICKRESUME_PROBE", "x");
        assert_eq!(
            own_set(name.as_ptr(), name.len(), value.as_ptr(), value.len()),
            -2
        );
    }
}
