"""Evidence from a whole gpud session, not only a request's own window (photomode, 2026-11-30: a request served at
51 s whose pad presses, Photo Studio screens and `photo save` lines came at 60-134 s got none of them).

- `session_grep`: when the launch ends, each served session request with `--grep` gets its regex run over the launch
  log from world-up to the end (`results/<id>/session_grep.txt`, result field `session_grep`). Its `grep` field still
  covers only its own window.
- `snaps_at` (`ask --snaps-at 62,66,72`): the group launch snaps at those seconds after the pad script started (the
  `@N` clock of VICTORY_PAD_SCRIPT; without its start line, the launch clock: seconds after the game mapped), between
  requests (never inside one), and stays up until the last is taken. Each request gets the PNGs it asked for as
  `results/<id>/session-<t>s.png` (result field `session_snaps`). A snap sent more than LATE_S after its time (a
  request was in hand) says how late. Until 2026-11-30 21:45 none was ever collected: the game's `snap saved` line
  carries ANSI colour codes around `path=`, which this module did not strip, so each snap waited out SNAP_WAIT_S
  (30 s), pushing every later one 30 s further back (savereload: "scheduled snap at 64 s (pad clock 92.9 s)").
- `timed_snaps`: a session whose restart switches set VICTORY_SNAP_EVERY_S gets the launch's `snap-*.png` copied
  into `results/<id>/timed/` (result field `session_timed_snaps`) before the next launch empties the snap folder."""

from __future__ import annotations

import re
import shutil
from pathlib import Path

import dev_early
import dev_serve
import dev_until

# The pad script's start (`gameinput/pad_script.rs`); its `@N` times count from here.
PAD_START_RE = re.compile(r"pad script: VICTORY_PAD_SCRIPT holds pad inputs")
# How long the launch stays up after the last scheduled snap's time, and the most a request may ask for.
TAIL_S = 5.0
MOST = 60
# A scheduled snap sent more than this after its time says so (`late_s`).
LATE_S = 2.0
# The most timed snaps copied per request.
TIMED_MOST = 200
# Lines kept in session_grep.txt, and in the result.
GREP_MAX = 20000
GREP_FIRST = 50


def parse_times(text: str | None) -> list[float]:
    """`--snaps-at 62,66,72` -> [62.0, 66.0, 72.0] (sorted, no repeats); ValueError for a bad list."""
    if not text:
        return []
    try:
        times = sorted({float(t) for t in str(text).replace(" ", "").split(",") if t})
    except ValueError as exc:
        raise ValueError(f"--snaps-at {text!r}: seconds separated by commas, e.g. 62,66,72") from exc
    if not times or times[0] < 0 or len(times) > MOST:
        raise ValueError(f"--snaps-at {text!r}: 1 to {MOST} times, each 0 or more seconds")
    return times


def times_of(req: dict) -> list[float]:
    return [float(t) for t in ((req.get("session") or {}).get("snaps_at") or [])]


def least_seconds(times: list[float]) -> float:
    """The session length that lets every scheduled snap be taken."""
    return max(times) + TAIL_S if times else 0.0


class Schedule:
    """The group's scheduled snaps: sent between requests once due, one at a time, each answered by the game's
    `snap saved path=` line (or given up after SNAP_WAIT_S)."""

    def __init__(self, times: list[float] | None = None):
        self.todo = sorted(set(times or []))
        self.origin: float | None = None
        self.asked: tuple[float, float] | None = None
        self.taken: dict[float, dict] = {}
        self._partial = ""

    @classmethod
    def of(cls, reqs: list[dict]) -> Schedule:
        return cls([t for r in reqs for t in times_of(r)])

    def add(self, times: list[float]) -> None:
        """A request that joined the group after the launch started: its times too (the launch's cap still holds)."""
        known = {*self.todo, *self.taken, *([self.asked[0]] if self.asked else [])}
        self.todo = sorted({*self.todo, *(t for t in times if t not in known)})

    @property
    def pending(self) -> bool:
        return bool(self.todo) or self.asked is not None

    def feed(self, text: str, elapsed: float, server: dev_serve.Server) -> None:
        # Whole lines without colour codes, as the Server reads them: `path=` comes wrapped in them.
        lines = (self._partial + text).split("\n")
        self._partial = lines.pop()
        if not self.pending:
            return
        for raw in lines:
            line = dev_early.ANSI_RE.sub("", raw)
            if self.origin is None and PAD_START_RE.search(line):
                self.origin = elapsed
            m = dev_serve.SNAP_SAVED_RE.search(line)
            if m and self.asked is not None:
                t, at = self.asked
                self.taken[t] = {"at_s": t, "took_at_s": round(at - (self.origin or 0.0), 1), "path": m.group(1).strip()}
                self.asked = None
        if self.asked is not None and elapsed - self.asked[1] >= dev_serve.SNAP_WAIT_S:
            t, at = self.asked
            self.taken[t] = {"at_s": t, "took_at_s": round(at - (self.origin or 0.0), 1), "path": None,
                             "note": f"no snap written in {dev_serve.SNAP_WAIT_S:.0f} s"}
            self.asked = None
        for t, got in self.taken.items():
            late = got["took_at_s"] - t
            if late > LATE_S and "late_s" not in got:
                got["late_s"] = round(late, 1)
        free = (server.ready and server.job is None and server.exiting_at is None and server.ended is None
                and server.fatal is None)
        if self.asked is None and self.todo and free and elapsed >= (self.origin or 0.0) + self.todo[0]:
            t = self.todo.pop(0)
            server.seq += 1
            server._send(["snap"])
            self.asked = (t, elapsed)
            server.out(f"DEV gpud: scheduled snap at {t:g} s (pad clock {elapsed - (self.origin or 0.0):.1f} s)")

    def answer(self, req: dict, dest: Path) -> list[dict]:
        """The request's scheduled snaps, copied into `dest`; a time never reached says so."""
        out = []
        for t in times_of(req):
            got = dict(self.taken.get(t) or {"at_s": t, "path": None, "note": "not taken: the session ended first"})
            src = Path(got["path"]) if got.get("path") else None
            if src is not None:
                if src.exists():
                    dest.mkdir(parents=True, exist_ok=True)
                    to = dest / f"session-{t:g}s.png"
                    shutil.copy2(src, to)
                    got["path"] = str(to)
                else:
                    got.update(path=None, note=f"the game's PNG {src} is gone")
            out.append(got)
        return out


