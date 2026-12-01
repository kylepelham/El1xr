"""`dev.py ask --abab VICTORY_X=A,B`: an OFF/ON judgement inside one live request (gpud or `dev.py serve`).

One request, one teleport, one settle; then `segments` segments of `segment_s` seconds each, the switch set to A, B,
A, B, ... at each segment's start through the request's live `set` path (the first value goes out with the request's
own switches, so a switch the game refuses fails the request before the settle). Each segment logs a `mark request
<id> segment <n> NAME=V` line, drops DROP_S seconds after its change, measures the pacing windows logged until its
end, then takes its PNG (unless --no-snap) before the next change. The result carries `abab`: the segments
(value, fps, p50/p99/max frame ms, frames over 100 ms, draws dropped without a host pipeline, other programs' CPU,
--grep lines, PNG, picture), per-side figures, B-A, the verdict, and the same as a text table (`abab.txt`).

Verdict (audit round 7 items 7 and 29): each B segment against the mean of the A segments next to it, in percent of
log fps (`dev_live.bracketed`'s rule: a linear drift cancels), judged by `dev_verdict.paired_verdict` (KEEP / DROP
when the mean clears the floor and twice its standard error) with a 95% interval. INVALID when fewer than two B
segments could be bracketed; a KEEP becomes INCONCLUSIVE when B drops more draws than A (it may be faster by drawing
less) or its PNGs are picture=dark. A request served without a settle starts with a warm-up segment (value A, not
judged: such first segments ran 12% slow). Segments where other programs took more than NOISY_OTHERS_CORES cores
(`machine load:` lines, VICTORY_MACHINE_LOAD=1) are marked and left out of the verdict.

A segment's fps for the verdict is the card clock's (`the card's clock per frame`, about one line a second: frame ms =
idle ms / (1 - busy)): the mean of its per-line fps from CARD_DROP_S after the change, from CARD_MIN_SAMPLES lines;
a segment without them falls back on its pacing windows (5 s each, so a 12 s segment holds one or two). An
INCONCLUSIVE verdict whose standard error is over EXTEND_SE_PCT (the noise, not the floor, decided), or an INVALID
one, gets EXTEND more segments once, in the same request (`Flip.extend`; `extended` in the result).

Live switches only: a restart-only or shader-key switch (`Apply::Restart`/`Retranslate` in the settings table)
does nothing until a launch, so `ask` refuses it (`check_live`); judge those with session requests.

Prior art: mandy's LEONIDA_AB (phases every N s in one run), `dev_multilive` (train's multi-switch live launches).
"""

from __future__ import annotations

import math
import re
import statistics
from dataclasses import dataclass, field

import dev_verdict

NOISY_OTHERS_CORES = dev_verdict.NOISY_OTHERS_CORES
# A segment whose other programs' CPU is this far from the request's median is left out of the verdict.
NOISY_SWING_CORES = 4.0

