"""`dev.py gpud`: the one GPU owner (AnyXboxX-coord/planning/workflow_v2.md). Jobs never take the gpu lock; they
queue requests (`dev.py ask`) and carry on. One daemon holds dev.py's gpu file lock for its whole life and is the only
thing that launches the game.

Sessions. The daemon keeps the base session running: the newest train build, `house_spawn`, fast boot, the launcher
profile plus `serve/base.env` (one `VICTORY_X=V` a line; the coordinator adds each KEEP there), the idle-camera nudge.
Live requests are served in it with no boot (dev_serve.Server: switches, teleports, snaps, measure, grep). A session
request names what needs a launch of its own: `build` (train or a worktree path), `save`, `restart` switches
(restart-only or shader-key), `until`/`seconds`. Queued session requests with the same (build, save, restart set) are
one group: one launch serves them all, each with its own live steps, then the next group runs, or the base session
comes back. An ABAB of a restart switch is two groups (OFF, ON), back to back.

Order. Every request has a priority (PRIORITIES, default visual; the coordinator may bump one ahead of all) and is
FIFO within it. The base session serves live requests in that order and ends when the first queued request is a
session request. A group session takes only its own group's requests.

Binaries. The game runs from a snapshot: `serve/bin/<label>-<hash>/target/release/victory.exe` (+ pdb; the launcher
runs it with CARGO_TARGET_DIR=<snapshot>/target and -SkipBuild), so `dev.py build` in train or a worktree never meets a
locked exe. The build's own launcher runs in place (it needs its repo around it; a script is not locked by a run); a
copy of it is kept in the snapshot for the record. A
newer train build (its exe unchanged for STABLE_S) is taken at the next session boundary, or after `swap_idle_s` of an
idle base session; status says when one is waiting.

Results. `serve/results/<id>.json` and `serve/results/<id>/` (result.json, PNGs, grep.txt). A session request's
answer waits for its launch to end (it carries the launch's numbers: boot_s, settled_s, fps); meanwhile its live part is
in `results/<id>/partial.json`. A request in hand (`queue/<id>.taken`) when the daemon or the game stops is answered
as failed with the reason; queued ones stay queued.

Safety. A driver reset, a hang (hang watch stall, DEVICE_HUNG) or a device removed ends the launch, answers the
requests in hand as failed and stops the daemon (status `stopped`, with the reason) for the coordinator to look at.
A game that crashes without any of those (an unhandled exception in one job's build, out of memory, an exit code) only
fails the request in hand ("game died: ...") and the rest of that launch's group ("game died in group with <id>");
the daemon carries on. The group's still-queued requests get one more launch of that build and restart set; a second
crash fails them and any later request for the same build snapshot and set until it is rebuilt or the set changes
(`Ledger`). The base session crashing BASE_CRASHES_MAX times in a row stops the daemon.

Fairness. Live requests are served only in the base session, so a stream of session requests could starve them: a
boundary picks the base session when the first queued request is live, when a live request has waited LIVE_MAX_WAIT_S,
or after MAX_GROUPS_IN_ROW group launches in a row while one waits (`choose`). A session request the coordinator
bumped beats these rules: the base session takes no more live requests and the next launch is its group.

Caps. A launch has a time cap (a group: its seconds + --group-cap-s + its requests' worst cases + boots; the base:
--recycle-s + 300). A request is taken only when its worst case (`worst_s`: every phase's own timeout plus its
measure) ends before the cap with EXIT_MARGIN_S to spare; one that does not fit waits for the next launch of its kind,
so the cap never cuts a request.

Unknown settings. A live request naming a setting (`set`/`unset`) the base session's build does not know (its name is
not in the snapshot's exe, or the game refused it with "no setting is called") is not failed: it stays queued, marked
`deferred` (keeping its place), until a train build that knows every name it names is taken (`release_deferred` at each
session boundary). An idle base session ends as soon as a waiting train build knows a deferred request's names. A
request no train build has known for DEFER_MAX_S is failed. `--status` lists the deferred ones.

Empty launches. A group launch that ends with no request served (the cap, a world that never came, no end line) is
counted per (build snapshot, restart set); after EMPTY_MAX such launches in a row the group's requests are failed with
the launches' logs, as after two crashes, until it is rebuilt or the set changes.
"""

from __future__ import annotations

import contextlib
import hashlib
import json
import os
import re
import shutil
import statistics
import threading
import time
from dataclasses import dataclass
from pathlib import Path

import dev_abab
import dev_early
import dev_fold
import dev_gpudstat
import dev_hold
import dev_lanes
import dev_serve
import dev_session
import dev_throttle
import dev_timeline
import dev_until

PRIORITIES = ("fps", "visual", "diag")
RANK = {"fps": 0, "visual": 1, "diag": 2}
BUMPED = -2
AGED = -1
STABLE_S = 60.0
KEEP_BINS = 4
BOOT_EST_S = 45.0
LIVE_EST_S = 8.0
SETTLE_EST_S = 20.0
LIVE_MAX_WAIT_S = 600.0
# Aging: a request queued this long goes ahead of every priority and skips the group hold (`urgent`), so with an
# hour of queue (24 at most, `ask`) nothing waits much past an hour.
AGE_S = 2400.0
MAX_GROUPS_IN_ROW = 3
# Batching on a timeout (Kyle, 2026-11-30 18:10): a group launch (~45-50 s of boot, settle and exit) waits until its
# group holds GROUP_MIN requests, or every job in it is at its queue cap (it can add no more), or its oldest has waited
# GROUP_HOLD_S; a bumped request skips the wait. Live requests and ready groups are served meanwhile.
# `gpud --group-hold-s 0` turns it off.
GROUP_MIN = 3
GROUP_HOLD_S = 600.0
# Once the game was asked to exit, the launch is killed when the exit's pipeline library save is in the log (the
# results are collected and the game state is throwaway; the teardown after it took 5-7 s of every exit, 14.5 min in
# 6 h), or after EXIT_KILL_S without one. `ask --clean-exit` keeps its launch's own exit.
EXIT_KILL_S = 4.0
EXIT_SAVED = "host pipeline library saved"
# How long a stop waits for a group launch's served requests to reach their --seconds, --snaps-at and --until.
STOP_GRACE_S = 300.0
BASE_CRASHES_MAX = 3
EXIT_MARGIN_S = 60.0
EMPTY_MAX = 2
# A launch refused for want of free RAM (dev.RoomRefused) is tried again the moment free RAM is back over the launch
# floor (polled every RAM_POLL_S; it was a fixed 30 s wait), or after RAM_RETRY_S to pick again.
RAM_RETRY_S = 300.0
RAM_POLL_S = 2.0
# status.json is rewritten this often while a launch makes room and boots (`heartbeat`); well under ALIVE_S.
HEARTBEAT_S = 5.0
# A session whose machine stays under this much free commit for COMMIT_FLOOR_S is ended before Windows runs out
# (one ran at 1.5 GB free, 2026-11-30); `ANYXBOXX_COMMIT_FLOOR_GB` sets it, 0 turns the watchdog off.
COMMIT_FLOOR_GB = 2.5
COMMIT_FLOOR_S = 10.0


def commit_floor_gb() -> float:
    try:
        return float(os.environ.get("ANYXBOXX_COMMIT_FLOOR_GB", COMMIT_FLOOR_GB))
    except ValueError:
        return COMMIT_FLOOR_GB
DEFER_MAX_S = 6 * 3600.0
UNKNOWN_RE = re.compile(r"no setting is called (VICTORY_\w+)")
# Game deaths that mean the card itself is in trouble (dev.py DEATH_LINES tokens): gpud stops on these.
GPU_FATAL_DEATHS = ("device_removed", "host_gpu_failure")
DEFAULT_TRAIN = Path(os.environ.get("ANYXBOXX_TRAIN_WT", "E:/Gta6/AnyXboxX-wt/train"))


class GpudError(ValueError):
    """A request, base.env or build the daemon cannot use."""


def read_base_env(path: Path) -> dict[str, str]:
    """`serve/base.env`: `VICTORY_X=V` lines (blank lines and `#` comments skipped); {} when there is none."""
    if not path.is_file():
        return {}
    out: dict[str, str] = {}
    for n, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        key, sep, value = line.partition("=")
        key = key.strip()
        if not sep or not key.startswith("VICTORY_") or not key.replace("_", "").isalnum() or not key.isupper():
            raise GpudError(f"{path}:{n}: {raw!r} is not VICTORY_NAME=value")
        out[key] = value.strip().strip("'\"")
    return out


def never_wanted_hold(overrides: dict[str, str], out) -> dev_hold.Hold | None:
    """Every launch holds never wanted between its requests (`dev_hold`): the wanted HUD and police would pollute the
    PNGs and numbers. It needs the trainer's direct rows (VICTORY_TRAINER_DIRECT=1, base.env)."""
    if overrides.get("VICTORY_TRAINER_DIRECT", "").strip() != "1":
        return None
    return dev_hold.Hold(out)


def launch_overrides(base_env: dict[str, str], cli: dict[str, str], restart: dict[str, str]) -> dict[str, str]:
    """What a launch runs with on top of the launcher profile: base.env, then gpud's --override, then the group's
    restart switches (later wins)."""
    return {**base_env, **cli, **restart}


def build_dir(build: str | None, train: Path = DEFAULT_TRAIN) -> Path:
    """The worktree a request's `build` names: train (the default) or a worktree path."""
    if not build or build == "train":
        return train
    p = Path(build)
    if not (p / "tools" / "lancer_victory.ps1").is_file():
        raise GpudError(f"--build {build}: not a worktree (no tools/lancer_victory.ps1)")
    return p.resolve()


def stale_build(build: Path, head_time: float, profile: str = "release") -> str | None:
    """Why a worktree's victory.exe cannot stand for its branch (gpud snapshots the exe as it is and builds
    nothing): missing, or older than the branch's last commit (`head_time`, seconds). None when it can.
    rtport, 2026-11-30: a worktree's exe seeded from main on Nov 26 was launched 8 times for native-RT
    requests; it logged no `frame pacing:` line, so gpud never saw the world and served nothing."""
    exe = exe_of(build, profile)
    if not exe.is_file():
        return f"{exe} does not exist: run `python tools/dev.py build` in {build} first"
    if exe.stat().st_mtime < head_time:
        return (f"{exe} is older than {build}'s last commit: run `python tools/dev.py build` there first "
                "(gpud launches the exe as it is)")
    return None


def tree_of(req: dict, train: Path = DEFAULT_TRAIN) -> tuple[Path, bool]:
    """A session request's build tree, and whether it is train (`dev_fold`)."""
    build = (req.get("session") or {}).get("build")
    path = build_dir(build, train)
    same = str(path.resolve()).lower() == str(train.resolve()).lower() if path.exists() else False
    return path, (build in (None, "", "train")) or same


def is_session(req: dict) -> bool:
    return bool(req.get("session"))


def group_key(req: dict, train: Path = DEFAULT_TRAIN) -> tuple | None:
    """(build dir, save, restart switches) of a session request; None for a live one. A `--pair` launch
    (tools/dev_pair.py) adds its pair and launch: it never shares a launch."""
    s = req.get("session")
    if not s:
        return None
    build = str(build_dir(s.get("build"), train)).lower().replace("\\", "/")
    key = (build, s.get("save") or dev_serve.SERVE_SAVE, tuple(sorted((s.get("restart") or {}).items())))
    p = req.get("pair")
    return key + (f"pair {p['id']} {p['launch']}",) if p else key


def base_key(train: Path = DEFAULT_TRAIN, save: str = dev_serve.SERVE_SAVE) -> tuple:
    return (str(train.resolve() if train.exists() else train).lower().replace("\\", "/"), save, ())


def urgent(req: dict, now: float | None = None) -> bool:
    """Bumped by the coordinator, or aged: queued AGE_S or longer (19:45: requests waited 4 h while later fps ones
    went first). Either goes ahead of every priority and skips the group hold."""
    now = time.time() if now is None else now
    return bool(req.get("bumped")) or now - float(req.get("queued_at", now)) >= AGE_S


