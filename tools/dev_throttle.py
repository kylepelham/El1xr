"""Machine-wide throttles for tools/dev.py, so many worktree jobs can share one PC.

- `hold_first_free`: holds the first free lock file of a set (one file = one slot), waiting until
  one frees. The GPU lock is a set of one; builds use `BUILD_SLOTS` files.
- `below_normal_priority`: lowers this process (and the cargo/rustc/test processes it starts,
  which inherit the class on Windows) so builds never starve the desktop or a game run.
- `disk_free_gb`: builds refuse to start under `MIN_FREE_GB`; a full drive fails every job.
- `free_build_slots`: for a game run that is not `--quiet`, holds the build slots free right now
  without waiting, always leaving writers at least one, so fewer builds compete with the game.
- `builds_idle`: lowers running cargo/rustc processes (and what they started) to the idle priority
  class for a game run, and puts them back after.
- `make_room`: before a game launch, makes sure the machine has `game_commit_gb()` of commit free
  (the game peaks at 33-35 GB of private commit; a suspended build keeps all of its own): waits for
  running builds while holding the build slots that free up, then preempts (kills) the build trees
  holding the most and leaves a marker for the writer's dev.py, which waits for the run and retries.
- `card_tests` / `clear_card_tests`: test runs (they make D3D12 devices on the card: WARP and the
  hardware adapter) never share the card with a game run. A test run leaves a marker, then waits,
  with no time limit, while anyone else holds the gpu lock; whoever takes the gpu lock kills the
  test trees of live markers (`preempt`), whose dev.py retries once the run ends.
- `wait_for_game_room`: builds, tests and gates wait while a game run holds the gpu lock and free
  commit is under `WRITER_COMMIT_GB` or free physical RAM under `writer_phys_gb()` (a trimmed game
  crawls: run b5aa 03_ff).
"""

from __future__ import annotations

import atexit
import contextlib
import json
import os
import shutil
import signal
import sys
import threading
import time
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from typing import Callable, Iterator

BUILD_SLOTS = 3
MIN_FREE_GB = 40.0
BELOW_NORMAL_PRIORITY_CLASS = 0x4000
IDLE_PRIORITY_CLASS = 0x40
POLL_S = 0.25


def build_slots() -> int:
    return max(1, int(os.environ.get("ANYXBOXX_BUILD_SLOTS", BUILD_SLOTS)))


def _try_lock(fd: int) -> bool:
    try:
        os.lseek(fd, 0, os.SEEK_SET)
        if os.name == "nt":
            import msvcrt

            msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)
        else:
            import fcntl

            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return True
    except OSError:
        return False


def _unlock(fd: int) -> None:
    try:
        os.lseek(fd, 0, os.SEEK_SET)
        if os.name == "nt":
            import msvcrt

            msvcrt.locking(fd, msvcrt.LK_UNLCK, 1)
        else:
            import fcntl

            fcntl.flock(fd, fcntl.LOCK_UN)
    except OSError:
        pass


@contextlib.contextmanager
def hold_first_free(paths: list[Path], tag: str, timeout_s: float) -> Iterator[Path]:
    """Holds the first lock file in `paths` nobody else holds, waiting up to `timeout_s`."""
    for path in paths:
        path.parent.mkdir(parents=True, exist_ok=True)
    fds = [os.open(str(p), os.O_CREAT | os.O_RDWR) for p in paths]
    held = -1
    try:
        deadline = time.monotonic() + timeout_s
        while held < 0:
            held = next((i for i, fd in enumerate(fds) if _try_lock(fd)), -1)
            if held < 0:
                if time.monotonic() >= deadline:
                    raise TimeoutError(f"Timed out waiting for a free lock among {[str(p) for p in paths]}")
                time.sleep(POLL_S)
        _stamp(fds[held], tag)
        yield paths[held]
    finally:
        if held >= 0:
            _unlock(fds[held])
        for fd in fds:
            os.close(fd)


def _stamp(fd: int, tag: str) -> None:
    stamp = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    os.lseek(fd, 0, os.SEEK_SET)
    os.ftruncate(fd, 0)
    os.write(fd, f"pid={os.getpid()} tag={tag} started={stamp}\n".encode("utf-8"))


def build_slot(locks_dir: Path, tag: str, timeout_s: float = 4 * 3600.0):
    paths = [locks_dir / f"build{i}.lock" for i in range(build_slots())]
    return hold_first_free(paths, tag, timeout_s)


@contextlib.contextmanager
def all_build_slots(locks_dir: Path, tag: str, timeout_s: float = 4 * 3600.0) -> Iterator[None]:
    """Holds every build slot: running builds finish first and no new one starts until release.
    For quiet benches, whose numbers swing several-fold when the machine is busy building."""
    with contextlib.ExitStack() as stack:
        for i in range(build_slots()):
            stack.enter_context(hold_first_free([locks_dir / f"build{i}.lock"], tag, timeout_s))
        yield


@contextlib.contextmanager
def free_build_slots(locks_dir: Path, tag: str, leave: int = 1) -> Iterator[list[Path]]:
    """Holds every build slot nobody holds right now, without waiting, but at most
    `build_slots() - leave` of them, so writers always keep `leave` slots. Builds already running
    keep theirs. Yields the slots held; all are released on exit."""
    paths = [locks_dir / f"build{i}.lock" for i in range(build_slots())]
    most = max(0, len(paths) - max(0, leave))
    locks_dir.mkdir(parents=True, exist_ok=True)
    held: list[tuple[int, Path]] = []
    try:
        for path in paths:
            if len(held) >= most:
                break
            fd = os.open(str(path), os.O_CREAT | os.O_RDWR)
            if _try_lock(fd):
                _stamp(fd, tag)
                held.append((fd, path))
            else:
                os.close(fd)
        yield [path for _, path in held]
    finally:
        for fd, _ in held:
            _unlock(fd)
            os.close(fd)


BUILD_PROCESSES = frozenset({"cargo.exe", "rustc.exe", "clippy-driver.exe", "rustdoc.exe"})


def _build_tree(psutil) -> list:
    """Running cargo/rustc processes and everything they started (linkers, build scripts, tests)."""
    found: dict[int, object] = {}
    for proc in psutil.process_iter(["name"]):
        if (proc.info.get("name") or "").lower() not in BUILD_PROCESSES:
            continue
        found[proc.pid] = proc
        try:
            for child in proc.children(recursive=True):
                found.setdefault(child.pid, child)
        except (psutil.NoSuchProcess, psutil.AccessDenied):
            pass
    found.pop(os.getpid(), None)
    return list(found.values())