# 6 x 12 s (round 17, Kyle: faster judging; was 8 x 15 s, and most asks gave 4 x 20 s): 3 bracketed B segments read
# from the card clock. Null spread of adjacent segments over gpud's launches of 2026-12-01 (237 triples): 12 s of
# card-clock fps with 2 s dropped 4.4% robust sd per difference, 20 s of pacing windows with 5 s dropped 5.6%.
SEGMENTS = 6
SEGMENT_S = 12.0
# A pacing window covers the 5 s before its line: one logged this long after a change holds only frames after it.
DROP_S = 5.0
MIN_SEGMENT_S = DROP_S + 5.0
# (pacing #427) A window holding a frame this long is counted even when its line comes after its segment's end or in
# the next segment's dropped seconds: a stalled present logs its window that much late (hitchfree's 5.8 s frame was
# left out of its table). It goes to the segment it began in.
LONG_FRAME_MS = 1000.0
MAX_SEGMENTS = 16
CARD_RE = re.compile(r"the card's clock per frame: nothing of ours queued ([0-9.]+) ms \(the card about ([0-9.]+)% busy")
# The card-clock lines from this long after a change count (their 1 s covers frames after it).
CARD_DROP_S = 2.0
CARD_MIN_SAMPLES = 3
EXTEND = 2
EXTEND_SE_PCT = dev_verdict.LIVE_PAIRED_FLOOR_PCT / 2
SIDES = "AB"
# B dropping more draws than this (per frame, and 10% over A) cannot be a KEEP.
DROP_MARGIN = 0.5
T95 = {1: 12.71, 2: 4.30, 3: 3.18, 4: 2.78, 5: 2.57, 6: 2.45, 7: 2.36, 8: 2.31, 9: 2.26, 10: 2.23}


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
    """The longest the segments can take: each its time (or the wait for the game's answer) and its PNG, and a
    warm-up segment."""
    return (spec["segments"] + 1 + EXTEND) * (max(spec["segment_s"], send_wait_s) + snap_wait_s)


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
    # Frame ms of the card-clock lines in the measured part (from CARD_DROP_S after the change).
    card: list[float] = field(default_factory=list)
    answered: bool = False
    windows: list[tuple] = field(default_factory=list)
    grep: int = 0
    snaps: list[str] = field(default_factory=list)
    snap_asked: float | None = None
    measure: dict = field(default_factory=dict)
    picture: str | None = None
    dark_share: float | None = None
    # Its place among the judged segments; -1 for the warm-up.
    k: int = 0
    drops: list[float] = field(default_factory=list)
    loads: list[float] = field(default_factory=list)
    # The value the game's own mark line says this segment ran (`serve: request N mark request ID segment S X=V ok`).
    applied: str | None = None
    late: int = 0

    @property
    def side(self) -> str:
        return "W" if self.k < 0 else SIDES[self.k % 2]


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
        return len(self.segments) < self.spec["segments"] + bool(self.spec.get("warmup"))

    def next_value(self) -> str:
        """The value the next segment runs: the warm-up runs A, then A, B, A, B... (the Server sends this one; until
        2026-11-30 22:45 it sent by raw position, so with a warm-up every judged segment ran the other value)."""
        i = len(self.segments)
        return value_of(self.spec, max(i - 1 if self.spec.get("warmup") else i, 0))

    def marked(self, segment: int, value: str) -> None:
        """The game's mark line for segment number `segment` (1-based): the value it ran."""
        if 1 <= segment <= len(self.segments):
            self.segments[segment - 1].applied = value

    def start(self, elapsed: float, seq: int) -> Segment:
        i = len(self.segments)
        k = i - 1 if self.spec.get("warmup") else i
        seg = Segment(i, self.next_value(), elapsed, seq, self.spec["drop_s"],
                      elapsed + self.spec["segment_s"], k=k)
        self.segments.append(seg)
        self.state = "run"
        return seg

    def _measuring(self, elapsed: float) -> Segment | None:
        seg = self.current
        return seg if self.state == "run" and seg.began + seg.drop_s <= elapsed <= seg.ends else None

    def window(self, w: tuple, elapsed: float) -> Segment | None:
        """Counts a pacing window (`dev_serve.PACING_FULL_RE`'s groups: frames, secs, ..., max ms at 6) logged at
        `elapsed`. Returns the segment it went to late (LONG_FRAME_MS), whose measure is then out of date."""
        seg = self._measuring(elapsed)
        if seg is not None:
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

    def dropped(self, per_frame: float, elapsed: float) -> None:
        """A host stats line's draws dropped without a host pipeline (per frame) for the measured segment."""
        seg = self._measuring(elapsed)
        if seg is not None:
            seg.drops.append(per_frame)

    def card_line(self, line: str, elapsed: float) -> None:
        """A card-clock line (`CARD_RE`) for the running segment, from CARD_DROP_S after its change."""
        m = CARD_RE.search(line)
        seg = self.current if self.segments else None
        if m is None or seg is None or self.state != "run" or not seg.began + CARD_DROP_S <= elapsed <= seg.ends:
            return
        idle, busy = float(m.group(1)), float(m.group(2))
        if idle > 0.0 and busy < 99.5:
            seg.card.append(idle / (1.0 - busy / 100.0))

    def extend(self) -> bool:
        """After the last segment: EXTEND more (once, within MAX_SEGMENTS) when the verdict is INVALID or an
        INCONCLUSIVE whose standard error is over EXTEND_SE_PCT; whether it did."""
        if self.spec.get("extended") or self.spec["segments"] + EXTEND > MAX_SEGMENTS:
            return False
        p = paired(self.result()["segments"])
        if p is not None and p["n"] >= 2:
            v, _ = dev_verdict.paired_verdict(p)
            if v != "INCONCLUSIVE" or p["se_pct"] <= EXTEND_SE_PCT:
                return False
        self.spec["extended"] = EXTEND
        self.spec["segments"] += EXTEND
        return True

    def load(self, others_cores: float, elapsed: float) -> None:
        """A `machine load:` line's other programs' CPU (cores) for the measured segment."""
        seg = self._measuring(elapsed)
        if seg is not None:
            seg.loads.append(others_cores)

    def grep_hit(self) -> str:
        """Counts a --grep line for the running segment; the prefix its grep.txt line gets."""
        seg = self.current
        seg.grep += 1
        return f"[segment {seg.index + 1} {seg.side} {self.spec['name']}={seg.value}] "

    def _side(self, s: Segment) -> str:
        """A or B by the value the game's mark line says ran (by position until it is seen); W for the warm-up."""
        if s.k < 0 or s.applied is None or s.applied not in self.spec["values"]:
            return s.side
        return SIDES[self.spec["values"].index(s.applied)]

    def result(self) -> dict:
        segs = [{"segment": s.index + 1, "side": self._side(s), "value": s.applied if s.applied is not None else s.value,
                 "applied": s.applied, "at_s": round(s.began, 1),
                 "measure": s.measure, "grep": s.grep, "snaps": s.snaps, "picture": s.picture,
                 "dark_share": s.dark_share, "late_windows": s.late,
                 "dropped": round(statistics.fmean(s.drops), 2) if s.drops else None,
                 "others_cores": round(max(s.loads), 2) if s.loads else None,
                 "noisy": False} for s in self.segments]
        mark_noisy(segs)
        card_figures(segs, self.segments)
        out = {**{k: self.spec[k] for k in ("name", "values", "segment_s", "drop_s")},
               "segments_asked": self.spec["segments"] - int(self.spec.get("extended") or 0),
               "extended": int(self.spec.get("extended") or 0), "card_drop_s": CARD_DROP_S,
               "warmup": bool(self.spec.get("warmup")), "segments": segs, "sides": sides(segs)}
        out["verdict"] = verdict(segs, out["sides"])
        if out["extended"]:
            out["verdict"]["why"].append(f"extended by {out['extended']} segments: the first verdict was INVALID or "
                                         f"INCONCLUSIVE with se over {EXTEND_SE_PCT:g}%")
        unmarked = [s.index + 1 for s in self.segments if s.applied is None]
        off = [s.index + 1 for s in self.segments if s.applied is not None and s.applied != s.value]
        if off:
            out["verdict"]["why"].append(f"segments {off} ran another value than their place says: labelled by the "
                                         "game's mark lines")
        if unmarked:
            out["verdict"]["why"].append(f"segments {unmarked}: no mark line seen, labelled by place")
        out["table"] = table(out)
        return out



