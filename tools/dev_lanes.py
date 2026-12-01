"""Two games on the card at once (`ANYXBOXX_LANES=2`, #503 round 16): gpud (lane 1) starts a second gpud (lane 2,
`dev.py gpud --lane 2`) that serves only requests that measure nothing, while fps questions keep lane 1.

- Lane 2 lives in `serve/lane2/`: its own status.json, history.jsonl, inbox (VICTORY_SERVE_DIR), stop file, bin
  snapshots, logs (`<gpud dev>/lane2/gpud_N.log`) and snaps. `queue/` and `results/` there are junctions to the main
  ones: a request is claimed by renaming it (`.json` to `.taken`), which only one lane can win.
- Which requests (`lane2_ok`): `ask --lane 1|2` decides; otherwise a request that asks for evidence (snaps, a
  timeline, a grep, a trainer script, `--until`) and measures nothing (no measure, --abab, --pair, --clean-exit, no
  frame/boot grep, no restart switch about loading). Unsure goes to lane 1.
- Lane 1 leaves lane 2's requests to it while lane 2 takes requests, unless lane 1 has nothing else; neither lane
  launches the group the other one is serving.
- Lane 2's game: its own VICTORY_CACHE_DIR (`cache_lane2`: the shader cache shared through a junction, the pipeline
  library and title images hard links to lane 1's, so neither writes the other's library), its own save copy (as
  every launch), on the second CCD under ANYXBOXX_SPLIT_CCD; no gpu lock, no build freezes, no RAM wait that holds
  builds back.
- Lane 2 launches only while lane 1 (gpud) is alive and has not paused it: lane 1 pauses it (`pause` file) before it
  hands the card to card tests and waits for its game to end. Lane 2 stops when lane 1 goes or starts again
  (`--reload-tools`); lane 1 starts a new one.
"""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

import dev_serve

LANES_ENV = "ANYXBOXX_LANES"
LANE_ENV = "ANYXBOXX_LANE"
LANE2 = "lane2"
PAUSE = "pause"
HELD = "held"
SHARED = ("queue", "results")
# Lane 2 ends a base launch after this long with nothing of its own queued (an idle game would only load the card).
IDLE_S = 45.0
# Lane 1 waits at most this long for lane 2's game to end before it hands the card to card tests.
PAUSE_WAIT_S = 300.0
# Lane 2 stops once lane 1 has been gone this long.
LANE1_GONE_S = 60.0
LOOK_S = 2.0
# Lane 1 starts lane 2 at most once in this many seconds, and stops starting it after SPAWN_MAX starts in SPAWN_WINDOW_S.
SPAWN_GAP_S = 60.0
SPAWN_MAX = 4
SPAWN_WINDOW_S = 1800.0
# Lane 2's states that take no request (lane 1 then serves lane 2's requests itself).
NOT_TAKING = ("lane 2 paused", "lane 2 waiting for RAM", "stopped", "lane 2 stopping")
PERF_RE = re.compile(r"fps|pacing|hitch|stutter|frame ?time|prep|boot|load_rate|dstorage|first frame|world_s|\bms\b",
                     re.I)
LOAD_SWITCH_RE = re.compile(r"LOAD|BOOT|DSTORAGE|PREWARM|EAGER|CACHE|WARM", re.I)
GAME_STATES = ("starting", "boot", "settling", "serving", "exiting", "holding", "idle")


# The free physical RAM (GB) lane 2 needs before it launches (`ANYXBOXX_LANE2_PHYS_GB`): a game's working set
# (24.5 GB on 2026-12-01, private 30 GB) and room left for lane 1's game and the builds. This PC has 64 GB (61.4
# usable) and 12.5 GB available with one game and 4 rustc running, so lane 2 waits ("lane 2 waiting for RAM") rather
# than trim both games.
LANE2_PHYS_GB = 36.0


def lane2_phys_gb() -> float:
    try:
        return float(os.environ.get("ANYXBOXX_LANE2_PHYS_GB") or LANE2_PHYS_GB)
    except ValueError:
        return LANE2_PHYS_GB


def lanes() -> int:
    """2 with ANYXBOXX_LANES=2, else 1."""
    return 2 if os.environ.get(LANES_ENV, "").strip() == "2" else 1


def this_lane() -> int:
    """2 in the lane-2 gpud (and the game it starts), else 1."""
    return 2 if os.environ.get(LANE_ENV, "").strip() == "2" else 1


def lane_root(main: Path) -> Path:
    return main / LANE2


def main_root(root: Path) -> Path:
    return root.parent if root.name == LANE2 else root


