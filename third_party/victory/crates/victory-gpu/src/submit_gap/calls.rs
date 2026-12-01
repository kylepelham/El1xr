//! `VICTORY_SUBMIT_GAP=1` without `VICTORY_GPU_COST`: every
//! `ExecuteCommandLists` on the host queue made through [`execute`] gets a
//! timestamp list of ours before and after its lists, in the same call. The
//! lists are recorded once, a pair per slot of a ring; a slot is used again
//! once its last run's stamps were read back. The card's clock then gives,
//! call by call, when the card began and ended each call; the CPU time of
//! the call moved onto the card's clock (`GetClockCalibration`) cuts the gap
//! before it into nothing sent and sent, not started ([`super::split_gap`]).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::Interface;

use super::{Between, qpc, qpc_frequency};

/// Slots of the ring: calls in the air at most.
const SLOTS: usize = 1024;

/// Written over read stamps.
const UNWRITTEN: u64 = u64::MAX;

struct Ring {
    begin: Vec<ID3D12CommandList>,
    end: Vec<ID3D12CommandList>,
    /// `2 * SLOTS` stamps, mapped for good.
    _back: ID3D12Resource,
    data: usize,
    _heap: ID3D12QueryHeap,
    _allocator: ID3D12CommandAllocator,
}

// SAFETY: free-threaded D3D12 objects; the mapped stamps are read under
// `STATE`'s lock.
unsafe impl Send for Ring {}
// SAFETY: as above.
unsafe impl Sync for Ring {}

/// A call in the air: its slot, CPU time, what went to the queue since the
/// call before.
struct Call {
    slot: usize,
    qpc: u64,
    between: Between,
}

/// A call read back: CPU time, the card's begin and end, what lay before it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Done {
    pub qpc: u64,
    pub begin: u64,
    pub end: u64,
    pub between: Between,
}

struct State {
    next: usize,
    pending: VecDeque<Call>,
    done: Vec<Done>,
}

static STATE: Mutex<State> = Mutex::new(State {
    next: 0,
    pending: VecDeque::new(),
    done: Vec::new(),
});

/// Since the last line: calls sent without stamps (ring full or not made).
static UNSTAMPED: AtomicU64 = AtomicU64::new(0);

fn ring() -> Option<&'static Ring> {
    static RING: OnceLock<Option<Ring>> = OnceLock::new();
    RING.get_or_init(|| {
        let made = make();
        if made.is_none() {
            tracing::warn!(
                "submit gap: no timestamp ring; calls go unstamped (VICTORY_SUBMIT_GAP)"
            );
        }
        made
    })
    .as_ref()
}

fn make() -> Option<Ring> {
    let device = &crate::host::host()?.device;
    let n = (SLOTS * 2) as u32;
    let mut heap: Option<ID3D12QueryHeap> = None;
    let mut back: Option<ID3D12Resource> = None;
    // SAFETY: plain object creation and recording of lists of our own.
    unsafe {
        device
            .CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC {
                    Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                    Count: n,
                    NodeMask: 0,
                },
                &mut heap,
            )
            .ok()?;
        device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_READBACK,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: u64::from(n) * 8,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut back,
            )
            .ok()?;
        let (heap, back) = (heap?, back?);
        let mut data = std::ptr::null_mut();
        back.Map(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }), Some(&mut data))
            .ok()?;
        std::slice::from_raw_parts_mut(data.cast::<u64>(), n as usize).fill(UNWRITTEN);
        let allocator: ID3D12CommandAllocator = device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            .ok()?;
        let mut begin = Vec::with_capacity(SLOTS);
        let mut end = Vec::with_capacity(SLOTS);
        for i in 0..SLOTS as u32 {
            let b: ID3D12GraphicsCommandList = device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
                .ok()?;
            b.EndQuery(&heap, D3D12_QUERY_TYPE_TIMESTAMP, 2 * i);
            b.Close().ok()?;
            let e: ID3D12GraphicsCommandList = device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
                .ok()?;
            e.EndQuery(&heap, D3D12_QUERY_TYPE_TIMESTAMP, 2 * i + 1);
            e.ResolveQueryData(
                &heap,
                D3D12_QUERY_TYPE_TIMESTAMP,
                2 * i,
                2,
                &back,
                u64::from(2 * i) * 8,
            );
            e.Close().ok()?;
            begin.push(b.cast().ok()?);
            end.push(e.cast().ok()?);
        }
        Some(Ring {
            begin,
            end,
            _back: back,
            data: data as usize,
            _heap: heap,
            _allocator: allocator,
        })
    }
}