def card_figures(segs: list[dict], segments: list[Segment]) -> None:
    """Each segment's card-clock fps (`card_fps`: the mean of its lines' fps, from CARD_MIN_SAMPLES) and count."""
    for d, s in zip(segs, segments):
        d["card_n"] = len(s.card)
        d["card_fps"] = (round(statistics.fmean(1000.0 / ms for ms in s.card), 2)
                         if len(s.card) >= CARD_MIN_SAMPLES else None)


def dark_side(flip: Flip, jump: float) -> str | None:
    """The side whose PNGs' mean flat black share (`dev_serve.flat_dark`) is `jump` or more above the other's, its
    segments then called picture=dark (the other side is the reference); None when neither is."""
    mean = {}
    for side in SIDES:
        xs = [s.dark_share for s in flip.segments if s.side == side and s.dark_share is not None]
        if not xs:
            return None
        mean[side] = sum(xs) / len(xs)
    side = max(SIDES, key=mean.get)
    if mean[side] - mean[SIDES[1 - SIDES.index(side)]] < jump:
        return None
    for s in flip.segments:
        if s.side == side and s.picture == "clear":
            s.picture = "dark"
    return side


def _side(segs: list[dict]) -> dict:
    ms = [s["measure"] for s in segs if s["measure"].get("windows")]
    if not ms:
        return {"segments": len(segs), "measured": 0, "grep": sum(s["grep"] for s in segs)}
    fps = [m["fps"] for m in ms]
    secs = sum(float(m.get("secs") or 0) for m in ms)
    over = sum(m["over100"] for m in ms)
    drops = [s["dropped"] for s in segs if s.get("dropped") is not None]
    mean = statistics.mean(fps)
    return {
        "segments": len(segs), "measured": len(ms),
        "fps": round(mean, 1), "fps_spread": round(max(fps) - min(fps), 1),
        "fps_spread_pct": round(100 * (max(fps) - min(fps)) / mean, 1) if mean else 0.0,
        "p50_ms": round(statistics.median(m["p50_ms"] for m in ms), 1),
        # The median window's p99, not the single worst window (audit round 7: one hitch decided it).
        "p99_ms": round(statistics.median(m.get("p99_med_ms", m["p99_ms"]) for m in ms), 1),
        "max_ms": round(max(m["max_ms"] for m in ms), 1),
        "over100": over, "over100_per_min": round(60 * over / secs, 2) if secs else 0.0,
        "dropped": round(statistics.fmean(drops), 2) if drops else None,
        "grep": sum(s["grep"] for s in segs),
    }


