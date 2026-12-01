//! (worldstream, #26) What one `UpdateTileMappings` costs on the card, the
//! title not running: alone, with the flag that says no work in flight
//! touches the tiles, with ranges joined, and beside what the loading bundle
//! runs at the same time (the texture block thread's `CreateHeap` +
//! `MakeResident` + wait, a heap made and dropped, placed textures made,
//! other threads mapping, copies running on the same queue).
//!
//! Run by name, alone, under the `gpu` lock, no game:
//! `VICTORY_TILES_TEST_CARD=1 cargo test -p victory-gpu --release --lib tiles::bench -- --ignored --nocapture --test-threads=1`
//! Without `VICTORY_TILES_TEST_CARD=1` it does nothing. It sends only tile
//! mappings and copies of a few megabytes; every wait is bounded.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Interface;

const HEAP_TILES: u32 = super::HEAP_TILES;
const TEXTURES: usize = 120;
const SIDE: u32 = 2048;
const LEVELS: u16 = 12;

struct Card {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
}

// SAFETY: D3D12 devices and queues are free-threaded.
unsafe impl Send for Card {}
unsafe impl Sync for Card {}

fn card() -> Option<Arc<Card>> {
    if !std::env::var_os("VICTORY_TILES_TEST_CARD").is_some_and(|v| v == "1") {
        eprintln!("VICTORY_TILES_TEST_CARD=1 not set: the bench runs only on the card; skipped");
        return None;
    }
    // SAFETY: plain object creation.
    unsafe {
        let mut device: Option<ID3D12Device> = None;
        crate::no_card::D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).ok()?;
        let device = device?;
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
            .ok()?;
        Some(Arc::new(Card { device, queue }))
    }
}

fn heap(device: &ID3D12Device, flags: D3D12_HEAP_FLAGS) -> ID3D12Heap {
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: u64::from(HEAP_TILES) * super::TILE,
        Properties: D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES | flags,
    };
    let mut made: Option<ID3D12Heap> = None;
    // SAFETY: plain creation.
    unsafe { device.CreateHeap(&desc, &mut made) }.expect("a heap");
    made.expect("a heap")
}

fn desc(reserved: bool) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(SIDE),
        Height: SIDE,
        DepthOrArraySize: 1,
        MipLevels: LEVELS,
        Format: DXGI_FORMAT_BC7_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: if reserved {
            D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE
        } else {
            D3D12_TEXTURE_LAYOUT_UNKNOWN
        },
        ..Default::default()
    }
}

/// A reserved texture and its standard levels' tiles and packed tiles.
fn reserved(device: &ID3D12Device) -> (ID3D12Resource, Vec<u32>, u32) {
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation.
    unsafe {
        device.CreateReservedResource(&desc(true), D3D12_RESOURCE_STATE_COPY_DEST, None, &mut made)
    }
    .expect("reserved");
    let texture = made.expect("reserved");
    let tiled = super::Tiled::make(device, &texture, u32::from(LEVELS)).expect("tiling");
    let standard = tiled.standard.clone();
    let packed = tiled.packed;
    drop(tiled);
    (texture, standard, packed)
}

/// How one texture's levels are named in the call.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Shape {
    /// As `map_locked` does: a region a level, a range a level.
    PerLevel,
    /// One region from level 1's first tile over every level after it,
    /// one range (the tiles taken in one run).
    Joined,
}

struct Set {
    textures: Vec<(ID3D12Resource, Vec<u32>, u32)>,
    heaps: Vec<ID3D12Heap>,
}

fn set(device: &ID3D12Device, mappers: usize) -> Vec<Set> {
    (0..mappers)
        .map(|_| Set {
            textures: (0..TEXTURES).map(|_| reserved(device)).collect(),
            heaps: (0..12)
                .map(|_| heap(device, D3D12_HEAP_FLAG_NONE))
                .collect(),
        })
        .collect()
}

