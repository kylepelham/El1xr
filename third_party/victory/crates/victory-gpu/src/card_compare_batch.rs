//! (El1xr, cardbatch #449) `VICTORY_CARD_COMPARE_BATCH=1` (Live; off by
//! default): the card's compare of shader-written ranges (`CARD_COMPARE`,
//! "card check", 426 passes a frame in the perfaudit prison run) and the
//! rehash after the sync copies (184 passes) are recorded as one dispatch per
//! list over every range of every copy, not one dispatch per range.
//!
//! Each pass the old path dispatched becomes `pieces` entries of a job table
//! in an upload buffer (copy, piece, skew, size, result dword); the copies'
//! buffers and hash buffers are raw views in a shader-visible heap of the
//! recording's own, read through resource arrays. Per group the shader does
//! what `CARD_COMPARE` does for its piece, line for line, so hashes, flags,
//! `HASH_AT` words and snap slots come out the same (tests below, on WARP).
//!
//! A recording takes a [`Res`] (heap + table) from a pool and leaves it in
//! the plan's [`Held`], which gives it back when the plan is dropped
//! (`Host::card_done`, after its submission ran). No `Res` to be had, or more
//! copies than a heap holds: the old passes, counted.
//!
//! Inspired by trustno1-coder/VIctory-NVIDIA PR #1633 (`CARD_COMPARE_BATCH`),
//! which batched per copy; here one dispatch spans copies. Not in the shader
//! cache key: no translated shader changes.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_CARD_COMPARE_BATCH");

/// The switch, read once per plan.
pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Copies one recording's heap holds (two views each; the shader's arrays).
pub(crate) const MOST_COPIES: u32 = 1024;
/// Groups one dispatch takes.
const MOST_GROUPS: u32 = 65_535;
/// Bytes of one job in the table.
const JOB_BYTES: u64 = 32;

/// `CARD_COMPARE` over a job table: group `g` takes job `job_base + g`.
/// Everything after the job's fields is `CARD_COMPARE`'s body.
pub(crate) const CARD_COMPARE_BATCH: &str = r#"
#ifdef SNAP
#define RS "RootConstants(num32BitConstants=5, b0), SRV(t0, flags=DATA_VOLATILE), UAV(u0, flags=DATA_VOLATILE), DescriptorTable(SRV(t0, space=1, numDescriptors=1024, flags=DESCRIPTORS_VOLATILE | DATA_VOLATILE)), DescriptorTable(UAV(u0, space=1, numDescriptors=1024, flags=DESCRIPTORS_VOLATILE | DATA_VOLATILE)), UAV(u1, flags=DATA_VOLATILE)"
#else
#define RS "RootConstants(num32BitConstants=5, b0), SRV(t0, flags=DATA_VOLATILE), UAV(u0, flags=DATA_VOLATILE), DescriptorTable(SRV(t0, space=1, numDescriptors=1024, flags=DESCRIPTORS_VOLATILE | DATA_VOLATILE)), DescriptorTable(UAV(u0, space=1, numDescriptors=1024, flags=DESCRIPTORS_VOLATILE | DATA_VOLATILE))"
#endif
cbuffer Batch : register(b0) {
    uint job_base;   // the first job of this dispatch
    uint count;      // its jobs
    uint compare;    // 0: the hashes are stored; else compared (2: and then stored)
    uint snap_base;  // (SNAP) every slot numbered below this is done with
    uint snap_slots; // (SNAP) the slots of `snaps`, a power of two
};
// 32 bytes a job: copy (view index), piece, skew, size; the piece's dword in `differs`, in bytes.
ByteAddressBuffer jobs : register(t0);
RWByteAddressBuffer differs : register(u0);
ByteAddressBuffer nows[1024] : register(t0, space1);
RWByteAddressBuffer hashes[1024] : register(u0, space1);
#ifdef SNAP
RWByteAddressBuffer snaps : register(u1);
#endif
groupshared uint4 part[64];
static const uint4 SEED = uint4(0x9E3779B9u, 0x85EBCA6Bu, 0xC2B2AE35u, 0x27D4EB2Fu);
static const uint4 STEP = uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 group : SV_GroupID, uint3 thread : SV_GroupThreadID) {
    if (group.x >= count) return;
    uint job = (job_base + group.x) * 32u;
    uint4 head = jobs.Load4(job);
    uint copy = head.x;
    uint piece = head.y;
    uint skew = head.z;
    uint size = head.w;
    uint out_at = jobs.Load(job + 16u);
    uint lo = piece * 65536u;
    lo = lo > skew ? lo - skew : 0u;
    uint hi = min((piece + 1u) * 65536u - skew, size);
    lo = lo & ~15u;
    hi = (hi + 15u) & ~15u;
    uint4 h = SEED + thread.x;
    uint at = lo + thread.x * 16u;
    [loop]
    for (; at + 7168u < hi; at += 8192u) {
        uint4 v0 = nows[copy].Load4(at + 0u);
        uint4 v1 = nows[copy].Load4(at + 1024u);
        uint4 v2 = nows[copy].Load4(at + 2048u);
        uint4 v3 = nows[copy].Load4(at + 3072u);
        uint4 v4 = nows[copy].Load4(at + 4096u);
        uint4 v5 = nows[copy].Load4(at + 5120u);
        uint4 v6 = nows[copy].Load4(at + 6144u);
        uint4 v7 = nows[copy].Load4(at + 7168u);
        h = (h ^ v0) * STEP;
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v1) * STEP;
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v2) * STEP;
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v3) * STEP;
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v4) * STEP;
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v5) * STEP;
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v6) * STEP;
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v7) * STEP;
        h = h.yzwx ^ (h >> 15);
    }
    [loop]
    for (; at < hi; at += 1024u) {
        h = (h ^ nows[copy].Load4(at)) * STEP;
        h = h.yzwx ^ (h >> 15);
    }
    part[thread.x] = h;
    GroupMemoryBarrierWithGroupSync();