def sides(segs: list[dict]) -> dict:
    """Per side (A, B; the warm-up left out): mean fps and its spread (also in percent), median p50 and p99 (each
    segment's median window), worst frame, frames over 100 ms (and per minute), draws dropped per frame and --grep
    lines summed; B-A, and whether the fps change is inside the larger same-side spread."""
    out = {side: _side([s for s in segs if s["side"] == side]) for side in SIDES}
    a, b = out["A"], out["B"]
    if a.get("measured") and b.get("measured"):
        d = {k: round(b[k] - a[k], 1) for k in ("fps", "p50_ms", "p99_ms", "over100", "grep")}
        d["fps_pct"] = round(100 * d["fps"] / a["fps"], 1) if a["fps"] else 0.0
        d["over100_per_min"] = round(b["over100_per_min"] - a["over100_per_min"], 2)
        d["fps_within_spread"] = abs(d["fps"]) <= max(a["fps_spread"], b["fps_spread"])
        if a.get("dropped") is not None and b.get("dropped") is not None:
            d["dropped"] = round(b["dropped"] - a["dropped"], 2)
        out["B-A"] = d
    return out


def seg_fps(s: dict) -> float | None:
    """A segment's fps for the verdict: the card clock's, else its pacing windows'."""
    return s.get("card_fps") or s["measure"].get("fps")


