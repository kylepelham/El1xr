"""`--until`: end a game run (`dev.py capture` / `bench`) as soon as the question is answered, not
after a fixed window. `dev.py run_timed_victory` feeds it the log's new text every 2 s
(`dev_early.LogTail`); `--seconds` stays the cap.

A spec is one or more events joined by commas, each `event[+S]`; the run ends once every one has
happened and S more seconds have passed since it:

- `world+S`: the first world frame (a frame or pacing line of WORLD_DRAWS_MIN draws or more).
- `trainer+S`: the trainer script's last step reported (VICTORY_TRAINER_SCRIPT, `--trainer`,
  `--spot`, `--trainer-from`): every action's `trainer script: <step> ok|failed` line, and each
  one-shot `state` step's due time. `@every=` steps never end. A refused script counts as done.
- `steady+S`: the last S seconds of world pacing windows were all steady (no window with a median
  frame over 100 ms or STREAM_OVER100 frames over 100 ms: the streaming window `dev_stats`
  measures is over). A streaming window (after a teleport, say) starts the count again. `steady`
  alone is one steady window. Diag builds (`capture`) may never be steady: the cap ends those.

A fatal line (`dev_early.fatal_line`: device removed, DEVICE_HUNG, a hang watch stall) ends the
run FATAL_GRACE_S after it, whatever the spec.

A trainer script may end with `exit` (victory-gpu `modmenu/script.rs`): the game ends itself cleanly once that
step runs (`trainer script: exit ok`), and dev.py counts that as a planned end, not a death. It composes with
`--until trainer`: `exit` is a step like any other, so `trainer+S` waits for it.
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field

import dev_early
import dev_stats
from dev_early import Monitor

EVENTS = ("world", "trainer", "steady")
SPEC_RE = re.compile(r"^(world|trainer|steady)(?:\+([0-9]+(?:\.[0-9]+)?)s?)?$")
FRAME_DRAWS_RE = re.compile(r"ms/frame \(.*?\), ([0-9.]+) draws/frame, dropped")
REFUSED_RE = re.compile(r"trainer script: VICTORY_TRAINER_SCRIPT refused")
# The game's own line at the world's first frame (victory-gpu `load_rate::world_frame`, logged once whatever the
# switches): the world is up 1-2 s (up to 11.7 s after a translation-heavy first frame, bootfast r11) before the first
# pacing window of WORLD_DRAWS_MIN draws says so.
WORLD_LINE = "translated before the world's first frame"
# A trainer script's `exit` step (or a `dev.py serve` exit request) ran: the game ends itself (suspend, pipeline cache saved, process end).
EXIT_RE = re.compile(r"trainer script: (?:exit|quit) ok\b|serve: request \S+ exit ok\b")


class UntilError(ValueError):
    """A bad `--until` spec, or `trainer` without a trainer script."""


@dataclass(frozen=True)
class Cond:
    event: str
    after_s: float


def parse_spec(spec: str) -> list[Cond]:
    """`world+30,steady+20` -> the conditions; UntilError on anything else."""
    conds = []
    for part in (p.strip().lower() for p in spec.split(",")):
        m = SPEC_RE.match(part)
        if not m:
            raise UntilError(f"--until {spec!r}: {part!r} is not event[+S] with event one of {', '.join(EVENTS)}")
        conds.append(Cond(m.group(1), float(m.group(2) or 0.0)))
    if len({c.event for c in conds}) != len(conds):
        raise UntilError(f"--until {spec!r}: an event named twice")
    return conds


@dataclass(frozen=True)
class TrainerStep:
    text: str
    state: bool
    world_s: float | None
    launch_s: float | None


def trainer_steps(script: str) -> list[TrainerStep]:
    """The steps of a trainer script that end (not `@every=`), as victory-gpu `modmenu/script.rs` splits them."""
    steps = []
    for part in (p.strip() for p in script.split(";")):
        if not part:
            continue
        text, _, at = part.partition("@")
        text, at = text.strip(), at.strip()
        if at.startswith("every="):
            continue
        world_s = launch_s = None
        if at.startswith("launch+"):
            launch_s = _secs(at[len("launch+"):])
        else:
            world_s = _secs(at) if at else 0.0
        name = text.split("=", 1)[0].strip().lower()
        steps.append(TrainerStep(text, name == "state", world_s, launch_s))
    return steps


def _secs(v: str) -> float:
    v = v.strip()
    try:
        return float(v[:-1] if v.endswith("s") else v)
    except ValueError:
        return 0.0


@dataclass
class Until:
    """The monitor `run_timed_victory` takes: `feed(text, elapsed)` returns "until" or "fatal" when the run should end."""

    conds: list[Cond]
    script: str | None = None
    world_at: float | None = None
    trainer_at: float | None = None
    steady_secs: float = 0.0
    steady_at: dict[float, float] = field(default_factory=dict)
    fatal: str | None = None
    fatal_at: float | None = None
    exit_at: float | None = None
    ended: dict[str, object] | None = None
    _steps: list[TrainerStep] = field(default_factory=list)
    _next: int = 0
    _last_result_at: float | None = None
    _partial: str = ""

    def __post_init__(self) -> None:
        if any(c.event == "trainer" for c in self.conds):
            if not self.script or not self.script.strip():
                raise UntilError("--until trainer needs a trainer script (--trainer, --spot, --trainer-from or "
                                 "--override VICTORY_TRAINER_SCRIPT=...)")
            self._steps = trainer_steps(self.script)
            if not self._steps:
                raise UntilError("--until trainer: the trainer script has only @every= steps, which never end")

    def feed(self, text: str, elapsed: float) -> str | None:
        lines = (self._partial + text).split("\n")
        self._partial = lines.pop()
        for raw in lines:
            self._line(dev_early.ANSI_RE.sub("", raw), elapsed)
        self._trainer_done(elapsed)
        if self.fatal is not None:
            if self.fatal_at is None:
                self.fatal_at = elapsed
            if elapsed - self.fatal_at >= dev_early.FATAL_GRACE_S:
                self.ended = {"how": "fatal", "why": self.fatal, "at_s": round(elapsed, 1)}
                return "fatal"
            return None
        times = [self._met_at(c) for c in self.conds]
        if all(t is not None for t in times) and elapsed >= max(times):
            self.ended = {"how": "until", "at_s": round(elapsed, 1), **self.events()}
            return "until"
        return None

    def events(self) -> dict[str, float]:
        """When each event happened (seconds after launch, as dev.py polled it)."""
        out = {}
        for name, at in (("world_at", self.world_at), ("trainer_at", self.trainer_at)):
            if at is not None:
                out[name] = round(at, 1)
        for c in self.conds:
            if c.event == "steady" and c.after_s in self.steady_at:
                out["steady_at"] = round(self.steady_at[c.after_s], 1)
        return out

    def _met_at(self, c: Cond) -> float | None:
        if c.event == "world":
            return None if self.world_at is None else self.world_at + c.after_s
        if c.event == "trainer":
            return None if self.trainer_at is None else self.trainer_at + c.after_s
        return self.steady_at.get(c.after_s)

    def _line(self, line: str, elapsed: float) -> None:
        if self.fatal is None:
            self.fatal = dev_early.fatal_line(line)
        if self.exit_at is None and EXIT_RE.search(line):
            self.exit_at = elapsed
        m = FRAME_DRAWS_RE.search(line)
        if (m and float(m.group(1)) >= dev_stats.WORLD_DRAWS_MIN or WORLD_LINE in line) and self.world_at is None:
            self.world_at = elapsed
        m = dev_early.PACING_RE.search(line)
        if m:
            self._pacing(m, elapsed)
        if self._steps:
            self._trainer_line(line, elapsed)

    def _pacing(self, m: re.Match, elapsed: float) -> None:
        secs, p50, over100, draws = (float(m.group(i)) for i in (2, 4, 5, 6))
        if draws >= dev_stats.WORLD_DRAWS_MIN and self.world_at is None:
            self.world_at = elapsed
        if draws < dev_stats.WORLD_DRAWS_MIN or p50 > dev_stats.LOADING_P50_MS or over100 >= dev_stats.STREAM_OVER100:
            self.steady_secs = 0.0
            self.steady_at.clear()
            return
        self.steady_secs += secs
        for c in self.conds:
            if c.event == "steady" and c.after_s not in self.steady_at and self.steady_secs >= c.after_s:
                self.steady_at[c.after_s] = elapsed

    def _trainer_line(self, line: str, elapsed: float) -> None:
        if REFUSED_RE.search(line):
            self._next = len(self._steps)
            self._last_result_at = elapsed
            return
        while self._next < len(self._steps) and self._steps[self._next].state:
            self._next += 1
        if self._next >= len(self._steps):
            return
        step = self._steps[self._next]
        if re.search(r"trainer script: " + re.escape(step.text) + r" (ok|failed)\b", line):
            self._next += 1
            self._last_result_at = elapsed

    def _trainer_done(self, elapsed: float) -> None:
        if self.trainer_at is not None or not self._steps:
            return
        while self._next < len(self._steps) and self._steps[self._next].state:
            self._next += 1
        if self._next < len(self._steps):
            return
        due = [self._last_result_at or 0.0]
        for s in self._steps:
            if not s.state:
                continue
            if s.launch_s is not None:
                due.append(s.launch_s)
            elif self.world_at is not None:
                due.append(self.world_at + (s.world_s or 0.0))
            else:
                return
        if elapsed >= max(due):
            self.trainer_at = max(due)

    def summary(self) -> str:
        e = self.ended or {}
        if e.get("how") == "until":
            seen = " ".join(f"{k}={v:.0f}s" for k, v in self.events().items())
            return f"until stop at {e['at_s']:.0f}s ({seen})"
        if e.get("how") == "fatal":
            return f"fatal stop at {e['at_s']:.0f}s: {e['why']}"
        return ""


@dataclass
class Either:
    """A train arm's monitor with both an early stop (`dev_early.Monitor`) and an `--until`: the first to end the
    run ends it; `ended` and `summary` are that one's."""

    early: Monitor
    until: Until
    winner: Monitor | Until | None = None

    def feed(self, text: str, elapsed: float) -> str | None:
        a = self.early.feed(text, elapsed)
        b = self.until.feed(text, elapsed)
        if self.winner is None and (a or b):
            self.winner = self.early if a else self.until
        return a or b

    @property
    def ended(self) -> dict[str, object] | None:
        return self.winner.ended if self.winner is not None else None

    def summary(self) -> str:
        return self.winner.summary() if self.winner is not None else ""


def ended_field(monitor: Until | None) -> str:
    """` ended=until:<s>s` / ` ended=fatal:<s>s reason=...` / ` ended=exit:<s>s` (the script's `exit` step) /
    ` ended=time` for a run with --until, else nothing."""
    if monitor is None:
        return ""
    e = monitor.ended
    if not e and monitor.exit_at is not None:
        return f" ended=exit:{monitor.exit_at:.0f}s"
    if not e:
        return " ended=time"
    why = f" reason={str(e['why']).replace(' ', '_')}" if e["how"] == "fatal" else ""
    return f" ended={e['how']}:{float(e['at_s']):.0f}s{why}"
