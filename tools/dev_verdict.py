"""`dev.py train --verdict`: KEEP / DROP / INCONCLUSIVE suggestions per set (its switches against the baseline).

Noise floors come from same-set repeats: for each figure, the largest spread (max - min) between runs of one set
that ran at least twice (any set: the baseline's repeats are the usual source), never under MIN_FLOOR. Without
any repeat the floors are DEFAULT_FLOOR (batch 3: differences under ~4 fps / ~8 ms prep were noise with builds
running), the fps floor FPS_FLOOR_PCT of the baseline's fps (audit round 7: 4 fps was 13% at 30 fps and 6.7% at 60).
A set's median beyond the floor in its good direction counts as better, in the other as worse:

- a run of the set failed or was flagged (device removed, DEVICE_HUNG, panicked, WARN rise): DROP;
- worse only: DROP; better only: KEEP; both: INCONCLUSIVE (mixed); neither: INCONCLUSIVE (within noise);
- no run of the set says anything (never launched, driver reset), or every one was noisy: INVALID, not judged.

Live arms are judged B against A with their own floor: the same-set spread across their segments (without one, the
fps floor is LIVE_PAIRED_FLOOR_PCT of A's fps). An arm whose schedule was not applied, or with no usable segment of
one side, is INVALID.
These are suggestions; the operator still looks at the PNGs and the logs.

Window pairs (#273 noise census, ready.md round 6e): when runs carry the window figures (`tools/dev_window.py`,
`fw_fps` over world entry +20..80 s), each run of a set is paired with the nearest run of the baseline in the order
(ABBA: on1-off2, on4-off3), and the set's verdict is the pairs' fw fps difference: KEEP / DROP when every pair
agrees in sign and the mean is at least FW_MIN_DIFF, INCONCLUSIVE otherwise (one pair, pairs disagree, or under
FW_MIN_DIFF). The steady p99 difference is printed beside it. Runs whose `machine load:` lines show other programs
over NOISY_OTHERS_CORES cores, or a CPU clock more than NOISY_CLOCK_DROP under the plan's median, are `noisy` and
left out. The median rule's verdict is kept in the row as `median rule`.

When every paired run also has the cell window (`cw_fps`, world entry +80..150 s, runs of 180 s or more), the pairs
are judged on it instead, with CELL_MIN_DIFF: the static cell shot halves the run-to-run spread of the diner window.

Live arms (#273 round 6h): each B segment is compared with the mean of the A segments around it (log fps, frame-
weighted over its pacing windows; a linear drift cancels). KEEP / DROP when the mean of those differences clears both
LIVE_PAIRED_FLOOR_PCT (twice the 2.8 % null spread measured in the cell) and twice its own standard error;
INCONCLUSIVE otherwise, and always when a judged segment starts before world entry +80 s (the diner cutscene changes
shot every few seconds: 10 % null spread). The median rule stays in the row.
"""

from __future__ import annotations

import math
import statistics

import dev_live

# (figure, +1 when higher is better / -1 when lower is)
METRICS = (
    ("fps", 1), ("prep_ms", -1), ("steady_p99_ms", -1), ("world_over250", -1), ("boot_s", -1), ("stream_s", -1),
)
# 0 means "not reached" for these: the figure is left out when either side has none.
ZERO_IS_NONE = {"steady_p99_ms"}
DEFAULT_FLOOR = {"fps": 4.0, "prep_ms": 8.0, "steady_p99_ms": 25.0, "world_over250": 25.0, "boot_s": 15.0,
                 "stream_s": 30.0}
MIN_FLOOR = {"fps": 0.5, "prep_ms": 1.0, "steady_p99_ms": 5.0, "world_over250": 3.0, "boot_s": 3.0, "stream_s": 5.0}
LIVE_DEFAULT_FLOOR = {"fps": 2.0, "prep_ms": 4.0, "p50_ms": 4.0, "p99_ms": 15.0, "over100_min": 3.0, "over250_min": 1.0}
LIVE_MIN_FLOOR = {"fps": 0.3, "prep_ms": 0.5, "p50_ms": 0.5, "p99_ms": 3.0, "over100_min": 0.5, "over250_min": 0.2}
FW_MIN_DIFF = 2.0
CELL_MIN_DIFF = 1.0
LIVE_PAIRED_FLOOR_PCT = 5.5
# The fps floor without same-set repeats, in percent of the baseline's (about DEFAULT_FLOOR's 4 fps at 50 fps).
FPS_FLOOR_PCT = 8.0
NOISY_OTHERS_CORES = 1.0
NOISY_CLOCK_DROP = 0.10
GPU_COST = "VICTORY_GPU_COST"