#ifdef SNAP
    uint slot = 0xFFFFFFFFu;
#endif
    if (thread.x == 0u) {
        uint4 all = SEED;
        for (uint k = 0u; k < 64u; k++) {
            all = (all ^ part[k]) * STEP;
            all = all.yzwx ^ (all >> 15);
        }
        if (compare != 0u) {
            uint flag = any(all != hashes[copy].Load4(piece * 16u)) ? 1u : 0u;
#ifdef SNAP
            if (flag != 0u && snap_slots != 0u) {
                uint number;
                snaps.InterlockedAdd(0u, 1u, number);
                if (number - snap_base < snap_slots) {
                    slot = number & (snap_slots - 1u);
                    flag = 2u + (number - snap_base);
                }
            }
#endif
            differs.Store(out_at, flag);
#ifdef HASH_AT
            differs.Store(HASH_AT + out_at, all.x ^ (all.y * 3u) ^ (all.z * 5u) ^ (all.w * 7u));
#endif
            if (compare == 2u) hashes[copy].Store4(piece * 16u, all);
        } else {
            hashes[copy].Store4(piece * 16u, all);
        }
    }
#ifdef SNAP
    if (thread.x == 0u) part[thread.x] = uint4(slot, 0u, 0u, 0u);
    GroupMemoryBarrierWithGroupSync();
    slot = part[0].x;
    if (slot != 0xFFFFFFFFu) {
        uint base = 65536u + slot * 65568u;
        [loop]
        for (uint a = lo + thread.x * 16u; a < hi; a += 1024u) {
            snaps.Store4(base + (a - lo), nows[copy].Load4(a));
        }
    }
#endif
}
"#;

/// Root parameters of [`CARD_COMPARE_BATCH`].
const P_CONSTANTS: u32 = 0;
const P_JOBS: u32 = 1;
const P_DIFFERS: u32 = 2;
const P_NOWS: u32 = 3;
const P_HASHES: u32 = 4;
const P_SNAPS: u32 = 5;