@contextlib.contextmanager
def builds_idle(psutil_module=None) -> Iterator[int]:
    """Windows: lowers running builds (`_build_tree`) to the idle priority class for the duration,
    then restores each to the class it had (if it is still the same process and still idle).
    Processes they start meanwhile inherit the idle class; those still running at the end are put
    at below normal, the class `dev.py` builds run at. Yields how many were lowered. A no-op
    elsewhere or without psutil (`psutil_module`: for tests)."""
    psutil = psutil_module
    if psutil is None and os.name == "nt":
        try:
            import psutil
        except ImportError:
            psutil = None
    if psutil is None:
        yield 0
        return
    started = time.time()
    lowered: list[tuple[object, float, int]] = []
    for proc in _build_tree(psutil):
        try:
            before = proc.nice()
            if before == IDLE_PRIORITY_CLASS:
                continue
            created = proc.create_time()
            proc.nice(IDLE_PRIORITY_CLASS)
            lowered.append((proc, created, before))
        except (psutil.NoSuchProcess, psutil.AccessDenied):
            pass
    try:
        yield len(lowered)
    finally:
        restored = set()
        for proc, created, before in lowered:
            try:
                if proc.create_time() == created and proc.nice() == IDLE_PRIORITY_CLASS:
                    proc.nice(before)
                restored.add(proc.pid)
            except (psutil.NoSuchProcess, psutil.AccessDenied):
                pass
        for proc in _build_tree(psutil):
            try:
                if (
                    proc.pid not in restored
                    and proc.create_time() >= started
                    and proc.nice() == IDLE_PRIORITY_CLASS
                ):
                    proc.nice(BELOW_NORMAL_PRIORITY_CLASS)
            except (psutil.NoSuchProcess, psutil.AccessDenied):
                pass


def _scratch_root() -> str:
    """Drift's session scratch root, lower case with backslashes and a trailing one."""
    base = os.environ.get("LOCALAPPDATA") or os.path.expanduser(r"~\AppData\Local")
    return (base.rstrip("\\/") + "\\temp\\drift\\scratch\\").lower().replace("/", "\\")


def is_worktree_tool(exe: str) -> bool:
    """Whether the program at `exe` is a writer's: anything run from a worktree (cargo test
    executables in `target/*/deps`, offline `victory translate`, copies of either), or a copy run
    from a job's folder under the coordination root (`AnyXboxX-coord/<job>/dev/victory_near.exe`:
    rtlight's renamed victory.exe for an offline compare took 26 cores in a quiet run). Matched by
    where it lives, never by name. The coordination root's Python venv is shared tooling, not a
    writer's program. Anything in Drift's session scratch folders too (`%LOCALAPPDATA%\\Temp\\Drift\\
    scratch\\`): subagents share the coordinator's, and an `aud\\audit.exe` dropped there spoilt quiet
    runs (train parts AD/AE). The run's own game is never taken: `builds_suspended` spares
    everything this dev.py started, whatever its path."""
    exe = (exe or "").lower().replace("/", "\\")
    if "\\anyxboxx-wt\\" in exe or _scratch_root() in exe:
        return True
    root, sep, rest = exe.partition("\\anyxboxx-coord\\")
    return bool(sep) and not rest.startswith("venv\\") and "\\" in rest


def _worktree_tools(psutil) -> list:
    """Writers' programs outside cargo (`is_worktree_tool`), which `_build_tree` does not see."""
    found = []
    for proc in psutil.process_iter(["exe"]):
        if is_worktree_tool(proc.info.get("exe") or ""):
            found.append(proc)
    return found


def _writer_pythons(psutil) -> list:
    """Python processes working in a writer's place (their current folder `is_worktree_tool`-like: a worktree, a
    job's folder under the coordination root): a job's analysis script, its pytest. gpud_9 (2026-12-01 00:48): a
    python at 21-23 cores beside a boot pinned to the V-cache CCD, dstorage's slowest read 4.8 s at the median, the
    world after 150 s instead of 20. Only moved aside (`builds_aside`), never suspended: it may be a writer's dev.py.
    gpud itself (`dev.py gpud`, run from the train worktree) is never one: the game it starts inherits its CPUs."""
    found = []
    for proc in psutil.process_iter(["name"]):
        if not (proc.info.get("name") or "").lower().startswith("python"):
            continue
        try:
            cwd = proc.cwd() or ""
        except Exception:
            continue
        if not cwd or not is_worktree_tool(cwd.rstrip("\\/") + "\\"):
            continue
        try:
            if "gpud" in proc.cmdline()[1:]:
                continue
        except Exception:
            continue
        found.append(proc)
    return found


SUSPENDED_STATE = "suspended_builds.json"


def _proc_create_time(proc) -> float | None:
    fn = getattr(proc, "create_time", None)
    if fn is None:
        return None
    try:
        return float(fn())
    except Exception:
        return None


def _proc_ppid(proc) -> int | None:
    fn = getattr(proc, "ppid", None)
    if fn is None:
        return None
    try:
        return int(fn())
    except Exception:
        return None


def _is_stopped(psutil, proc) -> bool:
    stopped = getattr(psutil, "STATUS_STOPPED", "stopped")
    fn = getattr(proc, "status", None)
    if fn is None:
        return False
    try:
        return fn() == stopped
    except Exception:
        return False


def _pid_alive(psutil, pid: int, created: float | None = None) -> bool:
    try:
        proc = psutil.Process(pid)
        running_fn = getattr(proc, "is_running", None)
        if running_fn is not None and not running_fn():
            return False
        if created is not None:
            actual = _proc_create_time(proc)
            if actual is not None and abs(actual - created) > 1.0:
                return False
        return True
    except Exception:
        return False


def _safe_resume(proc, created: float | None = None, psutil=None) -> bool:
    """Resumes `proc` if it is still the same process (matching create_time when available).
    Calls `resume()` up to 8 times while Windows still reports it stopped (in case it was
    suspended more than once). Returns True if resumed."""
    try:
        if created is not None:
            actual = _proc_create_time(proc)
            if actual is not None and abs(actual - created) > 1.0:
                return False
        proc.resume()
        if psutil is not None:
            for _ in range(7):
                if not _is_stopped(psutil, proc):
                    break
                proc.resume()
        return True
    except Exception:
        return False


def _in_own_tree(proc, own_tree: set[int]) -> bool:
    """Whether `proc` is in `own_tree` or descends from any PID in `own_tree`, read from the
    candidate itself so a process this dev.py starts between two scans (the launcher, the game)
    or a child whose intermediate parent already exited is never taken for a writer's.
    Unknown counts as ours: better to leave a writer's test running than to pause the game."""
    if proc.pid in own_tree:
        return True
    ppid = _proc_ppid(proc)
    if ppid is not None and ppid in own_tree:
        own_tree.add(proc.pid)
        return True
    try:
        chain = proc.parents()
    except Exception:
        return True
    for i, parent in enumerate(chain):
        if parent.pid in own_tree:
            own_tree.add(proc.pid)
            for mid in chain[:i]:
                own_tree.add(mid.pid)
            return True
    return False


def _started_by(proc, pid: int) -> bool:
    """Whether `pid` is among `proc`'s ancestors, read from the candidate itself so a process this
    dev.py starts between two scans (the launcher's cargo, the game) is never taken for a writer's.
    Unknown counts as ours: better to leave a writer's test running than to pause the game."""
    return _in_own_tree(proc, {pid})


def _write_suspended_state(
    state_file: Path | None, owner_pid: int, owner_created: float | None,
    paused: dict[int, tuple[object, float | None]],
) -> None:
    if state_file is None:
        return
    try:
        state_file.parent.mkdir(parents=True, exist_ok=True)
        payload = {
            "owner_pid": owner_pid,
            "owner_create_time": owner_created,
            "pids": [{"pid": pid, "create_time": created} for pid, (_, created) in sorted(paused.items())],
        }
        tmp = state_file.with_name(f"{state_file.name}.{owner_pid}.tmp")
        tmp.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
        os.replace(tmp, state_file)
    except OSError:
        pass


def _read_suspended_state(state_file: Path) -> dict | None:
    try:
        data = json.loads(state_file.read_text(encoding="utf-8"))
        return data if isinstance(data, dict) else None
    except (OSError, json.JSONDecodeError):
        return None


