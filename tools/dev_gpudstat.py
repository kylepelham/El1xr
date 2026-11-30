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
        name = next((k for k, v in WALL.items() if e["state"] in v), "other")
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
