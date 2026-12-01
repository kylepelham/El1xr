//! (El1xr) The trainer menu, `VICTORY_MOD_MENU=1` (default off): single-player options that call
//! the title's own script natives. F8 (`VICTORY_MOD_MENU_KEY` rebinds it) opens and closes it;
//! it is the settings menu's window, drawing and input shielding ([`crate::menu`]) over its own
//! model ([`model::Trainer`]).
//!
//! At start [`init`] scans the mapped title for its native handlers ([`natives`]) and logs
//! `mod menu: natives found N`. Calls are queued ([`queue`]) and run by [`game_tick`], which the
//! HLE calls on the title's own thread each time it reads its input (`GetCurrentReading`, the
//! frame's input update): never on our threads, never under our locks. Each handler takes the
//! title's global recursive native lock itself.
//!
//! `VICTORY_MOD_MENU_SELFTEST=1` queues one read of the title's frame-rate native at the first
//! game tick after the table is built and logs `mod menu: selftest ...` with the result.
//! `VICTORY_MOD_MENU_CENSUS=1` counts calls per native ([`census`]) and logs the busiest every
//! [`CENSUS_EVERY`]; `VICTORY_MOD_MENU_PROBE=1` logs the trainer's reads ([`probe`]).
//!
//! The clock hold (`MOD_CLOCK_HOLD`) sets the clock on every game tick while it is on and logs
//! `mod menu: clock hold at H` / `mod menu: clock hold off` when it changes.
//!
//! Health, armour and wanted ([`stats`]): god mode and never wanted are holds run here every
//! [`stats::HOLD_EVERY`] ticks once Find stats has named their setters.
//!
//! Weather ([`weather`]) and vehicle spawn ([`vehicle`]) have finders too; Find all runs every
//! finder and keeps what they found in the settings file ([`found`], read here at start). The
//! vehicle models are the title's own, read here from its vehicle registry while asked for.
//!
//! Freeze clock and Find clock pause ([`clock`]), and God mode's invincible flag with Find
//! invincible ([`god`]), run here on the game thread as well.
//!
//! Teleport ([`teleport`]) needs a set-coords native that offline analysis did not pin: Find
//! teleport ([`finder`]) names it in game, or `VICTORY_MOD_MENU_TP_NATIVE=<hash>:<slots>` does at
//! start (logged as `mod menu: teleport native <hash> from VICTORY_MOD_MENU_TP_NATIVE`).
//! `VICTORY_TRAINER_TELEPORT=1` ([`jump`]) pins it on 1.0.2.1 and adds the player's teleports: the
//! map marker, named places, saved spots kept across launches, the last vehicle.
//!
//! `VICTORY_TRAINER_SCRIPT` ([`script`]) drives the rows without keys, at times from world entry,
//! and logs `trainer script:` and `trainer state:` lines; it turns the trainer on by itself.
//!
//! Save this spot ([`spot`]) appends the player's position and heading and the renderer's camera
//! to `%LOCALAPPDATA%\victory\spots.txt`; the script's `spot=` goes back to one.

pub mod candidates;
pub mod campin;
pub mod camtypes;
pub mod census;
pub mod cheat;
pub mod clock;
pub mod finder;
pub mod found;
pub mod god;
pub mod direct;
pub mod guard;
pub mod jump;
pub mod model;
pub mod names;
pub mod natives;
pub mod pc_context;
pub mod ped;
pub mod pedspawn;
pub mod pins;
pub mod place;
pub mod rawcall;
pub mod scriptctx;
pub mod spawn;
pub mod places;
pub mod probe;
pub mod queue;
pub mod script;
pub mod spot;
pub mod stats;
pub mod survey;
pub mod actions;
pub mod teleport;
pub mod tp_tasks;
pub mod vehicle;
pub mod vmcall;
pub mod wanted;
pub mod weapons;
pub mod wrapper;
pub mod weather;

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use natives::Scan;
use queue::{Call, Outcome, Queue};

const VK_F8: u8 = 0x77;

/// `VICTORY_MOD_MENU=1`, or a trainer script ([`script::VAR`]) to run.
pub fn enabled() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| {
        std::env::var("VICTORY_MOD_MENU").is_ok_and(|v| v.trim() == "1")
            || std::env::var(script::VAR).is_ok_and(|v| !v.trim().is_empty())
    });
    *ON
}

/// The trainer's hotkey (`VICTORY_MOD_MENU_KEY`, F8 by default).
pub fn hotkey() -> u8 {
    static KEY: LazyLock<u8> = LazyLock::new(|| {
        std::env::var("VICTORY_MOD_MENU_KEY")
            .ok()
            .and_then(|v| crate::menu::parse_key(&v))
            .unwrap_or(VK_F8)
    });
    *KEY
}

