//! `victory`: the command-line front end.
//!
//! Every command reads the user's own files and writes only to stdout or to
//! the user's cache directory (outside the repository).

mod census;
#[cfg(windows)]
mod guard;
mod inspect;
#[cfg(windows)]
mod live_hooks;
mod live_res;
#[cfg(all(windows, not(victory_engine)))]
mod engine_shell;
mod run;
mod shader;
mod translate;
mod discord;
mod dump_out;
mod exit_code;

/// Counts the Rust heap's live bytes and their peak for the resident line. Not in diagnostics
/// builds, where `victory-gpu`'s allocator does the counting. With the `mimalloc` feature the
/// blocks come from mimalloc instead of the process heap, unless `VICTORY_ALLOC=system`.
#[cfg(not(feature = "diagnostics"))]
struct Counting;

#[cfg(all(not(feature = "diagnostics"), not(feature = "mimalloc"), not(victory_engine)))]
const INNER: std::alloc::System = std::alloc::System;
#[cfg(all(not(feature = "diagnostics"), feature = "mimalloc", not(victory_engine)))]
const INNER: victory_gpu::heap::Chosen = victory_gpu::heap::Chosen;
/// (quickresume #533) The engine DLL's blocks come from the shell exe's heap.
#[cfg(all(not(feature = "diagnostics"), victory_engine))]
const INNER: victory_core::engine_abi::ShellAlloc = victory_core::engine_abi::ShellAlloc;

// SAFETY: every call goes to the inner allocator unchanged; only counters are kept beside it.
#[cfg(not(feature = "diagnostics"))]
unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let at = unsafe { INNER.alloc(layout) };
        if at.is_null() {
            refused(layout.size(), layout.align());
        } else {
            victory_core::heapcount::grow(layout.size());
        }
        at
    }

    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let at = unsafe { INNER.alloc_zeroed(layout) };
        if at.is_null() {
            refused(layout.size(), layout.align());
        } else {
            victory_core::heapcount::grow(layout.size());
        }
        at
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: std::alloc::Layout) {
        victory_core::heapcount::shrink(layout.size());
        // SAFETY: the caller's contract, passed on.
        unsafe { INNER.dealloc(at, layout) };
    }

    unsafe fn realloc(&self, at: *mut u8, layout: std::alloc::Layout, size: usize) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let moved = unsafe { INNER.realloc(at, layout, size) };
        if moved.is_null() {
            refused(size, layout.align());
        } else if size > layout.size() {
            victory_core::heapcount::grow(size - layout.size());
        } else {
            victory_core::heapcount::shrink(layout.size() - size);
        }
        moved
    }
}

/// The heap refused a block: said with its callers (`victory_loader::report_alloc_failure`)
/// before the standard library's `memory allocation of N bytes failed` ends the process.
#[cfg(not(feature = "diagnostics"))]
fn refused(size: usize, align: usize) {
    #[cfg(windows)]
    victory_loader::report_alloc_failure(size, align);
    #[cfg(not(windows))]
    let _ = (size, align);
}

#[cfg(not(feature = "diagnostics"))]
#[global_allocator]
static HEAP: Counting = Counting;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};

/// (El1xr) The release's version: `EL1XR_VERSION` at build time (the release workflow sets
/// it from the tag), else `dev`.
const EL1XR_VERSION: &str = match option_env!("EL1XR_VERSION") {
    Some(v) => v,
    None => "dev",
};