def _clear_suspended_state(state_file: Path | None, owner_pid: int) -> None:
    if state_file is None:
        return
    data = _read_suspended_state(state_file)
    if data is None or data.get("owner_pid") == owner_pid:
        with contextlib.suppress(OSError):
            state_file.unlink()


def _managed_signals() -> list[int]:
    sigs = [signal.SIGINT, signal.SIGTERM]
    sigbreak = getattr(signal, "SIGBREAK", None)
    if sigbreak is not None:
        sigs.append(sigbreak)
    return sigs


@contextlib.contextmanager
def builds_suspended(
    psutil_module=None, rescan_s: float = 1.0, builds: bool = True, state_file: Path | None = None,
) -> Iterator[int]:
    """`--quiet` without the wait: suspends every build (`_build_tree`) and worktree tool or test
    executable (`_worktree_tools`, which includes writers' GPU tests) for the duration and resumes
    them after, so a quiet run starts at once and nothing competes with the game for the CPU or the
    card. Rescans every `rescan_s` seconds so programs started during the run are caught too. This
    dev.py, its parents and everything it starts (the game, its prewarm) are spared. `builds=False`
    leaves builds running and suspends only the worktree tools (loud runs: builds go on at idle
    priority, but no test may share the card with the game). Yields how many were suspended at the
    start. Installs SIGINT/SIGTERM/SIGBREAK handlers (on the main thread) and an atexit hook so
    suspended processes are always resumed on exit, and records suspended PIDs in `state_file` (when
    given) so `resume_stale_builds` / `dev.py resume-builds` can recover after an uncatchable kill;
    with a state file, a detached resume guard (`_start_resume_guard`) resumes them as soon as this
    dev.py is gone, without waiting for the next dev.py. A no-op without psutil."""
    psutil = psutil_module
    if psutil is None:
        try:
            import psutil
        except ImportError:
            psutil = None
    if psutil is None:
        yield 0
        return
    me = psutil.Process()
    owner_created = _proc_create_time(me)
    ancestors: set[int] = {me.pid}
    try:
        ancestors.update(p.pid for p in me.parents())
    except Exception:
        pass
    own_tree: set[int] = {me.pid}
    paused: dict[int, tuple[object, float | None]] = {}
    lock = threading.Lock()
    stop = threading.Event()

    def sweep() -> None:
        if stop.is_set():
            return
        # Once in own_tree, always in own_tree: the game stays spared if the launcher between it and dev.py exits.
        try:
            own_tree.update(c.pid for c in me.children(recursive=True))
        except Exception:
            pass
        changed = False
        for proc in (_build_tree(psutil) if builds else []) + _worktree_tools(psutil):
            if stop.is_set():
                return
            if proc.pid in ancestors or proc.pid in own_tree:
                continue
            if _in_own_tree(proc, own_tree):
                continue
            with lock:
                if stop.is_set() or proc.pid in paused:
                    continue
                created = _proc_create_time(proc)
                try:
                    proc.suspend()
                except Exception:
                    continue
                paused[proc.pid] = (proc, created)
                changed = True
        if changed:
            with lock:
                snapshot = dict(paused)
            _write_suspended_state(state_file, me.pid, owner_created, snapshot)

    watcher = threading.Thread(
        target=lambda: _watch_loop(stop, rescan_s, sweep), name="quiet-suspend", daemon=True,
    )

    def resume_all() -> None:
        stop.set()
        if watcher.is_alive() and threading.current_thread() is not watcher:
            watcher.join(timeout=10)
        with lock:
            items = list(paused.values())
            paused.clear()
        for proc, created in items:
            _safe_resume(proc, created, psutil)
        _clear_suspended_state(state_file, me.pid)

    prev_handlers: dict[int, object] = {}
    resuming = False
    deferred: list[tuple[int, object]] = []

    def _raise_for_signal(signum: int, frame) -> None:
        prev = prev_handlers.get(signum)
        if signum == signal.SIGINT:
            if callable(prev) and prev is not signal.default_int_handler:
                prev(signum, frame)
            raise KeyboardInterrupt
        if callable(prev):
            prev(signum, frame)
        raise SystemExit(128 + signum)

    def _on_signal(signum: int, frame) -> None:
        if resuming:
            deferred.append((signum, frame))
            return
        _raise_for_signal(signum, frame)

    on_main = threading.current_thread() is threading.main_thread()
    if on_main:
        for sig in _managed_signals():
            try:
                prev_handlers[sig] = signal.getsignal(sig)
                signal.signal(sig, _on_signal)
            except (OSError, ValueError):
                pass

    atexit.register(resume_all)
    # (only with the real psutil: tests' fake processes must never meet a real guard)
    guard = (
        _start_resume_guard(state_file, me.pid, owner_created)
        if state_file is not None and psutil_module is None else None
    )
    try:
        sweep()
        first = len(paused)
        if rescan_s > 0:
            watcher.start()
        yield first
    finally:
        resuming = True
        try:
            resume_all()
        finally:
            atexit.unregister(resume_all)
            _stop_resume_guard(guard)
            for sig, prev in prev_handlers.items():
                with contextlib.suppress(OSError, ValueError):
                    signal.signal(sig, prev)
            resuming = False
        if deferred:
            _raise_for_signal(*deferred[0])


# Windows creation flags for the resume guard: no console, its own process group, and out of the
# launcher's job object when the job allows it (a killed tree must not take the guard with it).
_DETACHED_PROCESS = 0x00000008
_CREATE_NEW_PROCESS_GROUP = 0x00000200
_CREATE_BREAKAWAY_FROM_JOB = 0x01000000
_CREATE_NO_WINDOW = 0x08000000


def _start_resume_guard(state_file: Path, owner_pid: int, owner_created: float | None, popen=None):
    """Starts a small detached process (`python dev_throttle.py resume-guard ...`) that outlives a
    `--quiet` run killed without a chance to clean up (TerminateProcess, a tree kill): once the run's
    dev.py is gone it resumes what that run suspended (`resume_guard`). The run stops it when it
    resumes them itself. Returns the process, or None if it could not start (the state file and
    `resume_stale_builds` at the next dev.py start are the fallback)."""
    import subprocess

    popen = popen or subprocess.Popen
    cmd = [sys.executable, str(Path(__file__).resolve()), "resume-guard", str(owner_pid),
           repr(owner_created), str(state_file)]
    kwargs: dict = {"stdin": subprocess.DEVNULL, "stdout": subprocess.DEVNULL, "stderr": subprocess.DEVNULL,
                    "close_fds": True}
    if os.name == "nt":
        base = _DETACHED_PROCESS | _CREATE_NEW_PROCESS_GROUP | _CREATE_NO_WINDOW
        for flags in (base | _CREATE_BREAKAWAY_FROM_JOB, base):
            try:
                return popen(cmd, creationflags=flags, **kwargs)
            except OSError:
                continue
        return None
    try:
        return popen(cmd, start_new_session=True, **kwargs)
    except OSError:
        return None


def _stop_resume_guard(guard) -> None:
    if guard is None:
        return
    with contextlib.suppress(Exception):
        guard.kill()
    with contextlib.suppress(Exception):
        guard.wait(timeout=5)


