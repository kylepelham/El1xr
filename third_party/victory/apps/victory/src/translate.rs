//! The offline batch: every shader found goes through the translator, and
//! what it cannot handle yet is tallied (decision 0003).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::Result;
use victory_shader::emit::host::{self, Host};
use victory_shader::emit::{self, validator::Validator};
use victory_shader::structure::{self, Atom, LaneExit};
use victory_shader::{
    Container, FourCC, HwStage, NativeProgram, RootType, ShaderError, ir, native_programs,
};
use victory_shader::{io, resource};

use crate::shader::{MAX_FILE, Source, sources};

#[derive(Default)]
struct Tally {
    containers: usize,
    duplicates: usize,
    programs: usize,
    translated: usize,
    instructions: usize,
    structured: usize,
    vector: usize,
    guarded: usize,
    /// Guards that read a mask the pass cannot see into.
    opaque: usize,
    lane_branches: usize,
    uniform_branches: usize,
    tracked: usize,
    loaded: usize,
    built: usize,
    constant: usize,
    /// Descriptors and scalar accesses with a computed address term.
    dynamic: usize,
    scalar: usize,
    used: usize,
    /// Used-resource entries whose root parameter no descriptor traces
    /// to, by resource and root type.
    untraced_used: BTreeMap<String, usize>,
    /// Root parameters descriptors trace to that no used entry names.
    unlisted: usize,
    /// Vertex and pixel programs, and those whose I/O was raised.
    io_programs: usize,
    io_raised: usize,
    interpolated: usize,
    vertex_values: usize,
    /// Exports by target kind.
    exports: BTreeMap<&'static str, usize>,
    /// Exports still packed as f16 pairs after the export patch.
    compressed: usize,
    /// Vertex and pixel programs every earlier stage handled, and how far
    /// emission got with them.
    emit_programs: usize,
    emitted: usize,
    validated: usize,
    pipelines: usize,
    /// The same for compute programs.
    cs_programs: usize,
    cs_emitted: usize,
    cs_validated: usize,
    cs_pipelines: usize,
    /// The same for mesh programs.
    ms_programs: usize,
    ms_emitted: usize,
    ms_validated: usize,
    ms_pipelines: usize,
    /// Reason → programs stopped by it, and the first one.
    failed: BTreeMap<String, (usize, String)>,
    /// With `--list`: one line per program and outcome.
    list: bool,
    lines: Vec<String>,
}

impl Tally {
    fn fail(&mut self, reason: String, example: impl FnOnce() -> String) {
        if self.list {
            let e = example();
            self.lines.push(format!("{e}  {reason}"));
            self.failed.entry(reason).or_insert((0, e)).0 += 1;
            return;
        }
        self.failed
            .entry(reason)
            .or_insert_with(|| (0, example()))
            .0 += 1;
    }

    fn merge(&mut self, other: Tally) {
        self.containers += other.containers;
        self.duplicates += other.duplicates;
        self.programs += other.programs;
        self.translated += other.translated;
        self.instructions += other.instructions;
        self.structured += other.structured;
        self.vector += other.vector;
        self.guarded += other.guarded;
        self.opaque += other.opaque;
        self.lane_branches += other.lane_branches;
        self.uniform_branches += other.uniform_branches;
        self.tracked += other.tracked;
        self.loaded += other.loaded;
        self.built += other.built;
        self.constant += other.constant;
        self.dynamic += other.dynamic;
        self.scalar += other.scalar;
        self.used += other.used;
        for (k, n) in other.untraced_used {
            *self.untraced_used.entry(k).or_default() += n;
        }
        self.unlisted += other.unlisted;
        self.io_programs += other.io_programs;
        self.io_raised += other.io_raised;
        self.interpolated += other.interpolated;
        self.vertex_values += other.vertex_values;
        self.compressed += other.compressed;
        self.emit_programs += other.emit_programs;
        self.emitted += other.emitted;
        self.validated += other.validated;
        self.pipelines += other.pipelines;
        self.cs_programs += other.cs_programs;
        self.cs_emitted += other.cs_emitted;
        self.cs_validated += other.cs_validated;
        self.cs_pipelines += other.cs_pipelines;
        self.ms_programs += other.ms_programs;
        self.ms_emitted += other.ms_emitted;
        self.ms_validated += other.ms_validated;
        self.ms_pipelines += other.ms_pipelines;
        for (k, n) in other.exports {
            *self.exports.entry(k).or_default() += n;
        }
        self.lines.extend(other.lines);
        for (reason, (n, example)) in other.failed {
            self.failed.entry(reason).or_insert((0, example)).0 += n;
        }
    }
}

/// Emitted shaders by label, shared between threads.
type Kept = std::sync::Arc<Mutex<Vec<(String, emit::HostShader, Vec<u8>)>>>;

/// The optional checks after emission, one set per thread.
struct Checks {
    /// Shaders named in `VICTORY_PAIRS` (`vs+ps,...`, label substrings),
    /// kept to build those pipelines after the walk.
    keep: Option<Kept>,
    validator: Option<Validator>,
    host: Option<(Host, emit::HostShader)>,
}

/// `translate --warm <file>`: the containers whose hash the file names are
/// translated into the run's shader cache, on `jobs` threads; nothing is
/// made on the GPU. A run of the title then finds them there instead of
/// translating each at its first use.
pub fn warm_translations(paths: Vec<PathBuf>, file: &Path, jobs: Option<usize>) -> Result<()> {
    // `--warm all`: every container found, whatever its hash.
    let all = file.as_os_str() == "all";
    let mut wanted: HashSet<String> = HashSet::new();
    if !all {
        let text = std::fs::read_to_string(file)?;
        for line in text.lines() {
            for word in line.split(|c: char| !c.is_ascii_hexdigit()) {
                if word.len() == 16 {
                    wanted.insert(word.to_ascii_lowercase());
                }
            }
        }
        anyhow::ensure!(!wanted.is_empty(), "no 16-digit shader hash in {}", file.display());
    }
    // `VICTORY_WARM_SECONDS=<n>`: stop taking new shaders after n seconds
    // (what is done stays in the cache; the next warm-up goes on from there).
    let limit = std::env::var("VICTORY_WARM_SECONDS").ok().and_then(|v| v.trim().parse::<u64>().ok());
    let cfg = victory_core::Config::load()?;
    victory_hle::modules::d3d12x::use_shader_cache(cfg.cache_subdir("shaders")?);
    let paths = crate::default_paths(paths)?;
    let threads = worker_threads(
        jobs,
        std::thread::available_parallelism().map(std::num::NonZeroUsize::get).ok(),
    );
    let began = std::time::Instant::now();
    let done = Mutex::new(HashSet::new());
    let counts = [const { AtomicUsize::new(0) }; 5];
    for root in &paths {
        for entry in walkdir::WalkDir::new(root).into_iter().filter_map(Result::ok) {
            if !entry.file_type().is_file() || entry.metadata().map_or(0, |m| m.len()) > MAX_FILE {
                continue;
            }
            let Ok(data) = std::fs::read(entry.path()) else {
                continue;
            };
            let jobs = sources(&data);
            let next = AtomicUsize::new(0);
            std::thread::scope(|s| {
                for _ in 0..threads.min(jobs.len()) {
                    s.spawn(|| {
                        while let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                            let Some(bytes) = job.bytes() else {
                                continue;
                            };
                            let hash = blake3::hash(&bytes).to_hex()[..16].to_owned();
                            if limit.is_some_and(|n| began.elapsed().as_secs() >= n) {
                                counts[3].fetch_add(1, Ordering::Relaxed);
                                break;
                            }
                            if (!all && !wanted.contains(&hash)) || !lock(&done).insert(hash.clone()) {
                                continue;
                            }
                            // `VICTORY_SHADER_SAVE=<dir>`: the asked containers are only saved, as
                            // `<hash>.cdxil` for `shader-info --disasm` (no translation, no device).
                            if let Some(dir) = std::env::var_os("VICTORY_SHADER_SAVE") {
                                let dir = PathBuf::from(dir);
                                let _ = std::fs::create_dir_all(&dir);
                                let _ = std::fs::write(dir.join(format!("{hash}.cdxil")), &bytes);
                                counts[1].fetch_add(1, Ordering::Relaxed);
                                continue;
                            }
                            let n = counts[4].fetch_add(1, Ordering::Relaxed) + 1;
                            if n.is_multiple_of(1000) {
                                println!("warm-up      {n} shaders so far, {:.0} s", began.elapsed().as_secs_f64());
                            }
                            let which = match victory_hle::modules::d3d12x::warm_shader(&bytes) {
                                Ok(true) => 0,
                                Ok(false) => 1,
                                Err(_) => 2,
                            };
                            counts[which].fetch_add(1, Ordering::Relaxed);
                        }
                    });
                }
            });
        }
    }
    victory_gpu::host_facts::shader_pack_sync();
    let [translated, there, failed] = [0, 1, 2].map(|i| counts[i].load(Ordering::Relaxed));
    let asked = if all { "all".to_owned() } else { wanted.len().to_string() };
    let stopped = if counts[3].load(Ordering::Relaxed) > 0 { " (stopped at the time limit)" } else { "" };
    println!(
        "warm-up      {asked} hashes asked, {} found: {translated} translated now, {there} in the cache already, {failed} do not translate; {:.1} s on {threads} threads{stopped}",
        translated + there + failed,
        began.elapsed().as_secs_f64()
    );
    Ok(())
}