def gpu_cost_warning(sets: dict[str, dict[str, str]], order: list[str]) -> list[str]:
    """Loud lines when some arm of the plan runs `VICTORY_GPU_COST` and another does not (it costs about 2 ms a
    frame on the submitting thread: 18.8-20.4 fps against 24.5 in the census); none otherwise."""
    arms = [n for n in dict.fromkeys(order) if n in sets]
    on = [n for n in arms if sets[n].get(GPU_COST, "0") not in ("0", "")]
    off = [n for n in arms if n not in on]
    if not on or not off:
        return []
    bar = "!" * 100
    return [bar, f"!!! WARNING: {GPU_COST} differs between arms: on in {', '.join(on)}; off in {', '.join(off)}.",
            "!!! It costs ~2 ms/frame of preparing (census: 18.8-20.4 fps with it, 24.5 without): fps verdicts",
            "!!! between these arms measure the diagnostic, not the switch. Use the same diagnostics in every arm.",
            bar]


def _f(stats: dict[str, object], key: str, default: float = -1.0) -> float:
    try:
        return float(stats.get(key, default))  # type: ignore[arg-type]
    except (TypeError, ValueError):
        return default


def noisy_runs(done: dict[int, dict[str, object]]) -> dict[int, str]:
    """Steps whose run was noisy by its `machine load:` lines, with the reason."""
    recs = {s: r for s, r in done.items() if r.get("kind", "set") == "set" and r.get("ok")}
    clocks = [c for r in recs.values() if (c := _f(r["stats"], "load_clock_pct")) >= 0]
    median = statistics.median(clocks) if clocks else None
    out = {}
    for step, rec in recs.items():
        why = []
        others = _f(rec["stats"], "load_others_cores")
        if others > NOISY_OTHERS_CORES:
            why.append(f"other programs {others:.2f} cores (over {NOISY_OTHERS_CORES:.1f})")
        clock = _f(rec["stats"], "load_clock_pct")
        if median and clock >= 0 and clock < median * (1 - NOISY_CLOCK_DROP):
            why.append(f"CPU clock {clock:.0f}% under the plan median {median:.0f}% by over {NOISY_CLOCK_DROP:.0%}")
        if why:
            out[step] = "; ".join(why)
    return out


def window_pairs(done: dict[int, dict[str, object]], name: str, baseline: str, skip: set[int]) -> list[tuple[int, int]]:
    """(set step, baseline step) pairs: each passed run of the set with the nearest unpaired baseline run."""

    def usable(step: int, which: str) -> bool:
        rec = done[step]
        return rec["set"] == which and bool(rec.get("ok")) and step not in skip and bool(rec["stats"].get("fw_window"))

    mine = [s for s in sorted(done) if usable(s, name)]
    base = [s for s in sorted(done) if usable(s, baseline)]
    out: list[tuple[int, int]] = []
    for s in mine:
        free = [b for b in base if b not in {p[1] for p in out}]
        if not free:
            break
        out.append((s, min(free, key=lambda b: (abs(b - s), b))))
    return out