def rank(req: dict, now: float | None = None) -> tuple:
    """Bumped first (in the order they were bumped), then aged, then fps, visual, diag; FIFO within. (2026-11-30: a
    request bumped at 21:44 waited 45 min behind aged ones queued before it, both ranked "urgent" by queue time.)"""
    if req.get("bumped"):
        return (BUMPED, float(req.get("bumped_at") or req.get("queued_at", 0)), str(req.get("id", "")))
    level = AGED if urgent(req, now) else RANK.get(req.get("priority") or "visual", RANK["visual"])
    return (level, float(req.get("queued_at", 0)), str(req.get("id", "")))


def load_queue(root: Path, now: float | None = None) -> list[tuple[Path, dict]]:
    """The queued (not taken) requests, in serving order; deferred ones (`deferred`) are left out, and with two
    lanes those that are the other lane's (`lane_view`)."""
    now = time.time() if now is None else now
    out = []
    for path in dev_serve.queued(root):
        req = dev_serve.read_json(path)
        if req is not None and not req.get("deferred"):
            out.append((path, req))
    return lane_view(root, sorted(out, key=lambda pr: rank(pr[1], now)), now)


# The train worktree of this gpud (`run_daemon`): group keys in `lane_view`.
_TRAIN: list[Path] = [DEFAULT_TRAIN]


def _key_list(key: tuple) -> list:
    """A group key as status.json writes it (`session.key`)."""
    return json.loads(json.dumps([key[0], key[1], [list(x) for x in key[2]], *key[3:]]))


def lane_view(root: Path, q: list[tuple[Path, dict]], now: float | None = None) -> list[tuple[Path, dict]]:
    """The queue as this lane sees it (dev_lanes). Lane 2: only `lane2_ok` requests, not of the group lane 1's launch
    serves. Lane 1 with ANYXBOXX_LANES=2 while lane 2 takes requests: not the group lane 2 serves, and lane 2's
    requests only when nothing else is queued. Otherwise everything."""
    lane = dev_lanes.this_lane()
    if lane == 1 and dev_lanes.lanes() < 2:
        return q
    if lane == 2:
        other = dev_lanes.session_key(dev_serve.read_json(dev_lanes.main_root(root) / "status.json"))
        mine = [(p, r) for p, r in q if dev_lanes.lane2_ok(r)]
    else:
        st = dev_lanes.lane2_taking(root, now)
        if st is None:
            return q
        other = dev_lanes.session_key(st)
        own = [(p, r) for p, r in q if not dev_lanes.lane2_ok(r)]
        mine = own or q
    if other is None:
        return mine

    def theirs(r: dict) -> bool:
        if not is_session(r):
            return False
        try:
            return _key_list(group_key(r, _TRAIN[0])) == other
        except GpudError:
            return False
    return [(p, r) for p, r in mine if not theirs(r)]


def pick_live(root: Path, paths: list[Path]) -> list[Path]:
    """What the base session may take: live requests, in serving order; nothing while a bumped session request is
    first, so the session ends (`base_end`) instead of serving the whole live backlog ahead of it."""
    q = load_queue(root)
    if bumped_session_first(q):
        return []
    return [p for p, r in q if not is_session(r) and p in paths]


def bumped_session_first(q: list[tuple[Path, dict]], now: float | None = None) -> bool:
    """A bumped or aged (`urgent`) session request is first: it beats the live fairness rules (`choose`)."""
    return bool(q) and is_session(q[0][1]) and urgent(q[0][1], now)


def pick_group(root: Path, key: tuple, train: Path = DEFAULT_TRAIN) -> list[Path]:
    """What a group session may take: its own group's requests, in serving order."""
    out = []
    for p, r in load_queue(root):
        try:
            if group_key(r, train) == key:
                out.append(p)
        except GpudError:
            continue
    return out


def next_group(root: Path, train: Path = DEFAULT_TRAIN) -> tuple | None:
    """The group of the first session request in serving order, or None."""
    for _, r in load_queue(root):
        if is_session(r):
            try:
                return group_key(r, train)
            except GpudError:
                continue
    return None


def hold_of(root: Path, reqs: list[dict], now: float, hold_s: float) -> dict | None:
    """Why a group of queued session requests `reqs` waits for more before its launch (`GROUP_MIN`), or None when it
    may launch now: a bumped request, a --pair launch (none joins it), GROUP_MIN requests, every job in it at its
    queue cap, or its oldest has waited `hold_s`."""
    if hold_s <= 0 or any(urgent(r, now) or r.get("pair") for r in reqs) or len(reqs) >= GROUP_MIN:
        return None
    oldest = max(now - float(r.get("queued_at", now)) for r in reqs)
    if oldest >= hold_s:
        return None
    jobs = sorted({str(r.get("job") or "?") for r in reqs})
    if all(dev_serve.queue_full(root, j) for j in jobs):
        return None
    return {"requests": len(reqs), "jobs": jobs, "oldest_s": round(oldest), "left_s": round(hold_s - oldest)}


def held_groups(root: Path, train: Path = DEFAULT_TRAIN, now: float | None = None,
                hold_s: float | None = None) -> dict[tuple, dict]:
    """The session groups held back (`hold_of`), by group key."""
    now = time.time() if now is None else now
    hold_s = GROUP_HOLD_S if hold_s is None else hold_s
    groups: dict[tuple, list[dict]] = {}
    q = load_queue(root, now)
    for _, r in q:
        if not is_session(r):
            continue
        try:
            groups.setdefault(group_key(r, train), []).append(r)
        except GpudError:
            continue
    held = {k: h for k, reqs in groups.items() if (h := hold_of(root, reqs, now, hold_s)) is not None}
    if held and all(is_session(r) and _key_or_none(r, train) in held for _, r in q):
        # Nothing else to serve: holding would leave the card idle (3.6 of 60 min, 20:00-21:00), so the first group
        # in serving order goes now.
        held.pop(_key_or_none(q[0][1], train), None)
    return held


def _key_or_none(req: dict, train: Path) -> tuple | None:
    try:
        return group_key(req, train)
    except GpudError:
        return None


def serving(root: Path, train: Path = DEFAULT_TRAIN, now: float | None = None,
            hold_s: float | None = None) -> list[tuple[Path, dict]]:
    """The queue in serving order without the requests of held groups (`held_groups`)."""
    held = held_groups(root, train, now, hold_s)
    if not held:
        return load_queue(root, now)
    out = []
    for p, r in load_queue(root, now):
        try:
            if is_session(r) and group_key(r, train) in held:
                continue
        except GpudError:
            pass
        out.append((p, r))
    return out


def session_first(root: Path) -> bool:
    """Whether the first queued request (in serving order) is a session request: the base session gives way."""
    q = load_queue(root)
    return bool(q) and is_session(q[0][1])


def bad_requests(root: Path, train: Path = DEFAULT_TRAIN) -> list[tuple[Path, dict, str]]:
    """Queued session requests whose build cannot be used, or whose --until does not parse: answered as failed
    rather than left to block (or to crash `Group.of`)."""
    out = []
    for p, r in load_queue(root):
        if is_session(r):
            try:
                group_key(r, train)
                if r["session"].get("until"):
                    dev_until.parse_spec(r["session"]["until"])
            except (GpudError, dev_until.UntilError) as exc:
                out.append((p, r, str(exc)))
    return out


def fail_request(root: Path, req: dict, why: str, extra: dict | None = None) -> None:
    dev_serve.write_result(root, {"id": req["id"], "job": req.get("job"), "ok": False, "error": why, **(extra or {})})


def park_gpu_end(root: Path, why: str, log_path: Path, key: tuple | None, culprit: dict | None,
                 train: Path = DEFAULT_TRAIN) -> list[str]:
    """A launch ended in a driver reset, hang or device removed (gpud stops): its request is never launched again
    (2026-11-30 19:27: gpud restarted, took the same rtsafe request first and removed the device again). The request
    in hand (`culprit`) and, for a group launch (`key`), every queued request with the same session key (build, save,
    restart set) are answered as failed with `why` and the log, and moved to SERVE_DIR/parked (a job resubmits to try
    again). Live requests of a base session are left queued: only the one in hand is the suspect. The ids parked."""
    parked = root / "parked"
    parked.mkdir(parents=True, exist_ok=True)
    msg = (f"device removed or driver reset ({why}) in this request's launch; log {log_path}; parked in "
           f"{parked}, not launched again: resubmit to retry")
    done = []

    def park(req: dict, src: Path | None) -> None:
        old = dev_serve.read_json(root / "results" / f"{req['id']}.json") or {}
        fail_request(root, req, msg, {k: v for k, v in old.items() if k not in ("id", "job", "ok", "error")}
                     | {"parked": str(parked / f"{req['id']}.json"), "gpu_end": why, "log": str(log_path)})
        dev_serve.write_whole(parked / f"{req['id']}.json", json.dumps({**req, "parked_why": msg}, indent=1))
        if src is not None:
            src.unlink(missing_ok=True)
        (root / "queue" / f"{req['id']}.taken").unlink(missing_ok=True)
        done.append(req["id"])

    if culprit is not None:
        park(culprit, None)
    if key is not None:
        for p in sorted([*(root / "queue").glob("*.json"), *(root / "queue").glob("*.taken")]):
            r = dev_serve.read_json(p)
            if not r or r.get("id") in done or not is_session(r):
                continue
            try:
                same = group_key(r, train) == key
            except GpudError:
                continue
            if same:
                park(r, p)
    return done


# Settings a build does not know yet ----------------------------------------------------------------------------------


def named_settings(req: dict) -> list[str]:
    """The settings a live request sets or unsets."""
    return sorted(set(req.get("set") or {}) | set(req.get("unset") or []))


class Known:
    """Which setting names an exe holds (the settings table's names are string literals in it); one read of the exe
    for each batch of names it has not been asked about."""

    def __init__(self) -> None:
        self.seen: dict[tuple, bool] = {}

    def missing(self, exe: Path, names: list[str]) -> list[str]:
        try:
            st = exe.stat()
        except OSError:
            return list(names)
        tag = (str(exe), st.st_mtime_ns, st.st_size)
        new = [n for n in names if (tag, n) not in self.seen]
        if new:
            data = exe.read_bytes()
            for n in new:
                self.seen[(tag, n)] = n.encode() in data
        return [n for n in names if not self.seen[(tag, n)]]


def deferred(root: Path) -> list[tuple[Path, dict]]:
    """The deferred queued requests, oldest first."""
    out = []
    for path in dev_serve.queued(root):
        req = dev_serve.read_json(path)
        if req is not None and req.get("deferred"):
            out.append((path, req))
    return sorted(out, key=lambda pr: float(pr[1].get("queued_at", 0)))


def defer(root: Path, path: Path, req: dict, unknown: list[str], bin_name: str, refused: bool = False) -> None:
    """Puts `req` (queued at `path`, or taken) back in the queue as deferred: it waits for a train build that knows
    `unknown`. A refusal by the game also rules out `bin_name` itself (its exe may hold the name for another reason)."""
    d = dict(req.get("deferred") or {"since": time.time(), "refused_in": []})
    d["unknown"] = list(unknown)
    d["bin"] = bin_name
    if refused and bin_name not in d["refused_in"]:
        d["refused_in"] = [*d["refused_in"], bin_name]
    dest = root / "queue" / f"{req['id']}.json"
    dev_serve.write_whole(dest, json.dumps({**req, "deferred": d}, indent=1))
    if path != dest:
        path.unlink(missing_ok=True)


def release_deferred(root: Path, exe: Path, bin_name: str, known: Known, now: float | None = None,
                     ) -> tuple[list[str], list[str]]:
    """Clears the mark of each deferred request the train build `exe` (snapshot `bin_name`) knows every name of;
    fails those no build has known for DEFER_MAX_S. (released ids, failed ids)."""
    now = time.time() if now is None else now
    released, failed = [], []
    for path, req in deferred(root):
        d = req["deferred"]
        if not known.missing(exe, named_settings(req)) and bin_name not in d.get("refused_in", []):
            req.pop("deferred")
            dev_serve.write_whole(path, json.dumps(req, indent=1))
            released.append(req["id"])
        elif now - float(d.get("since", now)) >= DEFER_MAX_S:
            fail_request(root, req, f"no train build knew {', '.join(d.get('unknown') or [])} in "
                                    f"{DEFER_MAX_S / 3600:.0f} h (last {d.get('bin')}): merge it into train and resubmit")
            path.unlink(missing_ok=True)
            failed.append(req["id"])
    return released, failed


