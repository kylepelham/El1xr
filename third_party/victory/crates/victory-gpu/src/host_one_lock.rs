//! (cpuhot, #469; CPU audit round 6 #12) `VICTORY_ROOT_UAV_ONE_LOCK=1` (live; off by
//! default): a buffer bound for shaders to write (a root UAV, or an unordered view in a
//! table) is brought up to date and noted written with one taking of the list's `deferred`
//! lock instead of three (`Shadow::refresh`, the sanitizer's `with_san`,
//! `defer_gpu_write`). The same steps in the same order: the refresh (when new), the
//! sanitizer's range, the write to copy back.
//!
//! The bodies of `defer_refresh` and `defer_gpu_write` live here, on [`Deferred`], for both
//! paths.

use std::sync::Arc;

use victory_core::settings::Live;

use super::{Deferred, HostList, Step, shader_writes};
use crate::shadow::Shadow;

pub(crate) fn on() -> bool {
    static ON: Live = Live::flag("VICTORY_ROOT_UAV_ONE_LOCK");
    ON.get_bool()
}

impl Deferred {
    /// `HostList::defer_refresh` under the lock.
    pub(super) fn refresh_key(&mut self, shadow: &Arc<Shadow>, address: usize, len: usize) {
        let ptr = Arc::as_ptr(shadow) as usize;
        if !self.refreshed.insert((ptr, address, len)) {
            return;
        }
        let end = address + len;
        if let Some(&i) = self.refresh_map.get(&ptr) {
            let s = &mut self.refresh_spans[i];
            s.1 = s.1.min(address);
            s.2 = s.2.max(end);
        } else {
            let i = self.refresh_spans.len();
            self.refresh_map.insert(ptr, i);
            self.refresh_spans.push((shadow.clone(), address, end));
        }
        if shadow.is_rebar() {
            self.rebar_refreshes.push((shadow.clone(), address, len));
        }
        self.copies
            .push(Step::Refresh(shadow.clone(), address, len));
    }

    /// `HostList::defer_gpu_write` under the lock (after `shader_writes`).
    pub(super) fn gpu_write_key(&mut self, shadow: &Arc<Shadow>, address: usize, len: usize) {
        let range = (address, address + len);
        self.gpu_ranges.push(range);
        let ptr = Arc::as_ptr(shadow) as usize;
        if let Some(&i) = self.gpu_write_map.get(&ptr) {
            let ranges = &mut self.gpu_writes[i].1;
            if !ranges.contains(&range) {
                ranges.push(range);
            }
        } else {
            let i = self.gpu_writes.len();
            self.gpu_write_map.insert(ptr, i);
            self.gpu_writes.push((shadow.clone(), vec![range]));
        }
        self.copies
            .push(Step::GpuWrite(shadow.clone(), address, len));
    }
}

impl HostList {
    /// `defer_refresh` of `refresh`, the sanitizer's `san` range, and `defer_gpu_write` of
    /// `gpu`, in that order, under one taking of the lock.
    pub(crate) fn defer_refresh_and_writes(
        &self,
        shadow: &Arc<Shadow>,
        refresh: (usize, usize),
        san: Option<(usize, usize)>,
        gpu: Option<(usize, usize)>,
    ) {
        if let Some((at, n)) = gpu {
            shader_writes(at, n);
        }
        let mut deferred = self.deferred();
        deferred.refresh_key(shadow, refresh.0, refresh.1);
        if let Some((from, to)) = san {
            deferred.san.wrote(from, to);
        }
        if let Some((at, n)) = gpu {
            deferred.gpu_write_key(shadow, at, n);
        }
    }
}

impl HostList {
    /// The list's refresh and write-back steps (0 refresh, 1 write back; address, bytes) and
    /// the ranges noted written (tests).
    #[cfg(test)]
    pub(crate) fn write_steps_for_test(&self) -> (Vec<(u8, usize, usize)>, Vec<(usize, usize)>) {
        let d = self.deferred();
        let steps = d
            .copies
            .iter()
            .filter_map(|s| match s {
                Step::Refresh(_, a, n) => Some((0, *a, *n)),
                Step::GpuWrite(_, a, n) => Some((1, *a, *n)),
                _ => None,
            })
            .collect();
        (steps, d.gpu_ranges.clone())
    }

    /// The list's texture states (host copy, first, last; sorted), twins it uses, textures it
    /// copies back, and its count of changes (tests).
    #[cfg(test)]
    pub(crate) fn states_for_test(&self) -> (Vec<(usize, u32, u32)>, usize, usize, u64) {
        let mut states: Vec<_> = self
            .states
            .lock()
            .unwrap()
            .iter()
            .map(|(k, (first, last, _))| (*k, *first, *last))
            .collect();
        states.sort_unstable();
        let twins = self.twins.lock().unwrap().len();
        let backs = self.deferred().back_wanted.len();
        (states, twins, backs, self.changes.load(std::sync::atomic::Ordering::Relaxed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The list's steps after `refresh` then `gpu_writes`, three times over two ranges.
    fn steps(one_lock: bool, key: usize) -> Option<Vec<(u8, usize, usize)>> {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
        };
        let host = crate::host::host()?;
        const BYTES: usize = 1 << 16;
        // SAFETY: a fresh private allocation for a title buffer.
        let at = unsafe { VirtualAlloc(std::ptr::null(), BYTES, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as usize;
        assert_ne!(at, 0);
        crate::shadow::register(key, at as u64, BYTES as u64);
        let list = host.new_list().unwrap();
        let shadow = crate::shadow::find(at as u64, BYTES as u64).expect("a copy");
        for &(off, n) in &[(0u64, 256u64), (0x100, 64), (0, 256)] {
            if one_lock {
                shadow.refresh_and_gpu_writes(&list, at as u64 + off, n);
            } else {
                shadow.refresh(&list, at as u64 + off, n);
                shadow.gpu_writes(&list, at as u64 + off, n);
            }
        }
        let rel = |a: usize| a - at;
        let d = list.deferred();
        let mut out: Vec<(u8, usize, usize)> = d
            .copies
            .iter()
            .filter_map(|s| match s {
                Step::Refresh(_, a, n) => Some((0, rel(*a), *n)),
                Step::GpuWrite(_, a, n) => Some((1, rel(*a), *n)),
                _ => None,
            })
            .collect();
        out.push((9, d.refreshed.len(), d.refresh_spans.len()));
        out.push((9, d.gpu_writes.len(), d.gpu_ranges.len()));
        drop(d);
        drop(shadow);
        list.close();
        list.reset();
        crate::shadow::unregister(key, at as u64);
        // SAFETY: freed after unregistering.
        unsafe { VirtualFree(at as *mut _, 0, MEM_RELEASE) };
        Some(out)
    }

    #[test]
    fn one_lock_notes_what_three_did() {
        let (Some(three), Some(one)) = (steps(false, 0x7cb0_6100), steps(true, 0x7cb0_6200)) else {
            return;
        };
        assert_eq!(one, three);
        assert!(three.iter().any(|s| s.0 == 1), "writes were noted");
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_ROOT_UAV_ONE_LOCK", "1", on, false, true);
    }
}