def resume_guard(
    owner_pid: int, owner_created: float | None, state_file: Path, psutil_module=None,
    poll_s: float = 2.0, sleep: Callable[[float], None] = time.sleep,
) -> list[int]:
    """The resume guard's loop: waits while the owning dev.py lives and its state file is there;
    when the owner is gone with the file left behind, resumes the PIDs recorded there (as
    `resume_stale_builds`, which leaves them while another run holds the gpu lock, so it waits for
    that run too). Returns what it resumed."""
    psutil = psutil_module
    if psutil is None:
        try:
            import psutil
        except ImportError:
            return []
    while True:
        if not state_file.exists():
            return []
        data = _read_suspended_state(state_file)
        if data is not None and data.get("owner_pid") != owner_pid:
            return []  # another run's state now: its own guard and cleanup own it
        if not _pid_alive(psutil, owner_pid, owner_created):
            if not held_by_other(state_file.parent / "gpu.lock"):
                return resume_suspended_builds(psutil_module=psutil, state_file=state_file)
        sleep(poll_s)


def _watch_loop(stop: threading.Event, rescan_s: float, sweep: Callable[[], None]) -> None:
    while not stop.wait(rescan_s):
        sweep()


def resume_suspended_builds(
    psutil_module=None, state_file: Path | None = None, force: bool = False,
) -> list[int]:
    """Resumes any cargo/rustc/worktree-tool processes currently suspended (`STATUS_STOPPED`), plus
    any PIDs recorded in `state_file` whose owning `dev.py` is no longer running (or always when
    `force=True`). Returns the sorted list of resumed PIDs."""
    psutil = psutil_module
    if psutil is None:
        try:
            import psutil
        except ImportError:
            psutil = None
    if psutil is None:
        return []
    me = psutil.Process()
    own_tree: set[int] = {me.pid}
    try:
        own_tree.update(p.pid for p in me.parents())
    except Exception:
        pass
    resumed: set[int] = set()
    if state_file is not None and state_file.exists():
        data = _read_suspended_state(state_file)
        if data is not None:
            owner_pid = data.get("owner_pid")
            owner_created = data.get("owner_create_time")
            owner_live = (
                isinstance(owner_pid, int)
                and owner_pid != me.pid
                and _pid_alive(psutil, owner_pid, owner_created)
            )
            if force or not owner_live:
                for entry in data.get("pids") or ():
                    pid = entry.get("pid") if isinstance(entry, dict) else None
                    created = entry.get("create_time") if isinstance(entry, dict) else None
                    if not isinstance(pid, int) or pid in own_tree:
                        continue
                    try:
                        proc = psutil.Process(pid)
                    except Exception:
                        continue
                    status_fn = getattr(proc, "status", None)
                    if status_fn is None or _is_stopped(psutil, proc):
                        if _safe_resume(proc, created, psutil):
                            resumed.add(pid)
                with contextlib.suppress(OSError):
                    state_file.unlink()
    for proc in _build_tree(psutil) + _worktree_tools(psutil):
        if proc.pid in own_tree or proc.pid in resumed:
            continue
        if _in_own_tree(proc, own_tree):
            continue
        if _is_stopped(psutil, proc) and _safe_resume(proc, None, psutil):
            resumed.add(proc.pid)
    return sorted(resumed)


def resume_stale_builds(
    locks_dir: Path, psutil_module=None, check_gpu_lock: bool = True,
    out: Callable[[str], None] | None = None,
) -> list[int]:
    """Automatic startup recovery: if `suspended_builds.json` was left behind by a killed `--quiet`
    run (owner dead, and `gpu.lock` not held by another run when `check_gpu_lock=True`), resumes
    every stale suspended build/worktree-tool process and removes the state file. Fast O(1) no-op
    when no state file is present."""
    state_file = locks_dir / SUSPENDED_STATE
    if not state_file.exists():
        return []
    if check_gpu_lock and held_by_other(locks_dir / "gpu.lock"):
        return []
    psutil = psutil_module
    if psutil is None:
        try:
            import psutil
        except ImportError:
            psutil = None
    if psutil is None:
        return []
    data = _read_suspended_state(state_file)
    if data is not None:
        owner_pid = data.get("owner_pid")
        owner_created = data.get("owner_create_time")
        if isinstance(owner_pid, int) and owner_pid != os.getpid() and _pid_alive(psutil, owner_pid, owner_created):
            return []
    resumed = resume_suspended_builds(psutil_module=psutil, state_file=state_file)
    if resumed and out is not None:
        sample = ",".join(str(p) for p in resumed[:10])
        more = f",+{len(resumed) - 10}" if len(resumed) > 10 else ""
        out(f"DEV throttle: resumed {len(resumed)} stale suspended build/tool processes (pids {sample}{more})")
    return resumed


# The 9950X3D's second CCD (logical CPUs 16-31, 32 MB L3): builds and worktree tests go there while
# the game runs, so the V-cache CCD (0-15, 96 MB L3) and its cache stay the game's.
ASIDE_CPUS = tuple(range(16, 32))


@contextlib.contextmanager
def builds_aside(psutil_module=None, rescan_s: float = 2.0, cpus: tuple[int, ...] = ASIDE_CPUS,
                 lower: bool = True) -> Iterator[int]:
    """Loud runs: pins every build (`_build_tree`), worktree tool or test (`_worktree_tools`) and writer's Python
    (`_writer_pythons`) to
    `cpus` at the idle priority class for the duration, rescanning every `rescan_s` seconds for new
    ones, and gives each back all CPUs and its own priority class after. Nothing is paused, so writers' tests and gates keep
    going. This dev.py, its parents and everything it starts (the game) are spared. Yields how many
    were moved at the start. A no-op without psutil or with fewer CPUs than `cpus` names."""
    psutil = psutil_module
    if psutil is None:
        try:
            import psutil
        except ImportError:
            psutil = None
    if psutil is None or (psutil.cpu_count() or 0) <= max(cpus, default=0):
        yield 0
        return
    every = list(range(psutil.cpu_count()))
    idle = getattr(psutil, "IDLE_PRIORITY_CLASS", None) if lower else None
    me = psutil.Process()
    spared: set[int] = {me.pid}
    try:
        spared.update(p.pid for p in me.parents())
    except Exception:
        pass
    moved: dict[int, tuple[object, object]] = {}  # pid -> (process, its priority class before)
    lock = threading.Lock()

    def sweep() -> None:
        try:
            spared.update(c.pid for c in me.children(recursive=True))
        except Exception:
            pass
        for proc in _build_tree(psutil) + _worktree_tools(psutil) + _writer_pythons(psutil):
            if proc.pid in spared or proc.pid in moved:
                continue
            if _started_by(proc, me.pid):
                spared.add(proc.pid)
                continue
            try:
                before = proc.nice() if idle is not None else None
                proc.cpu_affinity(list(cpus))
                if idle is not None:
                    proc.nice(idle)
            except Exception:
                continue
            with lock:
                moved[proc.pid] = (proc, before)

    sweep()
    first = len(moved)
    stop = threading.Event()

    def loop() -> None:
        while not stop.wait(rescan_s):
            sweep()

    watcher = threading.Thread(target=loop, name="builds-aside", daemon=True)
    if rescan_s > 0:
        watcher.start()
    try:
        yield first
    finally:
        stop.set()
        if watcher.is_alive():
            watcher.join(timeout=10)
        with lock:
            procs = list(moved.values())
        for proc, before in procs:
            with contextlib.suppress(Exception):
                proc.cpu_affinity(every)
            if before is not None:
                # Its own priority class back (a gate left at idle crawled for the rest of its run).
                with contextlib.suppress(Exception):
                    proc.nice(before)


