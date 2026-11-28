//! What the waits we put between the title's work and a small pass of ours
//! cost on the card: `ROUNDS` times a busy dispatch (standing in for the
//! title's work in flight) and a one-group dispatch of ours (an in-place
//! clamp, a list's end-of-run budget pass), with no barrier between them, a
//! UAV barrier on our pass's own buffer, or a null UAV barrier (every
//! earlier shader write: what `record_clamp_as` and `card_budget::record_end`
//! record today).
//!
//! `cargo test -p victory-gpu --release --lib -- --ignored barrier_cost --nocapture`
//! (the card; take the `gpu` lock).

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::s;

use super::{make_from, uav_barrier};
use crate::host::host;

const BUSY: &str = r#"
#define RS "UAV(u0)"
RWByteAddressBuffer out_buf : register(u0);
[RootSignature(RS)]
[numthreads(256, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint h = id.x;
    [loop] for (uint i = 0; i < 256; i++) { h = h * 1664525u + 1013904223u; }
    if (h == 0x12345678u) { out_buf.Store((id.x & 1023) * 4, h); }
}
"#;

const SMALL: &str = r#"
#define RS "UAV(u0)"
RWByteAddressBuffer words : register(u0);
[RootSignature(RS)]
[numthreads(16, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint v;
    words.InterlockedAdd(id.x * 4, 1u, v);
}
"#;

const ROUNDS: u32 = 300;

fn buffer(device: &ID3D12Device, bytes: u64) -> ID3D12Resource {
    let mut out: Option<ID3D12Resource> = None;
    // SAFETY: a valid buffer description.
    unsafe {
        device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &crate::texpool::buffer_desc(bytes, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                None,
                &mut out,
            )
            .unwrap();
    }
    out.unwrap()
}

fn uav_barrier_on(resource: &ID3D12Resource) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                pResource: std::mem::ManuallyDrop::new(Some(resource.clone())),
            }),
        },
    }
}

#[test]
#[ignore = "a measurement on the card: run it by name with --ignored --nocapture"]
fn barrier_cost() {
    let Some(h) = host() else {
        return;
    };
    let dev = &h.device;
    let busy = make_from(dev, BUSY, s!("busy")).unwrap();
    let small = make_from(dev, SMALL, s!("small")).unwrap();
    let (big, words) = (buffer(dev, 4096), buffer(dev, 256));
    // SAFETY: test-owned objects; each list is waited for before its readback.
    unsafe {
        let queue: ID3D12CommandQueue = dev
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
            .unwrap();
        let freq = queue.GetTimestampFrequency().unwrap() as f64;
        let mut qh: Option<ID3D12QueryHeap> = None;
        dev.CreateQueryHeap(
            &D3D12_QUERY_HEAP_DESC {
                Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                Count: 2,
                NodeMask: 0,
            },
            &mut qh,
        )
        .unwrap();
        let qh = qh.unwrap();
        let mut rb: Option<ID3D12Resource> = None;
        dev.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_READBACK,
                ..Default::default()
            },
            D3D12_HEAP_FLAG_NONE,
            &crate::texpool::buffer_desc(16, D3D12_RESOURCE_FLAG_NONE),
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
            &mut rb,
        )
        .unwrap();
        let rb = rb.unwrap();
        let fence: ID3D12Fence = dev.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let mut value = 0u64;
        let mut run = |variant: u32, groups: u32| -> f64 {
            let alloc: ID3D12CommandAllocator = dev
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .unwrap();
            let list: ID3D12GraphicsCommandList = dev
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
                .unwrap();
            list.EndQuery(&qh, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            for _ in 0..ROUNDS {
                list.SetComputeRootSignature(&busy.root);
                list.SetPipelineState(&busy.pso);
                list.SetComputeRootUnorderedAccessView(0, big.GetGPUVirtualAddress());
                list.Dispatch(groups, 1, 1);
                if variant == 4 {
                    continue;
                }
                match variant {
                    1 => list.ResourceBarrier(&[uav_barrier_on(&words)]),
                    2 => list.ResourceBarrier(&[uav_barrier()]),
                    3 => list.ResourceBarrier(&[uav_barrier(), uav_barrier_on(&words)]),
                    _ => {}
                }
                list.SetComputeRootSignature(&small.root);
                list.SetPipelineState(&small.pso);
                list.SetComputeRootUnorderedAccessView(0, words.GetGPUVirtualAddress());
                list.Dispatch(1, 1, 1);
            }
            list.EndQuery(&qh, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            list.ResolveQueryData(&qh, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &rb, 0);
            list.Close().unwrap();
            queue.ExecuteCommandLists(&[Some(windows::core::Interface::cast(&list).unwrap())]);
            value += 1;
            queue.Signal(&fence, value).unwrap();
            while fence.GetCompletedValue() < value {
                std::thread::yield_now();
            }
            let mut ptr = std::ptr::null_mut();
            rb.Map(0, None, Some(&mut ptr)).unwrap();
            let ts = std::slice::from_raw_parts(ptr.cast::<u64>(), 2);
            let ms = (ts[1] - ts[0]) as f64 / freq * 1e3;
            rb.Unmap(0, None);
            ms
        };
        let names = [
            "no barrier before our pass",
            "UAV barrier on our pass's buffer",
            "null UAV barrier (today)",
            "null + our buffer's",
            "busy work alone (no pass of ours)",
        ];
        for groups in [170u32, 680] {
            eprintln!(
                "\n=== {ROUNDS} rounds: busy dispatch of {groups} groups, then a one-group pass of ours ==="
            );
            for v in [4u32, 0, 1, 2, 3] {
                let mut t: Vec<f64> = (0..7).map(|_| run(v, groups)).collect();
                t.sort_by(f64::total_cmp);
                eprintln!(
                    "{:<36} median {:7.3} ms  min {:7.3} ms  ({:5.2} us a round)",
                    names[v as usize],
                    t[3],
                    t[0],
                    t[3] * 1e3 / f64::from(ROUNDS)
                );
            }
        }
    }
}
