//! What the chosen graphics card can do: which ray tracing, upscaling and
//! frame generation choices the launcher offers. Pure logic over [`Adapter`],
//! so it is tested with made-up cards; `probe` fills it from DXGI and D3D12.

pub const VENDOR_NVIDIA: u32 = 0x10de;
pub const VENDOR_AMD: u32 = 0x1002;
pub const VENDOR_INTEL: u32 = 0x8086;

/// D3D12_RAYTRACING_TIER_1_1, as the launcher stores it (tier * 10).
pub const DXR_TIER_1_1: u32 = 11;

/// One graphics card as DXGI and D3D12 report it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Adapter {
    pub name: String,
    pub vendor: u32,
    pub vram_mb: u64,
    /// The driver version as the vendor writes it (NVIDIA: `591.44`).
    pub driver: Option<String>,
    /// D3D12 ray tracing tier times ten: 0 none, 10 for 1.0, 11 for 1.1.
    pub dxr_tier: u32,
}

impl Adapter {
    pub fn is_nvidia(&self) -> bool {
        self.vendor == VENDOR_NVIDIA
    }

    /// The GeForce RTX generation (20, 30, 40, 50) read from the card's
    /// name; `None` for a card without the RTX features DLSS needs.
    pub fn rtx_generation(&self) -> Option<u32> {
        if !self.is_nvidia() {
            return None;
        }
        rtx_generation(&self.name)
    }

    /// DLSS super resolution: any NVIDIA RTX card.
    pub fn dlss(&self) -> bool {
        self.rtx_generation().is_some()
    }

    /// The highest DLSS frame generation factor: 0 none, 2 on RTX 40,
    /// 4 on RTX 50 (multi frame generation).
    pub fn frame_gen_max(&self) -> u8 {
        match self.rtx_generation() {
            Some(g) if g >= 50 => 4,
            Some(40) => 2,
            _ => 0,
        }
    }

    /// Hardware ray tracing through DXR needs tier 1.1 (inline ray queries).
    pub fn hardware_rt(&self) -> bool {
        self.dxr_tier >= DXR_TIER_1_1
    }

    pub fn vendor_name(&self) -> &'static str {
        match self.vendor {
            VENDOR_NVIDIA => "NVIDIA",
            VENDOR_AMD => "AMD",
            VENDOR_INTEL => "Intel",
            _ => "Other",
        }
    }
}

/// The RTX generation in an NVIDIA card's name.
pub fn rtx_generation(name: &str) -> Option<u32> {
    let up = name.to_ascii_uppercase();
    if !up.contains("RTX") {
        return None;
    }
    if up.contains("BLACKWELL") {
        return Some(50);
    }
    if up.contains(" ADA") {
        return Some(40);
    }
    let after = &up[up.find("RTX")? + 3..];
    let token = after.split_whitespace().next().unwrap_or("");
    if token.len() == 5 && token.starts_with('A') && token[1..].bytes().all(|b| b.is_ascii_digit()) {
        return Some(30);
    }
    if token.len() == 4 && token.bytes().all(|b| b.is_ascii_digit()) {
        let generation: u32 = token[..2].parse().ok()?;
        if (20..=90).contains(&generation) && generation.is_multiple_of(10) && !up.contains("QUADRO") {
            return Some(generation);
        }
    }
    // TITAN RTX, Quadro RTX and anything else with RTX: Turing at least.
    Some(20)
}

/// The card the game runs on: VIctory makes its device on the default adapter
/// (`D3D12CreateDevice(None, ..)`), DXGI's first, which Windows' graphics
/// settings choose on a PC with two cards.
pub fn pick(adapters: &[Adapter]) -> Option<&Adapter> {
    adapters.first()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(name: &str, vendor: u32, dxr: u32) -> Adapter {
        Adapter { name: name.into(), vendor, vram_mb: 16384, driver: None, dxr_tier: dxr }
    }

    #[test]
    fn generations_from_names() {
        let cases = [
            ("NVIDIA GeForce RTX 5090", Some(50)),
            ("NVIDIA GeForce RTX 4070 SUPER", Some(40)),
            ("NVIDIA GeForce RTX 3060 Laptop GPU", Some(30)),
            ("NVIDIA GeForce RTX 2080 Ti", Some(20)),
            ("NVIDIA RTX A6000", Some(30)),
            ("NVIDIA RTX 6000 Ada Generation", Some(40)),
            ("NVIDIA RTX PRO 6000 Blackwell Workstation Edition", Some(50)),
            ("NVIDIA TITAN RTX", Some(20)),
            ("Quadro RTX 8000", Some(20)),
            ("NVIDIA GeForce GTX 1080 Ti", None),
        ];
        for (name, want) in cases {
            assert_eq!(rtx_generation(name), want, "{name}");
        }
    }

    #[test]
    fn dlss_and_frame_generation_follow_the_card() {
        let rtx50 = card("NVIDIA GeForce RTX 5090", VENDOR_NVIDIA, 11);
        let rtx40 = card("NVIDIA GeForce RTX 4080", VENDOR_NVIDIA, 11);
        let rtx30 = card("NVIDIA GeForce RTX 3080", VENDOR_NVIDIA, 11);
        let gtx = card("NVIDIA GeForce GTX 1660", VENDOR_NVIDIA, 0);
        let amd = card("AMD Radeon RX 9070 XT", VENDOR_AMD, 11);
        assert_eq!([rtx50.frame_gen_max(), rtx40.frame_gen_max(), rtx30.frame_gen_max()], [4, 2, 0]);
        assert!(rtx30.dlss() && !gtx.dlss() && !amd.dlss());
        assert_eq!(amd.frame_gen_max(), 0);
        // A name that says RTX on another vendor's card is not NVIDIA.
        assert!(!card("RTX 5090", VENDOR_AMD, 11).dlss());
    }

    #[test]
    fn hardware_ray_tracing_needs_tier_1_1() {
        assert!(card("x", VENDOR_AMD, 11).hardware_rt());
        assert!(!card("x", VENDOR_NVIDIA, 10).hardware_rt());
        assert!(!card("x", VENDOR_NVIDIA, 0).hardware_rt());
    }

    #[test]
    fn the_default_adapter_is_picked_as_victory_does() {
        let mut igpu = card("Intel UHD", VENDOR_INTEL, 0);
        igpu.vram_mb = 128;
        let big = card("NVIDIA GeForce RTX 4090", VENDOR_NVIDIA, 11);
        assert_eq!(pick(&[big.clone(), igpu.clone()]), Some(&big));
        assert_eq!(pick(&[igpu.clone(), big]), Some(&igpu));
        assert_eq!(pick(&[]), None);
    }
}
