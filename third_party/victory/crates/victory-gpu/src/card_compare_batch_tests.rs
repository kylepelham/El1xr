//! `VICTORY_CARD_COMPARE_BATCH`: the batch against the old passes of
//! `CARD_COMPARE`, on WARP, bit for bit, over two copies of different skew
//! and size: hashes stored (mode 0), compare (1, with `HASH_AT`), compare
//! and store with snaps (2, `SNAP`). And a batch made wrong on purpose (one
//! pass a piece off) must not pass the same check.

use super::*;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

const RESULTS: u64 = 1 << 16;
const HASH_AT: u64 = RESULTS;
const SNAP_SLOTS: u32 = 16;
const SNAP_BYTES: u64 = 65_536 + SNAP_SLOTS as u64 * 65_568;

struct Warp {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    done: u64,
}

impl Warp {
    fn new() -> Option<Warp> {
        // SAFETY: plain DXGI and D3D12 creations.
        unsafe {
            crate::test_d3d12_debug::enable();
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
            let adapter: IDXGIAdapter = factory.EnumWarpAdapter().ok()?;
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).ok()?;
            let device = device?;
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .ok()?;
            let allocator: ID3D12CommandAllocator = device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .ok()?;
            let list: ID3D12GraphicsCommandList = device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
                .ok()?;
            list.Close().ok()?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
            Some(Warp {
                device,
                queue,
                allocator,
                list,
                fence,
                done: 0,
            })
        }
    }

    /// A buffer in PC memory the card reads and writes, mapped.
    fn buffer(&self, bytes: u64) -> (ID3D12Resource, *mut u8) {
        let mut out: Option<ID3D12Resource> = None;
        // SAFETY: plain creation and a persistent mapping.
        unsafe {
            let mut desc = buffer_desc(bytes);
            desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
            self.device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES {
                        Type: D3D12_HEAP_TYPE_CUSTOM,
                        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
                        MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
                        ..Default::default()
                    },
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut out,
                )
                .unwrap();
            let out = out.unwrap();
            let mut data = std::ptr::null_mut();
            out.Map(0, None, Some(&mut data)).unwrap();
            std::ptr::write_bytes(data.cast::<u8>(), 0, bytes as usize);
            (out, data.cast())
        }
    }

    /// Records with `body` and runs the list to its end.
    fn run(&mut self, body: impl FnOnce(&ID3D12GraphicsCommandList)) {
        // SAFETY: the list's last run finished (waited for below).
        unsafe {
            self.allocator.Reset().unwrap();
            self.list.Reset(&self.allocator, None).unwrap();
            body(&self.list);
            self.list.Close().unwrap();
            self.queue
                .ExecuteCommandLists(&[Some(self.list.cast().unwrap())]);
            self.done += 1;
            self.queue.Signal(&self.fence, self.done).unwrap();
            let event = CreateEventW(None, false, false, None).unwrap();
            self.fence.SetEventOnCompletion(self.done, event).unwrap();
            WaitForSingleObject(event, INFINITE);
        }
    }
}

/// The old compare's pipeline, as `host_card` compiles it.
fn old(device: &ID3D12Device, source: &str) -> (ID3D12RootSignature, ID3D12PipelineState) {
    let code = compile_cs(source).expect("CARD_COMPARE compiles");
    // SAFETY: the blob's own bytes, with the root signature inside.
    unsafe {
        let bytes =
            std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes).unwrap();
        let pso = device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: bytes.as_ptr().cast(),
                    BytecodeLength: bytes.len(),
                },
                ..Default::default()
            })
            .unwrap();
        (root, pso)
    }
}

/// One side's buffers: a hash buffer per copy, the results, the snaps.
struct Side {
    hashes: Vec<(ID3D12Resource, *mut u8)>,
    differs: (ID3D12Resource, *mut u8),
    snaps: (ID3D12Resource, *mut u8),
}

impl Side {
    fn new(warp: &Warp, copies: &[(u32, u32)]) -> Side {
        Side {
            hashes: copies
                .iter()
                .map(|&(size, _)| warp.buffer(u64::from(size / 65_536 + 2) * 16))
                .collect(),
            differs: warp.buffer(2 * RESULTS),
            snaps: warp.buffer(SNAP_BYTES),
        }
    }

    fn bytes(&self, at: usize, len: usize) -> Vec<u8> {
        // SAFETY: mapped, and the card is done with it.
        unsafe { std::slice::from_raw_parts(self.differs.1.add(at), len).to_vec() }
    }

    fn hash_bytes(&self) -> Vec<Vec<u8>> {
        self.hashes
            .iter()
            .map(|(r, p)| {
                // SAFETY: as above.
                unsafe { std::slice::from_raw_parts(*p, r.GetDesc().Width as usize).to_vec() }
            })
            .collect()
    }