struct Table {
    base: usize,
    scan: Scan,
}

static TABLE: OnceLock<Result<Table, String>> = OnceLock::new();
/// Natives that faulted this run ([`guard`]): never called again.
static FAULTED: Mutex<Vec<u64>> = Mutex::new(Vec::new());

fn faulted(hash: u64) -> bool {
    FAULTED.lock().unwrap_or_else(|e| e.into_inner()).contains(&hash)
}

/// Natives that faulted in this run or an earlier one (the finds cache keeps them).
pub fn faulted_list() -> Vec<u64> {
    FAULTED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Marks a native as faulting: never called again (the finds cache's `faults=`).
pub fn add_faulted(hash: u64) {
    let mut f = FAULTED.lock().unwrap_or_else(|e| e.into_inner());
    if !f.contains(&hash) {
        f.push(hash);
    }
}

/// Whether the trainer may call `hash`: not one known to fault ([`candidates::FAULTS`], kept in
/// code), and not one that faulted under the guard in this run or an earlier one.
pub fn may_call(hash: u64) -> bool {
    !candidates::FAULTS.contains(&hash) && !faulted(hash)
}
pub(crate) static QUEUE: LazyLock<Queue> = LazyLock::new(Queue::default);
static SELFTEST_QUEUED: AtomicBool = AtomicBool::new(false);
static TICKS: AtomicUsize = AtomicUsize::new(0);
static CENSUS: OnceLock<census::Census> = OnceLock::new();
static CENSUS_LAST: Mutex<Option<Instant>> = Mutex::new(None);
static PROBE: LazyLock<Mutex<probe::Probe>> = LazyLock::new(Mutex::default);
/// The hold the hook last logged (`-1`: off).
static HOLD_LOGGED: AtomicI64 = AtomicI64::new(-1);

/// How often the census logs, and how many natives each time.
pub const CENSUS_EVERY: Duration = Duration::from_secs(30);
const CENSUS_TOP: usize = 40;

fn flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| v.trim() == "1")
}

/// Builds the native table from the title image mapped at `base` (`size` bytes) and logs what it
/// found. Call once, after mapping and before the title runs.
///
/// # Safety
/// `base..base + size` must be the mapped title image, readable for the whole run.
pub unsafe fn init(base: usize, size: usize) {
    if !enabled() {
        return;
    }
    // SAFETY: the caller's contract.
    let image = unsafe { std::slice::from_raw_parts(base as *const u8, size) };
    let table = match natives::scan(image) {
        Ok(scan) => {
            tracing::info!(
                repeated = scan.repeated,
                unplaced = scan.unplaced,
                title_fps = scan
                    .find(model::NATIVE_TITLE_FPS)
                    .map(|r| format!("{r:#x}")),
                "mod menu: natives found {}",
                scan.natives.len()
            );
            if flag("VICTORY_MOD_MENU_CENSUS") {
                // SAFETY: the caller's contract (the title has not started).
                match unsafe { census::install(base, size, &scan.natives) } {
                    Ok(c) => {
                        tracing::info!(
                            skipped = c.skipped,
                            "mod menu: census hooked {} natives",
                            c.hooked
                        );
                        let _ = CENSUS.set(c);
                    }
                    Err(e) => tracing::warn!("mod menu: census off ({e})"),
                }
            }
            if let Ok(v) = std::env::var("VICTORY_MOD_MENU_TP_NATIVE") {
                match teleport::parse_native(&v) {
                    Some((h, n)) => {
                        teleport::set_native(h, n);
                        tracing::info!(
                            "mod menu: teleport native {h:#018x} slots={n} from VICTORY_MOD_MENU_TP_NATIVE"
                        );
                    }
                    None => tracing::warn!(
                        "mod menu: VICTORY_MOD_MENU_TP_NATIVE={v} ignored (want <hash hex>:<slots 4..32>)"
                    ),
                }
            }
            if vmcall::enabled() {
                // SAFETY: the caller's contract (the title has not started).
                match unsafe { vmcall::install(base, size) } {
                    Ok(()) => tracing::info!("mod menu: script call hooked ({}=1)", vmcall::VAR),
                    Err(e) => tracing::warn!("mod menu: script call not hooked ({e})"),
                }
            }
            for line in pins::apply(image) {
                tracing::info!("mod menu: {line}");
            }
            if let Some((v, from)) = found::load() {
                tracing::info!("mod menu: finds from {from}");
                for line in found::apply(&v) {
                    tracing::info!("mod menu: {line}");
                }
            }
            let known = pins::build(image).is_some();
            if let Some(line) = jump::pin(known, scan.find(jump::TP_PIN.0).is_some()) {
                tracing::info!("mod menu: {line}");
            }
            if jump::on()
                && let Some(line) = teleport::load_spots()
            {
                tracing::info!("mod menu: {line}");
            }
            if let Some(h) = found::take_trying() {
                tracing::warn!(
                    "mod menu: native {h:#018x} was being tried when the last run ended (a crash, or a stop mid-pass); not called again"
                );
                let _ = found::save(&found::format());
            }
            script::init();
            Ok(Table { base, scan })
        }
        Err(e) => {
            tracing::warn!("mod menu: natives not found ({e}); the trainer menu has no options");
            Err(e.to_string())
        }
    };
    let _ = TABLE.set(table);
}