def lane2_ok(req: dict) -> bool:
    """Whether lane 2 may serve `req` (see the module doc)."""
    lane = str(req.get("lane") or "").strip()
    if lane in ("1", "2"):
        return lane == "2"
    sess = req.get("session") or {}
    if req.get("abab") or req.get("pair") or sess.get("pair") or float(req.get("measure_s") or 0) > 0:
        return False
    if sess.get("clean_exit") or PERF_RE.search(str(req.get("grep") or "")):
        return False
    if any(LOAD_SWITCH_RE.search(k) for k in (sess.get("restart") or {})):
        return False
    return bool(req.get("snap") or int(req.get("snaps") or 0) > 0 or sess.get("snaps_at") or req.get("timeline")
                or req.get("grep") or req.get("script") or sess.get("until"))


def _link_dir(link: Path, target: Path) -> None:
    """`link` a directory junction to `target` (Windows), else a symlink."""
    if link.exists() or link.is_symlink():
        return
    target.mkdir(parents=True, exist_ok=True)
    if os.name == "nt":
        import _winapi
        _winapi.CreateJunction(str(target), str(link))
    else:
        link.symlink_to(target, target_is_directory=True)


def setup_lane2(main: Path) -> Path:
    """Lane 2's serve folder, with `queue/` and `results/` linked to the main ones."""
    root = lane_root(main)
    (root / HELD).mkdir(parents=True, exist_ok=True)
    for name in SHARED:
        _link_dir(root / name, main / name)
    return root


def main_cache() -> Path:
    return Path(os.environ.get("LOCALAPPDATA", "")) / "victory" / "cache"


def _same_file(a: Path, b: Path) -> bool:
    try:
        return os.path.samefile(a, b)
    except OSError:
        return False


def lane2_cache(src: Path | None = None, dest: Path | None = None) -> Path:
    """Lane 2's VICTORY_CACHE_DIR, brought up to lane 1's: `shaders/` a junction to lane 1's (files named by their
    hash, written whole); every file of `pipelines/` and `images/` a hard link to lane 1's, made again when lane 1
    saved a new one (a save renames a new file over the old: lane 2's save renames over its own link, never lane 1's
    file); folders under them copied once."""
    src = src or main_cache()
    dest = dest or src.with_name("cache_lane2")
    dest.mkdir(parents=True, exist_ok=True)
    if (src / "shaders").is_dir():
        _link_dir(dest / "shaders", src / "shaders")
    for sub in ("pipelines", "images"):
        if not (src / sub).is_dir():
            continue
        (dest / sub).mkdir(exist_ok=True)
        for f in (src / sub).iterdir():
            to = dest / sub / f.name
            if f.is_dir():
                if not to.exists():
                    shutil.copytree(f, to)
                continue
            if to.exists() and _same_file(f, to):
                continue
            try:
                to.unlink(missing_ok=True)
                os.link(f, to)
            except OSError:
                if not to.exists():
                    shutil.copy2(f, to)
    return dest


def status(root: Path) -> dict | None:
    """A lane's status when it wrote it lately (`dev_serve.server_alive`), else None."""
    return dev_serve.server_alive(root)


_seen: dict[str, tuple[float, dict | None]] = {}


def _cached(main: Path, now: float | None, ttl_s: float) -> dict | None:
    """Lane 2's status (`status`), read at most every `ttl_s`."""
    now = time.time() if now is None else now
    key = str(main)
    at, st = _seen.get(key, (float("-inf"), None))
    if now - at > ttl_s:
        st = status(lane_root(main))
        _seen[key] = (now, st)
    return st


def lane2_taking(main: Path, now: float | None = None, ttl_s: float = 2.0) -> dict | None:
    """Lane 2's status while it takes requests, else None."""
    st = _cached(main, now, ttl_s)
    if st is None or str(st.get("state") or "").startswith(NOT_TAKING):
        return None
    return st


def lane2_has_game(main: Path, now: float | None = None, ttl_s: float = 2.0) -> bool:
    """Whether lane 2's game runs now (lane 1's answers say so for the time they measured)."""
    return has_game(_cached(main, now, ttl_s))


def has_game(st: dict | None) -> bool:
    """Whether a lane's status says its game runs (or is about to)."""
    state = str((st or {}).get("state") or "")
    return bool(st) and not state.startswith(("lane 2 paused", "lane 2 idle", "lane 2 waiting", "stopped"))


def session_key(st: dict | None) -> list | None:
    """The group key (as status.json writes it) a lane's group launch serves, else None."""
    sess = (st or {}).get("session") or {}
    return sess.get("key") if sess.get("kind") == "group" else None


def paused(root: Path) -> bool:
    return (main_root(root) / LANE2 / PAUSE).exists()