pub fn run(
    paths: Vec<PathBuf>,
    validate: bool,
    pipelines: bool,
    list: bool,
    jobs: Option<usize>,
) -> Result<()> {
    let paths = crate::default_paths(paths)?;
    // `VICTORY_HOST_MAX_WAVE=32`: translate as for a host whose waves have
    // at most 32 lanes (as the runtime does on such a card).
    if let Some(n) = std::env::var("VICTORY_HOST_MAX_WAVE").ok().and_then(|v| v.parse().ok()) {
        victory_shader::emit::set_host_max_wave(n);
    }
    let dll = validate.then(Validator::default_path).flatten();
    if validate {
        Validator::load(dll.as_deref()).map_err(anyhow::Error::msg)?;
        println!(
            "validator    {}",
            dll.as_ref()
                .map_or("dxil.dll".into(), |p| p.display().to_string())
        );
    }
    if pipelines {
        Host::new(false).map_err(anyhow::Error::msg)?;
    }
    let pairs: Vec<(String, String)> = std::env::var("VICTORY_PAIRS")
        .unwrap_or_default()
        .split(',')
        .filter_map(|p| p.split_once('+'))
        .map(|(v, p)| (v.trim().to_owned(), p.trim().to_owned()))
        .collect();
    let kept = std::sync::Arc::new(Mutex::new(Vec::new()));
    let threads =
        jobs.unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()));
    let seen = Mutex::new(HashSet::new());
    let total = Mutex::new(Tally::default());
    for root in &paths {
        for entry in walkdir::WalkDir::new(root)
            .into_iter()
            .filter_map(Result::ok)
        {
            if !entry.file_type().is_file() || entry.metadata().map_or(0, |m| m.len()) > MAX_FILE {
                continue;
            }
            let Ok(data) = std::fs::read(entry.path()) else {
                continue;
            };
            let jobs = sources(&data);
            let next = AtomicUsize::new(0);
            std::thread::scope(|s| {
                for _ in 0..threads.min(jobs.len()) {
                    s.spawn(|| {
                        let mut t = Tally {
                            list,
                            ..Tally::default()
                        };
                        let mut checks = Checks {
                            keep: (!pairs.is_empty()).then(|| kept.clone()),
                            validator: validate
                                .then(|| Validator::load(dll.as_deref()).ok())
                                .flatten(),
                            host: pipelines
                                .then(|| Host::new(false).ok().map(|h| (h, host::stub_ps())))
                                .flatten(),
                        };
                        while let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                            translate(job, entry.path(), &seen, &mut t, &mut checks);
                        }
                        lock(&total).merge(t);
                    });
                }
            });
        }
    }
    let t = total.into_inner().unwrap_or_else(|e| e.into_inner());
    println!(
        "containers   {} ({} duplicates skipped)",
        t.containers, t.duplicates
    );
    println!(
        "programs     {} translated of {} ({} IR instructions)",
        t.translated, t.programs, t.instructions
    );
    println!(
        "structured   {} of {} ({} vector instructions, {} guarded, {} on opaque masks; \
         branches {} per lane, {} uniform)",
        t.structured,
        t.translated,
        t.vector,
        t.guarded,
        t.opaque,
        t.lane_branches,
        t.uniform_branches
    );
    println!(
        "resources    {} of {} tracked (descriptors {} loaded, {} built, {} constant; \
         {} scalar accesses; {} with a computed term)",
        t.tracked, t.translated, t.loaded, t.built, t.constant, t.scalar, t.dynamic
    );
    println!(
        "  used-resource entries {}: {} not traced {:?}; {} traced parameters not listed",
        t.used,
        t.untraced_used.values().sum::<usize>(),
        t.untraced_used,
        t.unlisted
    );
    println!(
        "I/O          {} of {} vertex and pixel programs raised ({} interpolations, \
         {} vertex values; exports {:?}, {} still f16 pairs)",
        t.io_raised, t.io_programs, t.interpolated, t.vertex_values, t.exports, t.compressed
    );
    println!(
        "DXIL         {} emitted of {} vertex and pixel programs; {} validated, {} pipelines",
        t.emitted, t.emit_programs, t.validated, t.pipelines
    );
    println!(
        "             {} emitted of {} compute programs; {} validated, {} pipelines",
        t.cs_emitted, t.cs_programs, t.cs_validated, t.cs_pipelines
    );
    println!(
        "             {} emitted of {} mesh programs; {} validated, {} pipelines",
        t.ms_emitted, t.ms_programs, t.ms_validated, t.ms_pipelines
    );
    if emit::uav_ordered_programs() > 0 {
        println!("uav order    {} wave64 programs ordered (VICTORY_UAV_ORDER=1)", emit::uav_ordered_programs());
    }
    if !pairs.is_empty() {
        let host = Host::new(false).map_err(anyhow::Error::msg)?;
        let kept = lock(&kept);
        let find = |name: &str| kept.iter().find(|(l, ..)| l.contains(name));
        // `VICTORY_MESH_LINK=1`: a mesh program past 32 KiB of outputs is linked to its pixel
        // program first, as a run's pipeline is (`emit::link_mesh`), and with `--validate` both
        // linked programs are validated.
        let link = std::env::var("VICTORY_MESH_LINK").is_ok_and(|v| v.trim() == "1");
        let mut validator = if validate { Validator::load(dll.as_deref()).ok() } else { None };
        for (v, p) in &pairs {
            let made = match (find(v), find(p)) {
                (Some((_, vs, vc)), Some((_, ps, pc))) => {
                    let mut note = String::new();
                    let linked = if link && vs.stage == HwStage::Ms && !emit::mesh_fits(&vs.dxil).unwrap_or(true) {
                        match emit::link_mesh(vc, vs, pc, ps) {
                            Ok(Some((lm, lp))) => {
                                note = format!("linked (mesh fits {})", emit::mesh_fits(&lm.dxil).unwrap_or(false));
                                if let Some(val) = validator.as_mut() {
                                    let mut dxil = lm.dxil.clone();
                                    let a = val.validate(&mut dxil).map(|()| "validated".to_owned()).unwrap_or_else(|e| e.lines().find(|l| l.contains("error")).unwrap_or("").to_owned());
                                    let mut dxil = lp.dxil.clone();
                                    let b = val.validate(&mut dxil).map(|()| "validated".to_owned()).unwrap_or_else(|e| e.lines().find(|l| l.contains("error")).unwrap_or("").to_owned());
                                    note.push_str(&format!(", mesh {a}, pixel {b}"));
                                }
                                Some((lm, lp))
                            }
                            Ok(None) => {
                                note = "does not link".to_owned();
                                None
                            }
                            Err(e) => {
                                note = format!("link failed: {e}");
                                None
                            }
                        }
                    } else {
                        None
                    };
                    let (vs, ps) = linked.as_ref().map_or((vs, ps), |(m, p)| (m, p));
                    let made = if vs.stage == HwStage::Ms {
                        host.mesh_pipeline(vs, ps)
                    } else {
                        host.pipeline(vs, ps)
                    }
                    .map(|_| "pipeline created".to_owned())
                    .unwrap_or_else(|e| e);
                    if note.is_empty() { made } else { format!("{note}; {made}") }
                }
                _ => "not emitted".to_owned(),
            };
            println!("pair {v} + {p}: {made}");
        }
    }
    let mut lines = t.lines;
    lines.sort();
    for l in lines {
        println!("{l}");
    }
    let mut failed: Vec<_> = t.failed.into_iter().collect();
    failed.sort_by_key(|(_, (n, _))| std::cmp::Reverse(*n));
    for (reason, (n, example)) in failed {
        println!("  {n:>7}  {reason}  (e.g. {example})");
    }
    Ok(())
}

