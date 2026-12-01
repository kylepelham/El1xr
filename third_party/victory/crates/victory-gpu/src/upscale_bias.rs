//! (upscale60) `VICTORY_UPSCALE_MIP_BIAS`: a texture LOD bias for the render
//! scale, on the samplers made from the title's descriptions.
//!
//! An upscaler that renders below the output and restores detail over
//! frames (DLSS, FSR) wants material textures sampled as at the output size:
//! a bias of `log2(render / output)` (NVIDIA's DLSS programming guide), -1 at
//! DLSS Performance, -1.58 at Ultra performance. Whether the title already
//! biases for its own scale is what the census tells (it does not run without
//! the switch).
//!
//! - unset, `0`, `off`: nothing, not even the census (one load per sampler).
//! - `census`: no change; logs how many of the title's anisotropic samplers
//!   carry each bias (`upscale mip bias: census`).
//! - `auto`: `log2(VICTORY_FFX_SCALE)` when the title's FidelityFX upscaler
//!   renders below the output (`VICTORY_UPSCALER=7`, the render plan's, with
//!   a scale below 1), else nothing; plus the census.
//! - a number (-3..0): that bias, plus the census.
//!
//! Only anisotropic samplers with a mip filter that do not compare get it:
//! the title's material samplers; its post-processing, shadow and interface
//! samplers are linear or point and keep their LODs. Samplers written as
//! immediates in shader code are not seen here. Read once (restart): the
//! samplers are made once.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;

const SWITCH: &str = "VICTORY_UPSCALE_MIP_BIAS";

/// What the switch asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Mode {
    /// Count the title's biases.
    pub census: bool,
    /// Added to the samplers that take it (0: none).
    pub add: f32,
}

const OFF: Mode = Mode {
    census: false,
    add: 0.0,
};

/// The mode for the switch's `value`, with the render plan's
/// `VICTORY_UPSCALER` and `VICTORY_FFX_SCALE`.
pub(crate) fn mode(value: Option<&str>, upscaler: Option<&str>, ffx_scale: Option<&str>) -> Mode {
    let value = value.map(str::trim).unwrap_or("");
    match value.to_ascii_lowercase().as_str() {
        "" | "0" | "off" => OFF,
        "census" => Mode {
            census: true,
            add: 0.0,
        },
        "auto" => {
            let ffx = upscaler.map(str::trim) == Some("7");
            let scale = ffx_scale
                .and_then(|s| s.trim().parse::<f32>().ok())
                .filter(|s| s.is_finite() && *s > 0.0);
            let add = match scale {
                Some(s) if ffx && s < 1.0 => s.log2().max(-3.0),
                _ => 0.0,
            };
            Mode { census: true, add }
        }
        number => match number.parse::<f32>() {
            Ok(v) if v.is_finite() => Mode {
                census: true,
                add: v.clamp(-3.0, 0.0),
            },
            _ => OFF,
        },
    }
}

fn current() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let get = |name: &str| std::env::var(name).ok();
        let m = mode(get(SWITCH).as_deref(), get("VICTORY_UPSCALER").as_deref(), get("VICTORY_FFX_SCALE").as_deref());
        if m.census {
            tracing::info!(
                add = m.add,
                value = get(SWITCH).unwrap_or_default(),
                ffx_scale = get("VICTORY_FFX_SCALE").unwrap_or_default(),
                "upscale mip bias: {SWITCH} adds {:.2} to the title's anisotropic mipped samplers{}",
                m.add,
                if m.add == 0.0 { " (none: census only)" } else { "" }
            );
        }
        m
    })
}

/// Census buckets: the title's bias in quarter levels from -4 to +4, and
/// one for anything else.
const BUCKETS: usize = 34;
static CENSUS: [AtomicU64; BUCKETS] = [const { AtomicU64::new(0) }; BUCKETS];
static SEEN: AtomicU64 = AtomicU64::new(0);

pub(crate) fn bucket(bias: f32) -> usize {
    let q = (bias * 4.0).round();
    if q.is_finite() && (-16.0..=16.0).contains(&q) {
        (q + 16.0) as usize
    } else {
        BUCKETS - 1
    }
}

fn census(bias: f32) {
    CENSUS[bucket(bias)].fetch_add(1, Relaxed);
    let n = SEEN.fetch_add(1, Relaxed) + 1;
    if n == 64 || n == 1024 || n.is_multiple_of(16384) {
        let counts: Vec<String> = CENSUS
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                let c = c.load(Relaxed);
                (c > 0).then(|| {
                    if i == BUCKETS - 1 {
                        format!("other:{c}")
                    } else {
                        format!("{:+.2}:{c}", (i as f32 - 16.0) / 4.0)
                    }
                })
            })
            .collect();
        tracing::info!(
            samplers = n,
            "upscale mip bias: census of the title's anisotropic mipped samplers by bias: {}",
            counts.join(" ")
        );
    }
}