#[derive(Parser)]
#[command(
    name = "victory",
    version = EL1XR_VERSION,
    about = "Run an Xbox Series title natively on Windows"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Summarise one PE image: headers, sections, imports, TLS, build id.
    Inspect {
        file: PathBuf,
        /// List every imported function.
        #[arg(long)]
        imports: bool,
        /// List every exported function.
        #[arg(long)]
        exports: bool,
    },
    /// Aggregate the imports of every PE image under the given paths and
    /// show which ones our runtime covers. Defaults to the configured
    /// game and test-title directories.
    Census {
        paths: Vec<PathBuf>,
        /// Do not count host pass-through as covered.
        #[arg(long)]
        strict: bool,
        /// List every missing `dll!function`, most used first.
        #[arg(long)]
        missing: bool,
    },
    /// List the `dll!export` pairs an import library describes.
    LibExports {
        lib: PathBuf,
        /// List every export, not just per-DLL counts.
        #[arg(long)]
        list: bool,
    },
    /// Find shader containers in files or directories (also inside engine
    /// archives, if uncompressed) and report their layout.
    ShaderInfo {
        paths: Vec<PathBuf>,
        /// Print one line per container found.
        #[arg(long)]
        verbose: bool,
        /// Also list the decoded native instructions (implies --verbose).
        #[arg(long)]
        disasm: bool,
    },
    /// Run every shader found (containers, SGD5 files) through the
    /// translator and report what it cannot handle yet.
    Translate {
        paths: Vec<PathBuf>,
        /// Check emitted DXIL with dxil.dll's validator (`VICTORY_DXIL`,
        /// else the newest Windows SDK's).
        #[arg(long)]
        validate: bool,
        /// Also create a host D3D12 pipeline for each emitted shader.
        #[arg(long)]
        pipelines: bool,
        /// Print one line per program and outcome.
        #[arg(long)]
        list: bool,
        /// Worker threads (default: every logical core).
        #[arg(long)]
        jobs: Option<usize>,
        /// Warm the run's shader cache: a file of shader hashes (the 16
        /// hex digits a run's log names a shader by, anywhere in a line);
        /// the containers with those hashes are translated into the
        /// cache and nothing else is done. Set `VICTORY_HOST_WAVE` and
        /// `VICTORY_VIEW_LIMIT` to what the run's log says of the host.
        #[arg(long)]
        warm: Option<PathBuf>,
    },
    /// Translate the shaders of a title's archives into the cache and make
    /// their compute pipelines, so that a run finds them there.
    Warm {
        paths: Vec<PathBuf>,
        /// Worker threads (default: every logical core).
        #[arg(long)]
        jobs: Option<usize>,
        /// Only translate: no host pipelines.
        #[arg(long)]
        no_pipelines: bool,
        /// Then make the host pipeline of every recipe runs wrote down
        /// (`VICTORY_PIPELINE_RECIPES=1`) into the pipeline library: makes a
        /// device on the card.
        #[arg(long)]
        recipes: bool,
    },
    /// Prepare, map and bind a title executable; with --execute, run it.
    Run {
        exe: PathBuf,
        /// What unimplemented imports do when called.
        #[arg(long, value_enum, default_value_t = Unimplemented::Trap)]
        unimplemented: Unimplemented,
        /// Disable host pass-through (everything must be implemented by us).
        #[arg(long)]
        strict: bool,
        /// Actually start the title. Without it, stop after binding.
        #[arg(long)]
        execute: bool,
        /// The console model the title sees (device type, memory).
        #[arg(long, value_enum, default_value_t = Console::SeriesX)]
        console: Console,
        /// Arguments for the title, after `--` (it reads the whole command
        /// line; a title that relaunches itself passes some).
        #[arg(last = true)]
        title_args: Vec<String>,
    },
    /// Show the resolved configuration and check it.
    Config,
    /// (freezeguard #514) Watch the running game for freezes (`VICTORY_FREEZE_GUARD=1`) and hold
    /// its kill key (`VICTORY_FREEZE_GUARD_KEY`); the launcher starts it beside the game.
    Guard {
        /// End with this process (the launcher).
        #[arg(long)]
        launcher: Option<u32>,
        /// The game's log, for the evidence's last lines.
        #[arg(long)]
        log: Option<PathBuf>,
        /// The guard's folder (default `VICTORY_FREEZE_GUARD_DIR`, else
        /// `%LOCALAPPDATA%\victory\freezeguard`).
        #[arg(long)]
        dir: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Unimplemented {
    Trap,
    Zero,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Console {
    SeriesX,
    SeriesS,
}

/// (Neptune) Diagnostics builds: the redistributable D3D12 runtime and debug layer in `D3D12\`
/// beside the executable are used if they are there (`build.rs` exports these two; the
/// version is the middle number of the package's, 1.620.2).
#[cfg(all(windows, feature = "diagnostics", victory_agility_sdk))]
#[unsafe(no_mangle)]
#[used]
pub static D3D12SDKVersion: u32 = 620;

#[cfg(all(windows, feature = "diagnostics", victory_agility_sdk))]
#[repr(transparent)]
pub struct SdkPath(*const u8);
// SAFETY: a pointer to a constant string.
#[cfg(all(windows, feature = "diagnostics", victory_agility_sdk))]
unsafe impl Sync for SdkPath {}

#[cfg(all(windows, feature = "diagnostics", victory_agility_sdk))]
#[unsafe(no_mangle)]
#[used]
pub static D3D12SDKPath: SdkPath = SdkPath(b".\\D3D12\\\0".as_ptr());

/// (quickresume #533, P1b step d) `victory_engine.dll` (`apps/victory-engine`, this source as a
/// DLL): victory.exe runs it instead of its own code when `VICTORY_QUICKRESUME_ENGINE` asks
/// (`engine_shell.rs`); the process's own command line; the exit code.
#[cfg(victory_engine)]
#[unsafe(no_mangle)]
pub extern "C" fn victory_engine_main() -> i32 {
    match main() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("Error: {e:?}");
            1
        }
    }
}