/// `victory warm`: fills the caches a run reads (`Command::Warm`).
pub fn warm(paths: Vec<PathBuf>, jobs: Option<usize>, pipelines: bool) -> Result<()> {
    let paths = crate::default_paths(paths)?;
    let cfg = victory_core::Config::load()?;
    victory_hle::modules::d3d12x::use_shader_cache(cfg.cache_subdir("shaders")?);
    let threads = jobs.unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()));
    let seen = Mutex::new(HashSet::new());
    let [done, refused, made, unmade] = [const { AtomicUsize::new(0) }; 4];
    let started = std::time::Instant::now();
    for root in &paths {
        for entry in walkdir::WalkDir::new(root).into_iter().filter_map(Result::ok) {
            if !entry.file_type().is_file() || entry.metadata().map_or(0, |m| m.len()) > MAX_FILE {
                continue;
            }
            let Ok(data) = std::fs::read(entry.path()) else {
                continue;
            };
            let jobs = sources(&data);
            let next = AtomicUsize::new(0);
            std::thread::scope(|s| {
                for _ in 0..threads.min(jobs.len()) {
                    s.spawn(|| {
                        while let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                            let Some(bytes) = job.bytes() else { continue };
                            let Ok(container) = Container::parse(&bytes) else { continue };
                            // As the title passes it: no more than the container.
                            let Some(total) = bytes.get(0x18..0x1c).and_then(|b| b.try_into().ok()) else { continue };
                            let total = u32::from_le_bytes(total) as usize;
                            let bytes = &bytes[..total.min(bytes.len())];
                            let Some(dxil) = container.part(FourCC::DXIL).map(|p| p.data) else { continue };
                            if !lock(&seen).insert(blake3::hash(bytes)) {
                                continue;
                            }
                            let Ok(programs) = native_programs(dxil) else { continue };
                            let stage = programs.iter().find_map(|p| match p.stage {
                                HwStage::Vs => Some("vertex"),
                                HwStage::Ps => Some("pixel"),
                                HwStage::Ms => Some("mesh"),
                                HwStage::Cs => Some("compute"),
                                _ => None,
                            });
                            let Some(stage) = stage else { continue };
                            let compute = pipelines && stage == "compute";
                            let (translated, pipeline) = victory_hle::modules::d3d12x::warm(stage, bytes, compute);
                            let count = if translated { &done } else { &refused };
                            let n = count.fetch_add(1, Ordering::Relaxed) + 1;
                            match pipeline {
                                Some(true) => made.fetch_add(1, Ordering::Relaxed),
                                Some(false) => unmade.fetch_add(1, Ordering::Relaxed),
                                None => 0,
                            };
                            if n.is_multiple_of(2000) {
                                println!("{:6.0} s  {n} shaders", started.elapsed().as_secs_f64());
                            }
                        }
                    });
                }
            });
        }
    }
    // Only translated: nothing for the pipeline library (whose opening
    // would make a device on the card and map its file).
    if pipelines {
        victory_hle::modules::d3d12x::save_pipeline_cache();
    }
    println!(
        "warm         {} translated, {} refused; {} compute pipelines, {} refused; {:.0} s",
        done.into_inner(),
        refused.into_inner(),
        made.into_inner(),
        unmade.into_inner(),
        started.elapsed().as_secs_f64()
    );
    victory_gpu::host_facts::shader_pack_sync();
    let (hits, misses) = victory_gpu::host_facts::shader_cache_counts();
    if hits + misses > 0 {
        victory_gpu::host_facts::mark_rt_warm();
    }
    println!("warm cache   {hits} from the cache, {misses} translated now");
    Ok(())
}

