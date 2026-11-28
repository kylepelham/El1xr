//! (El1xr) `VICTORY_OVERLAY_SPLIT=1` (live, default off): the F10 overlay adds where a frame's
//! time goes, CPU preparing against GPU busy, with what renders (render and output size, the
//! upscaler, ray tracing) and the system's free commit when it is under 8 GB. Nothing new is
//! measured: the present path's frame-rate line hands over figures it already has.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// `VICTORY_OVERLAY_SPLIT=1`.
pub(crate) fn enabled() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_OVERLAY_SPLIT");
    ON.get_bool()
}

/// Per frame, in microseconds, from the last frame-rate line: preparing submissions on the CPU,
/// and the card busy (its clock less the time nothing of ours was queued).
static PREP_US: AtomicU64 = AtomicU64::new(0);
static BUSY_US: AtomicU64 = AtomicU64::new(u64::MAX);

/// From the frame-rate line: ms preparing submissions per frame.
pub(crate) fn set_prep(ms: f64) {
    PREP_US.store((ms.max(0.0) * 1000.0) as u64, Relaxed);
}

/// From the card's clock line: ms of the frame the card had our work.
pub(crate) fn set_busy(ms: f64) {
    BUSY_US.store((ms.max(0.0) * 1000.0) as u64, Relaxed);
}

/// Free commit under this shows (bytes).
const LOW_COMMIT: f64 = 8.0 * 1024.0 * 1024.0 * 1024.0;

/// What the split rows show.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Split {
    pub prep_ms: f64,
    /// `None` before the card's clock line ran.
    pub busy_ms: Option<f64>,
    pub output: (u32, u32),
    pub render: (u32, u32),
    /// `DLSS Quality`, `Stretch Balanced`, `Native`, ...
    pub upscaler: String,
    pub ray_tracing: bool,
    /// Free commit in GB, only when under 8 GB.
    pub low_commit_gb: Option<f64>,
}

/// The figures now, or `None` with the switch off.
pub(crate) fn sample() -> Option<Split> {
    if !enabled() {
        return None;
    }
    use victory_core::settings;
    let native = crate::menu::primary_display_size;
    let start = crate::menu::display::render_info(settings::launched, native);
    let output = start.output;
    let (render, upscaler) = if victory_core::live_resolution::armed() {
        use victory_core::live_resolution::{Choice, render_for};
        let resolution =
            victory_core::render_plan::chosen_resolution(settings::get).map(|(r, _)| r);
        let choice = Choice::from_values(
            resolution.as_deref(),
            settings::get("VICTORY_UPSCALE").as_deref(),
            settings::get("VICTORY_UPSCALE_QUALITY").as_deref(),
            output,
            native,
        );
        let tag = crate::menu::display::render_info(settings::get, native).tag;
        (render_for(output, &choice), tag)
    } else {
        (start.render.unwrap_or(output), start.tag)
    };
    let busy = BUSY_US.load(Relaxed);
    let free = crate::commitline::free_commit() as f64;
    Some(Split {
        prep_ms: PREP_US.load(Relaxed) as f64 / 1000.0,
        busy_ms: (busy != u64::MAX).then(|| busy as f64 / 1000.0),
        output,
        render,
        upscaler,
        ray_tracing: settings::launched("VICTORY_RAY_TRACING")
            .is_some_and(|v| !matches!(v.trim(), "" | "off")),
        low_commit_gb: (free > 0.0 && free < LOW_COMMIT).then(|| free / LOW_COMMIT * 8.0),
    })
}

/// The overlay's rows for `split`: label at the left, value at the right.
pub(crate) fn rows(split: &Split) -> Vec<(&'static str, String)> {
    let size = |(w, h): (u32, u32)| format!("{w}x{h}");
    let upscaler = match split.upscaler.as_str() {
        "no upscaler" => "Native",
        "title's upscaler" => "Title FSR",
        tag => tag,
    };
    let mut v = vec![
        ("CPU prep", format!("{:.1} ms", split.prep_ms)),
        (
            "GPU busy",
            split
                .busy_ms
                .map_or("n/a".into(), |ms| format!("{ms:.1} ms")),
        ),
        (
            "Render",
            if split.render == split.output {
                size(split.output)
            } else {
                format!("{} \u{2192} {}", size(split.render), size(split.output))
            },
        ),
        (
            "Upscale",
            format!(
                "{upscaler}  \u{b7}  RT {}",
                if split.ray_tracing { "on" } else { "off" }
            ),
        ),
    ];
    if let Some(gb) = split.low_commit_gb {
        v.push(("Free commit", format!("{gb:.1} GB")));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split() -> Split {
        Split {
            prep_ms: 6.24,
            busy_ms: Some(21.46),
            output: (3840, 2160),
            render: (2560, 1440),
            upscaler: "DLSS Quality".into(),
            ray_tracing: true,
            low_commit_gb: None,
        }
    }

    #[test]
    fn rows_read_cpu_gpu_render_and_upscale() {
        let r = rows(&split());
        assert_eq!(
            r,
            [
                ("CPU prep", "6.2 ms".to_string()),
                ("GPU busy", "21.5 ms".to_string()),
                ("Render", "2560x1440 \u{2192} 3840x2160".to_string()),
                ("Upscale", "DLSS Quality  \u{b7}  RT on".to_string()),
            ]
        );
        let native = Split {
            render: (2560, 1440),
            output: (2560, 1440),
            upscaler: "no upscaler".into(),
            ray_tracing: false,
            busy_ms: None,
            low_commit_gb: Some(5.24),
            ..split()
        };
        let r = rows(&native);
        assert_eq!(r[1].1, "n/a");
        assert_eq!(r[2].1, "2560x1440");
        assert_eq!(r[3].1, "Native  \u{b7}  RT off");
        assert_eq!(r[4], ("Free commit", "5.2 GB".to_string()));
        let title = Split {
            upscaler: "title's upscaler".into(),
            ..split()
        };
        assert!(rows(&title)[3].1.starts_with("Title FSR"));
    }

    /// The switch is live: on and off in one run.
    #[test]
    fn the_switch_is_live() {
        let _lock = crate::menu::model::registry_lock();
        assert!(!enabled());
        assert_eq!(sample(), None);
        victory_core::settings::set("VICTORY_OVERLAY_SPLIT", "1").unwrap();
        set_prep(4.5);
        set_busy(12.25);
        let s = sample().expect("on");
        assert_eq!((s.prep_ms, s.busy_ms), (4.5, Some(12.25)));
        victory_core::settings::set("VICTORY_OVERLAY_SPLIT", "").unwrap();
        assert!(!enabled());
    }
}