def window_verdict(
    done: dict[int, dict[str, object]], pairs: list[tuple[int, int]]
) -> tuple[str, list[str], dict[str, float]]:
    """KEEP / DROP / INCONCLUSIVE from the pairs' fw fps differences, the reasons, and the figures."""
    fig = lambda step, key: _f(done[step]["stats"], key, 0.0)
    cell = all(done[x]["stats"].get("cw_window") for pair in pairs for x in pair)
    key, least = ("cw_fps", CELL_MIN_DIFF) if cell else ("fw_fps", FW_MIN_DIFF)
    d_fps = [fig(s, key) - fig(b, key) for s, b in pairs]
    d_p99 = [fig(s, "steady_p99_ms") - fig(b, "steady_p99_ms") for s, b in pairs
             if fig(s, "steady_p99_ms") > 0 and fig(b, "steady_p99_ms") > 0]
    mean = statistics.fmean(d_fps)
    spread = max(d_fps) - min(d_fps)
    figures = {key: mean, f"{key}_spread": spread}
    text = (f"{key} {mean:+.1f} (spread {spread:.1f} over {len(pairs)} pair{'s' if len(pairs) != 1 else ''}: "
            + " ".join(f"{s:02d}-{b:02d} {d:+.1f}" for (s, b), d in zip(pairs, d_fps)) + ")")
    if d_p99:
        figures["steady_p99_ms"] = statistics.fmean(d_p99)
        text += f"; steady_p99 {figures['steady_p99_ms']:+.1f} ms"
    if len(pairs) < 2:
        return "INCONCLUSIVE", [text, "1 pair (ABBA needs 2)"], figures
    if not (all(d > 0 for d in d_fps) or all(d < 0 for d in d_fps)):
        return "INCONCLUSIVE", [text, "pairs disagree"], figures
    if abs(mean) < least:
        return "INCONCLUSIVE", [text, f"under {least:.0f} fps"], figures
    return ("KEEP" if mean > 0 else "DROP"), [text], figures


def pct_floor(floor: dict[str, float], base_fps: list[float], pct: float, least: float) -> dict[str, float]:
    """`floor` with its fps entry `pct` percent of the baseline's median fps (never under `least`)."""
    fps = [f for f in base_fps if f > 0]
    if not fps:
        return floor
    return {**floor, "fps": round(max(least, pct * statistics.median(fps) / 100.0), 2)}


def floors(done: dict[int, dict[str, object]]) -> tuple[dict[str, float], list[str]]:
    """The noise floor per figure and the sets whose repeats gave it (empty: the defaults)."""
    by_set: dict[str, list[dict[str, object]]] = {}
    for rec in done.values():
        if rec.get("ok") and rec.get("kind", "set") == "set":
            by_set.setdefault(str(rec["set"]), []).append(rec["stats"])
    repeated = {name: runs for name, runs in by_set.items() if len(runs) >= 2}
    if not repeated:
        return dict(DEFAULT_FLOOR), []
    out = {}
    for key, _ in METRICS:
        spreads = []
        for runs in repeated.values():
            values = [float(r.get(key, 0)) for r in runs]
            if key in ZERO_IS_NONE:
                values = [v for v in values if v > 0]
            if len(values) >= 2:
                spreads.append(max(values) - min(values))
        out[key] = max([MIN_FLOOR[key], *spreads]) if spreads else DEFAULT_FLOOR[key]
    return out, sorted(repeated)


def switches(sets: dict[str, dict[str, str]], name: str, baseline: str) -> str:
    """The set's values that differ from the baseline set's."""
    mine, base = sets.get(name, {}), sets.get(baseline, {})
    diff = [f"{k}={v}" for k, v in mine.items() if base.get(k) != v]
    diff += [f"{k}=(unset)" for k in base if k not in mine]
    return " ".join(diff) or "(same as baseline)"


def judge(deltas: dict[str, float], floor: dict[str, float], metrics) -> tuple[str, list[str]]:
    better, worse = [], []
    for key, sign in metrics:
        if key not in deltas:
            continue
        d = deltas[key]
        if sign * d > floor[key]:
            better.append(f"{key} {d:+.1f} (floor {floor[key]:.1f})")
        elif sign * d < -floor[key]:
            worse.append(f"{key} {d:+.1f} (floor {floor[key]:.1f})")
    if better and worse:
        return "INCONCLUSIVE", ["mixed: better " + ", ".join(better) + "; worse " + ", ".join(worse)]
    if worse:
        return "DROP", ["worse " + ", ".join(worse)]
    if better:
        return "KEEP", ["better " + ", ".join(better)]
    return "INCONCLUSIVE", ["within noise"]


def not_judged(rec: dict[str, object]) -> str | None:
    """Why a run says nothing about its switch (it never launched, or the driver reset under it), else None: such a
    run is neither a failure of the switch (DROP) nor numbers to judge it by."""
    if rec.get("prewarm_failed"):
        return "prewarm failed (never launched)"
    if rec.get("skipped"):
        return "skipped"
    before, after = rec.get("resets_before"), rec.get("resets_after")
    if isinstance(before, int) and isinstance(after, int) and after > before:
        return f"driver reset during the run ({before} -> {after})"
    return None