fn translate(
    source: &Source,
    path: &Path,
    seen: &Mutex<HashSet<blake3::Hash>>,
    t: &mut Tally,
    checks: &mut Checks,
) {
    let example = || format!("{}{}", path.display(), source.label());
    let Some(bytes) = source.bytes() else {
        return t.fail("corrupt record".into(), example);
    };
    // The hash a run's log names the shader by (`hash=` in "first bind",
    // "shader does not translate", "host pipeline refused").
    let hash = blake3::hash(&bytes).to_hex()[..16].to_owned();
    // Diagnostics: `VICTORY_TRANSLATE_ONLY=<hash prefix>,...` translates
    // those containers alone.
    static ONLY: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    let only = ONLY.get_or_init(|| {
        std::env::var("VICTORY_TRANSLATE_ONLY")
            .unwrap_or_default()
            .split(',')
            .map(|h| h.trim().to_lowercase())
            .filter(|h| !h.is_empty())
            .collect()
    });
    if !only.is_empty() && !only.iter().any(|o| hash.starts_with(o.as_str())) {
        return;
    }
    let example = || format!("{}{} #{hash}", path.display(), source.label());
    t.containers += 1;
    let Ok(container) = Container::parse(&bytes) else {
        return t.fail("no DXIL part (SM5 or older)".into(), example);
    };
    let Some(dxil) = container.part(FourCC::DXIL).map(|p| p.data) else {
        return t.fail("no DXIL part (SM5 or older)".into(), example);
    };
    // `~`: the hash of the code alone; containers that differ only around
    // it are translated once, the others listed as duplicates of it.
    let code = blake3::hash(dxil);
    let code8 = code.to_hex()[..8].to_owned();
    let example = || format!("{} ~{code8}", example());
    // `VICTORY_DUMP_MATCH=<dir>;<text>|<text>...`: the containers whose
    // line holds one of the texts (a name, `#hash`), as the title has them.
    if let Ok(spec) = std::env::var("VICTORY_DUMP_MATCH")
        && let Some((dir, texts)) = spec.split_once(';')
    {
        let line = example();
        if texts.split('|').any(|text| !text.is_empty() && line.contains(text)) {
            let name: String = source
                .label()
                .chars()
                .skip_while(|c| *c != ' ')
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                .take(70)
                .collect();
            crate::dump_out::write(&Path::new(dir).join(format!("{name}.{hash}.cdxil")), &bytes[..]);
        }
    }
    if !lock(seen).insert(code) {
        t.duplicates += 1;
        if t.list {
            t.lines.push(format!("{}  duplicate", example()));
        }
        return;
    }
    let mut programs = match native_programs(dxil) {
        Ok(p) => p,
        Err(e) => return t.fail(e.to_string(), example),
    };
    // (the form a run translates: `victory_shader::emit::translate` does the same)
    for program in &mut programs {
        emit::host_form(&container, program);
    }
    // `VICTORY_FAIL_DUMP=<dir>`: the first 3 containers of each failure reason, as the title
    // has them (`.cdxil`), to work on a translator gap offline
    let dump = std::env::var_os("VICTORY_FAIL_DUMP");
    let before: Option<BTreeMap<String, usize>> = dump.as_ref().map(|_| t.failed.iter().map(|(k, v)| (k.clone(), v.0)).collect());
    // (`VICTORY_WAVE_PAIRS_VT=1`: the programs the run's shader cache gives Vice-Tay #208's
    // paired form)
    let vt = victory_gpu::shader_cache::wave_pairs_vt_listed(&bytes);
    // (`VICTORY_UNIFORM_STRICT=<hashes>`: the containers the run's shader cache gives the
    // stricter first-lane proof)
    let strict = victory_gpu::shader_cache::uniform_strict_listed(&bytes);
    emit::with_uniform_strict(strict, || {
        emit::with_wave_pairs_vt(vt, || translate_programs(&container, &bytes, programs, &example, t, checks))
    });
    if vt {
        eprintln!("WAVE64-PAIRS-VT {}: {:?}", example(), emit::take_wave_pairs_vt());
    }
    if let (Some(dir), Some(before)) = (dump, before) {
        for (reason, (n, _)) in &t.failed {
            let was = before.get(reason).copied().unwrap_or(0);
            if *n > was && was < 3 {
                let stem: String = reason.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).take(60).collect();
                crate::dump_out::write(&Path::new(&dir).join(format!("{stem}_{was}.cdxil")), &bytes[..]);
            }
        }
    }
}

fn translate_programs(container: &Container, bytes: &[u8], programs: Vec<NativeProgram>, example: &dyn Fn() -> String, t: &mut Tally, checks: &mut Checks) {
    for p in programs {
        t.programs += 1;
        match victory_shader::spill::build(&p) {
            Ok(program) => {
                t.translated += 1;
                t.instructions += program.blocks.iter().map(|b| b.insts.len()).sum::<usize>();
                // Per-lane descriptors are traced on the per-lane form; its
                // failure is listed after the resources' and I/O's.
                let structured = structure::structure(&program);
                let lanes = structured.as_ref().ok();
                let res = match resource::track(&program, &p.layout, p.stage, lanes) {
                    Ok(r) => {
                        tally_resources(&p, &r, t);
                        Some(r)
                    }
                    Err(ShaderError::Unsupported { offset, what }) => {
                        t.fail(format!("resources: {what}"), || {
                            format!("{} {:?} at {offset:#x}", example(), p.stage)
                        });
                        None
                    }
                    Err(e) => {
                        t.fail(e.to_string(), || format!("{} {:?}", example(), p.stage));
                        None
                    }
                };
                let graphics = matches!(p.stage, HwStage::Vs | HwStage::Ps);
                let compute = p.stage == HwStage::Cs;
                let mut raised = None;
                if graphics || compute || p.stage == HwStage::Ms {
                    t.io_programs += usize::from(graphics);
                    match io::raise(&program, &p) {
                        Ok(r) => {
                            if graphics {
                                tally_io(&r, t);
                            }
                            raised = Some(r);
                        }
                        Err(ShaderError::Unsupported { offset, what }) => t
                            .fail(format!("I/O: {what}"), || {
                                format!("{} {:?} at {offset:#x}", example(), p.stage)
                            }),
                        Err(e) => t.fail(e.to_string(), || format!("{} {:?}", example(), p.stage)),
                    }
                }
                let structured = match structured {
                    Ok(s) => {
                        tally_structured(&program, &s, t);
                        Some(s)
                    }
                    Err(e) => {
                        let reason = match e {
                            ShaderError::Unsupported { what, .. } => format!("structure: {what}"),
                            ShaderError::Isa { reason, .. } => format!("structure: {reason}"),
                            e => e.to_string(),
                        };
                        t.fail(reason, || format!("{} {:?}", example(), p.stage));
                        None
                    }
                };
                if let (Some(r), Some(i), Some(s)) = (res, raised, structured) {
                    let label = || format!("{} {:?}", example(), p.stage);
                    *counter(t, p.stage, 0) += 1;
                    let first = emit::emit(container, &p, &program, &s, &i, &r);
                    let emitted = match first {
                        // (killed lanes leaving at the kill, as `emit::translate` tries next)
                        Err(ShaderError::Unsupported { what, .. })
                            if what == "a constant lane mask" =>
                        {
                            structure::without_live_quads(|| structure::structure(&program))
                                .and_then(|s| emit::emit(container, &p, &program, &s, &i, &r))
                        }
                        other => other,
                    };
                    match emitted {
                        Ok(shader) => {
                            census_line(&label(), &p, &program, &shader);
                            let line = label();
                            if line.contains("02384a60fda6f2d0") {
                                let (lds_reads, lds_writes) = emit::defrag_lds_sites();
                                eprintln!(
                                    "meet sites={} lds_reads={lds_reads} lds_writes={lds_writes}",
                                    emit::defrag_meet_sites()
                                );
                            }
                            *counter(t, p.stage, 1) += 1;
                            check(shader, bytes, t, checks, label);
                        }
                        Err(ShaderError::Unsupported { offset, what }) => t
                            .fail(format!("emit: {what}"), || {
                                format!("{} at {offset:#x}", label())
                            }),
                        Err(e) => t.fail(format!("emit: {e}"), label),
                    }
                }
            }
            Err(e) => {
                let reason = match e {
                    ShaderError::Unsupported { what, .. } => format!("unsupported: {what}"),
                    e => e.to_string(),
                };
                t.fail(reason, || format!("{} {:?}", example(), p.stage));
            }
        }
    }
}

