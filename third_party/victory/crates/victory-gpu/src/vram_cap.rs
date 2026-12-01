//! (El1xr, smallcard #360) `VICTORY_VRAM_CAP_MB=<n>` (restart, off by default): our budget
//! logic sees the card's budget as at most `n` MB, so a large card takes the paths a 12 or
//! 16 GB card takes (texture queue refused for want of room, the tight and full idle times,
//! pressure eviction, buffer copies turned down). Only what the layer reads changes
//! ([`crate::host::Host::video_memory`], `video_memory_groups` and the overlay's VRAM line).
//! A 16 GB RTX 4070 Ti SUPER showed a budget of 14.1 to 14.2 GB with 12.6 to 12.7 GB in use:
//! `VICTORY_VRAM_CAP_MB=14400` makes the 5090 act like it.
//!
//! The cap alone leaves the whole card to the process, so nothing is paged out to the PC's
//! memory as on a small card. `VICTORY_VRAM_CAP_RESERVE=1` (restart, off by default; only
//! with a cap) also takes the rest of the budget for itself at the first look at the card's
//! memory, in blocks of [`BLOCK`] at the highest residency priority, so what the title and the
//! layer use past the cap is real pressure: the system moves something to the PC's memory.
//! The layer then counts its own use less the reserve. Every line says `vram cap:`.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

/// Below this a cap is taken for a typo (a value in GB) and ignored.
const LEAST_MB: u64 = 1024;

/// The size of one reserve block.
const BLOCK: u64 = 256 << 20;

/// Bytes the reserve holds (0 without one).
static RESERVED: AtomicU64 = AtomicU64::new(0);

pub(crate) fn parse(value: Option<&str>) -> Option<u64> {
    let mb = value?.trim().parse::<u64>().ok()?;
    (mb >= LEAST_MB).then_some(mb << 20)
}

/// The cap in bytes, if `VICTORY_VRAM_CAP_MB` sets one (1024 MB or more).
pub(crate) fn cap() -> Option<u64> {
    static CAP: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *CAP.get_or_init(|| {
        let cap = parse(std::env::var("VICTORY_VRAM_CAP_MB").ok().as_deref());
        if let Some(bytes) = cap {
            tracing::info!(
                "vram cap: the card's budget is read as at most {} MB (VICTORY_VRAM_CAP_MB): the layer's budget logic acts as on a smaller card",
                bytes >> 20
            );
        }
        cap
    })
}

fn reserve_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_VRAM_CAP_RESERVE").is_ok_and(|v| v.trim() == "1"))
}

/// `budget` under `cap`.
pub(crate) fn capped_by(budget: u64, cap: Option<u64>) -> u64 {
    cap.map_or(budget, |cap| budget.min(cap))
}

/// The bytes to reserve on a card whose budget is `budget` so that about `cap` of it is
/// left: what is over the cap, in whole blocks.
fn reserve_bytes(budget: u64, cap: u64) -> u64 {
    budget.saturating_sub(cap) / BLOCK * BLOCK
}

/// The budget and the use the layer counts: the budget under `cap`, the use less the
/// `reserved` bytes the reserve holds (they are this process's too).
fn seen_with(budget: u64, usage: u64, cap: Option<u64>, reserved: u64) -> (u64, u64) {
    (capped_by(budget, cap), usage.saturating_sub(reserved))
}

/// The card's `budget` and `usage` as the system gives them, as the layer counts them
/// (under the cap, less the reserve once it is made). Without a device to make the reserve:
/// for the overlay.
pub(crate) fn shown(budget: u64, usage: u64) -> (u64, u64) {
    seen_with(budget, usage, cap(), RESERVED.load(Relaxed))
}

/// [`shown`], making the reserve first if `VICTORY_VRAM_CAP_RESERVE=1` asks for it and it
/// is not made yet (from the system's `budget` at this first look).
pub(crate) fn seen(device: &ID3D12Device, budget: u64, usage: u64) -> (u64, u64) {
    if let Some(cap) = cap()
        && reserve_on()
    {
        static MADE: std::sync::OnceLock<Vec<ID3D12Resource>> = std::sync::OnceLock::new();
        MADE.get_or_init(|| reserve(device, budget, cap));
    }
    shown(budget, usage)
}

