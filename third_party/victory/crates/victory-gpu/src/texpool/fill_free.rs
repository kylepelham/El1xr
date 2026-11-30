//! (lowmem #463) `VICTORY_FILL_FREE_PIECES=1` (Live, off by default): while the card has no
//! room for new host copies, a waiting texture that fits in a free piece of the texture blocks
//! there are is made all the same, in that piece: it takes no more of the card. Off, it waited
//! (its slot read zeros: black) while the blocks held free pieces: 932 MB of them on a 14.4 GB
//! budget (gpud_19, 2026-11-29), where textures stay in blocks while any texture is left in them.
//!
//! While a [`Guard`] lives on a thread, every host copy made there is cut only from the free
//! pieces of the blocks there are: no block is made, none is asked of the block thread, and a
//! texture that finds no piece is not made at all (`resource::host_texture_as` makes nothing of
//! its own in its place and answers "for now"). The texture pass takes one for a waiting
//! texture that fits a piece (`draw.rs`); a prepare thread takes one for a texture it was
//! handed while the card had room and found it full (`texture/prepare.rs`).
//!
//! From PL-VIP/sureVI b7d2f5b0 (GPL-3.0; `VICTORY_FILL_FREE_PIECES` there, on by default), after
//! Xyqc/XyVI a253942 and cool_fox #166; written anew for our pool and prepare threads.
//! Lines: `texture heaps: ... made in free pieces on a full card N (N found none)`.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use victory_core::settings::Live;

use super::{BLOCK, Pool, Ripe, TEXTURES, lock};

static ON: Live = Live::flag("VICTORY_FILL_FREE_PIECES");

thread_local! {
    static ONLY_FREE: Cell<bool> = const { Cell::new(false) };
}

/// Textures made in free pieces on a full card, and of those asked for, the ones that found
/// none (held back as on a full card).
pub(super) static MADE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

pub(crate) fn on() -> bool {
    ON.get_bool()
}

/// Whether host copies made on this thread now come only from free pieces.
pub(crate) fn only() -> bool {
    ONLY_FREE.get()
}

/// Free pieces only on this thread until dropped.
pub(crate) struct Guard(bool);

impl Guard {
    pub(crate) fn new() -> Guard {
        Guard(ONLY_FREE.replace(true))
    }

    /// Counts the texture as made in a free piece (`made`) or held back.
    pub(crate) fn outcome(&self, made: bool) {
        MADE[usize::from(!made)].fetch_add(1, Relaxed);
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        ONLY_FREE.set(self.0);
    }
}

/// The piece a texture of `len` bytes would take: its 64 KiB alignment.
const ALIGN: u64 = 64 << 10;

impl<B: Clone> Pool<B> {
    /// Whether a piece of `len` bytes at `align` could be cut from the blocks there are now.
    pub(super) fn fits_free(&self, len: u64, align: u64, ripe: Ripe) -> bool {
        len <= BLOCK
            && self.blocks.iter().flatten().any(|b| {
                b.drain == 0
                    && (ripe.ahead > 0 || ripe.is(b))
                    && b.free
                        .0
                        .iter()
                        .any(|(&start, &size)| start.next_multiple_of(align) + len <= start + size)
            })
    }
}

