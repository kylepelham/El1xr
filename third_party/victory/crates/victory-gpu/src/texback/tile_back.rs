//! (El1xr #425, CPU audit round 6 #7) Tiling a read-back into its title allocation without the
//! copies around it. The landing thread (the relay, `VICTORY_TEXBACK_ASYNC` off) used to copy
//! the mapped read-back out (`to_vec`), zero a buffer of the allocation's size, read the
//! allocation into it and tile over it: 14.7 copy-backs a frame at the dock, 1.2-4.4 ms ahead
//! of the late signals. It now tiles straight from the mapping into a buffer the thread keeps,
//! and when the subresources' texels cover every byte of the allocation (worked out once per
//! layout and size) it neither zeroes it nor reads the allocation first: every byte is
//! written by the tiling, or nothing is written. The bytes written are the same
//! (`tests::tile_back_matches_the_old_path`).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use victory_formats::texture::Layout;
use windows::Win32::Graphics::Direct3D12::D3D12_PLACED_SUBRESOURCE_FOOTPRINT;

/// Read-backs tiled since the last line: over an allocation they cover, over one read first.
static TILED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The line, when any were tiled since the last.
pub(super) fn log() {
    let [covered, read_first] = TILED.each_ref().map(|c| c.swap(0, Relaxed));
    if covered + read_first > 0 {
        tracing::info!(
            covered,
            read_first,
            "texture read-backs tiled: over allocations their texels cover (no zeroing or pre-read), over ones read first"
        );
    }
}

/// Why a read-back was not tiled.
pub(super) enum Fail {
    /// A subresource's texels ran past the bytes read back.
    Short,
    /// The layout refused a subresource.
    Tile(victory_formats::texture::Error, u32, u32),
}

/// A read-back's subresources: footprints and row counts as `GetCopyableFootprints` gave them.
pub(super) struct Subs<'a> {
    pub(super) footprints: &'a [D3D12_PLACED_SUBRESOURCE_FOOTPRINT],
    pub(super) rows: &'a [u32],
    pub(super) mips: u32,
    pub(super) layout: &'a Layout,
}

impl Subs<'_> {
    /// Each subresource: (mip, slice, byte offset, row pitch, linear bytes, rows).
    fn each(&self) -> impl Iterator<Item = (u32, u32, usize, usize, usize, usize)> + '_ {
        self.footprints
            .iter()
            .zip(self.rows)
            .enumerate()
            .map(|(i, (footprint, &rows))| {
                let f = footprint.Footprint;
                let pitch = f.RowPitch as usize;
                let len = pitch * rows as usize * f.Depth as usize;
                (
                    i as u32 % self.mips,
                    i as u32 / self.mips,
                    footprint.Offset as usize,
                    pitch,
                    len,
                    rows as usize,
                )
            })
    }
}

/// Tiles `data` (the linear texels read back) into `tiled`, sized to the allocation's `size`
/// bytes. Unless the subresources cover every byte, `tiled` is zeroed and `pre_read` fills it
/// with the allocation first, so bytes they leave out stay as they are; when they cover it,
/// `tiled` is reused as it is. Write `tiled` only on `Ok`.
pub(super) fn tile(
    subs: &Subs,
    data: &[u8],
    size: usize,
    tiled: &mut Vec<u8>,
    pre_read: impl FnOnce(&mut [u8]),
) -> Result<(), Fail> {
    let covered = covers(subs, size);
    TILED[usize::from(!covered)].fetch_add(1, Relaxed);
    if covered {
        tiled.resize(size, 0);
    } else {
        tiled.clear();
        tiled.resize(size, 0);
        pre_read(tiled);
    }
    for (mip, slice, off, pitch, len, rows) in subs.each() {
        let linear = data.get(off..off.saturating_add(len)).ok_or(Fail::Short)?;
        subs.layout
            .tile(tiled, mip, slice, linear, pitch, pitch * rows)
            .map_err(|e| Fail::Tile(e, mip, slice))?;
    }
    Ok(())
}

/// Whether tiling every subresource writes every byte of an allocation of `size` bytes:
/// worked out by tiling all-ones texels over zeros and all-zero texels over ones, once per
/// layout and size (a layout that refuses one is not covering).
fn covers(subs: &Subs, size: usize) -> bool {
    static SEEN: Mutex<Vec<(Layout, usize, bool)>> = Mutex::new(Vec::new());
    const MOST: usize = 64;
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&(_, _, covered)) = seen.iter().find(|(l, s, _)| *s == size && l == subs.layout) {
        return covered;
    }
    let covered = work_out(subs, size);
    if seen.len() < MOST {
        seen.push((subs.layout.clone(), size, covered));
    }
    covered
}

fn work_out(subs: &Subs, size: usize) -> bool {
    let (mut ones_over, mut zeros_over) = (vec![0u8; size], vec![0xFFu8; size]);
    for (mip, slice, _, pitch, len, rows) in subs.each() {
        let (ones, zeros) = (vec![0xFFu8; len], vec![0u8; len]);
        if subs
            .layout
            .tile(&mut ones_over, mip, slice, &ones, pitch, pitch * rows)
            .is_err()
            || subs
                .layout
                .tile(&mut zeros_over, mip, slice, &zeros, pitch, pitch * rows)
                .is_err()
        {
            return false;
        }
    }
    ones_over
        .iter()
        .zip(&zeros_over)
        .all(|(&a, &b)| a == 0xFF && b == 0)
}

#[cfg(test)]
mod tests;