/// Maps levels 1.. of every texture of `set` (as a texture made level by
/// level holds its smaller levels), one call a texture, then takes every
/// mapping away again (one call a texture, not timed). The microseconds
/// of each mapping call.
fn burst(
    queue: &ID3D12CommandQueue,
    set: &Set,
    shape: Shape,
    flags: D3D12_TILE_MAPPING_FLAGS,
    serial: bool,
) -> Vec<u64> {
    let mut times = Vec::with_capacity(set.textures.len());
    let (mut heap_at, mut tile) = (0usize, 0u32);
    for (texture, standard, packed) in &set.textures {
        let tiles: u32 = standard[1..].iter().sum::<u32>() + packed;
        if tile + tiles > HEAP_TILES {
            heap_at += 1;
            tile = 0;
        }
        let heap = &set.heaps[heap_at % set.heaps.len()];
        let mut coords = Vec::new();
        let mut sizes = Vec::new();
        let (mut starts, mut counts) = (Vec::new(), Vec::new());
        match shape {
            Shape::PerLevel => {
                let mut at = tile;
                for (level, &n) in standard.iter().enumerate().skip(1) {
                    coords.push(D3D12_TILED_RESOURCE_COORDINATE {
                        Subresource: level as u32,
                        ..Default::default()
                    });
                    sizes.push(D3D12_TILE_REGION_SIZE {
                        NumTiles: n,
                        ..Default::default()
                    });
                    starts.push(at);
                    counts.push(n);
                    at += n;
                }
                if *packed > 0 {
                    coords.push(D3D12_TILED_RESOURCE_COORDINATE {
                        Subresource: standard.len() as u32,
                        ..Default::default()
                    });
                    sizes.push(D3D12_TILE_REGION_SIZE {
                        NumTiles: *packed,
                        ..Default::default()
                    });
                    starts.push(at);
                    counts.push(*packed);
                }
            }
            Shape::Joined => {
                coords.push(D3D12_TILED_RESOURCE_COORDINATE {
                    Subresource: 1,
                    ..Default::default()
                });
                sizes.push(D3D12_TILE_REGION_SIZE {
                    NumTiles: tiles,
                    ..Default::default()
                });
                starts.push(tile);
                counts.push(tiles);
            }
        }
        let range_flags = vec![D3D12_TILE_RANGE_FLAG_NONE; starts.len()];
        let began = Instant::now();
        let held = serial.then(|| SERIAL.lock().unwrap_or_else(|e| e.into_inner()));
        // SAFETY: a live reserved texture and heap; arrays of the lengths named.
        unsafe {
            queue.UpdateTileMappings(
                texture,
                coords.len() as u32,
                Some(coords.as_ptr()),
                Some(sizes.as_ptr()),
                heap,
                starts.len() as u32,
                Some(range_flags.as_ptr()),
                Some(starts.as_ptr()),
                Some(counts.as_ptr()),
                flags,
            );
        }
        drop(held);
        times.push(began.elapsed().as_micros() as u64);
        tile += tiles;
    }
    times
}

/// Takes every mapping of `set` away again (one call a texture).
fn unmap(queue: &ID3D12CommandQueue, set: &Set) {
    for (texture, standard, packed) in &set.textures {
        let tiles: u32 = standard[1..].iter().sum::<u32>() + packed;
        let coord = D3D12_TILED_RESOURCE_COORDINATE {
            Subresource: 1,
            ..Default::default()
        };
        let size = D3D12_TILE_REGION_SIZE {
            NumTiles: tiles,
            ..Default::default()
        };
        let null = D3D12_TILE_RANGE_FLAG_NULL;
        // SAFETY: as above; a NULL range takes the mappings away.
        unsafe {
            queue.UpdateTileMappings(
                texture,
                1,
                Some(&coord),
                Some(&size),
                None,
                1,
                Some(&null),
                None,
                Some(&tiles),
                D3D12_TILE_MAPPING_FLAG_NONE,
            );
        }
    }
}

struct Fenced {
    fence: ID3D12Fence,
    event: HANDLE,
    value: u64,
}

impl Fenced {
    fn new(device: &ID3D12Device) -> Fenced {
        // SAFETY: plain creation.
        unsafe {
            Fenced {
                fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap(),
                event: CreateEventW(None, false, false, None).unwrap(),
                value: 0,
            }
        }
    }

    /// Waits (at most 1.5 s) for everything on `queue` so far.
    fn drain(&mut self, queue: &ID3D12CommandQueue) {
        self.value += 1;
        // SAFETY: our fence and event.
        unsafe {
            queue.Signal(&self.fence, self.value).unwrap();
            self.fence
                .SetEventOnCompletion(self.value, self.event)
                .unwrap();
            assert_eq!(
                WaitForSingleObject(self.event, 1500),
                WAIT_OBJECT_0,
                "the queue did not finish in 1.5 s"
            );
        }
    }
}

/// What runs beside the mapping threads.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Beside {
    Nothing,
    /// The texture block thread: a 64 MiB heap made not resident,
    /// `MakeResident`, a copy on a queue of its own waited for; eight kept,
    /// the oldest released.
    Blocks,
    /// A 64 MiB heap made (resident) and released, in a loop.
    Heaps,
    /// Four threads making placed textures in heaps and releasing them
    /// (texture heaps on the prepare threads).
    Placed,
}

/// How the mapping calls and the kernel memory work beside them meet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Gate {
    /// Not at all.
    Free,
    /// One lock: every mapping call, and every `CreateHeap` +
    /// `MakeResident` (or placed texture made) beside, holds it.
    Lock,
    /// One thread maps every set in turn (nothing beside waits).
    Seq,
}

static SERIAL: Mutex<()> = Mutex::new(());

/// Runs `f`, the kernel memory work beside, under `gate`.
fn gated<R>(gate: Gate, f: impl FnOnce() -> R) -> R {
    let began = Instant::now();
    let out = gated_inner(gate, f);
    BESIDE_US.fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
    out
}

