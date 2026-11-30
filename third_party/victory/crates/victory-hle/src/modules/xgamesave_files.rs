//! (auditfix #506) The `XGameSaveFiles` family on the game save object: slots 0xf0
//! (`GetFolderWithUiAsync`), 0xf8 (`GetFolderWithUiResult`) and 0x100
//! (`GetRemainingQuota`). Our table ended at 0xe8, so a call there ran whatever followed it.
//!
//! A title uses either containers (`XGameSave`) or plain files in a folder, never both: a
//! console answers the other family with `E_GS_PROVIDER_MISMATCH`. GTA VI saves through
//! containers here (`SARC0000`, `SARC0015`, `Player`, ... under `saves/`), so once a container
//! provider was opened the files calls get that error in both modes. Before that:
//! - off (default): every call is said (`game save: XGameSaveFiles`) and refused as a method
//!   we do not have (`E_NOTIMPL`);
//! - `VICTORY_SAVE_FILES=1` (restart): the folder is `saves/files/<user>/<configuration>`,
//!   given to the title as a drive of its own, and the quota is what the folder leaves.

use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use super::xasync::{self, AsyncBlock, E_NOTIMPL};
use super::xgameruntime::{HRESULT, Object, put, text};
use super::storage::used_bytes;
use super::xgamesave::{NO_ACCESS, file_name};
use super::xuser;
use crate::runtime;

type This = *const Object;

/// `E_GS_PROVIDER_MISMATCH`: the title mixes containers and files.
pub const PROVIDER_MISMATCH: HRESULT = 0x8083_000F_u32 as i32;
const QUOTA: u64 = 256 << 20;

/// A container provider was opened in this process.
static CONTAINERS: AtomicBool = AtomicBool::new(false);

/// `VICTORY_SAVE_FILES=1`.
fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SAVE_FILES").is_some_and(|v| v == "1"))
}

/// The title opened a container provider (`XGameSaveInitializeProvider`).
pub(crate) fn containers_opened() {
    CONTAINERS.store(true, Ordering::Relaxed);
}

/// Why a files call is refused, if it is: containers in use, or the switch off.
fn refusal(containers: bool, on: bool) -> Option<HRESULT> {
    if containers {
        Some(PROVIDER_MISMATCH)
    } else if !on {
        Some(E_NOTIMPL)
    } else {
        None
    }
}

fn said(call: &str, config: Option<&str>, answer: &str) {
    tracing::info!(call, config, answer, "game save: XGameSaveFiles (VICTORY_SAVE_FILES={})", u8::from(on()));
}

/// The folder of `config` (none: "default") under the saves folder `saves`.
fn folder_in(saves: &Path, config: Option<&str>) -> PathBuf {
    let config = config.filter(|c| !c.is_empty()).unwrap_or("default");
    saves.join("files").join(format!("{:016X}", xuser::XUID)).join(file_name(config))
}

fn folder(config: Option<&str>) -> Option<PathBuf> {
    let saves = runtime::title().saves();
    (!saves.parent().is_none_or(|p| p.as_os_str().is_empty())).then(|| folder_in(&saves, config))
}

/// What a quota call gives for a folder holding `used` bytes.
fn quota_left(used: u64) -> i64 {
    QUOTA.saturating_sub(used) as i64
}

static FOLDER_CALL: u8 = 0;

/// 0xf0 `XGameSaveFilesGetFolderWithUiAsync(user, configuration, block)`.
pub(crate) extern "system" fn folder_async(
    _: This,
    _user: *const c_void,
    config: *const c_char,
    block: *mut AsyncBlock,
) -> HRESULT {
    let config = text(config);
    if let Some(hr) = refusal(CONTAINERS.load(Ordering::Relaxed), on()) {
        said("folder", config.as_deref(), &format!("refused {hr:#010x}"));
        return hr;
    }
    let result = folder(config.as_deref()).ok_or(NO_ACCESS).and_then(|dir| {
        std::fs::create_dir_all(&dir).map_err(|_| NO_ACCESS)?;
        #[cfg(windows)]
        let path = super::files::mount(&dir).map(|letter| format!("{letter}:\\"));
        #[cfg(not(windows))]
        let path = Some(dir.display().to_string());
        let mut bytes = path.ok_or(NO_ACCESS)?.into_bytes();
        bytes.push(0);
        Ok(bytes)
    });
    said("folder", config.as_deref(), &match &result {
        Ok(b) => String::from_utf8_lossy(&b[..b.len() - 1]).into_owned(),
        Err(hr) => format!("refused {hr:#010x}"),
    });
    xasync::finished_with(block, (&raw const FOLDER_CALL).cast(), result)
}

/// 0xf8 `XGameSaveFilesGetFolderWithUiResult(block, size, folder)`.
pub(crate) extern "system" fn folder_result(
    _: This,
    block: *mut AsyncBlock,
    size: usize,
    out: *mut c_char,
) -> HRESULT {
    xasync::XAsyncGetResult(block, (&raw const FOLDER_CALL).cast(), size, out.cast(), std::ptr::null_mut())
}

/// 0x100 `XGameSaveFilesGetRemainingQuota(user, configuration, quota)`.
pub(crate) extern "system" fn quota(
    _: This,
    _user: *const c_void,
    config: *const c_char,
    out: *mut i64,
) -> HRESULT {
    let config = text(config);
    if let Some(hr) = refusal(CONTAINERS.load(Ordering::Relaxed), on()) {
        said("quota", config.as_deref(), &format!("refused {hr:#010x}"));
        return hr;
    }
    let Some(dir) = folder(config.as_deref()) else {
        return NO_ACCESS;
    };
    put(out, quota_left(used_bytes(&dir)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::xgameruntime::method;
    use crate::modules::xgamesave::OBJECT;

    #[test]
    fn files_calls_are_refused_as_a_console_refuses_them() {
        assert_eq!(refusal(true, true), Some(PROVIDER_MISMATCH), "containers first: mismatch");
        assert_eq!(refusal(true, false), Some(PROVIDER_MISMATCH));
        assert_eq!(refusal(false, false), Some(E_NOTIMPL), "off: a method we do not have");
        assert_eq!(refusal(false, true), None);
    }

    /// The slots are ours, not whatever followed the table.
    #[test]
    fn the_slots_are_in_the_table() {
        type Quota = extern "system" fn(This, *const c_void, *const c_char, *mut i64) -> HRESULT;
        let quota_at = method::<Quota>(&OBJECT, 0x100);
        assert_eq!(quota_at as *const () as usize, quota as *const () as usize);
        type Folder = extern "system" fn(This, *const c_void, *const c_char, *mut AsyncBlock) -> HRESULT;
        assert_eq!(method::<Folder>(&OBJECT, 0xf0) as *const () as usize, folder_async as *const () as usize);
        if !on() {
            let mut left = -1;
            let hr = quota_at(&OBJECT, std::ptr::null(), c"scid".as_ptr(), &mut left);
            assert!(hr == E_NOTIMPL || hr == PROVIDER_MISMATCH);
            assert_eq!(left, -1, "nothing written when refused");
        }
    }

    #[test]
    fn the_folder_is_per_user_and_configuration() {
        let saves = Path::new("saves");
        assert_eq!(folder_in(saves, None), saves.join("files").join("0009000000000001").join("default"));
        assert_eq!(folder_in(saves, Some("")), folder_in(saves, None));
        assert_eq!(folder_in(saves, Some("a.b")), saves.join("files").join("0009000000000001").join("a%2Eb"));
        assert_eq!(quota_left(0), 256 << 20);
        assert_eq!(quota_left(u64::MAX), 0);
    }
}