/// The batch's root signature and pipeline.
pub(crate) struct Pipes {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

// SAFETY: immutable, free-threaded D3D12 objects.
unsafe impl Send for Pipes {}
// SAFETY: as above.
unsafe impl Sync for Pipes {}

impl Pipes {
    /// Compiles `source` (the batch, with `SNAP` and `HASH_AT` as wanted).
    pub(crate) fn compile(device: &ID3D12Device, source: &str) -> Option<Pipes> {
        let code = compile_cs(source)?;
        // SAFETY: the blob is compiled bytecode with its root signature.
        unsafe {
            let bytes = std::slice::from_raw_parts(
                code.GetBufferPointer().cast::<u8>(),
                code.GetBufferSize(),
            );
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes).ok()?;
            let pso: ID3D12PipelineState = device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: bytes.as_ptr().cast(),
                        BytecodeLength: bytes.len(),
                    },
                    ..Default::default()
                })
                .ok()?;
            Some(Pipes { root, pso })
        }
    }
}

/// `source` as `cs_5_1` bytecode; the compiler's text is logged on failure.
fn compile_cs(source: &str) -> Option<windows::Win32::Graphics::Direct3D::ID3DBlob> {
    use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
    use windows::Win32::Graphics::Direct3D::ID3DBlob;
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; the out pointers are ours.
    let done = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            windows::core::s!("card compare batch"),
            None,
            None,
            windows::core::s!("main"),
            windows::core::s!("cs_5_1"),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = done {
        // SAFETY: the error blob's own bytes.
        let text = errors.map(|b| unsafe {
            String::from_utf8_lossy(std::slice::from_raw_parts(
                b.GetBufferPointer().cast::<u8>(),
                b.GetBufferSize(),
            ))
            .into_owned()
        });
        tracing::warn!(error = %e, text = text.unwrap_or_default(), "card compare batch: compile failed");
        return None;
    }
    code
}

/// The host's pipelines, plain and with `SNAP`, compiled at first use.
pub(crate) fn pipes(snap: bool) -> Option<&'static Pipes> {
    static PLAIN: OnceLock<Option<Pipes>> = OnceLock::new();
    static SNAPPED: OnceLock<Option<Pipes>> = OnceLock::new();
    let make = || {
        let host = crate::host::host()?;
        let base = if snap {
            format!("#define SNAP 1\n{CARD_COMPARE_BATCH}")
        } else {
            CARD_COMPARE_BATCH.to_string()
        };
        let made = Pipes::compile(&host.device, &crate::fetch_check::compare_source(&base));
        if made.is_none() {
            tracing::warn!(
                snap,
                "VICTORY_CARD_COMPARE_BATCH: the batch compare did not compile; the passes stay"
            );
        }
        made
    };
    if snap {
        SNAPPED.get_or_init(make).as_ref()
    } else {
        PLAIN.get_or_init(make).as_ref()
    }
}

/// A recording's heap and job table.
pub(crate) struct Res {
    device: ID3D12Device,
    heap: ID3D12DescriptorHeap,
    step: u32,
    table: ID3D12Resource,
    data: *mut u8,
    jobs: u64,
}

// SAFETY: D3D12 objects and a persistent mapping, used by one recording at a time.
unsafe impl Send for Res {}

static POOL: Mutex<Vec<Res>> = Mutex::new(Vec::new());

