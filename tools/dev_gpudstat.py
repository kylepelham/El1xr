"""`dev.py gpud --status` throughput: what the card did over the last hour, from SERVE_DIR/history.jsonl.

gpud and the serve loop append two kinds of line there (`dev_serve.note_state`, `dev_serve.note_request`):
- `{"kind": "state", "state", "t0", "t1", "launch", "served"}`: a daemon or game state that ended (the gpu lock wait,
  a card-test drain or hand-over, a boot, serving, idle, ...), with the requests that launch had served by then;
  status.json's `state` and `state_since` give the state still open.
- `{"kind": "request", "t", "id", "job", "ok", "error", "requeued", "phases_s", "served_s", "settle_timeout_s"}`:
  every request a game served, including those put back in the queue (refused for a setting the build lacks).

`throughput_lines` turns that into: served per hour; the game time split (measure, settle, trainer, other) and
settle timeouts; the wall time split by state; waste (refusals, empty launches, card-test drain and hand-over, lock
waits); and the queue per job.
"""

from __future__ import annotations

import json
import statistics
import time
from collections import Counter
from pathlib import Path

WINDOW_S = 3600.0
# phases_s keys (dev_serve `_next`) in each game time share.
SHARES = {"measure": ("measure", "snap", "abab"), "settle": ("settle", "place"), "trainer": ("send", "trainer")}
# status.json states (gpud `write_status`, the serve loop's `status`) in each wall time share.
WALL = {
    "serving": ("serving",),
    "boot": ("switching", "copying", "boot", "settling"),
    "idle": ("idle",),
    "exit": ("exiting", "ended"),
    "drain": ("waiting for card tests to end",),
    "handover": ("yielding to card tests",),
    "lock": ("waiting for the gpu lock",),
}


def read_history(root: Path, since: float) -> list[dict]:
    """The history lines that end after `since` (a line that does not parse is skipped)."""
    out = []
    try:
        text = (root / "history.jsonl").read_text(encoding="utf-8")
    except OSError:
        return out
    for line in text.splitlines():
        try:
            e = json.loads(line)
        except ValueError:
            continue
        if float(e.get("t1", e.get("t", 0))) >= since:
            out.append(e)
    return out


def _open_state(status: dict, now: float) -> dict | None:
    """The state status.json holds, open since `state_since`, as a history line ending now."""
    since = status.get("state_since")
    if since is None or not status.get("state"):
        return None
    return {"kind": "state", "state": status["state"], "t0": float(since), "t1": now, "launch": status.get("launch"),
            "served": status.get("served"), "open": True}


def summarize(events: list[dict], status: dict, now: float, window_s: float = WINDOW_S) -> dict:
    since = now - window_s
    states = [e for e in events if e.get("kind") == "state"]
    cur = _open_state(status, now)
    if cur is not None:
        states.append(cur)
    wall: Counter = Counter()
    launches: dict = {}
    first = now
    for e in states:
        t0, t1 = max(float(e["t0"]), since), min(float(e["t1"]), now)
        if t1 <= t0:
            continue
        first = min(first, t0)
        name = wall_key(e["state"], WALL)
        wall[name] += t1 - t0
        if e.get("launch") is not None and e.get("served") is not None:
            lx = launches.setdefault(e["launch"], {"served": 0, "open": False, "s": 0.0})
            lx["served"] = max(lx["served"], int(e.get("served") or 0))
            lx["open"] = lx["open"] or bool(e.get("open"))
            lx["s"] += t1 - t0
    reqs = [e for e in events if e.get("kind") == "request" and float(e["t"]) >= since]
    game: Counter = Counter()
    for r in reqs:
        for k, v in (r.get("phases_s") or {}).items():
            share = next((s for s, keys in SHARES.items() if k in keys), "other")
            game[share] += float(v)
        first = min(first, float(r["t"]) - float(r.get("served_s") or 0))
    refused = [r for r in reqs if "refused" in (r.get("error") or "")]
    empty = [n for n, lx in launches.items() if not lx["served"] and not lx["open"]]
    covered = max(now - max(first, since), 1.0)
    answered = [r for r in reqs if not r.get("requeued")]
    return {
        "window_s": window_s, "covered_s": covered,
        "served": len(answered), "ok": sum(1 for r in answered if r.get("ok")),
        "per_h": len(answered) * 3600.0 / covered, "abab": sum(1 for r in answered if "abab" in (r.get("phases_s") or {})),
        "game": dict(game), "game_s": sum(game.values()),
        "settle_timeouts": sum(1 for r in reqs if r.get("settle_timeout_s")),
        "same_spot": sum(1 for r in reqs if r.get("same_spot")),
        "wall": dict(wall),
        "refused": len(refused), "refused_s": sum(float(r.get("served_s") or 0) for r in refused),
        "requeued": sum(1 for r in reqs if r.get("requeued")),
        "failed": sum(1 for r in answered if not r.get("ok")),
        "launches": len(launches), "empty": len(empty),
        "empty_s": sum(launches[n]["s"] for n in empty),
    }


