//! (portscout, r14_ecosystem) `VICTORY_ENHANCED_BARRIER_GROUP=1`: translates
//! title `ID3D12GraphicsCommandList7::Barrier` groups into a single OR-merged
//! `D3D12_GLOBAL_BARRIER` instead of a blanket legacy `UAV_BARRIER(NULL)`.
//!
//! Ported and adapted from `elaboratecl/VIctory-AMD-4K` `f3dcaf23` (GPL-3.0).
//!
//! Without this switch, every title enhanced-barrier call becomes one legacy
//! global UAV barrier, synchronizing all pipeline stages and flushing every
//! UAV cache. With `VICTORY_ENHANCED_BARRIER_GROUP=1`, the title's global,
//! texture and buffer barrier groups are parsed, their `SyncBefore`,
//! `SyncAfter`, `AccessBefore` and `AccessAfter` masks are merged with D3D12
//! enhanced-barrier legality preserved, and one `D3D12_GLOBAL_BARRIER` is
//! emitted through `ID3D12GraphicsCommandList7::Barrier`.
//!
//! Because El1xr accesses guest buffers through the raw page-window UAV, any
//! merged barrier that synchronizes shader reads of buffers/SRVs also includes
//! `UNORDERED_ACCESS` in its shader-stage access mask so page-window reads see
//! prior writes. If any group is malformed, uses split barriers or unknown
//! bits, or the command list does not support `ID3D12GraphicsCommandList7`,
//! emission falls back to the existing legacy global UAV barrier.

use std::sync::atomic::{AtomicU64, Ordering};

const GLOBAL: u32 = 0;
const TEXTURE: u32 = 1;
const BUFFER: u32 = 2;

const SYNC_NONE: u32 = 0;
const SYNC_ALL: u32 = 0x1;
const SYNC_DRAW: u32 = 0x2;
const SYNC_INDEX_INPUT: u32 = 0x4;
const SYNC_VERTEX_SHADING: u32 = 0x8;
const SYNC_PIXEL_SHADING: u32 = 0x10;
const SYNC_COMPUTE_SHADING: u32 = 0x80;
const SYNC_RAYTRACING: u32 = 0x100;
const SYNC_ALL_SHADING: u32 = 0x1000;
const SYNC_SPLIT: u32 = 0x8000_0000;
const SYNC_KNOWN_NON_SPLIT: u32 = 0x01FF_FFFF;

const ACCESS_COMMON: u32 = 0;
const ACCESS_VERTEX_BUFFER: u32 = 0x1;
const ACCESS_CONSTANT_BUFFER: u32 = 0x2;
const ACCESS_INDEX_BUFFER: u32 = 0x4;
const ACCESS_UNORDERED_ACCESS: u32 = 0x10;
const ACCESS_SHADER_RESOURCE: u32 = 0x80;
const ACCESS_INDIRECT_ARGUMENT: u32 = 0x200;
const ACCESS_NO_ACCESS: u32 = 0x8000_0000;
const ACCESS_KNOWN: u32 = 0x003F_FFFF | ACCESS_NO_ACCESS;

/// Access bits that may read guest buffer bytes through El1xr's page-window UAV.
const BUFFER_READ_ACCESSES: u32 = ACCESS_VERTEX_BUFFER
    | ACCESS_CONSTANT_BUFFER
    | ACCESS_INDEX_BUFFER
    | ACCESS_SHADER_RESOURCE
    | ACCESS_INDIRECT_ARGUMENT;

/// Sync stages capable of executing shaders that access the page-window UAV.
const SHADING_SYNCS: u32 = SYNC_ALL
    | SYNC_DRAW
    | SYNC_VERTEX_SHADING
    | SYNC_PIXEL_SHADING
    | SYNC_COMPUTE_SHADING
    | SYNC_RAYTRACING
    | SYNC_ALL_SHADING;

/// Maximum barriers per group accepted for parsing.
const MOST: u32 = 4096;

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_ENHANCED_BARRIER_GROUP");