/// Where the title image is mapped, once the native table is built.
pub fn image_base() -> Option<usize> {
    match TABLE.get() {
        Some(Ok(t)) => Some(t.base),
        _ => None,
    }
}

/// The handler of native `hash` in the mapped image, when the scan found it and it may be called.
pub fn native_entry(hash: u64) -> Option<usize> {
    match TABLE.get() {
        Some(Ok(t)) if may_call(hash) => t.scan.find(hash).map(|rva| t.base + rva as usize),
        _ => None,
    }
}

/// (hotswap) The natives whose hash, in hex, starts with `prefix`: `(hash, address, may be
/// called)`, at most `most` (`crate::console`).
pub fn natives_like(prefix: &str, most: usize) -> Result<Vec<(u64, usize, bool)>, String> {
    let prefix = prefix.trim_start_matches("0x").to_ascii_lowercase();
    match TABLE.get() {
        None => Err("the native table is not scanned yet".into()),
        Some(Err(e)) => Err(format!("no native table: {e}")),
        Some(Ok(t)) => Ok(t
            .scan
            .natives
            .iter()
            .filter(|n| format!("{:016x}", n.hash).starts_with(&prefix))
            .take(most)
            .map(|n| (n.hash, t.base + n.rva as usize, may_call(n.hash)))
            .collect()),
    }
}

/// The table's state for the menu.
pub fn status() -> String {
    match TABLE.get() {
        None => "not scanned".into(),
        Some(Ok(t)) => format!("{} found", t.scan.natives.len()),
        Some(Err(e)) => format!("none: {e}"),
    }
}

