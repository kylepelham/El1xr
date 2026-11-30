//! `VICTORY_NATIVE_BVH_POOLED=1` (El1xr rtport #476, off by default, with
//! `VICTORY_NATIVE_BVH=1`): the mirror's per-build memory comes from pools,
//! not fresh committed resources on the recording thread.
//!
//! Measured at the house (r3, native, ram lines 5 s apart): the native
//! modes made 12,700-14,400 upload buffers per 5 s (about 190 a frame at
//! 14 fps) against 180 per 5 s with RT on; `packed_indices` was about
//! 12,300 per 5 s. Every refit decodes its meshlet indices again and put
//! them in a fresh upload buffer, every top level's table too, and every
//! top level built on the card made a committed default buffer for its
//! instances (365-380 per 5 s).
//! - Uploads (decoded indices and positions, the instance table, CPU-made
//!   instances) go to the host list's scratch chunks (`HostList::scratch`:
//!   256-byte aligned upload memory held until the list is reset), as the
//!   build that reads them runs in that list.
//! - A top level's on-card instance array comes from a pool of buffers that
//!   rest [`super::safe::HOLD_FRAMES`] presented frames after their list
//!   before they are written again (a buffer decays to `COMMON` when its
//!   list is done, as a fresh one starts).

use std::sync::OnceLock;

/// Whether the mirror's per-build memory is pooled (`VICTORY_NATIVE_BVH_POOLED=1`).
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_NATIVE_BVH_POOLED").is_some_and(|v| v == "1"))
}

/// `bytes` in the list's scratch memory: its host GPU address.
pub(super) fn upload(host: &crate::host::HostList, bytes: &[u8]) -> Option<u64> {
    let (va, data) = host.scratch(bytes.len().max(4) as u64)?;
    // SAFETY: the scratch span holds at least `bytes`.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len()) };
    Some(va)
}

#[cfg(test)]
mod tests {
    #[test]
    fn off_by_default() {
        assert!(std::env::var_os("VICTORY_NATIVE_BVH_POOLED").is_none());
        assert!(!super::on());
    }
}