    /// Each result dword with a snap slot, mapped to the bytes in its slot
    /// (slots are taken in the order groups get there, which may differ).
    fn snapped(&self, dwords: usize) -> Vec<(u32, Option<Vec<u8>>)> {
        // SAFETY: as above.
        unsafe {
            let d = std::slice::from_raw_parts(self.differs.1.cast::<u32>(), dwords);
            d.iter()
                .map(|&flag| {
                    let bytes = (flag >= 2).then(|| {
                        let slot = ((flag - 2) & (SNAP_SLOTS - 1)) as usize;
                        std::slice::from_raw_parts(self.snaps.1.add(65_536 + slot * 65_568), 65_568)
                            .to_vec()
                    });
                    (flag.min(2), bytes)
                })
                .collect()
        }
    }
}

/// Copies: (size, skew). Passes over them, some joined, some apart, in the
/// order a plan lists them; no piece twice.
fn layout() -> (Vec<(u32, u32)>, Vec<Pass>) {
    let copies = vec![(10 * 65_536, 4096), (6 * 65_536, 0)];
    let pass = |copy: u32, first: u32, pieces: u32, at: u32| {
        let (size, skew) = copies[copy as usize];
        Pass {
            copy,
            first,
            pieces,
            skew,
            size,
            at,
        }
    };
    let passes = vec![
        pass(0, 0, 2, 0),
        pass(1, 0, 1, 2),
        pass(0, 3, 1, 3),
        pass(1, 2, 3, 4),
        pass(0, 5, 2, 7),
        pass(0, 8, 2, 9),
        pass(1, 5, 1, 11),
    ];
    (copies, passes)
}

/// Records the old passes (`batch` false) or the batch into one side.
#[allow(clippy::too_many_arguments)]
fn record_side(
    warp: &mut Warp,
    nows: &[(ID3D12Resource, *mut u8)],
    side: &Side,
    passes: &[Pass],
    mode: u32,
    snap: bool,
    old_pipe: &(ID3D12RootSignature, ID3D12PipelineState),
    batch: Option<(&Pipes, &Held)>,
) {
    let snap_args = snap.then_some((&side.snaps.0, 0u32, SNAP_SLOTS));
    warp.run(|list| unsafe {
        match batch {
            Some((pipes, held)) => {
                let copies: Vec<(&ID3D12Resource, &ID3D12Resource)> = nows
                    .iter()
                    .zip(&side.hashes)
                    .map(|(n, h)| (&n.0, &h.0))
                    .collect();
                assert!(record(
                    list,
                    pipes,
                    held,
                    &copies,
                    passes,
                    mode,
                    &side.differs.0,
                    snap_args
                ));
            }
            None => {
                list.SetComputeRootSignature(&old_pipe.0);
                list.SetPipelineState(&old_pipe.1);
                list.SetComputeRootUnorderedAccessView(3, side.differs.0.GetGPUVirtualAddress());
                if snap {
                    list.SetComputeRootUnorderedAccessView(4, side.snaps.0.GetGPUVirtualAddress());
                }
                for p in passes {
                    let c = [
                        p.first,
                        p.skew,
                        p.size,
                        p.pieces,
                        p.at * 4,
                        mode,
                        0,
                        if snap { SNAP_SLOTS } else { 0 },
                    ];
                    list.SetComputeRoot32BitConstants(
                        0,
                        if snap { 8 } else { 6 },
                        c.as_ptr().cast(),
                        0,
                    );
                    list.SetComputeRootShaderResourceView(
                        1,
                        nows[p.copy as usize].0.GetGPUVirtualAddress(),
                    );
                    list.SetComputeRootUnorderedAccessView(
                        2,
                        side.hashes[p.copy as usize].0.GetGPUVirtualAddress(),
                    );
                    list.Dispatch(p.pieces.min(65_535), 1, 1);
                }
            }
        }
    });
}

