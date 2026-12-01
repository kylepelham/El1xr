"""`dev.py serve` and `dev.py ask`: one game that keeps running and serves several jobs' requests in turn, so a
question about a spot, a Live switch, a picture or a measured window costs 15-60 s instead of a launch (boot
25-45 s, plus the fixed window). Design and timings: AnyXboxX-coord/itspeed/TIMING.md.

`dev.py serve` (one agent, holding the `gpu` lock: it is the one game on the card) launches the game as `bench`
does (same flags: --save, --override, fast boot) with VICTORY_SERVE_DIR (victory-gpu `serve.rs`), a trainer
script running (so steps can be added) and on-demand snaps on, then takes requests from SERVE_DIR/queue in
order of arrival until it has been idle --idle-s, the --seconds cap passes, or the game dies.

`dev.py ask` (any job, no lock) queues one request and waits for its answer:

    {"id", "job", "script": "teleport=x,y,z;...", "set": {"VICTORY_X": "1"}, "settle": "streaming",
     "steady_s": 10, "snap": true,
     "measure_s": 20, "timeout_s": 300}

served in these phases, each read back from the game log:

1. send: a `.req` with `mark`, each `set` (Live settings only: anything else is refused, it needs a launch)
   and the trainer `script`; the game answers each line (`serve: request <n> ... ok|failed`).
2. trainer: every step of the script reported (`trainer script: <step> ok|failed`, `trainer state:`, ...).
3. settle, one of SETTLES: `streaming` (the default for a request that moves the player): DirectStorage
   reads (`dstorage: last 5 s ... mb_per_s=`) fell to at most max(STREAM_IDLE_MBS, half the peak since the
   steps) for STREAM_QUIET_WINDOWS windows in a row, at least STREAM_MIN_S after the steps, or held level from
   STREAM_FLAT_FROM_S on (`settle_how` quiet or flat); `steady`
   (the default with --steady S): S seconds of steady pacing windows in a row (`dev_until` steady); `none`
   (the default for a request that does not move the player). At most SETTLE_WAIT_S, then `settled=no` and
   `settle_timeout_s`. `same_spot`: the request's script only places the player (PLACE_STEPS) where the last
   request left them and its settle is the default `streaming`: 1 and 2 skip the script, 3 is skipped. After the
   settle, a request whose script places the player at a `teleport=x,y,z` reads where they are (`where`): put back
   (the game can undo a teleport early in a launch), its script and settle run again (PLACE_RETRIES), then it fails;
   in a launch's first WHERE_POLL_UNTIL_S the position is also read every WHERE_POLL_S during the settle.
4. snap: one PNG at the next present, copied to SERVE_DIR/results/<id>/.
5. measure: the pacing windows logged over measure_s seconds: fps, p50/p99/max frame ms, frames over 100 ms.
   With `abab` (`ask --abab VICTORY_X=A,B`), 4 and 5 are segments instead: one Live switch flipped A, B, A, B, ...,
   each segment measured and snapped (tools/dev_abab.py).
6. undo: every switch the request set goes back to the launch value (`set NAME=`), so the next request
   starts from the same switches; the player stays where the request left it.

Before the first request the server waits until the player is in free roam: world + --ready-s seconds, then
a snap every READY_RETRY_S until one is not letterboxed (a cutscene's black bars) nor black (a fade): no
native says "cutscene" yet, the picture does. A teleport during a cutscene lands and is undone by it, so a
teleport request is refused while the server still sees a cutscene after READY_WAIT_S. Later snaps are
letterboxed by the game's idle camera too (no pad input for about 30 s), so `serve` keeps it off with a
camera nudge every NUDGE_EVERY_S (`nudge_script`, VICTORY_PAD_SCRIPT); with the nudge on, a letterboxed
snap means a cutscene and fails a teleport request (with --no-nudge it is only noted). `dev.py serve` starts from `--save house_spawn` (free roam);
the default checkpoint opens in the prison intro cutscene.

The answer is SERVE_DIR/results/<id>.json. A fatal line (device removed, hang) fails the request being served
and ends the game; `serve` relaunches it once (--relaunches) unless the driver reset, and requests still queued
are taken by the relaunched game.
"""

from __future__ import annotations

import contextlib
import json
import os
import re
import shutil
import statistics
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path

import dev_abab
import dev_early
import dev_timeline
import dev_until
import dev_window

try:
    import numpy as np
    from PIL import Image
except ImportError:  # pragma: no cover - the coord venv has both
    np = None

ALIVE_S = 15.0
SNAP_WAIT_S = 30.0
SEND_WAIT_S = 20.0
TRAINER_WAIT_S = 120.0
# The game runs a script's steps in order, each once its `@N` (counted from the push) has come and the one before it
# has finished. A step not reported STEP_STALL_S after that (no trainer step line at all meanwhile) never will be: the
# runner is stuck, and every later step and request behind it with it. On 2026-11-30, 8 of 20 requests with a
# trainer phase over 0.5 s waited out TRAINER_WAIT_S + their last `@N` (158-290 s; 61% of all trainer time) for steps
# that never came. The longest step that does end, a vehicle (360 game ticks), takes 12-18 s; a finder (logged
# `finder ... started`) may take FINDER_STALL_S.
STEP_STALL_S = 60.0
FINDER_STALL_S = 315.0
STEP_LINE_RE = re.compile(r"trainer script: (?:(.+?) (ok|failed) at_s=|finder (\S+) (started|done|failed))")
# 22 of 409 requests (2026-11-30) waited the old 120 s cap: a streaming settle that has not ended in 45 s goes on
# (`settled=no`, `settle_timeout_s` in the result) rather than hold the card.
SETTLE_WAIT_S = 45.0
# Trainer steps that leave the player where a teleport put them (`placement`): a request whose script is only
# these, the same as the one the last request left the player at, is served there without the script or a settle.
PLACE_STEPS = ("teleport", "tp", "spot", "time", "weather", "heading", "freeze", "pause", "where", "state", "god",
               "invincible", "wanted", "health")
SETTLES = ("streaming", "steady", "none")
# Early in a launch the game can put the player back where the save left them seconds after a teleport that
# reported `landed ... 0.00 m off` (2026-11-30: 6 of 9 first dock teleports sent 5-8 s after the world, and 2 of 4
# sent 14-15 s after it, snapped the house). After its settle, a request whose script places the player at a
# `teleport=x,y,z` reads where they are (`where`); farther than PLACE_TOL_M from the spot, its script is sent and
# settled again, up to PLACE_RETRIES times, then the request fails. No `trainer where:` in WHERE_WAIT_S: not checked.
PLACE_TOL_M = 10.0
PLACE_RETRIES = 2
WHERE_WAIT_S = 20.0
# The 13 put-back teleports of 2026-11-30 18:00-21:00 were each found only after a whole settle (13-15 s) and settled
# again. A teleport request this young in its launch reads where the player is every WHERE_POLL_S during its
# settle, so a put-back one is sent again at once (the put-backs came 18-31 s after the world).
WHERE_POLL_S = 3.0
WHERE_POLL_UNTIL_S = 90.0
WHERE_RE = re.compile(r"trainer where: .*?pos=(-?[0-9.]+),(-?[0-9.]+),(-?[0-9.]+)")
STREAM_IDLE_MBS = 15.0
STREAM_DROP = 0.5
STREAM_QUIET_WINDOWS = 2
# With VICTORY_DSTORAGE_LINE_S=1 (a line a second) the quiet run must also cover this long; 5 s lines cover it in one.
STREAM_QUIET_S = 3.0
STREAM_PEAK_S = 5.0
STREAM_MIN_S = 5.0
# Some spots stream 25-100 MB/s for good (no quiet window ever: 41 of 372 settles of 2026-11-29/30 waited the whole
# SETTLE_WAIT_S). From STREAM_FLAT_FROM_S on, reads that held level at most STREAM_FLAT_MAX_MBS (the mean of the
# later half of the last STREAM_FLAT_S after the peak within STREAM_FLAT of the earlier half's, or
# STREAM_IDLE_MBS / 2) end it too; a heavier level (a drive) still waits.
STREAM_FLAT_FROM_S = 25.0
STREAM_FLAT_S = 10.0
STREAM_FLAT = 0.15
STREAM_FLAT_MAX_MBS = 120.0
# The title adapts its exposure over a few seconds: a snap sooner than this after a teleport from a dark room
# into daylight is washed out white (sunglare #490: 60% of pixels over 0.9 at 1 s, normal from 7 s).
ADAPT_S = 6.0
DSTORAGE_RE = re.compile(r"dstorage: last [0-9.]+ s.*?mb_per_s=([0-9.]+)")
DSTORAGE_SECS_RE = re.compile(r"dstorage: last ([0-9.]+) s")
NUDGE_EVERY_S = 10.0
NUDGE_FROM_S = 20.0
NUDGE_HOLD_S = 0.05
EXIT_WAIT_S = 30.0
SNAP_EVERY_NEVER = 86400
BASE_SCRIPT = "where@1"
SERVE_SAVE = "house_spawn"
# The free-roam check's first snap this long after the world is up, then every READY_RETRY_S until clear (was 10 s
# and 10 s: every launch spent ~11 s "settling" even when the world was steady at once).
READY_S = 2.0
READY_RETRY_S = 3.0
# A measuring request taken this soon after the world came up, with no settle of its own, waits for streaming to go
# quiet first (the 10 s ready wait used to cover the boot's own streaming).
EARLY_S = 20.0
READY_WAIT_S = 300.0
BAR_SHARE = 0.04
BAR_BLACK = 8
BAR_FILLED = 0.98
# picture=dark: the top third this bright (a lit sky) and this share of the lower two thirds' 16-pixel blocks dark
# and flat. Over 821 PNGs of 2026-11-29/30, 9 met it: 7 were broken renders (black or untextured world), 2 a low
# sun over dark water and a lens glare.
DARK_BLOCK = 16
DARK_LEVEL = 50
DARK_FLAT = 1.5
DARK_SKY = 150
DARK_SHARE = 0.3
# --abab: a side whose PNGs' dark share is this much above the other side's is called dark too (the OFF arm is the
# reference: a switch that blacks out the world shows against it even under a dim sky).
DARK_JUMP = 0.2
# What this server's request protocol does beyond the first one; `ask` checks it before it queues such a request.
FEATURES = ("abab", "pair")