static BESIDE_US: AtomicU64 = AtomicU64::new(0);

fn gated_inner<R>(gate: Gate, f: impl FnOnce() -> R) -> R {
    match gate {
        Gate::Free | Gate::Seq => f(),
        Gate::Lock => {
            let _held = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
            f()
        }
    }
}

fn beside(card: Arc<Card>, what: Beside, gate: Gate, stop: Arc<AtomicBool>) -> Vec<std::thread::JoinHandle<u64>> {
    let threads = if what == Beside::Placed { 4 } else { 1 };
    (0..threads)
        .map(|_| {
            let (card, stop) = (card.clone(), stop.clone());
            std::thread::spawn(move || beside_one(&card, what, gate, &stop))
        })
        .collect()
}

fn beside_one(card: &Card, what: Beside, gate: Gate, stop: &AtomicBool) -> u64 {
    let device = &card.device;
    let mut n = 0u64;
    match what {
        Beside::Nothing => {}
        Beside::Blocks => {
            // SAFETY: plain creation and a copy between buffers of ours.
            unsafe {
                let queue: ID3D12CommandQueue = device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                        Type: D3D12_COMMAND_LIST_TYPE_COPY,
                        ..Default::default()
                    })
                    .unwrap();
                let (list, _keep) = copy_list(device, D3D12_COMMAND_LIST_TYPE_COPY, 256);
                let mut fenced = Fenced::new(device);
                let mut kept = std::collections::VecDeque::new();
                while !stop.load(Ordering::Relaxed) {
                    let made = gated(gate, || {
                        let made = heap(device, D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT | D3D12_HEAP_FLAG_CREATE_NOT_ZEROED);
                        let pageable: ID3D12Pageable = made.cast().unwrap();
                        device.MakeResident(&[Some(pageable)]).unwrap();
                        made
                    });
                    queue.ExecuteCommandLists(&[Some(list.clone())]);
                    fenced.drain(&queue);
                    kept.push_back(made);
                    if kept.len() > 8 {
                        let old = kept.pop_front();
                        gated(gate, || drop(old));
                    }
                    n += 1;
                }
            }
        }
        Beside::Heaps => {
            while !stop.load(Ordering::Relaxed) {
                let made = gated(gate, || heap(device, D3D12_HEAP_FLAG_NONE));
                gated(gate, || drop(made));
                n += 1;
            }
        }
        Beside::Placed => {
            let block = heap(device, D3D12_HEAP_FLAG_NONE);
            let plain = desc(false);
            // SAFETY: plain query.
            let info = unsafe { device.GetResourceAllocationInfo(0, &[plain]) };
            while !stop.load(Ordering::Relaxed) {
                let mut made = Vec::new();
                let mut at = 0u64;
                while at + info.SizeInBytes <= u64::from(HEAP_TILES) * super::TILE {
                    let mut t: Option<ID3D12Resource> = None;
                    // SAFETY: a texture placed inside the heap, aligned.
                    gated(gate, || unsafe {
                        device.CreatePlacedResource(&block, at, &plain, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut t)
                    })
                    .unwrap();
                    made.push(t);
                    at += info.SizeInBytes.next_multiple_of(info.Alignment);
                    n += 1;
                }
            }
        }
    }
    n
}

/// A closed list copying `bytes` between two buffers of its own.
fn copy_list(
    device: &ID3D12Device,
    kind: D3D12_COMMAND_LIST_TYPE,
    bytes: u64,
) -> (
    ID3D12CommandList,
    (ID3D12CommandAllocator, [ID3D12Resource; 2]),
) {
    let buffer = || {
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe {
            device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES {
                        Type: D3D12_HEAP_TYPE_DEFAULT,
                        ..Default::default()
                    },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                        Width: bytes,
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
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut made,
                )
                .unwrap();
        }
        made.unwrap()
    };
    let (a, b) = (buffer(), buffer());
    // SAFETY: plain creation and recording.
    unsafe {
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).unwrap();
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, kind, &allocator, None).unwrap();
        list.CopyBufferRegion(&b, 0, &a, 0, bytes);
        list.Close().unwrap();
        (list.cast().unwrap(), (allocator, [a, b]))
    }
}

#[derive(Default)]
struct Pooled {
    times: Vec<u64>,
    wall: Duration,
    beside: u64,
    beside_us: u64,
}

impl Pooled {
    fn line(&mut self, label: &str) {
        let times = &mut self.times;
        times.sort_unstable();
        let n = times.len().max(1);
        let sum = times.iter().sum::<u64>();
        let at = |p: f64| times.get(((n as f64 - 1.0) * p) as usize).copied().unwrap_or(0);
        eprintln!(
            "BENCH {label:<52} calls {:>5} mean {:>7.1} us p50 {:>5} p90 {:>5} p99 {:>6} max {:>7} | in calls >2ms {:>4.0}% | wall/call {:>6.1} us | beside {} ops, {:.0} us an op",
            times.len(),
            sum as f64 / n as f64,
            at(0.5),
            at(0.9),
            at(0.99),
            times.last().copied().unwrap_or(0),
            100.0 * times.iter().filter(|&&t| t > 2000).sum::<u64>() as f64 / sum.max(1) as f64,
            self.wall.as_secs_f64() * 1e6 / n as f64,
            self.beside,
            self.beside_us as f64 / self.beside.max(1) as f64
        );
    }
}