impl Res {
    fn make(device: &ID3D12Device, jobs: u64) -> Option<Res> {
        let jobs = jobs.max(1).next_power_of_two().max(2048);
        // SAFETY: plain creations; the upload buffer stays mapped for its life.
        unsafe {
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 2 * MOST_COPIES,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .ok()?;
            let step =
                device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            let mut table: Option<ID3D12Resource> = None;
            device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES {
                        Type: D3D12_HEAP_TYPE_UPLOAD,
                        ..Default::default()
                    },
                    D3D12_HEAP_FLAG_NONE,
                    &buffer_desc(jobs * JOB_BYTES),
                    D3D12_RESOURCE_STATE_GENERIC_READ,
                    None,
                    &mut table,
                )
                .ok()?;
            let table = table?;
            let mut data = std::ptr::null_mut();
            table.Map(0, None, Some(&mut data)).ok()?;
            crate::host::name(&table, || "card compare batch jobs".into());
            Some(Res {
                device: device.clone(),
                heap,
                step,
                table,
                data: data.cast(),
                jobs,
            })
        }
    }

    /// One from the pool for `device` holding `jobs`, or a new one.
    fn take(device: &ID3D12Device, jobs: u64) -> Option<Res> {
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        let found = pool
            .iter()
            .position(|r| r.jobs >= jobs && r.device.as_raw() == device.as_raw());
        match found {
            Some(i) => Some(pool.swap_remove(i)),
            None => {
                drop(pool);
                Res::make(device, jobs)
            }
        }
    }
}

/// The [`Res`]es a plan's recordings used, back to the pool when the plan
/// (and its recordings) let it go.
#[derive(Default)]
pub(crate) struct Held(Mutex<Vec<Res>>);

impl Drop for Held {
    fn drop(&mut self) {
        let mut mine = std::mem::take(self.0.get_mut().unwrap_or_else(|e| e.into_inner()));
        POOL.lock()
            .unwrap_or_else(|e| e.into_inner())
            .append(&mut mine);
    }
}

fn buffer_desc(width: u64) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: width,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    }
}

/// One pass of the old path: a copy (index into the copies), its pieces from
/// `first`, the copy's skew and size, the first piece's result dword.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pass {
    pub(crate) copy: u32,
    pub(crate) first: u32,
    pub(crate) pieces: u32,
    pub(crate) skew: u32,
    pub(crate) size: u32,
    pub(crate) at: u32,
}

/// The job table of `passes`: a job per group the old pass dispatched
/// (`pieces`, at most [`MOST_GROUPS`]), in the old order.
pub(crate) fn jobs(passes: &[Pass]) -> Vec<[u32; 8]> {
    let mut out = Vec::with_capacity(
        passes
            .iter()
            .map(|p| p.pieces.min(MOST_GROUPS) as usize)
            .sum(),
    );
    for p in passes {
        for k in 0..p.pieces.min(MOST_GROUPS) {
            out.push([p.copy, p.first + k, p.skew, p.size, (p.at + k) * 4, 0, 0, 0]);
        }
    }
    out
}

/// Passes replaced, dispatches made, recordings that kept the old passes.
static COUNTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// The snap buffer and slots of a compare that keeps what it flags.
pub(crate) type Snap<'a> = (&'a ID3D12Resource, u32, u32);

