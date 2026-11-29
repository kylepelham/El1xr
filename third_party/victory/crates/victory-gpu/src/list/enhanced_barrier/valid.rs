//! (perfgpu #410) Which merged `D3D12_GLOBAL_BARRIER`s the D3D12 runtime
//! accepts. A barrier it rejects is not reported at `Barrier`: the list is
//! marked bad and `Close` fails with `E_INVALIDARG`, which ended the game on
//! the first merged barrier of FPS Box 4 (a title depth-stencil texture
//! barrier merged into the global barrier: "would require a layout
//! transition, which global barriers do not express").
//!
//! The rules follow Microsoft's "D3D12 Enhanced Barriers" specification and
//! were checked one by one against the runtime on WARP (core validation, the
//! same with or without the debug layer). In each half every sync bit needs
//! a compatible access bit (the runtime refuses `RENDER_TARGET` sync beside
//! vertex-buffer access alone), and here also every access bit a compatible
//! sync bit, which the runtime does not ask. Only the access and sync bits
//! the title is seen to use are accepted, and depth-stencil access only when
//! both halves are depth-stencil access alone. Anything else goes back to the
//! legacy global UAV barrier.

use super::MergedGlobal;

const SYNC_NONE: u32 = 0;
const SYNC_ALL: u32 = 0x1;
const SYNC_DRAW: u32 = 0x2;
const SYNC_INDEX_INPUT: u32 = 0x4;
const SYNC_VERTEX_SHADING: u32 = 0x8;
const SYNC_PIXEL_SHADING: u32 = 0x10;
const SYNC_DEPTH_STENCIL: u32 = 0x20;
const SYNC_RENDER_TARGET: u32 = 0x40;
const SYNC_COMPUTE_SHADING: u32 = 0x80;
const SYNC_RAYTRACING: u32 = 0x100;
const SYNC_COPY: u32 = 0x200;
const SYNC_RESOLVE: u32 = 0x400;
const SYNC_EXECUTE_INDIRECT: u32 = 0x800;
const SYNC_ALL_SHADING: u32 = 0x1000;
const SYNC_NON_PIXEL_SHADING: u32 = 0x2000;
/// Sync bits accepted in a merged barrier: everything from `ALL` to
/// `NON_PIXEL_SHADING` (no acceleration-structure, video, UAV-clear or split
/// bits).
const SYNC_ACCEPTED: u32 = SYNC_ALL
    | SYNC_DRAW
    | SYNC_INDEX_INPUT
    | SYNC_VERTEX_SHADING
    | SYNC_PIXEL_SHADING
    | SYNC_DEPTH_STENCIL
    | SYNC_RENDER_TARGET
    | SYNC_COMPUTE_SHADING
    | SYNC_RAYTRACING
    | SYNC_COPY
    | SYNC_RESOLVE
    | SYNC_EXECUTE_INDIRECT
    | SYNC_ALL_SHADING
    | SYNC_NON_PIXEL_SHADING;

const ACCESS_COMMON: u32 = 0;
const ACCESS_VERTEX_BUFFER: u32 = 0x1;
const ACCESS_CONSTANT_BUFFER: u32 = 0x2;
const ACCESS_INDEX_BUFFER: u32 = 0x4;
const ACCESS_RENDER_TARGET: u32 = 0x8;
const ACCESS_UNORDERED_ACCESS: u32 = 0x10;
const ACCESS_DEPTH_STENCIL_WRITE: u32 = 0x20;
const ACCESS_DEPTH_STENCIL_READ: u32 = 0x40;
const ACCESS_SHADER_RESOURCE: u32 = 0x80;
const ACCESS_INDIRECT_ARGUMENT: u32 = 0x200;
const ACCESS_COPY_DEST: u32 = 0x400;
const ACCESS_COPY_SOURCE: u32 = 0x800;
const ACCESS_NO_ACCESS: u32 = 0x8000_0000;
const ACCESS_DEPTH_STENCIL: u32 = ACCESS_DEPTH_STENCIL_WRITE | ACCESS_DEPTH_STENCIL_READ;

