//! (gpuaudit, #399) Read-only audit counters for `chad.dll` XDSP streams
//! (`VICTORY_GPU_AUDIT=1` or `VICTORY_DSP_CONVOLVE=1`).

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[inline]
pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("VICTORY_GPU_AUDIT").is_some_and(|v| v == "1")
            || std::env::var_os("VICTORY_DSP_CONVOLVE").is_some_and(|v| v == "1")
    })
}

/// Key: (kind, options, channels, frames, ir_floats).
/// Value: (activations, submits, nonzero_input_submits, computed_submits).
type Key = (u32, u32, u32, u32, u32);

struct State {
    entries: BTreeMap<Key, [u64; 4]>,
    last_log: Instant,
    convolver_none: u64,
    process_us_total: u64,
    process_us_max: u64,
    out_nz: u64,
    out_nan_inf: u64,
    peak_abs: f32,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

fn state() -> &'static Mutex<State> {
    STATE.get_or_init(|| {
        Mutex::new(State {
            entries: BTreeMap::new(),
            last_log: Instant::now(),
            convolver_none: 0,
            process_us_total: 0,
            process_us_max: 0,
            out_nz: 0,
            out_nan_inf: 0,
            peak_abs: 0.0,
        })
    })
}

pub(super) fn note_convolve_result(us: u64, output: &[f32]) {
    if !on() {
        return;
    }
    let mut nz = false;
    let mut bad = false;
    let mut peak = 0.0f32;
    for &v in output {
        if !v.is_finite() {
            bad = true;
        } else {
            let a = v.abs();
            if a > 0.0 {
                nz = true;
            }
            if a > peak {
                peak = a;
            }
        }
    }
    let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
    s.process_us_total += us;
    if us > s.process_us_max {
        s.process_us_max = us;
    }
    if nz {
        s.out_nz += 1;
    }
    if bad {
        s.out_nan_inf += 1;
    }
    if peak > s.peak_abs {
        s.peak_abs = peak;
    }
}

pub(super) fn note_activate(
    kind: u32,
    options: u32,
    channels: u32,
    frames: u32,
    ir_floats: u32,
    computed: bool,
) {
    if !on() {
        return;
    }
    let key = (kind, options, channels, frames, ir_floats);
    let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
    let first = !s.entries.contains_key(&key);
    s.entries.entry(key).or_insert([0; 4])[0] += 1;
    if !computed {
        s.convolver_none += 1;
    }
    if first {
        tracing::info!(
            kind,
            options,
            channels,
            frames,
            ir_floats,
            computed,
            "gpu_audit dsp: first stream shape activated"
        );
    }
}

pub(super) fn note_submit(
    kind: u32,
    options: u32,
    channels: u32,
    frames: u32,
    ir_floats: u32,
    nonzero_input: bool,
    computed: bool,
) {
    if !on() {
        return;
    }
    let key = (kind, options, channels, frames, ir_floats);
    let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
    let e = s.entries.entry(key).or_insert([0; 4]);
    e[1] += 1;
    if nonzero_input {
        e[2] += 1;
    }
    if computed {
        e[3] += 1;
    }
    if s.last_log.elapsed() >= Duration::from_secs(5) {
        s.last_log = Instant::now();
        let summary: Vec<String> = s
            .entries
            .iter()
            .map(|(&(k, o, ch, fr, ir), &[act, sub, nz, cmp])| {
                format!(
                    "(k={k},opt={o},ch={ch},fr={fr},ir={ir}: act={act} sub={sub} nz={nz} cmp={cmp})"
                )
            })
            .collect();
        tracing::info!(
            "gpu_audit dsp: convolve(none={} us_total={} us_max={} out_nz={} nan_inf={} peak={:.4}) {}",
            s.convolver_none,
            s.process_us_total,
            s.process_us_max,
            s.out_nz,
            s.out_nan_inf,
            s.peak_abs,
            summary.join(" ")
        );
    }
}
