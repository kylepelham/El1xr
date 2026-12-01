"""`dev.py ask --pair VICTORY_X=A,B --launches 4`: an OFF/ON judgement of a restart-only or shader-key switch over
interleaved launches (audit round 7 item 19).

`ask --restart X=A` and `ask --restart X=B` each merge into one launch with every other request of that value
(`dev_gpud.Group.of`): one launch per arm, the ON arm paying shader translation inside its measured window. A pair
is `1 + launches` session requests, each a launch of its own (`dev_gpud.group_key` keeps the pair's launch in the
key, and the group hold never holds one): first a warm-up launch with B (it translates and caches B's shaders and
pipelines; not judged), then A and B in ABBA order (A B B A for 4, A B B A A B B A for 8). Each launch is measured
(`--measure`) as a plain request; `ask --pair-result ID` (or `ask --pair` without --submit) judges them: each B
launch's fps against the mean of the nearest A launch on each side, in percent of log fps, through
`dev_verdict.paired_verdict` with a 95% interval (`dev_abab.T95`). INVALID with fewer than two such B launches.

The pair is listed in `pairs/<id>.json` under the serve directory (its requests' ids and arms); it counts as one
request against the job's queue cap (its later launches' ids end in `-p<i>`).
"""

from __future__ import annotations

import json
import math
import statistics
from pathlib import Path

import dev_abab
import dev_verdict

LAUNCHES = 4
MAX_LAUNCHES = 8
WARM = "W"


class PairError(ValueError):
    """A --pair request that cannot be queued as given."""


def parse_spec(text: str, launches: int = LAUNCHES) -> dict:
    """`VICTORY_X=A,B` (A|B when a value holds commas) into the pair spec."""
    try:
        spec = dev_abab.parse_spec(text)
    except dev_abab.AbabError as exc:
        raise PairError(str(exc).replace("--abab", "--pair")) from exc
    if launches < 2 or launches > MAX_LAUNCHES or launches % 2:
        raise PairError(f"--launches {launches}: an even number from 2 to {MAX_LAUNCHES} (ABBA order)")
    return {"name": spec["name"], "values": spec["values"], "launches": int(launches)}


def order(launches: int) -> list[str]:
    """The arms in launch order: the warm-up, then ABBA repeated."""
    return [WARM] + [("ABBA" * MAX_LAUNCHES)[i] for i in range(launches)]


def requests(base: dict, spec: dict) -> list[dict]:
    """The pair's session requests from one made by `dev_serve.make_request` (with a session): one per launch,
    the switch in its restart set, queue times one millisecond apart so they are served in order."""
    if not base.get("session"):
        raise PairError("--pair needs a session request (it is set through --restart)")
    if base.get("abab"):
        raise PairError("--pair and --abab are two kinds of A/B: give one")
    if float(base.get("measure_s") or 0) <= 0:
        raise PairError("--pair judges each launch by its measured window: give --measure N")
    if spec["name"] in (base["session"].get("restart") or {}) or spec["name"] in (base.get("set") or {}):
        raise PairError(f"--pair {spec['name']}: the same switch is given with --restart or --set too")
    arms = order(spec["launches"])
    out = []
    for i, arm in enumerate(arms):
        value = spec["values"][0 if arm == "A" else 1]
        # `-p<i>` past the job's name: only the first counts against the job's queue cap (`queue_full`).
        rid = f"{base['id']}-p{i}" if i else base["id"]
        out.append({**base, "id": rid, "queued_at": float(base["queued_at"]) + i * 1e-3,
                    "session": {**base["session"], "restart": {**(base["session"].get("restart") or {}),
                                                               spec["name"]: value}},
                    "pair": {"id": base["id"], "launch": i, "of": len(arms), "arm": arm, "name": spec["name"],
                             "values": spec["values"]}})
    return out


def write_manifest(root: Path, reqs: list[dict]) -> Path:
    path = root / "pairs" / f"{reqs[0]['pair']['id']}.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    p = reqs[0]["pair"]
    path.write_text(json.dumps({"id": p["id"], "name": p["name"], "values": p["values"],
                                "launches": [{"id": r["id"], "arm": r["pair"]["arm"]} for r in reqs]}, indent=1))
    return path


def read_manifest(root: Path, pair_id: str) -> dict | None:
    path = root / "pairs" / f"{pair_id}.json"
    return json.loads(path.read_text()) if path.is_file() else None


def _fps(result: dict | None) -> float:
    m = (result or {}).get("measure") or {}
    return float(m.get("fps") or 0) if (result or {}).get("ok") and m.get("windows") else 0.0


def judge(manifest: dict, results: dict[str, dict | None]) -> dict:
    """Per launch its arm, fps and launch age; the paired verdict of B against the A launches around it."""
    rows = [{"launch": i, "id": x["id"], "arm": x["arm"], "fps": _fps(results.get(x["id"])),
             "answered": results.get(x["id"]) is not None,
             "launch_age_s": (results.get(x["id"]) or {}).get("launch_age_s")}
            for i, x in enumerate(manifest["launches"])]
    judged = [r for r in rows if r["arm"] != WARM and r["fps"] > 0]
    diffs = []
    for i, r in enumerate(judged):
        if r["arm"] != "B":
            continue
        before = next((a for a in reversed(judged[:i]) if a["arm"] == "A"), None)
        after = next((a for a in judged[i + 1:] if a["arm"] == "A"), None)
        around = [a for a in (before, after) if a is not None]
        if around:
            diffs.append(100.0 * (math.log(r["fps"]) - statistics.fmean(math.log(a["fps"]) for a in around)))
    out = {"name": manifest["name"], "values": manifest["values"], "launches": rows,
           "pending": [r["id"] for r in rows if not r["answered"]]}
    if len(diffs) < 2:
        out["verdict"] = {"verdict": "INVALID", "why": [f"{len(diffs)} B launch(es) measured beside an A launch: at "
                                                        "least 2 are needed"]}
        return out
    se = statistics.stdev(diffs) / math.sqrt(len(diffs))
    p = {"n": len(diffs), "mean_pct": statistics.fmean(diffs), "se_pct": se, "diffs": diffs, "diner": False}
    v, why = dev_verdict.paired_verdict(p)
    half = dev_abab.T95.get(len(diffs) - 1, 2.0) * se
    out["verdict"] = {"verdict": v, "why": why, "n": len(diffs), "mean_pct": round(p["mean_pct"], 2),
                      "se_pct": round(se, 2), "ci95_pct": [round(p["mean_pct"] - half, 2),
                                                           round(p["mean_pct"] + half, 2)]}
    return out


def lines(j: dict) -> list[str]:
    """The table `ask` prints for a pair."""
    out = [f"pair {j['name']}: A={j['values'][0]!r} B={j['values'][1]!r}, {len(j['launches'])} launches "
           "(the first, W, warms B's caches and is not judged)"]
    for r in j["launches"]:
        fps = f"{r['fps']:6.1f}" if r["fps"] else f"{'-':>6}"
        age = f" launch_age_s={r['launch_age_s']}" if r.get("launch_age_s") is not None else ""
        out.append(f"{r['launch']:3d} {r['arm']} {fps} {r['id']}{'' if r['answered'] else ' (pending)'}{age}")
    v = j["verdict"]
    ci = (f" paired {v['mean_pct']:+.1f}% (95% {v['ci95_pct'][0]:+.1f}..{v['ci95_pct'][1]:+.1f}, n={v['n']})"
          if "ci95_pct" in v else "")
    out.append(f"verdict: {v['verdict']}{ci}: " + "; ".join(v["why"]))
    return out