def set_verdicts(
    sets: dict[str, dict[str, str]], baseline: str, done: dict[int, dict[str, object]], flagged: dict[str, list[str]],
    noisy: dict[int, str] | None = None,
) -> tuple[list[dict[str, object]], dict[str, float], list[str]]:
    floor, sources = floors(done)
    noisy = noisy or {}
    by_set: dict[str, list[dict[str, object]]] = {}
    for step in sorted(done):
        rec = done[step]
        if rec.get("kind", "set") == "set":
            by_set.setdefault(str(rec["set"]), []).append(rec)
    base_runs = [r["stats"] for r in by_set.get(baseline, []) if r.get("ok") and not not_judged(r)]
    if not sources:
        floor = pct_floor(floor, [float(s.get("fps", 0)) for s in base_runs], FPS_FLOOR_PCT, MIN_FLOOR["fps"])
    rows = []
    for name, recs in by_set.items():
        if name == baseline:
            continue
        row = {"set": name, "switches": switches(sets, name, baseline), "runs": len(recs)}
        unjudged = [f"{r['step']:02d} {not_judged(r)}" for r in recs if not_judged(r)]
        recs = [r for r in recs if not not_judged(r)]
        failed = [f"{r['step']:02d} failed" for r in recs if not r.get("ok")] + flagged.get(name, [])
        good = [r["stats"] for r in recs if r.get("ok")]
        if failed:
            row["verdict"], row["why"] = "DROP", ["; ".join(failed)]
        elif not good:
            row["verdict"], row["why"] = "INVALID", ["no run says anything: " + "; ".join(unjudged)]
        elif all(r["step"] in noisy for r in recs if r.get("ok")):
            row["verdict"], row["why"] = "INVALID", ["every run noisy: " + "; ".join(
                f"{r['step']:02d} {noisy[r['step']]}" for r in recs if r.get("ok"))]
        elif not base_runs:
            row["verdict"], row["why"] = "INCONCLUSIVE", [f"no passed run of the baseline '{baseline}'"]
        else:
            deltas = {}
            for key, _ in METRICS:
                mine = [float(s.get(key, 0)) for s in good]
                base = [float(s.get(key, 0)) for s in base_runs]
                if key in ZERO_IS_NONE:
                    mine, base = [v for v in mine if v > 0], [v for v in base if v > 0]
                if mine and base:
                    deltas[key] = statistics.median(mine) - statistics.median(base)
            row["deltas"] = deltas
            row["verdict"], row["why"] = judge(deltas, floor, METRICS)
            if len(good) == 1:
                row["why"].append("1 run")
            pairs = window_pairs(done, name, baseline, set(noisy))
            if pairs:
                median_rule = f"median rule: {row['verdict']} ({'; '.join(row['why'])})"
                row["verdict"], why, row["window"] = window_verdict(done, pairs)
                row["why"] = [*why, median_rule]
            left_out = [f"{s:02d} noisy: {noisy[s]}" for s in sorted(noisy) if done[s]["set"] in (name, baseline)]
            left_out += unjudged
            if left_out:
                row["why"].append("left out " + ", ".join(left_out))
        rows.append(row)
    return rows, floor, sources


