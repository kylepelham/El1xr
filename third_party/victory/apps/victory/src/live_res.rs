//! (El1xr) `VICTORY_LIVE_RESOLUTION=1`: the in-game menu's Resolution,
//! Upscaler and Quality rows applied while the title runs
//! (`victory_core::live_resolution`). Each change plans the render size from
//! the three rows and asks for it at the next upscale; the upscaler and the
//! DLSS mode follow on the first frame drawn at it (`victory_hle`'s ffx
//! dispatch). Off is the stretch at the allocation (the title's own FSR 4
//! makes no context at 4K). `VICTORY_LIVE_RES_PROBE` steps the rows on a
//! timeline through the settings registry, as the menu would.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use victory_core::live_resolution::{self, Choice, ROWS};
use victory_core::render_plan::{TITLE_OUTPUT, chosen_resolution};
use victory_core::settings::{get, on_change};

/// Hooks the three rows and asks for what they hold now: the title started
/// at the allocation, this is the first size written.
pub fn register() {
    for name in ROWS {
        on_change(name, |_| apply());
    }
    apply();
    probe();
}

/// `VICTORY_LIVE_RES_PROBE`: each step through `settings::set` at its time
/// (seconds since the process started), logged as `live resolution: probe`.
fn probe() {
    let Ok(spec) = std::env::var(live_resolution::PROBE) else {
        return;
    };
    let steps = match live_resolution::parse_probe(&spec) {
        Ok(steps) => steps,
        Err(why) => {
            tracing::error!(why, "live resolution: probe refused; no change will be made");
            return;
        }
    };
    let _ = std::thread::Builder::new()
        .name("live-res-probe".into())
        .spawn(move || {
            let start = victory_core::settings::started();
            for step in steps {
                let at = Duration::from_secs_f64(step.at_s);
                if let Some(wait) = at.checked_sub(start.elapsed()) {
                    std::thread::sleep(wait);
                }
                let done = victory_core::settings::set(step.name, &step.value);
                tracing::info!(
                    at_s = step.at_s,
                    name = step.name,
                    value = step.value,
                    ?done,
                    "live resolution: probe"
                );
            }
        });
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
    watch();
}

/// One watcher at a time: a change still unwritten after two seconds means
/// no upscale was dispatched (the title skipped its upscale pass).
fn watch() {
    static WATCHING: AtomicBool = AtomicBool::new(false);
    if WATCHING.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(2));
        WATCHING.store(false, Ordering::Release);
        if live_resolution::waiting() {
            tracing::warn!(
                "live resolution: a change waited 2 s with no upscale dispatch; not applied yet"
            );
        }
    });
}
