//! The PC checks the setup page shows, as plain findings with what to do.
//! Pure over the figures `probe` reads, so tested with made-up PCs.

use crate::caps::Adapter;

/// RAM and commit (RAM plus page file), in MB.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    pub ram_mb: u64,
    pub commit_limit_mb: u64,
    pub commit_free_mb: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    Bad,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub level: Level,
    pub what: String,
    /// What to do about it, empty when nothing.
    pub fix: String,
}

fn finding(level: Level, what: impl Into<String>, fix: impl Into<String>) -> Finding {
    Finding { level, what: what.into(), fix: fix.into() }
}

/// The game commits 33-35 GB, the launcher's low-memory profile starts under 48 GB of RAM
/// or 96 GB of commit (running-gta6.md).
const RAM_LOW_MB: u64 = 48 * 1024;
const COMMIT_LOW_MB: u64 = 96 * 1024;
const COMMIT_NEEDED_MB: u64 = 70 * 1024;
const CARD_LOW_MB: u64 = 12 * 1024;
const DISK_NEEDED_MB: u64 = 30 * 1024;
const TDR_SECONDS: u32 = 10;

/// What the PC looks like for the game.
pub struct Pc<'a> {
    pub card: Option<&'a Adapter>,
    pub memory: Memory,
    pub cache_free_mb: Option<u64>,
    pub tdr_delay: Option<u32>,
    /// Source checkouts only (its shader tests use dxil.dll; the game does not): `None` for a package.
    pub dxil: Option<bool>,
}

pub fn findings(pc: &Pc) -> Vec<Finding> {
    let mut out = Vec::new();
    match pc.card {
        None => out.push(finding(Level::Bad, "No DirectX 12 graphics card found.", "Install your graphics driver.")),
        Some(card) => {
            let driver = card.driver.as_deref().map(|d| format!(", driver {d}")).unwrap_or_default();
            let what = format!("{} ({} GB{driver})", card.name, card.vram_mb.div_ceil(1024));
            if !card.is_nvidia() {
                out.push(finding(Level::Warn, what, "Only NVIDIA cards have been tested so far."));
            } else if card.vram_mb < CARD_LOW_MB {
                out.push(finding(Level::Warn, what, "Under 12 GB of video memory: pick Low memory."));
            } else {
                out.push(finding(Level::Ok, what, ""));
            }
        }
    }

    let m = pc.memory;
    let ram = format!("{} GB RAM, {} GB with the page file", m.ram_mb.div_ceil(1024), m.commit_limit_mb / 1024);
    if m.ram_mb == 0 {
        out.push(finding(Level::Warn, "Memory could not be read.", ""));
    } else if m.commit_limit_mb < COMMIT_NEEDED_MB {
        out.push(finding(
            Level::Bad,
            ram,
            "Set a fixed page file of 48 GB (64 GB is safer): System, Advanced, Performance, Virtual memory. Then restart.",
        ));
    } else if m.ram_mb < RAM_LOW_MB || m.commit_limit_mb < COMMIT_LOW_MB {
        out.push(finding(Level::Warn, ram, "Close other programs before you play. Low memory helps here."));
    } else {
        out.push(finding(Level::Ok, ram, ""));
    }

    match pc.cache_free_mb {
        Some(free) if free < DISK_NEEDED_MB => out.push(finding(
            Level::Warn,
            format!("{} GB free for the shader cache", free / 1024),
            "Free at least 30 GB, or move the cache folder to another drive.",
        )),
        Some(free) => out.push(finding(Level::Ok, format!("{} GB free for the shader cache", free / 1024), "")),
        None => {}
    }

    match pc.tdr_delay {
        Some(s) if s >= TDR_SECONDS => out.push(finding(Level::Ok, format!("GPU timeout {s} s"), "")),
        other => out.push(finding(
            Level::Warn,
            format!("GPU timeout {} s", other.unwrap_or(2)),
            "A long GPU stall can end the game. Raise it to 10 s: Copy command, run it in an administrator PowerShell, restart.",
        )),
    }

    if pc.dxil == Some(false) {
        out.push(finding(
            Level::Warn,
            "Shader validator (dxil.dll) not found",
            "Only the source's shader tests use it: install the Windows 11 SDK to run them.",
        ));
    }
    out
}

/// The administrator command that raises the GPU timeout to 10 s.
pub const TDR_COMMAND: &str = "$k='HKLM:\\SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers'; \
Set-ItemProperty $k TdrDelay 10 -Type DWord; Set-ItemProperty $k TdrDdiDelay 10 -Type DWord";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::{VENDOR_AMD, VENDOR_NVIDIA};

    fn pc(card: Option<&Adapter>, ram_gb: u64, commit_gb: u64) -> Pc<'_> {
        Pc {
            card,
            memory: Memory { ram_mb: ram_gb * 1024, commit_limit_mb: commit_gb * 1024, commit_free_mb: 0 },
            cache_free_mb: Some(500 * 1024),
            tdr_delay: Some(10),
            dxil: None,
        }
    }

    fn levels(f: &[Finding]) -> Vec<Level> {
        f.iter().map(|f| f.level).collect()
    }

    #[test]
    fn a_big_pc_is_all_ok() {
        let card = Adapter { name: "NVIDIA GeForce RTX 5090".into(), vendor: VENDOR_NVIDIA, vram_mb: 32607, driver: Some("591.44".into()), dxr_tier: 11 };
        let f = findings(&pc(Some(&card), 96, 160));
        assert_eq!(levels(&f), [Level::Ok; 4]);
        assert_eq!(f[0].what, "NVIDIA GeForce RTX 5090 (32 GB, driver 591.44)");
    }

    #[test]
    fn a_32_gb_pc_gets_page_file_advice() {
        let card = Adapter { name: "NVIDIA GeForce RTX 4070".into(), vendor: VENDOR_NVIDIA, vram_mb: 12282, ..Adapter::default() };
        let f = findings(&pc(Some(&card), 32, 37));
        assert_eq!(f[1].level, Level::Bad);
        assert!(f[1].fix.contains("page file"));
        let f = findings(&pc(Some(&card), 32, 80));
        assert_eq!(f[1].level, Level::Warn);
    }

    #[test]
    fn other_cards_small_disks_short_timeouts_and_no_validator() {
        let amd = Adapter { name: "AMD Radeon RX 9070 XT".into(), vendor: VENDOR_AMD, vram_mb: 16304, ..Adapter::default() };
        let mut p = pc(Some(&amd), 64, 128);
        p.cache_free_mb = Some(10 * 1024);
        p.tdr_delay = None;
        p.dxil = Some(false);
        let f = findings(&p);
        assert_eq!(levels(&f), [Level::Warn, Level::Ok, Level::Warn, Level::Warn, Level::Warn]);
        assert_eq!(f[3].what, "GPU timeout 2 s");
        assert_eq!(findings(&pc(None, 64, 128))[0].level, Level::Bad);
        // A package never reports the validator: the game does not load it.
        p.dxil = None;
        assert_eq!(findings(&p).len(), 4);
    }
}