/// Sync stages that run shaders.
const SHADER_SYNCS: u32 = SYNC_ALL
    | SYNC_DRAW
    | SYNC_VERTEX_SHADING
    | SYNC_PIXEL_SHADING
    | SYNC_COMPUTE_SHADING
    | SYNC_RAYTRACING
    | SYNC_ALL_SHADING
    | SYNC_NON_PIXEL_SHADING;

/// `(access bit, the sync bits it is compatible with)`: the specification's
/// compatibility table for the accepted access bits (each pair measured on
/// WARP). An access bit missing here is not accepted.
const COMPATIBLE: [(u32, u32); 11] = [
    (
        ACCESS_VERTEX_BUFFER,
        SYNC_ALL | SYNC_DRAW | SYNC_VERTEX_SHADING | SYNC_ALL_SHADING | SYNC_NON_PIXEL_SHADING,
    ),
    (ACCESS_CONSTANT_BUFFER, SHADER_SYNCS),
    (ACCESS_INDEX_BUFFER, SYNC_ALL | SYNC_DRAW | SYNC_INDEX_INPUT),
    (
        ACCESS_RENDER_TARGET,
        SYNC_ALL | SYNC_DRAW | SYNC_RENDER_TARGET,
    ),
    (ACCESS_UNORDERED_ACCESS, SHADER_SYNCS),
    (
        ACCESS_DEPTH_STENCIL_WRITE,
        SYNC_ALL | SYNC_DRAW | SYNC_DEPTH_STENCIL,
    ),
    (
        ACCESS_DEPTH_STENCIL_READ,
        SYNC_ALL | SYNC_DRAW | SYNC_DEPTH_STENCIL,
    ),
    (ACCESS_SHADER_RESOURCE, SHADER_SYNCS),
    (
        ACCESS_INDIRECT_ARGUMENT,
        SYNC_ALL | SYNC_DRAW | SYNC_EXECUTE_INDIRECT,
    ),
    (ACCESS_COPY_DEST, SYNC_ALL | SYNC_COPY),
    (ACCESS_COPY_SOURCE, SYNC_ALL | SYNC_COPY),
];

/// Whether one half `(sync, access)` of a global barrier is valid alone.
fn valid_half(sync: u32, access: u32) -> bool {
    if sync & !SYNC_ACCEPTED != 0 || access == ACCESS_COMMON {
        return false;
    }
    if access == ACCESS_NO_ACCESS {
        return true;
    }
    if sync == SYNC_NONE || access & ACCESS_NO_ACCESS != 0 {
        return false;
    }
    let mut left = access;
    for (bit, syncs) in COMPATIBLE {
        if access & bit != 0 {
            if sync & syncs == 0 {
                return false;
            }
            left &= !bit;
        }
    }
    left == 0 && (0..32).map(|b| 1u32 << b).filter(|s| sync & s != 0).all(|s| access & accesses_of(s) != 0)
}

/// The accepted access bits compatible with one sync bit.
fn accesses_of(sync_bit: u32) -> u32 {
    COMPATIBLE
        .iter()
        .filter(|&&(_, syncs)| syncs & sync_bit != 0)
        .fold(0, |all, &(bit, _)| all | bit)
}