/// `VICTORY_SHADER_CENSUS=<file>`: one line per emitted program, appended:
/// its label, the console program's instructions by encoding class (a
/// static count of the whole program, not of one thread's path), and the
/// host module's instructions by kind (`emit::census::KINDS`).
fn census_line(label: &str, native: &NativeProgram, p: &ir::Program, shader: &emit::HostShader) {
    use std::io::Write;
    use victory_shader::gfx10::Fields;
    static OUT: std::sync::OnceLock<Option<Mutex<std::fs::File>>> = std::sync::OnceLock::new();
    let Some(out) = OUT.get_or_init(|| {
        let path = PathBuf::from(std::env::var_os("VICTORY_SHADER_CENSUS")?);
        if !crate::dump_out::allowed(path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."))) {
            return None;
        }
        let file = std::fs::OpenOptions::new().create(true).append(true).open(path).ok()?;
        Some(Mutex::new(file))
    }) else {
        return;
    };
    let Some(census) = emit::census::take(&shader.dxil) else {
        return;
    };
    // total, vector, scalar, descriptor loads, buffer and memory, image, LDS, control, other
    let mut console = [0u32; 9];
    for inst in p.blocks.iter().flat_map(|b| &b.insts) {
        console[0] += 1;
        let k = match &inst.fields {
            Fields::Valu(_) => 1,
            Fields::Sop { .. } => 2,
            Fields::Smem { .. } => 3,
            Fields::Buffer { .. } | Fields::Flat { .. } => 4,
            Fields::Image { .. } => 5,
            Fields::Ds { .. } => 6,
            Fields::Sopp { .. } => 7,
            _ => 8,
        };
        console[k] += 1;
    }
    let mut line = format!("{label}\twave64={}", u8::from(native.wave64));
    for (name, n) in ["c_total", "c_valu", "c_sop", "c_smem", "c_buffer", "c_image", "c_ds", "c_sopp", "c_other"].iter().zip(console) {
        line.push_str(&format!("\t{name}={n}"));
    }
    for (name, n) in emit::census::KINDS.iter().zip(census.counts) {
        line.push_str(&format!("\t{name}={n}"));
    }
    line.push('\n');
    let _ = lock(out).write_all(line.as_bytes());
}

/// Validates an emitted shader if asked to.
fn check(
    mut shader: emit::HostShader,
    bytes: &[u8],
    t: &mut Tally,
    checks: &mut Checks,
    label: impl Fn() -> String,
) {
    // (`VICTORY_UAV_ORDER=1`) the programs whose cross-half UAV write-then-read it ordered
    if emit::uav_take_ordered() && t.list {
        t.lines.push(format!("{}  uav order", label()));
    }
    if let Some(keep) = &checks.keep {
        lock(keep).push((label(), shader.clone(), bytes.to_vec()));
    }
    // `VICTORY_EMIT_DUMP` with `--list`: every emitted shader as a file.
    if t.list
        && let Ok(dir) = std::env::var("VICTORY_EMIT_DUMP")
    {
        let name: String = label()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        crate::dump_out::write(
            &Path::new(&dir).join(format!("{}.dxil", &name[name.len().saturating_sub(100)..])),
            &shader.dxil,
        );
    }
    if let Some((h, stub_ps)) = &checks.host {
        let made = match shader.stage {
            HwStage::Vs => h.pipeline(&shader, stub_ps).map(drop),
            HwStage::Cs => h.compute_pipeline(&shader).map(drop),
            HwStage::Ms => h.mesh_pipeline(&shader, stub_ps).map(drop),
            _ => host::stub_vs(&shader).and_then(|vs| h.pipeline(&vs, &shader).map(drop)),
        };
        match made {
            Ok(()) => {
                *counter(t, shader.stage, 3) += 1;
                if t.list {
                    t.lines.push(format!("{}  pipeline created", label()));
                }
            }
            Err(e) => t.fail(format!("pipeline: {e}"), &label),
        }
    }
    let Some(v) = checks.validator.as_mut() else {
        return;
    };
    match v.validate(&mut shader.dxil) {
        Ok(()) => {
            *counter(t, shader.stage, 2) += 1;
            if t.list {
                t.lines.push(format!("{}  validated", label()));
            }
        }
        Err(text) => {
            let first = text
                .lines()
                .find(|l| l.contains("error"))
                .unwrap_or(text.lines().next().unwrap_or(""))
                .to_owned();
            if let Ok(dir) = std::env::var("VICTORY_EMIT_DUMP") {
                let n = t
                    .failed
                    .get(&format!("validator: {first}"))
                    .map_or(0, |f| f.0);
                if n < 3 {
                    let name = format!(
                        "{dir}/{}_{n}",
                        first
                            .chars()
                            .filter(char::is_ascii_alphanumeric)
                            .take(40)
                            .collect::<String>()
                    );
                    crate::dump_out::write(Path::new(&format!("{name}.dxil")), &shader.dxil);
                    crate::dump_out::write(Path::new(&format!("{name}.txt")), format!("{}\n{text}", label()).as_bytes());
                }
            }
            t.fail(format!("validator: {first}"), label);
        }
    }
}

/// Emission counts of `stage`'s kind: 0 programs, 1 emitted, 2 validated,
/// 3 pipelines.
fn counter(t: &mut Tally, stage: HwStage, k: usize) -> &mut usize {
    let [a, b, c, d] = match stage {
        HwStage::Cs => [
            &mut t.cs_programs,
            &mut t.cs_emitted,
            &mut t.cs_validated,
            &mut t.cs_pipelines,
        ],
        HwStage::Ms => [
            &mut t.ms_programs,
            &mut t.ms_emitted,
            &mut t.ms_validated,
            &mut t.ms_pipelines,
        ],
        _ => [
            &mut t.emit_programs,
            &mut t.emitted,
            &mut t.validated,
            &mut t.pipelines,
        ],
    };
    [a, b, c, d].into_iter().nth(k).expect("0 to 3")
}

fn tally_io(r: &io::Io, t: &mut Tally) {
    t.io_raised += 1;
    for (_, i) in &r.interps {
        match i {
            io::Interp::Interpolated { .. } => t.interpolated += 1,
            io::Interp::Vertex { .. } => t.vertex_values += 1,
            io::Interp::Weighted { .. } => t.interpolated += 1,
        }
    }
    for e in &r.exports {
        let kind = match e.target {
            io::Target::Color(_) => "color",
            io::Target::Depth => "depth",
            io::Target::Null => "null",
            io::Target::Position(_) => "position",
            io::Target::Param { .. } => "param",
            io::Target::Unread => "unread param",
            io::Target::Primitive => "primitive",
            io::Target::PrimitiveParam { .. } => "primitive param",
        };
        *t.exports.entry(kind).or_default() += 1;
        t.compressed += usize::from(e.compressed);
    }
}