def waiting_knows(root: Path, exe: Path, known: Known) -> list[str]:
    """The deferred requests whose names `exe` (a waiting train build) holds."""
    return [r["id"] for _, r in deferred(root) if not known.missing(exe, named_settings(r))]


def only_unknown(result: dict) -> list[str]:
    """The unknown setting names when every refusal of a request is "no setting is called", else []."""
    refused = result.get("refused") or []
    names = [UNKNOWN_RE.search(x) for x in refused]
    return sorted({m.group(1) for m in names if m}) if refused and all(names) else []


# Binaries ------------------------------------------------------------------------------------------------------------


def exe_of(build: Path, profile: str = "release") -> Path:
    return build / "third_party" / "victory" / "target" / profile / "victory.exe"


def stable(exe: Path, now: float | None = None) -> bool:
    """An exe that exists and has not changed for STABLE_S (a build still linking it is not taken)."""
    now = time.time() if now is None else now
    try:
        return now - exe.stat().st_mtime >= STABLE_S
    except OSError:
        return False


def signature(build: Path, profile: str = "release") -> str:
    """Hash of the exe and launcher a snapshot of `build` would hold."""
    h = hashlib.sha256()
    for f in (exe_of(build, profile), build / "tools" / "lancer_victory.ps1"):
        with open(f, "rb") as fh:
            for chunk in iter(lambda: fh.read(1 << 20), b""):
                h.update(chunk)
    return h.hexdigest()[:12]


def label_of(build: Path, train: Path = DEFAULT_TRAIN) -> str:
    return "train" if str(build).lower().replace("\\", "/") == str(train).lower().replace("\\", "/") else build.name


def snapshot(build: Path, bin_root: Path, label: str, profile: str = "release") -> Path:
    """`bin_root/<label>-<hash>/`: the build's victory.exe (+ pdb) under target/<profile>/ and its launcher under
    tools/, copied once (a `ready` file marks a whole copy). Run it with CARGO_TARGET_DIR=<snapshot>/target."""
    exe = exe_of(build, profile)
    if not exe.is_file():
        raise GpudError(f"{exe} does not exist: build {build} first")
    dest = bin_root / f"{label}-{signature(build, profile)}"
    if (dest / "ready").is_file():
        return dest
    tmp = dest.with_name(dest.name + ".tmp")
    shutil.rmtree(tmp, ignore_errors=True)
    (tmp / "target" / profile).mkdir(parents=True)
    (tmp / "tools").mkdir()
    shutil.copy2(exe, tmp / "target" / profile / "victory.exe")
    if exe.with_suffix(".pdb").is_file():
        shutil.copy2(exe.with_suffix(".pdb"), tmp / "target" / profile / "victory.pdb")
    shutil.copy2(build / "tools" / "lancer_victory.ps1", tmp / "tools" / "lancer_victory.ps1")
    (tmp / "ready").write_text(json.dumps({"from": str(build), "copied": time.time()}), encoding="utf-8")
    shutil.rmtree(dest, ignore_errors=True)
    os.replace(tmp, dest)
    return dest


# (round 18) The first boot of a new snapshot took 42 s at the median against 20 s for later boots of the same one
# (gpud's boot lines, 2026-12-01 21:00-03:10: 22 first boots, 16 over 35 s; 31 later, 2 over 35 s), at the same
# load. Each first boot made a new ~295 MB folder in %LOCALAPPDATA%/D3DSCache (the driver's shader cache, one per
# program path: 60 such folders in 6 h, 70 GB in all): the driver compiled every pipeline again for the new path.
# With ANYXBOXX_FIXED_EXE_PATH=1 (or a `fixed_exe_path` file in the serve folder, read at each launch) every launch
# runs from one path, `<bins>/_run/` (hard links to the snapshot's files), so that cache is the same one each time.
# The boot lines say `exe_path` fixed; `gpud --status` compares first boots both ways.
FIXED_EXE_ENV = "ANYXBOXX_FIXED_EXE_PATH"
FIXED_EXE_FILE = "fixed_exe_path"
RUN_DIR = "_run"


def launch_dir(bin_root: Path, bin_dir: Path, out=print) -> Path:
    """The folder a launch of the snapshot `bin_dir` runs from: `bin_dir`, or with ANYXBOXX_FIXED_EXE_PATH=1
    `<bin_root>/_run` holding hard links to its files (copies across volumes), others there removed. `bin_dir` when
    that cannot be done (a file still held)."""
    if os.environ.get(FIXED_EXE_ENV, "").strip() != "1" and not (bin_root.parent / FIXED_EXE_FILE).exists():
        return bin_dir
    run = bin_root / RUN_DIR
    try:
        files = {f.relative_to(bin_dir) for f in bin_dir.rglob("*") if f.is_file() and f.name != "ready"}
        for old in [f for f in run.rglob("*") if f.is_file()] if run.is_dir() else []:
            if old.relative_to(run) not in files:
                old.unlink()
        for rel in sorted(files):
            src, dest = bin_dir / rel, run / rel
            if dest.exists() and os.path.samefile(src, dest):
                continue
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.unlink(missing_ok=True)
            try:
                os.link(src, dest)
            except OSError:
                shutil.copy2(src, dest)
    except OSError as exc:
        out(f"DEV gpud: {FIXED_EXE_ENV}: {run} not brought up to {bin_dir.name} ({exc}); launching from the snapshot")
        return bin_dir
    return run


def prune(bin_root: Path, keep: set[Path], n: int = KEEP_BINS) -> list[Path]:
    """Removes all but the newest `n` snapshots (never one in `keep`); the removed ones."""
    snaps = sorted((p for p in bin_root.glob("*") if (p / "ready").is_file()), key=lambda p: p.stat().st_mtime,
                   reverse=True)
    gone = []
    for p in snaps[n:]:
        if p.resolve() in {k.resolve() for k in keep}:
            continue
        shutil.rmtree(p, ignore_errors=True)
        gone.append(p)
    return gone


@dataclass
class Bins:
    """The snapshot each build runs from, and the train build waiting to be taken."""

    root: Path
    train: Path = DEFAULT_TRAIN
    profile: str = "release"
    current_train: Path | None = None

    def for_build(self, build: Path) -> Path:
        """The snapshot to launch `build` from; for train, a newer stable build replaces the one in use (callers
        ask only at a session boundary). Train's exe being linked at the daemon's start: its newest snapshot."""
        if label_of(build, self.train) != "train":
            return snapshot(build, self.root, label_of(build, self.train), self.profile)
        if self.current_train is None:
            if stable(exe_of(self.train, self.profile)):
                self.current_train = snapshot(self.train, self.root, "train", self.profile)
            else:
                old = sorted(self.root.glob("train-*/ready"), key=lambda p: p.stat().st_mtime)
                if not old:
                    raise GpudError(f"{exe_of(self.train, self.profile)} is being built and no train snapshot exists")
                self.current_train = old[-1].parent
        elif self.pending() is not None:
            self.current_train = snapshot(self.train, self.root, "train", self.profile)
        return self.current_train

    def next_train(self) -> tuple[Path, str] | None:
        """(exe, snapshot name) the next base launch runs: a waiting train build, else the one in use; None before
        the first train launch."""
        if self.current_train is None:
            return None
        sig = self.pending()
        if sig is not None:
            return exe_of(self.train, self.profile), f"train-{sig}"
        return self.current_train / "target" / self.profile / "victory.exe", self.current_train.name

    def pending(self) -> str | None:
        """The newer train build's hash when train's exe differs from the snapshot in use and is stable."""
        exe = exe_of(self.train, self.profile)
        if self.current_train is None or not stable(exe):
            return None
        try:
            sig = signature(self.train, self.profile)
        except OSError:
            return None
        return None if self.current_train.name.endswith(sig) else sig


# Status --------------------------------------------------------------------------------------------------------------


def estimate_s(req: dict) -> float:
    """Rough serving time of one request (for ETAs)."""
    t = LIVE_EST_S + 2.0 * dev_serve.snap_count(req) + float(req.get("measure_s") or 0)
    if req.get("timeline"):
        t += dev_timeline.total_s(req["timeline"])
    if (req.get("settle") or "") != "none" and (dev_serve.teleports(req.get("script")) or req.get("steady_s")):
        t += SETTLE_EST_S
    if req.get("abab"):
        t += dev_abab.estimate_s(req["abab"])
    s = req.get("session") or {}
    return t + float(s.get("seconds") or 0)


def etas(root: Path, current_key: tuple | None, train: Path = DEFAULT_TRAIN) -> list[dict]:
    """The queue in serving order, each with a rough start time from now: live requests in the base session, each
    session group with a boot, and a boot back to the base after groups."""
    q = load_queue(root)
    out = []
    t = 0.0
    key = current_key
    for _, r in q:
        try:
            k = group_key(r, train)
        except GpudError:
            k = ("?",)
        if k is None:
            if key is not None and key != base_key(train):
                t += BOOT_EST_S
                key = base_key(train)
        elif k != key:
            t += BOOT_EST_S
            key = k
        out.append({"id": r["id"], "job": (r.get("job") or "?") + (f" for {r['for']}" if r.get("for") else ""), "priority": "bumped" if r.get("bumped") else r.get("priority"),
                    "kind": "session" if k is not None else "live",
                    "waited_s": round(time.time() - float(r.get("queued_at", time.time()))), "eta_s": round(t)})
        t += estimate_s(r)
    return out


def status_lines(root: Path, train: Path = DEFAULT_TRAIN, last: int = 5) -> list[str]:
    st = dev_serve.read_json(root / "status.json") or {}
    alive = dev_serve.server_alive(root) is not None or (st.get("daemon") == "gpud" and st.get("state") in (
        "switching", "copying") and time.time() - float(st.get("updated", 0)) <= dev_serve.ALIVE_S)
    sess = st.get("session") or {}
    lines = [
        f"gpud: {'alive' if alive else 'NOT RUNNING'} pid={st.get('pid')} state={st.get('state')}"
        + (f" stopped: {st['stopped']}" if st.get("stopped") else ""),
        f"session: {sess.get('kind', '?')} build={sess.get('label')} bin={sess.get('bin')} save={sess.get('save')} "
        f"restart={sess.get('restart') or {}} launch={st.get('launch')} up={st.get('elapsed_s')}s "
        f"world_at={st.get('world_at')} current={st.get('current')} phase={st.get('phase')}",
    ]
    if st.get("train_pending"):
        lines.append(f"train build {st['train_pending']} waiting: taken at the next session boundary")
    lane2 = dev_lanes.status_line(root)
    if lane2:
        lines.append(lane2)
    lines += dev_gpudstat.throughput_lines(root, st if alive else {}, [r for _, r in load_queue(root)])
    lines += dev_gpudstat.six_hour_lines(root, st if alive else {})
    lines += dev_gpudstat.boot_lines(root)
    cur = None
    if sess.get("key"):
        cur = tuple(sess["key"][:2]) + (tuple(tuple(x) for x in sess["key"][2]),) + tuple(sess["key"][3:])
    q = etas(root, cur, train)
    oldest = max((e["waited_s"] for e in q), default=0)
    lines.append(f"queue: {len(q)}, oldest waited {oldest / 60:.0f} min (aged past {AGE_S / 60:.0f} min: served first)")
    lines.append(queue_by_job(q))
    for e in q:
        lines.append(f"  {e['id']} {e['kind']} {e['priority']} waited {e['waited_s']}s eta ~{e['eta_s']}s")
    for k, h in held_groups(root, train).items():
        lines.append(f"  held group {Path(k[0]).name} {k[1]} restart={dict(k[2])}: {h['requests']} request(s) of "
                     f"{', '.join(h['jobs'])}, oldest waited {h['oldest_s']}s, launches by {GROUP_MIN} requests or "
                     f"in {h['left_s']}s")
    held = deferred(root)
    if held:
        lines.append(f"deferred (waiting for a train build that knows their settings): {len(held)}")
    for _, r in held:
        d = r["deferred"]
        lines.append(f"  {r['id']} {r.get('job')} unknown {','.join(d.get('unknown') or [])} in {d.get('bin')} "
                     f"waited {round(time.time() - float(r.get('queued_at', time.time())))}s")
    res = sorted((root / "results").glob("*.json"), key=lambda p: p.stat().st_mtime, reverse=True)[:last]
    lines.append(f"last results: {len(res)}")
    for p in res:
        r = dev_serve.read_json(p) or {}
        lines.append(f"  {r.get('id')} {'ok' if r.get('ok') else 'FAILED'} {r.get('error') or ''}".rstrip())
    return lines


