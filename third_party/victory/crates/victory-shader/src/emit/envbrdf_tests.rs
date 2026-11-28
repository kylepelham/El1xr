//! The title's three environment BRDF table bakes (`PS_IntegrateEnvBRDF*`, 256x256, drawn once
//! at start-up) run on the host GPU with `VICTORY_FIXED_TRIPS_CHAIN` off and on, against the
//! same translation with no loop limit at all, and the GGX table against a CPU reference.
//!
//! The containers are not in the repository: set `ENVBRDF_DIR` to a folder of them
//! (`<name>.<hash>.cdxil`, as `VICTORY_DUMP_MATCH` writes them); `ENVBRDF_OUT` also writes each
//! table as raw RGBA32F (`<hash>.<off|on|full>.f32`). Needs the Windows SDK's `dxc.exe` for
//! the vertex shader that feeds them. Set `VICTORY_WARP=1` to draw on WARP.

use super::host::{Draw, Host, Root};
use super::isa_fixes::{Fix, set_for_test};
use super::{HostShader, translate};

const SIZE: u32 = 256;

/// The bakes: GGX (R, G scale and bias; three loops), Beckmann, thin film.
const TABLES: [&str; 3] = ["a467d848ace5810d", "8992ac65c3b6b5eb", "f9b6e2728e0628b0"];

/// Passes the table coordinate through as the title's own vertex shader does:
/// TEXCOORD0 = (u, v, 0, 1), u and v the texel centres.
const VS: &str = r#"
struct O { float4 pos : SV_Position; float4 t0 : TEXCOORD0; float4 t1 : TEXCOORD1; };
O vs(float4 p : POSITION, float2 uv : TEXCOORD0) {
    O o;
    o.pos = p;
    o.t0 = float4(uv, 0, 1);
    o.t1 = float4(0, 0, 0, 0);
    return o;
}
"#;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Arm {
    /// Neither trips switch: the pixel stage's 128 iterations.
    Off,
    /// `VICTORY_FIXED_TRIPS_CHAIN=1`.
    On,
    /// No switch, but a loop room past every count: the shader's own loop, uncut.
    Full,
}

fn translated(container: &[u8], arm: Arm) -> HostShader {
    set_for_test(Fix::FixedTrips, Some(false));
    set_for_test(Fix::FixedTripsChain, Some(arm == Arm::On));
    let room = if arm == Arm::Full { 1 << 16 } else { 0 };
    super::lower::loop_keep::FORCED.set(Some((false, room)));
    let s = translate(container).expect("translates");
    super::lower::loop_keep::FORCED.set(None);
    set_for_test(Fix::FixedTrips, None);
    set_for_test(Fix::FixedTripsChain, None);
    s
}

fn dxc() -> Option<std::path::PathBuf> {
    let dxc = super::validator::Validator::default_path()?.with_file_name("dxc.exe");
    dxc.exists().then_some(dxc)
}

