"""Window fps and machine load: the measuring protocol of the noise census (#273, ready.md round 6e).

A run's `fps` (median of 5 s windows over the later half of the world) moved about 1.5 fps with small shifts of
that half, over a scene that swings 12-30 fps. Here the figures come from one fixed window of the same scripted
scene: world entry (the first frame line or `frame pacing:` window with at least WORLD_DRAWS draws) +20 to +80 s.

- `fw_fps`: frame-weighted fps, the window's frames over its seconds (`frame pacing:` windows ending in it);
- `fw_p50_ms` / `fw_p99_ms`: the median of those windows' median frame / p99 frame;
- `fw_window`: the window as seconds from the log's first line (`47.4-107.4`), "" when the world never came;
- `fw_frames`, `fw_windows`: what it was computed from;
- `load_others_cores`, `load_clock_pct`: with `VICTORY_MACHINE_LOAD=1`, the other programs' mean CPU in cores and
  the median CPU clock (percent of nominal) over the window; -1 when no `machine load:` line fell in it.

The cell window (#273 round 6h): `cw_fps`, `cw_p50_ms`, `cw_p99_ms`, `cw_window`, `cw_windows` over world entry +80 to
+150 s, the static prison-cell shot after the diner cutscene of the fast-boot save; "" / 0 when the run ended before
CELL_MIN_WINDOWS pacing windows of it (runs of 180 s or more have it). Its 5 s windows vary 2-6 % inside a run against
10-20 % in the diner window, and live A/B segments there have a null B-A spread of 2.8 % per launch against 10 % in the
diner window (`AnyXboxX-coord/classdepth/dev/cell_live.py`).
"""

from __future__ import annotations

import re
import statistics
from dataclasses import dataclass, field
from datetime import datetime

WORLD_DRAWS = 200.0
START_S = 20.0
END_S = 80.0
CELL_START_S = 80.0
CELL_END_S = 150.0
CELL_MIN_WINDOWS = 8

TS_RE = re.compile(r"^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d+Z)\s+")
ANSI_RE = re.compile(r"\x1b\[[0-9;]*m")
DRAWS_RE = re.compile(r"(?:victory_gpu::host: [0-9.]+ fps, |frame pacing: ).*?([0-9.]+) draws/frame")
PACING_RE = re.compile(
    r"frame pacing: (\d+) frames in ([0-9.]+) s \([0-9.]+ fps\), frame time p50 ([0-9.]+) ms "
    r"p95 [0-9.]+ ms p99 ([0-9.]+) ms"
)
LOAD_RE = re.compile(r"machine load: .*?others [0-9.]+% = ([0-9.]+) cores\), clock (\?|[0-9.]+%) of nominal")


@dataclass
class Pacing:
    at: datetime
    frames: int
    seconds: float
    p50: float
    p99: float


@dataclass
class Window:
    """Fed every timestamped line of a run's log in order; `stats()` at the end."""

    first: datetime | None = None
    world: datetime | None = None
    pacing: list[Pacing] = field(default_factory=list)
    load: list[tuple[datetime, float, float | None]] = field(default_factory=list)

    def feed(self, at: datetime, line: str) -> None:
        if self.first is None:
            self.first = at
        if self.world is None:
            m = DRAWS_RE.search(line)
            if m and float(m.group(1)) >= WORLD_DRAWS:
                self.world = at
        m = PACING_RE.search(line)
        if m:
            self.pacing.append(Pacing(at, int(m.group(1)), float(m.group(2)), float(m.group(3)), float(m.group(4))))
            return
        m = LOAD_RE.search(line)
        if m:
            clock = None if m.group(2) == "?" else float(m.group(2).rstrip("%"))
            self.load.append((at, float(m.group(1)), clock))

    def stats(self) -> dict[str, object]:
        out: dict[str, object] = {
            "fw_fps": 0.0, "fw_p50_ms": 0.0, "fw_p99_ms": 0.0, "fw_window": "", "fw_frames": 0, "fw_windows": 0,
            "load_others_cores": -1.0, "load_clock_pct": -1.0,
            "cw_fps": 0.0, "cw_p50_ms": 0.0, "cw_p99_ms": 0.0, "cw_window": "", "cw_windows": 0,
        }
        if self.first is None or self.world is None:
            return out
        w = (self.world - self.first).total_seconds()
        a, b = w + START_S, w + END_S
        rel = lambda t: (t - self.first).total_seconds()
        inside = [p for p in self.pacing if a < rel(p.at) <= b]
        out["fw_window"] = f"{a:.1f}-{b:.1f}"
        if inside:
            secs = sum(p.seconds for p in inside)
            frames = sum(p.frames for p in inside)
            out["fw_fps"] = frames / secs if secs > 0 else 0.0
            out["fw_p50_ms"] = statistics.median(p.p50 for p in inside)
            out["fw_p99_ms"] = statistics.median(p.p99 for p in inside)
            out["fw_frames"], out["fw_windows"] = frames, len(inside)
        ca, cb = w + CELL_START_S, w + CELL_END_S
        cell = [p for p in self.pacing if ca < rel(p.at) <= cb]
        if len(cell) >= CELL_MIN_WINDOWS:
            secs = sum(p.seconds for p in cell)
            out["cw_fps"] = sum(p.frames for p in cell) / secs if secs > 0 else 0.0
            out["cw_p50_ms"] = statistics.median(p.p50 for p in cell)
            out["cw_p99_ms"] = statistics.median(p.p99 for p in cell)
            out["cw_window"], out["cw_windows"] = f"{ca:.1f}-{cb:.1f}", len(cell)
        load = [x for x in self.load if a < rel(x[0]) <= b]
        if load:
            out["load_others_cores"] = statistics.fmean(x[1] for x in load)
            clocks = [x[2] for x in load if x[2] is not None]
            if clocks:
                out["load_clock_pct"] = statistics.median(clocks)
        return out


def from_text(text: str) -> dict[str, object]:
    """`Window.stats` of a whole log."""
    win = Window()
    for raw in text.splitlines():
        line = ANSI_RE.sub("", raw)
        m = TS_RE.match(line)
        if m:
            win.feed(datetime.fromisoformat(m.group(1)), line)
    return win.stats()


def fields(stats: dict[str, object]) -> str:
    """` fw_fps=.. fw_p50=.. fw_p99=.. fw_window=..` for a bench/train summary line (nothing before the world)."""
    if not stats.get("fw_window"):
        return " fw_fps=0.0 fw_p50=0.0 fw_p99=0.0 fw_window=none"
    text = (f" fw_fps={float(stats['fw_fps']):.1f} fw_p50={float(stats['fw_p50_ms']):.1f} "
            f"fw_p99={float(stats['fw_p99_ms']):.1f} fw_window={stats['fw_window']}")
    if stats.get("cw_window"):
        text += f" cw_fps={float(stats['cw_fps']):.1f} cw_p99={float(stats['cw_p99_ms']):.1f} cw_window={stats['cw_window']}"
    if float(stats.get("load_others_cores", -1)) >= 0:
        text += f" load_others={float(stats['load_others_cores']):.2f}"
        if float(stats.get("load_clock_pct", -1)) >= 0:
            text += f" load_clock={float(stats['load_clock_pct']):.0f}"
    return text
