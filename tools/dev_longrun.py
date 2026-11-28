"""Honest long-run numbers (`dev.py bench --longrun`, `dev.py report <run>`): a 900 s play run's
frame figures, all computed from its log, and the README section they back.

The game logs every frame time with `VICTORY_FRAME_TIMES=1` (victory-gpu `frame_times.rs`): a
`frame times: <n> frames, us: <a> <b> ...` line before each 5 s `frame pacing:` window line, and
once `frame times: switches: <NAME=value> ...` (every `VICTORY_*` the game started with).
`dev.py` appends one `DEV run: {json}` line after the run (driver resets before and after, the
build, the CPU, the overrides given). [`build_report`] reads those, plus the figures
`dev.py`'s own log parser gives (boot, refusals), and nothing else.

The measured window starts at the first world frame (the first window drawing at least
`WORLD_DRAWS_MIN` draws a frame) and takes every frame after it, loading screens and hitches
included, until `window_s` seconds of frames are summed. [`readme_section`] refuses (ValueError)
unless the whole window was measured and every field is there.
"""

from __future__ import annotations

import json
import math
import re
import statistics
from dataclasses import dataclass, field
from pathlib import Path

import dev_stats

WINDOW_S = 900.0
FRAME_TIMES = "VICTORY_FRAME_TIMES"
HITCH_MS = (50, 100, 250)
TIMES_RE = re.compile(r"frame times: (\d+) frames, us:((?: \d+)*)\s*$")
SWITCHES_RE = re.compile(r"frame times: switches:(.*)$")
PACING_DRAWS_RE = re.compile(r"frame pacing: \d+ frames in .*; ([0-9.]+) draws/frame")
RUN_RE = re.compile(r"^DEV run: (\{.*\})\s*$")
GPU_RE = re.compile(r"\bgpu=(.+?)\s*$")
OUTPUT_RE = re.compile(r"presenting to a window width=(\d+) height=(\d+)")
ANSI_RE = re.compile(r"\x1b\[[0-9;]*m")
# The switches `dev.py` itself sets for a run (not the launcher's set and not the operator's).
TOOL_SWITCHES = frozenset({
    "VICTORY_FRAME_TIMES", "VICTORY_MUTE", "VICTORY_SKIP_INTRO", "VICTORY_SNAP_DIR", "VICTORY_SNAP_EVERY_S",
    "VICTORY_DATA_DIR", "VICTORY_SETTINGS_FILE", "VICTORY_AUTO_A_PADS",
})


@dataclass
class Window:
    """One `frame pacing:` window: its draws a frame and its frame times (None: none logged)."""

    draws: float
    us: list[int] | None


@dataclass
class Parsed:
    windows: list[Window] = field(default_factory=list)
    switches: dict[str, str] | None = None
    run: dict[str, object] | None = None
    gpu: str | None = None
    output: tuple[int, int] | None = None


def parse(text: str) -> Parsed:
    out = Parsed()
    pending: list[int] | None = None
    for raw in text.splitlines():
        line = ANSI_RE.sub("", raw)
        m = RUN_RE.match(line)
        if m:
            out.run = json.loads(m.group(1))
            continue
        m = TIMES_RE.search(line)
        if m:
            us = [int(v) for v in m.group(2).split()]
            pending = us if len(us) == int(m.group(1)) else None
            continue
        m = PACING_DRAWS_RE.search(line)
        if m:
            out.windows.append(Window(float(m.group(1)), pending))
            pending = None
            continue
        m = SWITCHES_RE.search(line)
        if m and out.switches is None:
            out.switches = dict(kv.split("=", 1) for kv in m.group(1).split() if "=" in kv)
            continue
        if out.gpu is None and "overlay" in line:
            m = GPU_RE.search(line)
            if m:
                out.gpu = m.group(1)
        m = OUTPUT_RE.search(line)
        if m:
            out.output = (int(m.group(1)), int(m.group(2)))
    return out


def measured_frames(windows: list[Window], window_s: float) -> tuple[list[int], int, float]:
    """The frame times (us) from the first world window on until `window_s` seconds are summed
    (the frame that crosses it included), the world windows without frame times inside that span,
    and every world second logged (the whole run after the first world frame)."""
    first = next((i for i, w in enumerate(windows) if w.draws >= dev_stats.WORLD_DRAWS_MIN), None)
    if first is None:
        return [], 0, 0.0
    taken: list[int] = []
    gaps = 0
    limit = window_s * 1e6
    total = 0
    for w in windows[first:]:
        if w.us is None:
            if total < limit:
                gaps += 1
            continue
        for v in w.us:
            if total < limit:
                taken.append(v)
            total += v
    return taken, gaps, total / 1e6