static EMITTED: AtomicU64 = AtomicU64::new(0);
static SKIPPED: AtomicU64 = AtomicU64::new(0);
static FALLBACK: AtomicU64 = AtomicU64::new(0);

/// Merged global barrier words `(sync_before, sync_after, access_before, access_after)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MergedGlobal {
    pub(crate) sync_before: u32,
    pub(crate) sync_after: u32,
    pub(crate) access_before: u32,
    pub(crate) access_after: u32,
}

fn stride(kind: u32) -> Option<usize> {
    match kind {
        GLOBAL => Some(16),
        TEXTURE => Some(64),
        BUFFER => Some(40),
        _ => None,
    }
}

/// Normalizes a merged `(sync, access_bits)` half into a valid D3D12 enhanced
/// global barrier `(sync, access)` pair.
fn finalize_half(sync: u32, bits: u32) -> (u32, u32) {
    if sync == SYNC_NONE {
        (SYNC_NONE, ACCESS_NO_ACCESS)
    } else if bits == 0 {
        (sync, ACCESS_NO_ACCESS)
    } else {
        (sync, bits)
    }
}

/// Parses `count` title `D3D12_BARRIER_GROUP` structs and OR-merges them into
/// one valid global barrier. Returns `None` if the groups cannot be parsed
/// safely (unknown bits, split barriers, invalid pointers/counts), or
/// `Some(None)` if all groups are empty or pure no-op (`SYNC_NONE -> SYNC_NONE`).
///
/// # Safety
/// `groups` points at `count` 16-byte `D3D12_BARRIER_GROUP` structs as passed
/// by the title.
pub(crate) unsafe fn merge_groups(count: u32, groups: *const u8) -> Option<Option<MergedGlobal>> {
    if groups.is_null() || count == 0 || count > MOST {
        return None;
    }
    let mut sync_before = 0u32;
    let mut sync_after = 0u32;
    let mut access_before_bits = 0u32;
    let mut access_after_bits = 0u32;
    let mut any_barrier = false;

    for g in 0..count as usize {
        // SAFETY: caller's 16-byte `D3D12_BARRIER_GROUP`.
        let (kind, n, barriers) = unsafe {
            let at = groups.add(g * 16);
            (
                at.cast::<u32>().read_unaligned(),
                at.add(4).cast::<u32>().read_unaligned(),
                at.add(8).cast::<*const u8>().read_unaligned(),
            )
        };
        let step = stride(kind)?;
        if n > MOST || (n > 0 && barriers.is_null()) {
            return None;
        }
        for b in 0..n as usize {
            // SAFETY: caller's barrier array of `step`-byte structs.
            let [sb, sa, ab, aa] = unsafe {
                let at = barriers.add(b * step).cast::<u32>();
                [0, 1, 2, 3].map(|i| at.add(i).read_unaligned())
            };
            // Split barriers or unknown bits fall back to the conservative UAV barrier.
            if (sb | sa) & SYNC_SPLIT != 0
                || (sb & !SYNC_KNOWN_NON_SPLIT) != 0
                || (sa & !SYNC_KNOWN_NON_SPLIT) != 0
                || (ab & !ACCESS_KNOWN) != 0
                || (aa & !ACCESS_KNOWN) != 0
            {
                return None;
            }
            any_barrier = true;
            sync_before |= sb;
            sync_after |= sa;
            if sb != SYNC_NONE {
                if ab == ACCESS_COMMON {
                    // D3D12 rejects `ACCESS_COMMON` on `D3D12_GLOBAL_BARRIER`;
                    // fall back to the conservative legacy barrier.
                    return None;
                }
                access_before_bits |= ab & !ACCESS_NO_ACCESS;
            }
            if sa != SYNC_NONE {
                if aa == ACCESS_COMMON {
                    return None;
                }
                access_after_bits |= aa & !ACCESS_NO_ACCESS;
            }
        }
    }

    if !any_barrier || (sync_before == SYNC_NONE && sync_after == SYNC_NONE) {
        return Some(None);
    }

    let (sb, mut ab) = finalize_half(sync_before, access_before_bits);
    let (mut sa, mut aa) = finalize_half(sync_after, access_after_bits);

    // El1xr guest buffer reads in shaders go through the raw page-window UAV.
    // Ensure index/vertex/SRV/CBV/indirect reads wait for and invalidate UAVs.
    if sa & SYNC_INDEX_INPUT != 0 {
        sa |= SYNC_VERTEX_SHADING;
    }
    if aa != ACCESS_COMMON
        && aa != ACCESS_NO_ACCESS
        && (aa & BUFFER_READ_ACCESSES) != 0
        && (sa & SHADING_SYNCS) != 0
    {
        aa |= ACCESS_UNORDERED_ACCESS;
    }
    if ab != ACCESS_COMMON
        && ab != ACCESS_NO_ACCESS
        && (sb & SHADING_SYNCS) != 0
        && (ab & BUFFER_READ_ACCESSES) != 0
    {
        ab |= ACCESS_UNORDERED_ACCESS;
    }
    // Keep SYNC_NONE paired strictly with ACCESS_NO_ACCESS.
    if sb == SYNC_NONE {
        ab = ACCESS_NO_ACCESS;
    }
    if sa == SYNC_NONE {
        aa = ACCESS_NO_ACCESS;
    }

    Some(Some(MergedGlobal {
        sync_before: sb,
        sync_after: sa,
        access_before: ab,
        access_after: aa,
    }))
}