def write_status(root: Path, state: str, facts: dict) -> None:
    import contextlib
    now = time.time()
    since = dev_serve.note_state(root, state, facts.get("launch"), None, now)
    with contextlib.suppress(PermissionError):
        dev_serve.write_whole(root / "status.json", json.dumps({
            "pid": os.getpid(), "state": state, "updated": now, "state_since": since, **facts}, indent=1))


def queue_by_job(q: list[dict]) -> str:
    """`queue by job:` the queued requests per job (and per `--for` tag), with the oldest wait, most first."""
    by: dict[str, list[int]] = {}
    for e in q:
        by.setdefault(e["job"], []).append(e["waited_s"])
    parts = [f"{j} {len(w)} (oldest {max(w) / 60:.0f} min)" for j, w in sorted(by.items(), key=lambda kv: -len(kv[1]))]
    return "queue by job: " + (", ".join(parts) or "empty")


def bump(root: Path, rid: str, priority: str | None = None) -> bool:
    """The coordinator moves a queued request ahead of all (or to `priority`)."""
    path = root / "queue" / f"{rid}.json"
    req = dev_serve.read_json(path)
    if req is None:
        return False
    if priority:
        req["priority"] = priority
        req.pop("bumped", None)
    else:
        req["bumped"] = True
        req.setdefault("bumped_at", time.time())
    dev_serve.write_whole(path, json.dumps(req, indent=1))
    return True


def recover(root: Path, skip: set[str] | frozenset = frozenset(), only: set[str] | None = None) -> list[str]:
    """Answers the requests a stopped daemon left in hand (`queue/*.taken`); their ids. One a group launch had
    already served (its whole live answer in `results/<id>/partial.json`, waiting for the launch's numbers) keeps
    that answer, ok or not, with a note (19:51: glassfix served ok, then marked failed when gpud stopped mid-group);
    only the one actually in hand is failed, keeping any live part."""
    out = []
    for taken in sorted((root / "queue").glob("*.taken")):
        if taken.stem in skip or (only is not None and taken.stem not in only):
            continue
        req = dev_serve.read_json(taken) or {"id": taken.stem}
        partial = dev_serve.read_json(root / "results" / req["id"] / "partial.json") or {}
        if (root / "results" / f"{req['id']}.json").exists():
            pass
        elif "ok" in partial:
            notes = [*partial.get("notes", []), "gpud stopped before its launch ended: no launch numbers (session)"]
            dev_serve.write_result(root, {**partial, "notes": notes})
        else:
            fail_request(root, req, "gpud stopped while serving it (resubmit it)", {"partial": partial} if partial else None)
        taken.unlink(missing_ok=True)
        out.append(req["id"])
    return out


# Session requests: their answers wait for the launch -------------------------------------------------------------------


@dataclass
class Group:
    """A group session's requests: what is still to come and what waits for the launch to end."""

    root: Path
    key: tuple
    train: Path = DEFAULT_TRAIN
    until: dev_until.Until | None = None
    seconds: float = 0.0

    def __post_init__(self) -> None:
        self.waiting: dict[str, dict] = {}
        self.schedule = dev_session.Schedule()
        self.clean_exit = False

    @classmethod
    def of(cls, root: Path, key: tuple, train: Path = DEFAULT_TRAIN) -> Group:
        """The group of `key`'s queued requests. A request whose build went or whose --until does not parse (it
        changed since `bad_requests` looked) is left out here, not allowed to stop the daemon."""
        reqs, specs = [], []
        for _, r in load_queue(root):
            try:
                if not is_session(r) or group_key(r, train) != key:
                    continue
                if r["session"].get("until"):
                    specs += dev_until.parse_spec(r["session"]["until"])
            except (GpudError, dev_until.UntilError):
                continue
            reqs.append(r)
        merged: dict[str, dev_until.Cond] = {}
        for c in specs:
            if c.event not in merged or c.after_s > merged[c.event].after_s:
                merged[c.event] = c
        times = [t for r in reqs for t in dev_session.times_of(r)]
        g = cls(root, key, train, dev_until.Until(list(merged.values())) if merged else None,
                max([float(r["session"].get("seconds") or 0) for r in reqs] + [dev_session.least_seconds(times)],
                    default=0.0))
        g.schedule = dev_session.Schedule(times)
        g.clean_exit = any((r.get("session") or {}).get("clean_exit") for r in reqs)
        return g

    def defer(self, result: dict, req: dict) -> bool:
        if not is_session(req):
            return False
        d = self.root / "results" / req["id"]
        d.mkdir(parents=True, exist_ok=True)
        dev_serve.write_whole(d / "partial.json", json.dumps(result, indent=1))
        self.waiting[req["id"]] = {"result": result, "req": req}
        self.schedule.add(dev_session.times_of(req))
        self.clean_exit = self.clean_exit or bool((req.get("session") or {}).get("clean_exit"))
        return True

    def done(self, elapsed: float, fits=None) -> bool:
        """Its own requests served (all that `fits` this launch) and its until/seconds reached."""
        left = pick_group(self.root, self.key, self.train)
        if fits is not None:
            left = [p for p in left if fits(dev_serve.read_json(p) or {})]
        if left or self.schedule.pending:
            return False
        if self.until is not None and self.until.ended is None:
            return False
        return elapsed >= self.seconds

    def unfinished(self, req: dict, elapsed: float) -> str | None:
        """What of a served request's session script the launch has not reached by `elapsed`, or None."""
        s = req.get("session") or {}
        left = []
        if elapsed < float(s.get("seconds") or 0):
            left.append(f"its --seconds {float(s['seconds']):g} not reached (the session was at {elapsed:.0f} s)")
        missing = [t for t in dev_session.times_of(req) if t not in self.schedule.taken]
        if missing:
            left.append(f"{len(missing)} of its --snaps-at not taken ({', '.join(f'{t:g}' for t in missing[:5])} s)")
        if s.get("until") and self.until is not None and self.until.ended is None:
            left.append(f"its --until {s['until']} not reached")
        return "; ".join(left) or None

    def owed(self, elapsed: float) -> list[str]:
        """The served requests whose session script has not ended yet."""
        return [rid for rid, w in self.waiting.items() if self.unfinished(w["req"], elapsed)]

    def finish(self, session: dict, error: str | None = None, culprit: str | None = None,
               at_s: float | None = None) -> list[str]:
        """Answers each served request of the group with the launch's numbers; the ids. With `error` (the game
        died), `culprit` is the request in hand then: it keeps `error`, the others say they died with it.
        Each also gets its --grep over the whole launch log (`session_grep`), its --snaps-at PNGs (`dev_session`) and,
        when its restart set VICTORY_SNAP_EVERY_S, the launch's timed snaps. With `at_s` (where the launch ended), a
        request whose --seconds, --snaps-at or --until the launch did not reach fails (a stop cut it: modux,
        2026-11-30, answered ok after its 240 s session was cut at 38 s)."""
        log = Path(session["log"]) if session.get("log") else None
        # A folded request's switches were set only in its own window: a whole-launch grep would mix the arms.
        greps = dev_session.session_grep(log, {
            rid: w["req"].get("grep") for rid, w in self.waiting.items() if not w["req"].get("folded")},
            self.root / "results") if log else {}
        timed = dev_session.saved_snaps(log) if log and any(
            dev_session.timed_every(w["req"]) for w in self.waiting.values()) else []
        for rid, w in self.waiting.items():
            r = dict(w["result"])
            r["session"] = session
            if rid in greps:
                r["session_grep"] = greps[rid]
            if dev_session.times_of(w["req"]):
                r["session_snaps"] = self.schedule.answer(w["req"], self.root / "results" / rid)
            if dev_session.timed_every(w["req"]):
                r["session_timed_snaps"] = dev_session.timed_snaps(w["req"], timed, self.root / "results" / rid / "timed")
            cut = self.unfinished(w["req"], at_s) if at_s is not None and not error else None
            if cut:
                r.update(ok=False, error=f"{r.get('error') or ''}{'; ' if r.get('error') else ''}the session ended "
                                         f"({session.get('ended') or 'no reason'}) before its script ended: {cut}")
            if error and culprit == rid:
                r.update(ok=False, error=f"{r.get('error') or ''}{'; ' if r.get('error') else ''}{error}")
            elif error:
                # Served whole before the game died: its own answer stands (19:51); the launch's numbers may not.
                r.setdefault("notes", []).append(
                    f"the game died later in this launch ({error}"
                    + (f", with {culprit} in hand" if culprit else "") + "): the session numbers cover a launch "
                    "that did not end normally")
            dev_serve.write_result(self.root, r)
            (self.root / "queue" / f"{rid}.taken").unlink(missing_ok=True)
        ids = list(self.waiting)
        self.waiting.clear()
        return ids


# A line the game logs only while it presents: the 5 s pacing window, or the host's stats line (about once a second).
FRAME_LINE_RE = re.compile(r"frame pacing: \d+ frames in|draws/frame, dropped")
# No frame line this long after the world is up: the game stopped presenting (render watchdog, `Monitor._frozen`).
FROZEN_S = 20.0
DSTORAGE_RE = re.compile(r"dstorage: last [0-9.]+ s requests=\d+ mb_per_s=([0-9.]+)(?:.*?slowest_ms=(\d+))?")
# The game's machine load line: other programs' cores and the biggest of them (`Monitor._boot_watch`).
LOAD_RE = re.compile(r"machine load: .*?others \d+% = ([0-9.]+) cores.*?others by cores: \[([^\]]*)\]")
PC_FREE_RE = re.compile(r"ram line: .*?PC free (\d+) MB")


def _disk_io() -> tuple[int, int] | None:
    """(bytes read, bytes written) over every disk so far, or None without psutil."""
    try:
        import psutil
        c = psutil.disk_io_counters()
        return (c.read_bytes, c.write_bytes) if c else None
    except Exception:
        return None


def fps_measuring(server) -> bool:
    """An --abab request inside a segment's run, or a --pair launch in its measure phase."""
    job = getattr(server, "job", None)
    if job is None:
        return False
    if job.req.get("abab"):
        return job.phase == "abab" and getattr(job.flip, "state", None) == "run"
    return bool(job.req.get("pair")) and job.phase == "measure"