fn main() -> Result<()> {
    // (quickresume #533) `VICTORY_QUICKRESUME_ENGINE` (environment only): the engine DLL does
    // all the rest, the settings file included.
    #[cfg(all(windows, not(victory_engine)))]
    if let Some(dll) = engine_shell::asked() {
        std::process::exit(engine_shell::run(&dll)?);
    }
    // The user's settings file (`VICTORY_SETTINGS_FILE`), into the environment before any
    // thread starts or reads it; nothing without a file.
    let settings = victory_core::settings::init_with(victory_gpu::rt_budget::card_budget_mb);
    // (El1xr) `VICTORY_RESOLUTION` / `VICTORY_UPSCALE_QUALITY`: the output size and upscaler
    // quality as the switches that do them, into the environment too; nothing without them.
    // The file's values (also when the launcher copied them) give way to the plan.
    let from_file = victory_core::settings::from_file();
    let render_plan = victory_core::render_plan::derive_env(&from_file, victory_gpu::menu::primary_display_size);
    // `VICTORY_HEAP_COUNT=1`: the Rust heap's live bytes for the resident line (sharded per thread).
    victory_core::heapcount::enable(std::env::var_os("VICTORY_HEAP_COUNT").is_some_and(|v| v == "1"));
    // (Neptune) Discord Rich Presence while a title runs (`discord.rs`).
    if std::env::args().nth(1).as_deref() == Some("run") {
        discord::start();
    }
    victory_core::logging::init("info");
    tracing::info!("El1xr {EL1XR_VERSION}");
    for line in settings.lines().into_iter().chain(render_plan.lines()) {
        tracing::info!("{line}");
    }
    // The audio recorder `run` starts for `VICTORY_AUDIO_CAPTURE`.
    #[cfg(all(windows, feature = "diagnostics"))]
    if victory_hle::modules::audio::capture::child() {
        return Ok(());
    }
    // `VICTORY_SETTINGS_SCHEDULE`: live settings changed on a timeline (`dev.py train` live arms).
    if std::env::args().nth(1).as_deref() == Some("run") {
        victory_core::settings::schedule::start();
    }
    let cli = Cli::parse();
    match cli.command {
        Command::Inspect {
            file,
            imports,
            exports,
        } => inspect::run(&file, imports, exports),
        Command::Census {
            paths,
            strict,
            missing,
        } => census::run(paths, strict, missing),
        Command::LibExports { lib, list } => inspect::lib_exports(&lib, list),
        Command::ShaderInfo {
            paths,
            verbose,
            disasm,
        } => shader::run(paths, verbose || disasm, disasm),
        Command::Translate {
            paths,
            validate,
            pipelines,
            list,
            jobs,
            warm,
        } => {
            // `VICTORY_VIEW_LIMIT=<null slot>`: translate as on a host whose view heap is capped
            if let Some(n) = std::env::var("VICTORY_VIEW_LIMIT").ok().and_then(|v| v.parse().ok()) {
                victory_shader::emit::set_view_heap_limit(n);
            }
            // `VICTORY_HOST_WAVE=32`: translate as for a GPU whose waves are at most 32 lanes
            if let Some(n) = std::env::var("VICTORY_HOST_WAVE").ok().and_then(|v| v.parse().ok()) {
                victory_shader::emit::set_host_max_wave(n);
            }
            if let Some(file) = warm {
                return translate::warm_translations(paths, &file, jobs);
            }
            translate::run(paths, validate, pipelines, list, jobs)
        }
        Command::Warm { paths, jobs, no_pipelines, recipes } => {
            // (bootfast) Translating only, with the host's facts given
            // (`VICTORY_HOST_WAVE`, `VICTORY_VIEW_LIMIT`, as a run's log
            // states them): no device is made on the card, and the
            // translations go under the key a run on that GPU looks for.
            if no_pipelines
                && !recipes
                && let (Some(wave), Some(views)) = (
                    std::env::var("VICTORY_HOST_WAVE").ok().and_then(|v| v.trim().parse().ok()),
                    std::env::var("VICTORY_VIEW_LIMIT").ok().and_then(|v| v.trim().parse().ok()),
                )
            {
                victory_gpu::host_facts::assume_host_facts(wave, views);
            }
            translate::warm(paths, jobs, !no_pipelines)?;
            if recipes {
                translate::warm_recipes(jobs)?;
            }
            Ok(())
        }
        Command::Run {
            exe,
            unimplemented,
            strict,
            execute,
            console,
            title_args,
        } => {
            let env_console = std::env::var("VICTORY_CONSOLE").ok();
            let console = resolve_console(console, env_console.as_deref());
            let result = run::run(&exe, unimplemented, strict, execute, console, &title_args);
            // The process's own end, as `main`'s Result maps it: Ok is 0,
            // Err is 1; with `VICTORY_TITLE_EXIT_CODE=1` the title's own code. A
            // title that ends the process itself logs its own line and never
            // returns here.
            let code = exit_code::code(&result, exit_code::on());
            tracing::info!("runtime exit: code {code}");
            if code != 0 && result.is_ok() {
                std::process::exit(code);
            }
            result.map(|_| ())
        }
        Command::Config => show_config(),
        #[cfg(windows)]
        Command::Guard { launcher, log, dir } => guard::run(launcher, log, dir),
        #[cfg(not(windows))]
        Command::Guard { .. } => anyhow::bail!("the freeze guard is Windows only"),
    }
}