HISTORY = "history.jsonl"
HISTORY_MAX_BYTES = 4 << 20
# root -> (state, since, launch, served): the state status.json holds, per serve folder (`note_state`).
_STATES: dict[str, tuple] = {}

PACING_FULL_RE = re.compile(
    r"frame pacing: (\d+) frames in ([0-9.]+) s \(([0-9.]+) fps\), frame time p50 ([0-9.]+) ms "
    r"p95 ([0-9.]+) ms p99 ([0-9.]+) ms max ([0-9.]+) ms.*?, (\d+) over 100 ms, .*?; ([0-9.]+) draws/frame"
)
# Busy lines: dstorage's read rate (group 1) or a shader translated (no group 1).
BUSY_RE = re.compile(r"dstorage: last [0-9.]+ s requests=\d+ mb_per_s=([0-9.]+)|(?:shader translated) ")
STREAM_BUSY_MBS = 20.0
STEADY_QUIET_S = 3.0
STEADY_MAX_S = 20.0
# The host's stats line (about once a second): draws dropped without a host pipeline, per frame.
DROPPED_RE = re.compile(r"draws/frame, dropped ([0-9.]+) without a host pipeline")
# The game's answer to an --abab segment's mark (sent with the segment's `set`): which value that segment ran.
SEGMENT_MARK_RE = re.compile(r"serve: request \S+ mark request (\S+) segment (\d+) (\S+?)=(\S*) ok\b")
OUT_RE = re.compile(r"serve: request (\S+) (.*) (ok|failed)(?: \((.*)\))?$")
# A line the game did not run: an earlier one failed and VICTORY_SERVE_STOP_ON_REFUSAL=1 ended the request there.
SKIPPED_RE = re.compile(r"serve: request (\S+) (.*) skipped \((.*)\)$")
SNAP_SAVED_RE = re.compile(r"snap saved path=(.+?\.png)")


def teleports(script: str | None) -> bool:
    """Whether a trainer script moves the player (teleport= or spot=)."""
    return any(t.strip().lower().startswith(("teleport=", "spot=")) for t in (script or "").split(";"))