class Monitor:
    """The launch's monitor: the Server, and the group's `until` fed the same text."""

    poll_s = dev_serve.Server.poll_s

    def __init__(self, server: dev_serve.Server, group: Group | None, commit_free=None):
        self.server = server
        self.group = group
        self.fed = threading.Event()
        self.fed_lock = threading.Lock()
        self.low_since: float | None = None
        self.exit_saved = False
        # ANYXBOXX_FREEZE_BUILDS_FOR_FPS (off by default): builds suspended while an --abab or --pair request
        # measures (`fps_measuring`); `close()` at the launch's end always resumes them.
        self.freeze = None
        self.freeze_fps = False
        self.freeze_boot = False
        # The boot's evidence (`boot_facts`): dstorage read rates and disk writes until the world.
        self.ds_mbs: list[float] = []
        self.ds_slowest: list[int] = []
        self.others: list[float] = []
        self.other_cores: dict[str, float] = {}
        self.free_mb: list[int] = []
        self.io0 = _disk_io()
        self.boot: dict | None = None
        # The render watchdog: when the last frame line (pacing window or host stats line) came.
        self.frame_at: float | None = None
        self.log_path: Path | None = None
        if commit_free is None:
            import dev_throttle
            commit_free = dev_throttle.commit_free_gb
        self.commit_free = commit_free

    @property
    def ended(self) -> dict | None:
        return self.server.ended

    def summary(self) -> str:
        return self.server.summary()

    def feed(self, text: str, elapsed: float) -> str | None:
        if not self.fed.is_set():
            with self.fed_lock:
                self.fed.set()
        if self.group is not None and self.group.until is not None:
            self.group.until.feed(text, elapsed)
        exiting = self.server.exiting_at is not None
        why = self.server.feed(text, elapsed)
        if self.group is not None:
            self.group.schedule.feed(text, elapsed, self.server)
        if self.boot is None:
            self._boot_watch(text, elapsed)
        if getattr(self, "lane2_watch", False) and self.server.job is not None and fps_measuring(self.server):
            res = self.server.job.result
            res["lane2_game_while_measuring"] = bool(res.get("lane2_game_while_measuring")) or dev_lanes.lane2_has_game(
                dev_lanes.main_root(self.server.root))
        if self.freeze is not None:
            self.freeze.want(self.freeze_fps and fps_measuring(self.server)
                             or self.freeze_boot and self.server.world_at is None and self.server.ended is None)
        return (why or self._fast_exit(text, elapsed, exiting) or self._frozen(text, elapsed)
                or self._commit_floor(elapsed))

    def _frozen(self, text: str, elapsed: float) -> str | None:
        """The render watchdog (gpud_14, 2026-12-01 01:05: the game stopped presenting, its window Not Responding,
        and gpud served abab segments into it for 4 minutes): once the world is up, no frame line for FROZEN_S ends
        the launch; the request in hand fails "the game stopped presenting" and the restart set counts a crash."""
        s = self.server
        if FRAME_LINE_RE.search(text):
            self.frame_at = elapsed
        if s.world_at is None or s.exiting_at is not None or s.ended is not None:
            return None
        last = self.frame_at if self.frame_at is not None else s.world_at
        if elapsed - last < FROZEN_S:
            return None
        why = (f"the game stopped presenting: no frame line for {elapsed - last:.0f} s (last at {last:.0f} s)"
               + (f"; log {self.log_path}" if self.log_path else ""))
        s.out(f"DEV gpud: ending the launch: {why}")
        s.ended = {"how": "frozen", "why": why, "at_s": round(elapsed, 1)}
        return "frozen"

    def _boot_watch(self, text: str, elapsed: float) -> None:
        """The boot's facts until the world: dstorage's rate and slowest read, other programs' cores and the biggest
        of them, the PC's free RAM (the game log is coloured: the ANSI codes go first)."""
        text = dev_early.ANSI_RE.sub("", text)
        for m in DSTORAGE_RE.finditer(text):
            self.ds_mbs.append(float(m.group(1)))
            if m.group(2) is not None:
                self.ds_slowest.append(int(m.group(2)))
        for m in LOAD_RE.finditer(text):
            self.others.append(float(m.group(1)))
            for item in m.group(2).split(", "):
                name, _, cores = item.rpartition(" ")
                with contextlib.suppress(ValueError):
                    self.other_cores[name] = self.other_cores.get(name, 0.0) + float(cores)
        self.free_mb += [int(m.group(1)) for m in PC_FREE_RE.finditer(text)]
        world = self.server.world_at
        if world is None:
            return
        io = _disk_io()
        wrote = (io[1] - self.io0[1]) / 1e6 if io and self.io0 else None
        read = (io[0] - self.io0[0]) / 1e6 if io and self.io0 else None
        span = max(world, 1.0)
        self.boot = {"world_s": round(world, 1),
                     "dstorage_mbs": round(statistics.median(self.ds_mbs), 1) if self.ds_mbs else None,
                     "disk_write_mbs": round(wrote / span, 1) if wrote is not None else None,
                     "disk_read_mbs": round(read / span, 1) if read is not None else None,
                     "read_slowest_ms": statistics.median(self.ds_slowest) if self.ds_slowest else None,
                     "others_cores": round(statistics.median(self.others), 1) if self.others else None,
                     "top_other": self._top_other(),
                     "free_gb_min": round(min(self.free_mb) / 1024, 1) if self.free_mb else None}

    def _top_other(self) -> str | None:
        """The other program with the most cores over the boot's load lines, as `name cores` (its mean)."""
        named = {k: v for k, v in self.other_cores.items() if k}
        if not named or not self.others:
            return None
        name = max(named, key=named.get)
        return f"{name} {named[name] / len(self.others):.1f}"

    def close(self) -> None:
        if self.freeze is not None:
            self.freeze.close()

    def _fast_exit(self, text: str, elapsed: float, was_exiting: bool) -> str | None:
        """Kill the exiting game once its exit's library save is logged, or EXIT_KILL_S after the exit request."""
        s = self.server
        if s.exiting_at is None or (self.group is not None and self.group.clean_exit):
            return None
        if was_exiting and EXIT_SAVED in text:
            self.exit_saved = True
        if self.exit_saved or elapsed - s.exiting_at >= EXIT_KILL_S:
            if s.ended is not None:
                s.ended["killed_after_s"] = round(elapsed - s.exiting_at, 1)
            return "exit: killed"
        return None

    def _commit_floor(self, elapsed: float) -> str | None:
        """Ends the session (the request in hand failed, named) once free commit has stayed under the floor for
        COMMIT_FLOOR_S: the game, builds and tests would otherwise hit "out of memory" together."""
        floor = commit_floor_gb()
        free = self.commit_free() if floor > 0 else None
        if free is None or free >= floor:
            self.low_since = None
            return None
        if self.low_since is None:
            self.low_since = elapsed
        if elapsed - self.low_since < COMMIT_FLOOR_S or self.server.ended is not None:
            return None
        why = f"free commit {free:.1f} GB, under the {floor:g} GB floor for {elapsed - self.low_since:.0f} s"
        self.server.out(f"DEV gpud: ending the session: {why}")
        self.server.abandon(f"the session was ended: {why}")
        self.server.ended = {"how": "until", "why": why, "at_s": round(elapsed, 1)}
        return "until"


@contextlib.contextmanager
def heartbeat(monitor: Monitor, every_s: float = HEARTBEAT_S):
    """Keeps status.json fresh ("starting") from a thread until the launch's first log text reaches the monitor:
    making room (up to minutes) and the boot to "mapped at" feed nothing, and a status older than ALIVE_S reads as
    no gpud (a blocking ask withdrew its request; bench/capture could start a second game)."""
    stop = threading.Event()

    def beat() -> None:
        while not stop.is_set() and not monitor.fed.is_set():
            with monitor.fed_lock, contextlib.suppress(OSError):
                if not monitor.fed.is_set():
                    monitor.server.status("starting")
            stop.wait(every_s)

    t = threading.Thread(target=beat, daemon=True)
    t.start()
    try:
        yield
    finally:
        stop.set()
        t.join(timeout=5)


def session_numbers(stats: dict, log: Path, key: tuple, bin_dir: Path, ended: dict | None) -> dict:
    """What a session request's answer says about its launch."""
    keep = ("boot_s", "settled_s", "stream_s", "fps", "p50_ms", "p99_ms", "max_ms", "prep_ms", "gpu_busy_ms",
            "hitches", "refused", "died_why")
    return {"build": key[0], "save": key[1], "restart": dict(key[2]), "bin": str(bin_dir), "log": str(log),
            "ended": (ended or {}).get("why"),
            **{k: (round(v, 1) if isinstance(v, float) else v) for k, v in stats.items() if k in keep}}


# Crashes, fairness, caps ----------------------------------------------------------------------------------------------


def classify_end(reset: bool, server_fatal: str | None, died: str | None) -> tuple[str | None, str | None]:
    """("gpu", why) for a driver reset, hang or device removed (gpud stops); ("crash", why) for any other death
    (gpud carries on); (None, None) for a planned end."""
    if reset:
        return "gpu", "driver reset"
    if server_fatal:
        return "gpu", f"game ended: {server_fatal}"
    if died and str(died).startswith(GPU_FATAL_DEATHS):
        return "gpu", f"game died: {died}"
    if died:
        return "crash", f"game died: {died}"
    return None, None


def worst_s(req: dict) -> float:
    """The longest a request can take once taken: each phase's own timeout (dev_serve.Server) plus its measure."""
    t = dev_serve.SEND_WAIT_S + float(req.get("measure_s") or 0) + 10.0
    if req.get("timeline"):
        t += dev_timeline.total_s(req["timeline"]) + dev_timeline.SNAP_WAIT_S * len(req["timeline"]["snaps_at"])
    if req.get("script"):
        t += dev_serve.trainer_wait_s(req["script"])
    if (req.get("settle") or "none") != "none" or float(req.get("steady_s") or 0) > 0:
        t += dev_serve.SETTLE_WAIT_S
    if req.get("abab"):
        t += dev_abab.worst_s(req["abab"], dev_serve.SNAP_WAIT_S, dev_serve.SEND_WAIT_S)
    return t + dev_serve.SNAP_WAIT_S * dev_serve.snap_count(req)


def fits(req: dict, elapsed: float, cap: float) -> bool:
    """Whether `req`, taken at `elapsed`, ends before the launch's `cap` with EXIT_MARGIN_S to spare."""
    return elapsed + worst_s(req) + EXIT_MARGIN_S <= cap


def group_cap(group_seconds: float, reqs: list[dict], extra_s: float) -> float:
    """A group launch's cap: room for every request's worst case after a slow boot, its seconds, and `extra_s`."""
    return group_seconds + extra_s + 2 * BOOT_EST_S + EXIT_MARGIN_S + sum(worst_s(r) for r in reqs)


@dataclass
class Ledger:
    """What gpud remembers across launches: crashes per (group key, snapshot), group launches in a row, base
    crashes in a row."""

    crashes: dict = None
    groups_in_row: int = 0
    base_crashes: int = 0
    empty: dict = None

    def __post_init__(self) -> None:
        self.crashes = {} if self.crashes is None else self.crashes
        self.empty = {} if self.empty is None else self.empty
        # Deaths before the world, per restart set whatever the build snapshot (a new train build between two would
        # otherwise buy a third launch): [(why, log)].
        self.boot_deaths: dict = {}

    def died_at_boot(self, key: tuple, why: str, log: str) -> int:
        self.boot_deaths.setdefault(key, []).append((why, log))
        return len(self.boot_deaths[key])

    def boot_dead(self, key: tuple) -> str | None:
        """Why this restart set is not launched again: it died before the world in two launches; else None."""
        deaths = self.boot_deaths.get(key, [])
        if len(deaths) < 2:
            return None
        return (f"the game died before the world in {len(deaths)} launches with restart {dict(key[2]) or 'none'} ("
                + "; ".join(f"{why}, log {log}" for why, log in deaths[-2:])
                + "): not launched again until the restart set changes or gpud restarts")

    def launched(self, key: tuple, bin_name: str, served: int, log: str) -> int:
        """Counts a group launch; how many in a row of this snapshot and set served nothing."""
        if served:
            self.empty.pop((key, bin_name), None)
            return 0
        self.empty.setdefault((key, bin_name), []).append(log)
        return len(self.empty[(key, bin_name)])

    def futile(self, key: tuple, bin_name: str) -> list[str] | None:
        """The logs of EMPTY_MAX launches in a row of this snapshot and set that served nothing, else None."""
        logs = self.empty.get((key, bin_name), [])
        return logs if len(logs) >= EMPTY_MAX else None

    def crashed(self, key: tuple, bin_name: str) -> int:
        self.crashes[(key, bin_name)] = self.crashes.get((key, bin_name), 0) + 1
        return self.crashes[(key, bin_name)]

    def dead(self, key: tuple, bin_name: str) -> bool:
        """This build snapshot with this restart set crashed twice: not launched again."""
        return self.crashes.get((key, bin_name), 0) >= 2


def too_long(root: Path, base_cap: float) -> list[tuple[Path, dict]]:
    """Queued live requests that cannot fit even a fresh base launch (they would wait for ever)."""
    return [(p, r) for p, r in load_queue(root)
            if not is_session(r) and not fits(r, 2 * BOOT_EST_S, base_cap)]


def oldest_live_wait(root: Path, now: float | None = None) -> float | None:
    """How long the longest-waiting queued live request has waited, or None with none queued."""
    now = time.time() if now is None else now
    waits = [now - float(r.get("queued_at", now)) for _, r in load_queue(root) if not is_session(r)]
    return max(waits) if waits else None


