"""`dev.py ask --abab VICTORY_X=A,B`: an OFF/ON judgement inside one live request (gpud or `dev.py serve`).

One request, one teleport, one settle; then `segments` segments of `segment_s` seconds each, the switch set to A, B,
A, B, ... at each segment's start through the request's live `set` path (the first value goes out with the request's
own switches, so a switch the game refuses fails the request before the settle). Each segment logs a `mark request
<id> segment <n> NAME=V` line, drops DROP_S seconds after its change, measures the pacing windows logged until its
end, then takes its PNG (unless --no-snap) before the next change. The result carries `abab`: the segments
(value, fps, p50/p99/max frame ms, frames over 100 ms, --grep lines, PNG, picture), per-side figures, B-A and the
same-side spread, and the same as a text table (`abab.txt` beside the result).

Live switches only: a restart-only or shader-key switch (`Apply::Restart`/`Retranslate` in the settings table)
does nothing until a launch, so `ask` refuses it (`check_live`); judge those with session requests.

Prior art: mandy's LEONIDA_AB (phases every N s in one run), `dev_multilive` (train's multi-switch live launches).
"""

from __future__ import annotations

import statistics
from dataclasses import dataclass, field

SEGMENTS = 4
SEGMENT_S = 20.0
# A pacing window covers the 5 s before its line: one logged this long after a change holds only frames after it.
DROP_S = 5.0
MIN_SEGMENT_S = DROP_S + 5.0
# (pacing #427) A window holding a frame this long is counted even when its line comes after its segment's end or in
# the next segment's dropped seconds: a stalled present logs its window that much late (hitchfree's 5.8 s frame was
# left out of its table). It goes to the segment it began in.
LONG_FRAME_MS = 1000.0
MAX_SEGMENTS = 16
SIDES = "AB"


class AbabError(ValueError):
    """An --abab request that cannot be queued as given."""


def parse_spec(text: str, segments: int = SEGMENTS, segment_s: float = SEGMENT_S) -> dict:
    """`VICTORY_X=A,B` (values split on `|` when one is given, for values holding commas; an empty value is the
    launch's own) into the request's `abab` field."""
    name, sep, values = (text or "").partition("=")
    name = name.strip()
    if not sep or not name.startswith("VICTORY_") or not name.replace("_", "").isalnum() or not name.isupper():
        raise AbabError(f"--abab {text!r}: give VICTORY_NAME=A,B")
    parts = [v.strip() for v in values.split("|" if "|" in values else ",")]
    if len(parts) != 2 or parts[0] == parts[1]:
        raise AbabError(f"--abab {text!r}: give two different values, A,B (A|B when a value holds commas)")
    if not 2 <= segments <= MAX_SEGMENTS:
        raise AbabError(f"--segments {segments}: 2 to {MAX_SEGMENTS}")
    if segment_s < MIN_SEGMENT_S:
        raise AbabError(f"--segment-s {segment_s:g}: at least {MIN_SEGMENT_S:g} (the first {DROP_S:g} s after each "
                        "change are not measured)")
    return {"name": name, "values": parts, "segments": int(segments), "segment_s": float(segment_s), "drop_s": DROP_S}


def check_live(name: str, kinds: list[dict[str, str] | None]) -> None:
    """Refuses a switch the settings tables (`dev_warm.apply_kinds` of each tree, first that names it) call
    restart-only or shader-key; a name none of them knows is left to the game, which refuses a non-Live `set`."""
    for table in kinds:
        kind = (table or {}).get(name)
        if kind is None:
            continue
        if kind == "Live":
            return
        why = "part of the shader/pipeline cache key" if kind == "Retranslate" else "read once at start"
        raise AbabError(
            f"{name} is Apply::{kind} ({why}): flipping it in a running game changes nothing, so --abab takes Live "
            f"switches only. Judge it with session requests, one per arm: `ask --restart {name}=<A> ...` and "
            f"`ask --restart {name}=<B> ...`, ABAB.")


def value_of(spec: dict, index: int) -> str:
    return spec["values"][index % 2]


def worst_s(spec: dict, snap_wait_s: float, send_wait_s: float) -> float:
    """The longest the segments can take: each its time (or the wait for the game's answer) and its PNG."""
    return spec["segments"] * (max(spec["segment_s"], send_wait_s) + snap_wait_s)


def estimate_s(spec: dict) -> float:
    return spec["segments"] * (spec["segment_s"] + 2.0)


@dataclass
class Segment:
    index: int
    value: str
    began: float
    seq: int
    drop_s: float
    ends: float
    answered: bool = False
    windows: list[tuple] = field(default_factory=list)
    grep: int = 0
    snaps: list[str] = field(default_factory=list)
    snap_asked: float | None = None
    measure: dict = field(default_factory=dict)
    picture: str | None = None
    late: int = 0

    @property
    def side(self) -> str:
        return SIDES[self.index % 2]