def _min(s: float) -> str:
    return f"{s / 60:.1f}"


def throughput_lines(root: Path, status: dict, queue: list[dict], now: float | None = None,
                     window_s: float = WINDOW_S) -> list[str]:
    now = time.time() if now is None else now
    s = summarize(read_history(root, now - window_s), status, now, window_s)
    head = f"throughput (last {_min(s['covered_s'])} of {window_s / 60:.0f} min)"
    if not s["served"] and not s["wall"]:
        lines = [f"throughput: no history yet ({root / 'history.jsonl'})"]
    else:
        g = s["game_s"] or 1.0
        wall = s["wall"]
        split = " ".join(f"{k} {100 * s['game'].get(k, 0) / g:.0f}%" for k in (*SHARES, "other"))
        served = (f"{head}: served {s['served']} ({s['ok']} ok, {s['failed']} failed, {s['abab']} abab) = "
                  f"{s['per_h']:.1f}/h; game time {_min(s['game_s'])} min: {split}; settle timeouts "
                  f"{s['settle_timeouts']}, same-spot skips {s['same_spot']}")
        waste = (f"waste: refused {s['refused']} ({_min(s['refused_s'])} min, {s['requeued']} put back), empty "
                 f"launches {s['empty']}/{s['launches']} ({_min(s['empty_s'])} min), card-test drain "
                 f"{_min(wall.get('drain', 0))} min, hand-over {_min(wall.get('handover', 0))} min, lock wait "
                 f"{_min(wall.get('lock', 0))} min")
        lines = [served, "wall min: " + " ".join(f"{k} {_min(wall.get(k, 0))}" for k in (*WALL, "other")), waste]
    jobs = Counter(e.get("job") or "?" for e in queue)
    lines.append("queued per job: " + (", ".join(f"{j} {n}" for j, n in jobs.most_common()) or "none"))
    return lines


# The 6 h view (`gpud --status`, coordinator 2026-11-30 22:10): where the wall went, by state, and served per hour.
SIX_H_S = 6 * 3600.0
WALL6 = {
    "serving": ("serving",),
    "boot": ("switching", "copying", "boot", "starting", "waiting for the gpu lock"),
    "settle": ("settling", "holding never wanted"),
    "exit": ("exiting", "ended"),
    "idle": ("idle",),
    "timeline": ("idle: timeline",),
    "held": ("idle: held group",),
    "ram_refused": ("waiting for free RAM",),
    "card_tests": ("waiting for card tests to end", "yielding to card tests"),
}
# Before the idle labels (2026-11-30 round 8) gpud sampled held groups every HELD_SAMPLE_S into history lines
# {"kind": "held", "t", "s"}; those still count.
HELD_SAMPLE_S = 10.0


def wall_key(state: str, table: dict) -> str:
    """The share a state goes to: its exact entry, else any `idle: <cause>` to idle, else other."""
    key = next((k for k, v in table.items() if state in v), None)
    if key is None and state.startswith("idle"):
        key = "idle" if "idle" in table else None
    return key or "other"