def choose(root: Path, train: Path, ledger: Ledger, now: float | None = None,
           hold_s: float | None = None) -> tuple | None:
    """The next launch at a session boundary: a group key, or None for the base session. Serving order decides,
    held groups (`held_groups`) left out, except that a waiting live request is never left longer than
    LIVE_MAX_WAIT_S or MAX_GROUPS_IN_ROW group launches."""
    q = serving(root, train, now, hold_s)
    group = None
    for _, r in q:
        if is_session(r):
            try:
                group = group_key(r, train)
                break
            except GpudError:
                continue
    if group is None:
        return None
    if bumped_session_first(q, now):
        return group
    wait = oldest_live_wait(root, now)
    if wait is not None and (not is_session(q[0][1]) or wait >= LIVE_MAX_WAIT_S
                             or ledger.groups_in_row >= MAX_GROUPS_IN_ROW):
        return None
    return group


def base_yields(root: Path, train: Path, ledger: Ledger, now: float | None = None,
                hold_s: float | None = None) -> bool:
    """Whether the base session ends for a session request: as `choose` would decide now. A base session started
    for a live request that waited too long serves the overdue live requests first (2026-11-30 17:18: it ended
    at once, was chosen again, and booted 10+ times without serving anything)."""
    q = serving(root, train, now, hold_s)
    return bool(q) and is_session(q[0][1]) and choose(root, train, ledger, now, hold_s) is not None


# The daemon ------------------------------------------------------------------------------------------------------------

# How often an idle base session looks again at why it idles (it reads the queue).
IDLE_LOOK_S = 5.0


def base_idle_cause(root: Path, train: Path, hold_s: float | None, facts: dict) -> str:
    """Why the base session has nothing to serve now, as its status state."""
    q = load_queue(root)
    if facts.get("tests_waiting"):
        return "idle: card tests waiting"
    if facts.get("train_pending"):
        return "idle: train build waiting to swap"
    if not q:
        # load_queue leaves deferred requests out: they wait for a build that knows their settings.
        return "idle: deferred (build lacks their settings)" if deferred(root) else "idle: queue empty"
    if held_groups(root, train, hold_s=hold_s):
        return "idle: held group"
    return "idle: nothing servable"


def group_idle_cause(root: Path, group: Group, elapsed: float) -> str:
    """Why a group launch idles: its served requests' script still runs (timeline), a stop, or it is ending."""
    if (root / "stop").exists():
        return "idle: stop wait"
    if group.owed(elapsed) or group.schedule.pending or elapsed < group.seconds or (
            group.until is not None and group.until.ended is None):
        return "idle: timeline"
    return "idle: group done"


def wait_for_ram(root: Path, locks_dir: Path, facts: dict, phys=None, need=None, sleep=time.sleep,
                 clock=time.monotonic, max_s: float | None = None) -> float:
    """After a launch refused for free RAM: polls every RAM_POLL_S until free RAM is over the launch floor, a stop,
    or RAM_RETRY_S; meanwhile the `want_ram` marker stays fresh, so new builds, tests and gates wait (it goes stale
    WANT_RAM_FRESH_S after the launch, covering its boot). The seconds waited."""
    phys = phys or dev_throttle.phys_free_gb
    need = need or dev_throttle.game_phys_gb
    max_s = RAM_RETRY_S if max_s is None else max_s
    t0 = clock()
    said = -1e9
    while True:
        free, floor = phys(), need()
        if free is None or floor <= 0 or free >= floor or (root / "stop").exists() or clock() - t0 >= max_s:
            return clock() - t0
        dev_throttle.want_ram(locks_dir, floor, free, len(load_queue(root)))
        if clock() - said >= HEARTBEAT_S:
            said = clock()
            write_status(root, "waiting for free RAM", {**facts, "free_gb": round(free, 1), "need_gb": floor})
        sleep(RAM_POLL_S)


# `dev.py gpud --reload-tools` writes this file in the serve dir: gpud ends at the next launch boundary with
# RELOAD_RC, and `dev.py gpud` starts its newest Python again with the same arguments (`run_reloading`): a tools-only
# deploy cuts no session and loses no queued request.
RELOAD = "reload"
# A base session with nothing in hand this long ends for a tools reload, or for a newer train build that deferred
# requests wait for.
SWAP_SOON_S = 5.0
RELOAD_RC = 75
RELOADED_ENV = "ANYXBOXX_GPUD_RELOADED"


def run_reloading(run, argv: list[str], out=print, call=None, env=None) -> int:
    """`run()` (the daemon); while it ends with RELOAD_RC, the same command again as a child process with the tools
    as they are on disk now. A reloaded child hands RELOAD_RC back to the first process, which starts the next."""
    import subprocess
    import sys
    env = dict(os.environ if env is None else env)
    rc = run()
    if rc != RELOAD_RC or env.get(RELOADED_ENV):
        return rc
    call = call or (lambda cmd, env: subprocess.call(cmd, env=env))
    while rc == RELOAD_RC:
        out("DEV gpud: starting again with the tools on disk")
        rc = call([sys.executable, *argv], {**env, RELOADED_ENV: "1"})
    return rc


# How long a new gpud waits for one asked to stop (the `stop` file) to go before refusing to start.
START_WAIT_S = 60.0


def pid_running(pid) -> bool:
    """Whether process `pid` still runs; True when that cannot be told (a pid of another user's process)."""
    try:
        pid = int(pid)
    except (TypeError, ValueError):
        return True
    if pid <= 0:
        return False
    if os.name == "nt":
        import ctypes
        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        handle = kernel32.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
        if not handle:
            return ctypes.get_last_error() == 5  # ERROR_ACCESS_DENIED: it exists
        try:
            code = ctypes.c_ulong()
            return not kernel32.GetExitCodeProcess(handle, ctypes.byref(code)) or code.value == 259  # STILL_ACTIVE
        finally:
            kernel32.CloseHandle(handle)
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def start_blocker(root: Path, out=print, wait_s: float = START_WAIT_S, clock=time.monotonic, sleep=time.sleep,
                  running=pid_running) -> dict | None:
    """The status of a server or gpud a new gpud must not start beside, else None. A status that says stopped, or
    whose pid has exited, blocks nothing (2026-11-30: a start seconds after a stop was refused while the old gpud's
    status was still fresh); one asked to stop (the `stop` file) is waited for up to `wait_s`."""
    began = clock()
    said = False
    while True:
        st = dev_serve.server_alive(root)
        if st is None or st.get("state") == "stopped" or not running(st.get("pid")):
            return None
        if not (root / "stop").exists() or clock() - began >= wait_s:
            return st
        if not said:
            out(f"DEV gpud: waiting up to {wait_s:.0f} s for the stopping gpud (pid {st.get('pid')}) to exit")
            said = True
        sleep(1.0)


# Lane 1's starter of lane 2 (dev_lanes.Spawner), kept across hand-overs to card tests.
_SPAWNER: list = [None]
# Lane 2 refused for RAM looks again after this long.
LANE2_RAM_S = 30.0


def _lane1_pid(main: Path):
    """Lane 1's gpud pid: its status.json's while alive, else this process's parent (it started lane 2)."""
    st = dev_serve.server_alive(main) or {}
    return st.get("pid") or os.getppid()


def _lane1_gone(main: Path, pid) -> str | None:
    """Why lane 2 stops: lane 1 ended, or started again (`--reload-tools`; the new one starts a new lane 2)."""
    st = dev_serve.read_json(main / "status.json") or {}
    if st.get("pid") not in (None, pid) and time.time() - float(st.get("updated") or 0) <= dev_serve.ALIVE_S:
        return f"lane 1 started again (gpud pid {pid} -> {st.get('pid')})"
    if not pid_running(pid):
        return f"lane 1 (gpud pid {pid}) ended"
    return None


def _lane2_hold(root: Path, main: Path, pid, facts: dict, launches: int, sleep=time.sleep) -> str | None:
    """Lane 2 between launches: waits while lane 1 paused it or nothing is queued for it. Why it stops, or None to
    launch."""
    while True:
        if (root / "stop").exists() or (main / "stop").exists():
            return "stopped by a stop file"
        why = _lane1_gone(main, pid)
        if why:
            return why
        if dev_lanes.paused(root):
            state = "lane 2 paused: lane 1 hands the card to card tests"
        elif not load_queue(root):
            state = "lane 2 idle: nothing queued for lane 2"
        else:
            return None
        write_status(root, state, {**facts, "launch": launches})
        sleep(dev_lanes.LOOK_S)


def run_daemon(dev, args) -> int:
    """`dev.py gpud`: serve the queue until `--stop`, a fatal end or a driver reset. `dev` is tools/dev.py (its
    run_bench, gpu lock and paths)."""
    lane2 = int(getattr(args, "lane", 1) or 1) == 2
    root = dev.SERVE_DIR
    if lane2:
        # The lane-2 gpud (dev_lanes): its own serve folder, logs and snaps; the game it starts knows it too.
        os.environ[dev_lanes.LANE_ENV] = "2"
        root = dev_lanes.setup_lane2(root)
        dev.SERVE_DIR = root
        dev.DEV_DIR = Path(dev.DEV_DIR) / dev_lanes.LANE2
        Path(dev.DEV_DIR).mkdir(parents=True, exist_ok=True)
    d = dev_serve.dirs(root)
    train = Path(args.train)
    _TRAIN[0] = train
    out = getattr(args, "out", None) or (lambda line: print(line, flush=True))
    if lane2:
        out0 = out

        def out(line: str, out0=out0) -> None:
            out0(line.replace("DEV gpud", "DEV gpud lane 2", 1))
    st = start_blocker(root, out)
    if st is not None:
        out(f"error: a server or gpud is alive already (pid {st.get('pid')}, {st.get('state')}): `dev.py gpud --status`")
        out("DEV gpud FAIL reason=running")
        return 1
    try:
        cli = dev.parse_overrides(args.override)
        read_base_env(dev_lanes.main_root(root) / "base.env")
    except ValueError as exc:
        out(f"error: {exc}")
        out("DEV gpud FAIL reason=setup")
        return 1
    held = (dict(only=set(dev_lanes.clear_held(root))) if lane2
            else dict(skip=dev_lanes.held_by_lane2(root)))
    for rid in recover(root, **held):
        out(f"DEV gpud: request {rid} was in hand when gpud last stopped: answered as failed")
        if lane2:
            (root / dev_lanes.HELD / rid).unlink(missing_ok=True)
    (root / "stop").unlink(missing_ok=True)
    (root / RELOAD).unlink(missing_ok=True)
    bins = Bins(root / "bin", train)
    ledger = Ledger()
    snap_dir = dev.DEV_DIR / "gpud_snaps"
    launches, rc, reason = 0, 0, ""
    bin_dir: Path | None = None
    base_facts = {"daemon": "gpud", "worktree": str(dev.REPO_ROOT), "train": str(train), "nudge": True,
                  "features": list(dev_serve.FEATURES)}

    def stopped(why: str, code: int, launches: int = 0) -> tuple[int, str]:
        write_status(root, "stopped", {**base_facts, "stopped": why, "launch": launches})
        return code, why

    if lane2:
        # Lane 1 holds the gpu lock and hands the card to card tests (it pauses lane 2 first).
        dev.GPU_LOCK_HELD = True
        launches, rc, reason, bin_dir, _ = _serve(dev, args, root, d, train, out, cli, bins, snap_dir, launches,
                                                  base_facts, stopped, ledger)
    while not lane2:
        out(f"DEV gpud: waiting for the gpu file lock ({dev.LOCKS_DIR / 'gpu.lock'})")
        write_status(root, "waiting for the gpu lock", {**base_facts, "launch": launches})
        yield_tests = False
        with dev.acquire_gpu_lock("gpud", timeout_s=args.lock_wait_s, clear_tests=False):
            dev.GPU_LOCK_HELD = True
            try:
                _drain_card_tests(dev, root, base_facts, launches, out)
                launches, rc, reason, bin_dir, yield_tests = _serve(dev, args, root, d, train, out, cli, bins, snap_dir,
                                                                    launches, base_facts, stopped, ledger)
            finally:
                dev.GPU_LOCK_HELD = False
        if not yield_tests:
            break
        _let_tests_run(dev, root, base_facts, launches, out)
        dev_lanes.resume_lane2(root)
    if bin_dir is not None:
        prune(bins.root, {bin_dir})
    out(f"DEV gpud {'PASS' if rc == 0 else 'FAIL'} launches={launches} {reason}")
    return rc if not (lane2 and rc == RELOAD_RC) else 0