def paired(segs: list[dict]) -> dict | None:
    """Each judged B segment against the mean of the judged A segments next to it, in percent of log fps (the
    `dev_live.bracketed` rule); the warm-up, noisy segments and segments without a figure are not judged."""
    judged = [s if s["side"] in SIDES and not s.get("noisy") and seg_fps(s) else None for s in segs
              if s["side"] != "W"]
    diffs = []
    for i, s in enumerate(judged):
        if s is None or s["side"] != "B":
            continue
        around = [judged[j] for j in (i - 1, i + 1) if 0 <= j < len(judged) and judged[j] is not None]
        if around:
            diffs.append(100.0 * (math.log(seg_fps(s)) - statistics.fmean(math.log(seg_fps(a)) for a in around)))
    if not diffs:
        return None
    se = statistics.stdev(diffs) / math.sqrt(len(diffs)) if len(diffs) >= 2 else float("inf")
    return {"n": len(diffs), "mean_pct": statistics.fmean(diffs), "se_pct": se, "diffs": diffs, "diner": False}


def verdict(segs: list[dict], sides_: dict) -> dict:
    """KEEP / DROP / INCONCLUSIVE / INVALID for B against A, with the paired mean and its 95% interval."""
    p = paired(segs)
    if p is None or p["n"] < 2:
        return _notes({"verdict": "INVALID", "why": [f"{p['n'] if p else 0} B segment(s) bracketed by A: at least 2 are "
                                              "needed (segments not applied, unmeasured or noisy)"]}, segs)
    v, why = dev_verdict.paired_verdict(p)
    half = T95.get(p["n"] - 1, 2.0) * p["se_pct"]
    out = {"verdict": v, "why": list(why), "n": p["n"], "mean_pct": round(p["mean_pct"], 2),
           "se_pct": round(p["se_pct"], 2), "ci95_pct": [round(p["mean_pct"] - half, 2), round(p["mean_pct"] + half, 2)],
           "diffs_pct": [round(x, 2) for x in p["diffs"]],
           "card_segments": sum(1 for s in segs if s.get("card_fps") and s["side"] != "W")}
    a, b = sides_.get("A", {}), sides_.get("B", {})
    if v == "KEEP" and a.get("dropped") is not None and b.get("dropped") is not None and \
            b["dropped"] > a["dropped"] * 1.1 + DROP_MARGIN:
        out["verdict"] = "INCONCLUSIVE"
        out["why"].append(f"B drops more draws without a host pipeline ({b['dropped']:.1f}/frame against "
                          f"{a['dropped']:.1f}): it may be faster by drawing less")
    if v == "KEEP" and any(s["picture"] == "dark" and s["side"] == "B" for s in segs):
        out["verdict"] = "INCONCLUSIVE"
        out["why"].append("B's PNGs are picture=dark: look at them")
    return _notes(out, segs)


def _notes(out: dict, segs: list[dict]) -> dict:
    noisy = sum(1 for s in segs if s.get("noisy"))
    if noisy:
        out["why"].append(f"{noisy} segment(s) left out: other programs' CPU swung over {NOISY_SWING_CORES:g} cores "
                          "from the request's median")
    loads = [s["others_cores"] for s in segs if s.get("others_cores") is not None]
    if loads and statistics.median(loads) > NOISY_OTHERS_CORES:
        out["why"].append(f"machine loaded throughout (other programs {statistics.median(loads):.1f} cores median): "
                          "judged paired, absolute fps not comparable with an idle PC")
    return out


def mark_noisy(segs: list[dict]) -> None:
    """A segment is noisy when other programs' CPU in it is more than NOISY_SWING_CORES off the request's median.
    Steady load hits both sides alike and the paired test cancels it; a build starting or ending mid-request does
    not. (Until 2026-11-30 22:50 any segment over NOISY_OTHERS_CORES was left out: with builds beside the game, 16-25
    cores, every abab since the r5 deploy came out INVALID.)"""
    loads = [s["others_cores"] for s in segs if s.get("others_cores") is not None]
    mid = statistics.median(loads) if loads else 0.0
    for s in segs:
        s["noisy"] = s.get("others_cores") is not None and abs(s["others_cores"] - mid) > NOISY_SWING_CORES


