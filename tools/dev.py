#!/usr/bin/env python3
"""Developer CLI for El1xr / VIctory builds, tests, policy checks, benchmarks, and captures.

Full command output is saved under E:/Gta6/AnyXboxX-coord/dev/ and every command prints a single
concise final summary line: `DEV <cmd> PASS|FAIL key=value ...`.
"""

from __future__ import annotations

import argparse
import contextlib
import json
import math
import os
import re
import shlex
import shutil
import statistics
import subprocess
import sys
import time
from datetime import UTC, datetime, timezone
from pathlib import Path
from typing import Iterator, NamedTuple

import dev_abab
import dev_autovis
import dev_console
import dev_driver
import dev_early
import dev_gate
import dev_greps
import dev_live
import dev_longrun
import dev_look
import dev_mlrun
import dev_multilive
import dev_pair
import dev_profile
import dev_png
import dev_prewarm
import dev_runner
import dev_stats
import dev_throttle
import dev_train
import dev_gpud
import dev_seed
import dev_serve
import dev_session
import dev_trainer
import dev_until
import dev_verdict
import dev_window
import dev_visual
import dev_buildprofile
import dev_warm

REPO_ROOT = Path(__file__).resolve().parent.parent
VICTORY_DIR = REPO_ROOT / "third_party" / "victory"
VICTORY_MANIFEST = VICTORY_DIR / "Cargo.toml"
LAUNCHER_PS1 = REPO_ROOT / "tools" / "lancer_victory.ps1"
SCOUT_PY = REPO_ROOT / "tools" / "scout_ecosystem.py"

COORD_DIR = Path(os.environ.get("ANYXBOXX_COORD_DIR", "E:/Gta6/AnyXboxX-coord"))
# One log folder per worktree job: AnyXboxX-coord/<job>/dev (the main checkout logs to AnyXboxX-coord/dev).
JOB = os.environ.get("ANYXBOXX_JOB") or (REPO_ROOT.name if REPO_ROOT.parent.name == "AnyXboxX-wt" else "")
DEV_DIR = COORD_DIR / JOB / "dev" if JOB else COORD_DIR / "dev"
SAVES_DIR = COORD_DIR / "saves"
LOCKS_DIR = COORD_DIR / "locks"
SERVE_DIR = COORD_DIR / "serve"
# (gpud) This process holds gpu.lock for its whole life: its game launches do not take it again.
GPU_LOCK_HELD = False
GPU_LOCK = LOCKS_DIR / "gpu.lock"

SAVE_NAME_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_.-]*$")
TS_RE = re.compile(r"^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d+Z)\s+")

ANSI_RE = re.compile(r"\x1b\[[0-9;]*m")
FRAME_RE = re.compile(
    r"([0-9.]+) fps, ([0-9.]+) ms/frame \(([0-9.]+) preparing: "
    r"copies ([0-9.]+) ms ([0-9.]+) MB, textures ([0-9.]+) ms ([0-9.]+) MB; "
    r"([0-9.]+) on the GPU; ([0-9.]+) copying back ([0-9.]+) MB\), "
    r"([0-9.]+) draws/frame, dropped ([0-9.]+) without a host pipeline "
    r"\((\d+) being made\) and ([0-9.]+) indirect"
)
CARD_CLOCK_RE = re.compile(r"the card's clock per frame: nothing of ours queued [0-9.]+ ms \(the card about ([0-9.]+)% busy")
PACING_RE = re.compile(
    r"frame pacing: (\d+) frames in [0-9.]+ s \([0-9.]+ fps\), frame time p50 ([0-9.]+) ms "
    r"p95 ([0-9.]+) ms p99 ([0-9.]+) ms max ([0-9.]+) ms, (\d+) over 50 ms, (\d+) over 100 ms, "
    r"present interval sd ([0-9.]+) ms jitter ([0-9.]+) ms; ([0-9.]+) draws/frame"
)
DSTORAGE_RE = re.compile(r"dstorage: last [0-9.]+ s.*?mb_per_s=([0-9.]+)")
POLICY_FILES_RE = re.compile(r"asset policy:\s*(\d+)\s+files ok")
ALERT_LEVEL_RE = re.compile(r"\b(WARN|ERROR)\b")
OVERRIDE_KEY_RE = re.compile(r"^VICTORY_[A-Z0-9_]+$")

WORLD_DRAWS_MIN = 100.0
LOADING_P50_MS = 100.0
BUILD_GRACE_SECS = 600.0
MONITOR_POLL_SECS = 2.0
PREEMPT_RETRIES = 5


def ensure_coord_dirs() -> None:
    DEV_DIR.mkdir(parents=True, exist_ok=True)
    LOCKS_DIR.mkdir(parents=True, exist_ok=True)


def read_log_text(path: Path) -> str:
    if not path.exists():
        return ""
    raw = path.read_bytes()
    if raw[:2] in (b"\xff\xfe", b"\xfe\xff"):
        return raw.decode("utf-16", errors="replace")
    return raw.decode("utf-8", errors="replace")


def resolve_game_dir(explicit: str | None) -> Path:
    # The game moved to C:/Gta6Game on 2026-12-01 (VICTORY_GAME_DIR); E:/Gta6/Game is the old place.
    candidates = [explicit, os.environ.get("VICTORY_GAME_DIR"), "C:/Gta6Game", "E:/Gta6/Game"]
    for item in candidates:
        if not item:
            continue
        path = Path(item)
        if (path / "game_scarlett_master.exe").is_file():
            return path
    raise FileNotFoundError(
        "Could not locate game_scarlett_master.exe; pass --game-dir or set VICTORY_GAME_DIR"
    )


def parse_overrides(items: list[str]) -> dict[str, str]:
    parsed: dict[str, str] = {}
    for item in items:
        if "=" not in item:
            raise ValueError(f"Invalid --override '{item}': expected KEY=VALUE")
        key, value = item.split("=", 1)
        key = key.strip()
        if not OVERRIDE_KEY_RE.match(key):
            raise ValueError(f"Invalid override key '{key}': must match VICTORY_*")
        parsed[key] = value
    return parsed


def bug_phase() -> bool:
    """Temporary (Kyle, 2026-11-29): with `locks/bug_phase` present, game runs leave builds and tests
    alone (no killed card tests, no waits for room, no idle/aside/suspend, no preempted builds):
    rendering fixes first, fps later. Delete the file to restore the throttling."""
    return (LOCKS_DIR / "bug_phase").exists()


def builds_free() -> bool:
    """Kyle, 2026-11-29: with `locks/builds_free` (or the bug phase), game runs, even `--quiet` ones,
    leave builds and tests alone (no killed card tests, no waits for room, no held slots, no
    idle/aside/suspend, no preempted builds), so writers keep porting during fps boxes. Judge only
    back-to-back pairs then. Delete the file to restore the throttling."""
    return bug_phase() or (LOCKS_DIR / "builds_free").exists()


def gpud_owns_card() -> dict | None:
    """gpud's status while it runs (planning/workflow_v2.md): it is then the only thing that starts the game."""
    if os.environ.get("ANYXBOXX_GPUD_CHECK") == "0":
        return None
    st = dev_serve.server_alive(SERVE_DIR)
    return st if st is not None and st.get("daemon") == "gpud" and st.get("pid") != os.getpid() else None


@contextlib.contextmanager
def acquire_gpu_lock(tag: str, timeout_s: float = 4 * 3600.0, clear_tests: bool = True) -> Iterator[None]:
    """The gpu lock. Test runs on the card are stopped on taking it (`clear_card_tests`) unless `clear_tests` is
    False: gpud taking the card back after a hand-over lets the runs it handed the card to finish
    (`dev_gpud._drain_card_tests`) and stops only those still running after DRAIN_MAX_S."""
    if GPU_LOCK_HELD:
        yield
        return
    owner = gpud_owns_card()
    if owner is not None:
        print(f"DEV {tag} REFUSED: gpud (pid {owner.get('pid')}) owns the card. Submit the run to it instead: "
              "`python tools/dev.py ask --restart K=V --until world+20 --snap --measure 20` (add --build <your worktree> "
              "for your own build, --save <name> for another save), or `ask --set K=V` for a Live switch. "
              "Status: `python tools/dev.py gpud --status`.", flush=True)
        raise SystemExit(3)
    ensure_coord_dirs()
    with dev_throttle.hold_first_free([LOCKS_DIR / GPU_LOCK.name], tag, timeout_s):
        if clear_tests and not builds_free():
            dev_throttle.clear_card_tests(LOCKS_DIR, tag, out=lambda line: print(line, flush=True))
        yield


def throttled(name: str, whole: bool = True):
    """Build/test/gate/policy: refuse on a nearly full drive, run below normal priority, and wait
    for one of the machine-wide build slots so parallel worktree jobs cannot swamp the CPU. With
    `whole=False` the command takes the slot itself (`build_slot`) for its cargo build only: a
    gate's test run uses 2-4 cores, so holding a slot through it kept other builds waiting."""

    def wrap(func):
        def run(args: argparse.Namespace) -> int:
            free_gb = dev_throttle.disk_free_gb(REPO_ROOT)
            if free_gb < dev_throttle.MIN_FREE_GB:
                print(
                    f"DEV {name} FAIL disk_free_gb={free_gb:.0f} "
                    f"need={dev_throttle.MIN_FREE_GB:.0f} (clear target/ of merged worktrees)"
                )
                return 1
            ensure_coord_dirs()
            if name in ("build", "test", "gate") and dev_seed.enabled():
                dev_seed.seed(REPO_ROOT, dev_seed.profiles_for(name, args), dev_throttle.disk_free_gb,
                              out=lambda line: print(line, flush=True))
            dev_throttle.resume_stale_builds(LOCKS_DIR, out=lambda line: print(line, flush=True))
            dev_throttle.below_normal_priority()
            dev_throttle.take_preempted(LOCKS_DIR)  # an earlier process's with this pid
            for attempt in range(PREEMPT_RETRIES + 1):
                wait_for_game_room(name)
                if not whole:
                    rc = func(args)
                else:
                    with build_slot(name)():
                        rc = func(args)
                why = dev_throttle.take_preempted(LOCKS_DIR)
                if why is None:
                    return rc
                if attempt == PREEMPT_RETRIES:
                    print(f"DEV {name} FAIL reason=preempted {PREEMPT_RETRIES + 1} times by game runs")
                    return 1
                print(f"DEV {name}: a game run preempted this {name} for commit (the result above is void); "
                      f"retrying once it ends ({why})", flush=True)
            return 1

        return run

    return wrap


def card_tests(name: str):
    """A factory for the guard around test runs: no test device on the card while a game run holds it."""
    return lambda: dev_throttle.card_tests(
        LOCKS_DIR, LOCKS_DIR / GPU_LOCK.name, name, out=lambda line: print(line, flush=True)
    )


NO_CARD_ENV = "ANYXBOXX_TEST_NO_CARD"


@contextlib.contextmanager
def no_card(name: str) -> Iterator[float]:
    """Test runs that leave the card alone: with NO_CARD_ENV=1 victory-gpu and victory-shader refuse every hardware
    D3D12 device (`no_card.rs`, `Host::new`), so the tests that need one skip and WARP ones run. Yields 0 s waited."""
    print(f"DEV {name}: the card is held by a game run (gpud): hardware card tests skip ({NO_CARD_ENV}=1) and run in "
          "train's gate; `--card` waits for the card instead", flush=True)
    old = os.environ.get(NO_CARD_ENV)
    os.environ[NO_CARD_ENV] = "1"
    try:
        yield 0.0
    finally:
        if old is None:
            os.environ.pop(NO_CARD_ENV, None)
        else:
            os.environ[NO_CARD_ENV] = old


def gate_card_guard(name: str, wait: bool, used: list[str]):
    """A gate's card guard: while a game run holds the gpu lock, tests skip the card (`no_card`) unless `wait`; else
    `card_tests`. `used` gets "skipped" or "hardware"."""
    def guard():
        if not wait and dev_throttle.held_by_other(LOCKS_DIR / GPU_LOCK.name):
            used.append("skipped")
            return no_card(name)
        used.append("hardware")
        return card_tests(name)()
    return guard


def wait_for_game_room(name: str) -> float:
    """Builds, tests and gates wait while a game run holds the gpu lock and commit is short."""
    if builds_free():
        return 0.0
    return dev_throttle.wait_for_game_room(LOCKS_DIR / GPU_LOCK.name, name, out=lambda line: print(line, flush=True))


@contextlib.contextmanager
def _slot_with_room(name: str) -> Iterator[None]:
    """One build slot, taken only while no game run is short of commit or RAM and gpud is not waiting for free RAM
    to launch (even with `builds_free`: the game wins RAM); rechecked once it is held: a writer queued for a slot may
    get it while a game run starts."""
    tag = f"{JOB or 'main'}:{name}"
    out = lambda line: print(line, flush=True)  # noqa: E731
    began = time.monotonic()
    while True:
        wait_for_game_room(name)
        left = max(0.0, dev_throttle.WANT_RAM_MAX_S - (time.monotonic() - began))
        dev_throttle.wait_for_gpud_ram(LOCKS_DIR, name, out=out, max_s=left)
        with dev_throttle.build_slot(LOCKS_DIR, tag):
            room = builds_free() or dev_throttle.room_short(LOCKS_DIR / GPU_LOCK.name) is None
            if room and (left <= 0 or dev_throttle.gpud_wants_ram(LOCKS_DIR) is None):
                yield
                return
        time.sleep(dev_throttle.COMMIT_POLL_S)


def build_slot(name: str):
    """A factory for this job's hold on one machine-wide build slot."""
    return lambda: _slot_with_room(name)


def run_logged_steps(
    steps: list[tuple[str, list[str], Path]], log_path: Path
) -> tuple[bool, dict[str, str]]:
    ensure_coord_dirs()
    all_ok = True
    outputs: dict[str, str] = {}
    with log_path.open("w", encoding="utf-8", errors="replace") as logf:
        for label, cmd, cwd in steps:
            logf.write(f"=== {label}: {' '.join(cmd)} (cwd={cwd}) ===\n")
            logf.flush()
            proc = subprocess.run(
                cmd,
                cwd=str(cwd),
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                encoding="utf-8",
                errors="replace",
            )
            output = proc.stdout or ""
            outputs[label] = output
            logf.write(output)
            if output and not output.endswith("\n"):
                logf.write("\n")
            logf.write(f"--- {label} exit={proc.returncode} ---\n")
            logf.flush()
            if proc.returncode != 0:
                all_ok = False
    return all_ok, outputs


def _ps_quote(value: str) -> str:
    return "'" + value.replace("'", "''") + "'"


def resolve_save_dir(name: str, saves_dir: Path = SAVES_DIR) -> Path:
    if not SAVE_NAME_RE.match(name):
        raise ValueError(f"Invalid --save name '{name}': use letters, digits, '_', '-', '.'")
    path = saves_dir / name
    if not path.is_dir():
        available = sorted(p.name for p in saves_dir.iterdir() if p.is_dir()) if saves_dir.is_dir() else []
        hint = f" (available: {', '.join(available)})" if available else ""
        raise FileNotFoundError(f"Checkpoint save '{name}' not found under {saves_dir}{hint}")
    return path


@contextlib.contextmanager
def isolated_save_data_dir(
    save_name: str | None, tag: str, saves_dir: Path = SAVES_DIR, work_root: Path | None = None
) -> Iterator[Path | None]:
    if not save_name:
        yield None
        return
    src = resolve_save_dir(save_name, saves_dir=saves_dir)
    base = (work_root or DEV_DIR) / "run_data"
    base.mkdir(parents=True, exist_ok=True)
    safe_tag = re.sub(r"[^A-Za-z0-9_.-]+", "_", tag)
    run_dir = base / f"{safe_tag}_{os.getpid()}_{int(time.time() * 1000)}"
    shutil.copytree(src, run_dir)
    try:
        yield run_dir
    finally:
        shutil.rmtree(run_dir, ignore_errors=True)


def parse_title_args(items: list[str]) -> list[str]:
    parsed: list[str] = []
    for item in items:
        parsed.extend(shlex.split(item, posix=True))
    return parsed


def normalize_argv(argv: list[str]) -> list[str]:
    """Allow `--title-args -skipToIIS` without argparse mistaking `-skipToIIS` for an option."""
    out: list[str] = []
    i = 0
    while i < len(argv):
        if argv[i] == "--title-args" and i + 1 < len(argv):
            out.append(f"--title-args={argv[i + 1]}")
            i += 2
        else:
            out.append(argv[i])
            i += 1
    return out


FAST_BOOT_SAVE = "default_checkpoint"


BUG_PHASE_SAVE = "house_spawn"


def refuse_intro_in_bug_phase(args: argparse.Namespace) -> None:
    """Bug phase (`locks/bug_phase`): a game run boots fast onto a save; `--no-fast-boot` (the intro,
    no save) is refused unless ANYXBOXX_ALLOW_INTRO=1 says the intro itself is under test, and a fast boot
    with no --save loads Kyle's open-world save `house_spawn` instead of the prison checkpoint (Kyle, 2026-11-29)."""
    if getattr(args, "fast_boot", True) is False and bug_phase() and os.environ.get("ANYXBOXX_ALLOW_INTRO") != "1":
        raise SystemExit("DEV refused: --no-fast-boot in the bug phase boots the intro with no save. Use the "
                         "default fast boot with --save house_spawn (or a trainer teleport), or set "
                         "ANYXBOXX_ALLOW_INTRO=1 if the intro is what you test.")
    if getattr(args, "fast_boot", False) and not getattr(args, "save", None) and bug_phase() \
            and (COORD_DIR / "saves" / BUG_PHASE_SAVE).is_dir():
        args.save = BUG_PHASE_SAVE