/// The atomic adds in `dxil` (its disassembly's `atomicBinOp` calls).
fn atomics(dxil: &[u8], name: &str) -> usize {
    let dir = std::env::temp_dir().join(format!("victory-envbrdf-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp");
    let path = dir.join(format!("{name}.dxil"));
    std::fs::write(&path, dxil).expect("write");
    let ran = std::process::Command::new(dxc().expect("dxc"))
        .arg("-dumpbin")
        .arg(&path)
        .output()
        .expect("dxc");
    assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
    String::from_utf8_lossy(&ran.stdout).matches("call i32 @dx.op.atomicBinOp").count()
}

fn vertex_shader() -> Option<HostShader> {
    let dxc = dxc()?;
    let dir = std::env::temp_dir().join(format!("victory-envbrdf-{}", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    let src = dir.join("vs.hlsl");
    let out = dir.join("vs.bin");
    std::fs::write(&src, VS).ok()?;
    let ran = std::process::Command::new(dxc)
        .args(["-T", "vs_6_6", "-E", "vs", "-Fo"])
        .arg(&out)
        .arg(&src)
        .output()
        .ok()?;
    assert!(
        ran.status.success(),
        "{}",
        String::from_utf8_lossy(&ran.stderr)
    );
    let mut vs = super::host::stub_vs(&super::host::stub_ps()).ok()?;
    vs.dxil = std::fs::read(out).ok()?;
    Some(vs)
}

fn draw(host: &Host, vs: &HostShader, ps: &HostShader) -> Vec<[f32; 4]> {
    let (root, pso) = host.pipeline(vs, ps).expect("pipeline");
    // A full-screen triangle: POSITION (4 floats), TEXCOORD0 (2 floats); texel (x, y) reads
    // ((x + 0.5) / 256, (y + 0.5) / 256).
    let vertices = [
        -1.0, -1.0, 0.5, 1.0, 0.0, 1.0, //
        -1.0, 3.0, 0.5, 1.0, 0.0, -1.0, //
        3.0, -1.0, 0.5, 1.0, 2.0, 1.0,
    ];
    let roots = vec![
        (
            0,
            Root::Constants(vec![0; vs.user_data_dwords().max(1) as usize]),
        ),
        (
            1,
            Root::Constants(vec![0; ps.user_data_dwords().max(1) as usize]),
        ),
    ];
    host.draw(
        &root,
        &pso,
        &Draw {
            roots,
            textures: &[],
            samplers: &[],
            vertices: &vertices,
            stride: 24,
            size: (SIZE, SIZE),
            mesh_groups: 0,
        },
    )
    .expect("draw")
}

/// Van der Corput radical inverse of `i`, as the bakes' `reversebits(i) * 2^-32`.
fn radical(i: u32) -> f64 {
    f64::from(i.reverse_bits()) * (1.0 / 4_294_967_296.0)
}

/// The split-sum GGX table the GGX bake writes, worked out on the CPU: texel x is N.V, y the
/// roughness (alpha = roughness^2); `samples` Hammersley points of GGX, height-correlated Smith
/// visibility. Returns (bias, scale + bias): the bake's R (F0's bias) and G (the directional
/// albedo, scale + bias). (The bake's B and A are other terms this does not check.)
fn split_sum(n_dot_v: f64, roughness: f64, samples: u32) -> (f64, f64) {
    let a = roughness * roughness;
    let a2 = a * a;
    let v = [(1.0 - n_dot_v * n_dot_v).max(0.0).sqrt(), n_dot_v];
    let (mut scale, mut bias) = (0.0, 0.0);
    for i in 0..samples {
        let e1 = f64::from(i) / f64::from(samples);
        let phi = 2.0 * std::f64::consts::PI * radical(i);
        let cos_t = ((1.0 - e1) / (1.0 + (a2 - 1.0) * e1)).sqrt();
        let sin_t = (1.0 - cos_t * cos_t).max(0.0).sqrt();
        let v_dot_h = v[0] * sin_t * phi.cos() + v[1] * cos_t;
        let l_z = 2.0 * v_dot_h * cos_t - v[1];
        if l_z > 0.0 {
            let n_dot_l = l_z.min(1.0);
            let v_dot_h = v_dot_h.clamp(0.0, 1.0);
            let vis = 0.5
                / (n_dot_l * (n_dot_v * n_dot_v * (1.0 - a2) + a2).sqrt()
                    + n_dot_v * (n_dot_l * n_dot_l * (1.0 - a2) + a2).sqrt());
            let g = 4.0 * vis * n_dot_l * v_dot_h / cos_t;
            let fc = (1.0 - v_dot_h).powi(5);
            scale += (1.0 - fc) * g;
            bias += fc * g;
        }
    }
    let n = f64::from(samples);
    (bias / n, (scale + bias) / n)
}

/// Max and mean absolute difference per channel.
fn diff(a: &[[f32; 4]], b: &[[f32; 4]]) -> [(f32, f32); 4] {
    let mut out = [(0f32, 0f32); 4];
    for (x, y) in a.iter().zip(b) {
        for c in 0..4 {
            let d = (x[c] - y[c]).abs();
            out[c].0 = out[c].0.max(d);
            out[c].1 += d / a.len() as f32;
        }
    }
    out
}

#[test]
fn the_tables_run_their_whole_count_with_the_chain_switch() {
    let Some(dir) = std::env::var_os("ENVBRDF_DIR") else {
        eprintln!("ENVBRDF_DIR not set: skipped");
        return;
    };
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 device; skipped");
        return;
    };
    let Some(vs) = vertex_shader() else {
        eprintln!("no dxc.exe; skipped");
        return;
    };
    let out = std::env::var_os("ENVBRDF_OUT").map(std::path::PathBuf::from);
    let files: Vec<_> = std::fs::read_dir(&dir)
        .expect("the folder")
        .flatten()
        .map(|e| e.path())
        .collect();
    for hash in TABLES {
        let path = files
            .iter()
            .find(|p| p.to_string_lossy().contains(&format!(".{hash}.")))
            .unwrap_or_else(|| panic!("no container for {hash}"));
        let container = std::fs::read(path).expect("the container");
        let mut tables = Vec::new();
        for arm in [Arm::Off, Arm::On, Arm::Full] {
            let ps = translated(&container, arm);
            let t = draw(&host, &vs, &ps);
            if let Some(out) = &out {
                let bytes: Vec<u8> = t.iter().flatten().flat_map(|f| f.to_le_bytes()).collect();
                let name = format!("{hash}.{}.f32", format!("{arm:?}").to_lowercase());
                std::fs::write(out.join(name), bytes).expect("write");
            }
            tables.push(t);
        }
        let (off, on, full) = (&tables[0], &tables[1], &tables[2]);
        eprintln!("{hash} on-full {:?}", diff(on, full));
        eprintln!("{hash} off-full {:?}", diff(off, full));
        assert_eq!(
            on, full,
            "{hash}: with the switch the table is the uncut loop's"
        );
        assert_ne!(off, full, "{hash}: without it the loop is cut");
        if hash == TABLES[0] {
            // R and G against the CPU split sum, away from the grazing columns (x < 4, where
            // a few samples decide the sum).
            let reference: Vec<[f32; 2]> = (0..SIZE * SIZE)
                .map(|i| {
                    let u = (f64::from(i % SIZE) + 0.5) / f64::from(SIZE);
                    let v = (f64::from(i / SIZE) + 0.5) / f64::from(SIZE);
                    let (r, g) = split_sum(u, v, 512);
                    [r as f32, g as f32]
                })
                .collect();
            let error = |t: &[[f32; 4]], c: usize| {
                let (mut max, mut sum, mut n) = (0f32, 0f32, 0f32);
                for (i, (x, r)) in t.iter().zip(&reference).enumerate() {
                    if i as u32 % SIZE >= 4 {
                        let d = (x[c] - r[c]).abs();
                        max = max.max(d);
                        sum += d;
                        n += 1.0;
                    }
                }
                (max, sum / n)
            };
            for (arm, t) in [("off", off), ("on", on)] {
                eprintln!("{hash} {arm}-cpu R {:?} G {:?}", error(t, 0), error(t, 1));
            }
            assert!(error(on, 0).1 < 0.001 && error(on, 1).1 < 0.01, "{hash}: on");
            assert!(error(off, 1).1 > 0.3, "{hash}: off loses half the albedo");
        }
    }
}

/// `VICTORY_LOOP_CAP_WATCH=1` counts no lane of a loop the chain switch lets run its whole
/// count: every loop of the three bakes is counted, so with the switch they have no counting
/// add at all; without it each counts its cut loops (run 07_ft, b5z, reported all three with
/// the switch on because the watch compared with the stage's 128).
#[test]
fn the_watch_counts_no_lane_of_a_loop_run_to_its_count() {
    let Some(dir) = std::env::var_os("ENVBRDF_DIR") else {
        eprintln!("ENVBRDF_DIR not set: skipped");
        return;
    };
    if dxc().is_none() {
        eprintln!("no dxc.exe; skipped");
        return;
    }
    let files: Vec<_> = std::fs::read_dir(&dir)
        .expect("the folder")
        .flatten()
        .map(|e| e.path())
        .collect();
    for hash in TABLES {
        let path = files
            .iter()
            .find(|p| p.to_string_lossy().contains(&format!(".{hash}.")))
            .unwrap_or_else(|| panic!("no container for {hash}"));
        let container = std::fs::read(path).expect("the container");
        super::lower::loop_watch::FORCED.set(Some(true));
        let off = translated(&container, Arm::Off);
        let on = translated(&container, Arm::On);
        super::lower::loop_watch::FORCED.set(None);
        let (off, on) = (atomics(&off.dxil, &format!("{hash}.off")), atomics(&on.dxil, &format!("{hash}.on")));
        eprintln!("{hash} watch adds: off {off} on {on}");
        assert!(off > 0, "{hash}");
        assert_eq!(on, 0, "{hash}");
    }
}