TESTS_CHECK_S = 10.0
TESTS_MIN_UP_S = 120.0
TESTS_QUIET_S = 6.0
TESTS_MAX_S = 1800.0
# Before a launch, wait at most this long for card tests already running (a hung test must not idle the queue).
DRAIN_MAX_S = 180.0
# Card tests get the card at most once in this many seconds while requests are queued (each hand-over ends a launch
# and costs a boot): the gates that wait meanwhile run together at the next hand-over. With nothing queued, at once.
YIELD_GAP_S = 600.0
# Test runs that ask for the card this soon after a hand-over starts join it (`_let_tests_run`).
YIELD_JOIN_S = 20.0
_last_yield: list[float | None] = [None]


def tests_waiting(dev) -> list[int]:
    import dev_throttle
    waiting = dev_throttle.card_waiting(dev.LOCKS_DIR)
    last = _last_yield[0]
    if waiting and last is not None and time.monotonic() - last < YIELD_GAP_S and load_queue(dev.SERVE_DIR):
        return []
    return waiting


def _card_pids(dev) -> tuple[list[int], list[int]]:
    """(waiting for the card, running on it): test runs' live markers."""
    import dev_throttle
    return (dev_throttle.card_waiting(dev.LOCKS_DIR),
            dev_throttle.card_waiting(dev.LOCKS_DIR, sub=dev_throttle.CARD_TESTS_DIR))


def _let_tests_run(dev, root: Path, base_facts: dict, launches: int, out) -> None:
    """With the game ended and the gpu lock let go: let the test runs waiting for the card start, keeping
    status.json fresh so asks do not give up. While requests are queued the hand-over is for a cohort: the runs
    waiting at its start and those that ask within YIELD_JOIN_S; once all of them have started, gpud takes the lock
    back (later runs wait for the next hand-over, YIELD_GAP_S on) and `_drain_card_tests` lets the started ones
    finish. With nothing queued, or no cohort, as before: until no run waits or runs for TESTS_QUIET_S in a row. At
    most TESTS_MAX_S either way."""
    sleep, clock = time.sleep, time.monotonic
    began = clock()
    quiet_since = None
    cohort: set[int] = set()
    while clock() - began < TESTS_MAX_S:
        waiting, running = _card_pids(dev)
        write_status(root, "yielding to card tests", {**base_facts, "launch": launches, "tests": waiting + running})
        if clock() - began <= YIELD_JOIN_S:
            cohort |= set(waiting)
        if cohort and not cohort & set(waiting) and load_queue(root):
            out(f"DEV gpud: card tests {sorted(cohort)} started after {clock() - began:.0f} s; taking the card back "
                "(later ones wait for the next hand-over)")
            _last_yield[0] = clock()
            return
        if waiting or running:
            quiet_since = None
        elif quiet_since is None:
            quiet_since = clock()
        elif clock() - quiet_since >= TESTS_QUIET_S:
            out(f"DEV gpud: card tests done after {clock() - began:.0f} s; taking the card back")
            _last_yield[0] = clock()
            return
        sleep(2.0)
    out(f"DEV gpud: card tests still running after {TESTS_MAX_S:.0f} s; taking the card back")
    _last_yield[0] = clock()


def _drain_card_tests(dev, root: Path, base_facts: dict, launches: int, out) -> None:
    """With the gpu lock held (new test runs now wait), before a launch: wait for the test runs already on the card
    to end, so no test device meets the game; at most DRAIN_MAX_S."""
    sleep, clock = time.sleep, time.monotonic
    began = clock()
    running = _card_pids(dev)[1]
    if not running:
        return
    out(f"DEV gpud: waiting for the card tests of pids {running} to end before the next launch")
    while running and clock() - began < DRAIN_MAX_S:
        write_status(root, "waiting for card tests to end", {**base_facts, "launch": launches, "tests": running})
        sleep(2.0)
        running = _card_pids(dev)[1]
    out(f"DEV gpud: card tests {'ended' if not running else 'still running'} after {clock() - began:.0f} s; "
        "launching")
    if running and not dev.builds_free():
        import dev_throttle
        dev_throttle.clear_card_tests(dev.LOCKS_DIR, "gpud", out=out)