@dataclass
class Flip:
    """A request's segments as they run: the Server feeds it pacing windows, --grep hits and snaps."""

    spec: dict
    segments: list[Segment] = field(default_factory=list)
    state: str = "run"

    @property
    def current(self) -> Segment:
        return self.segments[-1]

    @property
    def more(self) -> bool:
        return len(self.segments) < self.spec["segments"]

    def start(self, elapsed: float, seq: int) -> Segment:
        i = len(self.segments)
        seg = Segment(i, value_of(self.spec, i), elapsed, seq, self.spec["drop_s"], elapsed + self.spec["segment_s"])
        self.segments.append(seg)
        self.state = "run"
        return seg

    def window(self, w: tuple, elapsed: float) -> Segment | None:
        """Counts a pacing window (`dev_serve.PACING_FULL_RE`'s groups: frames, secs, ..., max ms at 6) logged at
        `elapsed`. Returns the segment it went to late (LONG_FRAME_MS), whose measure is then out of date."""
        seg = self.current
        if self.state == "run" and seg.began + seg.drop_s <= elapsed <= seg.ends:
            seg.windows.append(w)
            return None
        if w[6] < LONG_FRAME_MS:
            return None
        start = elapsed - w[1]
        for s in reversed(self.segments):
            if s.began <= start < s.ends:
                s.windows.append(w)
                s.late += 1
                return s
        return None

    def grep_hit(self) -> str:
        """Counts a --grep line for the running segment; the prefix its grep.txt line gets."""
        seg = self.current
        seg.grep += 1
        return f"[segment {seg.index + 1} {seg.side} {self.spec['name']}={seg.value}] "

    def result(self) -> dict:
        segs = [{"segment": s.index + 1, "side": s.side, "value": s.value, "at_s": round(s.began, 1),
                 "measure": s.measure, "grep": s.grep, "snaps": s.snaps, "picture": s.picture, "late_windows": s.late}
                for s in self.segments]
        out = {**{k: self.spec[k] for k in ("name", "values", "segment_s", "drop_s")},
               "segments_asked": self.spec["segments"], "segments": segs, "sides": sides(segs)}
        out["table"] = table(out)
        return out


def _side(segs: list[dict]) -> dict:
    ms = [s["measure"] for s in segs if s["measure"].get("windows")]
    if not ms:
        return {"segments": len(segs), "measured": 0, "grep": sum(s["grep"] for s in segs)}
    fps = [m["fps"] for m in ms]
    return {
        "segments": len(segs), "measured": len(ms),
        "fps": round(statistics.mean(fps), 1), "fps_spread": round(max(fps) - min(fps), 1),
        "p50_ms": round(statistics.median(m["p50_ms"] for m in ms), 1),
        "p99_ms": round(statistics.median(m["p99_ms"] for m in ms), 1),
        "max_ms": round(max(m["max_ms"] for m in ms), 1),
        "over100": sum(m["over100"] for m in ms), "grep": sum(s["grep"] for s in segs),
    }


def sides(segs: list[dict]) -> dict:
    """Per side (A, B): mean fps and its spread, median p50 and p99, worst frame, frames over 100 ms and --grep
    lines summed; B-A, and whether the fps change is inside the larger same-side spread."""
    out = {side: _side([s for s in segs if s["side"] == side]) for side in SIDES}
    a, b = out["A"], out["B"]
    if a.get("measured") and b.get("measured"):
        d = {k: round(b[k] - a[k], 1) for k in ("fps", "p50_ms", "p99_ms", "over100", "grep")}
        d["fps_within_spread"] = abs(d["fps"]) <= max(a["fps_spread"], b["fps_spread"])
        out["B-A"] = d
    return out


def table(ab: dict) -> list[str]:
    """The per-segment table and the per-side lines, as `ask` prints them and abab.txt holds them."""
    head = (f"abab {ab['name']}: A={ab['values'][0]!r} B={ab['values'][1]!r}, {len(ab['segments'])}/"
            f"{ab['segments_asked']} segments of {ab['segment_s']:g} s (first {ab['drop_s']:g} s of each not measured)")
    cols = (f"{'seg':>3} {'side':4} {'at_s':>7} {'fps':>6} {'p50':>6} {'p99':>6} {'max':>6} {'>100':>4} "
            f"{'win':>3} {'grep':>5} picture")
    rows = [head, cols]
    for s in ab["segments"]:
        m = s["measure"]
        num = (f"{m['fps']:6.1f} {m['p50_ms']:6.1f} {m['p99_ms']:6.1f} {m['max_ms']:6.1f} {m['over100']:4d}"
               if m.get("windows") else f"{'-':>6} {'-':>6} {'-':>6} {'-':>6} {'-':>4}")
        win = m.get("windows", 0)
        rows.append(f"{s['segment']:3d} {s['side']:4} {s['at_s']:7.1f} {num} {win:3d} {s['grep']:5d} {s['picture'] or '-'}")
    for side in SIDES:
        x = ab["sides"][side]
        if x.get("measured"):
            rows.append(f"{side}: fps {x['fps']:.1f} (spread {x['fps_spread']:.1f}) p50 {x['p50_ms']:.1f} "
                        f"p99 {x['p99_ms']:.1f} max {x['max_ms']:.1f} over100 {x['over100']} grep {x['grep']}")
        else:
            rows.append(f"{side}: no pacing window measured")
    d = ab["sides"].get("B-A")
    if d:
        rows.append(f"B-A: fps {d['fps']:+.1f}{' (within the same-side spread)' if d['fps_within_spread'] else ''} "
                    f"p50 {d['p50_ms']:+.1f} p99 {d['p99_ms']:+.1f} over100 {d['over100']:+d} grep {d['grep']:+d}")
    return rows


def fields(ab: dict) -> str:
    """The DEV line's abab part."""
    d = ab["sides"].get("B-A") or {}
    a, b = ab["sides"]["A"], ab["sides"]["B"]
    parts = [f"abab={ab['name']}", f"segments={len(ab['segments'])}"]
    if d:
        parts += [f"A_fps={a['fps']}", f"B_fps={b['fps']}", f"dfps={d['fps']:+.1f}", f"dp99={d['p99_ms']:+.1f}",
                  f"dover100={d['over100']:+d}"]
    return " ".join(parts)