/// Records `passes` over `copies` (each its bytes and its hash buffer) as
/// one dispatch (more only past [`MOST_GROUPS`] jobs) into `list`, with
/// `mode` as `CARD_COMPARE`'s `compare`. Leaves `list` with the batch's
/// root signature, pipeline and heap. False: nothing recorded, the caller
/// records the old passes.
///
/// # Safety
/// An open list; live buffers; `held` outlives the list's run.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn record(
    list: &ID3D12GraphicsCommandList,
    pipes: &Pipes,
    held: &Held,
    copies: &[(&ID3D12Resource, &ID3D12Resource)],
    passes: &[Pass],
    mode: u32,
    differs: &ID3D12Resource,
    snap: Option<Snap<'_>>,
) -> bool {
    let table = jobs(passes);
    if table.is_empty() {
        return true;
    }
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: the list's own device, into our out value.
    let asked = unsafe { list.GetDevice(&mut device) };
    let (Ok(()), Some(device)) = (asked, device) else {
        COUNTS[2].fetch_add(1, Ordering::Relaxed);
        return false;
    };
    if copies.len() > MOST_COPIES as usize {
        COUNTS[2].fetch_add(1, Ordering::Relaxed);
        return false;
    }
    let Some(res) = Res::take(&device, table.len() as u64) else {
        COUNTS[2].fetch_add(1, Ordering::Relaxed);
        return false;
    };
    // SAFETY: the table holds `res.jobs` jobs and no list reads it (it came
    // from the pool, given back after its last run, or is new).
    unsafe {
        std::ptr::copy_nonoverlapping(
            table.as_ptr().cast::<u8>(),
            res.data,
            table.len() * JOB_BYTES as usize,
        );
        let cpu = res.heap.GetCPUDescriptorHandleForHeapStart();
        let gpu = res.heap.GetGPUDescriptorHandleForHeapStart();
        let at = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: cpu.ptr + i * res.step as usize,
        };
        for (i, (now, hashes)) in copies.iter().enumerate() {
            let words = |r: &ID3D12Resource| (r.GetDesc().Width / 4) as u32;
            device.CreateShaderResourceView(
                *now,
                Some(&D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R32_TYPELESS,
                    ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Buffer: D3D12_BUFFER_SRV {
                            FirstElement: 0,
                            NumElements: words(now),
                            StructureByteStride: 0,
                            Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                        },
                    },
                }),
                at(i),
            );
            device.CreateUnorderedAccessView(
                *hashes,
                None,
                Some(&D3D12_UNORDERED_ACCESS_VIEW_DESC {
                    Format: DXGI_FORMAT_R32_TYPELESS,
                    ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                    Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                        Buffer: D3D12_BUFFER_UAV {
                            FirstElement: 0,
                            NumElements: words(hashes),
                            StructureByteStride: 0,
                            CounterOffsetInBytes: 0,
                            Flags: D3D12_BUFFER_UAV_FLAG_RAW,
                        },
                    },
                }),
                at(MOST_COPIES as usize + i),
            );
        }
        list.SetDescriptorHeaps(&[Some(res.heap.clone())]);
        list.SetComputeRootSignature(&pipes.root);
        list.SetPipelineState(&pipes.pso);
        list.SetComputeRootShaderResourceView(P_JOBS, res.table.GetGPUVirtualAddress());
        list.SetComputeRootUnorderedAccessView(P_DIFFERS, differs.GetGPUVirtualAddress());
        list.SetComputeRootDescriptorTable(P_NOWS, gpu);
        list.SetComputeRootDescriptorTable(
            P_HASHES,
            D3D12_GPU_DESCRIPTOR_HANDLE {
                ptr: gpu.ptr + u64::from(MOST_COPIES) * u64::from(res.step),
            },
        );
        let (snap_base, snap_slots) = match snap {
            Some((buffer, base, slots)) => {
                list.SetComputeRootUnorderedAccessView(P_SNAPS, buffer.GetGPUVirtualAddress());
                (base, slots)
            }
            None => (0, 0),
        };
        let total = table.len() as u32;
        let mut base = 0u32;
        while base < total {
            let count = (total - base).min(MOST_GROUPS);
            let constants = [base, count, mode, snap_base, snap_slots];
            list.SetComputeRoot32BitConstants(P_CONSTANTS, 5, constants.as_ptr().cast(), 0);
            list.Dispatch(count, 1, 1);
            COUNTS[1].fetch_add(1, Ordering::Relaxed);
            base += count;
        }
    }
    COUNTS[0].fetch_add(passes.len() as u64, Ordering::Relaxed);
    held.0.lock().unwrap_or_else(|e| e.into_inner()).push(res);
    true
}

/// One line a frame while the switch is on or anything was batched.
pub(crate) fn line(frames: f64) {
    let c = COUNTS.each_ref().map(|a| a.swap(0, Ordering::Relaxed));
    if frames <= 0.0 || (c == [0; 3] && !on()) {
        return;
    }
    tracing::info!(
        "card compare batch per frame (VICTORY_CARD_COMPARE_BATCH={}): {:.1} passes in {:.1} dispatches, {:.2} recordings kept their passes",
        u8::from(on()),
        c[0] as f64 / frames,
        c[1] as f64 / frames,
        c[2] as f64 / frames,
    );
}

#[cfg(all(test, windows))]
#[path = "card_compare_batch_tests.rs"]
mod tests;