impl Ring {
    /// Slot `i`'s stamps once both were written back; they are cleared.
    fn read(&self, i: usize) -> Option<(u64, u64)> {
        let p = self.data as *mut u64;
        // SAFETY: the mapped read-back buffer of `2 * SLOTS` stamps; the
        // card writes a slot only while it is pending.
        unsafe {
            let e = std::ptr::read_volatile(p.add(2 * i + 1));
            let b = std::ptr::read_volatile(p.add(2 * i));
            if e == UNWRITTEN || b == UNWRITTEN {
                return None;
            }
            std::ptr::write_volatile(p.add(2 * i), UNWRITTEN);
            std::ptr::write_volatile(p.add(2 * i + 1), UNWRITTEN);
            Some((b, e))
        }
    }
}

fn harvest(ring: &Ring, state: &mut State) {
    while let Some(c) = state.pending.front() {
        let Some((begin, end)) = ring.read(c.slot) else {
            break;
        };
        state.done.push(Done {
            qpc: c.qpc,
            begin,
            end,
            between: c.between,
        });
        state.pending.pop_front();
    }
}

/// `ExecuteCommandLists` of `lists` on `queue` (the host queue), between a
/// pair of stamps when the switch is on and a slot is free.
///
/// # Safety
/// As `ExecuteCommandLists`: closed lists the caller may send now.
pub(crate) unsafe fn execute(queue: &ID3D12CommandQueue, lists: &[Option<ID3D12CommandList>]) {
    if !super::on() {
        // SAFETY: as the caller says.
        unsafe { queue.ExecuteCommandLists(lists) };
        return;
    }
    super::sent(lists);
    let Some(ring) = ring() else {
        UNSTAMPED.fetch_add(1, Ordering::Relaxed);
        // SAFETY: as the caller says.
        unsafe { queue.ExecuteCommandLists(lists) };
        return;
    };
    // Held across the call so the calls go to the queue in the order of
    // `pending`.
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    harvest(ring, &mut state);
    let between = super::between_now();
    if state.pending.len() >= SLOTS {
        drop(state);
        UNSTAMPED.fetch_add(1, Ordering::Relaxed);
        // SAFETY: as the caller says.
        unsafe { queue.ExecuteCommandLists(lists) };
        return;
    }
    let slot = state.next;
    state.next = (slot + 1) % SLOTS;
    let mut all = Vec::with_capacity(lists.len() + 2);
    all.push(Some(ring.begin[slot].clone()));
    all.extend_from_slice(lists);
    all.push(Some(ring.end[slot].clone()));
    let t = qpc();
    // SAFETY: as the caller says; the ring's lists are closed and this slot's
    // last run was read back.
    unsafe { queue.ExecuteCommandLists(&all) };
    state.pending.push_back(Call {
        slot,
        qpc: t,
        between,
    });
}

/// Calls read back since the last line, and calls sent unstamped.
pub(crate) fn take() -> (Vec<Done>, u64) {
    let unstamped = UNSTAMPED.swap(0, Ordering::Relaxed);
    let Some(ring) = ring() else {
        return (Vec::new(), unstamped);
    };
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    harvest(ring, &mut state);
    (std::mem::take(&mut state.done), unstamped)
}

/// The card's clock against QPC now: (card ticks, QPC ticks, card ticks a
/// second).
pub(crate) fn calibration() -> Option<(u64, u64, u64, u64)> {
    let host = crate::host::host()?;
    let (mut gpu, mut cpu) = (0u64, 0u64);
    // SAFETY: plain queries on our queue.
    unsafe {
        host.queue().GetClockCalibration(&mut gpu, &mut cpu).ok()?;
        let f = host.queue().GetTimestampFrequency().ok()?;
        Some((gpu, cpu, f.max(1), qpc_frequency()))
    }
}