# Two opt-in ways to quiet the CPU for fps A/Bs (coordinator 2026-11-30 23:15; neither is on by default).
#
# ANYXBOXX_SPLIT_CCD=1: every game run (`dev.py` `_quiet`) pins this dev.py, so the launcher and the game it starts,
# to the V-cache CCD, and builds and worktree tools to the other CCD at their own priority (`builds_aside(lower=False)`),
# even with `locks/builds_free`. Measured on this PC (GetLogicalProcessorInformationEx, RelationCache, 2026-11-30):
# L3 96 MB on logical CPUs 0-15 (CCD0, V-cache), L3 32 MB on 16-31 (CCD1).
SPLIT_CCD_ENV = "ANYXBOXX_SPLIT_CCD"
# ANYXBOXX_FREEZE_BUILDS_FOR_FPS=1: gpud suspends builds and worktree tools (`builds_suspended`) while an --abab or
# --pair request measures, and resumes them when it stops measuring, the launch ends, or FREEZE_MAX_S passes.
FREEZE_ENV = "ANYXBOXX_FREEZE_BUILDS_FOR_FPS"
FREEZE_MAX_S = 300.0


def split_ccd() -> bool:
    return os.environ.get(SPLIT_CCD_ENV, "").strip() == "1"


def freeze_for_fps() -> bool:
    return os.environ.get(FREEZE_ENV, "").strip() == "1"


# ANYXBOXX_FREEZE_BUILDS_FOR_BOOT=1 (off by default): gpud suspends builds and worktree tools from a launch's start
# to its world (or FREEZE_MAX_S). Slow boots (45-150 s against 19-21 s) read the same 4.7 GB through dstorage at
# 50-66 MB/s instead of 200-245 (2026-12-01), on E: shared with cargo's targets. Left off: on C: (01:20 on) boots took
# 18-25 s beside 2-6 rustc cores once the game's files were read once, 48-112 s while they were still cold (disk reads
# 90-105 MB/s against 2-12); gpud_9's 150 s was a python at 21-23 cores (`_writer_pythons`), not a build.
FREEZE_BOOT_ENV = "ANYXBOXX_FREEZE_BUILDS_FOR_BOOT"


def freeze_for_boot() -> bool:
    return os.environ.get(FREEZE_BOOT_ENV, "").strip() == "1"


def l3_groups() -> list[tuple[int, tuple[int, ...]]]:
    """(L3 bytes, logical CPUs) per L3 cache, from GetLogicalProcessorInformationEx; empty off Windows or on error."""
    if os.name != "nt":
        return []
    import ctypes
    import struct
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    size = ctypes.c_ulong(0)
    kernel32.GetLogicalProcessorInformationEx(2, None, ctypes.byref(size))  # RelationCache
    buf = ctypes.create_string_buffer(size.value)
    if not size.value or not kernel32.GetLogicalProcessorInformationEx(2, buf, ctypes.byref(size)):
        return []
    raw, off, out = buf.raw, 0, []
    while off + 8 <= size.value:
        _, rec = struct.unpack_from("<II", raw, off)
        level, _, _, cache_bytes, _ = struct.unpack_from("<BBHII", raw, off + 8)
        mask, group = struct.unpack_from("<QH", raw, off + 40)
        if level == 3 and group == 0:
            out.append((cache_bytes, tuple(i for i in range(64) if mask >> i & 1)))
        off += rec or size.value
    return out


def ccd_cpus(groups=None) -> tuple[tuple[int, ...], tuple[int, ...]]:
    """(the V-cache CCD's logical CPUs: the largest L3, every other CCD's): from `l3_groups`, else 0-15 / 16-31."""
    groups = l3_groups() if groups is None else groups
    if len(groups) < 2:
        return tuple(range(16)), ASIDE_CPUS
    groups = sorted(groups, key=lambda g: -g[0])
    return groups[0][1], tuple(sorted(c for _, cpus in groups[1:] for c in cpus))


@contextlib.contextmanager
def game_on_vcache(psutil_module=None, cpus: tuple[int, ...] | None = None) -> Iterator[tuple[int, ...] | None]:
    """With ANYXBOXX_SPLIT_CCD=1: this process (so the launcher and the game it starts, which inherit it) on the
    V-cache CCD's CPUs, and its own affinity back after. Yields the CPUs, or None when off."""
    psutil = psutil_module
    if psutil is None and split_ccd():
        try:
            import psutil
        except ImportError:
            psutil = None
    if not split_ccd() or psutil is None:
        yield None
        return
    cpus = cpus if cpus is not None else ccd_cpus()[0]
    me = psutil.Process()
    before = me.cpu_affinity()
    me.cpu_affinity(list(cpus))
    try:
        yield tuple(cpus)
    finally:
        with contextlib.suppress(Exception):
            me.cpu_affinity(before)


class FpsFreeze:
    """ANYXBOXX_FREEZE_BUILDS_FOR_FPS: builds suspended while `want(True)` holds, resumed on `want(False)`, `close()`
    or FREEZE_MAX_S after the freeze began (the watchdog: a request stuck measuring frees the builds). The resume
    guard of `builds_suspended` resumes them too if gpud dies."""

    def __init__(self, state_file: Path | None, suspend=None, clock=time.monotonic, out=print,
                 max_s: float | None = None):
        self.suspend = suspend or (lambda: builds_suspended(state_file=state_file))
        self.clock = clock
        self.out = out
        self.max_s = FREEZE_MAX_S if max_s is None else max_s
        self.ctx = None
        self.since: float | None = None
        self.spent = False

    def want(self, on: bool) -> None:
        if on and self.ctx is None and not self.spent:
            self.ctx = self.suspend()
            n = self.ctx.__enter__()
            self.since = self.clock()
            self.out(f"DEV gpud: {n} build/tool processes suspended while the fps request measures "
                     f"({FREEZE_ENV})")
        elif self.ctx is not None and (not on or self.clock() - self.since >= self.max_s):
            if on:
                self.spent = True
                self.out(f"DEV gpud: builds resumed: frozen {self.max_s:.0f} s (watchdog)")
            self.close()
        if not on:
            self.spent = False

    def close(self) -> None:
        ctx, self.ctx = self.ctx, None
        if ctx is not None:
            ctx.__exit__(None, None, None)


def below_normal_priority() -> None:
    if os.name == "nt":
        import ctypes

        kernel32 = ctypes.windll.kernel32
        kernel32.SetPriorityClass(kernel32.GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS)


def disk_free_gb(path: Path) -> float:
    return shutil.disk_usage(path).free / 1e9


GAME_COMMIT_GB = 40.0
WRITER_COMMIT_GB = 45.0
COMMIT_WAIT_S = 360.0
COMMIT_POLL_S = 5.0
COMMIT_SAY_S = 30.0
PREEMPTED_DIR = "preempted"
PREEMPTED_LOG = "preempted.log"
GIB = float(1 << 30)


def game_commit_gb() -> float:
    """The free commit a game launch needs (`ANYXBOXX_GAME_COMMIT_GB`, default GAME_COMMIT_GB)."""
    try:
        return float(os.environ.get("ANYXBOXX_GAME_COMMIT_GB", GAME_COMMIT_GB))
    except ValueError:
        return GAME_COMMIT_GB