/// One rep: `mappers` threads map their sets (a burst each) while `what`
/// runs beside them under `gate`.
fn rep(card: &Arc<Card>, sets: &Arc<Vec<Set>>, case: &Case, into: &mut Pooled) {
    let stop = Arc::new(AtomicBool::new(false));
    let side = beside(card.clone(), case.beside, case.gate, stop.clone());
    std::thread::sleep(Duration::from_millis(20));
    let began = Instant::now();
    let (shape, flags, serial) = (case.shape, case.flags, case.gate == Gate::Lock);
    let handles: Vec<_> = if case.gate == Gate::Seq {
        let (card, sets, n) = (card.clone(), sets.clone(), case.mappers);
        vec![std::thread::spawn(move || {
            (0..n).flat_map(|m| burst(&card.queue, &sets[m], shape, flags, false)).collect::<Vec<_>>()
        })]
    } else {
        (0..case.mappers)
            .map(|m| {
                let (card, sets) = (card.clone(), sets.clone());
                std::thread::spawn(move || burst(&card.queue, &sets[m], shape, flags, serial))
            })
            .collect()
    };
    into.times.extend(handles.into_iter().flat_map(|h| h.join().unwrap()));
    into.wall += began.elapsed();
    stop.store(true, Ordering::Relaxed);
    into.beside += side.into_iter().map(|h| h.join().unwrap()).sum::<u64>();
    into.beside_us += BESIDE_US.swap(0, Ordering::Relaxed);
    for set in &sets[..case.mappers] {
        unmap(&card.queue, set);
    }
    Fenced::new(&card.device).drain(&card.queue);
}

struct Case {
    mappers: usize,
    shape: Shape,
    flags: D3D12_TILE_MAPPING_FLAGS,
    beside: Beside,
    gate: Gate,
}

impl Case {
    fn label(&self) -> String {
        let flag = if self.flags == D3D12_TILE_MAPPING_FLAG_NO_HAZARD { "NO_HAZARD" } else { "NONE" };
        format!("{}x {:?} {flag} beside {:?} gate {:?}", self.mappers, self.shape, self.beside, self.gate)
    }
}

#[test]
#[ignore = "on the card, under the gpu lock: run it by name with --ignored --nocapture"]
fn tile_mapping_costs() {
    let Some(card) = card() else {
        return;
    };
    let sets = Arc::new(set(&card.device, 4));
    let (s, p) = (&sets[0].textures[0].1, sets[0].textures[0].2);
    eprintln!("texture {SIDE}x{SIDE} BC7 {LEVELS} levels: standard tiles {s:?}, packed {p}; levels 1.. mapped a call");
    let reps = 10;
    let (none, no_hazard) = (D3D12_TILE_MAPPING_FLAG_NONE, D3D12_TILE_MAPPING_FLAG_NO_HAZARD);
    let case = |mappers, shape, flags, beside, gate| Case { mappers, shape, flags, beside, gate };
    use {Beside as B, Gate as G, Shape as S};
    let cases = [
        case(1, S::PerLevel, none, B::Nothing, G::Free),
        case(1, S::Joined, none, B::Nothing, G::Free),
        case(1, S::PerLevel, no_hazard, B::Nothing, G::Free),
        case(1, S::PerLevel, none, B::Blocks, G::Free),
        case(1, S::PerLevel, none, B::Blocks, G::Lock),
        case(1, S::PerLevel, none, B::Placed, G::Free),
        case(1, S::PerLevel, none, B::Placed, G::Lock),
        case(1, S::PerLevel, none, B::Heaps, G::Free),
        case(2, S::PerLevel, none, B::Nothing, G::Free),
        case(2, S::PerLevel, none, B::Nothing, G::Lock),
        case(4, S::PerLevel, none, B::Nothing, G::Free),
        case(4, S::PerLevel, none, B::Nothing, G::Lock),
        case(4, S::PerLevel, none, B::Nothing, G::Seq),
        case(4, S::Joined, none, B::Nothing, G::Lock),
        case(4, S::PerLevel, none, B::Blocks, G::Free),
        case(4, S::PerLevel, none, B::Blocks, G::Lock),
    ];
    let mut pooled: Vec<Pooled> = cases.iter().map(|_| Pooled::default()).collect();
    // Warm up.
    rep(&card, &sets, &cases[0], &mut Pooled::default());
    // Interleaved: every case once a rep, so the machine's load falls on all alike.
    for _ in 0..reps {
        for (c, into) in cases.iter().zip(pooled.iter_mut()) {
            rep(&card, &sets, c, into);
        }
    }
    for (c, p) in cases.iter().zip(pooled.iter_mut()) {
        p.line(&c.label());
    }
}