/// The game-thread hook: runs the queued native calls. Cheap when nothing waits.
pub fn game_tick() {
    if !enabled() {
        return;
    }
    let Some(Ok(table)) = TABLE.get() else { return };
    if TICKS.fetch_add(1, Relaxed) == 0 && selftest() && !SELFTEST_QUEUED.swap(true, Relaxed) {
        let call = Call {
            name: "selftest",
            hash: model::NATIVE_TITLE_FPS,
            args: Vec::new(),
            script: None,
        };
        QUEUE.push(call);
    }
    side_logs();
    hold_clock();
    stats::hold(TICKS.load(Relaxed), &QUEUE);
    let mut native = |hash: u64, args: &[u64]| {
        let rva = table.scan.find(hash)?;
        if !may_call(hash) {
            return None;
        }
        // SAFETY: a handler the scan found in the mapped image, on the title's thread; the
        // options, scripts and finders pass each native the slots its shape takes.
        let run = || unsafe { natives::invoke(table.base + rva as usize, args) };
        let r = if pins::lends(hash) || rawcall::lends(hash) || campin::lends(hash) {
            // SAFETY: the game-thread hook runs on a title thread.
            match unsafe { scriptctx::with(table.base, run) } {
                Ok(r) => r,
                Err(e) => {
                    tracing::info!("mod menu: native {hash:#018x} not called: {e}");
                    return None;
                }
            }
        } else {
            run()
        };
        match r {
            Ok(r) => Some(r),
            Err(f) => {
                tracing::warn!(
                    "mod menu: native {hash:#018x} faulted ({}); not called again this run",
                    f.describe(table.base)
                );
                add_faulted(hash);
                // Kept at once: a later crash must not lose it.
                if let Err(e) = found::save(&found::format()) {
                    tracing::warn!("mod menu: faults not saved ({e})");
                }
                None
            }
        }
    };
    if weather::wanted() && TICKS.load(Relaxed) % 30 == 0 {
        // SAFETY: the mapped image the scan ran over; every read is checked readable first.
        weather::refresh(|| unsafe { weather::read_table_why(table.base) });
    }
    if vehicle::real_wanted() && TICKS.load(Relaxed) % vehicle::refresh_every() == 0 {
        vehicle::refresh_real(|| vehicle::real_models(&vehicle::live_read, table.base));
    }
    pedspawn::tick_read(TICKS.load(Relaxed), table.base);
    script::tick(&mut native);
    campin::tick(&mut native);
    spot::tick(&mut native);
    pc_context::tick(&mut native);
    ped::tick(&mut native);
    clock::tick(&mut native);
    god::hold(TICKS.load(Relaxed), stats::god_on(), &mut native);
    vehicle::spawn_tick(&mut native);
    pedspawn::tick(&mut native);
    spawn::tick(&mut native);
    cheat::tick();
    place::tick();
    survey::tick(&mut native);
    actions::tick(&mut native);
    weapons::tick(&mut native);
    if rawcall::allowed() {
        rawcall::tick(&mut native);
    }
    finder::tick(&mut native);
    #[cfg(windows)]
    crate::freeze_guard::resume::tick(&mut native);
    if jump::on() {
        jump::tick(&mut native);
    }
    if QUEUE.idle() {
        return;
    }
    QUEUE.drain(|call| match call.script {
        Some(script) => script(&mut native, &call.args),
        None => native(call.hash, &call.args),
    });
    if SELFTEST_QUEUED.load(Relaxed)
        && let Some(outcome) = QUEUE.result("selftest")
        && SELFTEST_QUEUED.swap(false, Relaxed)
    {
        match outcome {
            Outcome::Done([v, ..]) => tracing::info!(
                thread = ?std::thread::current().id(),
                "mod menu: selftest native {:#018x} (title frame rate) -> {}",
                model::NATIVE_TITLE_FPS,
                v as i64 as i32
            ),
            Outcome::Unknown => tracing::warn!(
                "mod menu: selftest native {:#018x} is not in the table",
                model::NATIVE_TITLE_FPS
            ),
        }
    }
}

/// While the clock hold is on, queues the clock set for this tick; logs when the hold changes.
fn hold_clock() {
    let held = model::held_hour();
    let now = held.map_or(-1, |h| h as i64);
    if HOLD_LOGGED.swap(now, Relaxed) != now {
        match held {
            Some(h) => tracing::info!("mod menu: clock hold at {h}"),
            None => tracing::info!("mod menu: clock hold off"),
        }
    }
    if let Some(h) = held {
        QUEUE.push(Call {
            name: "hold",
            hash: model::NATIVE_SET_CLOCK_TIME,
            args: vec![h, 0, 0, 0],
            script: None,
        });
    }
}

/// The census and probe lines, on their own clocks.
fn side_logs() {
    if CENSUS.get().is_none() && !probe_on() {
        return;
    }
    let now = Instant::now();
    if let Some(c) = CENSUS.get() {
        let mut last = CENSUS_LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_none_or(|t| now - t >= CENSUS_EVERY) {
            let first = last.is_none();
            *last = Some(now);
            let (calls, ran, top) = c.report(CENSUS_TOP);
            if !first {
                let top: Vec<String> = top.iter().map(|(h, n)| format!("{h:016x}={n}")).collect();
                tracing::info!(
                    "mod menu: census {}s calls={calls} natives={ran} top {}",
                    CENSUS_EVERY.as_secs(),
                    top.join(" ")
                );
            }
        }
    }
    if probe_on() {
        static PLAN: LazyLock<Option<probe::SetPlan>> = LazyLock::new(|| {
            std::env::var("VICTORY_MOD_MENU_PROBE_SET")
                .ok()
                .and_then(|v| probe::parse_set(&v))
        });
        let lines = PROBE.lock().unwrap_or_else(|e| e.into_inner()).tick(
            now,
            model::OPTIONS,
            &QUEUE,
            PLAN.as_ref(),
        );
        for line in lines {
            tracing::info!("{line}");
        }
    }
}

fn probe_on() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| flag("VICTORY_MOD_MENU_PROBE"));
    *ON
}

fn selftest() -> bool {
    static ON: LazyLock<bool> =
        LazyLock::new(|| std::env::var("VICTORY_MOD_MENU_SELFTEST").is_ok_and(|v| v.trim() == "1"));
    *ON
}

/// The trainer's model over the live queue.
pub fn trainer() -> Box<dyn crate::menu::model::MenuModel> {
    Box::new(model::Trainer::new(model::OPTIONS, &QUEUE))
}
