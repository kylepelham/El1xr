//! (El1xr, texrefresh #450) Staging buffers from a pool left unzeroed until
//! they need it (`VICTORY_STAGING_ZERO_SKIP=1`, Live, off by default).
//!
//! A staging buffer taken again from a pool (the staging blocks of
//! `crate::texpool`, or the size classes of `stage_buffer`) is zeroed when
//! taken, as a buffer just made is: a list may copy from it before anything
//! was detiled into it, and the bytes another texture left there showed as
//! coloured noise (blackscout). perfaudit measured 421.7 MB zeroed in
//! 25.5 ms per 5 s, write-combined memory written twice when the detiling
//! that follows writes it all again.
//!
//! With the switch, such a buffer is left as it is when a whole detiling
//! writes every byte its copies read ([`covered`]: every subresource's
//! rows, row bytes and depth; not with `VICTORY_GPU_DETILE`, whose buffer
//! holds tables). It is marked, and the mark goes:
//! - at the first detiling into it that writes every subresource (levels
//!   not the title's are written as zeros there, as before);
//! - at a detiling refused part way: the subresources from the refused one
//!   on are zeroed, which is what they held before (a refused detiling
//!   leaves its destination as it was);
//! - at an upload claimed while it is still marked (nothing detiled yet:
//!   memory not there, or its read left for later): zeroed whole first,
//!   under the staging's lock, so the copy reads zeros as before.
//!
//! So every copy reads what it read without the switch. Not in the cache
//! key: no shader or pipeline output.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::D3D12_PLACED_SUBRESOURCE_FOOTPRINT;

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_STAGING_ZERO_SKIP");

#[cfg(test)]
thread_local! {
    /// Tests: the switch for calls made on this thread.
    pub(super) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

pub(crate) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = FORCED.with(std::cell::Cell::get) {
        return on;
    }
    ON.get_bool()
}

/// Whether detiling every subresource of `layout` whole writes every byte
/// a copy from the staging buffer reads: for each part `i` (mip and slice
/// by `part`), the detiled rows (the mip's width in elements times their
/// bytes, its height, its depth) cover the footprint's row bytes
/// (`row_bytes`, as `GetCopyableFootprints` gave them), its rows and its
/// depth.
pub(super) fn covered(
    layout: &victory_formats::texture::Layout,
    footprints: &[D3D12_PLACED_SUBRESOURCE_FOOTPRINT],
    rows: &[u32],
    row_bytes: &[u64],
    part: impl Fn(usize) -> (u32, u32),
) -> bool {
    if footprints.len() != rows.len() || footprints.len() != row_bytes.len() {
        return false;
    }
    footprints.iter().enumerate().all(|(i, f)| {
        let (mip, _) = part(i);
        let Some(m) = layout.mips.get(mip as usize) else {
            return false;
        };
        let width = u64::from(m.width) * u64::from(layout.desc.element_bytes);
        width >= row_bytes[i] && m.height >= rows[i] && m.depth >= f.Footprint.Depth
    })
}

/// Zeros `bytes` at `data`, counted as zeroed when taken (`late`: zeroed
/// later, at a refused detiling or an upload before any).
///
/// # Safety
/// `data` is a mapping of at least `bytes` bytes nothing else writes or
/// reads now.
pub(crate) unsafe fn zero(data: *mut u8, bytes: usize, late: bool) {
    let began = std::time::Instant::now();
    // SAFETY: as the caller promises.
    unsafe { std::ptr::write_bytes(data, 0, bytes) };
    let (at, ns) = if late { (LATE, LATE_NS) } else { (ZEROED, ZEROED_NS) };
    STATS[at].fetch_add(bytes as u64, Relaxed);
    STATS[ns].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
    if late {
        STATS[LATE_BUFFERS].fetch_add(1, Relaxed);
    }
}

/// The mark of a staging buffer (its own one, slot 0) left unzeroed when
/// taken: set until a detiling has written every byte its copies read.
#[derive(Debug, Default)]
pub(super) struct Mark(std::sync::atomic::AtomicBool);

impl Mark {
    pub(super) fn new(set: bool) -> Mark {
        Mark(std::sync::atomic::AtomicBool::new(set))
    }

    pub(super) fn is_set(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Acquire)
    }

    /// A detiling into the marked buffer `data` of `bytes` ended: whole
    /// (`refused_from` `None`), or refused at the subresource starting at
    /// that offset, whose bytes and those of every later one are zeroed
    /// (what they held with the buffer zeroed when taken: a refused
    /// detiling writes nothing).
    ///
    /// # Safety
    /// `data` is the marked buffer's mapping of `bytes`, written by this
    /// thread alone now (the staging's `last` held).
    pub(super) unsafe fn detiled(&self, data: *mut u8, bytes: usize, refused_from: Option<usize>) {
        if !self.is_set() {
            return;
        }
        if let Some(from) = refused_from.filter(|&from| from < bytes) {
            // SAFETY: inside the mapping, as the caller promises.
            unsafe { zero(data.add(from), bytes - from, true) };
        }
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }

    /// An upload from the buffer was claimed: still marked (nothing
    /// detiled whole into it), it is zeroed whole first.
    ///
    /// # Safety
    /// As [`Mark::detiled`]; no copy reads the buffer yet (a marked buffer
    /// was never uploaded from).
    pub(super) unsafe fn before_upload(&self, data: *mut u8, bytes: usize) {
        if !self.is_set() {
            return;
        }
        // SAFETY: as the caller promises.
        unsafe { zero(data, bytes, true) };
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// A buffer of `bytes` taken again was left unzeroed.
pub(crate) fn skipped(bytes: u64) {
    STATS[SKIPPED].fetch_add(bytes, Relaxed);
}

const ZEROED: usize = 0;
const ZEROED_NS: usize = 1;
const LATE: usize = 2;
const LATE_NS: usize = 3;
const SKIPPED: usize = 4;
const LATE_BUFFERS: usize = 5;
const SLOTS: usize = 6;

static STATS: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];

fn line(stats: [u64; SLOTS], frames: f64, on: bool) -> Option<String> {
    let [zeroed, zeroed_ns, late, late_ns, skipped, late_buffers] = stats;
    if zeroed + late + skipped == 0 || frames <= 0.0 {
        return None;
    }
    let mb = |b: u64| b as f64 / (1024.0 * 1024.0) / frames;
    let ms = |ns: u64| ns as f64 / 1e6 / frames;
    Some(format!(
        "staging buffers taken again zeroed per frame (VICTORY_STAGING_ZERO_SKIP={}): {:.2} MB zeroed when taken in {:.3} ms; \
         {:.2} MB not zeroed (detiled whole before an upload); {:.2} MB zeroed later in {:.3} ms ({late_buffers} buffers: \
         an upload before a whole detiling, or a refused one) (since the last line)",
        u8::from(on),
        mb(zeroed),
        ms(zeroed_ns),
        mb(skipped),
        mb(late),
        ms(late_ns),
    ))
}

/// Logs [`STATS`] on the frame-meter cadence and starts them over.
pub(super) fn log(frames: f64) {
    let stats = std::array::from_fn(|i| STATS[i].swap(0, Relaxed));
    if let Some(line) = line(stats, frames, on()) {
        tracing::info!("{line}");
    }
}

#[cfg(test)]
#[path = "zero_skip_tests.rs"]
mod tests;