/// Mode for the Part X (`05_ta`) contention benchmark: 4 worker threads mapping
/// 480 textures beside a live `send_thread` (executing command lists on the
/// direct queue) and `TEXTURE_BLOCK_THREAD` (`CreateHeap` + `MakeResident`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AheadMode {
    /// Part X `05_ta`: 4 workers call `wait_idle()` + `UpdateTileMappings` (PerLevel) directly.
    AheadOnly,
    /// `TILES_AHEAD + TILES_SERIAL`: 4 workers call `wait_idle()` + locked `UpdateTileMappings` (PerLevel).
    AheadSerial,
    /// `TILES_AHEAD + TILES_SERIAL + TILES_BATCH_SEND`: 4 workers enqueue PerLevel ops onto `send_thread` (0 `wait_idle()`).
    BatchSend,
    /// `TILES_AHEAD + TILES_SERIAL + TILES_BATCH_SEND + TILES_JOIN`: 4 workers enqueue Joined (std+packed) ops onto `send_thread`.
    BatchSendJoin,
    /// Dedicated COPY queue worker + fence (`direct_queue.Wait`), Joined ops, SERIAL lock.
    CopyQueueJoin,
}

impl AheadMode {
    fn label(self) -> &'static str {
        match self {
            AheadMode::AheadOnly => "TILES_AHEAD (05_ta)",
            AheadMode::AheadSerial => "TILES_AHEAD + SERIAL",
            AheadMode::BatchSend => "TILES_AHEAD + SERIAL + BATCH_SEND",
            AheadMode::BatchSendJoin => "TILES_AHEAD + SERIAL + BATCH_SEND + JOIN",
            AheadMode::CopyQueueJoin => "TILES_AHEAD + SERIAL + COPY_QUEUE + JOIN",
        }
    }
}

struct BenchTileOp {
    texture: ID3D12Resource,
    heap: ID3D12Heap,
    coords: Vec<D3D12_TILED_RESOURCE_COORDINATE>,
    sizes: Vec<D3D12_TILE_REGION_SIZE>,
    flags: Vec<D3D12_TILE_RANGE_FLAGS>,
    starts: Vec<u32>,
    counts: Vec<u32>,
}

// SAFETY: free-threaded D3D12 COM objects and plain Vecs.
unsafe impl Send for BenchTileOp {}

impl BenchTileOp {
    fn build(
        texture: &ID3D12Resource,
        heap: &ID3D12Heap,
        standard: &[u32],
        packed: u32,
        tile: u32,
        joined: bool,
    ) -> Self {
        let mut coords = Vec::new();
        let mut sizes = Vec::new();
        let (mut starts, mut counts) = (Vec::new(), Vec::new());
        if joined {
            let std_tiles: u32 = standard[1..].iter().sum();
            coords.push(D3D12_TILED_RESOURCE_COORDINATE {
                Subresource: 1,
                ..Default::default()
            });
            sizes.push(D3D12_TILE_REGION_SIZE {
                NumTiles: std_tiles,
                ..Default::default()
            });
            if packed > 0 {
                coords.push(D3D12_TILED_RESOURCE_COORDINATE {
                    Subresource: standard.len() as u32,
                    ..Default::default()
                });
                sizes.push(D3D12_TILE_REGION_SIZE {
                    NumTiles: packed,
                    ..Default::default()
                });
            }
            starts.push(tile);
            counts.push(std_tiles + packed);
        } else {
            let mut at = tile;
            for (level, &n) in standard.iter().enumerate().skip(1) {
                coords.push(D3D12_TILED_RESOURCE_COORDINATE {
                    Subresource: level as u32,
                    ..Default::default()
                });
                sizes.push(D3D12_TILE_REGION_SIZE {
                    NumTiles: n,
                    ..Default::default()
                });
                starts.push(at);
                counts.push(n);
                at += n;
            }
            if packed > 0 {
                coords.push(D3D12_TILED_RESOURCE_COORDINATE {
                    Subresource: standard.len() as u32,
                    ..Default::default()
                });
                sizes.push(D3D12_TILE_REGION_SIZE {
                    NumTiles: packed,
                    ..Default::default()
                });
                starts.push(at);
                counts.push(packed);
            }
        }
        let flags = vec![D3D12_TILE_RANGE_FLAG_NONE; starts.len()];
        BenchTileOp {
            texture: texture.clone(),
            heap: heap.clone(),
            coords,
            sizes,
            flags,
            starts,
            counts,
        }
    }

