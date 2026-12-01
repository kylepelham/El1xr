//! `VICTORY_SCRATCH_CARD=1`: lists' scratch chunks in the card's own memory, which the CPU maps
//! and writes through the resizable BAR (`D3D12_HEAP_TYPE_GPU_UPLOAD`), instead of upload memory
//! in the PC's.
//!
//! After ProjectLeonida/mandy `7b907de5` (GPL-3.0, `LEONIDA_SCRATCH_CARD`). What lists put in
//! their scratch is read by the card at the head of a draw's work: the constant buffers of tables
//! made afresh, root constant buffers, the indirect sanitizer's job table, expanded rectangle
//! vertices. In the PC's memory each first read of them crosses the bus. mandy (RTX 4060 Ti 16 GB,
//! PCIe 4.0 x8): card busy -1.70 +-0.41 ms a frame moving, -0.92 +-0.44 standing, frame mean -1.47.
//!
//! The same bytes go to the same offsets; the CPU only writes this memory (`HostList::scratch`'s
//! callers and the deferred constant fills), never reads it, and the card only reads it (no
//! unordered access: a GPU upload buffer has none, like an upload one). A buffer of the heap starts
//! in the common state, from which every read promotes it, as upload memory's generic read covers.
//!
//! Without GPU upload heaps (`GPUUploadHeapSupported` false: no resizable BAR, an older Windows or
//! driver), or when one cannot be made (the card's memory full), or while allocations are refused
//! (`crate::alloc_backoff`), the chunk is made in upload memory as before. Read at start.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

/// Chunks made in the card's memory, and those that fell back to upload memory with the switch on.
static MADE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_SCRATCH_CARD").is_ok_and(|v| v.trim() == "1"))
}

/// A scratch chunk of `size` bytes in the card's memory, mapped, with the switch on; `None`: make
/// it in upload memory.
pub(crate) fn chunk(host: &crate::host::Host, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
    chunk_if(host, size, on())
}

fn chunk_if(host: &crate::host::Host, size: u64, on: bool) -> Option<(ID3D12Resource, *mut u8)> {
    if !on || crate::alloc_backoff::refused() {
        return None;
    }
    let supported = host.gpu_upload_supported();
    static SAID: OnceLock<()> = OnceLock::new();
    SAID.get_or_init(|| {
        if supported {
            tracing::info!("VICTORY_SCRATCH_CARD=1: lists' scratch chunks in the card's memory (GPU upload heap)");
        } else {
            tracing::warn!(
                "VICTORY_SCRATCH_CARD=1: no GPU upload heaps on this device (resizable BAR off, or Windows or the \
                 driver too old): lists' scratch stays in upload memory"
            );
        }
    });
    let made = supported.then(|| host.gpu_upload_buffer(size)).flatten();
    let n = MADE[usize::from(made.is_none())].fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() && supported {
        tracing::info!(
            in_card = MADE[0].load(Ordering::Relaxed),
            fell_back = MADE[1].load(Ordering::Relaxed),
            "VICTORY_SCRATCH_CARD: scratch chunks made"
        );
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

    /// Off, nothing is made in the card's memory; on, a chunk is a GPU upload buffer when the
    /// device has them (else none, and the caller makes an upload one), and what the CPU wrote
    /// there is what the card reads: copied out by the card, read back.
    #[test]
    fn a_chunk_in_the_cards_memory_holds_what_the_cpu_wrote() {
        let Some(h) = crate::host::host() else { return };
        const LEN: u64 = 256 << 10;
        assert!(chunk_if(h, LEN, false).is_none(), "off");
        let made = chunk_if(h, LEN, true);
        if !h.gpu_upload_supported() {
            assert!(made.is_none(), "no GPU upload heaps: upload memory");
            eprintln!("no GPU upload heaps: skipped");
            return;
        }
        let (buffer, data) = made.expect("a chunk in the card's memory");
        let mut heap = D3D12_HEAP_PROPERTIES::default();
        // SAFETY: a committed resource; `heap` is ours.
        unsafe { buffer.GetHeapProperties(Some(&mut heap), None) }.unwrap();
        assert_eq!(heap.Type, D3D12_HEAP_TYPE_GPU_UPLOAD);
        let pattern: Vec<u8> = (0..LEN as usize)
            .map(|i| (i * 31 + (i >> 9)) as u8)
            .collect();
        let back = h.read_back_buffer(LEN).expect("a read-back buffer");
        // SAFETY: `data` maps `LEN` bytes; plain object creation and use on the host's device; the
        // submission is waited for before what it wrote is read.
        unsafe {
            std::ptr::copy_nonoverlapping(pattern.as_ptr(), data, LEN as usize);
            let device = &h.device;
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .unwrap();
            let allocator: ID3D12CommandAllocator = device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .unwrap();
            let list: ID3D12GraphicsCommandList = device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
                .unwrap();
            // From the common state, promoted by the copy's read.
            list.CopyBufferRegion(&back, 0, &buffer, 0, LEN);
            list.Close().unwrap();
            queue.ExecuteCommandLists(&[Some(windows::core::Interface::cast(&list).unwrap())]);
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let event = CreateEventW(None, false, false, None).unwrap();
            queue.Signal(&fence, 1).unwrap();
            fence.SetEventOnCompletion(1, event).unwrap();
            assert_eq!(WaitForSingleObject(event, 60_000), WAIT_OBJECT_0);
            let _ = CloseHandle(event);
            assert!(device.GetDeviceRemovedReason().is_ok());
            let mut at = std::ptr::null_mut();
            back.Map(0, None, Some(&mut at)).unwrap();
            let read = std::slice::from_raw_parts(at.cast::<u8>(), LEN as usize).to_vec();
            back.Unmap(0, None);
            assert!(read == pattern, "the card read what the CPU wrote");
            eprintln!("a {LEN}-byte chunk in the card's memory: the card read what the CPU wrote");
        }
    }
}