fn tally_resources(p: &NativeProgram, r: &resource::Resources, t: &mut Tally) {
    t.tracked += 1;
    t.scalar += r.scalar.len();
    t.dynamic += r.scalar.iter().filter(|s| s.1.dynamic.is_some()).count();
    let address = |load| r.scalar.iter().find(|s| s.0 == load).map(|s| s.1);
    let mut traced = HashSet::new();
    for leaf in r.descriptors.iter().flat_map(|d| d.source.leaves()) {
        let a = match *leaf {
            resource::Source::Loaded { load, .. } | resource::Source::Fetched { load, .. } => {
                t.loaded += 1;
                address(load)
            }
            resource::Source::Built { address, .. } => {
                t.built += 1;
                t.dynamic += usize::from(address.dynamic.is_some());
                Some(address)
            }
            resource::Source::Constant(_) => {
                t.constant += 1;
                None
            }
            resource::Source::Phi { .. }
            | resource::Source::Select { .. }
            | resource::Source::Lanes { .. }
            | resource::Source::LanePhi { .. } => {
                unreachable!("leaves are no phis, selects or per-lane choices")
            }
        };
        // Heaps hold dynamic resources, which no used entry lists; code
        // tables are no root parameter.
        if let Some(a) = a
            && a.param != resource::CODE
            && a.param != resource::MEMORY
            && !matches!(
                p.layout[a.param].root,
                RootType::ResourceHeap | RootType::SamplerHeap
            )
        {
            traced.insert(p.layout[a.param].user_data);
        }
    }
    // Root constants are listed as a CBV, read straight from the SGPRs.
    traced.extend(
        r.params
            .iter()
            .map(|&(_, param, _)| &p.layout[param])
            .filter(|l| l.root == RootType::Constants)
            .map(|l| l.user_data),
    );
    let listed: HashSet<u8> = p.used.iter().map(|u| u.user_data).collect();
    t.used += p.used.len();
    // Immediate samplers are literals in the code: the distinct sampler
    // values (decoded) are matched against the listed entries, which do not
    // say which value is whose.
    let mut values: Vec<emit::StaticSampler> = Vec::new();
    for d in r
        .descriptors
        .iter()
        .filter(|d| d.role == resource::Role::Sampler)
    {
        for leaf in d.source.leaves() {
            if let resource::Source::Constant(words) = leaf
                && let Ok(w) = <[u32; 4]>::try_from(&words[..words.len().min(4)])
            {
                let s = emit::StaticSampler::from_words(w);
                if !values.contains(&s) {
                    values.push(s);
                }
            }
        }
    }
    // Engines often declare equal samplers at several registers, so equal
    // values may stand for several entries, but never more values than
    // entries.
    let immediate = p
        .used
        .iter()
        .filter(|u| u.root == RootType::ImmediateSampler)
        .count();
    let samplers_match = !values.is_empty() && values.len() <= immediate;
    let matched = |u: &&victory_shader::UsedResource| {
        if u.root == RootType::ImmediateSampler {
            samplers_match
        } else {
            traced.contains(&u.user_data)
        }
    };
    for u in p.used.iter().filter(|u| !matched(u)) {
        *t.untraced_used
            .entry(format!("{:?} via {:?}", u.kind, u.root))
            .or_default() += 1;
    }
    t.unlisted += traced.difference(&listed).count();
}

fn tally_structured(program: &ir::Program, s: &structure::Structured, t: &mut Tally) {
    t.structured += 1;
    for (block, guards) in program.blocks.iter().zip(&s.guards) {
        t.vector += block
            .insts
            .iter()
            .filter(|i| i.read(ir::Reg::S(ir::EXEC)).is_some())
            .count();
        for &g in guards.iter().flatten() {
            t.guarded += 1;
            let support = s.bools.support(g);
            t.opaque += usize::from(support.iter().any(|a| matches!(a, Atom::Opaque(_))));
        }
    }
    for exit in &s.exits {
        if let LaneExit::Branch { when, .. } = *exit {
            if s.bools
                .support(when)
                .iter()
                .all(|a| matches!(a, Atom::Uniform(_)))
            {
                t.uniform_branches += 1;
            } else {
                t.lane_branches += 1;
            }
        }
    }
}