def _history(root: Path, entry: dict) -> None:
    """One line on SERVE_DIR/history.jsonl (`dev_gpudstat` reads it); past HISTORY_MAX_BYTES its older half goes."""
    path = root / HISTORY
    with contextlib.suppress(OSError):
        if path.exists() and path.stat().st_size > HISTORY_MAX_BYTES:
            lines = path.read_text(encoding="utf-8").splitlines(keepends=True)
            write_whole(path, "".join(lines[len(lines) // 2:]))
        with path.open("a", encoding="utf-8") as f:
            f.write(json.dumps(entry) + "\n")


def note_state(root: Path, state: str, launch, served, now: float) -> float:
    """status.json's state is now `state`: a change appends the state that ended to the history. When the open
    state began (status.json `state_since`)."""
    prev = _STATES.get(str(root))
    if prev is not None and prev[0] == state and prev[2] == launch:
        _STATES[str(root)] = (state, prev[1], launch, served if served is not None else prev[3])
        return prev[1]
    _STATES[str(root)] = (state, now, launch, served)
    if prev is not None:
        _history(root, {"kind": "state", "state": prev[0], "t0": round(prev[1], 1), "t1": round(now, 1),
                        "launch": prev[2], "served": prev[3]})
    return now


def note_request(root: Path, result: dict, requeued: bool, now: float) -> None:
    _history(root, {"kind": "request", "t": round(now, 1), "id": result.get("id"), "job": result.get("job"),
                    **({"for": result["for"]} if result.get("for") else {}),
                    "ok": result.get("ok"), "error": result.get("error"), "requeued": requeued,
                    "served_s": result.get("served_s"), "phases_s": result.get("phases_s") or {},
                    "settle_timeout_s": result.get("settle_timeout_s"), "same_spot": bool(result.get("same_spot"))})


def placement(script: str | None) -> str | None:
    """A script that moves the player and does nothing else (PLACE_STEPS only), its steps without their `@` times,
    as `same spot` compares it; None for any other script."""
    steps = [p.partition("@")[0].strip() for p in (script or "").split(";") if p.strip()]
    if not teleports(script) or any(s.split("=", 1)[0].strip().lower() not in PLACE_STEPS for s in steps):
        return None
    return ";".join(steps)


def teleport_target(script: str | None) -> tuple[float, float, float] | None:
    """Where a placing script (`placement`) leaves the player: its last `teleport=x,y,z`; None when that is not
    known (no such step, a `spot=` or `tp=` after it, or coordinates that are not three numbers)."""
    target = None
    for step in (placement(script) or "").split(";"):
        name, _, value = step.partition("=")
        name = name.strip().lower()
        if name == "teleport":
            try:
                x, y, z = (float(v) for v in value.split(","))
            except ValueError:
                return None
            target = (x, y, z)
        elif name in ("spot", "tp"):
            target = None
    return target


def flat_dark(a) -> float:
    """The share of DARK_BLOCK-pixel blocks of the lower two thirds of a grey frame `a` that are dark and flat
    (mean under DARK_LEVEL, spread under DARK_FLAT): untextured black geometry. Real shadow, grass and night keep
    some texture at this size; the planes VICTORY_XMEM_OWN_SEARCH=1 drew (heapcap r10) are smooth."""
    low = a[a.shape[0] // 3:].astype(np.float32)
    b = DARK_BLOCK
    h, w = (low.shape[0] // b) * b, (low.shape[1] // b) * b
    if not h or not w:
        return 0.0
    blocks = low[:h, :w].reshape(h // b, b, w // b, b).swapaxes(1, 2).reshape(h // b, w // b, b * b)
    return float(((blocks.mean(-1) < DARK_LEVEL) & (blocks.std(-1) < DARK_FLAT)).mean())


def picture_facts(path: Path) -> dict | None:
    """`picture` and the numbers behind it (`dark_share`: `flat_dark`; `sky`: the top third's mean), or None
    when it cannot be read."""
    if np is None:
        return None
    try:
        with Image.open(path) as im:
            a = np.asarray(im.convert("L"))
    except (OSError, ValueError):
        return None
    if a.size == 0:
        return None
    if a.mean() < 3:
        return {"picture": "black"}
    band = max(1, int(a.shape[0] * BAR_SHARE))
    top, bottom = a[:band], a[-band:]
    if (top <= BAR_BLACK).mean() >= BAR_FILLED and (bottom <= BAR_BLACK).mean() >= BAR_FILLED:
        return {"picture": "letterbox"}
    sky = float(a[: a.shape[0] // 3].mean())
    dark = flat_dark(a)
    kind = "dark" if sky >= DARK_SKY and dark >= DARK_SHARE else "clear"
    return {"picture": kind, "dark_share": round(dark, 3), "sky": round(sky)}


def picture(path: Path) -> str | None:
    """"letterbox" (a cutscene's black bars top and bottom), "black" (a fade, a loading screen), "dark" (a lit sky
    over flat black geometry: the world drawn without its surfaces), "clear", or None when it cannot be read."""
    facts = picture_facts(path)
    return facts["picture"] if facts else None


class AskError(ValueError):
    """A request that cannot be queued as given."""


def dirs(root: Path) -> dict[str, Path]:
    d = {k: root / k for k in ("queue", "inbox", "results", "snaps")}
    for p in d.values():
        p.mkdir(parents=True, exist_ok=True)
    return d


def write_whole(path: Path, text: str, tries: int = 40) -> None:
    """`text` into `path` whole (a temporary file renamed over it). Windows refuses the rename while another
    process has `path` open (an `ask` reading status.json): try again for up to about 2 s. The temporary name is the
    thread's own: gpud's status heartbeat writes status.json beside the serving thread."""
    tmp = path.with_name(f"{path.name}.{threading.get_ident()}.tmp")
    tmp.write_text(text, encoding="utf-8")
    for i in range(tries):
        try:
            os.replace(tmp, path)
            return
        except PermissionError:
            if i == tries - 1:
                raise
            time.sleep(0.05)


def read_json(path: Path, tries: int = 20) -> dict | None:
    """`path`'s JSON, None when it is not there; a file being renamed over (Windows: access denied) or caught
    half-written is read again for up to about 1 s."""
    for i in range(tries):
        try:
            return json.loads(path.read_text(encoding="utf-8"))
        except FileNotFoundError:
            return None
        except (PermissionError, ValueError):
            if i == tries - 1:
                return None
            time.sleep(0.05)
    return None


def nudge_script(seconds: float, every_s: float = NUDGE_EVERY_S) -> str:
    """VICTORY_PAD_SCRIPT spans that tap the right stick fully right, then fully left, for NUDGE_HOLD_S each, every
    `every_s` from NUDGE_FROM_S to `seconds`: pad input the title counts, so its idle camera (letterbox bars after
    about 30 s without input) never starts; the camera turns a little and back. Full taps (`RX+`, `RX-`) parse in
    every build's pad script (part-way values `RX=<v>` only in builds from bcf60f3a on)."""
    spans = []
    t = NUDGE_FROM_S
    while t <= seconds:
        spans.append(f"RX+@{t:g}+{NUDGE_HOLD_S:g}")
        spans.append(f"RX-@{round(t + NUDGE_HOLD_S, 3):g}+{NUDGE_HOLD_S:g}")
        t += every_s
    return ";".join(spans)


def settle_mode(script: str | None, steady_s: float, settle: str | None) -> str:
    """The settle a request gets: as asked, else `steady` with --steady, `streaming` when it moves the player,
    `none` otherwise."""
    if settle:
        if settle not in SETTLES:
            raise AskError(f"--settle {settle}: one of {', '.join(SETTLES)}")
        if settle == "steady" and steady_s <= 0:
            raise AskError("--settle steady needs --steady S")
        return settle
    if steady_s > 0:
        return "steady"
    return "streaming" if teleports(script) else "none"


def make_request(job: str, script: str | None, sets: dict[str, str], steady_s: float, snap: bool,
                 measure_s: float, timeout_s: float, now: float | None = None, settle: str | None = None,
                 priority: str = "visual", unset: list[str] | tuple = (), snaps: int = 0, grep: str | None = None,
                 session: dict | None = None, abab: dict | None = None) -> dict:
    """A request as `ask` queues it; AskError for one that asks nothing or a set that is not VICTORY_*.
    `session` (gpud): {build, save, restart, until, seconds}, a launch of its own. `abab` (dev_abab.parse_spec):
    its switch flips A, B, A, B, ... in segments after the settle; its first value goes out with the `set`s."""
    if abab:
        name = abab["name"]
        if name in sets or name in unset or name in ((session or {}).get("restart") or {}):
            raise AskError(f"--abab {name}: the same switch is given with --set, --unset or --restart too")
        if measure_s > 0:
            raise AskError("--abab measures each segment (--segment-s): leave out --measure")
        if snaps > 1:
            raise AskError("--abab takes one PNG per segment: leave out --snaps (--no-snap for none)")
        sets = {**sets, name: abab["values"][0]}
    for k in [*sets, *unset, *((session or {}).get("restart") or {})]:
        if not k.startswith("VICTORY_") or not re.fullmatch(r"[A-Z0-9_]+", k):
            raise AskError(f"{k}: not a VICTORY_* name")
    if script:
        if any(t.strip().split("@", 1)[0].strip().lower() in ("exit", "quit") for t in script.split(";")):
            raise AskError("a request may not end the game (exit): the server is shared")
    if priority not in ("fps", "visual", "diag"):
        raise AskError(f"--priority {priority}: one of fps, visual, diag")
    if grep:
        try:
            re.compile(grep)
        except re.error as exc:
            raise AskError(f"--grep {grep!r}: {exc}") from exc
    if session and session.get("until"):
        try:
            conds = dev_until.parse_spec(session["until"])
        except dev_until.UntilError as exc:
            raise AskError(str(exc)) from exc
        if any(c.event == "trainer" for c in conds):
            raise AskError("--until trainer is not for a session (its steps are live steps): use world or steady")
    if session and session.get("snaps_at"):
        times = session["snaps_at"]
        if (not isinstance(times, list) or len(times) > 60
                or not all(isinstance(t, (int, float)) and t >= 0 for t in times)):
            raise AskError(f"--snaps-at {times!r}: 1 to 60 times, each 0 or more seconds")
        if float(session.get("seconds") or 0) < max(times):
            raise AskError(f"--snaps-at {max(times):g} s is past --seconds {session.get('seconds')}")
    if not (script or sets or unset or snap or snaps or measure_s > 0 or steady_s > 0 or grep or session or abab):
        raise AskError("the request asks nothing: give --teleport/--spot/--script, --set/--unset, --steady, --snap, "
                       "--measure, --grep or a session (--build/--save/--restart/--until/--seconds)")
    now = time.time() if now is None else now
    stamp = time.strftime("%Y%m%dT%H%M%S", time.gmtime(now)) + f"{int(now * 1000) % 1000:03d}"
    rid = f"{stamp}-{re.sub(r'[^A-Za-z0-9_-]', '_', job)[:24]}"
    req = {"id": rid, "job": job, "priority": priority, "script": script or "", "set": dict(sets),
           "unset": list(unset), "settle": settle_mode(script, steady_s, settle), "settle_given": bool(settle),
           "steady_s": steady_s, "snap": snap,
           "snaps": snaps, "measure_s": measure_s, "grep": grep or "", "timeout_s": timeout_s, "queued_at": now}
    if session:
        req["session"] = session
    if abab:
        req["abab"] = abab
    return req


# A line break (or another control character) in a value would start a new command in the game's .req (`exit`
# ends the shared game): every value the game sees is refused with one (Rust's lines() splits on \n; \r, NUL, the
# other C0 controls and the Unicode line breaks are refused too).
UNSAFE_RE = re.compile("[\x00-\x1f\x7f\x85\u2028\u2029]")


def unsafe_values(req: dict) -> list[str]:
    """The fields of `req` that would reach the game's .req with a control character in them."""
    fields = [("id", req.get("id")), ("script", req.get("script"))]
    fields += [(f"set {k}", f"{k}={v}") for k, v in (req.get("set") or {}).items()]
    fields += [(f"unset {k}", k) for k in (req.get("unset") or [])]
    abab = req.get("abab") or {}
    fields += [(f"abab {abab.get('name')}={v}", f"{abab.get('name')}={v}") for v in abab.get("values") or []]
    return [name for name, value in fields if value is not None and UNSAFE_RE.search(str(value))]


class UnsafeRequest(AskError):
    pass


# Kyle (2026-11-30): the queue never holds more than about an hour of gpud. A job waits for an answer before it
# asks again; the coordinator's own requests are not counted against it.
QUEUE_PER_JOB = 2
QUEUE_TOTAL = 24
QUEUE_FREE_JOBS = ("coord",)
# A free job's requests tagged for another job (`ask --for JOB`: the coordinator asking on a job's behalf) count
# against that job: at most QUEUE_FOR_JOB queued per tag (2026-12-01: 14 coord requests, all bumped, ahead of jobs
# that had waited 2-3 h).
QUEUE_FOR_JOB = 4


def queue_full(root: Path, job: str, for_job: str | None = None) -> str | None:
    """Why `job` may not queue another request now, or None when it may. A free job's request `for_job` is capped
    at QUEUE_FOR_JOB queued with that tag."""
    if job in QUEUE_FREE_JOBS:
        if not for_job:
            return None
        tagged = sum(1 for p in queued(root) if (read_json(p) or {}).get("for") == for_job)
        if tagged >= QUEUE_FOR_JOB:
            return (f"{tagged} requests for {for_job} queued already (at most {QUEUE_FOR_JOB} per job via --for): "
                    "collect a result first")
        return None
    paths = queued(root)
    mine = sum(1 for p in paths if p.stem.split("-", 1)[-1] in (job, *(f"{job}-{n}" for n in range(2, 10))))
    if mine >= QUEUE_PER_JOB:
        return f"{job} already has {mine} queued (at most {QUEUE_PER_JOB}): collect a result first"
    if len(paths) >= QUEUE_TOTAL:
        return f"the queue holds {len(paths)} requests (at most {QUEUE_TOTAL}, about an hour of gpud): try later"
    return None


def queue_request(root: Path, req: dict) -> Path:
    bad = unsafe_values(req)
    if bad:
        raise UnsafeRequest(f"a line break or control character in {', '.join(bad)}: refused (it would inject "
                            "commands into the game)")
    d = dirs(root)
    path = claim_id(d, req)
    write_whole(path, json.dumps(req, indent=1))
    (d["queue"] / f"{req['id']}.claim").unlink(missing_ok=True)
    return path


def id_used(d: dict[str, Path], rid: str) -> bool:
    """Whether a request id is queued, being served, deferred or answered."""
    return any(p.exists() for p in (d["queue"] / f"{rid}.json", d["queue"] / f"{rid}.taken",
                                    d["results"] / f"{rid}.json", d["results"] / rid))


def claim_id(d: dict[str, Path], req: dict) -> Path:
    """Makes `req["id"]` unique, `-2`, `-3`, ... after it when taken, and returns its queue path. Two asks of one job
    in the same millisecond (OFF and ON) used to get one id, the second overwriting the first and both reading one
    answer. A `<id>.claim` made with O_EXCL settles a race between two processes; queue_request drops it once the
    request is written (the .json, then .taken and the result, keep the id taken from then on)."""
    base = req["id"]
    for n in range(1, 1000):
        rid = base if n == 1 else f"{base}-{n}"
        if id_used(d, rid):
            continue
        try:
            fd = os.open(str(d["queue"] / f"{rid}.claim"), os.O_CREAT | os.O_EXCL | os.O_WRONLY)
        except FileExistsError:
            continue
        os.close(fd)
        if id_used(d, rid):
            (d["queue"] / f"{rid}.claim").unlink(missing_ok=True)
            continue
        req["id"] = rid
        return d["queue"] / f"{rid}.json"
    raise AskError(f"no free request id after {base}-999")


def server_alive(root: Path, now: float | None = None) -> dict | None:
    """The server's status when it wrote it in the last ALIVE_S seconds, else None."""
    status = read_json(root / "status.json")
    if status is None:
        return None
    now = time.time() if now is None else now
    return status if now - float(status.get("updated", 0)) <= ALIVE_S and status.get("state") != "ended" else None


def queued(root: Path) -> list[Path]:
    return sorted((root / "queue").glob("*.json"))


def wait_result(root: Path, rid: str, timeout_s: float, out=print, poll_s: float = 1.0,
                clock=time.monotonic, sleep=time.sleep, withdraw: bool = True) -> dict | None:
    """The answer to `rid`, or None after timeout_s (the request is taken off the queue if still waiting) or
    when no server has been alive for ALIVE_S while the request waits."""
    result = root / "results" / f"{rid}.json"
    began = clock()
    said = None
    while clock() - began < timeout_s:
        answer = read_json(result)
        if answer is not None:
            return answer
        status = server_alive(root)
        mine = root / "queue" / f"{rid}.json"
        if status is None and mine.exists() and withdraw:
            out(f"DEV ask: no server alive (none wrote {root / 'status.json'} in {ALIVE_S:.0f} s); request withdrawn")
            mine.unlink(missing_ok=True)
            return None
        if mine.exists():
            ahead = [p for p in queued(root) if p.name < mine.name]
            line = f"DEV ask: queued, {len(ahead)} ahead; serving {(status or {}).get('current') or 'nothing'}"
        else:
            line = f"DEV ask: being served ({(status or {}).get('phase', '?')})"
        if line != said:
            out(line)
            said = line
        sleep(poll_s)
    if withdraw:
        (root / "queue" / f"{rid}.json").unlink(missing_ok=True)
    return None


def measure(windows: list[tuple]) -> dict:
    """Numbers of the pacing windows logged in a measured window."""
    if not windows:
        return {"windows": 0}
    frames = sum(w[0] for w in windows)
    secs = sum(w[1] for w in windows)
    return {
        "windows": len(windows),
        "secs": round(secs, 1),
        "frames": frames,
        "fps": round(frames / secs, 1) if secs else 0.0,
        "p50_ms": round(statistics.median(w[3] for w in windows), 1),
        "p99_ms": round(max(w[5] for w in windows), 1),
        "p99_med_ms": round(statistics.median(w[5] for w in windows), 1),
        "max_ms": round(max(w[6] for w in windows), 1),
        "over100": sum(int(w[7]) for w in windows),
        "draws": round(statistics.median(w[8] for w in windows)),
    }


def applied_sets(job) -> list[str]:
    """The request's `set` names to put back after it: those the game answered ok. Without its answer (it never came)
    all of them; a refused or skipped one never changed (and putting back a refused one would only fail again, which
    with VICTORY_SERVE_STOP_ON_REFUSAL=1 would skip the put-backs after it)."""
    names = list(job.req.get("set") or {})
    game = job.result.get("game")
    if not names or not game:
        return names
    ok = set()
    for line in game:
        m = OUT_RE.search(line)
        if m and m.group(3) == "ok" and m.group(2).startswith("set "):
            ok.add(m.group(2)[4:].split("=", 1)[0].strip())
    return [k for k in names if k in ok]


def trainer_wait_s(script: str) -> float:
    """How long a script's steps may take to be reported: TRAINER_WAIT_S past its last timed step (`@N`), so a long
    drive (a step every 30 s for 15 min) is not cut at 120 s while its steps still land on time."""
    return TRAINER_WAIT_S + max((s.world_s or 0.0 for s in dev_until.trainer_steps(script)), default=0.0)


@dataclass
class Trainer:
    """A pushed script's steps reported in order (`trainer script: <step> ok|failed`, `trainer state:`,
    `trainer where:`)."""

    steps: list[str]
    lines: list[str] = field(default_factory=list)
    failed: list[str] = field(default_factory=list)
    wait_s: float = TRAINER_WAIT_S
    # Each step's `@N` (None for `@launch+N`: no stall check while it is next), the push's time and the last time
    # the runner showed it moves (any step reported, a finder started or ended).
    at_s: list[float | None] = field(default_factory=list)
    pushed: float | None = None
    moved: float | None = None
    finding: bool = False

    @classmethod
    def of(cls, script: str) -> Trainer:
        steps = dev_until.trainer_steps(script)
        return cls([s.text for s in steps], wait_s=trainer_wait_s(script),
                   at_s=[s.world_s if s.launch_s is None else None for s in steps])

    def stalled(self, elapsed: float) -> str | None:
        """Why the next step will not be reported (STEP_STALL_S past its time with the runner still), or None."""
        if not self.steps or self.pushed is None or not self.at_s or self.at_s[0] is None:
            return None
        since = max(self.pushed + self.at_s[0], self.moved if self.moved is not None else self.pushed)
        limit = FINDER_STALL_S if self.finding else STEP_STALL_S
        if elapsed - since < limit:
            return None
        return (f"trainer step {self.steps[0]!r} not reported {elapsed - since:.0f} s after its time "
                f"(@{self.at_s[0]:g}) with no step line meanwhile: the script runner is stuck; not reported: "
                f"{self.steps}")

    def line(self, line: str, elapsed: float | None = None) -> None:
        if not self.steps:
            return
        if elapsed is not None:
            m = STEP_LINE_RE.search(line)
            if m:
                self.moved = elapsed
                if m.group(4):
                    self.finding = m.group(4) == "started"
        step = self.steps[0]
        if step == "state":
            hit = "trainer state:" in line
        elif step == "where":
            hit = "trainer where:" in line
        else:
            m = re.search(r"trainer script: " + re.escape(step) + r" (ok|failed)\b", line)
            hit = bool(m)
            if m and m.group(1) == "failed":
                self.failed.append(step)
        if hit:
            self.lines.append(line[line.find("trainer "):][:300])
            self.steps.pop(0)
            if self.at_s:
                self.at_s.pop(0)
            if elapsed is not None:
                self.moved = elapsed

    @property
    def done(self) -> bool:
        return not self.steps


@dataclass
class Streaming:
    """Streaming has stopped once DirectStorage reads fell to at most max(STREAM_IDLE_MBS, STREAM_DROP x the peak
    since `started`) for STREAM_QUIET_WINDOWS windows and STREAM_QUIET_S in a row, STREAM_MIN_S or more after
    `started` (`how` quiet), or held level after the peak (`flat`) from STREAM_FLAT_FROM_S on. Lines shorter than
    STREAM_PEAK_S (VICTORY_DSTORAGE_LINE_S=1) are judged by the mean of the last STREAM_PEAK_S of them, as one 5 s
    line would be, only every second. (r11 compared each 1 s line with a tenth of the peak: the steady 20-50 MB/s
    between bursts was never quiet, and 44 settles of 2026-11-30/12-01 ran to the flat rule, median 26.6 s.)"""

    started: float
    peak: float = 0.0
    quiet: int = 0
    quiet_s: float = 0.0
    mbs: list[float] = field(default_factory=list)
    secs: list[float] = field(default_factory=list)
    done_at: float | None = None
    peak_i: int = 0
    how: str | None = None

    def line(self, line: str, elapsed: float) -> None:
        m = DSTORAGE_RE.search(line)
        if not m or self.done_at is not None:
            return
        v = float(m.group(1))
        w = DSTORAGE_SECS_RE.search(line)
        self.mbs.append(v)
        self.secs.append(float(w.group(1)) if w else STREAM_PEAK_S)
        level, full = self.level()
        if full > self.peak:
            self.peak, self.peak_i = full, len(self.mbs) - 1
        quiet = level <= max(STREAM_IDLE_MBS, STREAM_DROP * self.peak)
        self.quiet = self.quiet + 1 if quiet else 0
        self.quiet_s = self.quiet_s + self.secs[-1] if quiet else 0.0
        if elapsed - self.started < STREAM_MIN_S:
            return
        if self.quiet >= STREAM_QUIET_WINDOWS and self.quiet_s >= STREAM_QUIET_S:
            self.done_at, self.how = elapsed, "quiet"
        elif elapsed - self.started >= STREAM_FLAT_FROM_S and self.flat():
            self.done_at, self.how = elapsed, "flat"

    def span(self, seconds: float, after: int = -1) -> list[int]:
        """The newest windows (indices after `after`) that together cover `seconds`, or all of them."""
        out: list[int] = []
        covered = 0.0
        for i in range(len(self.mbs) - 1, after, -1):
            out.append(i)
            covered += self.secs[i]
            if covered >= seconds - 0.01:
                break
        return out[::-1]

    def level(self) -> tuple[float, float]:
        """MB/s over the newest STREAM_PEAK_S of windows (a 5 s line's figure), and the same per second of the whole
        STREAM_PEAK_S, for the peak: one early 1 s line does not count as a 5 s burst."""
        idx = self.span(STREAM_PEAK_S)
        read = sum(self.mbs[i] * self.secs[i] for i in idx)
        covered = sum(self.secs[i] for i in idx)
        return read / max(covered, 1e-9), read / max(covered, STREAM_PEAK_S)

    def flat(self) -> bool:
        """The windows after the peak over the last STREAM_FLAT_S held level: the later half's mean within
        STREAM_FLAT of the earlier half's (or STREAM_IDLE_MBS / 2), at most STREAM_FLAT_MAX_MBS."""
        idx = self.span(STREAM_FLAT_S, self.peak_i)
        if len(idx) < 2 or sum(self.secs[i] for i in idx) < STREAM_FLAT_S - 0.01:
            return False
        half = len(idx) // 2
        a = sum(self.mbs[i] for i in idx[:half]) / half
        b = sum(self.mbs[i] for i in idx[half:]) / (len(idx) - half)
        return b <= STREAM_FLAT_MAX_MBS and abs(b - a) <= max(STREAM_FLAT * a, STREAM_IDLE_MBS / 2)


def quiet_settled(job) -> bool:
    """An fps request whose streaming settle ended by its quiet rule measures at once (round 17): the steady gate's
    stricter rule (no read over STREAM_BUSY_MBS for STEADY_QUIET_S) after it ran to its STEADY_MAX_S cap in 14 of 21
    such requests of 2026-12-01 (p50 20.1 s) and measured while streaming anyway. ANYXBOXX_GATE_AFTER_QUIET=1 keeps
    the gate; a flat-ended, steady or no settle keeps it too."""
    s = job.streaming
    return (os.environ.get("ANYXBOXX_GATE_AFTER_QUIET", "") != "1" and s is not None and s.done_at is not None
            and getattr(s, "how", "quiet") == "quiet")


@dataclass
class Job:
    req: dict
    seq: int
    started: float
    phase: str = "send"
    phase_at: float = 0.0
    result: dict = field(default_factory=dict)
    trainer: Trainer | None = None
    steady: dev_until.Until | None = None
    streaming: Streaming | None = None
    snaps: list[str] = field(default_factory=list)
    snaps_asked: int = 0
    grep: list[str] = field(default_factory=list)
    grep_re: re.Pattern | None = None
    windows: list[tuple] = field(default_factory=list)
    measure_from: float = 0.0
    steps_at: float | None = None
    timeline: dev_timeline.Timeline | None = None
    marks: dict[str, float] = field(default_factory=dict)
    flip: dev_abab.Flip | None = None
    same_spot: bool = False
    where: tuple[float, float, float] | None = None
    polled_at: float | None = None


class Server:
    """The `run_timed_victory` monitor of `dev.py serve`: `feed(text, elapsed)` every `poll_s`."""

    poll_s = 0.5

    def __init__(self, root: Path, idle_s: float, snap_dir: Path, facts: dict, out=print, clock=time.time,
                 ready_s: float = READY_S):
        self.root = root
        self.ready_s = ready_s
        self.ready = False
        self.cutscene = False
        self.ready_asked: float | None = None
        self.ready_snap: str | None = None
        self.ready_next = 0.0
        self.ready_checks: list[dict] = []
        self.d = dirs(root)
        self.idle_s = idle_s
        self.snap_dir = snap_dir
        self.facts = facts
        self.out = out
        self.clock = clock
        self.world_at: float | None = None
        self.job: Job | None = None
        self.seq = 0
        self.idle_since: float | None = None
        self.served: list[dict] = []
        self.fatal: str | None = None
        self.fatal_at: float | None = None
        self.exiting_at: float | None = None
        # When the game last streamed (dstorage over STREAM_BUSY_MBS) or translated a shader: a measure starts only
        # STEADY_QUIET_S after it (at most STEADY_MAX_S later).
        self.busy_at = float("-inf")
        self.ended: dict | None = None
        self._partial = ""
        self.elapsed = 0.0
        # (gpud) Hooks: which queued requests this session may take, in order (`pick(paths) -> paths`); why the
        # session should end now that no request is in hand (`should_end(elapsed) -> str | None`); and a request
        # whose answer waits for the end of its launch (`defer(result, req) -> bool`: True when it took it); and a
        # failed request put back in the queue instead of answered (`requeue(result, req) -> bool`: True when it did).
        self.pick = None
        self.should_end = None
        self.defer = None
        self.requeue = None
        # The never wanted hold (`dev_hold.Hold`, gpud sets it): changed only between requests.
        self.hold = None
        self.holding = False
        self.measure_max_s = 0.0
        self.early_s = EARLY_S
        # Where the last request left the player (`placement` of its script) while nothing since moved them; a
        # request placing them there again skips its script and settle when `same_spot` (gpud --no-same-spot).
        self.spot: str | None = None
        self.same_spot = True
        # After its settle, a teleport request checks the player is still at its spot (PLACE_TOL_M).
        self.place_check = True
        for old in self.d["inbox"].glob("*"):
            old.unlink()
        self.status("boot")

    def status(self, state: str) -> None:
        job = self.job
        with contextlib.suppress(PermissionError):
            self._status(state, job)

    def _status(self, state: str, job: Job | None) -> None:
        now = self.clock()
        since = note_state(self.root, state, self.facts.get("launch"), len(self.served), now)
        write_whole(self.root / "status.json", json.dumps({
            "pid": os.getpid(), "state": state, "updated": now, "state_since": since,
            "elapsed_s": round(self.elapsed, 1),
            "world_at": self.world_at, "ready": self.ready, "cutscene": self.cutscene,
            "current": job.req["id"] if job else None,
            "phase": job.phase if job else None, "queue": len(queued(self.root)), "served": len(self.served),
            "features": list(FEATURES), **self.facts,
        }, indent=1))

    def summary(self) -> str:
        e = self.ended or {}
        return f"serve stop at {e.get('at_s', 0):.0f}s ({e.get('why', '')}); {len(self.served)} served"

    def feed(self, text: str, elapsed: float) -> str | None:
        self.elapsed = elapsed
        lines = (self._partial + text).split("\n")
        self._partial = lines.pop()
        for raw in lines:
            self._line(dev_early.ANSI_RE.sub("", raw), elapsed)
        if self.fatal is not None:
            if self.job is not None:
                self._finish(f"the game died while serving: {self.fatal}")
            if self.fatal_at is None:
                self.fatal_at = elapsed
            if elapsed - self.fatal_at >= dev_early.FATAL_GRACE_S:
                self.ended = {"how": "fatal", "why": self.fatal, "at_s": round(elapsed, 1)}
                self.status("ended")
                return "fatal"
            return None
        if self.exiting_at is not None:
            self.status("exiting")
            if elapsed - self.exiting_at >= EXIT_WAIT_S:
                self.ended = {"how": "until", "why": f"idle {self.idle_s:.0f} s (exit did not end the game)",
                              "at_s": round(elapsed, 1)}
                return "until"
            return None
        if self.world_at is None:
            self.status("boot")
            return None
        if not self.ready:
            self._ready_step(elapsed)
            if not self.ready:
                self.status("settling")
                return None
        if self.job is None:
            self.holding = False
            self._take(elapsed)
        if self.job is not None:
            self._step(elapsed)
            self.status("serving")
            return None
        why = self.should_end(elapsed) if self.should_end is not None else None
        if why:
            self.out(f"DEV serve: ending the session ({why})")
            self._send(["exit"])
            self.exiting_at = elapsed
            self.ended = {"how": "until", "why": why, "at_s": round(elapsed, 1)}
            self.status("exiting")
            return None
        if self.idle_since is None:
            self.idle_since = elapsed
        if elapsed - self.idle_since >= self.idle_s:
            self.out(f"DEV serve: idle {self.idle_s:.0f} s; ending the game")
            self._send(["exit"])
            self.exiting_at = elapsed
            self.ended = {"how": "until", "why": f"idle {self.idle_s:.0f} s", "at_s": round(elapsed, 1)}
        # One state while the never wanted hold settles (it flipped with idle every poll: 2 history lines a second).
        # gpud names why it idles (`idle_label(elapsed)`: "idle: <cause>"), for the 6 h idle split.
        label = getattr(self, "idle_label", None)
        self.status("holding never wanted" if self.holding else (label(elapsed) if label else "idle"))
        return None

    def _line(self, line: str, elapsed: float) -> None:
        if self.fatal is None:
            self.fatal = dev_early.fatal_line(line)
        if self.hold is not None:
            self.hold.line(line)
        if self.world_at is None:
            m = dev_early.PACING_RE.search(line)
            if m and float(m.group(6)) >= dev_until.dev_stats.WORLD_DRAWS_MIN or dev_until.WORLD_LINE in line:
                self.world_at = elapsed
                self.out(f"DEV serve: world up at {elapsed:.0f}s; checking for free roam from {elapsed + self.ready_s:.0f}s")
        m = SNAP_SAVED_RE.search(line)
        if m and self.ready_asked is not None and not self.ready:
            self.ready_snap = m.group(1).strip()
        busy = BUSY_RE.search(line)
        if busy and (busy.group(1) is None or float(busy.group(1)) > STREAM_BUSY_MBS):
            self.busy_at = elapsed
        job = self.job
        if job is None:
            return
        if busy and job.phase == "measure" and elapsed >= job.measure_from:
            c = job.result.setdefault("measure_busy", {"translated": 0, "streaming_lines": 0})
            c["translated" if busy.group(1) is None else "streaming_lines"] += 1
        flipping = job.flip is not None and job.phase == "abab"
        if job.grep_re is not None and job.grep_re.search(line):
            job.grep.append((job.flip.grep_hit() if flipping else "") + line)
        if job.trainer is not None:
            job.trainer.line(line, elapsed)
        if job.steady is not None:
            job.steady.feed(line + "\n", elapsed)
        if job.streaming is not None:
            job.streaming.line(line, elapsed)
        m = SNAP_SAVED_RE.search(line)
        if m and job.phase == "snap":
            job.snaps.append(m.group(1).strip())
        w = WHERE_RE.search(line) if job.phase in ("place", "settle") else None
        if w:
            job.where = (float(w.group(1)), float(w.group(2)), float(w.group(3)))
        if job.phase == "measure" and elapsed >= job.measure_from:
            w = PACING_FULL_RE.search(line)
            if w:
                job.windows.append(tuple(float(x) for x in w.groups()))
        if flipping:
            w = PACING_FULL_RE.search(line)
            if w:
                late = job.flip.window(tuple(float(x) for x in w.groups()), elapsed)
                if late is not None and late.measure:
                    late.measure = measure(late.windows)
            if m and job.flip.state == "snap":
                job.flip.current.snaps.append(m.group(1).strip())
            d = DROPPED_RE.search(line)
            if d:
                job.flip.dropped(float(d.group(1)), elapsed)
            mk = SEGMENT_MARK_RE.search(line)
            if mk and mk.group(1) == job.req["id"] and mk.group(3) == job.flip.spec["name"]:
                job.flip.marked(int(mk.group(2)), mk.group(4))
            job.flip.card_line(line, elapsed)
            # (Until round 17 this sat under the timeline's snap line below, so no segment was ever marked noisy.)
            load = dev_window.LOAD_RE.search(line)
            if load:
                job.flip.load(float(load.group(1)), elapsed)
        if m and job.phase == "timeline":
            job.timeline.saved(m.group(1).strip(), elapsed)

    def _ready_step(self, elapsed: float) -> None:
        """Free roam yet? A snap every READY_RETRY_S from world + ready_s until one is clear."""
        if self.ready_asked is None:
            if elapsed >= max(self.world_at + self.ready_s, self.ready_next):
                self.seq += 1
                write_whole(self.d["inbox"] / f"{8000 + self.seq:04d}.req", "snap\n")
                self.ready_asked, self.ready_snap = elapsed, None
            return
        if self.ready_snap is None and elapsed - self.ready_asked < SNAP_WAIT_S:
            return
        seen = picture(Path(self.ready_snap)) if self.ready_snap else None
        self.ready_checks.append({"at_s": round(elapsed, 1), "picture": seen, "snap": self.ready_snap})
        self.ready_asked = None
        if seen in ("letterbox", "black"):
            if elapsed - self.world_at >= READY_WAIT_S:
                self.ready = self.cutscene = True
                self.out(f"DEV serve: WARNING still {seen} {elapsed - self.world_at:.0f} s after the world: serving, "
                         "teleport requests refused (start from a free-roam save: --save house_spawn)")
                return
            self.out(f"DEV serve: {seen} picture at {elapsed:.0f}s (a cutscene or a fade); again in {READY_RETRY_S:.0f} s")
            self.ready_next = elapsed + READY_RETRY_S
            return
        self.ready = True
        why = "no letterbox" if seen in ("clear", "dark") else "picture not checked"
        self.out(f"DEV serve: free roam at {elapsed:.0f}s ({why}); taking requests from {self.d['queue']}")

    def _take(self, elapsed: float) -> None:
        paths = queued(self.root)
        for path in (self.pick(paths) if self.pick is not None else paths):
            if self.hold is not None:
                peek = read_json(path)
                if peek is None:
                    continue
                if not self.hold.ready(peek, elapsed, self._send):
                    self.holding = True
                    return
                self.facts.update(self.hold.facts())
            taken = path.with_suffix(".taken")
            try:
                os.replace(path, taken)
                req = json.loads(taken.read_text(encoding="utf-8"))
            except (OSError, ValueError):
                continue
            for old in self.d["inbox"].glob("*.out"):
                old.unlink(missing_ok=True)
            self.seq += 1
            self.idle_since = None
            self.job = Job(req, self.seq, elapsed, phase_at=elapsed)
            self.job.result = {"id": req["id"], "job": req.get("job"), **({"for": req["for"]} if req.get("for")
                                                                          else {}), "waited_s": round(self.clock() - float(
                req.get("queued_at", self.clock())), 1)}
            if req.get("folded"):
                self.job.result["folded"] = req["folded"]
            if self.world_at is not None:
                # How long the game had been in its world when this request began (audit round 7: not recorded).
                self.job.result["launch_age_s"] = round(elapsed - self.world_at, 1)
            asked = float(req.get("measure_s") or 0)
            if self.measure_max_s > 0 and asked > self.measure_max_s:
                # gpud --measure-max-s: 53 ABABs of 2026-11-30 had the same same-side spread with 20 s segments as
                # with 30 s (15.5% and 17.4%); a longer single window adds card time, not a better verdict.
                req["measure_s"] = self.measure_max_s
                self.job.result["measure_capped"] = {"asked_s": asked, "measured_s": self.measure_max_s}
            self.out(f"DEV serve: request {req['id']} taken ({len(queued(self.root))} more queued)")
            bad = unsafe_values(req)
            if bad:
                self.job.req = {k: v for k, v in req.items() if k not in ("set", "unset", "script")}
                self._finish(f"refused: a line break or control character in {', '.join(bad)} (it would inject "
                             "commands into the game)")
                return
            if self.cutscene and teleports(req.get("script")):
                self._finish("a cutscene still plays (letterboxed snaps since the world): a teleport would be undone")
                return
            if req.get("grep"):
                try:
                    self.job.grep_re = re.compile(req["grep"])
                except re.error as exc:
                    self._finish(f"--grep {req['grep']!r}: {exc}")
                    return
            lines = [f"mark request {req['id']} begin"]
            lines += [f"set {k}={v}" for k, v in req.get("set", {}).items()]
            lines += [f"set {k}=" for k in req.get("unset", [])]
            place = placement(req.get("script"))
            if (self.same_spot and place is not None and place == self.spot and req.get("settle") == "streaming"
                    and not req.get("settle_given")):
                self.job.same_spot = True
                self.job.result["same_spot"] = place
            elif req.get("script"):
                lines.append(f"script {req['script']}")
                self.job.trainer = Trainer.of(req["script"])
            self._send(lines)
            return

    def _send(self, lines: list[str]) -> None:
        bad = [line for line in lines if UNSAFE_RE.search(line)]
        if bad:
            self.out(f"DEV serve: not sent (a control character would inject commands): {bad!r}")
            lines = [line for line in lines if line not in bad]
            if not lines:
                return
        seq = self.job.seq if self.job else 9000 + self.seq
        write_whole(self.d["inbox"] / f"{seq:04d}.req", "\n".join(lines) + "\n")

    def _next(self, job: Job, phase: str, elapsed: float) -> None:
        phases = job.result.setdefault("phases_s", {})
        phases[job.phase] = round(phases.get(job.phase, 0.0) + elapsed - job.phase_at, 1)
        job.phase, job.phase_at = phase, elapsed

    def _step(self, elapsed: float) -> None:
        job = self.job
        req = job.req

        def took() -> float:
            return elapsed - job.phase_at

        if job.phase == "send":
            out = self.d["inbox"] / f"{job.seq:04d}.out"
            if out.exists():
                for line in out.read_text(encoding="utf-8").splitlines():
                    if SKIPPED_RE.search(line):
                        job.result.setdefault("game", []).append(line)
                        job.result.setdefault("skipped", []).append(SKIPPED_RE.search(line).group(2))
                        continue
                    m = OUT_RE.search(line)
                    if m:
                        job.result.setdefault("game", []).append(line)
                        if m.group(3) == "failed":
                            job.result.setdefault("refused", []).append(f"{m.group(2)}: {m.group(4)}")
                if job.result.get("refused"):
                    self._finish("refused: " + "; ".join(job.result["refused"]))
                    return
                self._next(job, "trainer", elapsed)
                if job.trainer is not None:
                    job.trainer.pushed = elapsed
            elif took() > SEND_WAIT_S:
                self._finish(f"the game did not answer the request in {SEND_WAIT_S:.0f} s (VICTORY_SERVE_DIR?)")
                return
        if job.phase == "trainer":
            if job.trainer is None or job.trainer.done:
                if job.trainer is not None:
                    job.result["trainer"] = job.trainer.lines
                    if job.trainer.failed:
                        job.result["trainer_failed"] = job.trainer.failed
                job.steps_at = elapsed
                mode = req.get("settle") or ("steady" if float(req.get("steady_s", 0)) > 0 else "none")
                if job.same_spot:
                    mode = "same_spot"
                elif mode == "none" and measures(req) and elapsed - (self.world_at or elapsed) < self.early_s:
                    mode = "streaming"
                    job.result["settle_why"] = f"taken {elapsed - self.world_at:.0f} s after the world came up"
                job.result["settle"] = mode
                if mode == "steady":
                    job.steady = dev_until.Until([dev_until.Cond("steady", float(req["steady_s"]))])
                elif mode == "streaming":
                    job.streaming = Streaming(elapsed)
                self._next(job, "settle", elapsed)
            elif took() > job.trainer.wait_s:
                self._finish(f"trainer steps not reported after {job.trainer.wait_s:.0f} s: {job.trainer.steps}")
                return
            elif job.trainer.stalled(elapsed):
                self._finish(job.trainer.stalled(elapsed))
                return
        if job.phase == "settle":
            if self._poll_place(job, elapsed):
                return
            done = (job.steady is None and job.streaming is None
                    or job.steady is not None and bool(job.steady.steady_at)
                    or job.streaming is not None and job.streaming.done_at is not None)
            if done or took() > SETTLE_WAIT_S:
                job.result["settled"] = done
                if not done:
                    job.result["settle_timeout_s"] = SETTLE_WAIT_S
                    self.out(f"DEV serve: request {req['id']} settle ({job.result['settle']}) not done in "
                             f"{SETTLE_WAIT_S:.0f} s: going on")
                if job.streaming is not None:
                    job.result["settle_mbs"] = job.streaming.mbs
                    if job.streaming.how:
                        job.result["settle_how"] = job.streaming.how
                self._check_place(job, elapsed)
        if job.phase == "place":
            self._place_step(job, elapsed)
            if self.job is None:
                return
        if job.phase == "snap":
            if len(job.snaps) < snap_count(req) and len(job.snaps) >= job.snaps_asked:
                job.snaps_asked += 1
                self.seq += 1
                job.seq = self.seq
                self._send(["snap"])
            elif len(job.snaps) >= snap_count(req) or (job.snaps and took() > SNAP_WAIT_S * job.snaps_asked):
                dest = self.d["results"] / req["id"]
                dest.mkdir(parents=True, exist_ok=True)
                job.result["snaps"] = []
                for src in map(Path, job.snaps):
                    if src.exists():
                        shutil.copy2(src, dest / src.name)
                        job.result["snaps"].append(str(dest / src.name))
                        facts = picture_facts(src) or {"picture": None}
                        job.result["picture"] = facts["picture"]
                        if "dark_share" in facts:
                            job.result["dark_share"] = facts["dark_share"]
                if job.result.get("picture") == "dark":
                    job.result.setdefault("notes", []).append(
                        f"picture=dark: a lit sky over flat black geometry ({job.result['dark_share']:.0%} of the lower "
                        "frame dark and untextured): the world may be drawn without its surfaces; look at the PNG")
                if job.result.get("picture") == "letterbox":
                    if self.facts.get("nudge") and teleports(req.get("script")):
                        self._finish("the snap is letterboxed with the idle camera kept off: a cutscene plays, "
                                     "the teleport did nothing useful")
                        return
                    job.result.setdefault("notes", []).append(
                        "letterboxed: a cutscene" if self.facts.get("nudge") else
                        "letterboxed: the idle camera (no pad input for a while; the player is still in free roam)"
                        " or a cutscene: look at the PNG")
                self._measure_or_done(job, elapsed)
            elif took() > SNAP_WAIT_S * job.snaps_asked:
                job.result["snaps"] = []
                job.result.setdefault("notes", []).append(f"no snap written in {SNAP_WAIT_S:.0f} s")
                self._measure_or_done(job, elapsed)
        if job.phase == "measure" and elapsed - job.phase_at >= float(req.get("measure_s", 0)):
            job.result["measure"] = measure(job.windows)
            self._finish(None)
        if job.phase == "steady" and (elapsed - self.busy_at >= STEADY_QUIET_S
                                       or elapsed - job.phase_at >= STEADY_MAX_S):
            self._measure_or_done(job, elapsed)
        if job.phase == "abab":
            self._abab_step(job, elapsed)
        if job.phase == "timeline":
            self._timeline_step(job, elapsed)

    def _timeline_step(self, job: Job, elapsed: float) -> None:
        """A folded timeline request (tools/dev_timeline.py): its time and its snaps-at, then its snap or measure."""

        def send(lines: list[str]) -> None:
            self.seq += 1
            job.seq = self.seq
            self._send(lines)

        if job.timeline.step(elapsed, send):
            job.result["session_snaps"] = job.timeline.answer(self.d["results"] / job.req["id"])
            self._snap_or_measure(job, elapsed)

    def _check_place(self, job: Job, elapsed: float) -> None:
        """After the settle: a request that teleported asks where the player is (phase `place`); the rest go on."""
        if self.place_check and job.trainer is not None and teleport_target(job.req.get("script")) is not None:
            self.seq += 1
            job.seq = self.seq
            job.where = None
            self._send(["script where"])
            self._next(job, "place", elapsed)
            return
        self._settled(job, elapsed)

    def _settled(self, job: Job, elapsed: float) -> None:
        if job.req.get("abab"):
            # Served without a settle, the first segment runs slow (audit round 7: -12%): a warm-up first.
            job.flip = dev_abab.Flip({**job.req["abab"], "warmup": job.result.get("settle") == "none"})
            self._abab_segment(job, elapsed)
        else:
            self._snap_or_measure(job, elapsed)

    def _place_step(self, job: Job, elapsed: float) -> None:
        """The player still at the teleport's spot goes on; one put back is teleported and settled again, at most
        PLACE_RETRIES times, then the request fails."""
        req = job.req
        if job.where is None:
            if elapsed - job.phase_at <= WHERE_WAIT_S:
                return
            job.result.setdefault("notes", []).append(
                f"where the player is after the settle was not reported in {WHERE_WAIT_S:.0f} s: not checked")
            self._settled(job, elapsed)
            return
        target = teleport_target(req["script"])
        pos = [round(v, 2) for v in job.where]
        off = ((job.where[0] - target[0]) ** 2 + (job.where[1] - target[1]) ** 2) ** 0.5
        job.result["where_after_settle"] = pos
        if off <= PLACE_TOL_M:
            self._settled(job, elapsed)
            return
        self._undone(job, elapsed, pos, off, "after the settle")

    def _poll_place(self, job: Job, elapsed: float) -> bool:
        """During the settle of a teleport request early in its launch (WHERE_POLL_UNTIL_S): the position read every
        WHERE_POLL_S; True when the player was found put back (sent again, or the request failed)."""
        if not (self.place_check and job.trainer is not None and self.world_at is not None
                and elapsed - self.world_at <= WHERE_POLL_UNTIL_S):
            return False
        target = teleport_target(job.req.get("script"))
        if target is None:
            return False
        if job.where is not None:
            where, job.where = job.where, None
            off = ((where[0] - target[0]) ** 2 + (where[1] - target[1]) ** 2) ** 0.5
            if off > PLACE_TOL_M:
                self._undone(job, elapsed, [round(v, 2) for v in where], off, "during the settle")
                return True
        if job.polled_at is None or elapsed - job.polled_at >= WHERE_POLL_S:
            self.seq += 1
            job.seq = self.seq
            job.polled_at = elapsed
            self._send(["script where"])
        return False

    def _undone(self, job: Job, elapsed: float, pos: list[float], off: float, when: str) -> None:
        """The player is `off` m from the teleport's spot: teleported and settled again, at most PLACE_RETRIES times,
        then the request fails."""
        req = job.req
        undone = job.result.setdefault("teleport_undone", [])
        undone.append({"at_s": round(elapsed, 1), "world_s": round(elapsed - (self.world_at or 0.0), 1), "pos": pos,
                       "off_m": round(off, 1), "when": when})
        again = len(undone) <= PLACE_RETRIES
        self.out(f"DEV serve: request {req['id']}: teleport undone, the player is at {pos} {when}, "
                 f"{off:.0f} m from the spot; " + ("sending it again" if again else "giving up"))
        if not again:
            self._finish(f"teleport undone {len(undone)} times: after each settle the player was back at {pos}, "
                         f"{off:.0f} m from the spot (the game put them back where the save left them)")
            return
        self.seq += 1
        job.seq = self.seq
        job.steady = job.streaming = None
        job.polled_at = job.where = None
        self._send([f"script {req['script']}"])
        job.trainer = Trainer.of(req["script"])
        job.trainer.pushed = elapsed
        self._next(job, "trainer", elapsed)

    def _abab_segment(self, job: Job, elapsed: float) -> None:
        """Starts the next --abab segment: its mark line and, after the first (whose value went out with the
        request's switches), its switch's value."""
        f = job.flip
        i = len(f.segments)
        name, value = f.spec["name"], f.next_value()
        self.seq += 1
        job.seq = self.seq
        self._send([f"mark request {job.req['id']} segment {i + 1} {name}={value}"]
                   + ([f"set {name}={value}"] if i else []))
        f.start(elapsed, self.seq)
        if not i:
            self._next(job, "abab", elapsed)

    def _abab_step(self, job: Job, elapsed: float) -> None:
        """A segment: the game's answer to its change (a refusal fails the request), its time, then its PNG."""
        f = job.flip
        seg = f.current
        if not seg.answered:
            out = self.d["inbox"] / f"{seg.seq:04d}.out"
            if out.exists():
                seg.answered = True
                refused = [f"{m.group(2)}: {m.group(4)}" for m in map(OUT_RE.search, out.read_text(
                    encoding="utf-8").splitlines()) if m and m.group(3) == "failed"]
                if refused:
                    job.result["refused"] = refused
                    self._abab_done(job)
                    self._finish(f"refused in segment {seg.index + 1}: " + "; ".join(refused))
                    return
            elif elapsed - seg.began > SEND_WAIT_S:
                self._abab_done(job)
                self._finish(f"the game did not answer segment {seg.index + 1}'s change in {SEND_WAIT_S:.0f} s")
                return
            else:
                return
        if f.state == "run":
            if elapsed < seg.ends:
                return
            seg.measure = measure(seg.windows)
            if snap_count(job.req) > 0:
                self.seq += 1
                job.seq = self.seq
                self._send(["snap"])
                seg.snap_asked = elapsed
                f.state = "snap"
                return
        elif seg.snaps or elapsed - seg.snap_asked > SNAP_WAIT_S:
            self._abab_snaps(job, seg)
        else:
            return
        if not f.more and f.extend():
            self.out(f"DEV serve: request {job.req['id']} abab not decided after {len(f.segments)} segments: "
                     f"{dev_abab.EXTEND} more")
        if f.more:
            self._abab_segment(job, elapsed)
        else:
            self._abab_done(job)
            self._finish(None)

    def _abab_snaps(self, job: Job, seg: dev_abab.Segment) -> None:
        dest = self.d["results"] / job.req["id"]
        dest.mkdir(parents=True, exist_ok=True)
        kept = []
        for src in map(Path, seg.snaps):
            if src.exists():
                to = dest / f"seg{seg.index + 1}{seg.side}-{src.name}"
                shutil.copy2(src, to)
                kept.append(str(to))
                facts = picture_facts(src) or {"picture": None}
                seg.picture = facts["picture"]
                seg.dark_share = facts.get("dark_share")
        if not kept:
            job.result.setdefault("notes", []).append(f"segment {seg.index + 1}: no snap written in {SNAP_WAIT_S:.0f} s")
        seg.snaps = kept

    def _abab_done(self, job: Job) -> None:
        """The segments so far into the result (`abab`, `snaps`, `picture`) and results/<id>/abab.txt."""
        dark_side = dev_abab.dark_side(job.flip, DARK_JUMP)
        ab = job.flip.result()
        job.result["abab"] = ab
        job.result["snaps"] = [p for s in ab["segments"] for p in s["snaps"]]
        pics = [s["picture"] for s in ab["segments"] if s["picture"]]
        if pics:
            job.result["picture"] = next((k for k in ("letterbox", "dark") if k in pics), pics[-1])
        if dark_side:
            job.result.setdefault("notes", []).append(
                f"side {dark_side} ({ab['name']}={ab['values'][dev_abab.SIDES.index(dark_side)]}) is picture=dark: its "
                f"PNGs' flat black share is {DARK_JUMP:.0%}+ above the other side's: look at the PNGs")
        if "letterbox" in pics:
            job.result.setdefault("notes", []).append("a segment's snap is letterboxed (a cutscene?): look at the PNGs")
        dest = self.d["results"] / job.req["id"]
        dest.mkdir(parents=True, exist_ok=True)
        write_whole(dest / "abab.txt", "".join(row + "\n" for row in ab["table"]))

    def _snap_or_measure(self, job: Job, elapsed: float) -> None:
        if job.req.get("timeline") and job.timeline is None:
            # Its pad script and menu drive start now; its --seconds and --snaps-at count from here.
            job.timeline = dev_timeline.Timeline(job.req["timeline"], elapsed)
            self.seq += 1
            job.seq = self.seq
            self._send([f"mark request {job.req['id']} timeline"] + dev_timeline.lines(job.req["timeline"]))
            self._next(job, "timeline", elapsed)
            return
        if snap_count(job.req) > 0:
            note_adapting(job, elapsed)
            self.seq += 1
            job.seq = self.seq
            job.snaps_asked = 1
            self._send(["snap"])
            self._next(job, "snap", elapsed)
        else:
            self._measure_or_done(job, elapsed)

    def _measure_or_done(self, job: Job, elapsed: float) -> None:
        if float(job.req.get("measure_s", 0)) > 0 and job.phase != "steady" and \
                elapsed - self.busy_at < STEADY_QUIET_S and not quiet_settled(job):
            # Streaming or translating still: the measure waits for the spot to be steady (fps spread 2026-12-01).
            self._next(job, "steady", elapsed)
            return
        if job.phase == "steady":
            job.result["steady_wait_s"] = round(elapsed - job.phase_at, 1)
            if elapsed - self.busy_at < STEADY_QUIET_S:
                job.result.setdefault("notes", []).append(
                    f"measured while still streaming or translating (not steady after {STEADY_MAX_S:.0f} s)")
        if float(job.req.get("measure_s", 0)) > 0:
            self.seq += 1
            job.seq = self.seq
            self._send([f"mark request {job.req['id']} measure {job.req['measure_s']} s"])
            # A pacing window logged in the first 4.5 s mostly covers frames from before the measure began.
            job.measure_from = elapsed + 4.5
            self._next(job, "measure", elapsed)
        else:
            self._finish(None)

    def _finish(self, error: str | None) -> None:
        job = self.job
        self._next(job, "done", self.elapsed)
        if self.hold is not None:
            job.result.update(self.hold.facts())
            self.hold.served(job.req)
        job.result.update(ok=error is None, error=error, served_s=round(self.elapsed - job.started, 1),
                          at_s=round(self.elapsed, 1), log=self.facts.get("log"))
        if job.req.get("script"):
            ok = error is None and not job.result.get("trainer_failed")
            self.spot = placement(job.req["script"]) if ok else None
        if job.req.get("grep"):
            dest = self.d["results"] / job.req["id"]
            dest.mkdir(parents=True, exist_ok=True)
            write_whole(dest / "grep.txt", "".join(line + "\n" for line in job.grep))
            job.result["grep"] = {"regex": job.req["grep"], "lines": len(job.grep), "file": str(dest / "grep.txt"),
                                  "first": job.grep[:20]}
        undo = applied_sets(job)
        if undo and self.fatal is None:
            self.seq += 1
            job.seq = self.seq
            self._send([f"set {k}=" for k in undo])
        requeued = error is not None and self.requeue is not None and self.requeue(job.result, job.req)
        note_request(self.root, job.result, bool(requeued), self.clock())
        if requeued:
            error = f"{error}; queued again"
        elif self.defer is None or not self.defer(job.result, job.req):
            write_result(self.root, job.result)
            (self.d["queue"] / f"{job.req['id']}.taken").unlink(missing_ok=True)
        self.out(f"DEV serve: request {job.req['id']} {'ok' if error is None else 'FAILED'} in "
                 f"{job.result['served_s']:.0f}s {json.dumps(job.result.get('phases_s', {}))}"
                 + (f" ({error})" if error else ""))
        self.served.append(job.result)
        self.job = None
        self.idle_since = self.elapsed

    def abandon(self, why: str) -> None:
        """The game ended with a request in hand: answer it with `why`."""
        if self.job is not None:
            self._finish(why)
        self.status("ended")


def measures(req: dict) -> bool:
    """Whether a request takes numbers of its own (a measured window or --abab segments)."""
    return float(req.get("measure_s") or 0) > 0 or bool(req.get("abab"))


def snap_count(req: dict) -> int:
    """How many snaps a request asks for (`snaps`, or 1 for `snap: true`)."""
    return int(req.get("snaps") or (1 if req.get("snap") else 0))


def note_adapting(job: Job, elapsed: float) -> None:
    """Records how long after the trainer steps the first snap was asked for, and notes a snap of a teleport
    taken before the exposure can have adapted (ADAPT_S)."""
    if job.steps_at is None or job.same_spot or not teleports(job.req.get("script")):
        return
    age = elapsed - job.steps_at
    job.result["snap_after_steps_s"] = round(age, 1)
    if age < ADAPT_S:
        job.result.setdefault("notes", []).append(
            f"snap {age:.1f} s after a teleport: the exposure is still adapting (a dark room to daylight is washed out"
            f" white for a few seconds); judge the look from a snap {ADAPT_S:.0f} s or more after it")


def write_result(root: Path, result: dict) -> None:
    """A request's answer: results/<id>/result.json, then results/<id>.json (what `ask` waits for), both whole."""
    d = root / "results" / result["id"]
    d.mkdir(parents=True, exist_ok=True)
    text = json.dumps(result, indent=1)
    write_whole(d / "result.json", text)
    write_whole(root / "results" / f"{result['id']}.json", text)


def result_fields(r: dict) -> str:
    m = r.get("measure") or {}
    parts = [f"id={r['id']}", f"waited_s={r.get('waited_s', 0):.0f}", f"served_s={r.get('served_s', 0):.0f}"]
    parts += [f"{k}_s={v:.0f}" for k, v in (r.get("phases_s") or {}).items()]
    if "settle" in r:
        parts.append(f"settle={r['settle']}")
    if "settled" in r:
        parts.append(f"settled={'yes' if r['settled'] else 'no'}")
    if "settle_timeout_s" in r:
        parts.append(f"settle_timeout_s={r['settle_timeout_s']:g}")
    for k in ("fps", "p50_ms", "p99_ms", "max_ms", "over100", "windows"):
        if k in m:
            parts.append(f"{k}={m[k]}")
    if r.get("snaps") is not None:
        parts.append(f"snaps={len(r['snaps'])}")
    if r.get("picture"):
        parts.append(f"picture={r['picture']}")
    if r.get("snap_after_steps_s") is not None:
        parts.append(f"snap_after_steps_s={r['snap_after_steps_s']}")
    if r.get("grep"):
        parts.append(f"grep_lines={r['grep']['lines']}")
    if r.get("abab"):
        parts.append(dev_abab.fields(r["abab"]))
    sess = r.get("session") or {}
    for k in ("boot_s", "settled_s", "fps"):
        if sess.get(k) is not None:
            parts.append(f"session_{k}={sess[k]}")
    return " ".join(parts)