def low_fps(us: list[int], share: float) -> float:
    """The average frame rate over the slowest `share` of frames (at least one)."""
    k = max(1, math.ceil(len(us) * share))
    worst = sorted(us, reverse=True)[:k]
    return 1e6 / statistics.fmean(worst)


def percentile_ms(us: list[int], q: float) -> float:
    """The nearest-rank `q` percentile frame time in ms."""
    s = sorted(us)
    return s[max(0, math.ceil(q / 100 * len(s)) - 1)] / 1e3


def minutes(us: list[int]) -> list[dict[str, float]]:
    """Per minute of the window (by each frame's start): frames, fps, frames over 100 ms."""
    rows: list[dict[str, float]] = []
    t = 0
    for v in us:
        i = int(t // 60_000_000)
        while len(rows) <= i:
            rows.append({"minute": len(rows) + 1, "frames": 0, "us": 0, "over100": 0})
        rows[i]["frames"] += 1
        rows[i]["us"] += v
        rows[i]["over100"] += v > 100_000
        t += v
    return [
        {"minute": r["minute"], "frames": r["frames"], "seconds": round(r["us"] / 1e6, 3),
         "fps": round(r["frames"] / (r["us"] / 1e6), 2), "over100": r["over100"]}
        for r in rows
    ]


def resolution_label(output: tuple[int, int] | None, switches: dict[str, str]) -> str | None:
    """`native 4K` only when the log shows a 3840x2160 output rendered at that size (our upscale
    off with a resolution set, or Stretch/DLSS at quality 1.0); else the output and the upscaler."""
    if output is None:
        return None
    w, h = output
    up = switches.get("VICTORY_UPSCALE", "").strip().lower()
    quality = switches.get("VICTORY_UPSCALE_QUALITY", "").strip()
    native = (up == "off" and switches.get("VICTORY_RESOLUTION", "").strip() != "") or (
        up in ("stretch", "dlss") and quality in ("1", "1.0", "dlaa")
    )
    if native:
        return "native 4K" if (w, h) == (3840, 2160) else f"native {w}x{h}"
    how = {"stretch": "Stretch", "dlss": "NVIDIA DLSS"}.get(up)
    upscale = f"{how} at quality {quality or 'default'}" if how else "the title's own upscale"
    return f"{w}x{h} output, {upscale}"


def short_gpu(name: str) -> str:
    return re.sub(r"^(NVIDIA\s+)?(GeForce\s+)?", "", name.strip())


def short_cpu(name: str) -> str:
    return re.sub(r"\s+\d+-Core Processor\s*$", "", re.sub(r"^AMD\s+", "", name.strip()))


def build_report(text: str, base: dict[str, object], window_s: float = WINDOW_S, log: str = "") -> dict[str, object]:
    """Every figure of the run. `base` is `dev.py`'s `parse_victory_log(text)` (boot, refusals).
    `missing` lists the figures the log did not give."""
    p = parse(text)
    us, gaps, world_s = measured_frames(p.windows, window_s)
    run = p.run or {}
    switches = p.switches or {}
    measured_s = sum(us) / 1e6
    per_min = measured_s / 60 if measured_s else 0.0
    hitches = {str(ms): sum(1 for v in us if v > ms * 1000) for ms in HITCH_MS}
    user = run.get("user_overrides")
    report: dict[str, object] = {
        "log": log,
        "window_s": window_s,
        "measured_s": round(measured_s, 3),
        "world_s_logged": round(world_s, 3),
        "frames": len(us),
        "frame_time_gaps": gaps,
        "avg_fps": round(len(us) / measured_s, 2) if us else None,
        "low1_fps": round(low_fps(us, 0.01), 2) if us else None,
        "low01_fps": round(low_fps(us, 0.001), 2) if us else None,
        "median_ms": round(percentile_ms(us, 50), 2) if us else None,
        "p99_ms": round(percentile_ms(us, 99), 2) if us else None,
        "max_ms": round(max(us) / 1e3, 2) if us else None,
        "hitches": hitches if us else None,
        "hitches_per_min": {k: round(v / per_min, 2) for k, v in hitches.items()} if us else None,
        "minutes": minutes(us) if us else None,
        "boot_s": round(float(base["boot_s"]), 1) if float(base.get("boot_s") or 0) > 0 else None,
        "refused": base.get("refused"),
        "refused_ahead": base.get("refused_ahead"),
        "device_removed": bool(base.get("device_removed")),
        "driver_resets_before": run.get("driver_resets_before"),
        "driver_resets_after": run.get("driver_resets_after"),
        "build": run.get("build"),
        "dirty": run.get("dirty"),
        "exe_older_than_head": run.get("exe_older_than_head"),
        "cpu": run.get("cpu"),
        "gpu": p.gpu,
        "output": f"{p.output[0]}x{p.output[1]}" if p.output else None,
        "resolution": resolution_label(p.output, switches) if p.switches is not None else None,
        "user_overrides": user,
        "launcher": None if user is None else ("launcher defaults" if not user else "launcher defaults with overrides"),
        "switches": p.switches,
        "fast_boot": run.get("fast_boot"),
        "quiet": run.get("quiet"),
    }
    report["missing"] = [k for k, v in report.items() if v is None]
    return report


def refusals(r: dict[str, object]) -> list[str]:
    """Why the README section may not be rendered from `r` (empty: it may)."""
    why: list[str] = []
    if r.get("missing"):
        why.append("missing: " + ", ".join(r["missing"]))
    measured = float(r.get("measured_s") or 0)
    if measured < float(r.get("window_s") or WINDOW_S):
        why.append(f"measured {measured:.1f} s of frames, under the {float(r.get('window_s') or WINDOW_S):.0f} s window")
    if r.get("frame_time_gaps"):
        why.append(f"{r['frame_time_gaps']} world windows logged no frame times")
    if r.get("dirty"):
        why.append("the worktree had uncommitted changes: the build has no commit to name")
    if r.get("exe_older_than_head"):
        why.append("victory.exe is older than the commit named: build before the run")
    if r.get("device_removed"):
        why.append("the device was removed during the run")
    return why


def duration_text(seconds: float) -> str:
    whole = int(seconds)
    return f"{whole // 60} min {whole % 60:02d} s"


def readme_section(r: dict[str, object]) -> str:
    """The README's measured section, flat (`planning/style.md`): one sentence of what was
    measured, two plain tables, one sentence of how. Raises ValueError with every refusal."""
    why = refusals(r)
    if why:
        raise ValueError("; ".join(why))
    h, hp = r["hitches"], r["hitches_per_min"]
    resets = int(r["driver_resets_after"]) - int(r["driver_resets_before"])
    return "\n".join([
        "## Measured performance",
        "",
        (f"Measured: {duration_text(float(r['measured_s']))} on {short_gpu(str(r['gpu']))} + "
         f"{short_cpu(str(r['cpu']))}, {r['resolution']}, {r['launcher']}, build {str(r['build'])[:8]}."),
        "",
        "| Average | 1% low | 0.1% low | Median frame | 99th percentile frame |",
        "| --- | --- | --- | --- | --- |",
        (f"| {r['avg_fps']:.1f} fps | {r['low1_fps']:.1f} fps | {r['low01_fps']:.1f} fps "
         f"| {r['median_ms']:.1f} ms | {r['p99_ms']:.1f} ms |"),
        "",
        "| Frames over | 50 ms | 100 ms | 250 ms |",
        "| --- | --- | --- | --- |",
        f"| Per minute | {hp['50']:.2f} | {hp['100']:.2f} | {hp['250']:.2f} |",
        f"| In the run | {h['50']} | {h['100']} | {h['250']} |",
        "",
        (f"Boot to the first world frame took {r['boot_s']:.1f} s. Refused pipelines: {r['refused']}. "
         f"Driver resets during the run: {resets}."),
        "",
        (f"Computed by `tools/dev.py report` from the run's log ({r['frames']} frames from the first world "
         "frame on, loading included). The 1% and 0.1% lows are the average frame rate of the slowest "
         "1% and 0.1% of frames."),
        "",
    ])


def markdown(r: dict[str, object]) -> str:
    """`longrun.md`: every figure, the minute table and the switch set; missing figures shown."""

    def v(key: str, fmt: str = "{}") -> str:
        val = r.get(key)
        return "missing" if val is None else fmt.format(val)

    lines = [
        "# Long run",
        "",
        f"Log: `{r.get('log')}`",
        "",
        "| Figure | Value |",
        "| --- | --- |",
        f"| Window asked | {v('window_s', '{:.0f} s')} |",
        f"| Measured (sum of frame times) | {v('measured_s', '{:.3f} s')} |",
        f"| World seconds logged | {v('world_s_logged', '{:.1f} s')} |",
        f"| Frames | {v('frames')} |",
        f"| Average | {v('avg_fps', '{:.2f} fps')} |",
        f"| 1% low | {v('low1_fps', '{:.2f} fps')} |",
        f"| 0.1% low | {v('low01_fps', '{:.2f} fps')} |",
        f"| Median frame time | {v('median_ms', '{:.2f} ms')} |",
        f"| 99th percentile frame time | {v('p99_ms', '{:.2f} ms')} |",
        f"| Slowest frame | {v('max_ms', '{:.2f} ms')} |",
    ]
    if r.get("hitches"):
        for ms in HITCH_MS:
            k = str(ms)
            lines.append(f"| Frames over {ms} ms | {r['hitches'][k]} ({r['hitches_per_min'][k]:.2f} per minute) |")
    lines += [
        f"| Boot to first world frame | {v('boot_s', '{:.1f} s')} |",
        f"| Driver resets before / after | {v('driver_resets_before')} / {v('driver_resets_after')} |",
        f"| Refused pipelines (ahead) | {v('refused')} ({v('refused_ahead')}) |",
        f"| World windows without frame times | {v('frame_time_gaps')} |",
        f"| Build | {v('build')}{' (uncommitted changes)' if r.get('dirty') else ''} |",
        f"| GPU / CPU | {v('gpu')} / {v('cpu')} |",
        f"| Output | {v('resolution')} |",
        f"| Launcher | {v('launcher')} |",
        "",
    ]
    why = refusals(r)
    lines += ["README section: " + ("ready (`readme_section.md`)." if not why else "refused: " + "; ".join(why) + "."), ""]
    if r.get("minutes"):
        lines += ["## Minute by minute", "", "| Minute | Seconds | Frames | fps | Over 100 ms |", "| --- | --- | --- | --- | --- |"]
        lines += [f"| {m['minute']} | {m['seconds']:.1f} | {m['frames']} | {m['fps']:.2f} | {m['over100']} |" for m in r["minutes"]]
        lines.append("")
    if r.get("user_overrides"):
        lines += ["## Overrides given to the run", ""] + [f"- `{o}`" for o in r["user_overrides"]] + [""]
    if r.get("switches") is not None:
        lines += ["## Switches the game started with", ""]
        lines += [f"- `{k}={val}`" for k, val in sorted(r["switches"].items())] or ["- none"]
        lines.append("")
    return "\n".join(lines)


def write(report: dict[str, object], out_dir: Path) -> list[Path]:
    """Writes `longrun.json`, `longrun.md` and, when allowed, `readme_section.md` into `out_dir`
    (an earlier `readme_section.md` is removed when refused now)."""
    paths = [out_dir / "longrun.json", out_dir / "longrun.md"]
    paths[0].write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    paths[1].write_text(markdown(report), encoding="utf-8")
    section = out_dir / "readme_section.md"
    try:
        section.write_text(readme_section(report), encoding="utf-8")
        paths.append(section)
    except ValueError:
        section.unlink(missing_ok=True)
    return paths


class WorldClock:
    """A `run_timed_victory` monitor for `bench --longrun`: ends the run once `window_s` plus
    `margin_s` seconds of frame times are logged after the first world frame."""

    def __init__(self, window_s: float = WINDOW_S, margin_s: float = 10.0) -> None:
        self.need_us = (window_s + margin_s) * 1e6
        self.world = False
        self.us = 0
        self.ended: dict[str, object] | None = None
        self._pending = 0
        self._partial = ""

    def feed(self, text: str, elapsed: float) -> str | None:
        lines = (self._partial + text).split("\n")
        self._partial = lines.pop()
        for raw in lines:
            line = ANSI_RE.sub("", raw)
            m = TIMES_RE.search(line)
            if m:
                self._pending = sum(int(v) for v in m.group(2).split())
                continue
            m = PACING_DRAWS_RE.search(line)
            if m:
                if float(m.group(1)) >= dev_stats.WORLD_DRAWS_MIN:
                    self.world = True
                if self.world:
                    self.us += self._pending
                self._pending = 0
        if self.us >= self.need_us:
            self.ended = {"how": "world", "at_s": round(elapsed, 1), "world_s": round(self.us / 1e6, 1)}
            return "world"
        return None