WRITER_PHYS_GB = 16.0
GAME_PHYS_GB = 12.0


def _env_gb(name: str, default: float) -> float:
    try:
        return float(os.environ.get(name, default))
    except ValueError:
        return default


def writer_phys_gb() -> float:
    """The free physical RAM a new build, test or gate needs to start while a game run holds the gpu
    lock (`ANYXBOXX_WRITER_PHYS_GB`, default WRITER_PHYS_GB; 0 turns the check off)."""
    return _env_gb("ANYXBOXX_WRITER_PHYS_GB", WRITER_PHYS_GB)


def game_phys_gb() -> float:
    """The free physical RAM a game launch needs (`ANYXBOXX_GAME_PHYS_GB`, default GAME_PHYS_GB;
    0 forces a launch anyway)."""
    return _env_gb("ANYXBOXX_GAME_PHYS_GB", GAME_PHYS_GB)


def commit_free_gb() -> float | None:
    """The commit the machine can still hand out (commit limit minus commit charge), in GiB; None
    off Windows. Suspending a process gives none back: only its exit does."""
    status = _memory_status()
    return None if status is None else status.ullAvailPageFile / GIB


def phys_free_gb() -> float | None:
    """Free physical RAM (available: free plus standby), in GiB; None off Windows."""
    status = _memory_status()
    return None if status is None else status.ullAvailPhys / GIB


def _memory_status():
    if os.name != "nt":
        return None
    import ctypes

    class MemoryStatusEx(ctypes.Structure):
        _fields_ = [
            ("dwLength", ctypes.c_ulong), ("dwMemoryLoad", ctypes.c_ulong),
            ("ullTotalPhys", ctypes.c_ulonglong), ("ullAvailPhys", ctypes.c_ulonglong),
            ("ullTotalPageFile", ctypes.c_ulonglong), ("ullAvailPageFile", ctypes.c_ulonglong),
            ("ullTotalVirtual", ctypes.c_ulonglong), ("ullAvailVirtual", ctypes.c_ulonglong),
            ("ullAvailExtendedVirtual", ctypes.c_ulonglong),
        ]

    status = MemoryStatusEx()
    status.dwLength = ctypes.sizeof(status)
    if not ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(status)):
        return None
    return status


def held_by_other(path: Path) -> bool:
    """Whether someone holds the lock file `path` (a `hold_first_free` set of one) right now."""
    try:
        fd = os.open(str(path), os.O_RDWR)
    except OSError:
        return False
    try:
        if _try_lock(fd):
            _unlock(fd)
            return False
        return True
    finally:
        os.close(fd)


def room_short(
    gpu_lock: Path, need_gb: float = WRITER_COMMIT_GB,
    free_fn: Callable[[], float | None] | None = None, phys_fn: Callable[[], float | None] | None = None,
) -> str | None:
    """Why a new build, test or gate may not start now (a game run holds `gpu_lock` and free commit
    is under `need_gb` or free physical RAM under `writer_phys_gb()`), or None."""
    free = (free_fn or commit_free_gb)()
    phys = (phys_fn or phys_free_gb)()
    need_phys = writer_phys_gb()
    short = []
    if free is not None and free < need_gb:
        short.append(f"commit free is {free:.1f} GB (need {need_gb:g} GB to start)")
    if phys is not None and phys < need_phys:
        short.append(f"RAM free is {phys:.1f} GB (need {need_phys:g} GB to start)")
    if not short or not held_by_other(gpu_lock):
        return None
    return " and ".join(short)


def wait_for_game_room(
    gpu_lock: Path, name: str, need_gb: float = WRITER_COMMIT_GB,
    free_fn: Callable[[], float | None] | None = None, poll_s: float | None = None,
    sleep: Callable[[float], None] = time.sleep, out: Callable[[str], None] = print,
    phys_fn: Callable[[], float | None] | None = None,
) -> float:
    """Builds, tests and gates: waits while a game run holds `gpu_lock` and free commit is under
    `need_gb` (two programs over the commit limit kill the game with 0x8007000E) or free physical
    RAM under `writer_phys_gb()` (the game is trimmed and crawls). Ends when the run lets the lock
    go, as before. Returns the seconds waited."""
    poll_s = COMMIT_POLL_S if poll_s is None else poll_s
    t0 = time.monotonic()
    said = None
    while True:
        why = room_short(gpu_lock, need_gb, free_fn, phys_fn)
        if why is None:
            break
        now = time.monotonic()
        if said is None or now - said >= 60:
            out(f"DEV {name}: waiting: a game run holds the gpu lock and {why}")
            said = now
        sleep(poll_s)
    waited = time.monotonic() - t0
    if said is not None:
        out(f"DEV {name}: going on after waiting {waited:.0f}s for the game run")
    return waited


# (gpud) While a launch is refused for want of free RAM and requests wait, gpud keeps `gpud_wants_ram` fresh in the
# locks dir; new builds, tests and gates wait for it to go (coordinator 2026-11-30 22:00: 9 of 22 launches refused in
# an hour while builds took the RAM; the game must win it). Even with `builds_free`. A marker older than
# WANT_RAM_FRESH_S is a gpud that died; a writer waits at most WANT_RAM_MAX_S (RAM held by something else).
WANT_RAM = "gpud_wants_ram"
WANT_RAM_FRESH_S = 30.0
WANT_RAM_MAX_S = 900.0
WANT_RAM_POLL_S = 2.0


def want_ram(locks_dir: Path, need_gb: float, free_gb: float | None, queued: int) -> None:
    """gpud: its launch waits for `need_gb` of free RAM with `queued` requests waiting."""
    locks_dir.mkdir(parents=True, exist_ok=True)
    tmp = locks_dir / f"{WANT_RAM}.{os.getpid()}.tmp"
    tmp.write_text(json.dumps({"pid": os.getpid(), "need_gb": need_gb, "free_gb": free_gb, "queued": queued,
                               "at": time.time()}), encoding="utf-8")
    os.replace(tmp, locks_dir / WANT_RAM)


def clear_want_ram(locks_dir: Path) -> None:
    (locks_dir / WANT_RAM).unlink(missing_ok=True)


def gpud_wants_ram(locks_dir: Path, now: float | None = None) -> dict | None:
    """gpud's fresh `want_ram` marker, or None."""
    path = locks_dir / WANT_RAM
    try:
        age = (time.time() if now is None else now) - path.stat().st_mtime
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    return data if age <= WANT_RAM_FRESH_S else None


def wait_for_gpud_ram(locks_dir: Path, name: str, out: Callable[[str], None] = print,
                      sleep: Callable[[float], None] = time.sleep, clock: Callable[[], float] = time.monotonic,
                      max_s: float | None = None, wants=None) -> float:
    """A new build, test or gate: waits while gpud waits for free RAM to launch (`want_ram`), at most `max_s`.
    Returns the seconds waited."""
    max_s = WANT_RAM_MAX_S if max_s is None else max_s
    wants = wants or (lambda: gpud_wants_ram(locks_dir))
    t0 = clock()
    said = None
    while True:
        w = wants()
        if w is None:
            break
        now = clock()
        if now - t0 >= max_s:
            out(f"DEV {name}: going on: gpud has waited for free RAM over {max_s:.0f} s (not builds holding it)")
            return now - t0
        if said is None or now - said >= 60:
            free = w.get("free_gb")
            out(f"DEV {name}: waiting: gpud's launch needs {w.get('need_gb')} GB of free RAM "
                f"({'?' if free is None else f'{free:.1f}'} GB free, {w.get('queued')} request(s) queued); the game "
                "goes first")
            said = now
        sleep(WANT_RAM_POLL_S)
    waited = clock() - t0
    if said is not None:
        out(f"DEV {name}: going on after waiting {waited:.0f}s for gpud's launch")
    return waited