def timed_every(req: dict) -> float:
    """The VICTORY_SNAP_EVERY_S a session request's restart switches set (0: none; gpud's own 86400 is none)."""
    try:
        every = float(((req.get("session") or {}).get("restart") or {}).get("VICTORY_SNAP_EVERY_S") or 0)
    except ValueError:
        return 0.0
    return every if 0 < every < dev_serve.SNAP_EVERY_NEVER else 0.0


def saved_snaps(log: Path) -> list[Path]:
    """The `snap-*.png` the launch log says the game saved, in order."""
    out = []
    try:
        with open(log, encoding="utf-8", errors="replace") as f:
            for raw in f:
                if "snap saved" not in raw:
                    continue
                m = dev_serve.SNAP_SAVED_RE.search(dev_early.ANSI_RE.sub("", raw))
                if m and Path(m.group(1).strip()).name.startswith("snap-"):
                    out.append(Path(m.group(1).strip()))
    except OSError:
        pass
    return out


def timed_snaps(req: dict, saved: list[Path], dest: Path) -> dict:
    """The launch's snaps (`saved_snaps`) copied into `dest` for a request that set VICTORY_SNAP_EVERY_S."""
    copied, gone = [], 0
    for src in saved[:TIMED_MOST]:
        if not src.is_file():
            gone += 1
            continue
        dest.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, dest / src.name)
        copied.append(src.name)
    out = {"every_s": timed_every(req), "count": len(copied), "dir": str(dest), "first": copied[:5]}
    if gone:
        out["gone"] = gone
    if len(saved) > TIMED_MOST:
        out["left_out"] = len(saved) - TIMED_MOST
    return out


def session_grep(log: Path, wants: dict[str, str], dest_root: Path) -> dict[str, dict]:
    """Each request's regex (`wants`: id -> regex) over `log` from the first world frame to its end: one pass;
    writes `dest_root/<id>/session_grep.txt` and returns id -> the result field."""
    pats = {rid: re.compile(rx) for rid, rx in wants.items() if rx}
    if not pats:
        return {}
    hits: dict[str, list[str]] = {rid: [] for rid in pats}
    found: dict[str, int] = dict.fromkeys(pats, 0)
    world = False
    try:
        with open(log, encoding="utf-8", errors="replace") as f:
            for raw in f:
                line = dev_early.ANSI_RE.sub("", raw).rstrip("\r\n")
                if not world:
                    m = dev_early.PACING_RE.search(line)
                    world = bool(m) and float(m.group(6)) >= dev_until.dev_stats.WORLD_DRAWS_MIN
                    if not world:
                        continue
                for rid, rx in pats.items():
                    if rx.search(line):
                        found[rid] += 1
                        if len(hits[rid]) < GREP_MAX:
                            hits[rid].append(line)
    except OSError as exc:
        return {rid: {"regex": pats[rid].pattern, "error": f"log not read: {exc}"} for rid in pats}
    out = {}
    for rid, lines in hits.items():
        d = dest_root / rid
        d.mkdir(parents=True, exist_ok=True)
        dev_serve.write_whole(d / "session_grep.txt", "".join(line + "\n" for line in lines))
        out[rid] = {"regex": pats[rid].pattern, "lines": found[rid], "file": str(d / "session_grep.txt"),
                    "from": "world" if world else "no world frame in the log", "first": lines[:GREP_FIRST]}
    return out