fn show_config() -> Result<()> {
    let cfg = victory_core::Config::load()?;
    let status = |p: &Option<PathBuf>| match p {
        Some(p) if p.exists() => format!("{}", p.display()),
        Some(p) => format!("{}  (does not exist)", p.display()),
        None => "(not set)".to_owned(),
    };
    println!(
        "config file : {}",
        cfg.source
            .as_ref()
            .map_or("(none)".into(), |p| p.display().to_string())
    );
    println!("game_dir    : {}", status(&cfg.game_dir));
    println!("cache_dir   : {}", cfg.cache_dir.display());
    println!("data_dir    : {}", cfg.data_dir.display());
    for t in &cfg.test_titles {
        println!("test_title  : {}", status(&Some(t.clone())));
    }
    for p in cfg
        .game_dir
        .iter()
        .chain(&cfg.test_titles)
        .chain([&cfg.cache_dir, &cfg.data_dir])
    {
        if let Err(e) = victory_core::ensure_outside_repo(p) {
            println!("POLICY VIOLATION: {e}");
        }
    }
    Ok(())
}

/// Paths given on the command line, or the configured game + test titles.
pub(crate) fn default_paths(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
    if !paths.is_empty() {
        return Ok(paths);
    }
    let cfg = victory_core::Config::load()?;
    let all: Vec<PathBuf> = cfg.game_dir.into_iter().chain(cfg.test_titles).collect();
    anyhow::ensure!(
        !all.is_empty(),
        "no paths given and none configured (see victory.example.toml)"
    );
    Ok(all)
}

fn resolve_console(flag: Console, env: Option<&str>) -> Console {
    match env {
        Some("series-s") => Console::SeriesS,
        Some("series-x") => Console::SeriesX,
        _ => flag,
    }
}

#[cfg(test)]
#[test]
fn victory_console_env_overrides_flag_only_when_explicit() {
    assert_eq!(resolve_console(Console::SeriesX, Some("series-s")), Console::SeriesS);
    assert_eq!(resolve_console(Console::SeriesS, Some("series-x")), Console::SeriesX);
    assert_eq!(resolve_console(Console::SeriesX, None), Console::SeriesX);
    assert_eq!(resolve_console(Console::SeriesS, Some("")), Console::SeriesS);
    assert_eq!(resolve_console(Console::SeriesX, Some("unknown")), Console::SeriesX);
}

/// (lowmem #463) A block the heap refuses is reported (with its callers) and handed back as
/// a failure: a caller that can do without it goes on.
#[cfg(all(test, windows, not(feature = "diagnostics")))]
#[test]
fn a_refused_block_is_reported_and_the_caller_goes_on() {
    let mut huge: Vec<u8> = Vec::new();
    assert!(huge.try_reserve_exact(1 << 46).is_err());
    assert!(huge.try_reserve_exact(16).is_ok());
}