CARD_TESTS_DIR = "card_tests"
# (gpud) A test run waiting for the gpu lock leaves `card_waiting/<pid>`: gpud, which holds the lock for its whole
# life, ends its game at the next session boundary and lets the tests run (`card_waiting`).
CARD_WAITING_DIR = "card_waiting"


def card_marker(locks_dir: Path, pid: int) -> Path:
    return locks_dir / CARD_TESTS_DIR / str(pid)


def _psutil():
    try:
        import psutil
        return psutil
    except ImportError:
        return None


def marker_text(name: str, pid: int, psutil_module=None) -> str:
    """A card_tests/card_waiting marker's text: the run's name and its process's create time, so a marker a killed
    run left behind is not taken for whatever process Windows later gives the same pid."""
    ps = psutil_module or _psutil()
    created = None
    if ps is not None:
        with contextlib.suppress(Exception):
            created = _proc_create_time(ps.Process(pid))
    return f"{name}\n" + (f"created={created!r}\n" if created is not None else "")


def marker_created(text: str) -> float | None:
    for line in text.splitlines():
        if line.startswith("created="):
            with contextlib.suppress(ValueError):
                return float(line[len("created="):])
    return None


def marker_owner(psutil, pid: int, text: str, need_dev_py: bool = False):
    """The live process that wrote this marker, or None: same pid AND the create time it recorded (a marker without
    one cannot be checked and counts as stale); with `need_dev_py`, its command line also runs tools/dev.py (it is
    about to be killed)."""
    created = marker_created(text)
    if created is None or psutil is None:
        return None
    try:
        proc = psutil.Process(pid)
    except Exception:
        return None
    actual = _proc_create_time(proc)
    if actual is None or abs(actual - created) > 1.0:
        return None
    if need_dev_py:
        try:
            cmd = [str(c).replace("\\", "/").lower() for c in proc.cmdline()]
        except Exception:
            return None
        if not any(c.endswith("dev.py") for c in cmd):
            return None
    return proc


@contextlib.contextmanager
def card_tests(
    locks_dir: Path, gpu_lock: Path, name: str, poll_s: float | None = None,
    sleep: Callable[[float], None] = time.sleep, out: Callable[[str], None] = print,
    pid: int | None = None,
) -> Iterator[float]:
    """Test runs (they make devices on the card): leaves this process's marker, then checks the
    gpu lock; while someone else holds it, takes the marker away and waits (no time limit), so no
    test device meets a game run. The marker is written before the check, and a game run looks for
    markers after taking the lock (`clear_card_tests`): one of the two always sees the other.
    Yields the seconds waited; the marker goes when the tests end."""
    poll_s = COMMIT_POLL_S if poll_s is None else poll_s
    marker = card_marker(locks_dir, os.getpid() if pid is None else pid)
    marker.parent.mkdir(parents=True, exist_ok=True)
    waiting = locks_dir / CARD_WAITING_DIR / marker.name
    t0 = time.monotonic()
    said = None
    text = marker_text(name, int(marker.name))
    while True:
        marker.write_text(text, encoding="utf-8")
        if not held_by_other(gpu_lock):
            break
        with contextlib.suppress(OSError):
            marker.unlink()
        with contextlib.suppress(OSError):
            waiting.parent.mkdir(parents=True, exist_ok=True)
            waiting.write_text(text, encoding="utf-8")
        now = time.monotonic()
        if said is None or now - said >= 60:
            out(f"DEV {name}: waiting for the gpu lock: a game run holds the card and tests make devices "
                f"on it ({now - t0:.0f}s)")
            said = now
        sleep(poll_s)
    with contextlib.suppress(OSError):
        waiting.unlink()
    waited = time.monotonic() - t0
    if said is not None:
        out(f"DEV {name}: the gpu lock is free after {waited:.0f}s; tests start")
    try:
        yield waited
    finally:
        with contextlib.suppress(OSError):
            marker.unlink()


def card_waiting(locks_dir: Path, pid_alive: Callable[[int], bool] | None = None, sub: str = CARD_WAITING_DIR,
                 psutil_module=None) -> list[int]:
    """The pids of live test runs waiting for the gpu lock (`sub=CARD_TESTS_DIR`: running); stale markers go. A
    marker counts only while its pid is the process that wrote it (`marker_owner`: same create time), not a reused
    pid (gpud would hand over the card for a waiter that never comes)."""
    if pid_alive is None:
        ps = psutil_module or _psutil()
        if ps is None:
            pid_alive = lambda pid: True  # noqa: E731
        else:
            def pid_alive(pid: int) -> bool:
                try:
                    text = (locks_dir / sub / str(pid)).read_text(encoding="utf-8", errors="replace")
                except OSError:
                    return False
                return marker_owner(ps, pid, text) is not None
    out = []
    try:
        markers = sorted((locks_dir / sub).iterdir())
    except OSError:
        return out
    for m in markers:
        try:
            pid = int(m.name)
        except ValueError:
            continue
        if pid_alive(pid):
            out.append(pid)
        else:
            with contextlib.suppress(OSError):
                m.unlink()
    return out


def clear_card_tests(
    locks_dir: Path, what: str, psutil_module=None, out: Callable[[str], None] = print,
    wait_s: float = 15.0,
) -> int:
    """Inside the gpu lock, before the card is used: kills the tests of every live card-test marker
    (`card_tests`; its dev.py lives on and retries after the run, `preempt`), waits up to `wait_s`
    for them to exit, and drops stale markers. A marker is live only while its pid is still the dev.py that wrote
    it (`marker_owner`: recorded create time and a tools/dev.py command line): a pid Windows reused for another
    program (a browser, an editor, another job's cargo) is never touched. Returns how many test trees were stopped."""
    folder = locks_dir / CARD_TESTS_DIR
    try:
        markers = sorted(folder.iterdir())
    except OSError:
        return 0
    psutil = psutil_module
    if psutil is None:
        try:
            import psutil
        except ImportError:
            psutil = None
    me = os.getpid() if psutil is None else psutil.Process().pid
    stopped = 0
    for marker in markers:
        try:
            pid = int(marker.name)
        except ValueError:
            continue
        if pid == me:
            continue
        try:
            text = marker.read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue
        owner = marker_owner(psutil, pid, text, need_dev_py=True)
        if owner is None:
            with contextlib.suppress(OSError):
                marker.unlink()
            continue
        try:
            procs = owner.children(recursive=True)
            label = " ".join(owner.cmdline()[1:])[:120]
        except Exception:
            continue
        out(f"DEV {what}: stopping the tests of pid {pid} ({label or text.splitlines()[0]}): "
            f"they make devices on the card; its dev.py retries after the run")
        preempt(Tree(pid, pid, procs, label=f"card tests: {label}"), locks_dir, what)
        with contextlib.suppress(Exception):
            psutil.wait_procs(procs, timeout=wait_s)
        with contextlib.suppress(OSError):
            marker.unlink()
        stopped += 1
    return stopped