    fn run(&self, queue: &ID3D12CommandQueue, serial: bool) -> u64 {
        let held = serial.then(|| SERIAL.lock().unwrap_or_else(|e| e.into_inner()));
        let began = Instant::now();
        // SAFETY: live reserved texture, heap and matching slice lengths.
        unsafe {
            queue.UpdateTileMappings(
                &self.texture,
                self.coords.len() as u32,
                Some(self.coords.as_ptr()),
                Some(self.sizes.as_ptr()),
                &self.heap,
                self.starts.len() as u32,
                Some(self.flags.as_ptr()),
                Some(self.starts.as_ptr()),
                Some(self.counts.as_ptr()),
                D3D12_TILE_MAPPING_FLAG_NONE,
            );
        }
        let us = began.elapsed().as_micros() as u64;
        drop(held);
        us
    }
}

#[derive(Default)]
struct AheadResult {
    worker_wall_ms: f64,
    drain_wall_ms: f64,
    worker_wait_ms: f64,
    worker_map_ms: f64,
    map_us: Vec<u64>,
    exec_us: Vec<u64>,
    waits: u64,
}

fn run_ahead_rep(card: &Arc<Card>, sets: &Arc<Vec<Set>>, mode: AheadMode, out: &mut AheadResult) {
    use std::collections::VecDeque;
    use std::sync::Condvar;

    enum SendMsg {
        Submit(u64),
        Tiles(Vec<BenchTileOp>),
        Stop,
    }
    struct SimSendState {
        q: VecDeque<SendMsg>,
        handed: u64,
        done: u64,
        waiters: usize,
    }
    struct SimSend {
        st: Mutex<SimSendState>,
        work: Condvar,
        idle: Condvar,
    }
    impl SimSend {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                st: Mutex::new(SimSendState {
                    q: VecDeque::new(),
                    handed: 0,
                    done: 0,
                    waiters: 0,
                }),
                work: Condvar::new(),
                idle: Condvar::new(),
            })
        }
        fn push_submit(&self, v: u64) {
            let mut s = self.st.lock().unwrap();
            s.q.push_back(SendMsg::Submit(v));
            s.handed += 1;
            drop(s);
            self.work.notify_one();
        }
        fn push_tiles(&self, op: BenchTileOp) {
            let mut s = self.st.lock().unwrap();
            if s.waiters == 0
                && let Some(SendMsg::Tiles(back)) = s.q.back_mut()
                && back.len() < 32
            {
                back.push(op);
                return;
            }
            s.q.push_back(SendMsg::Tiles(vec![op]));
            s.handed += 1;
            drop(s);
            self.work.notify_one();
        }
        fn wait_idle(&self) -> u64 {
            let began = Instant::now();
            let mut s = self.st.lock().unwrap();
            let target = s.handed;
            if s.done >= target {
                return began.elapsed().as_micros() as u64;
            }
            s.waiters += 1;
            while s.done < target {
                s = self.idle.wait(s).unwrap();
            }
            s.waiters -= 1;
            began.elapsed().as_micros() as u64
        }
        fn stop(&self) {
            let mut s = self.st.lock().unwrap();
            s.q.push_back(SendMsg::Stop);
            drop(s);
            self.work.notify_one();
        }
    }

    let serial = mode != AheadMode::AheadOnly;
    let joined = matches!(mode, AheadMode::BatchSendJoin | AheadMode::CopyQueueJoin);
    let gate = if serial { Gate::Lock } else { Gate::Free };

    let stop_blocks = Arc::new(AtomicBool::new(false));
    let side = beside(card.clone(), Beside::Blocks, gate, stop_blocks.clone());

    let (cmd_list, _keep_cmd) = copy_list(&card.device, D3D12_COMMAND_LIST_TYPE_DIRECT, 4096);
    // SAFETY: plain fence creation.
    let sub_fence: ID3D12Fence = unsafe {
        card.device
            .CreateFence(0, D3D12_FENCE_FLAG_NONE)
            .unwrap()
    };

    // Optional dedicated COPY queue + fence for CopyQueueJoin comparison.
    let copy_ctx = (mode == AheadMode::CopyQueueJoin).then(|| {
        // SAFETY: plain queue and fence creation.
        let (cq, cf): (ID3D12CommandQueue, ID3D12Fence) = unsafe {
            (
                card.device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                        Type: D3D12_COMMAND_LIST_TYPE_COPY,
                        ..Default::default()
                    })
                    .unwrap(),
                card.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap(),
            )
        };
        let q_state = Arc::new((Mutex::new((VecDeque::<BenchTileOp>::new(), false, 0u64, 0u64)), Condvar::new()));
        let q_state_t = q_state.clone();
        let cq_t = cq.clone();
        let cf_t = cf.clone();
        let map_times = Arc::new(Mutex::new(Vec::<u64>::new()));
        let map_times_t = map_times.clone();
        let handle = std::thread::spawn(move || {
            let mut local = Vec::new();
            let mut times = Vec::new();
            let mut seq = 0u64;
            loop {
                {
                    let (lk, cv) = &*q_state_t;
                    let mut g = lk.lock().unwrap();
                    while g.0.is_empty() && !g.1 {
                        g = cv.wait(g).unwrap();
                    }
                    if g.0.is_empty() && g.1 {
                        break;
                    }
                    while let Some(op) = g.0.pop_front() {
                        local.push(op);
                    }
                }
                for op in local.drain(..) {
                    times.push(op.run(&cq_t, true));
                }
                seq += 1;
                // SAFETY: our copy queue and fence.
                unsafe { cq_t.Signal(&cf_t, seq).unwrap() };
                let (lk, cv) = &*q_state_t;
                let mut g = lk.lock().unwrap();
                g.3 = seq;
                cv.notify_all();
            }
            *map_times_t.lock().unwrap() = times;
        });
        (q_state, cf, handle, map_times)
    });

    let sim = SimSend::new();
    let sim_t = sim.clone();
    let card_t = card.clone();
    let cmd_t = cmd_list.clone();
    let fence_t = sub_fence.clone();
    let copy_fence_for_send = copy_ctx.as_ref().map(|c| (c.0.clone(), c.1.clone()));
    let send_exec_times = Arc::new(Mutex::new(Vec::<u64>::new()));
    let send_map_times = Arc::new(Mutex::new(Vec::<u64>::new()));
    let send_exec_t = send_exec_times.clone();
    let send_map_t = send_map_times.clone();
    let send_handle = std::thread::spawn(move || {
        let mut execs = Vec::new();
        let mut maps = Vec::new();
        let mut waited_copy = 0u64;
        loop {
            let msg = {
                let mut s = sim_t.st.lock().unwrap();
                loop {
                    if let Some(m) = s.q.pop_front() {
                        break m;
                    }
                    s = sim_t.work.wait(s).unwrap();
                }
            };
            match msg {
                SendMsg::Submit(v) => {
                    if let Some((ref qs, ref cf)) = copy_fence_for_send {
                        let latest = qs.0.lock().unwrap().3;
                        if latest > waited_copy {
                            // SAFETY: cross-queue fence wait on direct queue.
                            unsafe { card_t.queue.Wait(cf, latest).unwrap() };
                            waited_copy = latest;
                        }
                    }
                    let b = Instant::now();
                    // SAFETY: closed list and our fence.
                    unsafe {
                        card_t.queue.ExecuteCommandLists(&[Some(cmd_t.clone())]);
                        card_t.queue.Signal(&fence_t, v).unwrap();
                    }
                    execs.push(b.elapsed().as_micros() as u64);
                    sim_t.st.lock().unwrap().done += 1;
                    sim_t.idle.notify_all();
                }
                SendMsg::Tiles(ops) => {
                    for op in ops {
                        maps.push(op.run(&card_t.queue, serial));
                    }
                    sim_t.st.lock().unwrap().done += 1;
                    sim_t.idle.notify_all();
                }
                SendMsg::Stop => break,
            }
        }
        *send_exec_t.lock().unwrap() = execs;
        *send_map_t.lock().unwrap() = maps;
    });

    // Submitting thread feeder: pushes a submission every ~500 us while workers run.
    let stop_feed = Arc::new(AtomicBool::new(false));
    let stop_feed_t = stop_feed.clone();
    let sim_feed = sim.clone();
    let feed_handle = std::thread::spawn(move || {
        let mut v = 0u64;
        while !stop_feed_t.load(Ordering::Relaxed) {
            v += 1;
            sim_feed.push_submit(v);
            std::thread::sleep(Duration::from_micros(500));
        }
    });

    std::thread::sleep(Duration::from_millis(10));
    let began = Instant::now();
    let worker_wait_us = Arc::new(AtomicU64::new(0));
    let worker_map_us = Arc::new(AtomicU64::new(0));
    let worker_waits = Arc::new(AtomicU64::new(0));
    let copy_q_ref = copy_ctx.as_ref().map(|c| c.0.clone());

    let workers: Vec<_> = (0..4)
        .map(|m| {
            let (card, sets, sim) = (card.clone(), sets.clone(), sim.clone());
            let (w_wait, w_map, w_n) = (worker_wait_us.clone(), worker_map_us.clone(), worker_waits.clone());
            let cq = copy_q_ref.clone();
            std::thread::spawn(move || {
                let mut local_times = Vec::new();
                let (mut heap_at, mut tile) = (0usize, 0u32);
                for (texture, standard, packed) in &sets[m].textures {
                    let tiles: u32 = standard[1..].iter().sum::<u32>() + packed;
                    if tile + tiles > HEAP_TILES {
                        heap_at += 1;
                        tile = 0;
                    }
                    let heap = &sets[m].heaps[heap_at % sets[m].heaps.len()];
                    let op = BenchTileOp::build(texture, heap, standard, *packed, tile, joined);
                    match mode {
                        AheadMode::AheadOnly | AheadMode::AheadSerial => {
                            let w = sim.wait_idle();
                            w_wait.fetch_add(w, Ordering::Relaxed);
                            w_n.fetch_add(1, Ordering::Relaxed);
                            let u = op.run(&card.queue, serial);
                            w_map.fetch_add(u, Ordering::Relaxed);
                            local_times.push(u);
                        }
                        AheadMode::BatchSend | AheadMode::BatchSendJoin => {
                            sim.push_tiles(op);
                        }
                        AheadMode::CopyQueueJoin => {
                            let (lk, cv) = &**cq.as_ref().unwrap();
                            let mut g = lk.lock().unwrap();
                            g.0.push_back(op);
                            g.2 += 1;
                            drop(g);
                            cv.notify_one();
                        }
                    }
                    tile += tiles;
                }
                local_times
            })
        })
        .collect();

    for h in workers {
        out.map_us.extend(h.join().unwrap());
    }
    out.worker_wall_ms += began.elapsed().as_secs_f64() * 1000.0;

    // Drain queued mappings so drain_wall_ms reflects full completion on the queue.
    if let Some((q_state, cf, handle, map_times)) = copy_ctx {
        {
            let (lk, cv) = &*q_state;
            lk.lock().unwrap().1 = true;
            cv.notify_one();
        }
        handle.join().unwrap();
        let seq = q_state.0.lock().unwrap().3;
        if seq > 0 {
            // SAFETY: ensure direct queue waits for final copy-queue mappings.
            unsafe { card.queue.Wait(&cf, seq).unwrap() };
        }
        out.map_us.extend(map_times.lock().unwrap().drain(..));
    }
    sim.wait_idle();
    out.drain_wall_ms += began.elapsed().as_secs_f64() * 1000.0;

    stop_feed.store(true, Ordering::Relaxed);
    feed_handle.join().unwrap();
    sim.stop();
    send_handle.join().unwrap();
    stop_blocks.store(true, Ordering::Relaxed);
    for h in side {
        let _ = h.join();
    }

    out.worker_wait_ms += worker_wait_us.load(Ordering::Relaxed) as f64 / 1000.0;
    out.worker_map_ms += worker_map_us.load(Ordering::Relaxed) as f64 / 1000.0;
    out.waits += worker_waits.load(Ordering::Relaxed);
    out.map_us.extend(send_map_times.lock().unwrap().drain(..));
    out.exec_us.extend(send_exec_times.lock().unwrap().drain(..));

    for set in &sets[..4] {
        unmap(&card.queue, set);
    }
    Fenced::new(&card.device).drain(&card.queue);
}

