//! (trustno1-coder/VIctory-NVIDIA #2360, nidea1) `VICTORY_CLAMP_SCOPED_UAV=1`
//! (live, off by default): the wait before an in-place clamp
//! (`record_clamp_with`) is a UAV barrier on each buffer the clamp reads or
//! charges (the title's argument buffer, its count buffer, the list's budget
//! words), deduplicated, instead of one null UAV barrier that waits for every
//! earlier shader write of the list. The other half of
//! `VICTORY_CLAMP_NO_GLOBAL_UAV` (the wait after the clamp): with both on,
//! the clamp's budget atomics are ordered before the next clamp by its
//! barrier on the budget buffer, and the list's end-of-run budget pass keeps
//! its own wait (`card_budget::end_run`).
//!
//! A clamp whose budget buffer is not known (tests, a budget address of no
//! buffer we hold) or whose buffers include one shaders cannot write as
//! unordered access (only an alias could have written it then, which a
//! barrier on it does not cover) keeps the null barrier.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use super::uav_barrier;
use crate::host::{HostList, transition};

/// Whether the switch is on.
pub(crate) fn on() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_CLAMP_SCOPED_UAV");
    ON.get_bool()
}

/// The most barriers before one clamp: the argument, count and budget
/// buffers, and the scratch buffer's move.
pub(super) const ENTRY: usize = 4;

/// Clamps whose wait was scoped, and those that kept the null barrier with
/// the switch on (reported once, at the first scoped one).
static SCOPED: AtomicU64 = AtomicU64::new(0);
static KEPT_NULL: AtomicU64 = AtomicU64::new(0);

/// A UAV barrier on `resource` alone.
pub(super) fn uav_barrier_for(resource: &ID3D12Resource) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                // SAFETY: a borrowed pointer; the barrier never releases it.
                pResource: unsafe { std::mem::transmute_copy(resource) },
            }),
        },
    }
}

/// The barriers before a clamp into `dst` (in state `from`): with `waits`,
/// a UAV barrier on each of `scoped` once (or the null one when `scoped` is
/// `None`), then `dst`'s move to unordered access. The first `len` are used.
pub(super) fn entry(
    waits: bool,
    scoped: Option<&[&ID3D12Resource]>,
    dst: &ID3D12Resource,
    from: D3D12_RESOURCE_STATES,
) -> ([D3D12_RESOURCE_BARRIER; ENTRY], usize) {
    let mut out: [D3D12_RESOURCE_BARRIER; ENTRY] = std::array::from_fn(|_| uav_barrier());
    let mut len = 0;
    if waits {
        match scoped {
            None => len = 1,
            Some(uavs) => {
                let mut seen = [std::ptr::null_mut(); ENTRY - 1];
                for res in uavs.iter().take(ENTRY - 1) {
                    let raw = res.as_raw();
                    if seen[..len].contains(&raw) {
                        continue;
                    }
                    seen[len] = raw;
                    out[len] = uav_barrier_for(res);
                    len += 1;
                }
            }
        }
    }
    out[len] = transition(dst, from, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    (out, len + 1)
}

/// The buffers a clamp's scoped wait names, when every one is known and
/// shaders can write it as unordered access; `None` keeps the null barrier.
pub(super) fn buffers<'a>(
    src: &'a ID3D12Resource,
    count: Option<&'a ID3D12Resource>,
    budget: &'a ID3D12Resource,
) -> Option<([&'a ID3D12Resource; ENTRY - 1], usize)> {
    let (out, len) = match count {
        Some(count) => ([src, count, budget], 3),
        None => ([src, budget, budget], 2),
    };
    let all = out[..len].iter().all(|r| writable(r));
    note(all);
    all.then_some((out, len))
}

/// Whether shaders can write `resource` as unordered access.
fn writable(resource: &ID3D12Resource) -> bool {
    // SAFETY: a live resource.
    let flags = unsafe { resource.GetDesc() }.Flags;
    flags.contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS)
}

/// With the switch on, the buffer the list's budget words at `budget` (what
/// `HostList::budget` gave) lie in: the card's buffer of slots, or the
/// list's own. `None`: the clamp keeps the null barrier.
pub(super) fn wanted(list: &HostList, budget: u64) -> Option<&ID3D12Resource> {
    if !on() {
        return None;
    }
    let found = super::card_budget::buffer_at(budget).or_else(|| list.budget_buffer());
    if found.is_none() {
        note(false);
    }
    found
}

/// Counts a clamp's wait: `scoped`, or kept as the null barrier.
fn note(scoped: bool) {
    if scoped {
        if SCOPED.fetch_add(1, Relaxed) == 0 {
            tracing::info!(
                kept_null = KEPT_NULL.load(Relaxed),
                "VICTORY_CLAMP_SCOPED_UAV=1: indirect clamps wait on their own argument, count and budget buffers"
            );
        }
    } else {
        KEPT_NULL.fetch_add(1, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_uav_is_live_and_defaults_off() {
        victory_core::settings::check_live("VICTORY_CLAMP_SCOPED_UAV", "1", on, false, true);
    }
}