def preempt_marker(locks_dir: Path, pid: int) -> Path:
    return locks_dir / PREEMPTED_DIR / str(pid)


def take_preempted(locks_dir: Path, pid: int | None = None) -> str | None:
    """The marker a game run left when it killed this dev.py's builds or tests (its text), removed;
    None when there is none."""
    marker = preempt_marker(locks_dir, os.getpid() if pid is None else pid)
    try:
        text = marker.read_text(encoding="utf-8")
    except OSError:
        return None
    with contextlib.suppress(OSError):
        marker.unlink()
    return text.strip() or "preempted"


@dataclass
class Tree:
    """Builds and tests one writer started: `owner` is its dev.py (which retries), or None for a
    cargo started by hand (then `procs` is that cargo and what it started)."""

    owner: int | None
    root: int
    procs: list = field(default_factory=list)
    commit_gb: float = 0.0
    label: str = ""


def _private_gb(proc) -> float:
    try:
        mem = proc.memory_info()
    except Exception:
        return 0.0
    return float(getattr(mem, "private", getattr(mem, "vms", 0))) / GIB


def _is_dev_py(proc) -> bool:
    try:
        return any(os.path.basename(arg).lower() == "dev.py" for arg in proc.cmdline()[1:])
    except Exception:
        return False


def build_trees(psutil, me: int) -> list[Tree]:
    """Running builds and worktree tests grouped by the dev.py that started them (or by their top
    cargo), leaving out `me` and everything it started."""
    found: dict[int, object] = {}
    for proc in _build_tree(psutil) + _worktree_tools(psutil):
        found.setdefault(proc.pid, proc)
    trees: dict[tuple[str, int], Tree] = {}
    for proc in found.values():
        try:
            parents = proc.parents()
        except Exception:
            continue
        if proc.pid == me or any(p.pid == me for p in parents):
            continue
        owner = next((p for p in parents if _is_dev_py(p)), None)
        if owner is not None:
            key = ("dev", owner.pid)
            if key not in trees:
                try:
                    procs = owner.children(recursive=True)
                except Exception:
                    continue
                trees[key] = Tree(owner.pid, owner.pid, procs, label=" ".join(owner.cmdline()[1:])[:120])
            continue
        top = proc
        for parent in parents:
            if parent.pid not in found:
                break
            top = parent
        key = ("cargo", top.pid)
        if key not in trees:
            try:
                procs = [top, *top.children(recursive=True)]
                label = " ".join(top.cmdline())[:120]
            except Exception:
                continue
            trees[key] = Tree(None, top.pid, procs, label=label)
    for tree in trees.values():
        tree.commit_gb = sum(_private_gb(p) for p in tree.procs)
    return sorted(trees.values(), key=lambda t: t.commit_gb, reverse=True)


def preempt(tree: Tree, locks_dir: Path, by: str) -> None:
    """Kills `tree`'s processes (its dev.py lives on), marks its dev.py preempted, and logs it."""
    for proc in tree.procs:
        with contextlib.suppress(Exception):
            proc.kill()
    stamp = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    entry = {"at": stamp, "by": by, "owner": tree.owner, "root": tree.root,
             "commit_gb": round(tree.commit_gb, 1), "what": tree.label}
    (locks_dir / PREEMPTED_DIR).mkdir(parents=True, exist_ok=True)
    if tree.owner is not None:
        preempt_marker(locks_dir, tree.owner).write_text(json.dumps(entry) + "\n", encoding="utf-8")
    with (locks_dir / PREEMPTED_LOG).open("a", encoding="utf-8") as log:
        log.write(json.dumps(entry) + "\n")


class _SlotHog:
    """Holds every build slot that comes free (`grab`) until `release`: no new build starts."""

    def __init__(self, locks_dir: Path, tag: str) -> None:
        self.paths = [locks_dir / f"build{i}.lock" for i in range(build_slots())]
        self.tag = tag
        self.held: dict[Path, int] = {}
        locks_dir.mkdir(parents=True, exist_ok=True)

    def grab(self) -> None:
        for path in self.paths:
            if path in self.held:
                continue
            fd = os.open(str(path), os.O_CREAT | os.O_RDWR)
            if _try_lock(fd):
                _stamp(fd, self.tag)
                self.held[path] = fd
            else:
                os.close(fd)

    def release(self) -> None:
        for fd in self.held.values():
            _unlock(fd)
            os.close(fd)
        self.held.clear()


@dataclass
class Room:
    free_gb: float | None
    need_gb: float
    waited_s: float = 0.0
    preempted: int = 0


def make_room(
    locks_dir: Path, what: str, need_gb: float | None = None, wait_s: float = COMMIT_WAIT_S,
    psutil_module=None, free_fn: Callable[[], float | None] = commit_free_gb, poll_s: float = COMMIT_POLL_S,
    sleep: Callable[[float], None] = time.sleep, out: Callable[[str], None] = print,
) -> Room:
    """Before a game launch (the caller holds the gpu lock, so `wait_for_game_room` holds new
    writers back): with under `need_gb` of commit free, waits up to `wait_s` for running builds
    and worktree tests to finish while holding every build slot that frees up, then kills the
    trees holding the most (`preempt`) until enough is free. Off Windows or without psutil it only
    reads what is free."""
    need = game_commit_gb() if need_gb is None else need_gb
    free = free_fn()
    room = Room(free, need)
    if free is None or free >= need:
        return room
    psutil = psutil_module
    if psutil is None:
        try:
            import psutil
        except ImportError:
            return room
    me = psutil.Process().pid
    hog = _SlotHog(locks_dir, f"commit-{what}")
    t0 = time.monotonic()
    said = None
    try:
        trees = build_trees(psutil, me)
        while free is not None and free < need and trees and time.monotonic() - t0 < wait_s:
            hog.grab()
            now = time.monotonic()
            if said is None or now - said >= COMMIT_SAY_S:
                held = sum(t.commit_gb for t in trees)
                out(f"DEV {what}: commit free {free:.1f} GB, need {need:g}: waiting for {len(trees)} builds/tests "
                    f"({held:.1f} GB) to finish, new ones held back ({now - t0:.0f}s of {wait_s:.0f}s)")
                said = now
            sleep(poll_s)
            free = free_fn()
            trees = build_trees(psutil, me)
        room.waited_s = time.monotonic() - t0
        for tree in trees:
            if free is None or free >= need:
                break
            out(f"DEV {what}: preempting {tree.label or tree.root} (pid {tree.owner or tree.root}, "
                f"{tree.commit_gb:.1f} GB of commit); its dev.py retries after the run")
            preempt(tree, locks_dir, what)
            room.preempted += 1
            free = _settled_free(free, free_fn, sleep)
    finally:
        hog.release()
    room.free_gb = free
    return room


def _settled_free(before: float, free_fn: Callable[[], float | None], sleep: Callable[[float], None]) -> float | None:
    """Free commit once a kill has given it back (up to about 5 s)."""
    free = free_fn()
    for _ in range(10):
        if free is None or free > before + 0.5:
            break
        sleep(0.5)
        free = free_fn()
    return free


if __name__ == "__main__":
    if len(sys.argv) == 5 and sys.argv[1] == "resume-guard":
        created = None if sys.argv[3] == "None" else float(sys.argv[3])
        resume_guard(int(sys.argv[2]), created, Path(sys.argv[4]))