fn worker_threads(jobs: Option<usize>, available: Option<usize>) -> usize {
    jobs.or(available).unwrap_or(4).max(1)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::worker_threads;

    #[test]
    fn worker_threads_defaults_to_available_parallelism_and_honors_explicit_jobs() {
        assert_eq!(worker_threads(None, Some(32)), 32);
        assert_eq!(worker_threads(None, None), 4);
        assert_eq!(worker_threads(None, Some(0)), 1);
        assert_eq!(worker_threads(Some(8), Some(32)), 8);
        assert_eq!(worker_threads(Some(0), Some(32)), 1);
    }

    /// Offline corpus audit for `VICTORY_HEAP_TABLE_BUFFERS` (run with
    /// `VICTORY_HEAP_BUFFER_ADDRESS=1 VICTORY_HEAP_TABLE_BUFFERS=1 ... -- --ignored --nocapture`):
    /// table entries left for `TablePlan` with the constant buffers read by address
    /// (`HEAP_BUFFER_ADDRESS=1` alone) and with the table buffer SRVs dropped too, and what kind
    /// of access the remaining table entries and the heap-indexed descriptors serve.
    #[test]
    #[ignore = "offline corpus audit over shaders.rpf (EL1XR_SHADERS_RPF)"]
    fn audit_table_buffers_and_remaining_table_drivers() {
        use super::{AtomicUsize, HashSet, Mutex, Ordering, ShaderError, emit, lock};
        use std::collections::{BTreeMap, BTreeSet, HashMap};
        use victory_shader::emit::{TABLE_SLOT_KEPT, USER_TABLE_SLOT};
        use victory_shader::resource::{Role, Source as Src};
        use victory_shader::{Container, FourCC, HwStage, ResourceType, RootType, io, resource};
        use victory_shader::{native_programs, structure};

        let path = std::env::var_os("EL1XR_SHADERS_RPF")
            .map_or_else(|| std::path::PathBuf::from(r"E:\Gta6\Game\shaders.rpf"), Into::into);
        let data = std::fs::read(&path).expect("shaders.rpf");
        let jobs = crate::shader::sources(&data);
        let seen = Mutex::new(HashSet::new());
        let next = AtomicUsize::new(0);
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(12);

        #[derive(Default)]
        struct Stats {
            programs: usize,
            emitted: usize,
            failed: BTreeMap<String, usize>,
            // [shaders with any table entry, entries, groups] off / hba / hba+tb
            plans: [[usize; 3]; 3],
            shaders_dropping: usize,
            dropped: usize,
            places: usize,
            groups_emptied: usize,
            shaders_emptied: usize,
            remaining: BTreeMap<&'static str, usize>,
            remaining_shaders: BTreeMap<&'static str, usize>,
            heap_ops: BTreeMap<&'static str, usize>,
            heap_shaders: BTreeMap<&'static str, usize>,
            typed_dropped: usize,
            typed_ops: BTreeMap<String, usize>,
            zero_if: BTreeMap<&'static str, usize>,
            uav_ops: BTreeMap<String, usize>,
        }
        let add = |a: &mut BTreeMap<&'static str, usize>, b: BTreeMap<&'static str, usize>| {
            for (k, v) in b {
                *a.entry(k).or_default() += v;
            }
        };
        let total = Mutex::new(Stats::default());
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    let mut st = Stats::default();
                    while let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let Some(bytes) = job.bytes() else { continue };
                        let Ok(container) = Container::parse(&bytes) else { continue };
                        let Some(dxil) = container.part(FourCC::DXIL).map(|p| p.data) else { continue };
                        if !lock(&seen).insert(blake3::hash(dxil)) {
                            continue;
                        }
                        let Ok(mut programs) = native_programs(dxil) else { continue };
                        for program in &mut programs {
                            emit::host_form(&container, program);
                        }
                        for p in programs {
                            if !matches!(p.stage, HwStage::Vs | HwStage::Ps | HwStage::Ms | HwStage::Cs) {
                                continue;
                            }
                            let Ok(program) = victory_shader::spill::build(&p) else { continue };
                            let Ok(s) = structure::structure(&program) else { continue };
                            let Ok(r) = resource::track(&program, &p.layout, p.stage, Some(&s)) else { continue };
                            let Ok(i) = io::raise(&program, &p) else { continue };
                            st.programs += 1;
                            let emitted = match emit::emit(&container, &p, &program, &s, &i, &r) {
                                Err(ShaderError::Unsupported { what, .. }) if what == "a constant lane mask" => {
                                    structure::without_live_quads(|| structure::structure(&program))
                                        .and_then(|s| emit::emit(&container, &p, &program, &s, &i, &r))
                                }
                                other => other,
                            };
                            let host = match emitted {
                                Ok(h) => h,
                                Err(e) => {
                                    let why = match e {
                                        ShaderError::Unsupported { what, .. } => what.to_string(),
                                        e => e.to_string(),
                                    };
                                    let hash = blake3::hash(&bytes).to_hex()[..16].to_owned();
                                    *st.failed.entry(format!("{why} #{hash} {:?}", p.stage)).or_default() += 1;
                                    continue;
                                }
                            };
                            st.emitted += 1;
                            // `table_plan::cbvs_by_address`
                            let asks = |slot: u8, dword: u32| {
                                host.user_data.iter().any(|u| {
                                    u.root == RootType::Other(USER_TABLE_SLOT) && u.slot == slot && u.dword == dword
                                })
                            };
                            let by_address: BTreeSet<u8> = host
                                .user_data
                                .iter()
                                .filter(|u| u.root == RootType::Other(USER_TABLE_SLOT) && u.dword == 0)
                                .map(|u| u.slot)
                                .filter(|&slot| !asks(slot, TABLE_SLOT_KEPT))
                                .collect();
                            let off: Vec<_> = p.used.iter().filter(|u| u.root == RootType::Table).collect();
                            let hba: Vec<_> = off
                                .iter()
                                .copied()
                                .filter(|u| !(u.kind == ResourceType::Cbv && by_address.contains(&u.slot)))
                                .collect();
                            let tb: Vec<_> = hba
                                .iter()
                                .copied()
                                .filter(|u| {
                                    !(matches!(u.kind, ResourceType::Srv | ResourceType::Uav)
                                        && host.table_address_srvs.contains(&(u.slot, u.table_offset_dwords)))
                                })
                                .collect();
                            let half: BTreeSet<u8> = host.half_views.iter().map(|&(s, _)| s).collect();
                            let groups = |v: &[&victory_shader::UsedResource]| -> BTreeSet<u8> {
                                v.iter().map(|u| u.slot).chain(half.iter().copied()).collect()
                            };
                            let (g_off, g_hba, g_tb) = (groups(&off), groups(&hba), groups(&tb));
                            for (k, (v, g)) in [(&off, &g_off), (&hba, &g_hba), (&tb, &g_tb)].into_iter().enumerate() {
                                st.plans[k][0] += usize::from(!g.is_empty());
                                st.plans[k][1] += v.len();
                                st.plans[k][2] += g.len();
                            }
                            let dropped = hba.len() - tb.len();
                            st.shaders_dropping += usize::from(dropped > 0);
                            st.dropped += dropped;
                            st.places += host.table_address_places.len();
                            st.groups_emptied += g_hba.difference(&g_tb).count();
                            st.shaders_emptied += usize::from(!g_hba.is_empty() && g_tb.is_empty());

                            // What each descriptor access does, by table entry and for the heap.
                            let scalar: HashMap<_, _> = r.scalar.iter().copied().collect();
                            let mut uses: HashMap<(u8, u32), BTreeSet<&'static str>> = HashMap::new();
                            let mut heap_seen = BTreeSet::new();
                            for d in r.descriptors.iter().filter(|d| d.role == Role::Resource) {
                                let inst = &program.blocks[d.site.0].insts[d.site.1];
                                let name = inst.name();
                                if name.contains("format") {
                                    let fmt = match &inst.fields {
                                        victory_shader::gfx10::Fields::Buffer { format: Some(f), .. } => format!(" fmt{f}"),
                                        _ => String::new(),
                                    };
                                    let root = d.source.leaves().iter().find_map(|l| match **l {
                                        Src::Loaded { load, .. } => scalar.get(&load).and_then(|a| p.layout.get(a.param)).map(|rp| rp.root),
                                        _ => None,
                                    });
                                    let at = match root {
                                        Some(RootType::ResourceHeap) => "heap",
                                        Some(RootType::Table) => "table",
                                        _ => "other",
                                    };
                                    *st.typed_ops.entry(format!("{at} {name}{fmt}")).or_default() += 1;
                                }
                                let typed = name.contains("format") || name.starts_with("tbuffer");
                                let narrow = ["byte", "short", "d16"].iter().any(|n| name.contains(n));
                                let op: &'static str = if name.starts_with("image_bvh") {
                                    "bvh"
                                } else if name.starts_with("image_") {
                                    if name.contains("store") || name.contains("atomic") { "image_write" } else { "image_read" }
                                } else if name.starts_with("s_buffer_load") {
                                    "smem_load"
                                } else if name.starts_with("buffer_atomic") {
                                    "buf_atomic"
                                } else if name.contains("store") {
                                    if typed { "buf_typed_store" } else if narrow { "buf_narrow_store" } else { "buf_raw_store" }
                                } else if name.starts_with("buffer_") || name.starts_with("tbuffer_") {
                                    if typed { "buf_typed_load" } else if narrow { "buf_narrow_load" } else { "buf_raw_load" }
                                } else {
                                    "other"
                                };
                                const DIMS: [&str; 8] = ["dim_1d", "dim_2d", "dim_3d", "dim_cube", "dim_1d_array", "dim_2d_array", "dim_2d_msaa", "dim_2d_msaa_array"];
                                let extra: Option<&'static str> = match &inst.fields {
                                    victory_shader::gfx10::Fields::Image { dim, .. } => DIMS.get(usize::from(*dim)).copied(),
                                    _ if name.contains("d16") => Some("buf_d16"),
                                    _ => None,
                                };
                                let is_write = name.contains("store") || name.contains("atomic");
                                for leaf in d.source.leaves() {
                                    let Src::Loaded { load, first } = *leaf else { continue };
                                    let Some(a) = scalar.get(&load) else { continue };
                                    let Some(rp) = p.layout.get(a.param) else { continue };
                                    match rp.root {
                                        RootType::ResourceHeap => {
                                            if is_write && name.starts_with("buffer_") {
                                                *st.uav_ops.entry(format!("heap {name}")).or_default() += 1;
                                            }
                                            *st.heap_ops.entry(op).or_default() += 1;
                                            heap_seen.insert(op);
                                        }
                                        RootType::Table => {
                                            let dword = a.offset / 4 + u32::from(first);
                                            if let Some(u) = p
                                                .used
                                                .iter()
                                                .filter(|u| u.root == RootType::Table && u.slot == rp.slot && u.table_offset_dwords <= dword)
                                                .max_by_key(|u| u.table_offset_dwords)
                                            {
                                                let e = uses.entry((u.slot, u.table_offset_dwords)).or_default();
                                                e.insert(op);
                                                if let Some(x) = extra {
                                                    e.insert(x);
                                                }
                                                if is_write && u.kind == ResourceType::Uav && name.starts_with("buffer_") {
                                                    *st.uav_ops.entry(format!("table {name}")).or_default() += 1;
                                                }
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            st.typed_dropped += hba
                                .iter()
                                .filter(|u| {
                                    u.kind == ResourceType::Srv
                                        && host.table_address_srvs.contains(&(u.slot, u.table_offset_dwords))
                                        && uses.get(&(u.slot, u.table_offset_dwords)).is_some_and(|s| s.contains("buf_typed_load"))
                                })
                                .count();
                            for op in heap_seen {
                                *st.heap_shaders.entry(op).or_default() += 1;
                            }
                            let mut cats = BTreeSet::new();
                            for u in &tb {
                                let ops = uses.get(&(u.slot, u.table_offset_dwords));
                                let has = |o: &str| ops.is_some_and(|s| s.contains(o));
                                let cat = match u.kind {
                                    ResourceType::Cbv => "cbv_kept",
                                    ResourceType::Sampler => "sampler",
                                    _ if ops.is_none() => if u.kind == ResourceType::Uav { "uav_untraced" } else { "srv_untraced" },
                                    ResourceType::Srv if has("image_read") || has("image_write") => {
                                        match ops.and_then(|s| s.iter().find(|o| o.starts_with("dim_"))) {
                                            Some(&"dim_1d") => "srv_texture_1d",
                                            Some(&"dim_2d") => "srv_texture_2d",
                                            Some(&"dim_3d") => "srv_texture_3d",
                                            Some(&"dim_cube") => "srv_texture_cube",
                                            Some(&"dim_1d_array") => "srv_texture_1d_array",
                                            Some(&"dim_2d_array") => "srv_texture_2d_array",
                                            Some(&"dim_2d_msaa") => "srv_texture_2d_msaa",
                                            Some(&"dim_2d_msaa_array") => "srv_texture_2d_msaa_array",
                                            _ => "srv_texture_other",
                                        }
                                    }
                                    ResourceType::Srv if has("bvh") => "srv_bvh",
                                    ResourceType::Srv
                                        if has("buf_d16") || host.half_views.contains(&(u.slot, u.table_offset_dwords)) =>
                                    {
                                        "srv_typed_d16_or_halves"
                                    }
                                    ResourceType::Srv if has("buf_typed_load") => "srv_typed_buffer",
                                    ResourceType::Srv if has("buf_narrow_load") => "srv_narrow_buffer",
                                    ResourceType::Srv if has("buf_raw_load") || has("smem_load") => "srv_raw_buffer_kept",
                                    ResourceType::Srv => "srv_other",
                                    ResourceType::Uav if has("image_write") || has("image_read") => "uav_texture",
                                    ResourceType::Uav if has("buf_typed_store") || has("buf_typed_load") => "uav_typed_buffer",
                                    ResourceType::Uav if u.stride > 1 => "uav_structured_buffer",
                                    ResourceType::Uav => "uav_raw_buffer",
                                    _ => "other",
                                };
                                *st.remaining.entry(cat).or_default() += 1;
                                cats.insert(cat);
                            }
                            if cats.len() == 1 {
                                *st.zero_if.entry(cats.iter().next().copied().unwrap_or("none")).or_default() += 1;
                            }
                            if !cats.is_empty() && cats.iter().all(|c| matches!(*c, "uav_raw_buffer" | "uav_structured_buffer")) {
                                *st.zero_if.entry("uav_raw_or_structured_buffer").or_default() += 1;
                            }
                            for c in cats {
                                *st.remaining_shaders.entry(c).or_default() += 1;
                            }
                        }
                    }
                    let mut t = lock(&total);
                    t.programs += st.programs;
                    t.emitted += st.emitted;
                    for (k, v) in st.failed {
                        *t.failed.entry(k).or_default() += v;
                    }
                    for k in 0..3 {
                        for j in 0..3 {
                            t.plans[k][j] += st.plans[k][j];
                        }
                    }
                    t.shaders_dropping += st.shaders_dropping;
                    t.dropped += st.dropped;
                    t.places += st.places;
                    t.groups_emptied += st.groups_emptied;
                    t.shaders_emptied += st.shaders_emptied;
                    add(&mut t.remaining, st.remaining);
                    add(&mut t.remaining_shaders, st.remaining_shaders);
                    add(&mut t.heap_ops, st.heap_ops);
                    add(&mut t.heap_shaders, st.heap_shaders);
                    t.typed_dropped += st.typed_dropped;
                    add(&mut t.zero_if, st.zero_if);
                    for (k, v) in st.uav_ops {
                        *t.uav_ops.entry(k).or_default() += v;
                    }
                    for (k, v) in st.typed_ops {
                        *t.typed_ops.entry(k).or_default() += v;
                    }
                });
            }
        });
        let s = total.into_inner().unwrap_or_else(|e| e.into_inner());
        println!(
            "AUDIT hba={} tb={} programs={} emitted={} failed={:?}",
            emit::heap_buffer_address(),
            emit::heap_table_buffers(),
            s.programs,
            s.emitted,
            s.failed
        );
        for (name, k) in [("off", 0), ("hba", 1), ("hba+tb", 2)] {
            let [shaders, entries, groups] = s.plans[k];
            println!("PLAN {name}: shaders_with_table_entries={shaders} entries={entries} groups={groups}");
        }
        println!(
            "TB vs HBA: shaders_dropping={} entries_dropped={} address_places={} groups_emptied={} shaders_emptied={}",
            s.shaders_dropping, s.dropped, s.places, s.groups_emptied, s.shaders_emptied
        );
        println!("REMAINING entries {:?}", s.remaining);
        println!("REMAINING shaders {:?}", s.remaining_shaders);
        println!("HEAP ops {:?}", s.heap_ops);
        println!("HEAP shaders {:?}", s.heap_shaders);
        println!("TYPED typed={} dropped_typed_entries={}", emit::heap_typed_buffers(), s.typed_dropped);
        println!("ZERO_IF {:?}", s.zero_if);
        for (k, v) in &s.uav_ops {
            println!("UAV op {k}: {v}");
        }
        for (k, v) in &s.typed_ops {
            println!("TYPED op {k}: {v}");
        }
    }
}

/// (bootfast) `victory warm --recipes`: the host pipeline of every recipe in
/// the cache's `pipeline-recipes.bin`, made on `jobs` threads (default:
/// every logical core) into the pipeline library, which is saved after.
pub fn warm_recipes(jobs: Option<usize>) -> Result<()> {
    let threads = jobs.unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()));
    let started = std::time::Instant::now();
    let w = victory_gpu::pipeline::warm_recipes(threads)?;
    println!(
        "warm recipes {} recipes: {} host pipelines ({} compiled, {} from the library), {} refused, {} left out, {} unreadable, {} with another key; {:.0} s",
        w.recipes,
        w.made,
        w.compiled,
        w.loaded,
        w.refused,
        w.left_out,
        w.unreadable,
        w.other_key,
        started.elapsed().as_secs_f64()
    );
    Ok(())
}