/// Whether the runtime accepts `m` as a `D3D12_GLOBAL_BARRIER` (see the
/// module notes; stricter than the runtime).
pub(crate) fn valid_global(m: &MergedGlobal) -> bool {
    if m.sync_before == SYNC_NONE && m.sync_after == SYNC_NONE {
        return false;
    }
    if !valid_half(m.sync_before, m.access_before) || !valid_half(m.sync_after, m.access_after) {
        return false;
    }
    // A global barrier changes no layout: depth-stencil access only when
    // neither half leaves it.
    if (m.access_before | m.access_after) & ACCESS_DEPTH_STENCIL != 0 {
        let only_ds = |a: u32| a != ACCESS_NO_ACCESS && a & !ACCESS_DEPTH_STENCIL == 0;
        return only_ds(m.access_before) && only_ds(m.access_after);
    }
    true
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn g(sync_before: u32, sync_after: u32, access_before: u32, access_after: u32) -> MergedGlobal {
        MergedGlobal {
            sync_before,
            sync_after,
            access_before,
            access_after,
        }
    }

    #[test]
    fn accepts_the_shapes_the_runtime_takes() {
        let cs = SYNC_COMPUTE_SHADING;
        let uav = ACCESS_UNORDERED_ACCESS;
        let srv = ACCESS_SHADER_RESOURCE;
        assert!(valid_global(&g(cs, cs, uav, uav)));
        assert!(valid_global(&g(
            SYNC_ALL_SHADING,
            SYNC_ALL_SHADING,
            uav | srv,
            uav | srv
        )));
        // Render target and copy access next to shader access: no layout
        // needed (buffers and simultaneous-access textures).
        assert!(valid_global(&g(
            SYNC_ALL_SHADING | SYNC_RENDER_TARGET,
            SYNC_ALL_SHADING,
            uav | srv | ACCESS_RENDER_TARGET,
            uav | srv
        )));
        assert!(valid_global(&g(
            SYNC_COPY | cs,
            cs,
            ACCESS_COPY_DEST | ACCESS_COPY_SOURCE | uav,
            uav
        )));
        assert!(valid_global(&g(
            SYNC_EXECUTE_INDIRECT | cs,
            cs,
            ACCESS_INDIRECT_ARGUMENT | uav,
            uav
        )));
        assert!(valid_global(&g(SYNC_NONE, cs, ACCESS_NO_ACCESS, uav)));
        assert!(valid_global(&g(cs, SYNC_NONE, uav, ACCESS_NO_ACCESS)));
        assert!(valid_global(&g(cs, cs, ACCESS_NO_ACCESS, uav)));
        assert!(valid_global(&g(
            SYNC_DEPTH_STENCIL,
            SYNC_DEPTH_STENCIL,
            ACCESS_DEPTH_STENCIL,
            ACCESS_DEPTH_STENCIL_READ
        )));
        // ALL, DRAW and ALL_SHADING may sit beside other sync bits.
        assert!(valid_global(&g(SYNC_ALL | cs, cs, uav, uav)));
        assert!(valid_global(&g(
            SYNC_ALL | SYNC_ALL_SHADING,
            SYNC_ALL_SHADING,
            uav,
            uav
        )));
        assert!(valid_global(&g(SYNC_DRAW | cs, cs, uav, uav)));
        assert!(valid_global(&g(
            cs,
            SYNC_INDEX_INPUT | SYNC_VERTEX_SHADING,
            uav,
            ACCESS_INDEX_BUFFER | uav
        )));
    }

    #[test]
    fn rejects_what_the_runtime_refuses() {
        let cs = SYNC_COMPUTE_SHADING;
        let alls = SYNC_ALL_SHADING;
        let uav = ACCESS_UNORDERED_ACCESS;
        let srv = ACCESS_SHADER_RESOURCE;
        // FPS Box 4: depth-stencil write merged with shader access.
        assert!(!valid_global(&g(
            alls | SYNC_DEPTH_STENCIL,
            alls,
            uav | ACCESS_DEPTH_STENCIL_WRITE,
            uav | srv
        )));
        assert!(!valid_global(&g(
            alls | SYNC_DEPTH_STENCIL,
            alls,
            ACCESS_DEPTH_STENCIL_WRITE | srv,
            uav | srv
        )));
        assert!(!valid_global(&g(
            SYNC_DEPTH_STENCIL,
            cs,
            ACCESS_DEPTH_STENCIL_WRITE,
            ACCESS_NO_ACCESS
        )));
        // Access without a compatible sync in its half.
        assert!(!valid_global(&g(alls, alls, ACCESS_RENDER_TARGET, uav)));
        assert!(!valid_global(&g(SYNC_RENDER_TARGET, cs, uav, uav)));
        assert!(!valid_global(&g(cs, cs, ACCESS_COPY_DEST, uav)));
        assert!(!valid_global(&g(SYNC_COPY, cs, uav, uav)));
        assert!(!valid_global(&g(
            SYNC_PIXEL_SHADING,
            cs,
            ACCESS_INDEX_BUFFER,
            uav
        )));
        assert!(!valid_global(&g(SYNC_EXECUTE_INDIRECT, cs, uav, uav)));
        // A sync bit with no compatible access in its half.
        assert!(!valid_global(&g(SYNC_NONE, alls | SYNC_RENDER_TARGET, ACCESS_NO_ACCESS, ACCESS_VERTEX_BUFFER)));
        assert!(!valid_global(&g(cs | SYNC_COPY, cs, uav, uav)));
        assert!(!valid_global(&g(SYNC_RESOLVE | cs, cs, uav, uav)));
        // Stricter than the runtime, which does not ask every access bit for
        // a sync bit.
        assert!(!valid_global(&g(cs, cs, ACCESS_COPY_DEST | uav, uav)));
        // NO_ACCESS mixed, SYNC_NONE with access, COMMON, both halves NONE.
        assert!(!valid_global(&g(cs, cs, ACCESS_NO_ACCESS | uav, uav)));
        assert!(!valid_global(&g(SYNC_NONE, cs, uav, uav)));
        assert!(!valid_global(&g(cs, cs, ACCESS_COMMON, uav)));
        assert!(!valid_global(&g(
            SYNC_NONE,
            SYNC_NONE,
            ACCESS_NO_ACCESS,
            ACCESS_NO_ACCESS
        )));
        // Bits outside the accepted set.
        assert!(!valid_global(&g(0x8000, cs, uav, uav)));
        assert!(!valid_global(&g(0x8000_0000 | cs, cs, uav, uav)));
        assert!(!valid_global(&g(cs, cs, 0x100 | uav, uav)));
        assert!(!valid_global(&g(
            SYNC_RESOLVE,
            SYNC_RESOLVE,
            0x1000,
            0x2000
        )));
    }

    /// Every barrier `valid_global` accepts closes on a WARP device: the
    /// validator is never laxer than the runtime. Before-halves and
    /// after-halves are swept over single bits and the mixes title merges
    /// make.
    #[cfg(windows)]
    #[test]
    fn warp_closes_every_barrier_the_validator_accepts() {
        let Some(warp) = Warp::new() else {
            return;
        };
        let syncs: Vec<u32> = std::iter::once(SYNC_NONE)
            .chain((0..14).map(|b| 1u32 << b))
            .chain([
                SYNC_ALL_SHADING | SYNC_RENDER_TARGET,
                SYNC_ALL_SHADING | SYNC_DEPTH_STENCIL,
                SYNC_ALL_SHADING | SYNC_COPY,
                SYNC_ALL_SHADING | SYNC_EXECUTE_INDIRECT,
                SYNC_COMPUTE_SHADING | SYNC_COPY,
                SYNC_INDEX_INPUT | SYNC_VERTEX_SHADING,
                SYNC_RENDER_TARGET | SYNC_DEPTH_STENCIL | SYNC_COMPUTE_SHADING,
                0x1ae0,
                0x1fff,
            ])
            .collect();
        let accesses: Vec<u32> = [ACCESS_NO_ACCESS]
            .into_iter()
            .chain(COMPATIBLE.iter().map(|&(bit, _)| bit))
            .chain([
                ACCESS_UNORDERED_ACCESS | ACCESS_SHADER_RESOURCE,
                ACCESS_UNORDERED_ACCESS | ACCESS_SHADER_RESOURCE | ACCESS_RENDER_TARGET,
                ACCESS_UNORDERED_ACCESS | ACCESS_SHADER_RESOURCE | ACCESS_CONSTANT_BUFFER,
                ACCESS_UNORDERED_ACCESS | ACCESS_COPY_DEST,
                ACCESS_COPY_DEST | ACCESS_COPY_SOURCE | ACCESS_UNORDERED_ACCESS,
                ACCESS_UNORDERED_ACCESS | ACCESS_INDIRECT_ARGUMENT,
                ACCESS_UNORDERED_ACCESS | ACCESS_INDEX_BUFFER | ACCESS_VERTEX_BUFFER,
                ACCESS_DEPTH_STENCIL,
                ACCESS_DEPTH_STENCIL_READ | ACCESS_SHADER_RESOURCE,
                ACCESS_DEPTH_STENCIL_WRITE | ACCESS_UNORDERED_ACCESS,
                0xef8,
            ])
            .collect();
        let halves: Vec<(u32, u32)> = syncs
            .iter()
            .flat_map(|&s| accesses.iter().map(move |&a| (s, a)))
            .filter(|&(s, a)| valid_half(s, a))
            .collect();
        let mut accepted = 0;
        for &(sb, ab) in &halves {
            for &(sa, aa) in &halves {
                let m = g(sb, sa, ab, aa);
                if valid_global(&m) {
                    accepted += 1;
                    assert!(
                        warp.closes(&[m]),
                        "runtime refused an accepted barrier {m:x?}"
                    );
                }
            }
        }
        assert!(accepted > 1000, "sweep accepted only {accepted} barriers");
        eprintln!("enhanced barrier sweep: {accepted} accepted barriers closed on WARP");
        crate::test_d3d12_debug::assert_clean(&warp.device, "enhanced_barrier::valid");
        // The sweep is not vacuous: the runtime refuses the FPS Box 4 shape.
        assert!(!warp.closes(&[g(
            SYNC_ALL_SHADING | SYNC_DEPTH_STENCIL,
            SYNC_ALL_SHADING,
            ACCESS_UNORDERED_ACCESS | ACCESS_DEPTH_STENCIL_WRITE,
            ACCESS_UNORDERED_ACCESS | ACCESS_SHADER_RESOURCE
        )]));
    }

    /// A WARP device and one direct list for recording global barriers.
    #[cfg(windows)]
    pub(in crate::list::enhanced_barrier) struct Warp {
        device: windows::Win32::Graphics::Direct3D12::ID3D12Device,
    }

    /// A new allocator and open direct list (a list that failed to close
    /// cannot be reset).
    #[cfg(windows)]
    struct Fresh {
        list: windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList,
        list7: windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList7,
        _allocator: windows::Win32::Graphics::Direct3D12::ID3D12CommandAllocator,
    }

    #[cfg(windows)]
    impl Warp {
        pub(in crate::list::enhanced_barrier) fn new() -> Option<Warp> {
            use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
            use windows::Win32::Graphics::Direct3D12::{D3D12CreateDevice, ID3D12Device};
            crate::test_d3d12_debug::enable();
            let adapter = crate::host::warp_adapter().ok()?;
            let mut device: Option<ID3D12Device> = None;
            // SAFETY: plain WARP device creation.
            unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device) }.ok()?;
            let device = device?;
            super::super::enhanced_supported(&device).then_some(Warp { device })
        }

        fn fresh(&self) -> Fresh {
            use windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_DIRECT;
            use windows::core::Interface;
            // SAFETY: plain object creation; the list is open for recording.
            unsafe {
                let allocator = self
                    .device
                    .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                    .expect("allocator");
                let list: windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList = self
                    .device
                    .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
                    .expect("list");
                let list7 = list.cast().expect("ID3D12GraphicsCommandList7");
                Fresh {
                    list,
                    list7,
                    _allocator: allocator,
                }
            }
        }

        /// Records `barriers` (as `try_emit` does) into a new list and
        /// reports whether it closes.
        pub(in crate::list::enhanced_barrier) fn closes(&self, barriers: &[MergedGlobal]) -> bool {
            self.closes_with(barriers, false)
        }

        /// [`Self::closes`] with legacy global UAV barriers recorded first
        /// and between, as the fallback path does in the same list.
        pub(in crate::list::enhanced_barrier) fn closes_after_legacy_uav(
            &self,
            barriers: &[MergedGlobal],
        ) -> bool {
            self.closes_with(barriers, true)
        }

        fn closes_with(&self, barriers: &[MergedGlobal], legacy: bool) -> bool {
            use windows::Win32::Graphics::Direct3D12::{
                D3D12_RESOURCE_BARRIER, D3D12_RESOURCE_BARRIER_0,
                D3D12_RESOURCE_BARRIER_FLAG_NONE, D3D12_RESOURCE_BARRIER_TYPE_UAV,
                D3D12_RESOURCE_UAV_BARRIER,
            };
            let uav = || D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER::default()),
                },
            };
            let f = self.fresh();
            // SAFETY: an open list, never executed.
            unsafe {
                for m in barriers {
                    if legacy {
                        f.list.ResourceBarrier(&[uav()]);
                    }
                    super::super::record(&f.list7, m);
                }
                f.list.Close().is_ok()
            }
        }
    }
}