def six_hours(events: list[dict], status: dict, now: float, window_s: float = SIX_H_S) -> dict:
    since = now - window_s
    states = [e for e in events if e.get("kind") == "state"]
    cur = _open_state(status, now)
    if cur is not None:
        states.append(cur)
    wall: Counter = Counter()
    idle: Counter = Counter()
    first = now
    for e in states:
        t0, t1 = max(float(e["t0"]), since), min(float(e["t1"]), now)
        if t1 > t0:
            first = min(first, t0)
            key = wall_key(e["state"], WALL6)
            wall[key] += t1 - t0
            if key == "idle":
                idle[e["state"].partition(": ")[2] or "unlabelled"] += t1 - t0
    held = sum(float(e.get("s") or 0) for e in events if e.get("kind") == "held" and float(e["t"]) >= since)
    held = min(held, idle.get("unlabelled", 0.0))
    if held:
        wall["idle"] -= held
        idle["unlabelled"] -= held
        wall["held"] += held
    covered = max(now - first, 0.0)
    # Time no state covers: gpud not running (a coordinator stop, a restart) between its states.
    wall["down"] = max(0.0, covered - sum(wall.values()))
    hours = int(round(window_s / 3600.0))
    per_h = [0] * hours
    game = 0.0
    for e in events:
        if e.get("kind") != "request" or e.get("requeued") or float(e["t"]) < since:
            continue
        per_h[min(hours - 1, int((float(e["t"]) - since) // 3600.0))] += 1
        game += float(e.get("served_s") or 0)
    return {"wall": dict(wall), "idle": {k: v for k, v in idle.items() if v > 0}, "covered_s": covered,
            "per_h": per_h, "served": sum(per_h), "game_s": game}


def six_hour_lines(root: Path, status: dict, now: float | None = None, window_s: float = SIX_H_S) -> list[str]:
    now = time.time() if now is None else now
    s = six_hours(read_history(root, now - window_s), status, now, window_s)
    if not s["covered_s"] and not s["served"]:
        return []
    w = s["wall"]
    keys = ("serving", "timeline", "boot", "settle", "exit", "idle", "held", "ram_refused", "card_tests", "down",
            "other")
    idle = sorted(s["idle"].items(), key=lambda kv: -kv[1])
    return [f"last {window_s / 3600:.0f} h wall min (of {_min(s['covered_s'])}): "
            + " ".join(f"{k} {_min(w.get(k, 0))}" for k in keys),
            f"last {window_s / 3600:.0f} h idle split min: "
            + (", ".join(f"{k} {_min(v)}" for k, v in idle) or "none"),
            f"last {window_s / 3600:.0f} h served per hour, oldest first: "
            + " ".join(str(n) for n in s["per_h"]) + f" ({s['served']} served, {_min(s['game_s'])} min inside "
            "requests)"]


# A boot slower than this is "slow" in the 6 h boot line.
SLOW_BOOT_S = 35.0
SLOW_DSTORAGE_MBS = 100.0


def boot_lines(root: Path, now: float | None = None, window_s: float = SIX_H_S) -> list[str]:
    """`last 6 h boots`: world_s p50/p90, how many were slow and how many of those read dstorage slowly or ran beside
    heavy disk writes (gpud's `boot` history lines, from 2026-12-01)."""
    now = time.time() if now is None else now
    boots = [e for e in read_history(root, now - window_s) if e.get("kind") == "boot" and e.get("world_s")]
    if not boots:
        return []
    secs = sorted(float(b["world_s"]) for b in boots)
    slow = [b for b in boots if float(b["world_s"]) > SLOW_BOOT_S]
    slow_ds = sum(1 for b in slow if b.get("dstorage_mbs") is not None and b["dstorage_mbs"] < SLOW_DSTORAGE_MBS)
    fast = [b for b in boots if float(b["world_s"]) <= SLOW_BOOT_S]

    def med(rows, k):
        v = [float(r[k]) for r in rows if r.get(k) is not None]
        return f"{statistics.median(v):.0f}" if v else "?"
    return [f"last {window_s / 3600:.0f} h boots: {len(boots)}, world_s p50 {secs[len(secs) // 2]:.0f} p90 "
            f"{secs[min(len(secs) - 1, int(len(secs) * 0.9))]:.0f}; slow (>{SLOW_BOOT_S:.0f} s) {len(slow)}, "
            f"{slow_ds} of them reading dstorage under {SLOW_DSTORAGE_MBS:.0f} MB/s; median dstorage MB/s "
            f"fast {med(fast, 'dstorage_mbs')} slow {med(slow, 'dstorage_mbs')}, disk writes MB/s fast "
            f"{med(fast, 'disk_write_mbs')} slow {med(slow, 'disk_write_mbs')}" + _boot_load(fast, slow, med)] + \
        first_boot_lines(root, boots, now - window_s)


def first_boot_lines(root: Path, boots: list[dict], since: float) -> list[str]:
    """First boots of a snapshot (a label no boot line of the 24 h before had) against later ones, and the first
    boots by the exe's path (`exe_path` fixed: ANYXBOXX_FIXED_EXE_PATH=1)."""
    seen = {e.get("label") for e in read_history(root, since - 24 * 3600)
            if e.get("kind") == "boot" and float(e.get("t") or 0) < since}
    first, later = [], []
    for b in sorted(boots, key=lambda e: float(e.get("t") or 0)):
        (later if b.get("label") in seen else first).append(b)
        seen.add(b.get("label"))

    def part(name: str, rows: list[dict]) -> str:
        v = sorted(float(r["world_s"]) for r in rows)
        return f"{name} {len(v)}, world_s p50 {v[len(v) // 2]:.0f}" if v else f"{name} 0"
    fixed = [b for b in first if b.get("exe_path") == "fixed"]
    own = [b for b in first if b.get("exe_path") != "fixed"]
    return [f"  first boot of a snapshot: {part('boots', first)} (exe from its own path: {part('boots', own)}; "
            f"from the fixed path: {part('boots', fixed)}); later boots: {part('boots', later)}"]


def _boot_load(fast: list[dict], slow: list[dict], med) -> str:
    """The boot line's load part (`boot` lines from 2026-12-01 02:00 on): dstorage's slowest read, other programs'
    cores, and which program led the others in the slow boots."""
    if not any(b.get("others_cores") is not None for b in fast + slow):
        return ""
    tops: dict[str, int] = {}
    for b in slow:
        name = (b.get("top_other") or "").rpartition(" ")[0]
        if name:
            tops[name] = tops.get(name, 0) + 1
    led = ", ".join(f"{k} {n}" for k, n in sorted(tops.items(), key=lambda kv: -kv[1])) or "none"
    return (f"; slowest read ms fast {med(fast, 'read_slowest_ms')} slow {med(slow, 'read_slowest_ms')}, other "
            f"programs' cores fast {med(fast, 'others_cores')} slow {med(slow, 'others_cores')}, PC free GB min fast "
            f"{med(fast, 'free_gb_min')} slow {med(slow, 'free_gb_min')}; slow boots led by: {led}")
