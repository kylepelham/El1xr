//! (`VICTORY_MEMORY_DIR_VRAM=1`, Restart, host only: no shader key) The
//! directory of title memory by address (`victory_shader::emit::SLOT_MEMORY`)
//! lives in a GPU upload heap (the card's own memory, written by the CPU
//! through Resizable BAR) instead of a write-back buffer in system memory.
//! Every raw-address access (the ray-tracing structure builder and walkers;
//! every heap-picked buffer load under `VICTORY_HEAP_BUFFER_ADDRESS=1`) reads
//! one directory entry; from system memory each is a snooped read across the
//! bus, from the card's memory a read of local memory.
//!
//! The upload heap is write-combined, so the CPU never reads it: the host
//! keeps its own copy of the entries ([`Directory::mirror`]) and reads that.
//! Entries still only go from empty to filled, the offset before the number;
//! write-combined stores can leave the CPU out of order, so a store fence
//! sits between the two and after the number. Without GPU upload heaps the
//! directory stays where it was.

use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use crate::host::Host;

/// `VICTORY_MEMORY_DIR_VRAM=1`.
pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_MEMORY_DIR_VRAM").is_some_and(|v| v == "1"))
}

/// The directory buffer, its mapping, its GPU address, and (in a GPU upload
/// heap) the host's copy of its entries.
pub(super) struct Directory {
    pub(super) buffer: ID3D12Resource,
    pub(super) data: *mut u32,
    pub(super) gpu: u64,
    pub(super) mirror: Option<Box<[u32]>>,
}

impl Directory {
    /// A zeroed directory of `dwords` dwords: in a GPU upload heap when `vram`
    /// and the device has them, else a shared buffer.
    pub(super) fn new(host: &Host, dwords: u64, vram: bool) -> Option<Directory> {
        let bytes = dwords * 4;
        let upload = vram.then(|| host.gpu_upload_buffer(bytes)).flatten();
        let in_vram = upload.is_some();
        if vram {
            tracing::info!(
                in_vram,
                bytes,
                "VICTORY_MEMORY_DIR_VRAM: title memory by address: directory in a GPU upload heap"
            );
        }
        let (buffer, data) = match upload {
            Some(made) => made,
            None => host.shared_buffer(bytes)?,
        };
        crate::host::name(&buffer, || "title memory by address: directory".to_owned());
        // SAFETY: a fresh mapping of at least that many bytes (written, never read).
        unsafe { std::ptr::write_bytes(data, 0, bytes as usize) };
        // SAFETY: a live buffer.
        let gpu = unsafe { buffer.GetGPUVirtualAddress() };
        Some(Directory {
            buffer,
            data: data.cast::<u32>(),
            gpu,
            mirror: in_vram.then(|| vec![0u32; dwords as usize].into_boxed_slice()),
        })
    }

    /// Dword `i` of the directory.
    pub(super) fn get(&self, i: usize) -> u32 {
        match &self.mirror {
            Some(m) => m[i],
            // SAFETY: inside the directory's mapping (callers keep `i` in it).
            None => unsafe { self.data.add(i).read() },
        }
    }

    /// Fills the entry at dword `i`: the offset, then the number.
    pub(super) fn fill(&mut self, i: usize, offset: u32, number: u32) {
        let fenced = self.mirror.is_some();
        if let Some(m) = self.mirror.as_mut() {
            m[i + 1] = offset;
            m[i] = number;
        }
        // SAFETY: inside the directory's mapping (callers keep `i` in it).
        unsafe {
            self.data.add(i + 1).write_volatile(offset);
            if fenced {
                store_fence();
            }
            self.data.add(i).write_volatile(number);
            if fenced {
                store_fence();
            }
        }
    }
}

fn store_fence() {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: `sfence` has no preconditions.
    unsafe {
        std::arch::x86_64::_mm_sfence()
    };
    #[cfg(not(target_arch = "x86_64"))]
    std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
}