/// Whether a texture of `len` bytes fits in a free piece of the texture blocks now.
pub(crate) fn fits(len: u64) -> bool {
    lock(&TEXTURES).fits_free(len.next_multiple_of(ALIGN), ALIGN, Ripe::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::texpool::Piece;

    static ALIVE: AtomicU64 = AtomicU64::new(0);
    const K64: u64 = 64 << 10;

    fn overlaps(a: &Piece, b: &Piece) -> bool {
        a.block == b.block && a.start < b.start + b.len && b.start < a.start + a.len
    }

    /// One block, filled; one piece given back makes a gap. A texture that fits is cut from
    /// the gap without a block made, overlapping nothing live; one larger than what is left is
    /// not cut at all; given back, the gap is free again.
    #[test]
    fn a_texture_in_a_gap_overlaps_nothing_and_its_gap_comes_back() {
        let mut pool: Pool<u32> = Pool::new(1, &ALIVE);
        let made = Cell::new(0);
        let make = || {
            made.set(made.get() + 1);
            Some(made.get())
        };
        let mut live: Vec<Piece> =
            (0..BLOCK / (4 * K64)).map(|_| pool.take(4 * K64, K64, 0, make).unwrap().0).collect();
        assert_eq!(made.get(), 1);
        assert!(!pool.fits_free(K64, K64, Ripe::ALL), "the block is full");
        let gap = live.remove(5);
        pool.give(gap, 0);
        let later = 1 << 40;
        let _ = pool.reclaim_at(later, 0, 0, 1);
        assert!(pool.fits_free(4 * K64, K64, Ripe::ALL));
        assert!(!pool.fits_free(5 * K64, K64, Ripe::ALL), "larger than the gap");

        let none = || None::<u32>;
        let (p, _, _) = pool.take(3 * K64, K64, later, none).expect("cut from the gap");
        assert_eq!(made.get(), 1, "no block made");
        assert!(p.start >= gap.start && p.start + p.len <= gap.start + gap.len);
        assert!(live.iter().all(|q| !overlaps(&p, q)));
        assert!(pool.take(2 * K64, K64, later, none).is_none(), "64 KiB left: nothing larger is cut");
        assert_eq!(made.get(), 1);

        pool.give(p, later);
        let _ = pool.reclaim_at(later * 2, 0, 0, 1);
        assert!(pool.fits_free(4 * K64, K64, Ripe::ALL), "the whole gap again");
    }

    /// A texture placed in a gap of a heap the processor can read holds the bytes written to
    /// it, and the live texture beside it keeps its own.
    #[test]
    fn the_switch_is_live_and_defaults_off() {
        victory_core::settings::check_live("VICTORY_FILL_FREE_PIECES", "1", on, false, true);
    }

    #[test]
    fn a_guard_holds_free_pieces_only_on_its_thread_until_dropped() {
        assert!(!only());
        {
            let _g = Guard::new();
            assert!(only());
            assert!(!std::thread::spawn(only).join().unwrap(), "its thread only");
            {
                let _inner = Guard::new();
            }
            assert!(only(), "a nested guard puts back what it found");
        }
        assert!(!only());
    }

    #[test]
    fn a_texture_in_a_gap_keeps_its_bytes_and_its_neighbour_its_own() {
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
        let Some(host) = crate::host::host() else { return };
        let device = &host.device;
        let heap_desc = D3D12_HEAP_DESC {
            SizeInBytes: 8 * K64,
            Properties: D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_CUSTOM,
                CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
                MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
                ..Default::default()
            },
            Alignment: 0,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES,
        };
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain creation; the out pointer is ours.
        if unsafe { device.CreateHeap(&heap_desc, &mut heap) }.is_err() {
            return;
        }
        let heap = heap.unwrap();
        // Pieces of the pool for the heap: two live, the one between them given back.
        let mut pool: Pool<u32> = Pool::new(1, &ALIVE);
        let pieces: Vec<Piece> = (0..3).map(|_| pool.take(K64, K64, 0, || Some(0)).unwrap().0).collect();
        pool.give(pieces[1], 0);
        let _ = pool.reclaim_at(1 << 40, 0, 0, 1);
        let (gap, _, _) = pool.take(K64, K64, 1 << 40, || None).expect("the gap");
        assert_eq!(gap.start, pieces[1].start);
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 64,
            Height: 64,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        let place = |at: u64| {
            let mut t: Option<ID3D12Resource> = None;
            // SAFETY: the piece lies in the heap; the out pointer is ours.
            unsafe { device.CreatePlacedResource(&heap, at, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut t) }
                .unwrap();
            t.unwrap()
        };
        let write = |t: &ID3D12Resource, byte: u8| {
            let texels = vec![byte; 64 * 64 * 4];
            // SAFETY: a texture in a heap the processor writes; 64 rows of 256 bytes.
            unsafe { t.WriteToSubresource(0, None, texels.as_ptr().cast(), 256, 256 * 64) }.unwrap();
        };
        let read = |t: &ID3D12Resource| {
            let mut texels = vec![0u8; 64 * 64 * 4];
            // SAFETY: as above, read.
            unsafe { t.ReadFromSubresource(texels.as_mut_ptr().cast(), 256, 256 * 64, 0, None) }.unwrap();
            texels
        };
        let left = place(pieces[0].start);
        let right = place(pieces[2].start);
        write(&left, 0x11);
        write(&right, 0x33);
        let middle = place(gap.start);
        write(&middle, 0x22);
        assert!(read(&middle).iter().all(|&b| b == 0x22));
        assert!(read(&left).iter().all(|&b| b == 0x11));
        assert!(read(&right).iter().all(|&b| b == 0x33));
    }
}