def apply_fast_boot(args: argparse.Namespace, overrides: dict[str, str]) -> dict[str, str]:
    """`--fast-boot` (the default; `--no-fast-boot` turns it off): skip the startup intro (-skipToIIS) and load the frozen `default_checkpoint`
    save unless `--save` names another. The Enter cadence stays at 4 s: 0.5 s taps
    (VICTORY_AUTO_A_PERIOD_MS=500) dropped a run from the world back to a 2-draw screen for 20 s.
    A run whose trainer script teleports starts from `house_spawn` (free roam) instead: the default checkpoint
    opens in the prison intro cutscene, which undoes a teleport."""
    if not getattr(args, "fast_boot", False):
        return overrides
    args.skip_intro = True
    moves = dev_serve.teleports(overrides.get(dev_trainer.VAR))
    if not args.save:
        args.save = dev_serve.SERVE_SAVE if moves else FAST_BOOT_SAVE
        if moves:
            print(f"DEV: the trainer script teleports: starting from --save {args.save} (free roam), not "
                  f"{FAST_BOOT_SAVE} (intro cutscene)", flush=True)
    elif moves and args.save == FAST_BOOT_SAVE:
        print(f"WARNING: --save {FAST_BOOT_SAVE} opens in the prison intro cutscene, which undoes teleports: "
              f"use --save {dev_serve.SERVE_SAVE}", flush=True)
    return overrides


def apply_mute_default(overrides: dict[str, str], unmute: bool) -> tuple[dict[str, str], bool]:
    merged = dict(overrides)
    mute = not unmute
    if mute:
        merged.setdefault("VICTORY_MUTE", "1")
    return merged, mute


def should_skip_build(args: argparse.Namespace, diag: bool, profile: str = "release") -> bool:
    """Whether the launcher should skip `cargo build` (`-SkipBuild`).

    Quiet runs suspend every other cargo/rustc on the machine, so invoking `cargo build` inside
    `--quiet` deadlocks on `~/.cargo/.package-cache`; quiet runs therefore always skip the build.
    Otherwise `--no-build` skips, `--build` forces cargo, and the default skips cargo once the
    target `victory.exe` already exists (the operator builds first with `dev.py build`)."""
    quiet = bool(getattr(args, "quiet", False))
    build = getattr(args, "build", None)
    if quiet:
        if build is True:
            raise ValueError("--build cannot be combined with --quiet (builds are suspended; run `dev.py build` first)")
        return True
    if build is False:
        return True
    if build is True:
        return False
    return dev_warm.victory_exe(REPO_ROOT, diag=diag, profile=profile).is_file()


def build_launcher_command(
    game_dir: Path,
    diag: bool,
    overrides: dict[str, str],
    mute: bool = False,
    skip_intro: bool = False,
    data_dir: Path | None = None,
    title_args: list[str] | None = None,
    extra: list[str] | None = None,
    profile: str = "release",
    skip_build: bool = False,
    launcher: Path | None = None,
) -> list[str]:
    parts = [
        # The user's settings file (the in-game menu's) stays out of runs: they stay reproducible.
        "$env:VICTORY_SETTINGS_FILE = 'none';",
        # A controller switched on mid-batch hides the stand-in pad the Enter taps reach: tap A on it too
        # (b4c arm 15 sat 75 s on the title screen). -Override can still set it to 0.
        "$env:VICTORY_AUTO_A_PADS = '1';",
        # (lowmem #463) The launcher's pre-start guard is for players: runs here end their own games.
        "$env:EL1XR_GUARD = 'off';",
        "&",
        _ps_quote(str(launcher or LAUNCHER_PS1)),
        "-GameDir",
        _ps_quote(str(game_dir)),
        "-AutoA",
    ]
    if diag:
        parts.append("-Diag")
    elif profile != "release":
        parts.extend(["-CargoProfile", profile])
    if skip_build:
        parts.append("-SkipBuild")
    if mute:
        parts.append("-Mute")
    if skip_intro:
        parts.append("-SkipIntro")
    if data_dir is not None:
        parts.extend(["-DataDir", _ps_quote(str(data_dir))])
    if title_args:
        quoted = ", ".join(_ps_quote(a) for a in title_args)
        parts.extend(["-TitleArgs", f"@({quoted})"])
    if overrides:
        entries = "; ".join(f"{_ps_quote(k)} = {_ps_quote(v)}" for k, v in overrides.items())
        parts.extend(["-Override", f"@{{ {entries} }}"])
    if extra:
        parts.extend(extra)
    return ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", " ".join(parts)]


def kill_process_tree(pid: int) -> None:
    if os.name == "nt":
        subprocess.run(
            ["taskkill", "/F", "/T", "/PID", str(pid)],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=False,
        )
    else:
        try:
            os.kill(pid, 15)
        except OSError:
            pass


class RunEnd(NamedTuple):
    """How `run_timed_victory` ended: `timed_out` when our timer or the monitor ended it (else the
    launcher, so the game, exited by itself), the launcher's exit code, the seconds since the game
    mapped (since the start without it), and the least free commit seen (GiB; None off Windows)."""

    timed_out: bool
    returncode: int
    ran_s: float = 0.0
    commit_min_gb: float | None = None


def run_timed_victory(
    cmd: list[str], log_path: Path, seconds: int, monitor: dev_early.Monitor | None = None
) -> RunEnd:
    """Runs the launcher until `seconds` after the game mapped (or BUILD_GRACE_SECS without it); a `monitor` reads
    the log's new lines every MONITOR_POLL_SECS and may end the run sooner (early stop, fatal lines)."""
    ensure_coord_dirs()
    tail = dev_early.LogTail(log_path) if monitor is not None else None
    polled = 0.0
    commit_min: float | None = None
    with log_path.open("wb") as logf:
        proc = subprocess.Popen(
            cmd,
            cwd=str(REPO_ROOT),
            stdout=logf,
            stderr=subprocess.STDOUT,
        )
        launched_at: float | None = None
        started_at = time.monotonic()
        timed_out = False
        try:
            while proc.poll() is None:
                free = dev_throttle.commit_free_gb()
                if free is not None and (commit_min is None or free < commit_min):
                    commit_min = free
                now = time.monotonic()
                if launched_at is None:
                    text = read_log_text(log_path)
                    if "mapped at" in text or "fps," in text:
                        launched_at = now
                    elif now - started_at >= BUILD_GRACE_SECS:
                        timed_out = True
                        break
                elif now - launched_at >= seconds:
                    timed_out = True
                    break
                elif tail is not None and now - polled >= getattr(monitor, "poll_s", MONITOR_POLL_SECS):
                    polled = now
                    if monitor.feed(tail.read(), now - launched_at):
                        timed_out = True
                        break
                time.sleep(min(0.5, getattr(monitor, "poll_s", 0.5)))
        finally:
            if proc.poll() is None:
                kill_process_tree(proc.pid)
                try:
                    proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    proc.kill()
        ran_s = time.monotonic() - (launched_at if launched_at is not None else started_at)
        return RunEnd(timed_out, proc.returncode if proc.returncode is not None else -1, round(ran_s, 1), commit_min)


# What a game that ended a run by itself died of, from its log: the runtime's fatal reports (host GPU
# failure, unhandled exception) and ERROR lines. A WARN with 0x8007000E is a texture the game went on without.
DEATH_LINES = (
    ("0x8007000E_out_of_memory", re.compile(r"(?:host GPU failure|\bERROR\b).*(?i:0x8007000E|out of memory|not enough memory)")),
    ("device_removed", re.compile(r"(?:host GPU failure|\bERROR\b).*(?i:device removed|DEVICE_HUNG|0x887A000[56])")),
    ("unhandled_exception", re.compile(r"VIctory: unhandled exception (0x[0-9a-f]+)", re.I)),
    ("host_gpu_failure", re.compile(r"host GPU failure")),
)
# Only these say the game died even when it was still running when the timer ended the run.
DEATH_ALWAYS = ("0x8007000E_out_of_memory", "unhandled_exception", "host_gpu_failure")


def death_reason(text: str) -> str | None:
    """The first fatal report of a run's log (DEATH_LINES), as one token, or None."""
    clean = dev_early.ANSI_RE.sub("", text)
    for name, pattern in DEATH_LINES:
        m = pattern.search(clean)
        if m:
            return f"{name}_{m.group(1).lower()}" if m.groups() else name
    return None


def game_death(end: RunEnd, text: str) -> tuple[float, str] | None:
    """(seconds, reason) when the game died before the planned end: the launcher exited by itself (not after a
    trainer script `exit` step), or the log holds a fatal report (DEATH_ALWAYS) though the timer ended the run. None otherwise."""
    why = death_reason(text)
    if not end.timed_out and why is None and dev_until.EXIT_RE.search(text):
        return None
    if not end.timed_out:
        code = end.returncode & 0xFFFFFFFF
        return end.ran_s, why or (f"exit_0x{code:08x}" if code > 0xFFFF else f"exit_{code}")
    if why is not None and why.startswith(DEATH_ALWAYS):
        return end.ran_s, why
    return None


def apply_death(stats: dict[str, object], end: RunEnd, text: str) -> dict[str, object]:
    """`stats` with `died_s`/`died_why` (which fail `bench_ok`) and `commit_min_gb` from the run's end."""
    death = game_death(end, text)
    if death is not None:
        stats["died_s"], stats["died_why"] = death
    if end.commit_min_gb is not None:
        stats["commit_min_gb"] = round(end.commit_min_gb, 1)
    return stats


def died_field(stats: dict[str, object]) -> str:
    """` ended=died:<s>s reason=<why>` for a run whose game died, else nothing."""
    if stats.get("died_why") is None:
        return ""
    return f" ended=died:{float(stats['died_s']):.0f}s reason={stats['died_why']}"


class RoomRefused(ValueError):
    """A game launch refused for want of free physical RAM."""


@contextlib.contextmanager
def _room(what: str) -> Iterator[None]:
    """Commit headroom for a game launch (`dev_throttle.make_room`), inside the gpu lock; refuses
    (`RoomRefused`) with under `game_phys_gb()` of physical RAM free (`ANYXBOXX_GAME_PHYS_GB=0` forces)."""
    room = None if builds_free() else dev_throttle.make_room(LOCKS_DIR, what, out=lambda line: print(line, flush=True))
    if room is not None and room.free_gb is not None:
        short = f" SHORT of {room.need_gb:g} GB" if room.free_gb < room.need_gb else ""
        print(f"DEV {what}: commit free {room.free_gb:.1f} GB before launch (waited {room.waited_s:.0f}s, "
              f"preempted {room.preempted} builds){short}", flush=True)
    phys, need = dev_throttle.phys_free_gb(), dev_throttle.game_phys_gb()
    if phys is not None:
        print(f"DEV {what}: ram line: PC free {phys:.1f} GB before launch (need {need:g} GB)", flush=True)
        if phys < need:
            raise RoomRefused(
                f"{what} refused: PC free RAM {phys:.1f} GB is under {need:g} GB (other programs hold it; "
                f"the game would be trimmed and crawl). Free RAM, or set ANYXBOXX_GAME_PHYS_GB=0 to force"
            )
    yield


def _print_commit_min(what: str, stats: dict[str, object]) -> None:
    if "commit_min_gb" in stats:
        print(f"DEV {what}: commit free min {float(stats['commit_min_gb']):.1f} GB during the run", flush=True)


def parse_pacing_line(line: str) -> dict[str, float] | None:
    """The figures of one `frame pacing:` line (victory-gpu `pacing.rs`), or None."""
    m = PACING_RE.search(line)
    if not m:
        return None
    keys = ("frames", "p50", "p95", "p99", "max", "over50", "over100", "sd", "jitter", "draws")
    return {k: float(v) for k, v in zip(keys, m.groups())}


def settled_world_ts(windows: list[tuple[datetime, float]]) -> datetime | None:
    """End of the first world pacing window after the last one still loading (median frame over
    LOADING_P50_MS), as `summarize_pacing` counts settled; None while the world never settles."""
    loading = [i for i, (_, p50) in enumerate(windows) if p50 > LOADING_P50_MS]
    start = loading[-1] + 1 if loading else 0
    return windows[start][0] if start < len(windows) else None


