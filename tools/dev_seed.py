"""A cold cargo target never builds from scratch (Kyle, 2026-11-30: a gate on an emptied target took 65 min).

`dev.py build|test|gate` call `seed` first: when the worktree's `third_party/victory/target/<profile>` has no
`deps`, it is copied from the warmest target there is (exp/train's worktree, then exp/next's), without the
`incremental` folders (large, and rebuilt from the copied outputs), with robocopy's 16 threads; mtimes are kept, so
cargo rebuilds only the crates whose sources differ. The copy is said and timed. It holds cargo's own build-directory
locks of the source profile (`CARGO_LOCKS`) meanwhile, so it never copies a target train is building into (cargo
there waits, "Blocking waiting for file lock"), and waits for a build that holds them."""

from __future__ import annotations

import contextlib
import os
import subprocess
import time
from pathlib import Path
from typing import Callable, Iterator

import dev_throttle

# Seeding copies tens of GB: not below this much free space (the build itself then needs dev_throttle.MIN_FREE_GB).
SEED_MIN_FREE_GB = 100.0
SOURCES = ("train", "next")
# The files cargo locks in a profile folder while it builds there.
CARGO_LOCKS = (".cargo-lock", ".cargo-build-lock")
LOCK_WAIT_S = 1800.0


@contextlib.contextmanager
def cargo_locks(profile_dir: Path, timeout_s: float = LOCK_WAIT_S, out=print, poll_s: float = 2.0,
                sleep=time.sleep, clock=time.monotonic) -> Iterator[bool]:
    """Holds cargo's build locks of `profile_dir` (each that exists); waits while a build holds one. Yields False
    when they were not all taken in `timeout_s` (then nothing is held)."""
    fds: list[int] = []
    began, said = clock(), None
    try:
        for name in CARGO_LOCKS:
            path = profile_dir / name
            if not path.exists():
                continue
            fd = os.open(str(path), os.O_RDWR)
            fds.append(fd)
            while not dev_throttle._try_lock(fd):
                if clock() - began >= timeout_s:
                    raise TimeoutError
                if said is None:
                    out(f"DEV seed: {profile_dir} is being built (cargo holds {name}): waiting for it")
                    said = clock()
                sleep(poll_s)
        yield True
    except TimeoutError:
        yield False
    finally:
        for fd in fds:
            dev_throttle._unlock(fd)
            os.close(fd)


def warm(target: Path, profile: str) -> bool:
    """Whether `target` holds built crates for `profile`."""
    deps = target / profile / "deps"
    try:
        return any(deps.iterdir())
    except OSError:
        return False


def source_for(repo_root: Path, profile: str) -> Path | None:
    """The warmest target to copy: exp/train's worktree, then exp/next's (never the worktree itself)."""
    for name in SOURCES:
        tree = repo_root.parent / name
        if tree.resolve() == repo_root.resolve():
            continue
        target = tree / "third_party" / "victory" / "target"
        if warm(target, profile):
            return target
    return None


def robocopy(src: Path, dest: Path) -> bool:
    """`src` into `dest` (both folders) without `incremental` folders; robocopy's exit codes under 8 are success."""
    cmd = ["robocopy", str(src), str(dest), "/E", "/MT:16", "/R:1", "/W:1", "/XD", "incremental",
           "/XF", *CARGO_LOCKS, ".cargo-artifact-lock", "/NFL", "/NDL", "/NJH", "/NJS", "/NP"]
    return subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False).returncode < 8


def seed(repo_root: Path, profiles: list[str], free_gb: Callable[[Path], float], out=print,
         copy: Callable[[Path, Path], bool] = robocopy, clock=time.monotonic, locks=None) -> list[str]:
    """Copies each of `profiles` whose target is cold from the warmest target; the profiles seeded."""
    target = repo_root / "third_party" / "victory" / "target"
    done = []
    for profile in profiles:
        if warm(target, profile):
            continue
        src = source_for(repo_root, profile)
        if src is None:
            out(f"DEV seed: target/{profile} is cold and no warm target (train, next) has it: building from scratch")
            continue
        free = free_gb(repo_root)
        if free < SEED_MIN_FREE_GB:
            out(f"DEV seed: target/{profile} is cold but only {free:.0f} GB is free (seeding needs "
                f"{SEED_MIN_FREE_GB:.0f}): building from scratch")
            continue
        out(f"DEV seed: target/{profile} is cold: copying it from {src / profile} (no incremental/) before building")
        t0 = clock()
        (target / profile).mkdir(parents=True, exist_ok=True)
        with (locks or cargo_locks)(src / profile, out=out) as held:
            if not held:
                out(f"DEV seed: {src / profile} stayed locked by a build: building from scratch")
                continue
            ok = copy(src / profile, target / profile)
        if not (target / "CACHEDIR.TAG").exists() and (src / "CACHEDIR.TAG").exists():
            (target / "CACHEDIR.TAG").write_bytes((src / "CACHEDIR.TAG").read_bytes())
        out(f"DEV seed: target/{profile} {'seeded' if ok else 'seed FAILED (building on what was copied)'} in "
            f"{clock() - t0:.0f} s")
        if ok:
            done.append(profile)
    return done


def profiles_for(cmd: str, args) -> list[str]:
    """The target profiles a dev.py command builds."""
    if cmd in ("test", "gate"):
        return ["debug"]
    if getattr(args, "both", False):
        return ["release", "diag"]
    if getattr(args, "diag", False):
        return ["diag"]
    return [getattr(args, "profile", None) or "release"]


def enabled() -> bool:
    return os.environ.get("ANYXBOXX_SEED") != "0"