/// Takes [`reserve_bytes`] of the card's memory in committed buffers that nothing uses,
/// at the highest residency priority so that the system moves other memory out first.
fn reserve(device: &ID3D12Device, budget: u64, cap: u64) -> Vec<ID3D12Resource> {
    let want = reserve_bytes(budget, cap);
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: BLOCK,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let started = std::time::Instant::now();
    let mut blocks = Vec::new();
    let mut error = None;
    while (blocks.len() as u64) * BLOCK < want {
        let mut made = None;
        let mut tried = Err(windows::core::Error::empty());
        for flags in [D3D12_HEAP_FLAG_CREATE_NOT_ZEROED, D3D12_HEAP_FLAG_NONE] {
            // SAFETY: plain creation of a device-local buffer.
            tried = unsafe {
                device.CreateCommittedResource(
                    &heap,
                    flags,
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut made,
                )
            };
            if tried.is_ok() {
                break;
            }
        }
        match (tried, made) {
            (Ok(()), Some(block)) => blocks.push(block),
            (tried, _) => {
                error = tried.err();
                break;
            }
        }
    }
    let pageable: Vec<Option<ID3D12Pageable>> = blocks
        .iter()
        .map(|b| windows::core::Interface::cast::<ID3D12Pageable>(b).ok())
        .collect();
    let priorities = vec![D3D12_RESIDENCY_PRIORITY_MAXIMUM; pageable.len()];
    let prioritised = windows::core::Interface::cast::<ID3D12Device1>(device).is_ok_and(|device| {
        // SAFETY: two arrays of one length, the objects alive.
        unsafe {
            device.SetResidencyPriority(
                pageable.len() as u32,
                pageable.as_ptr(),
                priorities.as_ptr(),
            )
        }
        .is_ok()
    });
    let bytes = blocks.len() as u64 * BLOCK;
    RESERVED.store(bytes, Relaxed);
    tracing::info!(
        "vram cap: reserved {} MB of the card's memory in {} blocks of {} MB in {} ms (VICTORY_VRAM_CAP_RESERVE=1; wanted {} MB: the budget of {} MB less the cap of {} MB), residency priority maximum: {}; the layer counts its use less the reserve{}",
        bytes >> 20,
        blocks.len(),
        BLOCK >> 20,
        started.elapsed().as_millis(),
        want >> 20,
        budget >> 20,
        cap >> 20,
        if prioritised { "set" } else { "not set" },
        error.map_or(String::new(), |e| format!("; a block was refused: {e}"))
    );
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1 << 20;

    #[test]
    fn the_cap_parses_megabytes_and_ignores_the_rest() {
        assert_eq!(parse(None), None);
        assert_eq!(parse(Some("")), None);
        assert_eq!(parse(Some("abc")), None);
        assert_eq!(parse(Some("-1")), None);
        assert_eq!(
            parse(Some("16")),
            None,
            "a value in GB is a typo, not a 16 MB card"
        );
        assert_eq!(parse(Some("1023")), None);
        assert_eq!(parse(Some("1024")), Some(1024 * MB));
        assert_eq!(parse(Some(" 14400 ")), Some(14400 * MB));
    }

    #[test]
    fn the_budget_is_capped_only_downwards() {
        let card = 31_500 * MB;
        assert_eq!(
            capped_by(card, None),
            card,
            "off: the budget as the system gives it"
        );
        assert_eq!(capped_by(card, Some(14_400 * MB)), 14_400 * MB);
        assert_eq!(
            capped_by(10_000 * MB, Some(14_400 * MB)),
            10_000 * MB,
            "never raised"
        );
    }

    #[test]
    fn the_reserve_takes_what_is_over_the_cap_in_whole_blocks() {
        assert_eq!(reserve_bytes(31_500 * MB, 16_384 * MB), 15_104 * MB);
        assert_eq!(reserve_bytes(31_500 * MB, 14_400 * MB), 16_896 * MB);
        assert_eq!(
            reserve_bytes(16_000 * MB, 16_384 * MB),
            0,
            "a cap over the budget reserves nothing"
        );
        assert_eq!(reserve_bytes(16_384 * MB + BLOCK - 1, 16_384 * MB), 0);
    }

    #[test]
    fn the_layer_counts_its_use_less_the_reserve() {
        let (budget, cap) = (31_500 * MB, 16_384 * MB);
        let reserved = reserve_bytes(budget, cap);
        // 12.7 GB of the title's and the layer's, as on the 4070 Ti SUPER, plus the reserve.
        let (b, used) = seen_with(budget, 12_700 * MB + reserved, Some(cap), reserved);
        assert_eq!((b, used), (cap, 12_700 * MB));
        assert_eq!(
            seen_with(budget, 12_700 * MB, None, 0),
            (budget, 12_700 * MB),
            "off: as the system says"
        );
        assert_eq!(
            seen_with(budget, MB, Some(cap), reserved).1,
            0,
            "never below none"
        );
    }

    #[test]
    fn a_capped_5090_takes_the_full_card_idle_time_where_the_friend_did() {
        // RTX 5090 budget, with the 4070 Ti SUPER's 12.7 GB in use: roomy uncapped, past 85 %
        // of a 14.4 GB cap.
        let used = 12_700 * MB;
        let card = 31_500 * MB;
        let ms = |budget| crate::host::vram_idle_ms(Some([budget, used, 0, 0]));
        assert_eq!(ms(capped_by(card, None)), 5_000);
        assert_eq!(ms(capped_by(card, Some(14_400 * MB))), 1_000);
    }
}