def summarize_pacing(windows: list[dict[str, float]]) -> dict[str, float]:
    """Settled world windows: median p50/p99/sd/jitter, the worst frame, and the frames over
    50 and 100 ms (hitches) summed. Settled is after the last world window whose median frame
    is over LOADING_P50_MS (the world still streaming in), or the later half of the world
    windows when that leaves fewer than two."""
    world = [w for w in windows if w["draws"] >= WORLD_DRAWS_MIN]
    loading = [i for i, w in enumerate(world) if w["p50"] > LOADING_P50_MS]
    settled = world[loading[-1] + 1 :] if loading else world
    if len(settled) < 2:
        settled = world[len(world) // 2 :] if len(world) >= 4 else world
    if not settled:
        return {
            "p50_ms": 0.0, "p99_ms": 0.0, "max_ms": 0.0, "sd_ms": 0.0, "jitter_ms": 0.0,
            "over50": 0, "hitches": 0,
        }
    return {
        "p50_ms": statistics.median(w["p50"] for w in settled),
        "p99_ms": statistics.median(w["p99"] for w in settled),
        "max_ms": max(w["max"] for w in settled),
        "sd_ms": statistics.median(w["sd"] for w in settled),
        "jitter_ms": statistics.median(w["jitter"] for w in settled),
        "over50": int(sum(w["over50"] for w in settled)),
        "hitches": int(sum(w["over100"] for w in settled)),
    }


def parse_victory_log(text: str) -> dict[str, object]:
    world_rows: list[tuple[float, float, float]] = []
    busy_rows: list[float] = []
    frame_ms: float | None = None
    pacing_windows: list[dict[str, float]] = []
    dstorage_rates: list[float] = []
    refused = 0
    refused_ahead = 0
    device_removed = False
    first_ts: datetime | None = None
    first_world_ts: datetime | None = None
    world_window_ts: list[tuple[datetime, float]] = []
    timed_windows: list[dev_stats.Window] = []
    hitches: list[tuple[datetime, int, float]] = []
    last_ts: datetime | None = None
    frame_lines = 0
    hang_stall_s = 0.0
    window = dev_window.Window()

    for raw_line in text.splitlines():
        line = ANSI_RE.sub("", raw_line)
        ts_match = TS_RE.match(line)
        line_ts: datetime | None = None
        if ts_match:
            line_ts = datetime.fromisoformat(ts_match.group(1).replace("Z", "+00:00"))
            if first_ts is None:
                first_ts = line_ts
            last_ts = line_ts
            window.feed(line_ts, line)
        stood = dev_early.stall_seconds(line)
        if stood is not None:
            hang_stall_s = max(hang_stall_s, stood)
        if ALERT_LEVEL_RE.search(line) and "device removed" in line.lower():
            device_removed = True
        kind = dev_stats.refusal(line)
        if kind == "refused":
            refused += 1
        elif kind == "ahead":
            refused_ahead += 1
        m_frame = FRAME_RE.search(line)
        if m_frame:
            frame_lines += 1
            fps = float(m_frame.group(1))
            prep_ms = float(m_frame.group(3))
            gpu_ms = float(m_frame.group(8))
            draws = float(m_frame.group(11))
            if draws >= WORLD_DRAWS_MIN:
                world_rows.append((fps, gpu_ms, prep_ms))
                frame_ms = float(m_frame.group(2))
                if first_world_ts is None and line_ts is not None:
                    first_world_ts = line_ts
            else:
                frame_ms = None
        m_card = CARD_CLOCK_RE.search(line)
        if m_card and frame_ms is not None:
            # GPU busy: the share of the frame the card had work of ours queued.
            busy_rows.append(frame_ms * float(m_card.group(1)) / 100.0)
        hitch = dev_stats.parse_hitch_line(line)
        if hitch and line_ts is not None:
            hitches.append((line_ts, *hitch))
        pacing = parse_pacing_line(line)
        if pacing:
            pacing_windows.append(pacing)
            if line_ts is not None:
                timed_windows.append(dev_stats.Window(
                    line_ts, pacing["p50"], pacing["p99"], pacing["max"], pacing["over100"], pacing["draws"]
                ))
            if pacing["draws"] >= WORLD_DRAWS_MIN and line_ts is not None:
                if first_world_ts is None:
                    first_world_ts = line_ts
                world_window_ts.append((line_ts, pacing["p50"]))
        m_ds = DSTORAGE_RE.search(line)
        if m_ds:
            dstorage_rates.append(float(m_ds.group(1)))

    settled = world_rows[len(world_rows) // 2 :] if len(world_rows) >= 4 else world_rows
    fps_med = statistics.median(r[0] for r in settled) if settled else 0.0
    gpu_med = statistics.median(r[1] for r in settled) if settled else 0.0
    prep_med = statistics.median(r[2] for r in settled) if settled else 0.0
    ds_med = statistics.median(dstorage_rates) if dstorage_rates else 0.0
    busy_settled = busy_rows[len(busy_rows) // 2 :]
    busy_med = statistics.median(busy_settled) if busy_settled else 0.0
    boot_s = (first_world_ts - first_ts).total_seconds() if (first_ts and first_world_ts) else 0.0
    settled_ts = settled_world_ts(world_window_ts)
    settled_s = (settled_ts - first_ts).total_seconds() if (first_ts and settled_ts) else 0.0
    frames = int(sum(w["frames"] for w in pacing_windows)) if pacing_windows else frame_lines
    return {
        "world_samples": len(world_rows),
        "boot_s": boot_s,
        "settled_s": settled_s,
        "fps": fps_med,
        "gpu_ms": gpu_med,
        "prep_ms": prep_med,
        "dstorage_mbs": ds_med,
        "gpu_busy_ms": busy_med,
        "refused": refused,
        "refused_ahead": refused_ahead,
        "device_removed": device_removed,
        "frames": frames,
        "world_s": (last_ts - first_world_ts).total_seconds() if (last_ts and first_world_ts) else 0.0,
        "hang_stall_s": hang_stall_s,
        **summarize_pacing(pacing_windows),
        **dev_stats.world_phase(timed_windows, hitches),
        **window.stats(),
    }


@throttled("build")
def cmd_build(args: argparse.Namespace) -> int:
    rel_step = (
        "cargo build release",
        # (quickresume #533) victory_engine.dll beside victory.exe: VICTORY_QUICKRESUME_ENGINE=1 runs it.
        ["cargo", "build", "--release", "-p", "victory", "-p", "victory-engine", "--manifest-path",
         str(VICTORY_MANIFEST)],
        REPO_ROOT,
    )
    diag_step = (
        "cargo build diag",
        [
            "cargo", "build", "--profile", "diag", "-p", "victory",
            "--features", "diagnostics", "--manifest-path", str(VICTORY_MANIFEST),
        ],
        REPO_ROOT,
    )
    if args.both:
        profile, steps = "both", [rel_step, diag_step]
    elif args.diag:
        profile, steps = "diag", [diag_step]
    elif (chosen := args.profile or ("release" if args.release else dev_buildprofile.default_profile(REPO_ROOT))) != "release":
        # (buildfast #534) a job worktree's default: release-dev (dev_buildprofile); victory_engine.dll as for release.
        profile, steps = chosen, [(
            f"cargo build {chosen}",
            ["cargo", "build", "--profile", chosen, "-p", "victory", "-p", "victory-engine", "--manifest-path",
             str(VICTORY_MANIFEST)],
            REPO_ROOT,
        )]
    else:
        profile, steps = "release", [rel_step]

    t0 = time.monotonic()
    ok, _ = run_logged_steps(steps, DEV_DIR / "build.log")
    secs = time.monotonic() - t0
    print(f"DEV build {'PASS' if ok else 'FAIL'} profile={profile} secs={secs:.1f}")
    return 0 if ok else 1


def _dev_line(cmd: str, ok: bool, fields: dict[str, str]) -> str:
    return f"DEV {cmd} {'PASS' if ok else 'FAIL'} " + " ".join(f"{k}={v}" for k, v in fields.items())


@throttled("test", whole=False)
def cmd_test(args: argparse.Namespace) -> int:
    ensure_coord_dirs()
    ok, _build, fields = dev_gate.gate(
        VICTORY_DIR, REPO_ROOT, COORD_DIR, DEV_DIR / "test.log", args.crate, build_slot("test"),
        lambda: wait_for_game_room("test"),
        gate_card_guard("test", getattr(args, "card", False), []),
    )
    print(_dev_line("test", ok, fields))
    return 0 if ok else 1


@throttled("gate", whole=False)
def cmd_gate(args: argparse.Namespace) -> int:
    """The merge gate: every workspace test, policy and pytest, and no compiler warning."""
    ensure_coord_dirs()
    runs = max(1, args.runs)
    walls: list[str] = []
    fields: dict[str, str] = {}
    ok = True
    for _ in range(runs):
        times: dict[str, float] = {}
        card: list[str] = []
        ok, build, fields = dev_gate.gate(
            VICTORY_DIR, REPO_ROOT, COORD_DIR, DEV_DIR / "gate.log", None, build_slot("gate"),
            lambda: wait_for_game_room("gate"),
            gate_card_guard("gate", getattr(args, "card", False), card), times,
        )
        for line in dev_gate.timing_lines(times, card[-1] if card else "none"):
            print(line, flush=True)
        if card and card[-1] == "skipped":
            fields["card"] = "skipped"
        ok = ok and not build.warnings
        walls.append(fields["wall_s"])
        if not ok:
            break
    fields["runs"] = f"{len(walls)}/{runs}"
    if runs > 1:
        fields["walls_s"] = ",".join(walls)
    print(_dev_line("gate", ok, fields))
    return 0 if ok else 1


@throttled("policy")
def cmd_policy(_args: argparse.Namespace) -> int:
    ok, outputs = run_logged_steps(
        [("cargo xtask policy", ["cargo", "xtask", "policy"], VICTORY_DIR)],
        DEV_DIR / "policy.log",
    )
    match = POLICY_FILES_RE.search(outputs.get("cargo xtask policy", ""))
    files = int(match.group(1)) if match else 0
    print(f"DEV policy {'PASS' if ok else 'FAIL'} files={files}")
    return 0 if ok else 1


BENCH_FIELDS = (
    ("boot_s", ".1f"), ("settled_s", ".1f"), ("fps", ".1f"), ("gpu_ms", ".1f"), ("prep_ms", ".1f"),
    ("gpu_busy_ms", ".1f"), ("dstorage_mbs", ".1f"), ("refused", "d"), ("refused_ahead", "d"),
    ("p50_ms", ".1f"), ("p99_ms", ".1f"),
    ("max_ms", ".1f"), ("sd_ms", ".1f"), ("jitter_ms", ".1f"), ("over50", "d"), ("hitches", "d"),
    ("steady_p99_ms", ".1f"), ("stream_s", ".1f"), ("world_over100", "d"), ("world_over250", "d"),
    ("worst_ms", ".1f"), ("worst_frame", "d"),
)


def bench_fields(stats: dict[str, object]) -> str:
    """The figures of a `DEV bench` line, in their fixed order."""
    return " ".join(
        f"{key}={int(stats[key]) if spec == 'd' else float(stats[key]):{spec}}" for key, spec in BENCH_FIELDS
    )


MENU_SELFTEST = "VICTORY_MENU_SELFTEST"


def apply_snaps(overrides: dict[str, str], every_s: float, snap_dir: Path) -> dict[str, str]:
    """`--snap-every N`: the game writes a PNG every N seconds (victory-gpu `snap.rs`) into
    `snap_dir`, emptied of an earlier run's snaps first. With `VICTORY_MENU_SELFTEST` (the menu's
    scripted pass, which implies `VICTORY_MENU=1`), its `menu-*.png` grabs go there too."""
    selftest = MENU_SELFTEST in overrides
    if every_s <= 0 and not selftest:
        return overrides
    snap_dir.mkdir(parents=True, exist_ok=True)
    for old in [*snap_dir.glob("snap-*.png"), *snap_dir.glob("menu-*.png")]:
        old.unlink()
    out = {"VICTORY_SNAP_DIR": str(snap_dir)}
    if every_s > 0:
        out["VICTORY_SNAP_EVERY_S"] = f"{every_s:g}"
    if selftest:
        out["VICTORY_MENU"] = "1"
    return {**out, **overrides}


REPORT_SWITCHES = ("VICTORY_REPORT_KEY", "VICTORY_REPORT_SELFTEST")


def wants_reports(overrides: dict[str, str]) -> bool:
    """The report key (victory-gpu `report/`) is on: `VICTORY_REPORT_KEY` set and not 0, or its selftest."""
    return any(overrides.get(k, "0").strip() not in ("", "0") for k in REPORT_SWITCHES)


def apply_reports(overrides: dict[str, str], snap_dir: Path) -> dict[str, str]:
    """With the report key on, its bundles go to `<snap_dir>/reports` (the run's data folder is
    deleted after the run), emptied of an earlier run's `report-*` folders first."""
    if not wants_reports(overrides) or "VICTORY_REPORT_DIR" in overrides:
        return overrides
    report_dir = snap_dir / "reports"
    report_dir.mkdir(parents=True, exist_ok=True)
    for old in report_dir.glob("report-*"):
        if old.is_dir():
            shutil.rmtree(old, ignore_errors=True)
    return {"VICTORY_REPORT_DIR": str(report_dir), **overrides}


def reports_field(overrides: dict[str, str], snap_dir: Path) -> str:
    """` reports=N report_dir=...` for a run with the report key on, else nothing."""
    if not wants_reports(overrides):
        return ""
    report_dir = Path(overrides.get("VICTORY_REPORT_DIR") or snap_dir / "reports")
    return f" reports={sum(1 for p in report_dir.glob('report-*') if p.is_dir())} report_dir={report_dir}"


def menu_pngs_field(overrides: dict[str, str], snap_dir: Path) -> str:
    """` menu_pngs=N` for a run with the menu's selftest, else nothing."""
    if MENU_SELFTEST not in overrides:
        return ""
    return f" menu_pngs={len(list(snap_dir.glob('menu-*.png')))}"


def run_bench(
    args: argparse.Namespace, overrides: dict[str, str], log_path: Path, snap_dir: Path, what: str = "bench"
) -> tuple[dict[str, object], int | None, int | None, int]:
    """One timed release run under gpu.lock and `_quiet(args, what)`: (stats, driver resets before
    and after, snaps written).
    Raises FileNotFoundError or ValueError (before anything runs) for a bad game folder or save."""
    game_dir = resolve_game_dir(args.game_dir)
    profile = getattr(args, "profile", None) or "release"
    skip_build = should_skip_build(args, diag=args.diag, profile=profile)
    user = sorted(f"{k}={v}" for k, v in overrides.items())
    if getattr(args, "longrun", False):
        overrides = {**overrides, dev_longrun.FRAME_TIMES: "1"}
    refuse_intro_in_bug_phase(args)
    overrides = apply_fast_boot(args, overrides)
    title_args = parse_title_args(args.title_args)
    if args.save:
        resolve_save_dir(args.save)
    overrides = apply_snaps(overrides, args.snap_every, snap_dir)
    overrides = apply_reports(overrides, snap_dir)
    overrides, mute = apply_mute_default(overrides, args.unmute)
    with isolated_save_data_dir(args.save, "bench") as data_dir:
        cmd = build_launcher_command(
            game_dir=game_dir,
            diag=args.diag,
            overrides=overrides,
            mute=mute,
            skip_intro=args.skip_intro,
            data_dir=data_dir,
            title_args=title_args,
            profile=profile,
            skip_build=skip_build,
            launcher=getattr(args, "launcher", None),
        )
        monitor = getattr(args, "monitor", None)
        with acquire_gpu_lock(what), _room(what), _quiet(args, what):
            resets_before = dev_driver.resets_since_boot()
            end = run_timed_victory(cmd, log_path, args.seconds, *([monitor] if monitor is not None else []))
            resets_after = dev_driver.resets_since_boot()
    append_run_line(log_path, run_facts(args, what, user, resets_before, resets_after, profile, end, monitor))
    text = read_log_text(log_path)
    stats = apply_death(parse_victory_log(text), end, text)
    _print_commit_min(what, stats)
    snaps = len(list(snap_dir.glob("snap-*.png"))) if args.snap_every > 0 else 0
    return stats, resets_before, resets_after, snaps


# At most this many PNGs a `bench --longrun` (`--snap-every`; train plans' short runs take up to
# 200): a half-size 4K snap is 2-5 MB and each costs a readback copy on the present list. The
# longrun's 1500 s cap at --snap-every 60 is 25.
SNAP_BUDGET = 120


def check_snap_budget(seconds: float, snap_every: float) -> None:
    """Raises ValueError when `seconds / snap_every` snaps would pass SNAP_BUDGET."""
    if snap_every > 0 and seconds / snap_every > SNAP_BUDGET:
        raise ValueError(
            f"--snap-every {snap_every:g} over {seconds:g} s writes {seconds / snap_every:.0f} PNGs, "
            f"over the budget of {SNAP_BUDGET}: use --snap-every {math.ceil(seconds / SNAP_BUDGET)} or more"
        )


def _git(*cmd: str) -> str:
    try:
        return subprocess.run(
            ["git", "-C", str(REPO_ROOT), *cmd], capture_output=True, text=True, timeout=30, check=False,
        ).stdout.strip()
    except (OSError, subprocess.SubprocessError):
        return ""


def cpu_name() -> str | None:
    """The CPU's marketing name (Windows registry), else None."""
    try:
        import winreg

        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") as key:
            return str(winreg.QueryValueEx(key, "ProcessorNameString")[0]).strip()
    except (ImportError, OSError):
        return None


def run_facts(
    args: argparse.Namespace, what: str, user: list[str], resets_before: int | None, resets_after: int | None,
    profile: str, end: RunEnd, monitor: object | None,
) -> dict[str, object]:
    """What `dev.py` knows of a run that the game's log does not: the `DEV run:` line."""
    head = _git("rev-parse", "HEAD") or None
    head_time = _git("log", "-1", "--format=%ct")
    exe = dev_warm.victory_exe(REPO_ROOT, diag=args.diag, profile=profile)
    exe_time = exe.stat().st_mtime if exe.is_file() else None
    return {
        "what": what,
        "seconds_cap": args.seconds,
        "ran_s": end.ran_s,
        "ended": (getattr(monitor, "ended", None) or {}).get("how") or ("time" if end.timed_out else "exited"),
        "quiet": bool(getattr(args, "quiet", False)),
        "fast_boot": bool(getattr(args, "fast_boot", False)),
        "save": args.save,
        "driver_resets_before": resets_before,
        "driver_resets_after": resets_after,
        "build": head,
        "dirty": bool(_git("status", "--porcelain", "--untracked-files=no")) if head else None,
        "exe_older_than_head": (exe_time < float(head_time)) if (exe_time and head_time.isdigit()) else None,
        "cpu": cpu_name(),
        "user_overrides": user,
    }


def append_run_line(log_path: Path, facts: dict[str, object]) -> None:
    """Appends `DEV run: {json}` to the run's log (read back by `dev_longrun`)."""
    with log_path.open("ab") as logf:
        logf.write(f"\nDEV run: {json.dumps(facts, sort_keys=True)}\n".encode())


def bench_ok(stats: dict[str, object]) -> bool:
    """A world was measured, the device stayed, and the game did not die before the planned end."""
    return int(stats["world_samples"]) > 0 and not bool(stats["device_removed"]) and stats.get("died_why") is None


def cmd_bench(args: argparse.Namespace) -> int:
    log_path = DEV_DIR / "bench.log"
    snap_dir = DEV_DIR / "bench_snaps"
    if args.longrun:
        run_dir = DEV_DIR / f"longrun_{datetime.now(UTC).strftime('%Y%m%d_%H%M%S')}"
        run_dir.mkdir(parents=True, exist_ok=True)
        log_path, snap_dir = run_dir / "bench.log", run_dir / "snaps"
        args.seconds = max(args.seconds, int(args.window + LONGRUN_BOOT_S))
        args.monitor = dev_longrun.WorldClock(args.window)
    user_overrides: dict[str, str] = {}
    try:
        if args.longrun:
            check_snap_budget(args.seconds, args.snap_every)
        user_overrides = parse_overrides(args.override)
        if args.until:
            if args.longrun:
                raise ValueError("--until and --longrun: give one (--longrun ends on its own window)")
            args.monitor = dev_until.Until(dev_until.parse_spec(args.until), user_overrides.get(dev_trainer.VAR))
        stats, resets_before, resets_after, snaps = run_bench(args, user_overrides, log_path, snap_dir)
    except (FileNotFoundError, ValueError) as exc:
        ensure_coord_dirs()
        log_path.write_text(f"error: {exc}\n", encoding="utf-8")
        print(f"DEV bench FAIL {bench_fields(parse_victory_log(''))}")
        return 1
    ok = bench_ok(stats)
    menu = menu_pngs_field(user_overrides, snap_dir)
    snapped = f" snaps={snaps}{menu} snap_dir={snap_dir}" if args.snap_every > 0 or menu else ""
    reports = reports_field(user_overrides, snap_dir)
    until = until_field(args, log_path, "bench")
    print(f"{_dev_line('bench', ok, {})}{bench_fields(stats)}{dev_window.fields(stats)} driver_resets={_count(resets_after)}{snapped}{reports}{until}{died_field(stats)}")
    _print_driver_warning(resets_before, resets_after)
    _print_hang_lines(log_path)
    if args.longrun:
        ok = report_run(log_path, args.window) == 0 and ok
    return 0 if ok else 1


def until_field(args: argparse.Namespace, log_path: Path, what: str) -> str:
    """With `--until`: how the run ended for the DEV line (`dev_until.ended_field`), its summary appended to the log."""
    monitor = getattr(args, "monitor", None) if getattr(args, "until", None) else None
    if monitor is None:
        return ""
    if monitor.ended:
        append_log_line(log_path, f"dev.py {what}: {monitor.summary()}")
    elif monitor.exit_at is None and dev_until.EXIT_RE.search(read_log_text(log_path)):
        return " ended=exit"
    return dev_until.ended_field(monitor)


def cmd_serve(args: argparse.Namespace) -> int:
    """`dev.py serve`: one game serving queued `dev.py ask` requests (tools/dev_serve.py) until idle."""
    user_overrides: dict[str, str] = {}
    try:
        user_overrides = parse_overrides(args.override)
        if args.save:
            resolve_save_dir(args.save)
    except (FileNotFoundError, ValueError) as exc:
        print(f"error: {exc}")
        print("DEV serve FAIL reason=setup")
        return 1
    alive = dev_serve.server_alive(SERVE_DIR)
    if alive is not None:
        print(f"error: a server is alive already (pid {alive.get('pid')}, {alive.get('worktree')}): ask it instead")
        print("DEV serve FAIL reason=running")
        return 1
    root = SERVE_DIR
    d = dev_serve.dirs(root)
    overrides = {
        **user_overrides,
        "VICTORY_SERVE_DIR": str(d["inbox"]),
        dev_trainer.VAR: user_overrides.get(dev_trainer.VAR) or dev_serve.BASE_SCRIPT,
    }
    if not args.no_nudge:
        pads = [user_overrides.get("VICTORY_PAD_SCRIPT"), dev_serve.nudge_script(args.max_s + 120)]
        overrides["VICTORY_PAD_SCRIPT"] = ";".join(p for p in pads if p)
    args.snap_every = dev_serve.SNAP_EVERY_NEVER
    args.seconds = args.max_s
    args.diag = False
    snap_dir = DEV_DIR / "serve_snaps"
    facts = {"worktree": str(REPO_ROOT), "build": _git("rev-parse", "--short", "HEAD"), "save": args.save,
             "fast_boot": bool(args.fast_boot), "overrides": sorted(f"{k}={v}" for k, v in user_overrides.items()),
             "nudge": not args.no_nudge}
    served: list[dict] = []
    launches = 0
    rc = 0
    while True:
        launches += 1
        log_path = DEV_DIR / f"serve_{launches}.log"
        server = dev_serve.Server(root, args.idle_s, snap_dir, {**facts, "log": str(log_path), "launch": launches},
                                  out=lambda line: print(line, flush=True), ready_s=args.ready_s)
        args.monitor = server
        print(f"DEV serve: launch {launches}; log {log_path}", flush=True)
        try:
            stats, before, after, _ = run_bench(args, overrides, log_path, snap_dir, "serve")
        except (FileNotFoundError, ValueError) as exc:
            print(f"error: {exc}")
            print("DEV serve FAIL reason=setup")
            return 1
        server.abandon("the game ended while serving it")
        served += server.served
        if server.ended:
            append_log_line(log_path, f"dev.py serve: {server.summary()}")
        reset = before is not None and after is not None and after > before
        died = stats.get("died_why") or (server.ended or {}).get("how") == "fatal"
        print(f"DEV serve: launch {launches} ended: boot_s={float(stats.get('boot_s') or 0):.1f} "
              f"served={len(server.served)} {(server.ended or {}).get('why') or stats.get('died_why') or 'cap'}",
              flush=True)
        if reset:
            print(f"WARNING: the GPU driver reset during the serve (resets {before} -> {after}): stop game runs "
                  "and tell the coordinator.")
            rc = 1
            break
        if not died or launches > args.relaunches or not dev_serve.queued(root):
            rc = 1 if died else 0
            break
    ok = sum(1 for r in served if r.get("ok"))
    print(f"DEV serve {'PASS' if rc == 0 else 'FAIL'} launches={launches} served={len(served)} ok={ok} "
          f"failed={len(served) - ok} driver_resets={_count(after)}")
    return rc


class _ThisModule:
    """This module's globals as attributes (tools/dev_gpud.py reads run_bench and the paths, and sets
    GPU_LOCK_HELD); works however the module was loaded (tests load it under another name)."""

    def __getattr__(self, name: str):
        try:
            return globals()[name]
        except KeyError:
            raise AttributeError(name) from None

    def __setattr__(self, name: str, value) -> None:
        globals()[name] = value


def cmd_gpud(args: argparse.Namespace) -> int:
    """`dev.py gpud`: the one GPU owner (tools/dev_gpud.py); --status, --stop and --bump talk to it."""
    if args.status:
        for line in dev_gpud.status_lines(SERVE_DIR, Path(args.train)):
            print(line)
        return 0
    if args.stop:
        dev_serve.dirs(SERVE_DIR)
        (SERVE_DIR / "stop").write_text("stop\n", encoding="utf-8")
        print("DEV gpud: stop asked: it ends after the request in hand (the game exits cleanly)")
        return 0
    if args.reload_tools:
        dev_serve.dirs(SERVE_DIR)
        (SERVE_DIR / dev_gpud.RELOAD).write_text("reload\n", encoding="utf-8")
        print("DEV gpud: reload asked: gpud starts again with the tools on disk at the next launch boundary "
              "(the launch in hand and the queue are kept)")
        return 0
    if args.bump:
        ok = dev_gpud.bump(SERVE_DIR, args.bump, args.priority)
        print(f"DEV gpud {'PASS' if ok else 'FAIL'} bump {args.bump}" + ("" if ok else " (not queued)"))
        return 0 if ok else 1
    return dev_gpud.run_reloading(lambda: dev_gpud.run_daemon(_ThisModule(), args), sys.argv,
                                  out=lambda line: print(line, flush=True))


def ask_profile(build: Path, head_time: float, asked: str | None) -> tuple[str, str | None]:
    """(profile, why it cannot run) for `ask --build WORKTREE`: the asked one; without --profile the worktree's
    `dev.py build` default (dev_buildprofile), else release when only that exe is up to date (buildfast #534)."""
    if asked:
        return asked, dev_gpud.stale_build(build, head_time, asked)
    first = dev_buildprofile.default_profile(build)
    why = dev_gpud.stale_build(build, head_time, first)
    if why and first != "release" and dev_gpud.stale_build(build, head_time, "release") is None:
        return "release", None
    return first, why


def _ask_session(args: argparse.Namespace) -> dict | None:
    times = dev_session.parse_times(args.snaps_at)
    if not (args.build or args.save or args.restart or args.until or args.seconds or times or args.pair
            or getattr(args, "clean_exit", False)):
        return None
    profile = getattr(args, "profile", None) or "release"
    if profile != "release" and not (args.build and args.build != "train"):
        raise dev_gpud.GpudError(f"--profile {profile}: only with --build WORKTREE (train runs gpud's own profile)")
    if args.build and args.build != "train":
        build = dev_gpud.build_dir(args.build)
        head = subprocess.run(["git", "-C", str(build), "log", "-1", "--format=%ct"], capture_output=True,
                              text=True).stdout.strip()
        profile, why = ask_profile(build, float(head) if head.isdigit() else 0.0, getattr(args, "profile", None))
        if why:
            raise dev_gpud.GpudError(f"--build {args.build}: {why}")
    return {"build": args.build or "train", "save": args.save or dev_serve.SERVE_SAVE,
            "restart": parse_overrides(args.restart), "until": args.until or "",
            "seconds": max(float(args.seconds or 0), dev_session.least_seconds(times)), **(
                {"snaps_at": times} if times else {}), **({"at_boot": True} if getattr(args, "at_boot", False) else {}),
            **({"clean_exit": True} if getattr(args, "clean_exit", False) else {}),
            **({"profile": profile} if profile != "release" else {})}


# Pinned by default for an fps question that places the player (2026-12-01: the same dock spot drew 3.7k-6.9k draws
# a frame from one launch to the next, 13-19 fps): noon with the clock frozen, and a fixed heading when the teleport
# gives none. The weather cannot be pinned on this build: `weather=` fails "not found: weather setter".
PIN_TIME = "time=12:00;freeze=1"
PIN_HEADING = 0.0


def pin_scene(script: str | None) -> str | None:
    """`script` with noon, a frozen clock and a heading added when it teleports and does not set them."""
    if not script or not dev_serve.teleports(script):
        return script
    steps = [p.partition("@")[0].strip() for p in script.split(";") if p.strip()]
    names = {s.split("=", 1)[0].strip().lower() for s in steps}
    add = []
    if "time" not in names:
        add.append(PIN_TIME if not names & {"freeze", "pause"} else "time=12:00")
    tele = [s for s in steps if s.split("=", 1)[0].strip().lower() in ("teleport", "tp")]
    if "heading" not in names and "spot" not in names and all(len(s.split("=", 1)[1].split(",")) < 4 for s in tele):
        add.append(f"heading={PIN_HEADING:g}")
    return dev_trainer.join_scripts(script, ";".join(add)) if add else script


def _pair_answer(pair_id: str) -> int:
    """`ask --pair-result ID`: the pair's launches so far and its verdict (exit 2 while any is pending)."""
    manifest = dev_pair.read_manifest(SERVE_DIR, pair_id)
    if manifest is None:
        print(f"DEV ask FAIL reason=no_pair id={pair_id} ({SERVE_DIR / 'pairs'} has no such pair)")
        return 1
    results = {x["id"]: dev_serve.read_json(SERVE_DIR / "results" / f"{x['id']}.json") for x in manifest["launches"]}
    j = dev_pair.judge(manifest, results)
    for line in dev_pair.lines(j):
        print(f"  {line}")
    v = j["verdict"]
    ci = f" paired={v['mean_pct']:+.1f}%[{v['ci95_pct'][0]:+.1f},{v['ci95_pct'][1]:+.1f}]" if "ci95_pct" in v else ""
    if j["pending"]:
        print(f"DEV ask PENDING pair={pair_id} pending={len(j['pending'])}/{len(j['launches'])}")
        return 2
    print(f"DEV ask PASS pair={pair_id} {j['name']} verdict={v['verdict']}{ci}")
    return 0


def _ask_pair(args: argparse.Namespace, req: dict, alive: dict | None) -> int:
    """`ask --pair`: queue the pair's launches (tools/dev_pair.py), then wait for them unless --submit."""
    try:
        reqs = dev_pair.requests(req, dev_pair.parse_spec(args.pair, args.launches))
    except dev_pair.PairError as exc:
        print(f"error: {exc}")
        print("DEV ask FAIL reason=request")
        return 1
    if alive is not None and "pair" not in (alive.get("features") or []):
        print(f"error: the running gpud (pid {alive.get('pid')}) predates --pair: it would merge the launches of one "
              "arm. Ask the coordinator to deploy it.")
        print("DEV ask FAIL reason=no_pair")
        return 1
    dev_pair.write_manifest(SERVE_DIR, reqs)
    for r in reqs:
        dev_serve.queue_request(SERVE_DIR, r)
    pair_id = reqs[0]["id"]
    if args.submit:
        print(f"DEV ask SUBMITTED pair={pair_id} launches={len(reqs)} (collect with --pair-result {pair_id})")
        print(pair_id)
        return 0
    for r in reqs:
        print(f"DEV ask: queued {r['id']} ({r['pair']['arm']})", flush=True)
        if dev_serve.wait_result(SERVE_DIR, r["id"], args.timeout, out=lambda line: print(line, flush=True)) is None:
            print(f"DEV ask FAIL reason=no_answer id={r['id']}")
            return 1
    return _pair_answer(pair_id)


def _print_answer(result: dict, rid: str, total: float | None) -> int:
    for line in result.get("trainer") or []:
        print(f"  {line}")
    for path in result.get("snaps") or []:
        print(f"  snap {path}")
    for line in (result.get("grep") or {}).get("first") or []:
        print(f"  grep {line[:200]}")
    for snap in result.get("session_snaps") or []:
        print(f"  session snap {snap['at_s']:g}s {snap.get('path') or snap.get('note')}")
    if result.get("session_grep"):
        sg = result["session_grep"]
        print(f"  session_grep lines={sg.get('lines')} file={sg.get('file') or sg.get('error')}")
    for line in (result.get("abab") or {}).get("table") or []:
        print(f"  {line}")
    if result.get("error"):
        print(f"  error: {result['error']}")
    out = SERVE_DIR / "results" / f"{rid}.json"
    took = f" total_s={total:.0f}" if total is not None else ""
    print(f"DEV ask {'PASS' if result.get('ok') else 'FAIL'} {dev_serve.result_fields(result)}{took} result={out}")
    return 0 if result.get("ok") else 1


def cmd_ask(args: argparse.Namespace) -> int:
    """`dev.py ask`: queue one request for gpud (or `dev.py serve`) and wait for its answer; `--submit` returns at
    once with its id, `--wait ID` and `--result ID` collect it."""
    if args.pair_result:
        return _pair_answer(args.pair_result)
    if args.result:
        result = dev_serve.read_json(SERVE_DIR / "results" / f"{args.result}.json")
        if result is None:
            where = "queued" if (SERVE_DIR / "queue" / f"{args.result}.json").exists() else (
                "being served" if (SERVE_DIR / "queue" / f"{args.result}.taken").exists() else "unknown")
            print(f"DEV ask PENDING id={args.result} ({where})")
            return 2
        return _print_answer(result, args.result, None)
    if args.wait:
        began = time.monotonic()
        result = dev_serve.wait_result(SERVE_DIR, args.wait, args.timeout, out=lambda line: print(line, flush=True),
                                       withdraw=False)
        if result is None:
            print(f"DEV ask PENDING id={args.wait} (no answer in {args.timeout:.0f} s; still queued)")
            return 2
        return _print_answer(result, args.wait, time.monotonic() - began)
    script = args.script
    try:
        if args.teleport:
            script = dev_trainer.join_scripts(f"teleport={args.teleport}", script)
        if args.spot:
            text = dev_trainer.spots_file().read_text(encoding="utf-8") if dev_trainer.spots_file().is_file() else None
            script = dev_trainer.join_scripts(dev_trainer.spot_script(args.spot, text, at=0.0), script)
        fps_question = (args.measure > 0 and not args.no_measure) or args.abab or args.pair
        if fps_question and not args.no_pin:
            script = pin_scene(script)
        sets = parse_overrides(args.set)
        snap = args.snap or (not args.no_snap and not args.snaps)
        abab = None
        if args.abab:
            abab = dev_abab.parse_spec(args.abab, args.segments, args.segment_s)
            dev_abab.check_live(abab["name"], [dev_warm.apply_kinds(REPO_ROOT), dev_warm.apply_kinds(Path(args.train))])
        req = dev_serve.make_request(JOB or "main", script, sets, args.steady, snap,
                                     0.0 if args.no_measure else args.measure, args.timeout,
                                     settle=args.settle, priority=args.priority, unset=args.unset, snaps=args.snaps,
                                     grep=args.grep, session=_ask_session(args), abab=abab)
    except (ValueError, OSError) as exc:
        print(f"error: {exc}")
        print("DEV ask FAIL reason=request")
        return 1
    alive = dev_serve.server_alive(SERVE_DIR)
    if alive is None and not args.submit:
        print(f"error: no gpud (or `dev.py serve`) is alive ({SERVE_DIR / 'status.json'} not written in "
              f"{dev_serve.ALIVE_S:.0f} s): `--submit` queues it for later, or use bench/capture")
        print("DEV ask FAIL reason=no_server")
        return 1
    if req.get("abab") and alive is not None and "abab" not in (alive.get("features") or []):
        print(f"error: the running gpud (pid {alive.get('pid')}) predates --abab: it would serve this as one plain "
              "request. Ask the coordinator to deploy it, or judge with 4 requests (--set A, B, A, B).")
        print("DEV ask FAIL reason=no_abab")
        return 1
    if req.get("session") and (alive or {}).get("daemon") != "gpud" and not args.submit:
        print("error: a session request (--build/--save/--restart/--until/--seconds) needs gpud, not `dev.py serve`")
        print("DEV ask FAIL reason=no_gpud")
        return 1
    if getattr(args, "for_job", None):
        req["for"] = args.for_job
    full = dev_serve.queue_full(SERVE_DIR, req["job"], req.get("for"))
    if full:
        print(f"error: {full}")
        print("DEV ask FAIL reason=queue_full")
        return 1
    began = time.monotonic()
    try:
        if args.pair:
            return _ask_pair(args, req, alive)
        dev_serve.queue_request(SERVE_DIR, req)
    except dev_serve.UnsafeRequest as exc:
        print(f"error: {exc}")
        print("DEV ask FAIL reason=unsafe_value")
        return 1
    if args.submit:
        note = "" if alive else " (no gpud alive now: it waits in the queue)"
        print(f"DEV ask SUBMITTED id={req['id']}{note}")
        print(req["id"])
        return 0
    print(f"DEV ask: queued {req['id']}", flush=True)
    result = dev_serve.wait_result(SERVE_DIR, req["id"], args.timeout, out=lambda line: print(line, flush=True))
    total = time.monotonic() - began
    if result is None:
        print(f"DEV ask FAIL reason=no_answer id={req['id']} total_s={total:.0f}")
        return 1
    return _print_answer(result, req["id"], total)


# `bench --longrun`: the game's time cap is the window plus this much for the boot; the run ends
# sooner, once the window (and 10 s) of world frames is logged (`dev_longrun.WorldClock`).
LONGRUN_BOOT_S = 600


def report_run(log_path: Path, window_s: float) -> int:
    """`longrun.json`, `longrun.md` and (when the numbers allow it) `readme_section.md` beside the
    run's log; one DEV line. 0 when the README section could be written."""
    text = read_log_text(log_path)
    report = dev_longrun.build_report(text, parse_victory_log(text), window_s, str(log_path))
    paths = dev_longrun.write(report, log_path.parent)
    why = dev_longrun.refusals(report)
    fields = (
        f"measured_s={report['measured_s']:.1f} frames={report['frames']} avg_fps={report['avg_fps']} "
        f"low1_fps={report['low1_fps']} low01_fps={report['low01_fps']} p99_ms={report['p99_ms']} "
        f"over100={(report['hitches'] or {}).get('100')} boot_s={report['boot_s']} refused={report['refused']}"
    )
    readme = f"readme={paths[2]}" if len(paths) > 2 else f"readme=refused ({'; '.join(why)})"
    print(f"DEV report {'PASS' if not why else 'FAIL'} {fields} md={paths[1]} {readme}")
    return 0 if not why else 1


def cmd_report(args: argparse.Namespace) -> int:
    run = Path(args.run)
    log_path = run / "bench.log" if run.is_dir() else run
    if not log_path.is_file():
        print(f"DEV report FAIL no log at {log_path}")
        return 1
    return report_run(log_path, args.window)


PROFILE_SLACK_S = 30


def cmd_profile(args: argparse.Namespace) -> int:
    """A bench run with the game's sampling profiler on (`VICTORY_SAMPLE_PROFILE`) for a window,
    then the report (tools/dev_profile.py) of its hot functions per thread. `--report FILE` only
    names and reports a profile file already written."""
    if args.report:
        out, profile, namer = dev_profile.report_file(Path(args.report))
        print(f"DEV profile-report PASS samples={sum(s[3] for s in profile.samples)} report={out}")
        for line in dev_profile.summary_lines(profile, namer):
            print(f"DEV profile: {line}")
        return 0
    tag = args.tag or datetime.now(timezone.utc).strftime("%Y%m%d_%H%M%S")
    out_dir = DEV_DIR / f"profile_{re.sub(r'[^A-Za-z0-9_.-]+', '_', tag)}"
    out_dir.mkdir(parents=True, exist_ok=True)
    data = out_dir / "profile.txt"
    data.unlink(missing_ok=True)
    log_path = out_dir / "bench.log"
    args.seconds = args.seconds or int(args.start_s + args.window_s + PROFILE_SLACK_S)
    try:
        overrides = {
            **parse_overrides(args.override),
            "VICTORY_SAMPLE_PROFILE": f"{args.interval_ms:g}",
            "VICTORY_SAMPLE_PROFILE_START_S": f"{args.start_s:g}",
            "VICTORY_SAMPLE_PROFILE_SECONDS": f"{args.window_s:g}",
            "VICTORY_SAMPLE_PROFILE_OUT": str(data),
        }
        stats, _before, resets_after, _snaps = run_bench(args, overrides, log_path, out_dir / "snaps", "profile")
    except (FileNotFoundError, ValueError) as exc:
        print(f"DEV profile FAIL error={exc}")
        return 1
    if not data.exists():
        print(f"DEV profile FAIL {bench_fields(stats)} no profile written (window past the run's end?) log={log_path}")
        _print_hang_lines(log_path)
        return 1
    out, profile, namer = dev_profile.report_file(data)
    m = profile.meta
    ok = bench_ok(stats)
    print(
        f"{_dev_line('profile', ok, {})}{bench_fields(stats)} driver_resets={_count(resets_after)} "
        f"samples={sum(s[3] for s in profile.samples)} threads={len(profile.threads)} "
        f"suspended_us={m.get('suspended_us_mean', 0):.1f} stuck={int(m.get('stuck', 0))} report={out}"
    )
    for line in dev_profile.summary_lines(profile, namer):
        print(f"DEV profile: {line}")
    _print_hang_lines(log_path)
    return 0 if ok else 1


def _count(value: int | None) -> str:
    return "?" if value is None else str(value)


@contextlib.contextmanager
def _quiet(args: argparse.Namespace, what: str) -> Iterator[None]:
    """`--quiet`: hold every build slot for the run so no build competes with the game.
    Otherwise: hold the slots free right now without waiting (writers keep at least one), and run
    the builds already going at idle priority, until the run ends."""
    quiet = getattr(args, "quiet", False)
    tag = f"{JOB or 'main'}:{'quiet' if quiet else 'run'}-{what}"
    dev_throttle.resume_stale_builds(LOCKS_DIR, check_gpu_lock=False, out=lambda line: print(line, flush=True))
    if dev_throttle.split_ccd() and not quiet:
        # Opt-in (ANYXBOXX_SPLIT_CCD=1): the game on the V-cache CCD, builds and tools on the other at their own
        # priority, even with builds free: writers keep building, on cores the game does not use.
        vcache, others = dev_throttle.ccd_cpus()
        with dev_throttle.game_on_vcache(cpus=vcache) as mine, \
                dev_throttle.builds_aside(cpus=others, lower=False) as aside:
            print(f"DEV {what}: split CCDs: the game on CPUs {mine[0]}-{mine[-1]}, {aside} builds/tools on "
                  f"{others[0]}-{others[-1]}", flush=True)
            yield
        return
    if builds_free():
        print(f"DEV {what}: builds free: builds and tests left running beside the game", flush=True)
        yield
        return
    if quiet:
        # Take the free slots at once (none left to writers) and suspend running builds and worktree
        # tools for the run: no wait for the machine's builds to finish, none competing with the game.
        with dev_throttle.free_build_slots(LOCKS_DIR, tag, leave=0) as held, \
                dev_throttle.builds_suspended(state_file=LOCKS_DIR / dev_throttle.SUSPENDED_STATE) as paused:
            print(f"DEV {what}: quiet: holding {len(held)} of {dev_throttle.build_slots()} build slots, "
                  f"{paused} build/tool processes suspended for the run", flush=True)
            yield
        return
    if bug_phase():
        print(f"DEV {what}: bug phase: builds and tests left running beside the game", flush=True)
        yield
        return
    # Worktree test programs are suspended for loud runs too: about 29 victory_shader tests beside a
    # launch failed its D3D12 device (0x8007000E). Builds go on at idle priority.
    with dev_throttle.free_build_slots(LOCKS_DIR, tag) as held, dev_throttle.builds_idle() as idled, \
            dev_throttle.builds_aside() as aside, \
            dev_throttle.builds_suspended(builds=False, state_file=LOCKS_DIR / dev_throttle.SUSPENDED_STATE) as paused:
        print(
            f"DEV {what}: holding {len(held)} of {dev_throttle.build_slots()} build slots for the run; "
            f"{idled} build processes at idle priority, {aside} builds/tests moved to CPUs 16-31, "
            f"{paused} worktree test/tool processes suspended for the run",
            flush=True,
        )
        yield


def _print_driver_warning(before: int | None, after: int | None) -> None:
    line = dev_driver.warning(before, after)
    if line:
        print(line)


def _print_hang_lines(log_path: Path) -> None:
    """The run's device-removed report and hang watch lines (`dev_greps.hang_lines`), if any."""
    for line in dev_greps.hang_lines(read_log_text(log_path)):
        print(f"DEV hang: {line}")


def fresh_cap_dir(cap_dir: Path) -> None:
    """`cap_<tag>/`, emptied of an earlier run's PNGs, so `frames=` counts only this run's (#506)."""
    cap_dir.mkdir(parents=True, exist_ok=True)
    for old in cap_dir.glob("*.png"):
        old.unlink()


def cmd_capture(args: argparse.Namespace) -> int:
    tag = args.tag or datetime.now(timezone.utc).strftime("%Y%m%d_%H%M%S")
    safe_tag = re.sub(r"[^A-Za-z0-9_.-]+", "_", tag)
    cap_dir = DEV_DIR / f"cap_{safe_tag}"
    log_path = DEV_DIR / f"capture_{safe_tag}.log"
    fresh_cap_dir(cap_dir)
    try:
        game_dir = resolve_game_dir(args.game_dir)
        skip_build = should_skip_build(args, diag=True, profile="release")
        refuse_intro_in_bug_phase(args)
        user_overrides = apply_fast_boot(args, parse_overrides(args.override))
        title_args = parse_title_args(args.title_args)
        if args.save:
            resolve_save_dir(args.save)
        if args.until:
            args.monitor = dev_until.Until(dev_until.parse_spec(args.until), user_overrides.get(dev_trainer.VAR))
    except (FileNotFoundError, ValueError) as exc:
        log_path.write_text(f"error: {exc}\n", encoding="utf-8")
        print(f"DEV capture FAIL boot_s=0.0 settled_s=0.0 frames=0 refused=0 dir={cap_dir}")
        return 1

    overrides = {
        "VICTORY_CAPTURE": str(cap_dir),
        "VICTORY_CAPTURE_WORLD": "1",
    }
    menu_dir = cap_dir / "menu"
    if MENU_SELFTEST in user_overrides:
        overrides = apply_snaps({**overrides, **user_overrides}, 0.0, menu_dir)
    overrides = apply_reports({**overrides, **user_overrides}, cap_dir)
    overrides.update(user_overrides)
    overrides, mute = apply_mute_default(overrides, args.unmute)
    with isolated_save_data_dir(args.save, f"capture_{safe_tag}") as data_dir:
        cmd = build_launcher_command(
            game_dir=game_dir,
            diag=True,
            overrides=overrides,
            mute=mute,
            skip_intro=args.skip_intro,
            data_dir=data_dir,
            title_args=title_args,
            skip_build=skip_build,
        )
        try:
            with acquire_gpu_lock(f"capture:{safe_tag}"), _room("capture"), _quiet(args, "capture"):
                resets_before = dev_driver.resets_since_boot()
                monitor = getattr(args, "monitor", None) if args.until else None
                end = run_timed_victory(cmd, log_path, args.seconds, *([monitor] if monitor is not None else []))
                resets_after = dev_driver.resets_since_boot()
        except RoomRefused as exc:
            log_path.write_text(f"error: {exc}\n", encoding="utf-8")
            print(f"error: {exc}")
            print(f"DEV capture FAIL boot_s=0.0 settled_s=0.0 frames=0 refused=0 dir={cap_dir} reason=ram_short")
            return 1

    until = until_field(args, log_path, "capture")
    text = read_log_text(log_path)
    stats = apply_death(parse_victory_log(text), end, text)
    _print_commit_min("capture", stats)
    frames = len(list(cap_dir.glob("*.png")))
    ok = frames > 0 and not bool(stats["device_removed"]) and stats.get("died_why") is None
    status = "PASS" if ok else "FAIL"
    print(
        f"DEV capture {status} boot_s={float(stats['boot_s']):.1f} "
        f"settled_s={float(stats['settled_s']):.1f} frames={frames} refused={int(stats['refused'])} refused_ahead={int(stats['refused_ahead'])} "
        f"driver_resets={_count(resets_after)}{menu_pngs_field(user_overrides, menu_dir)}{reports_field(user_overrides, cap_dir)}{until} dir={cap_dir}{died_field(stats)}"
    )
    _print_driver_warning(resets_before, resets_after)
    _print_hang_lines(log_path)
    return 0 if ok else 1


def train_compare(plan: dev_train.Plan, done: dict[int, dict[str, object]], train_dir: Path, a: str, b: str) -> int:
    """Side-by-side PNGs of two runs' snaps: each of run A's (left) with run B's nearest in time."""
    try:
        sa, sb = dev_train.find_run(plan, done, a), dev_train.find_run(plan, done, b)
    except dev_train.PlanError as exc:
        print(f"error: {exc}")
        print("DEV train-compare FAIL reason=run")
        return 1
    ida, idb = (dev_train.run_id(s, str(done[s]["set"])) for s in (sa, sb))
    pairs = dev_train.pair_snaps(
        dev_train.snaps(train_dir / f"{ida}_snaps"), dev_train.snaps(train_dir / f"{idb}_snaps")
    )
    out_dir = train_dir / f"compare_{ida}_vs_{idb}"
    out_dir.mkdir(parents=True, exist_ok=True)
    for old in out_dir.glob("cmp-*.png"):
        old.unlink()
    for t, left, u, right in pairs:
        image = dev_png.side_by_side(dev_png.read_png(left), dev_png.read_png(right))
        dev_png.write_png(out_dir / f"cmp-{t:04d}s-{u:04d}s.png", image)
    ok = bool(pairs)
    print(f"DEV train-compare {'PASS' if ok else 'FAIL'} left={ida} right={idb} pairs={len(pairs)} dir={out_dir}")
    return 0 if ok else 1


def train_greps_from(plan_path: Path, plan: dev_train.Plan, sources: list[str]) -> int:
    """Adds the log-line phrases of writers' ready.md batch items to the plan's [greps]."""
    found = []
    if sources == ["all"]:
        sources = [str(p) for p in sorted(COORD_DIR.glob("*/ready.md"))]
    for source in sources:
        path = Path(source)
        if not path.is_file():
            print(f"error: no file {path}")
            print("DEV train-greps FAIL reason=source")
            return 1
        found += dev_greps.extract(read_log_text(path), path.parent.name or path.stem)
    added, skipped = dev_greps.merge_found({n: p.pattern for n, p in plan.greps.items()}, found)
    dev_greps.add_to_plan(plan_path, added)
    for f in added:
        print(f"{f.name} = {f.regex}  # {f.note}")
    dev_train.load_plan(plan_path)
    print(f"DEV train-greps PASS added={len(added)} skipped={skipped} plan={plan_path}")
    return 0


def train_visual(plan: dev_train.Plan, done: dict[int, dict[str, object]], train_dir: Path, which: list[str]) -> int:
    """Visual hints: ON snaps against OFF snaps, above the OFF-vs-OFF noise floor."""
    if len(which) not in (0, 2):
        print("error: --visual takes no runs (every ON run against the baseline) or two (A B)")
        print("DEV train-visual FAIL reason=args")
        return 1
    try:
        lines, summary = dev_visual.visual(plan, done, train_dir, which)
    except dev_train.PlanError as exc:
        print(f"error: {exc}")
        print("DEV train-visual FAIL reason=run")
        return 1
    print("\n".join(lines))
    ok = summary["pairs"] > 0
    print(
        f"DEV train-visual {'PASS' if ok else 'FAIL'} pairs={summary['pairs']} flagged={summary['flagged']} "
        f"off_off_pairs={summary['floor']['off_off_pairs']} dir={train_dir / 'visual'} (hint, not a verdict)"
    )
    return 0 if ok else 1


def train_region(done: dict[int, dict[str, object]], train_dir: Path, spec: list[str], times: list[float] | None) -> int:
    """Mean colour of a reference PNG's rectangle in every run's snap nearest each time."""
    try:
        if not times:
            raise ValueError("--region needs --at T [T ...] (seconds since the run's first present)")
        box = tuple(int(v) for v in spec[1:])
        lines, measured = dev_visual.region(done, train_dir, Path(spec[0]), box, times)
    except (OSError, ValueError) as exc:
        print(f"error: {exc}")
        print("DEV train-region FAIL reason=args")
        return 1
    print("\n".join(lines))
    ok = measured > 0
    print(f"DEV train-region {'PASS' if ok else 'FAIL'} measured={measured} dir={train_dir / 'visual'} (hint, not a verdict)")
    return 0 if ok else 1


def train_scans(plan: dev_train.Plan, done: dict[int, dict[str, object]], train_dir: Path) -> dict[int, dev_greps.LogScan]:
    return {
        step: dev_greps.scan_log(read_log_text(log), plan.greps)
        for step, rec in done.items()
        if (log := train_dir / f"{dev_train.run_id(step, str(rec['set']))}.log").exists()
    }


def train_lives(plan: dev_train.Plan, done: dict[int, dict[str, object]], train_dir: Path) -> dict[int, dict[str, object]]:
    """Every live run's segments and per-set figures, read again from its log."""
    out = {}
    for step, rec in done.items():
        arm = plan.live.get(str(rec["set"]))
        log = train_dir / f"{dev_train.run_id(step, str(rec['set']))}.log"
        if arm is not None and log.exists():
            out[step] = dev_live.analyse(arm, read_log_text(log))
    return out


def window_from_logs(done: dict[int, dict[str, object]], train_dir: Path) -> None:
    """Runs recorded before the window figures existed get them from their logs (in memory only)."""
    for step, rec in done.items():
        stats = rec.get("stats")
        if not isinstance(stats, dict) or "fw_window" in stats:
            continue
        log = train_dir / f"{dev_train.run_id(step, str(rec['set']))}.log"
        if log.exists():
            stats.update(dev_window.from_text(read_log_text(log)))


def write_verdict(
    plan: dev_train.Plan, done: dict[int, dict[str, object]], train_dir: Path
) -> tuple[str, list[dict[str, object]], list[str]]:
    """verdict.md and verdict.json: (text, rows, floor sources)."""
    scans = train_scans(plan, done, train_dir)
    base = dev_greps.baseline_warns([scans[s] for s in sorted(scans) if done[s]["set"] == plan.baseline])
    flagged: dict[str, list[str]] = {}
    for s, scan in sorted(scans.items()):
        found = dev_greps.flags(scan, base, done[s]["set"] == plan.baseline)
        if found:
            rid = dev_train.run_id(s, str(done[s]["set"]))
            flagged.setdefault(str(done[s]["set"]), []).append(f"{rid}: " + "; ".join(f.split(':')[0] for f in found))
    window_from_logs(done, train_dir)
    noisy = dev_verdict.noisy_runs(done)
    rows, floor, sources = dev_verdict.set_verdicts(plan.sets, plan.baseline, done, flagged, noisy)
    lives = sorted(train_lives(plan, done, train_dir).items())
    rows += [dev_verdict.live_verdict(r) for _, r in lives]
    rows += dev_verdict.pooled_live_rows([(str(done[s]["set"]), r) for s, r in lives])
    rows += dev_mlrun.verdict_rows(dev_mlrun.analyses(plan, done, train_dir, read_log_text))
    notes = dev_verdict.gpu_cost_warning(plan.sets, plan.order)
    notes += [f"Left out as noisy: {dev_train.run_id(s, str(done[s]['set']))}: {why}" for s, why in sorted(noisy.items())]
    text = "\n".join(dev_verdict.verdict_lines(rows, floor, sources, plan.name, plan.baseline, notes)) + "\n"
    train_dir.mkdir(parents=True, exist_ok=True)
    (train_dir / "verdict.md").write_text(text, encoding="utf-8")
    (train_dir / "verdict.json").write_text(json.dumps({"floor": floor, "rows": rows}, indent=2), encoding="utf-8")
    return text, rows, sources


def train_verdict(plan: dev_train.Plan, done: dict[int, dict[str, object]], train_dir: Path) -> int:
    text, rows, sources = write_verdict(plan, done, train_dir)
    print(text, end="")
    counts = {v: sum(1 for r in rows if r["verdict"] == v) for v in ("KEEP", "DROP", "INCONCLUSIVE", "INVALID")}
    print(f"DEV train-verdict PASS rows={len(rows)} keep={counts['KEEP']} drop={counts['DROP']} "
          f"inconclusive={counts['INCONCLUSIVE']} invalid={counts['INVALID']} floors={'repeats' if sources else 'defaults'} "
          f"verdict={train_dir / 'verdict.md'} (suggestions)")
    return 0


def run_prewarm(
    game_dir: Path, overrides: dict[str, str], mute: bool, pipelines: bool, jobs: int, log_path: Path,
    profile: str = "release",
) -> tuple[bool, dict[str, int]]:
    """One prewarm in this process (no build slot: it runs inside a train call's gpu lock window)."""
    skip_build = dev_warm.victory_exe(REPO_ROOT, diag=False, profile=profile).is_file()
    cmd = prewarm_command(game_dir, overrides, mute, False, pipelines, jobs, profile=profile, skip_build=skip_build)
    with acquire_gpu_lock("prewarm") if pipelines else contextlib.nullcontext():
        ok, outputs = run_logged_steps([("prewarm", cmd, REPO_ROOT)], log_path)
    text = outputs.get("prewarm", "")
    counts = dev_prewarm.parse_summary(text)
    ok = ok and counts["shaders"] > 0 and (counts["recipes"] > 0 if pipelines else not dev_prewarm.device_made(text))
    return ok, counts


def train_warm(plan: dev_train.Plan, name: str, game_dir_arg: str | None, train_dir: Path) -> tuple[bool, str]:
    """Makes a step's shader variant warm as the plan's `prewarm` says, unless a stamp says it is.
    Raises FileNotFoundError for a missing game folder."""
    if plan.prewarm == "none":
        return True, "off"
    overrides, mute = apply_mute_default(dev_train.step_overrides(plan, name), plan.unmute)
    pipelines = plan.prewarm == "pipelines"
    profile = dev_train.step_profile(plan, name)
    if is_warm(overrides, pipelines, profile=profile):
        return True, "warm"
    game_dir = resolve_game_dir(game_dir_arg)
    print(f"DEV train: prewarm ({plan.prewarm}) of {name}", flush=True)
    ok, counts = run_prewarm(game_dir, overrides, mute, pipelines, 0, train_dir / f"prewarm_{name}.log", profile)
    if not ok:
        return False, "failed"
    dev_warm.write_stamp(warm_dir(), warm_signature(overrides, profile=profile), pipelines, counts, overrides, "train")
    return True, f"made:{counts['translated']}"


AHEAD_TIMEOUT_S = 1800.0


def start_ahead(plan: dev_train.Plan, name: str, game_dir: Path, train_dir: Path) -> tuple | None:
    """Translates `name`'s shader variant (translation only: no device, no gpu lock, no build slot) at idle priority
    while this arm runs, into the cache that arm will use. None when it is already stamped warm."""
    overrides, mute = apply_mute_default(dev_train.step_overrides(plan, name), plan.unmute)
    profile = dev_train.step_profile(plan, name)
    if is_warm(overrides, False, profile=profile):
        return None
    skip_build = dev_warm.victory_exe(REPO_ROOT, diag=False, profile=profile).is_file()
    cmd = prewarm_command(game_dir, overrides, mute, False, False, plan.ahead_jobs, profile=profile, skip_build=skip_build)
    log = train_dir / f"ahead_{name}.log"
    flags = subprocess.IDLE_PRIORITY_CLASS | subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
    with log.open("wb") as out:
        proc = subprocess.Popen(cmd, cwd=str(REPO_ROOT), stdout=out, stderr=subprocess.STDOUT, creationflags=flags)
    print(f"DEV train: translating {name}'s shaders ahead at idle priority ({plan.ahead_jobs} jobs) log={log}", flush=True)
    return name, proc, log, overrides, time.monotonic(), profile


def finish_ahead(ahead: tuple, kill: bool = False) -> dict[str, object]:
    """Waits for the prewarm ahead (it must end inside this call: Drift ends what a command started) and stamps it."""
    name, proc, log, overrides, t0, profile = ahead
    if kill:
        kill_process_tree(proc.pid)
    elif proc.poll() is None:
        print(f"DEV train: waiting for the prewarm ahead of {name}", flush=True)
    try:
        proc.wait(timeout=AHEAD_TIMEOUT_S)
    except subprocess.TimeoutExpired:
        kill_process_tree(proc.pid)
        proc.wait(timeout=10)
    text = read_log_text(log)
    counts = dev_prewarm.parse_summary(text)
    ok = proc.returncode == 0 and counts["shaders"] > 0 and not dev_prewarm.device_made(text)
    if ok:
        dev_warm.write_stamp(warm_dir(), warm_signature(overrides, profile=profile), False, counts, overrides, "ahead")
    return {"set": name, "ok": ok, "translated": counts["translated"], "hits": counts["hits"],
            "secs": round(time.monotonic() - t0, 1), "log": str(log)}


def train_warm_only(plan: dev_train.Plan, done: dict[int, dict[str, object]], train_dir: Path, args: argparse.Namespace) -> int:
    """`--warm [next|N|SET]`: the prewarm check `--run` makes, alone."""
    try:
        step, name = dev_train.pick(plan, done, args.warm)
        train_dir.mkdir(parents=True, exist_ok=True)
        ok, status = train_warm(plan, name, args.game_dir, train_dir)
    except (dev_train.PlanError, FileNotFoundError) as exc:
        print(f"error: {exc}")
        print("DEV train-warm FAIL reason=run")
        return 1
    print(f"DEV train-warm {'PASS' if ok else 'FAIL'} run={dev_train.run_id(step, name)} prewarm={status}")
    return 0 if ok else 1


def _live_line(rid: str, result: dict[str, object]) -> str:
    sets, delta = result["sets"], result["delta"]
    parts = [f"{label}={result['a' if label == 'A' else 'b']} fps={sets[label]['fps']:.1f} prep={sets[label]['prep_ms']:.1f}"
             for label in ("A", "B") if label in sets]
    if delta:
        parts.append(f"delta_fps={delta['fps']:+.1f} delta_p99={delta['p99_ms']:+.1f}")
    parts.append(f"noisy={','.join(result['noisy']) or '-'} problems={len(result['problems'])}")
    return f"DEV train-live run={rid} " + " ".join(parts)


def cmd_train(args: argparse.Namespace) -> int:
    """One run of a batch plan (`--run`, with its prewarm), or the report across its runs (`--report`, `--list`,
    `--verdict`)."""
    try:
        plan = dev_train.load_plan(Path(args.plan), dev_warm.apply_kinds(REPO_ROOT))
    except (OSError, dev_train.PlanError) as exc:
        print(f"error: {exc}")
        print("DEV train FAIL reason=plan")
        return 1
    train_dir = DEV_DIR / f"train_{plan.name}"
    done = dev_train.load_results(train_dir)
    for warning in dev_verdict.gpu_cost_warning(plan.sets, plan.order):
        print(warning)
    if args.list:
        print(dev_train.listing(plan, done), end="")
        print(dev_train.totals(plan, done))
        pending = dev_train.pending_steps(plan, done)
        print(f"--all: {len(pending)} arms pending; hold the Drift gpu lock with "
              f"ttl_minutes>={dev_train.all_ttl_minutes(plan, pending)} for the whole call")
        print(f"DEV train-list PASS runs={len(done)} next={dev_train.next_pending(plan, done)} dir={train_dir}")
        return 0
    if args.compare:
        return train_compare(plan, done, train_dir, *args.compare)
    if args.greps_from:
        return train_greps_from(Path(args.plan), plan, args.greps_from)
    if args.visual is not None:
        return train_visual(plan, done, train_dir, args.visual)
    if args.region:
        return train_region(done, train_dir, args.region, args.at)
    if args.verdict:
        return train_verdict(plan, done, train_dir)
    if args.warm:
        return train_warm_only(plan, done, train_dir, args)
    if args.report:
        text = write_report(plan, done, train_dir)
        print(text, end="")
        print(f"DEV train-report PASS runs={len(done)} next={dev_train.next_pending(plan, done)} "
              f"report={train_dir / 'report.md'}")
        return 0
    if args.autovis:
        return train_autovis(plan, done, train_dir)
    if args.all:
        return train_all(plan, done, train_dir, args)
    if args.quick:
        return train_quick(plan, done, train_dir, args)
    try:
        step, name = dev_train.pick(plan, done, args.run)
    except dev_train.PlanError as exc:
        print(f"error: {exc}")
        print("DEV train FAIL reason=run")
        return 1
    rid = dev_train.run_id(step, name)
    record, why = train_arm(plan, done, train_dir, step, name, args)
    if record is None:
        log = f" log={train_dir / f'prewarm_{name}.log'}" if why == "prewarm" else ""
        print(f"DEV train FAIL run={rid} reason={why}{log}")
        return 1
    if record.get("skipped"):
        print(f"DEV train PASS run={rid} skipped=\"{record['skipped']}\" next={dev_train.next_pending(plan, done)}")
        return 0
    ok = bool(record["ok"])
    stats, after = record["stats"], record["resets_after"]
    nxt_id = dev_train.next_pending(plan, done)
    nxt_after = dev_train.next_after(plan, done, 0)
    ttl = f" next_ttl_min={dev_train.ttl_minutes(plan, nxt_after[1])}" if nxt_after else ""
    ahead_info = record["ahead"]
    ahead_field = f"{ahead_info['set']}:{ahead_info['translated'] if ahead_info['ok'] else 'failed'}" if ahead_info else "none"
    print(
        f"{_dev_line('train', ok, {'run': rid})} {bench_fields(stats)}{dev_window.fields(stats)} driver_resets={_count(after)} "
        f"snaps={record['snaps']} next={nxt_id}{ttl} prewarm={record['prewarm']} ahead={ahead_field} "
        f"ended={record['ended']['how']}:{record['ended'].get('at_s', record['seconds'])}s"
        f"{' reason=' + str(record['ended']['why']) if record['ended']['how'] == 'died' else ''} log={record['log']}"
    )
    if "live" in record:
        print(_live_line(rid, record["live"]))
    if "multilive" in record:
        print("\n".join(dev_mlrun.run_lines(rid, record["multilive"])))
    _print_driver_warning(record["resets_before"], after)
    _print_hang_lines(Path(str(record["log"])))
    return 0 if ok else 1


def write_report(plan: dev_train.Plan, done: dict[int, dict[str, object]], train_dir: Path) -> str:
    """report.md and report.json (with the `--visual` hints when they ran); returns the text."""
    text, figures = dev_train.report(
        plan, done, train_scans(plan, done, train_dir), train_lives(plan, done, train_dir),
        dev_mlrun.analyses(plan, done, train_dir, read_log_text),
    )
    multivis = dev_mlrun.cached_visual_lines(done, train_dir)
    if multivis:
        text += "\n## Multilive visuals (per arm)\n\n" + "\n".join(f"- {ln}" for ln in multivis) + "\n"
    visual = dev_visual.report_section(train_dir)
    if visual:
        text += "\n".join(visual) + "\n"
    train_dir.mkdir(parents=True, exist_ok=True)
    (train_dir / "report.md").write_text(text, encoding="utf-8")
    (train_dir / "report.json").write_text(json.dumps(figures, indent=2), encoding="utf-8")
    return text


def append_log_line(path: Path, line: str) -> None:
    """Appends a line to a run's log in its own encoding (UTF-16 after a byte order mark, else UTF-8)."""
    head = path.read_bytes()[:2] if path.exists() else b""
    encoding = "utf-16-le" if head == b"\xff\xfe" else "utf-16-be" if head == b"\xfe\xff" else "utf-8"
    with path.open("ab") as fh:
        fh.write(f"{line}\n".encode(encoding))


def train_arm(
    plan: dev_train.Plan, done: dict[int, dict[str, object]], train_dir: Path, step: int, name: str,
    args: argparse.Namespace, ahead_next: bool = True,
) -> tuple[dict[str, object] | None, str]:
    """One arm: its prewarm, the prewarm ahead of the next pending arm, the run (early stop and the fatal watch of
    `dev_early`), and its record saved into `done` and `train_dir`. (record, "") or (None, "prewarm"|"setup")."""
    rid = dev_train.run_id(step, name)
    train_dir.mkdir(parents=True, exist_ok=True)
    log_path = train_dir / f"{rid}.log"
    overrides = dev_train.step_overrides(plan, name)
    arm = plan.live.get(name)
    if arm is not None:
        schedule = train_dir / f"{rid}.schedule.txt"
        schedule.write_text(dev_live.schedule_text(arm), encoding="utf-8")
        overrides["VICTORY_SETTINGS_SCHEDULE"] = str(schedule)
    seconds = getattr(args, "seconds", None) or dev_train.step_seconds(plan, name, done, step)
    ml_active, ml_info = dev_mlrun.prepare(plan, done, train_dir, step, name) if name in plan.multilive else ([], None)
    if ml_info is not None:
        if not ml_active:
            done[step] = dev_mlrun.skipped_record(step, name, ml_info, parse_victory_log(""))
            dev_train.save_result(train_dir, step, done[step])
            return done[step], ""
        overrides["VICTORY_SETTINGS_SCHEDULE"] = str(train_dir / f"{rid}.schedule.txt")
    quiet = args.quiet if args.quiet is not None else dev_train.step_quiet(plan, name)
    monitor = dev_early.Monitor(
        early=dev_train.step_early_stop(plan, name, quiet), min_s=plan.min_seconds, steady_s=plan.steady_seconds,
    )
    until_spec = dev_train.step_until(plan, name, getattr(args, "until", None))
    if until_spec:
        try:
            until = dev_until.Until(dev_until.parse_spec(until_spec), overrides.get(dev_trainer.VAR))
        except dev_until.UntilError as exc:
            print(f"error: {exc}")
            return None, "setup"
        monitor = dev_until.Either(monitor, until)
    bench_args = argparse.Namespace(
        game_dir=args.game_dir, fast_boot=plan.fast_boot, save=plan.save, skip_intro=False, title_args=[],
        unmute=plan.unmute, diag=False, seconds=seconds, quiet=quiet, snap_every=dev_train.step_snap_every(plan, name),
        monitor=monitor,
        profile=dev_train.step_profile(plan, name), build=getattr(args, "build", None),
    )
    ahead = None
    t0 = time.monotonic()
    try:
        warm_ok, warm = train_warm(plan, name, args.game_dir, train_dir)
        if not warm_ok:
            return None, "prewarm"
        nxt = dev_train.next_after(plan, done, step) if ahead_next else None
        # Not during a quiet run: those are the final before/after numbers and must have the machine to themselves.
        if plan.prewarm_ahead and plan.prewarm != "none" and not quiet and nxt is not None:
            ahead = start_ahead(plan, nxt[1], resolve_game_dir(args.game_dir), train_dir)
        stats, before, after, snaps = run_bench(bench_args, overrides, log_path, train_dir / f"{rid}_snaps", what="train")
    except (FileNotFoundError, ValueError) as exc:
        if ahead is not None:
            finish_ahead(ahead, kill=True)
        print(f"error: {exc}")
        return None, "setup"
    except BaseException:
        if ahead is not None:
            finish_ahead(ahead, kill=True)
        raise
    ahead_info = finish_ahead(ahead) if ahead is not None else None
    ended = monitor.ended or {"how": "time"}
    if stats.get("died_why") is not None:
        ended = {"how": "died", "at_s": stats["died_s"], "why": stats["died_why"]}
    if monitor.ended:
        line = monitor.summary()
        append_log_line(log_path, f"dev.py train: {line}")
        print(f"DEV train: {rid}: {line}", flush=True)
    text = read_log_text(log_path)
    done[step] = {
        "step": step, "set": name, "kind": "live" if arm is not None else "multilive" if ml_info else "set",
        "overrides": overrides, "profile": bench_args.profile,
        "ok": bench_ok(stats), "stats": stats, "resets_before": before, "resets_after": after, "snaps": snaps,
        "log": str(log_path), "quiet": quiet, "prewarm": warm, "ahead": ahead_info, "seconds": seconds,
        "ended": ended, "fatal": dev_greps.scan_log(text, {}).fatal, "wall_s": round(time.monotonic() - t0, 1),
        "finished": datetime.now(UTC).isoformat(timespec="seconds"),
    }
    if arm is not None:
        done[step]["live"] = dev_live.analyse(arm, text)
    if ml_info is not None:
        halt = dev_mlrun.stopped(done[step], dev_runner.stop_reason(done[step]))
        done[step]["multilive"] = {**dev_multilive.analyse(plan.multilive[name], ml_active, text, halt), **ml_info}
    dev_train.save_result(train_dir, step, done[step])
    return done[step], ""


def train_autovis(plan: dev_train.Plan, done: dict[int, dict[str, object]], train_dir: Path) -> int:
    """`--autovis`: the automatic visual diff of every run with snaps against its baseline run."""
    missing = dev_autovis.missing()
    if missing:
        print(f"DEV train-autovis FAIL reason=deps ({missing})")
        return 1
    summary = dev_autovis.update(plan, done, train_dir)
    for line in dev_autovis.summary_lines(summary):
        print(line)
    for line in dev_mlrun.visuals(done, train_dir, dev_mlrun.analyses(plan, done, train_dir, read_log_text)):
        print(line)
    print(f"DEV train-autovis PASS pairs={len(summary['pairs'])} flagged={summary['flagged']} "
          f"black={len(summary['black'])} visual={train_dir / 'autovis' / 'visual.json'}")
    return 0


def train_all(plan: dev_train.Plan, done: dict[int, dict[str, object]], train_dir: Path, args: argparse.Namespace) -> int:
    """`--all`: every pending arm back to back (`dev_runner.run_all`), the report, verdict and visual diff after
    each."""
    pending = dev_train.pending_steps(plan, done)
    train_dir.mkdir(parents=True, exist_ok=True)

    def run_arm(step: int, name: str) -> dict[str, object] | None:
        record, why = train_arm(plan, done, train_dir, step, name, args)
        if record is None and why == "prewarm":
            record = {"step": step, "set": name, "kind": "set", "ok": False, "stats": parse_victory_log(""),
                      "prewarm_failed": True, "snaps": 0, "resets_before": None, "resets_after": None}
            done[step] = record
            dev_train.save_result(train_dir, step, record)
        return record

    def after_arm(step: int) -> str:
        write_report(plan, done, train_dir)
        write_verdict(plan, done, train_dir)
        if dev_autovis.missing():
            return "visual=skipped"
        try:
            summary = dev_autovis.update(plan, done, train_dir)
        except (OSError, ValueError) as exc:
            return f"visual=error({exc})"
        rid = dev_train.run_id(step, str(done[step]["set"]))
        flagged, black = dev_autovis.arm_entries(summary, rid)
        if done[step].get("kind") == "multilive":
            for line in dev_mlrun.visuals({step: done[step]}, train_dir, {
                    s: v for s, v in dev_mlrun.analyses(plan, done, train_dir, read_log_text).items() if s == step}):
                print(f"DEV train-multivis {line}", flush=True)
        return f"visual_flagged={len(flagged)} black={len(black)}"

    return dev_runner.run_all(
        plan, done, train_dir, pending, run_arm, after_arm, args.max_minutes, read_log_text,
    )


def train_quick(plan: dev_train.Plan, done: dict[int, dict[str, object]], train_dir: Path, args: argparse.Namespace) -> int:
    """`--quick SET`: one run of a set into `<train dir>/quick/` (not a step of the plan), then `look` against the
    plan's last baseline run."""
    name = args.quick
    if name not in plan.sets:
        print(f"error: no set '{name}' (sets: {', '.join(plan.sets)})")
        print("DEV train-quick FAIL reason=run")
        return 1
    quick_dir = train_dir / "quick"
    qdone = dev_train.load_results(quick_dir)
    step = max(qdone, default=0) + 1
    record, why = train_arm(plan, qdone, quick_dir, step, name, args, ahead_next=False)
    if record is None:
        print(f"DEV train-quick FAIL run=quick/{dev_train.run_id(step, name)} reason={why}")
        return 1
    rid = dev_train.run_id(step, name)
    visual = None
    base = dev_look.last_baseline(plan, done)
    if base is not None and not dev_autovis.missing():
        base_rid = dev_train.run_id(base, str(done[base]["set"]))
        visual = dev_autovis.compare_runs(
            f"quick_{rid}", quick_dir / f"{rid}_snaps", base_rid, train_dir / f"{base_rid}_snaps", quick_dir / "autovis",
        )
    lines = dev_look.look(plan, done, train_dir, record, f"quick/{rid}", read_log_text, visual=visual, base_step=base)
    print("\n".join(lines))
    print(f"{_dev_line('train-quick', bool(record['ok']), {'run': f'quick/{rid}'})} log={record['log']}")
    return 0 if record["ok"] else 1


def cmd_live_console(args: argparse.Namespace) -> int:
    """`live "<cmd>"`: one line of the game's live console (hotswap #457, `tools/dev_console.py`)."""
    try:
        ok, lines = dev_console.ask(SERVE_DIR, args.cmd, args.write, args.timeout)
    except (ValueError, OSError) as exc:
        ok, lines = False, [str(exc)]
    for line in lines:
        print(line)
    print(_dev_line("live", ok, {}))
    return 0 if ok else 1


def cmd_look(args: argparse.Namespace) -> int:
    """`look PLAN ARM`: one screen of an arm against the baseline (numbers, greps, visual sheets, verdict)."""
    try:
        plan = dev_train.load_plan(Path(args.plan), dev_warm.apply_kinds(REPO_ROOT))
        train_dir = DEV_DIR / f"train_{plan.name}"
        done = dev_train.load_results(train_dir)
        step = dev_train.find_run(plan, done, args.arm)
    except (OSError, dev_train.PlanError) as exc:
        print(f"error: {exc}")
        print("DEV look FAIL reason=run")
        return 1
    rid = dev_train.run_id(step, str(done[step]["set"]))
    print("\n".join(dev_look.look(plan, done, train_dir, done[step], rid, read_log_text)))
    print(f"{_dev_line('look', True, {'run': rid})} dir={train_dir}")
    return 0


def warm_dir() -> Path:
    return DEV_DIR / "warm"


def warm_signature(overrides: dict[str, str], diag: bool = False, profile: str = "release") -> str:
    """The stamp signature of a prewarm with these launch overrides (mute applied), the current victory.exe of this
    profile and launcher."""
    exe = dev_warm.exe_identity(dev_warm.victory_exe(REPO_ROOT, diag, profile), REPO_ROOT / "tools" / "lancer_victory.ps1")
    return dev_warm.signature(overrides, exe, diag)


def is_warm(overrides: dict[str, str], pipelines: bool, diag: bool = False, profile: str = "release") -> bool:
    return dev_warm.is_warm(
        warm_dir(), warm_signature(overrides, diag, profile), pipelines, dev_warm.shader_cache_dir(overrides)
    )


def prewarm_command(
    game_dir: Path, overrides: dict[str, str], mute: bool, diag: bool, pipelines: bool, jobs: int,
    host_wave: int = dev_prewarm.DEFAULT_HOST_WAVE, view_limit: int = dev_prewarm.DEFAULT_VIEW_LIMIT,
    profile: str = "release", ray_tracing_both: bool = False, skip_build: bool = False,
    launcher: Path | None = None,
) -> list[str]:
    # As `bench` (release) or `capture` (--diag) launch it, so the key is theirs: the same launcher set, the arm's
    # overrides, mute and skip-intro (not in the key, but kept identical).
    return build_launcher_command(
        game_dir=game_dir,
        diag=diag,
        overrides=dev_prewarm.prewarm_overrides(overrides, pipelines, host_wave, view_limit),
        mute=mute,
        skip_intro=True,
        extra=dev_prewarm.launcher_extra(pipelines, jobs, ray_tracing_both),
        profile=profile,
        skip_build=skip_build,
        launcher=launcher,
    )


def cmd_prewarm(args: argparse.Namespace) -> int:
    """A no-op when a stamp says this variant is warm (`dev_warm`; `--force` runs it anyway), else `prewarm_work`."""
    if not args.force:
        try:
            overrides, _ = apply_mute_default(parse_overrides(args.override), args.unmute)
        except ValueError:
            return prewarm_work(args)
        sig = warm_signature(overrides, args.diag)
        both = not args.ray_tracing_both or is_warm(dev_prewarm.other_ray_tracing(overrides), args.pipelines, args.diag)
        if both and is_warm(overrides, args.pipelines, args.diag):
            profile = "diag" if args.diag else "release"
            print(_dev_line("prewarm", True, {
                "profile": profile, "skipped": "warm", "stamp": str(dev_warm.stamp_path(warm_dir(), sig)),
            }))
            return 0
    return prewarm_work(args)


@throttled("prewarm")
def prewarm_work(args: argparse.Namespace) -> int:
    """Translate every shader the title ships into the shader cache for these switch values, without the title
    (`dev_prewarm`). Holds a build slot (it is a build's worth of CPU); `--pipelines` also takes the gpu lock."""
    profile = "diag" if args.diag else "release"
    log_path = DEV_DIR / f"prewarm_{profile}.log"
    try:
        game_dir = resolve_game_dir(args.game_dir)
        skip_build = should_skip_build(args, diag=args.diag, profile="release")
        missing = [str(p) for p in dev_prewarm.needed_files(game_dir) if not p.is_file()]
        if missing:
            raise FileNotFoundError(f"prewarm needs {', '.join(missing)}")
        overrides = parse_overrides(args.override)
    except (FileNotFoundError, ValueError) as exc:
        log_path.write_text(f"error: {exc}\n", encoding="utf-8")
        print(f"DEV prewarm FAIL profile={profile} secs=0.0 shaders=0 hits=0 translated=0 refused=0 log={log_path}")
        return 1
    overrides, mute = apply_mute_default(overrides, args.unmute)
    cmd = prewarm_command(game_dir, overrides, mute, args.diag, args.pipelines, args.jobs, args.host_wave, args.view_limit,
                          ray_tracing_both=args.ray_tracing_both, skip_build=skip_build)
    gpu = acquire_gpu_lock("prewarm") if args.pipelines else contextlib.nullcontext()
    t0 = time.monotonic()
    with gpu:
        ok, outputs = run_logged_steps([("prewarm", cmd, REPO_ROOT)], log_path)
    secs = time.monotonic() - t0
    text = outputs.get("prewarm", "")
    counts = dev_prewarm.parse_summary(text)
    device = dev_prewarm.device_made(text)
    ok = ok and counts["shaders"] > 0 and (counts["recipes"] > 0 if args.pipelines else not device)
    if ok:
        dev_warm.write_stamp(warm_dir(), warm_signature(overrides, args.diag), args.pipelines, counts, overrides, "prewarm")
        if args.ray_tracing_both:
            other = dev_prewarm.other_ray_tracing(overrides)
            dev_warm.write_stamp(warm_dir(), warm_signature(other, args.diag), args.pipelines, counts, other, "prewarm")
    fields = {
        "profile": profile,
        "secs": f"{secs:.1f}",
        "warm_s": str(counts["warm_s"]),
        "shaders": str(counts["shaders"]),
        "hits": str(counts["hits"]),
        "translated": str(counts["translated"]),
        "refused": str(counts["refused"]),
        "device": "1" if device else "0",
        "log": str(log_path),
    }
    if args.pipelines:
        for key in ("recipes", "compiled", "from_library", "recipes_refused", "left_out", "unreadable", "other_key",
                    "recipes_s"):
            fields[key] = str(counts[key])
        fields["log"] = fields.pop("log")
    print(_dev_line("prewarm", ok, fields))
    return 0 if ok else 1


def cmd_resume_builds(args: argparse.Namespace) -> int:
    """Resume any cargo/rustc/worktree-tool processes left suspended by an interrupted --quiet run."""
    ensure_coord_dirs()
    if not args.force and dev_throttle.held_by_other(LOCKS_DIR / GPU_LOCK.name):
        print("DEV resume-builds FAIL reason=gpu_lock_held (pass --force to resume anyway)")
        return 1
    state_file = LOCKS_DIR / dev_throttle.SUSPENDED_STATE
    resumed = dev_throttle.resume_suspended_builds(state_file=state_file, force=args.force)
    extra = f" pids={','.join(str(p) for p in resumed)}" if resumed else ""
    print(f"DEV resume-builds PASS resumed={len(resumed)}{extra}")
    return 0


def cmd_scout(args: argparse.Namespace) -> int:
    cmd = [sys.executable, str(SCOUT_PY), *args.scout_args]
    ok, _ = run_logged_steps([("scout_ecosystem", cmd, REPO_ROOT)], DEV_DIR / "scout.log")
    status = "PASS" if ok else "FAIL"
    print(f"DEV scout {status}")
    return 0 if ok else 1


def add_trainer_args(p: argparse.ArgumentParser) -> None:
    p.add_argument(
        "--trainer", metavar="SCRIPT",
        help="Trainer script (VICTORY_TRAINER_SCRIPT), e.g. 'teleport=prison@20;time=22:00@25;state@30'.",
    )
    p.add_argument(
        "--trainer-from", metavar="LOG[@AT_S]",
        help="Start where a run's 'trainer state:' line was (the latest, or the one nearest AT_S): "
        "its position, time and weather, before --trainer's steps.",
    )
    p.add_argument(
        "--spot", metavar="N|last|LINE",
        help="Start at a spot saved with the trainer's Save this spot (%%LOCALAPPDATA%%\\victory\\spots.txt): "
        "its number (1 the first, -1 or last the latest) or the line itself. Teleports and turns the player "
        "(the spot's heading, else its camera yaw); the camera itself is not set.",
    )


def apply_trainer(args: argparse.Namespace) -> None:
    """--trainer and --trainer-from as one VICTORY_TRAINER_SCRIPT override."""
    script = getattr(args, "trainer", None)
    ref = getattr(args, "trainer_from", None)
    spot = getattr(args, "spot", None)
    if not script and not ref and not spot:
        return
    if any(o.split("=", 1)[0].strip() == dev_trainer.VAR for o in args.override):
        raise SystemExit(f"--trainer/--trainer-from and --override {dev_trainer.VAR}=...: give one")
    start = None
    if ref:
        log, at_s = dev_trainer.split_ref(ref)
        try:
            start = dev_trainer.script_from_state(dev_trainer.state_from_log(log, at_s))
        except (OSError, ValueError) as exc:
            raise SystemExit(f"--trainer-from {ref}: {exc}") from exc
    go = None
    if spot:
        path = dev_trainer.spots_file()
        try:
            text = path.read_text(encoding="utf-8", errors="replace") if "pos=" not in spot else None
            go = dev_trainer.spot_script(spot, text)
        except (OSError, ValueError) as exc:
            raise SystemExit(f"--spot {spot} ({path}): {exc}") from exc
    args.override.append(f"{dev_trainer.VAR}={dev_trainer.join_scripts(start, go, script)}")


def cmd_trainer_state(args: argparse.Namespace) -> int:
    log, at_s = dev_trainer.split_ref(args.log)
    if args.at is not None:
        at_s = args.at
    try:
        text = log.read_text(encoding="utf-8", errors="replace")
        found = dev_trainer.states(text)
        out = found if args.all else dev_trainer.pick(found, at_s)
        script = dev_trainer.script_from_state(out) if args.script and not args.all else None
    except (OSError, ValueError) as exc:
        print(f"DEV trainer-state FAIL {exc}")
        return 1
    print(json.dumps(out, indent=2, sort_keys=True))
    if script:
        print(script)
    return 0


def add_bench_args(p: argparse.ArgumentParser) -> None:
    """The run options `bench` and `profile` share (not --seconds)."""
    p.add_argument("--override", action="append", default=[], metavar="K=V", help="VICTORY_* override.")
    add_trainer_args(p)
    p.add_argument("--game-dir", help="Game folder containing game_scarlett_master.exe.")
    p.add_argument("--diag", action="store_true", help="Run the diag build (no PNG capture).")
    p.add_argument(
        "--profile", choices=dev_warm.RELEASE_PROFILES, default="release",
        help="Run this release-family profile's victory.exe (build it first: `build --profile`). --diag wins.",
    )
    p.add_argument("--save", help="Named checkpoint under AnyXboxX-coord/saves/<name> (isolated copy per run).")
    p.add_argument(
        "--title-args",
        action="append",
        default=[],
        metavar="ARGS",
        help="Title arguments passed after `--` (repeatable, e.g. --title-args=-skipToIIS).",
    )
    p.add_argument("--skip-intro", action="store_true", help="Skip startup intro movie (VICTORY_SKIP_INTRO=1 / -SkipIntro).")
    p.add_argument(
        "--fast-boot",
        action=argparse.BooleanOptionalAction,
        default=True,
        help="Fast boot (default on): --skip-intro and --save default_checkpoint unless --save is given. "
        "--no-fast-boot boots through the intro on the live save.",
    )
    p.add_argument("--unmute", action="store_true", help="Do not mute game audio (default sets VICTORY_MUTE=1 and -Mute).")
    p.add_argument(
        "--quiet", action="store_true",
        help="Hold free build slots and suspend running builds during the run (always passes -SkipBuild).",
    )
    p.add_argument(
        "--build",
        action=argparse.BooleanOptionalAction,
        default=None,
        help="Force (--build) or skip (--no-build) `cargo build` in the launcher. Default: skip when victory.exe "
        "is already built (and always skip under --quiet).",
    )
    p.add_argument(
        "--snap-every", type=float, default=0.0, metavar="N",
        help="Save a PNG of the presented frame every N seconds (VICTORY_SNAP_EVERY_S) into dev/bench_snaps/.",
    )


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="dev.py",
        description="El1xr / VIctory developer CLI with single-line DEV summaries.",
    )
    sub = parser.add_subparsers(dest="command", required=True)

    p_build = sub.add_parser("build", help="Build victory binary (release, diag, or both).")
    grp = p_build.add_mutually_exclusive_group()
    grp.add_argument("--release", action="store_true", help="Build release profile (default).")
    grp.add_argument("--diag", action="store_true", help="Build diag profile with diagnostics.")
    grp.add_argument("--both", action="store_true", help="Build both release and diag profiles.")
    grp.add_argument(
        "--profile", choices=dev_warm.RELEASE_PROFILES,
        help="Build this release-family profile (release-lto: fat LTO, one codegen unit; release-dev: incremental, 256 codegen units, lto off, rebuilds a one-line change in seconds; target/<profile>). Default: release-dev in a job worktree, release in train/next/stage and Kyle's checkout (tools/dev_buildprofile.py); --release forces release.",
    )
    p_build.set_defaults(func=cmd_build)

    p_test = sub.add_parser(
        "test", help="Build, then run every workspace test binary, cargo xtask policy and pytest at once."
    )
    p_test.add_argument("--crate", help="Limit cargo tests to a single workspace crate (-p).")
    p_test.add_argument("--card", action="store_true",
                        help="Wait for the gpu lock and run the hardware card tests; by default, while a game run "
                             "holds the card, they skip.")
    p_test.set_defaults(func=cmd_test)

    p_gate = sub.add_parser("gate", help="Merge gate: `test` over the whole workspace, failing on any warning.")
    p_gate.add_argument("--runs", type=int, default=1, help="Run it this many times in a row (default: 1).")
    p_gate.add_argument("--card", action="store_true",
                        help="Wait for the gpu lock and run the hardware card tests (train's gate); by default, while "
                             "a game run holds the card, they skip and the gate does not wait.")
    p_gate.set_defaults(func=cmd_gate)

    p_policy = sub.add_parser("policy", help="Run cargo xtask policy.")
    p_policy.set_defaults(func=cmd_policy)

    p_bench = sub.add_parser("bench", help="Run timed release benchmark under gpu.lock.")
    p_bench.add_argument("--seconds", type=int, default=75, help="Run duration in seconds (default: 75).")
    p_bench.add_argument(
        "--longrun", action="store_true",
        help="README numbers: logs every frame time (VICTORY_FRAME_TIMES=1) into dev/longrun_<time>/, runs until "
        "--window seconds of world frames are logged (cap: window + 600 s for the boot), then `report`.",
    )
    p_bench.add_argument("--window", type=float, default=dev_longrun.WINDOW_S, help="--longrun's measured seconds (default: 900).")
    p_bench.add_argument(
        "--until", metavar="EVENT[+S][,...]",
        help="End the run once every event has happened and S more seconds passed (--seconds stays the cap): "
        "world (first world frame), trainer (the trainer script's last step reported), steady (S s of steady, "
        "non-streaming pacing windows in a row). E.g. --until trainer+10 or --until world+20,steady+15. "
        "A device removed or hang watch stall ends it too. See tools/dev_until.py.",
    )
    add_bench_args(p_bench)
    p_bench.set_defaults(func=cmd_bench)

    p_report = sub.add_parser(
        "report", help="Long-run figures from a run's log: longrun.md, longrun.json and readme_section.md beside it.",
    )
    p_report.add_argument("run", help="The run's bench.log, or its folder (dev/longrun_<time>).")
    p_report.add_argument("--window", type=float, default=dev_longrun.WINDOW_S, help="Measured seconds (default: 900).")
    p_report.set_defaults(func=cmd_report)

    p_prof = sub.add_parser(
        "profile",
        help="Bench run with the game's sampling profiler on for a window; writes dev/profile_<tag>/report.txt.",
    )
    p_prof.add_argument(
        "--seconds", type=int, default=0, help="Run duration (default: start + window + 30 s)."
    )
    add_bench_args(p_prof)
    p_prof.add_argument("--interval-ms", type=float, default=5.0, help="Sample every N ms (default: 5).")
    p_prof.add_argument(
        "--start-s", type=float, default=150.0, help="Window opens N s after the title starts (default: 150, settled)."
    )
    p_prof.add_argument("--window-s", type=float, default=60.0, help="Window length in seconds (default: 60).")
    p_prof.add_argument("--tag", help="Folder tag (dev/profile_<tag>/; default: the time).")
    p_prof.add_argument("--report", metavar="FILE", help="Only name and report this profile.txt (no game run).")
    p_prof.set_defaults(func=cmd_profile)

    p_serve = sub.add_parser(
        "serve", help="Run one game that serves `dev.py ask` requests in turn (hold the gpu lock; tools/dev_serve.py).",
    )
    p_serve.add_argument("--idle-s", type=float, default=300.0, help="End the game after this long with no request.")
    p_serve.add_argument("--max-s", type=int, default=1800, help="End the game this long after launch at most.")
    p_serve.add_argument("--relaunches", type=int, default=1, help="Relaunches after the game dies (not a reset).")
    p_serve.add_argument(
        "--ready-s", type=float, default=dev_serve.READY_S,
        help="Seconds after the first world frame before the free-roam check (a snap with no cutscene letterbox).",
    )
    p_serve.add_argument(
        "--no-nudge", action="store_true",
        help="No camera nudge every 10 s (VICTORY_PAD_SCRIPT): the title's idle camera letterboxes after ~30 s.",
    )
    add_bench_args(p_serve)
    p_serve.set_defaults(save=dev_serve.SERVE_SAVE)
    p_serve.set_defaults(func=cmd_serve)

    p_ask = sub.add_parser("ask", help="Queue one request for the running `dev.py serve` and wait for its answer.")
    p_ask.add_argument("--teleport", metavar="X,Y,Z[,H]", help="Teleport there first (trainer teleport=).")
    p_ask.add_argument("--spot", help="Go to a saved spot first (as bench --spot).")
    p_ask.add_argument("--script", help="Trainer script steps to run (@N: N s after the request starts).")
    p_ask.add_argument("--set", action="append", default=[], metavar="K=V",
                       help="A Live VICTORY_* setting for this request (undone after it); not Live is refused.")
    p_ask.add_argument("--steady", type=float, default=0.0, metavar="S",
                       help="Settle by S s of steady pacing after the steps (at most 120 s).")
    p_ask.add_argument(
        "--settle", choices=dev_serve.SETTLES,
        help="How to wait after the steps: streaming (reads fell off; default when the request moves the player), "
        "steady (needs --steady S; default with it), none (default otherwise).",
    )
    p_ask.add_argument("--snap", action="store_true", help="One PNG once steady (the default; --no-snap for none).")
    p_ask.add_argument("--no-snap", action="store_true", help="No PNG: every request answers with one as proof unless this is given.")
    p_ask.add_argument("--measure", type=float, default=0.0, metavar="S",
                       help="Measure S s of pacing windows (none unless given: a visual or diag question needs none).")
    p_ask.add_argument("--no-pin", action="store_true",
                       help="An fps question (--measure/--abab/--pair) that teleports gets time=12:00;freeze=1 and "
                            "heading=0 unless its script sets them; this leaves them out.")
    p_ask.add_argument("--no-measure", action="store_true",
                       help="No measure phase, even with --measure (for wrappers that add one; SPEED.md 4).")
    p_ask.add_argument("--timeout", type=float, default=900.0, help="Give up after this long (queue wait included).")
    p_ask.add_argument("--submit", action="store_true", help="Queue it and print its id at once (no waiting).")
    p_ask.add_argument("--wait", metavar="ID", help="Wait for a submitted request's answer (--timeout).")
    p_ask.add_argument("--result", metavar="ID", help="Print a submitted request's answer if there is one (exit 2: pending).")
    p_ask.add_argument("--priority", choices=dev_gpud.PRIORITIES, default="visual",
                       help="fps before visual before diag; FIFO within (default visual).")
    p_ask.add_argument("--unset", action="append", default=[], metavar="K",
                       help="A Live setting back to its launch value for this request.")
    p_ask.add_argument("--snaps", type=int, default=0, metavar="N", help="N PNGs one after another (--snap is 1).")
    p_ask.add_argument("--grep", metavar="REGEX", help="Return the game-log lines matching it while the request ran.")
    p_ask.add_argument("--build", metavar="train|WORKTREE",
                       help="Session request: launch this build (train, or a worktree path, built first).")
    p_ask.add_argument("--profile", choices=dev_warm.RELEASE_PROFILES,
                       help="With --build WORKTREE: launch its target/<profile>/victory.exe (default: the "
                            "worktree's `dev.py build` default, release-dev in a job worktree, or release when "
                            "only that exe is up to date).")
    p_ask.add_argument("--save", help="Session request: launch on this save (AnyXboxX-coord/saves/<name>).")
    p_ask.add_argument("--restart", action="append", default=[], metavar="K=V",
                       help="Session request: a restart-only or shader-key switch for its launch.")
    p_ask.add_argument("--until", metavar="EVENT[+S]", help="Session request: keep the launch until world/steady(+S).")
    p_ask.add_argument("--seconds", type=float, default=0.0, help="Session request: keep the launch at least S s.")
    p_ask.add_argument("--for", dest="for_job", metavar="JOB",
                       help="(coordinator) Ask on JOB's behalf: shown in --status and capped at 4 queued per JOB.")
    p_ask.add_argument("--clean-exit", action="store_true",
                       help="Session request: its launch ends by the game's own exit (teardown, ~6 s), not killed once "
                            "the pipeline library is saved; for questions about the exit itself.")
    p_ask.add_argument("--at-boot", action="store_true",
                       help="Session request: keep every --restart switch at boot (gpud otherwise sets the Live ones per "
                            "request, sharing the launch, when the request measures; tools/dev_fold.py).")
    p_ask.add_argument("--snaps-at", metavar="S,S,...", help="Session request: PNGs at these seconds of the pad "
                       "script's clock (its @N), between requests, for the whole launch (result session_snaps).")
    p_ask.add_argument("--abab", metavar="VICTORY_X=A,B",
                       help="One-request ABAB of a Live switch: one teleport and settle, then --segments segments of "
                            "--segment-s s, the switch A, B, A, B, ...; each segment measured and snapped "
                            "(tools/dev_abab.py). A|B when a value holds commas.")
    p_ask.add_argument("--segments", type=int, default=dev_abab.SEGMENTS, help="With --abab: how many segments (6, plus a warm-up when not settled, plus 2 when the verdict is undecided by noise).")
    p_ask.add_argument("--segment-s", type=float, default=dev_abab.SEGMENT_S,
                       help="With --abab: each segment's seconds (12; fps from the card clock 2 s after a change, pacing windows from 5 s).")
    p_ask.add_argument("--train", default=str(dev_gpud.DEFAULT_TRAIN),
                       help="With --abab: the train worktree whose settings table also tells Live switches.")
    p_ask.add_argument("--pair", metavar="VICTORY_X=A,B",
                       help="OFF/ON of a restart-only or shader-key switch over launches of its own: a warm-up launch "
                            "with B, then --launches launches in ABBA order, each measured (--measure); judged by "
                            "--pair-result (tools/dev_pair.py).")
    p_ask.add_argument("--launches", type=int, default=dev_pair.LAUNCHES,
                       help="With --pair: judged launches, even, 2 to 8 (4: A B B A), after the warm-up.")
    p_ask.add_argument("--pair-result", metavar="ID", help="A --pair's launches so far and its verdict (exit 2: pending).")
    p_ask.set_defaults(func=cmd_ask)

    p_gpud = sub.add_parser("gpud", help="The one GPU owner: serves `dev.py ask` requests (tools/dev_gpud.py).")
    p_gpud.add_argument("--status", action="store_true", help="Session, build, queue with ETAs, last results.")
    p_gpud.add_argument("--stop", action="store_true", help="Ask the running gpud to stop after the request in hand.")
    p_gpud.add_argument("--reload-tools", action="store_true",
                        help="Ask the running gpud to start again with the tools on disk at its next launch boundary "
                             "(a tools-only deploy; no session cut, queue kept).")
    p_gpud.add_argument("--bump", metavar="ID", help="Move a queued request ahead of all (or to --priority).")
    p_gpud.add_argument("--priority", choices=dev_gpud.PRIORITIES, help="With --bump: this class instead.")
    p_gpud.add_argument("--train", default=str(dev_gpud.DEFAULT_TRAIN), help="The train worktree (base session build).")
    p_gpud.add_argument("--recycle-s", type=float, default=3600.0, help="Relaunch the base session after this long.")
    p_gpud.add_argument("--swap-idle-s", type=float, default=300.0,
                        help="Take a newer train build after the base session is idle this long.")
    p_gpud.add_argument("--group-cap-s", type=float, default=900.0, help="A group session's cap beyond its seconds.")
    p_gpud.add_argument("--lock-wait-s", type=float, default=4 * 3600.0, help="Wait this long for the gpu file lock.")
    p_gpud.add_argument("--ready-s", type=float, default=dev_serve.READY_S, help="As serve --ready-s.")
    p_gpud.add_argument("--group-hold-s", type=float, default=dev_gpud.GROUP_HOLD_S,
                        help=f"Hold a group launch until it has {dev_gpud.GROUP_MIN} requests, its jobs can add no more, "
                             "or its oldest has waited this long (0: launch at once).")
    p_gpud.add_argument("--no-fold", action="store_true",
                        help="Launch every session request's restart set as asked (no Live switch set per request).")
    p_gpud.add_argument("--measure-max-s", type=float, default=0.0,
                        help="Measure a request at most this long (0: as asked); its answer says measure_capped.")
    p_gpud.add_argument("--no-same-spot", action="store_true",
                        help="Teleport and settle every request, even one placing the player where the last left them.")
    p_gpud.add_argument("--prewarm", action="store_true",
                        help="(memcut #190) Before a launch whose build and switches it has not warmed yet, translate "
                             "every shipped shader into the cache with the launch's overrides (translation only, "
                             "45-56 s cold, 2-11 s warm), so the game does not translate ~19,200 shaders while it "
                             "runs after a shader-key change (tools/dev_gpudwarm.py).")
    add_bench_args(p_gpud)
    p_gpud.set_defaults(func=cmd_gpud, save=dev_serve.SERVE_SAVE)

    p_cap = sub.add_parser("capture", help="Run timed diag PNG capture under gpu.lock.")
    p_cap.add_argument("--seconds", type=int, default=90, help="Run duration in seconds (default: 90).")
    p_cap.add_argument("--tag", help="Capture folder tag (writes to AnyXboxX-coord/dev/cap_<tag>/).")
    p_cap.add_argument(
        "--until", metavar="EVENT[+S][,...]",
        help="End the run once every event has happened and S more seconds passed (--seconds stays the cap): "
        "world (first world frame), trainer (the trainer script's last step reported), steady (S s of steady, "
        "non-streaming pacing windows in a row). E.g. --until trainer+10 or --until world+20,steady+15. "
        "A device removed or hang watch stall ends it too. See tools/dev_until.py.",
    )
    p_cap.add_argument("--override", action="append", default=[], metavar="K=V", help="VICTORY_* override.")
    add_trainer_args(p_cap)
    p_cap.add_argument("--game-dir", help="Game folder containing game_scarlett_master.exe.")
    p_cap.add_argument("--save", help="Named checkpoint under AnyXboxX-coord/saves/<name> (isolated copy per run).")
    p_cap.add_argument(
        "--title-args",
        action="append",
        default=[],
        metavar="ARGS",
        help="Title arguments passed after `--` (repeatable, e.g. --title-args=-skipToIIS).",
    )
    p_cap.add_argument("--skip-intro", action="store_true", help="Skip startup intro movie (VICTORY_SKIP_INTRO=1 / -SkipIntro).")
    p_cap.add_argument(
        "--fast-boot",
        action=argparse.BooleanOptionalAction,
        default=True,
        help="Fast boot (default on): --skip-intro and --save default_checkpoint unless --save is given. "
        "--no-fast-boot boots through the intro on the live save.",
    )
    p_cap.add_argument("--unmute", action="store_true", help="Do not mute game audio (default sets VICTORY_MUTE=1 and -Mute).")
    p_cap.add_argument(
        "--build",
        action=argparse.BooleanOptionalAction,
        default=None,
        help="Force (--build) or skip (--no-build) `cargo build` in the launcher (default: skip when diag victory.exe exists).",
    )
    p_cap.set_defaults(func=cmd_capture)

    p_train = sub.add_parser(
        "train", help="Batch plan: one bench run per call (--run), or the report across its runs (--report)."
    )
    p_train.add_argument("--plan", required=True, help="Plan file (.toml or .json); see tools/dev_train.py.")
    mode = p_train.add_mutually_exclusive_group()
    mode.add_argument(
        "--run", default="next", metavar="next|N|SET",
        help="Run one step: next (default) pending step, step N again, or SET (its next pending step, else an extra run).",
    )
    mode.add_argument("--report", action="store_true", help="Table of every run, medians by set and deltas, flags and [greps] per run.")
    mode.add_argument("--list", action="store_true", help="The steps, done or pending, with their overrides.")
    mode.add_argument(
        "--compare", nargs=2, metavar=("A", "B"),
        help="Side-by-side PNGs: each snap of run A (left) with run B's nearest in time (A, B: step, run id or set).",
    )
    mode.add_argument(
        "--greps-from", nargs="+", metavar="READY_MD",
        help="Add the backticked log lines of these ready.md files' batch items to the plan's [greps] "
        "(`all`: every AnyXboxX-coord/*/ready.md).",
    )
    mode.add_argument(
        "--visual", nargs="*", metavar="RUN",
        help="Visual hints: ON snaps vs OFF snaps above the OFF-vs-OFF noise floor (no runs: every ON run; or A B).",
    )
    mode.add_argument(
        "--region", nargs=5, metavar=("REF", "X0", "Y0", "X1", "Y1"),
        help="Mean colour of this rectangle of REF.png in every run's snap nearest each --at time.",
    )
    mode.add_argument(
        "--verdict", action="store_true",
        help="KEEP/DROP/INCONCLUSIVE/INVALID per set (and live arm) against the baseline, with noise floors from same-set repeats.",
    )
    mode.add_argument(
        "--all", action="store_true",
        help="Run every pending step back to back (stops on a driver reset, device removed, a hang watch stall, "
        "0 frames or settled fps under 5; see <train dir>/STOPPED.md); --list prints the gpu lock ttl it needs.",
    )
    mode.add_argument(
        "--quick", metavar="SET",
        help="One probe run of SET into <train dir>/quick/ (not a plan step), then `look` against the last baseline run.",
    )
    mode.add_argument(
        "--autovis", action="store_true",
        help="Visual diff of every run's snaps against its baseline run: autovis/visual.json and flagged sheets.",
    )
    mode.add_argument(
        "--warm", nargs="?", const="next", metavar="next|N|SET",
        help="Prewarm check: make the step's shader variant warm as `--run` would before its run (no-op when stamped).",
    )
    p_train.add_argument(
        "--quiet", action=argparse.BooleanOptionalAction, default=None,
        help="This run only: hold every build slot (--quiet) or not (--no-quiet), whatever the plan says.",
    )
    p_train.add_argument(
        "--build",
        action=argparse.BooleanOptionalAction,
        default=None,
        help="Force (--build) or skip (--no-build) `cargo build` in the launcher (default: skip when victory.exe exists, and always skip under --quiet).",
    )
    p_train.add_argument("--at", nargs="+", type=float, metavar="T", help="Seconds for --region.")
    p_train.add_argument(
        "--max-minutes", type=float, default=0.0, metavar="N",
        help="--all: start no arm that would end more than N minutes after the call started.",
    )
    p_train.add_argument("--seconds", type=int, metavar="S", help="This call's runs last at most S seconds (default: the plan's).")
    p_train.add_argument(
        "--until", metavar="EVENT[+S][,...]",
        help="This call's runs also end once these events happened (as bench --until; default: the set's or plan's "
        "`until`; \"\" for none). Whichever of it and the early stop comes first ends a run.",
    )
    p_train.add_argument("--game-dir", help="Game folder containing game_scarlett_master.exe.")
    p_train.set_defaults(func=cmd_train)

    p_live = sub.add_parser(
        "live",
        help="One live console line to the running game (VICTORY_LIVE_CONSOLE=1): get, switches, peek, natives, counters.",
    )
    p_live.add_argument("cmd", help='The line, e.g. "peek image+0x1000 64", "natives 4f2", "counters".')
    p_live.add_argument("--write", action="store_true", help="A line that changes the game (set, call); refused in a measure.")
    p_live.add_argument("--timeout", type=float, default=dev_console.WAIT_S, help="Seconds to wait for the answer.")
    p_live.set_defaults(func=cmd_live_console)

    p_look = sub.add_parser("look", help="One screen of a train arm against the baseline: numbers, greps, visual, verdict.")
    p_look.add_argument("plan", help="Plan file (.toml or .json).")
    p_look.add_argument("arm", help="Step, run id (03_on) or set (its latest passed run).")
    p_look.set_defaults(func=cmd_look)

    p_pre = sub.add_parser(
        "prewarm",
        help="Translate every shader the title ships into the shader cache for these switch values (no game run).",
    )
    p_pre.add_argument("--override", action="append", default=[], metavar="K=V", help="VICTORY_* override (the arm's).")
    p_pre.add_argument("--game-dir", help="Game folder containing game_scarlett_master.exe.")
    p_pre.add_argument("--diag", action="store_true", help="Warm the diag build's cache (what `capture` runs).")
    p_pre.add_argument("--unmute", action="store_true", help="As bench/capture --unmute (not in the key).")
    p_pre.add_argument("--jobs", type=int, default=0, help="Worker threads (default: every logical core).")
    p_pre.add_argument("--force", action="store_true", help="Run it even when a stamp says this variant is warm.")
    p_pre.add_argument(
        "--ray-tracing-both", action="store_true",
        help="Also warm the other VICTORY_RAY_TRACING variant (launcher -PrecompileRayTracing), so the menu's Ray "
        "tracing switch does not translate shaders at the next launch.",
    )
    p_pre.add_argument(
        "--pipelines", action="store_true",
        help="Then make the host pipelines of the recipes runs wrote down (VICTORY_PIPELINE_RECIPES=1) into the "
        "pipeline library (makes a device on the card: hold the Drift gpu lock as for bench).",
    )
    p_pre.add_argument(
        "--host-wave", type=int, default=dev_prewarm.DEFAULT_HOST_WAVE,
        help="The host's most wave lanes, as a run's log states it (default: 32, this RTX 5090).",
    )
    p_pre.add_argument(
        "--view-limit", type=int, default=dev_prewarm.DEFAULT_VIEW_LIMIT,
        help="The host view heap's null slot: its views minus one (default: 999999, this RTX 5090).",
    )
    p_pre.add_argument(
        "--build",
        action=argparse.BooleanOptionalAction,
        default=None,
        help="Force (--build) or skip (--no-build) `cargo build` in the launcher (default: skip when victory.exe exists).",
    )
    p_pre.set_defaults(func=cmd_prewarm)

    p_resume = sub.add_parser(
        "resume-builds",
        help="Resume any cargo/rustc/worktree-tool processes left suspended by an interrupted --quiet run.",
    )
    p_resume.add_argument(
        "--force", action="store_true",
        help="Resume even if gpu.lock is currently held or an owner PID looks alive.",
    )
    p_resume.set_defaults(func=cmd_resume_builds)

    p_ts = sub.add_parser(
        "trainer-state",
        help="A run log's latest 'trainer state:' line as JSON (no game run).",
    )
    p_ts.add_argument("log", help="The run's log, optionally LOG@AT_S for the state nearest AT_S world seconds.")
    p_ts.add_argument("--at", type=float, help="The state nearest this many seconds after world entry.")
    p_ts.add_argument("--all", action="store_true", help="Every state line, as a JSON list.")
    p_ts.add_argument("--script", action="store_true", help="Also print the trainer script that goes back there.")
    p_ts.set_defaults(func=cmd_trainer_state)

    p_scout = sub.add_parser("scout", help="Run tools/scout_ecosystem.py.")
    p_scout.add_argument("scout_args", nargs=argparse.REMAINDER, help="Extra arguments forwarded to scout.")
    p_scout.set_defaults(func=cmd_scout)

    return parser


def _safe_streams() -> None:
    """Game-log lines (grep, menu hints) carry characters a cp1252 console cannot print: write them
    as UTF-8 and replace what cannot be encoded rather than crash after the answer is in."""
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="replace")


def main(argv: list[str] | None = None) -> int:
    _safe_streams()
    parser = build_parser()
    raw = sys.argv[1:] if argv is None else list(argv)
    args = parser.parse_args(normalize_argv(raw))
    if hasattr(args, "trainer"):
        apply_trainer(args)
    return int(args.func(args))


if __name__ == "__main__":
    sys.exit(main())