/// Runs mode 0, a change in three pieces, mode 1, then mode 2 with snaps,
/// on both sides; returns (what differs between them, if anything).
fn compare_paths(wrong: bool) -> Option<Vec<String>> {
    let mut warp = Warp::new()?;
    let (copies, passes) = layout();
    let mut batch_passes = passes.clone();
    if wrong {
        batch_passes[3].first += 1;
    }
    let with_hash = |s: &str| format!("#define HASH_AT {HASH_AT}u\n{s}");
    let old_plain = old(&warp.device, &with_hash(crate::host::CARD_COMPARE));
    let old_snap = old(
        &warp.device,
        &with_hash(&format!("#define SNAP 1\n{}", crate::host::CARD_COMPARE)),
    );
    let new_plain =
        Pipes::compile(&warp.device, &with_hash(CARD_COMPARE_BATCH)).expect("the batch compiles");
    let new_snap = Pipes::compile(
        &warp.device,
        &with_hash(&format!("#define SNAP 1\n{CARD_COMPARE_BATCH}")),
    )
    .expect("the batch with SNAP compiles");
    let nows: Vec<(ID3D12Resource, *mut u8)> = copies
        .iter()
        .map(|&(size, _)| warp.buffer(u64::from(size)))
        .collect();
    for (c, (r, p)) in nows.iter().enumerate() {
        // SAFETY: mapped, no list on the card.
        unsafe {
            let s = std::slice::from_raw_parts_mut(*p, r.GetDesc().Width as usize);
            for (i, b) in s.iter_mut().enumerate() {
                *b = ((i.wrapping_mul(31 + c) ^ (i >> 7)) & 0xFF) as u8;
            }
        }
    }
    let reference = Side::new(&warp, &copies);
    let batched = Side::new(&warp, &copies);
    let held = Held::default();
    let mut found = Vec::new();
    let dwords = 12;
    // Mode 0: the hashes stored.
    record_side(
        &mut warp, &nows, &reference, &passes, 0, false, &old_plain, None,
    );
    record_side(
        &mut warp,
        &nows,
        &batched,
        &batch_passes,
        0,
        false,
        &old_plain,
        Some((&new_plain, &held)),
    );
    if reference.hash_bytes() != batched.hash_bytes() {
        found.push("mode 0 hashes".to_string());
    }
    assert!(
        reference
            .hash_bytes()
            .iter()
            .all(|h| h.iter().any(|&b| b != 0))
    );
    // Change a byte in piece 1 of copy 0, piece 2 of copy 1, piece 9 of copy 0.
    // SAFETY: mapped, no list on the card.
    unsafe {
        *nows[0].1.add(65_536 + 128 - 4096) ^= 0xFF;
        *nows[1].1.add(2 * 65_536 + 2048) ^= 0xAA;
        *nows[0].1.add(9 * 65_536 + 16 - 4096) ^= 0x55;
    }
    // Mode 1: compare, with the hashes behind the results.
    record_side(
        &mut warp, &nows, &reference, &passes, 1, false, &old_plain, None,
    );
    record_side(
        &mut warp,
        &nows,
        &batched,
        &batch_passes,
        1,
        false,
        &old_plain,
        Some((&new_plain, &held)),
    );
    let flags = reference.bytes(0, dwords * 4);
    if flags != batched.bytes(0, dwords * 4) {
        found.push("mode 1 flags".to_string());
    }
    if reference.bytes(HASH_AT as usize, dwords * 4) != batched.bytes(HASH_AT as usize, dwords * 4)
    {
        found.push("mode 1 HASH_AT".to_string());
    }
    let flagged: Vec<u32> = flags
        .chunks(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    assert_eq!(
        flagged,
        [0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 1, 0],
        "the old path flags the changed pieces"
    );
    // Mode 2 with snaps: compare, keep what is flagged, store the hashes.
    record_side(
        &mut warp, &nows, &reference, &passes, 2, true, &old_snap, None,
    );
    record_side(
        &mut warp,
        &nows,
        &batched,
        &batch_passes,
        2,
        true,
        &old_snap,
        Some((&new_snap, &held)),
    );
    if reference.snapped(dwords) != batched.snapped(dwords) {
        found.push("mode 2 flags or snapped bytes".to_string());
    }
    if reference.bytes(HASH_AT as usize, dwords * 4) != batched.bytes(HASH_AT as usize, dwords * 4)
    {
        found.push("mode 2 HASH_AT".to_string());
    }
    if reference.hash_bytes() != batched.hash_bytes() {
        found.push("mode 2 hashes".to_string());
    }
    Some(found)
}

#[test]
fn the_batch_is_the_old_passes_bit_for_bit_on_warp() {
    let Some(found) = compare_paths(false) else {
        return;
    };
    assert!(
        found.is_empty(),
        "the batch differs from the old passes: {found:?}"
    );
}

/// The check above sees a batch that hashes one pass's pieces a piece off.
#[test]
fn a_batch_a_piece_off_is_caught() {
    let Some(found) = compare_paths(true) else {
        return;
    };
    assert!(
        !found.is_empty(),
        "a wrong batch passed the bit-for-bit check"
    );
}

#[test]
fn jobs_are_the_old_groups_in_order() {
    let (_, passes) = layout();
    let table = jobs(&passes);
    assert_eq!(
        table.len(),
        passes.iter().map(|p| p.pieces as usize).sum::<usize>()
    );
    assert_eq!(table[0], [0, 0, 4096, 10 * 65_536, 0, 0, 0, 0]);
    assert_eq!(table[1], [0, 1, 4096, 10 * 65_536, 4, 0, 0, 0]);
    assert_eq!(table[2], [1, 0, 0, 6 * 65_536, 8, 0, 0, 0]);
    let big = Pass {
        copy: 0,
        first: 0,
        pieces: 70_000,
        skew: 0,
        size: 0,
        at: 0,
    };
    assert_eq!(
        jobs(&[big]).len(),
        65_535,
        "a pass dispatches at most 65,535 groups, as before"
    );
}

#[test]
fn the_shader_arrays_hold_most_copies() {
    let bound = format!("numDescriptors={MOST_COPIES}");
    assert_eq!(CARD_COMPARE_BATCH.matches(&bound).count(), 4);
    assert_eq!(CARD_COMPARE_BATCH.matches(&format!("[{MOST_COPIES}]")).count(), 2);
}