def _serve(dev, args, root, d, train, out, cli, bins, snap_dir, launches, base_facts, stopped, ledger=None):
    """Launches under the gpu lock until a stop, a fatal end, or card tests waiting for the card (then the last
    value is True: the caller lets them run and comes back)."""
    import argparse

    rc, reason, bin_dir = 0, "", None
    ledger = ledger if ledger is not None else Ledger()
    known = getattr(bins, "known", None) or Known()
    bins.known = known
    kinds, seen = dev_fold.Kinds(), set()
    lane2 = dev_lanes.this_lane() == 2
    main = dev_lanes.main_root(root)
    lane1_pid = _lane1_pid(main) if lane2 else None
    if not lane2 and dev_lanes.lanes() == 2 and _SPAWNER[0] is None:
        _SPAWNER[0] = dev_lanes.Spawner(main, Path(dev.DEV_DIR) / dev_lanes.LANE2 / "gpud_lane2.out", out=out)

    def fold_now() -> None:
        """Live restart switches of new session requests become per-request sets (dev_fold), unless --no-fold."""
        if not getattr(args, "no_fold", False):
            dev_fold.fold_queue(root, lambda r: tree_of(r, train), kinds, seen, out)

    def unfold(result, req) -> bool:
        """A folded switch the game refused as not Live: the request goes back to the queue asked at boot."""
        if not dev_fold.refused_not_live(result, req):
            return False
        dev_serve.write_whole(root / "queue" / f"{req['id']}.json", json.dumps(dev_fold.unfold(req), indent=1))
        (root / "queue" / f"{req['id']}.taken").unlink(missing_ok=True)
        out(f"DEV gpud: request {req['id']}: the game refused {', '.join(req['folded'])} live; queued again at boot")
        return True

    while True:
        fold_now()
        if (root / "stop").exists():
            rc, reason = stopped("stopped by `dev.py gpud --stop`", 0, launches)
            break
        if lane2:
            dev_lanes.clear_held(root)
            why_stop = _lane2_hold(root, main, lane1_pid, base_facts, launches)
            if why_stop:
                rc, reason = stopped(why_stop, 0, launches)
                break
        elif _SPAWNER[0] is not None:
            _SPAWNER[0].ensure()
        if (root / RELOAD).exists():
            (root / RELOAD).unlink(missing_ok=True)
            out("DEV gpud: reloading its tools at this launch boundary (`dev.py gpud --reload-tools`); the queue stays")
            rc, reason = stopped("reloading tools", RELOAD_RC, launches)
            break
        waiting = [] if lane2 else tests_waiting(dev)
        if waiting:
            out(f"DEV gpud: card tests of pids {waiting} wait for the card (a gate or test): letting them run")
            dev_lanes.pause_lane2(root, out)
            return launches, 0, "", bin_dir, True
        for p, r, why in [] if lane2 else bad_requests(root, train):
            fail_request(root, r, why)
            p.unlink(missing_ok=True)
        for p, r in [] if lane2 else too_long(root, args.recycle_s + 300):
            fail_request(root, r, f"it could take {worst_s(r):.0f} s, longer than a base launch ({args.recycle_s:.0f} s): "
                                  "measure less, or send it as a session request (--seconds)")
            p.unlink(missing_ok=True)
        nxt = bins.next_train()
        if nxt is not None and not lane2:
            released, failed = release_deferred(root, nxt[0], nxt[1], known)
            for rid in released:
                out(f"DEV gpud: deferred request {rid} queued again: {nxt[1]} knows its settings")
            for rid in failed:
                out(f"DEV gpud: deferred request {rid} failed: no train build knew its settings in time")
        key = choose(root, train, ledger, hold_s=args.group_hold_s)
        kind = "group" if key is not None else "base"
        if key is None:
            key = base_key(train, args.save)
        write_status(root, "switching", {**base_facts, "launch": launches, "session": {"kind": kind}})
        try:
            bin_dir = bins.for_build(Path(key[0]))
            # Each build adds a snapshot (exe + pdb): keep the newest KEEP_BINS at every boundary, not only at exit.
            prune(bins.root, {bin_dir} | ({bins.current_train} if bins.current_train else set()))
            base_env = read_base_env(dev_lanes.main_root(root) / "base.env")
        except (GpudError, OSError) as exc:
            if kind == "group":
                for p in pick_group(root, key, train):
                    fail_request(root, dev_serve.read_json(p) or {"id": p.stem}, str(exc))
                    p.unlink(missing_ok=True)
                continue
            rc, reason = stopped(f"base session cannot start: {exc}", 1, launches)
            break
        if kind == "group" and ledger.boot_dead(key):
            why_dead = ledger.boot_dead(key)
            ids = []
            for p in pick_group(root, key, train):
                r = dev_serve.read_json(p) or {"id": p.stem}
                fail_request(root, r, why_dead)
                p.unlink(missing_ok=True)
                ids.append(r["id"])
            out(f"DEV gpud: failed {', '.join(ids) or 'no request'}: {why_dead}")
            continue
        if kind == "group" and ledger.dead(key, bin_dir.name):
            for p in pick_group(root, key, train):
                fail_request(root, dev_serve.read_json(p) or {"id": p.stem},
                             f"build {bin_dir.name} with restart {dict(key[2]) or 'none'} crashed in two launches: "
                             "not launched again until it is rebuilt or the restart set changes")
                p.unlink(missing_ok=True)
            continue
        if kind == "group" and ledger.futile(key, bin_dir.name):
            logs = ledger.futile(key, bin_dir.name)
            for p in pick_group(root, key, train):
                fail_request(root, dev_serve.read_json(p) or {"id": p.stem},
                             f"build {bin_dir.name} with restart {dict(key[2]) or 'none'} served no request in "
                             f"{len(logs)} launches in a row (logs {', '.join(logs)}): not launched again until it is "
                             "rebuilt or the restart set changes")
                p.unlink(missing_ok=True)
            out(f"DEV gpud: {bin_dir.name} with restart {dict(key[2]) or 'none'} served nothing in {len(logs)} "
                "launches: its requests failed")
            continue
        ledger.groups_in_row = ledger.groups_in_row + 1 if kind == "group" else 0
        overrides = launch_overrides(base_env, cli, dict(key[2]))
        pads = [overrides.get("VICTORY_PAD_SCRIPT"), dev_serve.nudge_script(args.recycle_s + 600)]
        overrides.update({
            "VICTORY_SERVE_DIR": str(d["inbox"]),
            "VICTORY_TRAINER_SCRIPT": overrides.get("VICTORY_TRAINER_SCRIPT") or dev_serve.BASE_SCRIPT,
            "VICTORY_PAD_SCRIPT": ";".join(p for p in pads if p),
        })
        if lane2:
            try:
                overrides.setdefault("VICTORY_CACHE_DIR", str(dev_lanes.lane2_cache()))
            except OSError as exc:
                rc, reason = stopped(f"lane 2's cache folder cannot be made: {exc}", 1, launches)
                break
        group = Group.of(root, key, train) if kind == "group" else None
        launches += 1
        log_path = dev.DEV_DIR / f"gpud_{launches}.log"
        session = {"kind": kind, "label": bin_dir.name, "bin": str(bin_dir), "save": key[1],
                   "restart": dict(key[2]), "key": [key[0], key[1], [list(x) for x in key[2]], *key[3:]]}
        facts = {**base_facts, "session": session, "launch": launches, "log": str(log_path),
                 "base_env": base_env}
        server = dev_serve.Server(root, float("inf"), snap_dir, facts, out=out, ready_s=args.ready_s)
        server.same_spot = not args.no_same_spot
        server.measure_max_s = float(getattr(args, "measure_max_s", 0) or 0)
        server.hold = never_wanted_hold(overrides, out)
        if server.hold is None:
            facts["never_wanted_off"] = "VICTORY_TRAINER_DIRECT is not 1 in this launch (base.env)"
        if key[1] != dev_serve.SERVE_SAVE:
            server.ready = True
        checked = {"at": -1e9}

        def tests_turn(elapsed: float, server=server, facts=facts) -> bool:
            """Card tests wait and get the card now (checked between requests, so a base session busy with live
            asks still hands over: it takes no request, then `base_end` ends it)."""
            if elapsed - checked.get("tests", -1e9) >= TESTS_CHECK_S:
                checked["tests"] = elapsed
                facts["tests_waiting"] = [] if lane2 else tests_waiting(dev)
            up = elapsed - (server.world_at or elapsed)
            return bool(facts.get("tests_waiting")) and (up >= TESTS_MIN_UP_S or not load_queue(root))

        def base_end(elapsed: float, server=server, facts=facts) -> str | None:
            if (root / "stop").exists():
                return "stop requested"
            fold_now()
            if base_yields(root, train, ledger, hold_s=args.group_hold_s):
                return "a session request is next"
            if tests_turn(elapsed):
                return f"card tests waiting (pids {facts['tests_waiting']})"
            if elapsed - checked["at"] >= 30:
                checked["at"] = elapsed
                facts["train_pending"] = bins.pending()
                facts["deferred_known"] = (waiting_knows(root, exe_of(train, bins.profile), known)
                                           if facts["train_pending"] else [])
            if facts.get("deferred_known"):
                return (f"train build {facts['train_pending']} waiting knows the settings of deferred request(s) "
                        f"{', '.join(facts['deferred_known'])}")
            idle = elapsed - (server.idle_since if server.idle_since is not None else server.world_at or 0)
            if facts.get("train_pending") and (idle >= args.swap_idle_s
                                               or idle >= SWAP_SOON_S and deferred(root)):
                # Requests waiting for a build that knows their settings: swap once the request in hand is done.
                return f"train build {facts['train_pending']} waiting, idle {idle:.0f} s"
            if (root / RELOAD).exists() and idle >= SWAP_SOON_S:
                return f"tools reload asked, idle {idle:.0f} s"
            if lane2:
                why2 = (("lane 1 paused lane 2" if dev_lanes.paused(root) else None)
                        or _lane1_gone(main, lane1_pid)
                        or (f"nothing queued for lane 2 for {idle:.0f} s"
                            if idle >= dev_lanes.IDLE_S and not load_queue(root) else None))
                if why2:
                    return why2
            if elapsed >= args.recycle_s:
                return f"recycled after {args.recycle_s:.0f} s"
            return None

        def base_idle(elapsed: float, server=server, facts=facts) -> str:
            """Why the base session idles (its `idle: <cause>` state), looked at again every IDLE_LOOK_S."""
            if elapsed - checked.get("idle_at", -1e9) >= IDLE_LOOK_S:
                checked["idle_at"] = elapsed
                checked["idle"] = base_idle_cause(root, train, args.group_hold_s, facts)
            return checked["idle"]

        if group is not None:
            cap = group_cap(group.seconds, [dev_serve.read_json(p) or {} for p in pick_group(root, key, train)],
                            args.group_cap_s)

            def fit(req: dict, server=server, cap=cap) -> bool:
                return fits(req, server.elapsed, cap)

            def pick_in_group(paths, key=key, fit=fit, group=group) -> list[Path]:
                fold_now()
                if lane2 and dev_lanes.paused(root):
                    return []
                return [] if group.schedule.asked or (root / "stop").exists() else [
                    p for p in pick_group(root, key, train) if fit(dev_serve.read_json(p) or {})]

            stop_seen: dict = {}

            def group_end(el, group=group, fit=fit, stop_seen=stop_seen) -> str | None:
                """A stop takes no new request but lets the served ones' --seconds, --snaps-at and --until run out
                (at most STOP_GRACE_S): a stop is not a reason to answer a cut script ok."""
                if lane2 and not group.owed(el) and (dev_lanes.paused(root) or _lane1_gone(main, lane1_pid)):
                    return "lane 2 pauses (lane 1 paused it or went)"
                if not (root / "stop").exists():
                    return "group served" if group.done(el, fit) else None
                owed = group.owed(el)
                if not owed:
                    return "stop requested"
                stop_seen.setdefault("at", el)
                if el - stop_seen["at"] >= STOP_GRACE_S:
                    return f"stop requested; {len(owed)} request(s) cut after {STOP_GRACE_S:.0f} s"
                if not stop_seen.get("said"):
                    stop_seen["said"] = True
                    out(f"DEV gpud: stop asked; letting {', '.join(owed)} finish their session script "
                        f"(at most {STOP_GRACE_S:.0f} s)")
                return None

            server.pick = pick_in_group
            server.defer = group.defer
            server.requeue = unfold
            server.should_end = group_end
            server.idle_label = lambda el, group=group: group_idle_cause(root, group, el)
        else:
            cap = args.recycle_s + 300

            def fit(req: dict, server=server, cap=cap) -> bool:
                return fits(req, server.elapsed, cap)

            exe = bin_dir / "target" / bins.profile / "victory.exe"

            def pick_base(paths, fit=fit, exe=exe, name=bin_dir.name, server=server) -> list[Path]:
                if tests_turn(server.elapsed):
                    return []
                fold_now()
                out_paths = []
                for p in pick_live(root, paths):
                    r = dev_serve.read_json(p) or {}
                    unknown = known.missing(exe, named_settings(r))
                    if unknown:
                        defer(root, p, r, unknown, name)
                        out(f"DEV gpud: request {r.get('id')} deferred: {name} does not know {', '.join(unknown)}")
                    elif fit(r):
                        out_paths.append(p)
                return out_paths

            def requeue(result, req, name=bin_dir.name) -> bool:
                if unfold(result, req):
                    return True
                unknown = only_unknown(result)
                if is_session(req) or not unknown:
                    return False
                defer(root, root / "queue" / f"{req['id']}.taken", req, unknown, name, refused=True)
                out(f"DEV gpud: request {req['id']} deferred: {name} refused {', '.join(unknown)} (unknown)")
                return True

            server.pick = pick_base
            server.requeue = requeue
            server.should_end = base_end
            server.idle_label = base_idle
        if lane2:
            server.claimed = lambda rid: dev_lanes.mark_held(root, rid)
        run = argparse.Namespace(**vars(args))
        run.save, run.seconds, run.monitor = key[1], int(cap), Monitor(server, group)
        run.launcher = Path(key[0]) / "tools" / "lancer_victory.ps1"
        run.snap_every, run.diag, run.build, run.fast_boot, run.longrun = (
            dev_serve.SNAP_EVERY_NEVER, False, False, True, False)
        out(f"DEV gpud: launch {launches}: {kind} session, {bin_dir.name}, save {key[1]}, "
            f"restart {dict(key[2]) or 'none'}; log {log_path}")
        old_target = os.environ.get("CARGO_TARGET_DIR")
        run_from = launch_dir(bins.root, bin_dir, out)
        os.environ["CARGO_TARGET_DIR"] = str(run_from / "target")
        short_of_ram = None
        run.monitor.log_path = log_path
        run.monitor.freeze_fps = dev_throttle.freeze_for_fps() and not lane2
        run.monitor.freeze_boot = dev_throttle.freeze_for_boot() and not lane2
        run.monitor.lane2_watch = not lane2 and dev_lanes.lanes() == 2
        if run.monitor.freeze_fps or run.monitor.freeze_boot:
            run.monitor.freeze = dev_throttle.FpsFreeze(dev.LOCKS_DIR / dev_throttle.SUSPENDED_STATE, out=out)
        try:
            with heartbeat(run.monitor), contextlib.closing(run.monitor):
                stats, before, after, _ = dev.run_bench(run, overrides, log_path, snap_dir, "gpud")
        except dev.RoomRefused as exc:
            short_of_ram = str(exc)
        except (FileNotFoundError, ValueError) as exc:
            stats, before, after = {"died_why": f"setup: {exc}"}, None, None
        finally:
            if old_target is None:
                os.environ.pop("CARGO_TARGET_DIR", None)
            else:
                os.environ["CARGO_TARGET_DIR"] = old_target
        if short_of_ram is not None and lane2:
            # Lane 2 holds no build back for RAM (`wait_for_ram`): it looks again later.
            out(f"DEV gpud: launch {launches} not started ({short_of_ram}); looking again in {LANE2_RAM_S:.0f} s")
            write_status(root, "lane 2 waiting for RAM", {**base_facts, "launch": launches, "why": short_of_ram})
            time.sleep(LANE2_RAM_S)
            continue
        if short_of_ram is not None:
            # Not a crash: nothing started. No crash or empty-launch count; the same pick is tried again.
            out(f"DEV gpud: launch {launches} not started ({short_of_ram}); trying again once RAM is free "
                f"(new builds, tests and gates wait meanwhile)")
            waited = wait_for_ram(root, dev.LOCKS_DIR, {**base_facts, "launch": launches, "why": short_of_ram})
            out(f"DEV gpud: free RAM after {waited:.0f} s; launching")
            continue
        dev_throttle.clear_want_ram(dev.LOCKS_DIR)
        reset = before is not None and after is not None and after > before
        fatal = (server.ended or {}).get("how") == "fatal"
        kind_end, why = classify_end(reset, server.fatal if fatal else None, stats.get("died_why"))
        if (server.ended or {}).get("how") == "frozen" and kind_end != "gpu":
            kind_end, why = "crash", server.ended["why"]
        if reset:
            why = f"driver reset (resets {before} -> {after})"
        culprit = server.job.req["id"] if server.job is not None else None
        culprit_req = dict(server.job.req) if server.job is not None else None
        server.abandon(why or "the session ended while serving it")
        if group is not None:
            group.finish(session_numbers(stats, log_path, key, bin_dir, server.ended), why, culprit,
                         at_s=float((server.ended or {}).get("at_s") or server.elapsed))
        if run.monitor.boot is not None:
            dev_serve._history(root, {"kind": "boot", "t": round(time.time(), 1), "launch": launches,
                                      "label": bin_dir.name, "group": kind != "base", **run.monitor.boot,
                                      **({"exe_path": "fixed"} if run_from != bin_dir else {})})
        out(f"DEV gpud: launch {launches} ended: boot_s={float(stats.get('boot_s') or 0):.1f} "
            f"served={len(server.served)} ({(server.ended or {}).get('why') or why or 'cap'})")
        if kind_end == "gpu":
            parked = park_gpu_end(root, why, log_path, key if kind != "base" else None, culprit_req, train)
            if parked:
                out(f"DEV gpud: parked {', '.join(parked)} ({why}): answered as failed, not launched again")
            rc, reason = stopped(f"{why}: stop game runs and tell the coordinator; log {log_path}"
                                 + (f"; parked {', '.join(parked)}" if parked else ""), 1, launches)
            if reset:
                out(f"WARNING: the GPU driver reset during a gpud launch ({before} -> {after}).")
            break
        if kind_end == "crash":
            n = ledger.crashed(key, bin_dir.name)
            if kind == "group" and server.world_at is None:
                b = ledger.died_at_boot(key, why, str(log_path))
                out(f"DEV gpud: launch {launches} died before the world ({why}): "
                    + ("its group gets one more launch" if b < 2 else "its group is failed, not launched again"))
            out(f"DEV gpud: launch {launches} crashed ({why}; request in hand {culprit or 'none'}); "
                f"{bin_dir.name} with restart {dict(key[2]) or 'none'} crashed {n}x: carrying on")
            if kind == "base":
                ledger.base_crashes += 1
                if ledger.base_crashes >= BASE_CRASHES_MAX:
                    rc, reason = stopped(f"the base session crashed {ledger.base_crashes} times in a row ({why}): "
                                         f"tell the coordinator; log {log_path}", 1, launches)
                    break
            continue
        if kind == "base":
            ledger.base_crashes = 0
        elif not (root / "stop").exists():
            n = ledger.launched(key, bin_dir.name, len(server.served), str(log_path))
            if n:
                out(f"DEV gpud: launch {launches} served nothing ({(server.ended or {}).get('why') or 'cap'}); "
                    f"{bin_dir.name} with restart {dict(key[2]) or 'none'}: {n}x in a row")
    return launches, rc, reason, bin_dir, False