/// `desc` with the bias the switch asks for, if `material` (anisotropic,
/// mipped, not comparing). Counts it for the census.
pub(crate) fn adjust(desc: D3D12_SAMPLER_DESC, material: bool) -> D3D12_SAMPLER_DESC {
    let m = current();
    if !material || !m.census {
        return desc;
    }
    census(desc.MipLODBias);
    with(desc, m.add)
}

pub(crate) fn with(desc: D3D12_SAMPLER_DESC, add: f32) -> D3D12_SAMPLER_DESC {
    if add == 0.0 || !desc.MipLODBias.is_finite() {
        return desc;
    }
    D3D12_SAMPLER_DESC {
        MipLODBias: (desc.MipLODBias + add).clamp(D3D12_MIP_LOD_BIAS_MIN, D3D12_MIP_LOD_BIAS_MAX),
        ..desc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_values_change_nothing() {
        for v in [
            None,
            Some(""),
            Some("0"),
            Some("off"),
            Some("junk"),
            Some("nan"),
        ] {
            assert_eq!(mode(v, Some("7"), Some("0.5")), OFF, "{v:?}");
        }
    }

    #[test]
    fn auto_follows_the_render_plan() {
        let auto = |up: Option<&str>, s: Option<&str>| mode(Some("auto"), up, s);
        assert_eq!(
            auto(Some("7"), Some("0.5")),
            Mode {
                census: true,
                add: -1.0
            }
        );
        let up = auto(Some("7"), Some("0.33333334")).add;
        assert!((up - (-1.585)).abs() < 1e-3, "{up}");
        let q = auto(Some("7"), Some("0.6666667")).add;
        assert!((q - (-0.585)).abs() < 1e-3, "{q}");
        // At the output, with the title's own upscaler, or with no scale: census only.
        assert_eq!(
            auto(Some("7"), Some("1")),
            Mode {
                census: true,
                add: 0.0
            }
        );
        assert_eq!(
            auto(None, Some("0.5")),
            Mode {
                census: true,
                add: 0.0
            }
        );
        assert_eq!(
            auto(Some("7"), None),
            Mode {
                census: true,
                add: 0.0
            }
        );
        assert_eq!(auto(Some("7"), Some("0.01")).add, -3.0);
        assert_eq!(mode(Some(" AUTO "), Some("7"), Some("0.5")).add, -1.0);
    }

    #[test]
    fn numbers_and_census() {
        assert_eq!(
            mode(Some("census"), Some("7"), Some("0.5")),
            Mode {
                census: true,
                add: 0.0
            }
        );
        assert_eq!(
            mode(Some("-0.5"), None, None),
            Mode {
                census: true,
                add: -0.5
            }
        );
        assert_eq!(mode(Some("-9"), None, None).add, -3.0);
        assert_eq!(mode(Some("2"), None, None).add, 0.0);
    }

    #[test]
    fn the_bias_is_added_and_kept_in_range() {
        let d = D3D12_SAMPLER_DESC {
            MipLODBias: 0.25,
            MaxAnisotropy: 16,
            ..Default::default()
        };
        assert_eq!(with(d, -1.0).MipLODBias, -0.75);
        assert_eq!(with(d, 0.0).MipLODBias, 0.25);
        let low = D3D12_SAMPLER_DESC {
            MipLODBias: -15.5,
            ..d
        };
        assert_eq!(with(low, -1.0).MipLODBias, D3D12_MIP_LOD_BIAS_MIN);
        let nan = D3D12_SAMPLER_DESC {
            MipLODBias: f32::NAN,
            ..d
        };
        assert!(with(nan, -1.0).MipLODBias.is_nan());
        assert_eq!(with(d, -1.0).MaxAnisotropy, 16);
    }

    #[test]
    fn census_buckets_are_quarter_levels() {
        assert_eq!(bucket(0.0), 16);
        assert_eq!(bucket(-1.0), 12);
        assert_eq!(bucket(-0.58), 14);
        assert_eq!(bucket(4.0), 32);
        assert_eq!(bucket(-4.0), 0);
        assert_eq!(bucket(9.0), BUCKETS - 1);
        assert_eq!(bucket(f32::NAN), BUCKETS - 1);
    }
}