def table(ab: dict) -> list[str]:
    """The per-segment table and the per-side lines, as `ask` prints them and abab.txt holds them."""
    head = (f"abab {ab['name']}: A={ab['values'][0]!r} B={ab['values'][1]!r}, {len(ab['segments'])}/"
            f"{ab['segments_asked']} segments of {ab['segment_s']:g} s (first {ab['drop_s']:g} s of each not measured)")
    cols = (f"{'seg':>3} {'side':4} {'at_s':>7} {'card':>6} {'fps':>6} {'p50':>6} {'p99':>6} {'max':>6} {'>100':>4} "
            f"{'win':>3} {'drop':>5} {'grep':>5} picture")
    rows = [head, cols]
    for s in ab["segments"]:
        m = s["measure"]
        num = (f"{m['fps']:6.1f} {m['p50_ms']:6.1f} {m['p99_ms']:6.1f} {m['max_ms']:6.1f} {m['over100']:4d}"
               if m.get("windows") else f"{'-':>6} {'-':>6} {'-':>6} {'-':>6} {'-':>4}")
        win = m.get("windows", 0)
        drop = f"{s['dropped']:5.1f}" if s.get("dropped") is not None else f"{'-':>5}"
        mark = " noisy" if s.get("noisy") else (" warm-up" if s["side"] == "W" else "")
        card = f"{s['card_fps']:6.1f}" if s.get("card_fps") else f"{'-':>6}"
        rows.append(f"{s['segment']:3d} {s['side']:4} {s['at_s']:7.1f} {card} {num} {win:3d} {drop} {s['grep']:5d} "
                    f"{s['picture'] or '-'}{mark}")
    for side in SIDES:
        x = ab["sides"][side]
        if x.get("measured"):
            rows.append(f"{side}: fps {x['fps']:.1f} (spread {x['fps_spread']:.1f}) p50 {x['p50_ms']:.1f} "
                        f"p99 {x['p99_ms']:.1f} max {x['max_ms']:.1f} over100 {x['over100']} grep {x['grep']}")
        else:
            rows.append(f"{side}: no pacing window measured")
    d = ab["sides"].get("B-A")
    if d:
        rows.append(f"B-A: fps {d['fps']:+.1f} ({d['fps_pct']:+.1f}%) p50 {d['p50_ms']:+.1f} p99 {d['p99_ms']:+.1f} "
                    f"over100/min {d['over100_per_min']:+.2f} grep {d['grep']:+d}"
                    + (f" dropped/frame {d['dropped']:+.2f}" if "dropped" in d else ""))
    v = ab.get("verdict")
    if v:
        ci = (f" paired {v['mean_pct']:+.1f}% (se {v['se_pct']:.1f}%, 95% {v['ci95_pct'][0]:+.1f}.."
              f"{v['ci95_pct'][1]:+.1f}, n={v['n']}, card clock in {v.get('card_segments', 0)} segments)"
              if "ci95_pct" in v else "")
        rows.append(f"verdict: {v['verdict']}{ci}: " + "; ".join(v["why"]))
    return rows


def fields(ab: dict) -> str:
    """The DEV line's abab part."""
    d = ab["sides"].get("B-A") or {}
    a, b = ab["sides"]["A"], ab["sides"]["B"]
    parts = [f"abab={ab['name']}", f"segments={len(ab['segments'])}"]
    v = ab.get("verdict") or {}
    if v:
        parts.append(f"verdict={v['verdict']}")
        if "ci95_pct" in v:
            parts.append(f"paired={v['mean_pct']:+.1f}%[{v['ci95_pct'][0]:+.1f},{v['ci95_pct'][1]:+.1f}] "
                         f"se={v['se_pct']:.1f}%")
    if d:
        parts += [f"A_fps={a['fps']}", f"B_fps={b['fps']}", f"dfps={d['fps']:+.1f}", f"dp99={d['p99_ms']:+.1f}",
                  f"dover100={d['over100']:+d}"]
    return " ".join(parts)