#[test]
#[ignore = "on the card, under the gpu lock: run it by name with --ignored --nocapture"]
fn tiles_ahead_vs_batch_send() {
    let Some(card) = card() else {
        return;
    };
    let sets = Arc::new(set(&card.device, 4));
    let reps = 5usize;
    let modes = [
        AheadMode::AheadOnly,
        AheadMode::AheadSerial,
        AheadMode::BatchSend,
        AheadMode::BatchSendJoin,
        AheadMode::CopyQueueJoin,
    ];
    let mut results: Vec<AheadResult> = modes.iter().map(|_| AheadResult::default()).collect();
    // Warm up once.
    run_ahead_rep(&card, &sets, AheadMode::BatchSendJoin, &mut AheadResult::default());
    for _ in 0..reps {
        for (&m, r) in modes.iter().zip(results.iter_mut()) {
            run_ahead_rep(&card, &sets, m, r);
        }
    }
    eprintln!("=== Part X (05_ta) simulation: 4 workers x 120 textures (480/rep x {reps} reps) beside send_thread + Blocks ===");
    for (&m, r) in modes.iter().zip(results.iter_mut()) {
        r.map_us.sort_unstable();
        r.exec_us.sort_unstable();
        let n = r.map_us.len().max(1);
        let en = r.exec_us.len().max(1);
        let map_mean = r.map_us.iter().sum::<u64>() as f64 / n as f64;
        let map_p99 = r.map_us[((n as f64 - 1.0) * 0.99) as usize];
        let map_max = *r.map_us.last().unwrap_or(&0);
        let exec_mean = r.exec_us.iter().sum::<u64>() as f64 / en as f64;
        let exec_max = *r.exec_us.last().unwrap_or(&0);
        eprintln!(
            "AHEAD {:<42} | worker_wall {:>6.1} ms | drain_wall {:>6.1} ms | worker_wait {:>7.1} ms ({:>4} waits) | worker_map {:>7.1} ms | call mean {:>6.1} p99 {:>6} max {:>6} us | send_exec mean {:>5.1} max {:>6} us",
            m.label(),
            r.worker_wall_ms / reps as f64,
            r.drain_wall_ms / reps as f64,
            r.worker_wait_ms / reps as f64,
            r.waits / reps as u64,
            r.worker_map_ms / reps as f64,
            map_mean,
            map_p99,
            map_max,
            exec_mean,
            exec_max,
        );
    }
}