def live_verdict(result: dict[str, object]) -> dict[str, object]:
    spread = result.get("spread") or {}
    floor = {k: max(spread[k], LIVE_MIN_FLOOR[k]) if k in spread else LIVE_DEFAULT_FLOOR[k] for k, *_ in dev_live.METRICS}
    if "fps" not in spread:
        a_fps = float((result.get("sets") or {}).get("A", {}).get("fps", 0) or 0)
        floor = pct_floor(floor, [a_fps], LIVE_PAIRED_FLOOR_PCT, LIVE_MIN_FLOOR["fps"])
    keys = " ".join(f"{k}={b}" for k, (_, b) in result["keys"].items())
    row = {"set": f"{result['b']} (live vs {result['a']})", "switches": keys,
           "runs": sum(1 for s in result["segments"] if "figures" in s)}
    paired = result.get("paired")
    if result["problems"]:
        # No segment of one side applied (schedule not applied, segments matching neither set): not judged at all.
        applied = all((result.get("sets") or {}).get(x) for x in ("A", "B"))
        row["verdict"], row["why"] = ("INCONCLUSIVE" if applied else "INVALID"), list(result["problems"])
        return {**row, "deltas": result["delta"]}
    if result["delta"]:
        row["verdict"], row["why"] = judge(result["delta"], floor, [(k, s) for k, _, _, s in dev_live.METRICS])
        if not spread:
            row["why"].append("no same-set repeat: default floors")
        median_rule = f"median rule: {row['verdict']} ({'; '.join(row['why'])})"
    else:
        row["verdict"], row["why"] = "INVALID", ["no usable segment of one of the sets"]
        median_rule = "median rule: none (segments under MIN_KEPT_S of pacing windows)"
    if paired and paired["n"] >= 2:
        row["verdict"], why = paired_verdict(paired)
        row["why"] = [*why, median_rule]
    row["deltas"] = result["delta"]
    return row


def pooled_live_rows(results: list[tuple[str, dict[str, object]]]) -> list[dict[str, object]]:
    """One row per live arm that ran in more than one launch: their bracketed differences pooled (the paired test
    over all B segments of all its launches; diner when any launch's were)."""
    by_arm: dict[str, list[dict[str, object]]] = {}
    for arm, result in results:
        if result.get("paired") and not result["problems"]:
            by_arm.setdefault(arm, []).append(result)
    rows = []
    for arm, runs in by_arm.items():
        if len(runs) < 2:
            continue
        diffs = [d for r in runs for d in r["paired"]["diffs"]]
        se = statistics.stdev(diffs) / math.sqrt(len(diffs)) if len(diffs) >= 2 else float("inf")
        paired = {"n": len(diffs), "mean_pct": statistics.fmean(diffs), "se_pct": se, "diffs": diffs,
                  "diner": any(r["paired"]["diner"] for r in runs)}
        verdict, why = paired_verdict(paired, len(runs))
        keys = " ".join(f"{k}={b}" for k, (_, b) in runs[0]["keys"].items())
        rows.append({"set": f"{runs[0]['b']} (live vs {runs[0]['a']}, {len(runs)} launches pooled)", "switches": keys,
                     "runs": len(runs), "verdict": verdict, "why": why, "deltas": {}})
    return rows


def paired_verdict(paired: dict[str, object], launches: int = 1) -> tuple[str, list[str]]:
    """KEEP / DROP / INCONCLUSIVE from a live arm's bracketed segment differences (`dev_live.bracketed`), over
    `launches` launches (the floor shrinks with their square root)."""
    mean, se, n = float(paired["mean_pct"]), float(paired["se_pct"]), int(paired["n"])
    need = max(LIVE_PAIRED_FLOOR_PCT / math.sqrt(launches), 2 * se)
    text = (f"paired fps {mean:+.1f}% (se {se:.1f}%, {n} B segments bracketed by A: "
            + " ".join(f"{d:+.1f}" for d in paired["diffs"]) + f"; needs {need:.1f}%)")
    if paired.get("diner"):
        return "INCONCLUSIVE", [text, f"segments before world entry +{dev_live.CELL_FROM_WORLD_S:.0f} s (diner cutscene)"]
    if abs(mean) < need:
        return "INCONCLUSIVE", [text, "within noise"]
    return ("KEEP" if mean > 0 else "DROP"), [text]


def verdict_lines(
    rows: list[dict[str, object]], floor: dict[str, float], sources: list[str], plan_name: str, baseline: str,
    notes: list[str] | None = None,
) -> list[str]:
    src = f"same-set repeats of {', '.join(sources)}" if sources else "defaults (no set ran twice)"
    lines = [f"# train {plan_name}: verdicts against {baseline} (suggestions)", "", *(notes or []),
             *([""] if notes else []),
             "Noise floors (" + src + "): " + ", ".join(f"{k} {v:.1f}" for k, v in floor.items()), "",
             "| set | switches | runs | verdict | why |", "|---|---|---|---|---|"]
    for row in rows:
        why = "; ".join(row["why"]).replace("|", "\\|")
        lines.append(f"| {row['set']} | `{row['switches']}` | {row['runs']} | **{row['verdict']}** | {why} |")
    return lines
