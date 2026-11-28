//! (El1xr) `VICTORY_LIVE_RESOLUTION=1`: the in-game menu's Resolution,
//! Upscaler and Quality rows applied while the title runs
//! (`victory_core::live_resolution`). Each change plans the render size from
//! the three rows and asks for it at the next upscale; the upscaler and the
//! DLSS mode go to `victory_gpu::upscale_live` with it. Off is a stretch at
//! the full size (the title's own FSR 4 makes no context at 4K).

use victory_core::live_resolution::{self, Choice, Upscaler};
use victory_core::render_plan::{TITLE_OUTPUT, chosen_resolution};
use victory_core::settings::{get, on_change};
use victory_gpu::upscale_live::{Live, Request, request};

/// The rows that become live.
const ROWS: [&str; 3] = [
    "VICTORY_RESOLUTION",
    "VICTORY_UPSCALE",
    "VICTORY_UPSCALE_QUALITY",
];

/// Hooks the three rows (so the menu shows them Live) and asks for what they
/// hold now: the title started at the full size, this is the first size.
pub fn register() {
    for name in ROWS {
        on_change(name, |_| apply());
    }
    apply();
}

/// The upscale that stands in for the title's for `upscaler`.
fn mode(upscaler: Upscaler) -> Live {
    match upscaler {
        Upscaler::Off | Upscaler::Stretch => Live::Stretch,
        Upscaler::Dlss => Live::Dlss,
    }
}

fn apply() {
    let started = victory_loader::resolution::asked_output().unwrap_or(TITLE_OUTPUT);
    let resolution = chosen_resolution(get).map(|(r, _)| r);
    let choice = Choice::from_values(
        resolution.as_deref(),
        get("VICTORY_UPSCALE").as_deref(),
        get("VICTORY_UPSCALE_QUALITY").as_deref(),
        started,
        victory_gpu::menu::primary_display_size,
    );
    request(Request {
        mode: Some(mode(choice.upscaler)),
        quality: Some(choice.quality.ngx as i32),
        sharpness: None,
    });
    match live_resolution::request(choice) {
        Some(render) => tracing::info!(
            target_size = ?choice.target,
            render = ?render,
            upscaler = choice.upscaler.name(),
            quality = choice.quality.label,
            "live resolution: change requested"
        ),
        None => tracing::warn!("live resolution: not armed; unchanged"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_is_a_stretch_and_dlss_is_dlss() {
        assert_eq!(mode(Upscaler::Off), Live::Stretch);
        assert_eq!(mode(Upscaler::Stretch), Live::Stretch);
        assert_eq!(mode(Upscaler::Dlss), Live::Dlss);
    }
}