/// Attempts to emit `count` title barrier groups as one merged enhanced global
/// barrier when `VICTORY_ENHANCED_BARRIER_GROUP=1`.
///
/// Returns `true` if handled (either emitted via `list7.Barrier` or skipped as
/// an empty/no-op group), or `false` to fall back to the legacy UAV barrier.
#[cfg(windows)]
pub(crate) fn try_emit(list: &crate::host::HostList, count: u32, groups: *const u8) -> bool {
    if !ON.get_bool() {
        return false;
    }
    let Some(list7) = list.list7.as_ref() else {
        FALLBACK.fetch_add(1, Ordering::Relaxed);
        return false;
    };
    // SAFETY: title pointer from `ID3D12GraphicsCommandList7::Barrier`.
    let merged = unsafe { merge_groups(count, groups) };
    match merged {
        None => {
            FALLBACK.fetch_add(1, Ordering::Relaxed);
            false
        }
        Some(None) => {
            SKIPPED.fetch_add(1, Ordering::Relaxed);
            true
        }
        Some(Some(m)) => {
            use windows::Win32::Graphics::Direct3D12::{
                D3D12_BARRIER_ACCESS, D3D12_BARRIER_GROUP, D3D12_BARRIER_GROUP_0,
                D3D12_BARRIER_SYNC, D3D12_BARRIER_TYPE_GLOBAL, D3D12_BUFFER_BARRIER,
                D3D12_GLOBAL_BARRIER, D3D12_TEXTURE_BARRIER,
            };
            const _: () = assert!(size_of::<D3D12_BARRIER_GROUP>() == 16);
            const _: () = assert!(size_of::<D3D12_GLOBAL_BARRIER>() == 16);
            const _: () = assert!(size_of::<D3D12_BUFFER_BARRIER>() == 40);
            const _: () = assert!(size_of::<D3D12_TEXTURE_BARRIER>() == 64);
            {
                use windows::Win32::Graphics::Direct3D12::*;
                const _: () = assert!(SYNC_NONE == D3D12_BARRIER_SYNC_NONE.0 as u32);
                const _: () = assert!(SYNC_ALL == D3D12_BARRIER_SYNC_ALL.0 as u32);
                const _: () = assert!(SYNC_DRAW == D3D12_BARRIER_SYNC_DRAW.0 as u32);
                const _: () = assert!(SYNC_INDEX_INPUT == D3D12_BARRIER_SYNC_INDEX_INPUT.0 as u32);
                const _: () = assert!(SYNC_VERTEX_SHADING == D3D12_BARRIER_SYNC_VERTEX_SHADING.0 as u32);
                const _: () = assert!(SYNC_PIXEL_SHADING == D3D12_BARRIER_SYNC_PIXEL_SHADING.0 as u32);
                const _: () = assert!(SYNC_COMPUTE_SHADING == D3D12_BARRIER_SYNC_COMPUTE_SHADING.0 as u32);
                const _: () = assert!(SYNC_RAYTRACING == D3D12_BARRIER_SYNC_RAYTRACING.0 as u32);
                const _: () = assert!(SYNC_ALL_SHADING == D3D12_BARRIER_SYNC_ALL_SHADING.0 as u32);
                const _: () = assert!(SYNC_SPLIT == D3D12_BARRIER_SYNC_SPLIT.0 as u32);
                const _: () = assert!(ACCESS_COMMON == D3D12_BARRIER_ACCESS_COMMON.0 as u32);
                const _: () = assert!(ACCESS_VERTEX_BUFFER == D3D12_BARRIER_ACCESS_VERTEX_BUFFER.0 as u32);
                const _: () = assert!(ACCESS_CONSTANT_BUFFER == D3D12_BARRIER_ACCESS_CONSTANT_BUFFER.0 as u32);
                const _: () = assert!(ACCESS_INDEX_BUFFER == D3D12_BARRIER_ACCESS_INDEX_BUFFER.0 as u32);
                const _: () = assert!(ACCESS_UNORDERED_ACCESS == D3D12_BARRIER_ACCESS_UNORDERED_ACCESS.0 as u32);
                const _: () = assert!(ACCESS_SHADER_RESOURCE == D3D12_BARRIER_ACCESS_SHADER_RESOURCE.0 as u32);
                const _: () = assert!(ACCESS_INDIRECT_ARGUMENT == D3D12_BARRIER_ACCESS_INDIRECT_ARGUMENT.0 as u32);
                const _: () = assert!(ACCESS_NO_ACCESS == D3D12_BARRIER_ACCESS_NO_ACCESS.0 as u32);
            }

            let global = D3D12_GLOBAL_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC(m.sync_before as i32),
                SyncAfter: D3D12_BARRIER_SYNC(m.sync_after as i32),
                AccessBefore: D3D12_BARRIER_ACCESS(m.access_before as i32),
                AccessAfter: D3D12_BARRIER_ACCESS(m.access_after as i32),
            };
            let group = D3D12_BARRIER_GROUP {
                Type: D3D12_BARRIER_TYPE_GLOBAL,
                NumBarriers: 1,
                Anonymous: D3D12_BARRIER_GROUP_0 {
                    pGlobalBarriers: &global,
                },
            };
            crate::gpucost::mark(&list.list, || "title enhanced global barrier");
            // SAFETY: open command list and stack-resident group/global barrier.
            unsafe { list7.Barrier(&[group]) };
            let n = EMITTED.fetch_add(1, Ordering::Relaxed) + 1;
            if n == 1 || n.is_power_of_two() && n >= 1024 {
                tracing::info!(
                    emitted = n,
                    skipped = SKIPPED.load(Ordering::Relaxed),
                    fallback = FALLBACK.load(Ordering::Relaxed),
                    "enhanced barrier groups merged (VICTORY_ENHANCED_BARRIER_GROUP)"
                );
            }
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C)]
    struct RawGroup {
        kind: u32,
        num: u32,
        ptr: *const u8,
    }

    #[test]
    fn merges_compute_uav_and_rt_to_ps_narrowly() {
        let g0 = [
            SYNC_COMPUTE_SHADING,
            SYNC_COMPUTE_SHADING,
            ACCESS_UNORDERED_ACCESS,
            ACCESS_UNORDERED_ACCESS,
        ];
        let mut t0 = [0u32; 16];
        t0[0] = 0x40; // SYNC_RENDER_TARGET
        t0[1] = SYNC_PIXEL_SHADING;
        t0[2] = 0x8; // ACCESS_RENDER_TARGET
        t0[3] = ACCESS_SHADER_RESOURCE;
        let groups = [
            RawGroup {
                kind: GLOBAL,
                num: 1,
                ptr: g0.as_ptr().cast(),
            },
            RawGroup {
                kind: TEXTURE,
                num: 1,
                ptr: t0.as_ptr().cast(),
            },
        ];
        // SAFETY: stack-resident test structs matching D3D12 layout.
        let m = unsafe { merge_groups(2, groups.as_ptr().cast()) }
            .expect("valid")
            .expect("non-empty");
        assert_eq!(m.sync_before, SYNC_COMPUTE_SHADING | 0x40);
        assert_eq!(m.sync_after, SYNC_COMPUTE_SHADING | SYNC_PIXEL_SHADING);
        assert_eq!(m.access_before, ACCESS_UNORDERED_ACCESS | 0x8);
        assert_eq!(
            m.access_after,
            ACCESS_UNORDERED_ACCESS | ACCESS_SHADER_RESOURCE
        );
    }

    #[test]
    fn common_access_falls_back_cleanly_to_legacy_barrier() {
        let b0 = [
            SYNC_ALL,
            SYNC_COMPUTE_SHADING,
            ACCESS_COMMON,
            ACCESS_UNORDERED_ACCESS,
        ];
        let b1 = [
            SYNC_COMPUTE_SHADING,
            SYNC_COMPUTE_SHADING,
            ACCESS_UNORDERED_ACCESS,
            ACCESS_UNORDERED_ACCESS,
        ];
        let mut buf = [0u32; 20];
        buf[0..4].copy_from_slice(&b0);
        buf[10..14].copy_from_slice(&b1);
        let group = RawGroup {
            kind: BUFFER,
            num: 2,
            ptr: buf.as_ptr().cast(),
        };
        // SAFETY: stack-resident test structs matching D3D12 layout.
        let m = unsafe { merge_groups(1, (&raw const group).cast()) };
        assert!(m.is_none());
    }

    #[test]
    fn split_barrier_falls_back_to_legacy_uav() {
        let g = [
            SYNC_SPLIT,
            SYNC_COMPUTE_SHADING,
            ACCESS_UNORDERED_ACCESS,
            ACCESS_UNORDERED_ACCESS,
        ];
        let group = RawGroup {
            kind: GLOBAL,
            num: 1,
            ptr: g.as_ptr().cast(),
        };
        // SAFETY: stack-resident test struct.
        let m = unsafe { merge_groups(1, (&raw const group).cast()) };
        assert!(m.is_none());
    }

    #[test]
    fn sync_none_pairs_with_no_access_and_noop_skips() {
        let g = [SYNC_NONE, SYNC_NONE, ACCESS_NO_ACCESS, ACCESS_NO_ACCESS];
        let group = RawGroup {
            kind: GLOBAL,
            num: 1,
            ptr: g.as_ptr().cast(),
        };
        // SAFETY: stack-resident test struct.
        let m = unsafe { merge_groups(1, (&raw const group).cast()) };
        assert_eq!(m, Some(None));

        let g2 = [
            SYNC_NONE,
            SYNC_COMPUTE_SHADING,
            ACCESS_NO_ACCESS,
            ACCESS_UNORDERED_ACCESS,
        ];
        let group2 = RawGroup {
            kind: GLOBAL,
            num: 1,
            ptr: g2.as_ptr().cast(),
        };
        // SAFETY: stack-resident test struct.
        let m2 = unsafe { merge_groups(1, (&raw const group2).cast()) }
            .expect("valid")
            .expect("non-empty");
        assert_eq!(m2.sync_before, SYNC_NONE);
        assert_eq!(m2.access_before, ACCESS_NO_ACCESS);
        assert_eq!(m2.sync_after, SYNC_COMPUTE_SHADING);
        assert_eq!(m2.access_after, ACCESS_UNORDERED_ACCESS);
    }

    #[test]
    fn live_switch_registered_and_default_off() {
        assert!(!ON.get_bool());
        assert_eq!(
            victory_core::settings::info("VICTORY_ENHANCED_BARRIER_GROUP").map(|i| i.name),
            Some("VICTORY_ENHANCED_BARRIER_GROUP")
        );
    }

    #[cfg(windows)]
    #[test]
    fn warp_d3d12_accepts_merged_global_barriers() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_BARRIER_ACCESS, D3D12_BARRIER_GROUP, D3D12_BARRIER_GROUP_0, D3D12_BARRIER_SYNC,
            D3D12_BARRIER_TYPE_GLOBAL, D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_GLOBAL_BARRIER,
            D3D12CreateDevice, ID3D12CommandAllocator, ID3D12Device, ID3D12GraphicsCommandList,
            ID3D12GraphicsCommandList7,
        };
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory4};
        use windows::core::Interface;

        // SAFETY: standard WARP device + command list creation for unit testing.
        unsafe {
            let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory4>() else {
                return;
            };
            let Ok(adapter) = factory.EnumWarpAdapter::<windows::Win32::Graphics::Dxgi::IDXGIAdapter1>() else {
                return;
            };
            let mut device: Option<ID3D12Device> = None;
            if D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).is_err() {
                return;
            }
            let device = device.unwrap();
            let alloc: ID3D12CommandAllocator = device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .unwrap();
            let list: ID3D12GraphicsCommandList = device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
                .unwrap();
            let Ok(list7) = list.cast::<ID3D12GraphicsCommandList7>() else {
                return;
            };
            let samples = [
                MergedGlobal {
                    sync_before: SYNC_COMPUTE_SHADING,
                    sync_after: SYNC_PIXEL_SHADING,
                    access_before: ACCESS_UNORDERED_ACCESS,
                    access_after: ACCESS_SHADER_RESOURCE | ACCESS_UNORDERED_ACCESS,
                },
                MergedGlobal {
                    sync_before: SYNC_COMPUTE_SHADING | 0x40, // COMPUTE | RENDER_TARGET
                    sync_after: SYNC_COMPUTE_SHADING | SYNC_PIXEL_SHADING,
                    access_before: ACCESS_UNORDERED_ACCESS | 0x8, // UAV | RENDER_TARGET
                    access_after: ACCESS_UNORDERED_ACCESS | ACCESS_SHADER_RESOURCE,
                },
                MergedGlobal {
                    sync_before: SYNC_NONE,
                    sync_after: SYNC_COMPUTE_SHADING,
                    access_before: ACCESS_NO_ACCESS,
                    access_after: ACCESS_UNORDERED_ACCESS,
                },
                MergedGlobal {
                    sync_before: 0x200, // SYNC_COPY
                    sync_after: SYNC_VERTEX_SHADING | SYNC_PIXEL_SHADING,
                    access_before: 0x400, // ACCESS_COPY_DEST
                    access_after: ACCESS_SHADER_RESOURCE | ACCESS_UNORDERED_ACCESS,
                },
            ];
            for m in samples {
                let global = D3D12_GLOBAL_BARRIER {
                    SyncBefore: D3D12_BARRIER_SYNC(m.sync_before as i32),
                    SyncAfter: D3D12_BARRIER_SYNC(m.sync_after as i32),
                    AccessBefore: D3D12_BARRIER_ACCESS(m.access_before as i32),
                    AccessAfter: D3D12_BARRIER_ACCESS(m.access_after as i32),
                };
                let group = D3D12_BARRIER_GROUP {
                    Type: D3D12_BARRIER_TYPE_GLOBAL,
                    NumBarriers: 1,
                    Anonymous: D3D12_BARRIER_GROUP_0 {
                        pGlobalBarriers: &global,
                    },
                };
                list7.Barrier(&[group]);
            }
            list.Close()
                .expect("command list closes cleanly after enhanced barriers");
        }
    }
}