def pause_lane2(main: Path, out=print, wait_s: float = PAUSE_WAIT_S, sleep=time.sleep, clock=time.monotonic) -> float:
    """Asks lane 2 to pause and waits (at most `wait_s`) until no lane-2 game runs; the seconds waited."""
    root = lane_root(main)
    if not root.is_dir():
        return 0.0
    (root / PAUSE).write_text("card tests\n", encoding="utf-8")
    began = clock()
    while has_game(status(root)) and clock() - began < wait_s:
        sleep(LOOK_S)
    waited = clock() - began
    if has_game(status(root)):
        out(f"DEV gpud: lane 2's game still runs after {waited:.0f} s; handing the card over anyway")
    elif waited >= LOOK_S:
        out(f"DEV gpud: lane 2 paused after {waited:.0f} s")
    return waited


def resume_lane2(main: Path) -> None:
    (lane_root(main) / PAUSE).unlink(missing_ok=True)


def held_by_lane2(main: Path) -> set[str]:
    """Request ids lane 2 holds (`held/<id>`) while it is alive: lane 1's `recover` leaves them."""
    root = lane_root(main)
    if not (root / HELD).is_dir() or status(root) is None:
        return set()
    return {p.name for p in (root / HELD).iterdir()}


def mark_held(root: Path, rid: str) -> None:
    (root / HELD).mkdir(parents=True, exist_ok=True)
    (root / HELD / rid).write_text("", encoding="utf-8")


def clear_held(root: Path) -> list[str]:
    """Lane 2 at its start: its marks of requests no longer taken; the ids still taken (its own to recover)."""
    mine = []
    for p in sorted((root / HELD).glob("*")) if (root / HELD).is_dir() else []:
        if (main_root(root) / "queue" / f"{p.name}.taken").exists():
            mine.append(p.name)
        else:
            p.unlink(missing_ok=True)
    return mine


class Spawner:
    """Lane 1's starts of lane 2 (`dev.py gpud --lane 2`, the same command line), at most one in SPAWN_GAP_S and
    SPAWN_MAX in SPAWN_WINDOW_S."""

    def __init__(self, main: Path, log: Path, argv: list[str] | None = None, popen=None, clock=time.monotonic,
                 out=print):
        self.main, self.log, self.out, self.clock = main, log, out, clock
        self.argv = list(argv if argv is not None else sys.argv)
        self.popen = popen or (lambda cmd, env, log: subprocess.Popen(
            cmd, env=env, stdout=log, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL))
        self.starts: list[float] = []
        self.proc = None
        self.gave_up = False

    def command(self) -> list[str]:
        argv = [a for a in self.argv]
        return [sys.executable, "-u", *argv, "--lane", "2"]

    def ensure(self) -> bool:
        """Starts lane 2 when none is alive; whether one was started."""
        if self.gave_up or lanes() < 2 or (self.main / "stop").exists():
            return False
        root = lane_root(self.main)
        if status(root) is not None or (self.proc is not None and self.proc.poll() is None):
            return False
        now = self.clock()
        self.starts = [t for t in self.starts if now - t < SPAWN_WINDOW_S]
        if self.starts and now - self.starts[-1] < SPAWN_GAP_S:
            return False
        if len(self.starts) >= SPAWN_MAX:
            self.gave_up = True
            self.out(f"DEV gpud: lane 2 started {SPAWN_MAX} times in {SPAWN_WINDOW_S / 60:.0f} min; not again "
                     f"(log {self.log})")
            return False
        self.starts.append(now)
        self.log.parent.mkdir(parents=True, exist_ok=True)
        env = {**os.environ, LANE_ENV: "2"}
        handle = open(self.log, "a", encoding="utf-8")  # noqa: SIM115 - the child keeps it
        self.proc = self.popen(self.command(), env, handle)
        self.out(f"DEV gpud: lane 2 started (pid {getattr(self.proc, 'pid', '?')}; log {self.log})")
        return True


def status_line(main: Path, now: float | None = None) -> str | None:
    """`gpud --status`: lane 2's state and what it served in the last hour, or None when it never ran."""
    root = lane_root(main)
    if not root.is_dir():
        return None
    st = status(root)
    raw = dev_serve.read_json(root / "status.json") or {}
    now = time.time() if now is None else now
    served = 0
    try:
        import json
        with open(root / "history.jsonl", encoding="utf-8") as f:
            for line in f:
                if '"kind": "request"' in line and float(json.loads(line).get("t") or 0) >= now - 3600:
                    served += 1
    except (OSError, ValueError):
        pass
    sess = raw.get("session") or {}
    return (f"lane 2: {'alive' if st else 'NOT RUNNING'} pid={raw.get('pid')} state={raw.get('state')} "
            f"launch={raw.get('launch')} build={sess.get('label')} current={raw.get('current')}; served last 1 h "
            f"{served}" + ("; PAUSED for card tests" if (root / PAUSE).exists() else ""))
